/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Verification of the certificates of servers: fetching the intermediates that a server left out of its chain, which
//! its certificates name in their Authority Information Access (AIA) extension, and applying the exceptions that the
//! user granted.

use core::ffi::{CStr, c_char, c_int, c_long, c_void};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::ffi::CString;
use std::ptr::NonNull;
use std::rc::Rc;
use std::sync::{LazyLock, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use crate::certificate_exceptions::{certificate_fingerprint, has_certificate_exception};
use crate::ipc_types::Requests_CertificateError;
use crate::openssl_sys::*;

// A certificate rarely names more than a couple of caIssuers URLs. Any beyond this many are ignored.
const MAX_CA_ISSUERS_URLS_PER_CERTIFICATE: usize = 5;

// On macOS, curl leaves OpenSSL's trust store empty, so OpenSSL cannot identify missing issuers or untrusted roots.
// SecTrust fetches missing intermediates and verifies after the handshake unless OpenSSL already verified.
const OPENSSL_TRUST_STORE_IS_AUTHORITATIVE: bool = !cfg!(target_os = "macos");

// Upper bound on the process-wide cache of fetched intermediates, so that a long-lived process that visits many
// misconfigured sites can't grow it without limit.
const MAX_CACHED_INTERMEDIATES: usize = 256;

// How long a caIssuers URL whose fetch failed is remembered, before we're willing to try it again.
const FAILED_URL_RETRY_INTERVAL: Duration = Duration::from_secs(300);

// Upper bound on the negative cache of failed URLs, so that a page hitting many distinct dead caIssuers URLs can't
// grow it without limit.
const MAX_FAILED_URLS: usize = 1024;

/// A reference to an OpenSSL certificate, which is released when this goes away.
pub struct Certificate(NonNull<X509>);

// SAFETY: OpenSSL counts the references to a certificate atomically, and the service only touches certificates from
//         its one thread. This is what lets the process-wide caches below hold them.
unsafe impl Send for Certificate {}

impl Certificate {
    /// Takes over the caller's reference to a certificate.
    ///
    /// # Safety
    /// `certificate` must be null, or point to a live certificate with a reference that the caller gives away.
    unsafe fn from_owned(certificate: *mut X509) -> Option<Self> {
        NonNull::new(certificate).map(Self)
    }

    /// Takes a reference of its own to a certificate.
    ///
    /// # Safety
    /// `certificate` must be null, or point to a live certificate.
    unsafe fn from_borrowed(certificate: *mut X509) -> Option<Self> {
        let certificate = NonNull::new(certificate)?;
        // SAFETY: The caller gave a live certificate.
        (unsafe { X509_up_ref(certificate.as_ptr()) } == 1).then(|| Self(certificate))
    }

    pub fn as_ptr(&self) -> *mut X509 {
        self.0.as_ptr()
    }
}

impl Drop for Certificate {
    fn drop(&mut self) {
        // SAFETY: This owns a reference to the certificate.
        unsafe { X509_free(self.0.as_ptr()) };
    }
}

/// The server's certificate that a verification refused, and why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RejectedCertificate {
    pub fingerprint: String,
    pub errors: Requests_CertificateError,
    /// Descriptions of errors without a dedicated error flag.
    pub details: String,
}

/// The chain to explain a macOS system verification failure with after the handshake.
#[cfg(target_os = "macos")]
pub struct ChainForSystemVerifier {
    pub rejection: RejectedCertificate,
    /// The leaf first.
    pub certificates: Vec<Certificate>,
}

/// Per-request state shared with the (per-connection, possibly pooled and longer-lived) SSL_CTX during verification.
/// It is reference counted, so a connection outliving its originating request can't leave the verify callback with a
/// dangling pointer.
///
/// NB: Verification runs inside libcurl, on the thread that drives it. Nothing may hold a borrow of these fields
///     across a call into libcurl.
pub struct AiaCollector {
    /// Which of the process-wide caches this request may use and add to.
    pub is_private: bool,
    /// caIssuers URLs collected during verification, awaiting fetch.
    pub pending_urls: RefCell<Vec<String>>,
    /// URLs already fetched for this request, so they're not collected again.
    pub attempted_urls: RefCell<HashSet<String>>,

    /// Only intermediates used in verified chains enter the shared cache, which keeps unrelated chains from poisoning
    /// it.
    pub fetched_intermediates: RefCell<Vec<Certificate>>,

    /// Certificate exceptions must match the request's host and port.
    pub host: String,
    pub port: u16,

    /// Verification checks the host name instead of curl when an exception may allow a certificate for another name.
    pub checks_host_name: Cell<bool>,

    /// The server's certificate, if the last verification refused it, and why.
    pub rejected_certificate: RefCell<Option<RejectedCertificate>>,

    #[cfg(target_os = "macos")]
    pub chain_for_system_verifier: RefCell<Option<ChainForSystemVerifier>>,
}

impl AiaCollector {
    pub fn new(is_private: bool, host: String, port: u16) -> Rc<Self> {
        Rc::new(Self {
            is_private,
            pending_urls: RefCell::default(),
            attempted_urls: RefCell::default(),
            fetched_intermediates: RefCell::default(),
            host,
            port,
            checks_host_name: Cell::new(false),
            rejected_certificate: RefCell::default(),
            #[cfg(target_os = "macos")]
            chain_for_system_verifier: RefCell::default(),
        })
    }

    /// Forgets what the last verification refused, ahead of another attempt.
    pub fn clear_rejection(&self) {
        self.rejected_certificate.take();
        #[cfg(target_os = "macos")]
        self.chain_for_system_verifier.take();
    }
}

/// What the clients of one kind share. Normal and private clients have one each, to prevent browsing-history leaks.
#[derive(Default)]
struct SharedState {
    /// The fetched intermediates that verified chains used. Each entry owns one X509 reference.
    intermediate_cache: Vec<Certificate>,
    /// The caIssuers URLs whose fetch failed, and when, to avoid repeated retries.
    failed_urls: HashMap<String, Instant>,
}

// NB: Only the service's one thread touches this state, from its tasks and from the callbacks OpenSSL calls on it.
//     The locks exist to make the static sound, and are never held across a verification.
static SHARED_STATES: LazyLock<[Mutex<SharedState>; 2]> = LazyLock::new(Default::default);

fn shared_state(is_private: bool) -> MutexGuard<'static, SharedState> {
    SHARED_STATES[usize::from(is_private)]
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

/// Collects the caIssuers URLs from a certificate's AIA extension. Only http URLs are returned: fetching an
/// intermediate over https would itself require certificate verification, risking infinite recursion.
#[cfg(test)]
pub fn ca_issuers_urls(certificate: &Certificate) -> Vec<String> {
    // SAFETY: The certificate is alive for as long as the reference to it is.
    unsafe { ca_issuers_urls_of(certificate.as_ptr()) }
}

/// # Safety
/// `certificate` must point to a live certificate.
unsafe fn ca_issuers_urls_of(certificate: *const X509) -> Vec<String> {
    let mut urls = Vec::new();

    // SAFETY: The caller gave a live certificate. This extension decodes to a stack of access descriptions, which
    //         the caller of the decoder owns.
    let authority_info_access: *mut OPENSSL_STACK =
        unsafe { X509_get_ext_d2i(certificate, NID_info_access, std::ptr::null_mut(), std::ptr::null_mut()).cast() };
    if authority_info_access.is_null() {
        return urls;
    }

    // SAFETY: The stack is alive until it is freed below.
    for i in 0..unsafe { stack_length(authority_info_access) } {
        // SAFETY: The index is within the stack, whose entries are access descriptions. A decoded access description
        //         has a method and a location, and a location of the URI type holds a string in its union.
        let url = unsafe {
            let access_description = OPENSSL_sk_value(authority_info_access, i).cast::<ACCESS_DESCRIPTION>();
            if OBJ_obj2nid((*access_description).method) != NID_ad_ca_issuers {
                continue;
            }
            let location = (*access_description).location;
            if (*location).type_ != GEN_URI {
                continue;
            }
            let uri = (*location).d;
            let length = usize::try_from(ASN1_STRING_length(uri)).unwrap_or(0);
            ak::slice_from_raw_parts(ASN1_STRING_get0_data(uri), length)
        };

        let is_http = url
            .get(..7)
            .is_some_and(|scheme| scheme.eq_ignore_ascii_case(b"http://"));
        if !is_http || urls.len() >= MAX_CA_ISSUERS_URLS_PER_CERTIFICATE {
            continue;
        }
        // NB: A URL is an IA5String, which only holds ASCII. One that holds anything else names nothing to fetch.
        if let Ok(url) = str::from_utf8(url) {
            urls.push(url.to_owned());
        }
    }

    // SAFETY: The decoder gave this stack to its caller, and nothing refers into it any longer.
    unsafe { AUTHORITY_INFO_ACCESS_free(authority_info_access) };
    urls
}

/// Records that fetching the given caIssuers URL failed, so that it's not retried for a while.
pub fn mark_aia_url_failed(is_private: bool, url: String) {
    let mut state = shared_state(is_private);
    if state.failed_urls.len() >= MAX_FAILED_URLS {
        state.failed_urls.clear();
    }
    state.failed_urls.insert(url, Instant::now());
}

pub fn clear_aia_state(is_private: bool) {
    let mut state = shared_state(is_private);
    state.intermediate_cache.clear();
    state.failed_urls.clear();
}

/// Parses a fetched AIA response body into one or more certificates. Real-world CAs serve a bare DER-encoded
/// certificate, a PKCS#7/CMS "certs-only" bundle (RFC 5280 section 4.2.2.1), or PEM.
pub fn parse_certificates(body: &[u8]) -> Vec<Certificate> {
    let mut certificates = Vec::new();
    let Ok(length) = c_long::try_from(body.len()) else {
        return certificates;
    };

    let mut der = body.as_ptr();
    // SAFETY: The decoder reads no more than the length of the body, and gives its caller the certificate it decodes.
    if let Some(certificate) = unsafe { Certificate::from_owned(d2i_X509(std::ptr::null_mut(), &raw mut der, length)) }
    {
        certificates.push(certificate);
        return certificates;
    }
    // Each decoder below is tried in turn, so a failure here is expected rather than exceptional. Drop what it queued,
    // so that it can't later be mistaken for the error of an unrelated OpenSSL call on this thread.
    // SAFETY: This only touches the error queue of this thread.
    unsafe { ERR_clear_error() };

    let mut pkcs7_data = body.as_ptr();
    // SAFETY: The decoder reads no more than the length of the body.
    let pkcs7 = unsafe { d2i_PKCS7(std::ptr::null_mut(), &raw mut pkcs7_data, length) };
    if !pkcs7.is_null() {
        // SAFETY: The structure is alive until it is freed below. Its type says which member of its union is set, and
        //         both of the members read here start with the same fields. The content is optional, so it may be
        //         null, as may the stack of certificates in it. Each certificate in the stack is alive, and gets a
        //         reference of its own here.
        unsafe {
            let content_type = OBJ_obj2nid((*pkcs7).type_);
            let content = (*pkcs7).d;
            if (content_type == NID_pkcs7_signed || content_type == NID_pkcs7_signedAndEnveloped) && !content.is_null()
            {
                let certs = (*content).cert;
                for i in 0..stack_length(certs) {
                    certificates.extend(Certificate::from_borrowed(OPENSSL_sk_value(certs, i).cast()));
                }
            }
            PKCS7_free(pkcs7);
        }
        if !certificates.is_empty() {
            return certificates;
        }
    }
    // SAFETY: This only touches the error queue of this thread.
    unsafe { ERR_clear_error() };

    // Without a callback, OpenSSL asks for the password of an encrypted PEM block on the terminal, and blocks until it
    // gets one. No issuer certificate is encrypted, so have it give up on such a block instead.
    extern "C" fn refuse_password(_: *mut c_char, _: c_int, _: c_int, _: *mut c_void) -> c_int {
        -1
    }

    if let Ok(length) = c_int::try_from(body.len()) {
        // SAFETY: The body outlives the BIO that reads from it, which is freed here. Each read gives its caller the
        //         certificate that it decodes.
        unsafe {
            let bio = BIO_new_mem_buf(body.as_ptr().cast(), length);
            if !bio.is_null() {
                while let Some(certificate) = Certificate::from_owned(PEM_read_bio_X509(
                    bio,
                    std::ptr::null_mut(),
                    Some(refuse_password),
                    std::ptr::null_mut(),
                )) {
                    certificates.push(certificate);
                }
                BIO_free(bio);
            }
        }
    }
    // The read loop above always ends on a failed read, queueing an error even when certificates were parsed.
    // SAFETY: This only touches the error queue of this thread.
    unsafe { ERR_clear_error() };

    certificates
}

/// Gives every collector the certificates in the body. Returns whether the body yielded a certificate.
pub fn add_fetched_aia_intermediates(body: &[u8], collectors: &[Rc<AiaCollector>]) -> bool {
    let certificates = parse_certificates(body);
    for certificate in &certificates {
        for collector in collectors {
            // SAFETY: The certificate is alive for as long as the reference to it is.
            let intermediate = unsafe { Certificate::from_borrowed(certificate.as_ptr()) };
            collector.fetched_intermediates.borrow_mut().extend(intermediate);
        }
    }
    !certificates.is_empty()
}

/// # Safety
/// `certificate` must point to a live certificate.
unsafe fn contains_certificate(certificates: &[Certificate], certificate: *const X509) -> bool {
    certificates
        .iter()
        // SAFETY: Both certificates are alive.
        .any(|candidate| unsafe { X509_cmp(candidate.as_ptr(), certificate) } == 0)
}

/// # Safety
/// `context` must be a live verification context.
unsafe fn promote_fetched_intermediates(context: *mut X509_STORE_CTX, collector: &AiaCollector) {
    // SAFETY: The caller gave a live context, which owns the chain that it built, if it built one.
    let chain = unsafe { X509_STORE_CTX_get0_chain(context) };
    let fetched_intermediates = collector.fetched_intermediates.borrow();
    let mut state = shared_state(collector.is_private);
    let cache = &mut state.intermediate_cache;

    // SAFETY: The chain is null or alive, and holds live certificates.
    for i in 0..unsafe { stack_length(chain) } {
        // SAFETY: As above, and the index is within the chain.
        unsafe {
            let certificate: *mut X509 = OPENSSL_sk_value(chain, i).cast();
            if !contains_certificate(&fetched_intermediates, certificate) || contains_certificate(cache, certificate) {
                continue;
            }

            if cache.len() >= MAX_CACHED_INTERMEDIATES {
                cache.remove(0);
            }
            cache.extend(Certificate::from_borrowed(certificate));
        }
    }
}

/// # Safety
/// `certificate` must point to a live certificate.
unsafe fn certificate_matches_host(certificate: *mut X509, host: &str) -> bool {
    let address = host
        .strip_prefix('[')
        .and_then(|address| address.strip_suffix(']'))
        .unwrap_or(host);

    // An IP literal only matches iPAddress names, and partial wildcards such as w*.example.com match nothing, which
    // is how curl matches names too. X509_check_ip_asc() returns -2 when the input is not an IP address.
    let Ok(address) = CString::new(address) else {
        return false;
    };
    // SAFETY: The caller gave a live certificate, and the address ends with a NUL.
    let result = unsafe { X509_check_ip_asc(certificate, address.as_ptr(), 0) };
    if result != -2 {
        return result == 1;
    }

    // A fully qualified name such as example.com. matches without its trailing dot, as it does for curl.
    let name = host.strip_suffix('.').unwrap_or(host);
    // SAFETY: The caller gave a live certificate, and the name is read for its length only.
    let result = unsafe {
        X509_check_host(
            certificate,
            name.as_ptr().cast(),
            name.len(),
            X509_CHECK_FLAG_NEVER_CHECK_SUBJECT | X509_CHECK_FLAG_NO_PARTIAL_WILDCARDS,
            std::ptr::null_mut(),
        )
    };
    result == 1
}

struct VerificationFailure {
    errors: Requests_CertificateError,
    /// Descriptions of errors without a dedicated error flag.
    details: String,
    /// macOS decides issuer trust, and curl doesn't report its reasons for rejection.
    is_decided_by_system_verifier: bool,
}

impl VerificationFailure {
    fn into_rejection(self, fingerprint: String) -> RejectedCertificate {
        RejectedCertificate {
            fingerprint,
            errors: self.errors,
            details: self.details,
        }
    }

    fn add(&mut self, verify_error: c_int) {
        match verify_error {
            X509_V_OK => {}
            X509_V_ERR_DEPTH_ZERO_SELF_SIGNED_CERT => self.errors.insert(Requests_CertificateError::SELF_SIGNED),
            X509_V_ERR_SELF_SIGNED_CERT_IN_CHAIN
            | X509_V_ERR_UNABLE_TO_GET_ISSUER_CERT
            | X509_V_ERR_UNABLE_TO_GET_ISSUER_CERT_LOCALLY
            | X509_V_ERR_UNABLE_TO_VERIFY_LEAF_SIGNATURE
            | X509_V_ERR_CERT_UNTRUSTED => {
                if !OPENSSL_TRUST_STORE_IS_AUTHORITATIVE {
                    self.is_decided_by_system_verifier = true;
                } else if verify_error == X509_V_ERR_SELF_SIGNED_CERT_IN_CHAIN {
                    self.errors.insert(Requests_CertificateError::SELF_SIGNED);
                } else {
                    self.errors.insert(Requests_CertificateError::UNKNOWN_ISSUER);
                }
            }
            X509_V_ERR_CERT_HAS_EXPIRED => self.errors.insert(Requests_CertificateError::EXPIRED),
            X509_V_ERR_CERT_NOT_YET_VALID => self.errors.insert(Requests_CertificateError::NOT_YET_VALID),
            X509_V_ERR_HOSTNAME_MISMATCH => self.errors.insert(Requests_CertificateError::NAME_MISMATCH),
            _ => {
                // SAFETY: OpenSSL has a string that lives forever for every error, known or not.
                let description = unsafe { CStr::from_ptr(X509_verify_cert_error_string(c_long::from(verify_error))) };
                self.add_unnamed_error(&description.to_string_lossy());
            }
        }
    }

    fn add_unnamed_error(&mut self, description: &str) {
        self.errors.insert(Requests_CertificateError::OTHER);
        if description.is_empty() || self.details.split("; ").any(|known| known == description) {
            return;
        }
        if !self.details.is_empty() {
            self.details.push_str("; ");
        }
        self.details.push_str(description);
    }

    /// # Safety
    /// `leaf` and every one of `intermediates` must point to a live certificate.
    #[cfg(target_os = "macos")]
    unsafe fn add_system_verdict(&mut self, leaf: *mut X509, intermediates: &[*mut X509]) {
        // SAFETY: The caller gave live certificates.
        let verdict = unsafe { crate::system_trust_macos::system_trust_verdict(leaf, intermediates) };
        self.errors
            .insert(verdict.errors.difference(Requests_CertificateError::OTHER));
        if verdict.errors.has_flag(Requests_CertificateError::OTHER) {
            self.add_unnamed_error(&verdict.details);
        }
        self.is_decided_by_system_verifier = false;
    }
}

unsafe extern "C" fn record_verification_error(_: c_int, context: *mut X509_STORE_CTX) -> c_int {
    // SAFETY: OpenSSL passes the live context that verification_failure() verifies with, whose application data is
    //         the failure that it collects, which nothing else touches while the verification runs.
    unsafe {
        let failure = X509_STORE_CTX_get_app_data(context).cast::<VerificationFailure>();
        (*failure).add(X509_STORE_CTX_get_error(context));
    }
    // Continue verification to collect later errors.
    1
}

/// Verifies past OpenSSL's first error so that the user can review all failures, including checks that an untrusted
/// chain would skip, such as certificate purpose.
///
/// # Safety
/// `context` must be a live verification context that verified `leaf`, which must be alive.
unsafe fn verification_failure(
    context: *mut X509_STORE_CTX,
    result: c_int,
    leaf: *mut X509,
    host: &str,
) -> VerificationFailure {
    let mut failure = VerificationFailure {
        errors: Requests_CertificateError::NONE,
        details: String::new(),
        is_decided_by_system_verifier: false,
    };

    if result <= 0 {
        let failure_pointer = &raw mut failure;
        // SAFETY: The caller gave a live context and leaf. The second context borrows the store, the untrusted
        //         certificates and the parameters of the first, which outlives it. The callback reaches the failure
        //         through the pointer taken above, and only while X509_verify_cert() runs. Freeing a context that
        //         could not be allocated does nothing.
        unsafe {
            let full_verification = X509_STORE_CTX_new();
            if !full_verification.is_null()
                && X509_STORE_CTX_init(
                    full_verification,
                    X509_STORE_CTX_get0_store(context),
                    leaf,
                    X509_STORE_CTX_get0_untrusted(context),
                ) == 1
                && X509_VERIFY_PARAM_set1(
                    X509_STORE_CTX_get0_param(full_verification),
                    X509_STORE_CTX_get0_param(context),
                ) == 1
            {
                X509_STORE_CTX_set_verify_cb(full_verification, Some(record_verification_error));
                X509_STORE_CTX_set_app_data(full_verification, failure_pointer.cast());
                let _ = X509_verify_cert(full_verification);
            }
            X509_STORE_CTX_free(full_verification);
            ERR_clear_error();
        }

        // Preserve the original failure if the second pass recorded none.
        if failure.errors.is_none() && !failure.is_decided_by_system_verifier {
            // SAFETY: The caller gave a live context.
            let original_error = unsafe { X509_STORE_CTX_get_error(context) };
            failure.add(if original_error == X509_V_OK {
                X509_V_ERR_UNSPECIFIED
            } else {
                original_error
            });
        }
    }

    // curl only checks the name once the handshake is done, and doesn't say that it was the name that failed.
    // SAFETY: The caller gave a live leaf.
    if !host.is_empty() && !unsafe { certificate_matches_host(leaf, host) } {
        failure.errors.insert(Requests_CertificateError::NAME_MISMATCH);
    }

    failure
}

/// Returns whether an exception covers all failures. Otherwise records the rejected certificate and its errors for
/// review.
///
/// # Safety
/// `context` must be a live verification context that X509_verify_cert() returned `result` for.
unsafe fn apply_certificate_exception(context: *mut X509_STORE_CTX, result: c_int, collector: &AiaCollector) -> bool {
    collector.clear_rejection();

    // SAFETY: The caller gave a live context, which keeps the certificate that it verifies alive.
    let leaf = unsafe { X509_STORE_CTX_get0_cert(context) };
    if leaf.is_null() {
        return false;
    }

    // SAFETY: The context is alive and verified the leaf.
    #[cfg_attr(not(target_os = "macos"), expect(unused_mut))]
    let mut failure = unsafe { verification_failure(context, result, leaf, &collector.host) };
    if result > 0 && failure.errors.is_none() {
        return false;
    }

    // SAFETY: The leaf is alive.
    let fingerprint = unsafe { certificate_fingerprint(leaf) };
    if fingerprint.is_empty() {
        return false;
    }

    if failure.is_decided_by_system_verifier {
        #[cfg(not(target_os = "macos"))]
        return false;

        #[cfg(target_os = "macos")]
        {
            // SAFETY: The live context keeps its untrusted certificates alive.
            let intermediates: Vec<*mut X509> = unsafe {
                let untrusted = X509_STORE_CTX_get0_untrusted(context);
                (0..stack_length(untrusted))
                    .map(|i| OPENSSL_sk_value(untrusted, i).cast())
                    .collect()
            };
            // An exception bypasses curl's system verification, so ask here first. Otherwise, curl asks after the
            // handshake and we collect the reasons only if it fails.
            if collector.checks_host_name.get() {
                // SAFETY: The leaf and the intermediates are alive.
                unsafe { failure.add_system_verdict(leaf, &intermediates) };
                if failure.errors.is_none() {
                    return false;
                }
            } else {
                // SAFETY: The leaf and the intermediates are alive.
                let certificates = unsafe {
                    std::iter::once(leaf)
                        .chain(intermediates)
                        .filter_map(|certificate| Certificate::from_borrowed(certificate))
                        .collect()
                };
                collector
                    .chain_for_system_verifier
                    .replace(Some(ChainForSystemVerifier {
                        rejection: failure.into_rejection(fingerprint),
                        certificates,
                    }));
                return false;
            }
        }
    }

    // NB: curl still checks the name itself unless an exception existed when the connection was set up.
    let may_have_another_name =
        collector.checks_host_name.get() || !failure.errors.has_flag(Requests_CertificateError::NAME_MISMATCH);
    if may_have_another_name
        && has_certificate_exception(
            &collector.host,
            collector.port,
            &fingerprint,
            failure.errors,
            &failure.details,
        )
    {
        // curl checks SSL_get_verify_result() after the handshake, which reports the error left on the context.
        // SAFETY: The caller gave a live context.
        unsafe { X509_STORE_CTX_set_error(context, X509_V_OK) };
        return true;
    }

    collector
        .rejected_certificate
        .replace(Some(failure.into_rejection(fingerprint)));
    false
}

/// Records any deferred system verification errors. Call this after curl rejects the certificate.
pub fn explain_system_verifier_refusal(collector: &AiaCollector) {
    #[cfg(not(target_os = "macos"))]
    let _ = collector;

    #[cfg(target_os = "macos")]
    {
        let Some(chain) = collector.chain_for_system_verifier.take() else {
            return;
        };
        let Some((leaf, intermediates)) = chain.certificates.split_first() else {
            return;
        };

        let mut failure = VerificationFailure {
            errors: chain.rejection.errors,
            details: chain.rejection.details,
            is_decided_by_system_verifier: true,
        };
        let intermediates: Vec<*mut X509> = intermediates.iter().map(Certificate::as_ptr).collect();
        // SAFETY: The chain keeps its certificates alive.
        unsafe { failure.add_system_verdict(leaf.as_ptr(), &intermediates) };
        if failure.errors.is_none() {
            return;
        }

        collector
            .rejected_certificate
            .replace(Some(failure.into_rejection(chain.rejection.fingerprint)));
    }
}

/// Installed with SSL_CTX_set_cert_verify_callback(). On failure, this records the caIssuers URLs of the failing
/// certificate for the request layer to fetch and retry.
unsafe extern "C" fn verify_callback(context: *mut X509_STORE_CTX, collector_data: *mut c_void) -> c_int {
    // SAFETY: The argument is null or the collector that apply_aia_verification() installed this callback with, which
    //         the SSL_CTX that verifies keeps a reference to.
    let collector = unsafe { collector_data.cast::<AiaCollector>().as_ref() };
    let is_private = collector.is_some_and(|collector| collector.is_private);

    // Offer the fetched intermediates next to the certificates the server sent, as untrusted material to build paths
    // with.
    // SAFETY: OpenSSL passes a live context. The stack made here only borrows its certificates: the server's belong to
    //         the context, and the cached ones stay put until this function takes the stack back out of the context,
    //         since nothing else runs on this thread meanwhile.
    let (server_untrusted, untrusted) = unsafe {
        let server_untrusted = X509_STORE_CTX_get0_untrusted(context);
        let untrusted = if server_untrusted.is_null() {
            OPENSSL_sk_new_null()
        } else {
            OPENSSL_sk_dup(server_untrusted)
        };
        if !untrusted.is_null() {
            for candidate in &shared_state(is_private).intermediate_cache {
                OPENSSL_sk_push(untrusted, candidate.as_ptr().cast());
            }
            if let Some(collector) = collector {
                for candidate in collector.fetched_intermediates.borrow().iter() {
                    OPENSSL_sk_push(untrusted, candidate.as_ptr().cast());
                }
            }
            X509_STORE_CTX_set0_untrusted(context, untrusted);
        }
        (server_untrusted, untrusted)
    };

    // SAFETY: The context is alive.
    let mut result = unsafe { X509_verify_cert(context) };

    // Reverification needs the fetched intermediates before they are removed from the context.
    // SAFETY: The context is alive, and X509_verify_cert() returned the result for it.
    let accepted_by_exception =
        collector.is_some_and(|collector| unsafe { apply_certificate_exception(context, result, collector) });

    if !untrusted.is_null() {
        // SAFETY: The context is alive, and gets back the stack it came with. Nothing refers to the stack made above
        //         any longer, and freeing it leaves the borrowed certificates alone.
        unsafe {
            X509_STORE_CTX_set0_untrusted(context, server_untrusted);
            OPENSSL_sk_free(untrusted);
        }
    }
    if accepted_by_exception {
        result = 1;
    }

    let checks_host_name = collector.is_some_and(|collector| collector.checks_host_name.get());

    // Only the certificate the user trusted may name another host. Fail the handshake for any other, as on macOS curl
    // would otherwise go on to verify the chain with SecTrust, which then doesn't check the name either.
    if let Some(collector) = collector
        && checks_host_name
        && !accepted_by_exception
    {
        // SAFETY: The context is alive, and keeps the certificate that it verifies alive.
        unsafe {
            let leaf = X509_STORE_CTX_get0_cert(context);
            if leaf.is_null() || !certificate_matches_host(leaf, &collector.host) {
                if result > 0 {
                    X509_STORE_CTX_set_error(context, X509_V_ERR_HOSTNAME_MISMATCH);
                }
                return 0;
            }
        }
    }

    // A chain that only passes because the user made an exception for its certificate says nothing about its
    // intermediates, so those stay out of the cache that every other chain is built with.
    if let Some(collector) = collector
        && result > 0
        && !accepted_by_exception
        && !collector.fetched_intermediates.borrow().is_empty()
    {
        // SAFETY: The context is alive.
        unsafe { promote_fetched_intermediates(context, collector) };
    }

    // AIA can only repair a chain that is missing an intermediate issuer. For any other verification failure, fetching
    // caIssuers is useless, so the collector's pending URLs are left untouched.
    // SAFETY: The context is alive.
    let verify_error = unsafe { X509_STORE_CTX_get_error(context) };
    let issuer_is_missing = verify_error == X509_V_ERR_UNABLE_TO_GET_ISSUER_CERT
        || verify_error == X509_V_ERR_UNABLE_TO_GET_ISSUER_CERT_LOCALLY;

    if let Some(collector) = collector
        && result <= 0
        && issuer_is_missing
        && OPENSSL_TRUST_STORE_IS_AUTHORITATIVE
    {
        // SAFETY: The context is alive, and keeps the certificate that it failed at alive.
        let urls = unsafe {
            let current = X509_STORE_CTX_get_current_cert(context);
            if current.is_null() {
                Vec::new()
            } else {
                ca_issuers_urls_of(current)
            }
        };
        let mut state = shared_state(is_private);
        let mut pending_urls = collector.pending_urls.borrow_mut();
        for url in urls {
            if collector.attempted_urls.borrow().contains(&url) {
                continue;
            }
            if let Some(failed_at) = state.failed_urls.get(&url) {
                if failed_at.elapsed() < FAILED_URL_RETRY_INTERVAL {
                    continue;
                }
                state.failed_urls.remove(&url);
            }
            if !pending_urls.contains(&url) {
                pending_urls.push(url);
            }
        }
    }

    // X509_verify_cert() returns -1 in exceptional cases, and a negative return from a certificate verification
    // callback tells OpenSSL to suspend the handshake and retry it later. Collapse it to a plain pass or fail.
    // NB: With SSL_VERIFY_PEER (see apply_aia_verification()), let the handshake continue for these failures. curl
    //     reads the verification error from the context.
    if checks_host_name {
        return 1;
    }
    c_int::from(result > 0)
}

/// The SSL_CTX (per-connection, possibly pooled beyond the originating request) holds a strong reference to the
/// collector. This releases it when the SSL_CTX is destroyed.
unsafe extern "C" fn collector_ex_data_free(
    _: *mut c_void,
    pointer: *mut c_void,
    _: *mut CRYPTO_EX_DATA,
    _: c_int,
    _: c_long,
    _: *mut c_void,
) {
    if !pointer.is_null() {
        // SAFETY: apply_aia_verification() stored a collector in the slot, along with a strong reference taken for
        //         the slot. That reference is released here.
        drop(unsafe { Rc::from_raw(pointer.cast::<AiaCollector>().cast_const()) });
    }
}

fn collector_ex_data_index() -> c_int {
    static INDEX: OnceLock<c_int> = OnceLock::new();
    *INDEX.get_or_init(|| {
        // SAFETY: The callback given is a function that lives as long as the process.
        unsafe { SSL_CTX_get_ex_new_index(0, std::ptr::null_mut(), None, None, Some(collector_ex_data_free)) }
    })
}

/// Accepts certificates with user exceptions, and otherwise records the rejected certificate and its errors in the
/// collector.
///
/// During verification, any certificate whose issuer we can't find locally or in the cache of fetched intermediates
/// has its caIssuers URLs appended to the collector's pending URLs (skipping ones already attempted or recently known
/// dead).
///
/// # Safety
/// `ssl_context` must be a live SSL context, and `collector` must point into a live `Rc<AiaCollector>`.
pub unsafe fn apply_aia_verification(ssl_context: *mut SSL_CTX, collector: *const AiaCollector) {
    // The ex-data slot owns the reference taken here, and collector_ex_data_free() releases it when the SSL_CTX goes
    // away. On a failed set, the pointer isn't stored, so nothing would ever release it. Hand it back here.
    // SAFETY: The caller gave a live context and a collector that an Rc owns. The slot only ever holds a collector
    //         with a reference of its own, and the callback's argument is that same collector, which the slot keeps
    //         alive for as long as the context can verify.
    unsafe {
        Rc::increment_strong_count(collector);
        if SSL_CTX_set_ex_data(ssl_context, collector_ex_data_index(), collector.cast_mut().cast()) != 1 {
            Rc::decrement_strong_count(collector);
            return;
        }
        SSL_CTX_set_cert_verify_callback(ssl_context, Some(verify_callback), collector.cast_mut().cast());

        // curl sets SSL_VERIFY_NONE and looks at the verification result once the handshake is done. Then a host name
        // mismatch found during verification has to fail the handshake.
        if (*collector).checks_host_name.get() {
            SSL_CTX_set_verify(ssl_context, SSL_VERIFY_PEER, SSL_CTX_get_verify_callback(ssl_context));
        }
    }
}

#[cfg(test)]
mod tests {
    use core::ffi::c_char;

    // NB: This is what links OpenSSL's libcrypto into the tests.
    use libcrypto_rust as _;

    use super::*;

    // Generated certificate fixtures (EC/prime256v1, fixed validity 2020-2050):
    // - LEAF: subject CN "leaf.aia.test"; AIA extension with one http caIssuers URL, one https caIssuers URL, one http
    //   OCSP URL.
    // - CA: self-signed "AIA Test Root CA"; no AIA extension.
    // - MANY: subject CN "many.aia.test"; AIA extension carrying six http caIssuers URLs.
    // - PKCS7_TWO_CERTS: a PKCS#7 "certs-only" bundle containing [CA, leaf].
    const LEAF_DER_BASE64: &str = "MIIBnTCCAUSgAwIBAgIBAjAKBggqhkjOPQQDAjAbMRkwFwYDVQQDDBBBSUEgVGVzdCBSb290IENBMCAXDTIwMDEwMTAwMDAwMFoYDzIwNTAwMTAxMDAwMDAwWjAYMRYwFAYDVQQDDA1sZWFmLmFpYS50ZXN0MFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEYsSP5b9NEG+zYqFyllVmL2kHe/eNXc0XUsRDFdTEBEFxn7I2cT7f8h8yjcrf63UgeEToVHWW5ySz1tzdbzCk9aN6MHgwdgYIKwYBBQUHAQEEajBoMCIGCCsGAQUFBzAChhZodHRwOi8vYWlhLnRlc3QvY2EuY3J0MCMGCCsGAQUFBzAChhdodHRwczovL2FpYS50ZXN0L2NhLmNydDAdBggrBgEFBQcwAYYRaHR0cDovL29jc3AudGVzdC8wCgYIKoZIzj0EAwIDRwAwRAIgR3a5MGrx7BBesYV8arbwfeBIprTELDzniCerSZuyHjgCIHn480IuXwqGJBJcBwqwvFcyRLEnfVI1HqmkCDElMA3C";
    const CA_DER_BASE64: &str = "MIIBODCB4KADAgECAgEBMAoGCCqGSM49BAMCMBsxGTAXBgNVBAMMEEFJQSBUZXN0IFJvb3QgQ0EwIBcNMjAwMTAxMDAwMDAwWhgPMjA1MDAxMDEwMDAwMDBaMBsxGTAXBgNVBAMMEEFJQSBUZXN0IFJvb3QgQ0EwWTATBgcqhkjOPQIBBggqhkjOPQMBBwNCAAQvFaFCRjw2v74zuhfRNy6CQSj16eQo3DvL5UjoJo6Ic+jlA/En7yPQWBTdksQFW/3mxWqeoSShdsEzEVEkC84toxMwETAPBgNVHRMBAf8EBTADAQH/MAoGCCqGSM49BAMCA0cAMEQCIFcoD2A6nwl2nz8sgjQUl1h/vEmP2ou36HfWDjHNrUDBAiBuf54FrlwV+CbAPcABgP5ktbYmt7Ho0zaKWSuDSI/EeA==";
    const MANY_DER_BASE64: &str = "MIICGTCCAb+gAwIBAgIBAjAKBggqhkjOPQQDAjAbMRkwFwYDVQQDDBBBSUEgVGVzdCBSb290IENBMCAXDTIwMDEwMTAwMDAwMFoYDzIwNTAwMTAxMDAwMDAwWjAYMRYwFAYDVQQDDA1tYW55LmFpYS50ZXN0MFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAExI4Mkk2uxbNU9fEXyoU9VSo172CiHbWDDbRkOhesAmAJHuBTleAkmTLAEWugT6bILtQTKCq5GldbYwMrHMJ2PaOB9DCB8TCB7gYIKwYBBQUHAQEEgeEwgd4wIwYIKwYBBQUHMAKGF2h0dHA6Ly9haWEudGVzdC9jYTAuY3J0MCMGCCsGAQUFBzAChhdodHRwOi8vYWlhLnRlc3QvY2ExLmNydDAjBggrBgEFBQcwAoYXaHR0cDovL2FpYS50ZXN0L2NhMi5jcnQwIwYIKwYBBQUHMAKGF2h0dHA6Ly9haWEudGVzdC9jYTMuY3J0MCMGCCsGAQUFBzAChhdodHRwOi8vYWlhLnRlc3QvY2E0LmNydDAjBggrBgEFBQcwAoYXaHR0cDovL2FpYS50ZXN0L2NhNS5jcnQwCgYIKoZIzj0EAwIDSAAwRQIgGwvZA7qgH9wcYmBZGRbWDbdsKQ7vbzyt27lQkobpVOgCIQCZZz5VBu6Ycv7e7i44STvL7tpiu2CeTqq5WQk6ZSvH+g==";
    const PKCS7_TWO_CERTS_BASE64: &str = "MIIDCAYJKoZIhvcNAQcCoIIC+TCCAvUCAQExADALBgkqhkiG9w0BBwGgggLdMIIBODCB4KADAgECAgEBMAoGCCqGSM49BAMCMBsxGTAXBgNVBAMMEEFJQSBUZXN0IFJvb3QgQ0EwIBcNMjAwMTAxMDAwMDAwWhgPMjA1MDAxMDEwMDAwMDBaMBsxGTAXBgNVBAMMEEFJQSBUZXN0IFJvb3QgQ0EwWTATBgcqhkjOPQIBBggqhkjOPQMBBwNCAAQvFaFCRjw2v74zuhfRNy6CQSj16eQo3DvL5UjoJo6Ic+jlA/En7yPQWBTdksQFW/3mxWqeoSShdsEzEVEkC84toxMwETAPBgNVHRMBAf8EBTADAQH/MAoGCCqGSM49BAMCA0cAMEQCIFcoD2A6nwl2nz8sgjQUl1h/vEmP2ou36HfWDjHNrUDBAiBuf54FrlwV+CbAPcABgP5ktbYmt7Ho0zaKWSuDSI/EeDCCAZ0wggFEoAMCAQICAQIwCgYIKoZIzj0EAwIwGzEZMBcGA1UEAwwQQUlBIFRlc3QgUm9vdCBDQTAgFw0yMDAxMDEwMDAwMDBaGA8yMDUwMDEwMTAwMDAwMFowGDEWMBQGA1UEAwwNbGVhZi5haWEudGVzdDBZMBMGByqGSM49AgEGCCqGSM49AwEHA0IABGLEj+W/TRBvs2KhcpZVZi9pB3v3jV3NF1LEQxXUxARBcZ+yNnE+3/IfMo3K3+t1IHhE6FR1lucks9bc3W8wpPWjejB4MHYGCCsGAQUFBwEBBGowaDAiBggrBgEFBQcwAoYWaHR0cDovL2FpYS50ZXN0L2NhLmNydDAjBggrBgEFBQcwAoYXaHR0cHM6Ly9haWEudGVzdC9jYS5jcnQwHQYIKwYBBQUHMAGGEWh0dHA6Ly9vY3NwLnRlc3QvMAoGCCqGSM49BAMCA0cAMEQCIEd2uTBq8ewQXrGFfGq28H3gSKa0xCw854gnq0mbsh44AiB5+PNCLl8KhiQSXAcKsLxXMkSxJ31SNR6ppAgxJTANwjEA";
    const CA_PEM: &str = "-----BEGIN CERTIFICATE-----
MIIBODCB4KADAgECAgEBMAoGCCqGSM49BAMCMBsxGTAXBgNVBAMMEEFJQSBUZXN0
IFJvb3QgQ0EwIBcNMjAwMTAxMDAwMDAwWhgPMjA1MDAxMDEwMDAwMDBaMBsxGTAX
BgNVBAMMEEFJQSBUZXN0IFJvb3QgQ0EwWTATBgcqhkjOPQIBBggqhkjOPQMBBwNC
AAQvFaFCRjw2v74zuhfRNy6CQSj16eQo3DvL5UjoJo6Ic+jlA/En7yPQWBTdksQF
W/3mxWqeoSShdsEzEVEkC84toxMwETAPBgNVHRMBAf8EBTADAQH/MAoGCCqGSM49
BAMCA0cAMEQCIFcoD2A6nwl2nz8sgjQUl1h/vEmP2ou36HfWDjHNrUDBAiBuf54F
rlwV+CbAPcABgP5ktbYmt7Ho0zaKWSuDSI/EeA==
-----END CERTIFICATE-----";

    fn decode_base64(base64: &str) -> Vec<u8> {
        const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut bytes = Vec::new();
        let mut bits = 0u32;
        let mut bit_count = 0;
        for character in base64.bytes().filter(|&character| character != b'=') {
            let value = ALPHABET
                .iter()
                .position(|&candidate| candidate == character)
                .expect("a fixture is in the base64 alphabet");
            bits = (bits << 6) | value as u32;
            bit_count += 6;
            if bit_count >= 8 {
                bit_count -= 8;
                bytes.push((bits >> bit_count) as u8);
            }
        }
        bytes
    }

    fn parse_der(base64: &str) -> Certificate {
        let mut certificates = parse_certificates(&decode_base64(base64));
        assert_eq!(certificates.len(), 1);
        certificates.remove(0)
    }

    fn subject_common_name(certificate: &Certificate) -> String {
        let mut buffer = [0 as c_char; 256];
        // SAFETY: The certificate is alive, and the text is written within the buffer, with a NUL after it.
        unsafe {
            X509_NAME_get_text_by_NID(
                X509_get_subject_name(certificate.as_ptr()),
                NID_commonName,
                buffer.as_mut_ptr(),
                buffer.len() as c_int,
            );
            CStr::from_ptr(buffer.as_ptr()).to_string_lossy().into_owned()
        }
    }

    #[test]
    fn ca_issuers_urls_returns_only_http_ca_issuers() {
        // Of the three access descriptions, only the http caIssuers URL is returned: The https caIssuers URL is skipped
        // (fetching over TLS would itself need verification), and the OCSP URL isn't a caIssuers entry.
        let leaf = parse_der(LEAF_DER_BASE64);
        assert_eq!(ca_issuers_urls(&leaf), ["http://aia.test/ca.crt"]);
    }

    #[test]
    fn ca_issuers_urls_is_capped() {
        // The certificate carries six http caIssuers URLs; extraction is capped at five.
        let many = parse_der(MANY_DER_BASE64);
        assert_eq!(ca_issuers_urls(&many).len(), 5);
    }

    #[test]
    fn ca_issuers_urls_empty_without_extension() {
        let ca = parse_der(CA_DER_BASE64);
        assert!(ca_issuers_urls(&ca).is_empty());
    }

    #[test]
    fn parse_certificates_reads_der() {
        let certificates = parse_certificates(&decode_base64(LEAF_DER_BASE64));
        assert_eq!(certificates.len(), 1);
        assert_eq!(subject_common_name(&certificates[0]), "leaf.aia.test");
    }

    #[test]
    fn parse_certificates_reads_pkcs7_certs_only_bundle() {
        // A PKCS#7 "certs-only" response can carry more than one certificate; all are returned.
        let certificates = parse_certificates(&decode_base64(PKCS7_TWO_CERTS_BASE64));
        assert_eq!(certificates.len(), 2);
    }

    #[test]
    fn parse_certificates_reads_pem() {
        let certificates = parse_certificates(CA_PEM.as_bytes());
        assert_eq!(certificates.len(), 1);
        assert_eq!(subject_common_name(&certificates[0]), "AIA Test Root CA");
    }

    #[test]
    fn parse_certificates_rejects_garbage() {
        assert!(parse_certificates(b"this is not a certificate").is_empty());
    }

    #[test]
    fn parse_certificates_handles_degenerate_pkcs7_without_crashing() {
        // A PKCS#7 SignedData whose (OPTIONAL) content is absent decodes with a NULL content pointer; parsing must not
        // dereference it. Body: SEQUENCE { OBJECT IDENTIFIER signedData } with no content.
        const DEGENERATE_PKCS7: [u8; 13] = [
            0x30, 0x0B, 0x06, 0x09, 0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x07, 0x02,
        ];
        assert!(parse_certificates(&DEGENERATE_PKCS7).is_empty());
    }

    #[test]
    fn fetched_intermediates_stay_with_the_requests_that_fetched_them() {
        let first = AiaCollector::new(false, String::new(), 0);
        let second = AiaCollector::new(true, String::new(), 0);
        let unrelated = AiaCollector::new(false, String::new(), 0);
        let collectors = [first.clone(), second.clone()];

        assert!(add_fetched_aia_intermediates(
            &decode_base64(PKCS7_TWO_CERTS_BASE64),
            &collectors
        ));
        assert_eq!(first.fetched_intermediates.borrow().len(), 2);
        assert_eq!(second.fetched_intermediates.borrow().len(), 2);
        assert!(unrelated.fetched_intermediates.borrow().is_empty());

        assert!(!add_fetched_aia_intermediates(
            b"this is not a certificate",
            &collectors
        ));
        assert_eq!(first.fetched_intermediates.borrow().len(), 2);
    }
}
