/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Verification of the certificates of servers: fetching the intermediates that a server left out of its chain, which
//! its certificates name in their Authority Information Access (AIA) extension, and applying the exceptions that the
//! user granted.

use core::ffi::{c_int, c_long, c_void};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::{LazyLock, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use crate::certificate_exceptions::has_certificate_exception;
use crate::ipc_types::Requests_CertificateError;
use crate::openssl::{self, Certificate, CertificateRef, VerificationContext};
use crate::openssl_sys::*;

// A certificate rarely names more than a couple of caIssuers URLs. Any beyond this many are ignored.
const MAX_CA_ISSUERS_URLS_PER_CERTIFICATE: usize = 5;

// On macOS, OpenSSL's trust store lacks the roots that only the Keychain trusts, so OpenSSL cannot tell whether an
// issuer is really missing or a root is really untrusted. SecTrust decides that after the handshake, and fetches
// missing intermediates, unless OpenSSL already verified the certificate.
const OPENSSL_TRUST_STORE_IS_AUTHORITATIVE: bool = !cfg!(target_os = "macos");

// Upper bound on the process-wide cache of fetched intermediates, so that a long-lived process that visits many
// misconfigured sites can't grow it without limit.
const MAX_CACHED_INTERMEDIATES: usize = 256;

// How long a caIssuers URL whose fetch failed is remembered, before we're willing to try it again.
const FAILED_URL_RETRY_INTERVAL: Duration = Duration::from_secs(300);

// Upper bound on the negative cache of failed URLs, so that a page hitting many distinct dead caIssuers URLs can't
// grow it without limit.
const MAX_FAILED_URLS: usize = 1024;

/// Whose certificate a TLS connection verifies.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Peer {
    Site,
    Proxy,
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

    /// Whether the last TLS connection made is one to the proxy, whose certificate exceptions never apply to.
    pub is_connecting_to_proxy: Cell<bool>,

    /// Whether OpenSSL fails the handshake when verification refuses a certificate. Otherwise, curl looks at the result
    /// of the verification once the handshake is done.
    pub refusal_fails_handshake: Cell<bool>,

    /// Whether the last verification refused a certificate, and so failed the handshake.
    pub has_failed_handshake: Cell<bool>,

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
            is_connecting_to_proxy: Cell::new(false),
            refusal_fails_handshake: Cell::new(false),
            has_failed_handshake: Cell::new(false),
            rejected_certificate: RefCell::default(),
            #[cfg(target_os = "macos")]
            chain_for_system_verifier: RefCell::default(),
        })
    }

    /// Forgets what the last verification refused, ahead of another attempt.
    pub fn clear_rejection(&self) {
        self.has_failed_handshake.set(false);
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
fn ca_issuers_urls(certificate: CertificateRef<'_>) -> Vec<String> {
    certificate
        .ca_issuers_locations()
        .into_iter()
        .filter(|url| {
            url.get(..7)
                .is_some_and(|scheme| scheme.eq_ignore_ascii_case(b"http://"))
        })
        // NB: A URL is an IA5String, which only holds ASCII. One that holds anything else names nothing to fetch.
        .filter_map(|url| String::from_utf8(url).ok())
        .take(MAX_CA_ISSUERS_URLS_PER_CERTIFICATE)
        .collect()
}

/// Where the missing issuer can be fetched, if that's what the last verification failed for. Fetching can't repair any
/// other failure.
pub fn missing_issuer_urls(context: &VerificationContext<'_>) -> Vec<String> {
    match context.error() {
        X509_V_ERR_UNABLE_TO_GET_ISSUER_CERT | X509_V_ERR_UNABLE_TO_GET_ISSUER_CERT_LOCALLY => {
            context.current_certificate().map(ca_issuers_urls).unwrap_or_default()
        }
        _ => Vec::new(),
    }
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
    // Each decoder is tried in turn, so a failure of one is expected rather than exceptional.
    if let Some(certificate) = Certificate::from_der(body) {
        return vec![certificate];
    }
    let certificates = openssl::certificates_from_pkcs7(body);
    if !certificates.is_empty() {
        return certificates;
    }
    openssl::certificates_from_pem(body)
}

/// Gives every collector the certificates in the body. Returns whether the body yielded a certificate.
pub fn add_fetched_aia_intermediates(body: &[u8], collectors: &[Rc<AiaCollector>]) -> bool {
    let certificates = parse_certificates(body);
    for certificate in &certificates {
        for collector in collectors {
            collector.fetched_intermediates.borrow_mut().push(certificate.clone());
        }
    }
    !certificates.is_empty()
}

fn contains_certificate(certificates: &[Certificate], certificate: CertificateRef<'_>) -> bool {
    certificates
        .iter()
        .any(|candidate| candidate.as_ref().is_same_as(certificate))
}

/// Lets every chain be built with the fetched intermediates that the chain of this verification was built with.
fn promote_fetched_intermediates(context: &VerificationContext<'_>, collector: &AiaCollector) {
    let fetched_intermediates = collector.fetched_intermediates.borrow();
    let mut state = shared_state(collector.is_private);
    let cache = &mut state.intermediate_cache;

    for certificate in context.chain().iter() {
        if !contains_certificate(&fetched_intermediates, certificate) || contains_certificate(cache, certificate) {
            continue;
        }

        if cache.len() >= MAX_CACHED_INTERMEDIATES {
            cache.remove(0);
        }
        cache.push(certificate.to_owned());
    }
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
            _ => self.add_unnamed_error(&openssl::verification_error_string(verify_error)),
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

    #[cfg(target_os = "macos")]
    fn add_system_verdict(&mut self, leaf: CertificateRef<'_>, intermediates: &[CertificateRef<'_>]) {
        let verdict = crate::system_trust_macos::system_trust_verdict(leaf, intermediates);
        self.errors
            .insert(verdict.errors.difference(Requests_CertificateError::OTHER));
        if verdict.errors.has_flag(Requests_CertificateError::OTHER) {
            self.add_unnamed_error(&verdict.details);
        }
        self.is_decided_by_system_verifier = false;
    }
}

/// Verifies past OpenSSL's first error so that the user can review all failures, including checks that an untrusted
/// chain would skip, such as certificate purpose. `result` is what the verification of `context` returned for `leaf`.
fn verification_failure(
    context: &VerificationContext<'_>,
    result: c_int,
    leaf: CertificateRef<'_>,
    host: &str,
) -> VerificationFailure {
    let mut failure = VerificationFailure {
        errors: Requests_CertificateError::NONE,
        details: String::new(),
        is_decided_by_system_verifier: false,
    };

    if result <= 0 {
        context.verify_past_errors(|verify_error| failure.add(verify_error));

        // Preserve the original failure if the second pass recorded none, or can't have found it.
        let original_error = context.error();
        if original_error == X509_V_ERR_CERT_REJECTED
            || (failure.errors.is_none() && !failure.is_decided_by_system_verifier)
        {
            failure.add(if original_error == X509_V_OK {
                X509_V_ERR_UNSPECIFIED
            } else {
                original_error
            });
        }
    }

    // curl only checks the name once the handshake is done, and doesn't say that it was the name that failed.
    if !host.is_empty() && !leaf.matches_host(host) {
        failure.errors.insert(Requests_CertificateError::NAME_MISMATCH);
    }

    failure
}

/// Returns whether an exception covers all failures. Otherwise records the rejected certificate and its errors for
/// review. `result` is what the verification of `context` returned.
fn apply_certificate_exception(context: &VerificationContext<'_>, result: c_int, collector: &AiaCollector) -> bool {
    collector.clear_rejection();

    let Some(leaf) = context.certificate() else {
        return false;
    };

    #[cfg_attr(not(target_os = "macos"), expect(unused_mut))]
    let mut failure = verification_failure(context, result, leaf, &collector.host);
    if result > 0 && failure.errors.is_none() {
        return false;
    }

    let fingerprint = leaf.fingerprint();
    if fingerprint.is_empty() {
        return false;
    }

    if failure.is_decided_by_system_verifier {
        #[cfg(not(target_os = "macos"))]
        return false;

        #[cfg(target_os = "macos")]
        {
            let intermediates: Vec<CertificateRef<'_>> = context.untrusted().iter().collect();
            // An exception bypasses curl's system verification, so ask here first. Otherwise, curl asks after the
            // handshake and we collect the reasons only if it fails.
            if collector.checks_host_name.get() {
                failure.add_system_verdict(leaf, &intermediates);
                if failure.errors.is_none() {
                    return false;
                }
            } else {
                let certificates = std::iter::once(leaf)
                    .chain(intermediates)
                    .map(CertificateRef::to_owned)
                    .collect();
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
        context.set_error(X509_V_OK);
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
        let intermediates: Vec<CertificateRef<'_>> = intermediates.iter().map(Certificate::as_ref).collect();
        failure.add_system_verdict(leaf.as_ref(), &intermediates);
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
unsafe extern "C" fn verify_site_callback(context: *mut X509_STORE_CTX, collector_data: *mut c_void) -> c_int {
    // SAFETY: OpenSSL passes what verify_callback() asks for.
    unsafe { verify_callback(context, collector_data, Peer::Site) }
}

/// As verify_site_callback(), for connections to a proxy.
unsafe extern "C" fn verify_proxy_callback(context: *mut X509_STORE_CTX, collector_data: *mut c_void) -> c_int {
    // SAFETY: OpenSSL passes what verify_callback() asks for.
    unsafe { verify_callback(context, collector_data, Peer::Proxy) }
}

/// # Safety
/// `context` and `collector_data` must be what OpenSSL passed to a callback that apply_aia_verification() installed.
unsafe fn verify_callback(context: *mut X509_STORE_CTX, collector_data: *mut c_void, peer: Peer) -> c_int {
    // SAFETY: OpenSSL passes a live context, which nothing else uses until this returns. The argument is null or the
    //         collector that apply_aia_verification() installed this callback with, which the SSL_CTX that verifies
    //         keeps a reference to.
    let (context, collector) = unsafe {
        (
            VerificationContext::from_ptr(context),
            collector_data.cast::<AiaCollector>().as_ref(),
        )
    };
    let Some(mut context) = context else {
        return 0;
    };
    let result = verify(&mut context, collector, peer);
    if let Some(collector) = collector {
        collector
            .has_failed_handshake
            .set(result == 0 && collector.refusal_fails_handshake.get());
    }
    result
}

/// Returns what a certificate verification callback does: 1 if the handshake may go on, and 0 if not.
fn verify(context: &mut VerificationContext<'_>, collector: Option<&AiaCollector>, peer: Peer) -> c_int {
    let is_private = collector.is_some_and(|collector| collector.is_private);
    // The exceptions and the host name in the collector are those of the site.
    let site_collector = collector.filter(|_| peer == Peer::Site);

    // Offer the fetched intermediates and those of the system next to the certificates the server sent, as untrusted
    // material to build paths with.
    // NB: The verification must not find the cache locked, so it gets references of its own.
    let mut untrusted = shared_state(is_private).intermediate_cache.clone();
    if let Some(collector) = collector {
        untrusted.extend(collector.fetched_intermediates.borrow().iter().cloned());
    }

    // Reverification needs the fetched intermediates before they are removed from the context.
    let intermediates = crate::tls::intermediates_of_system();
    let ((mut result, accepted_by_exception), missing_issuer_urls) =
        intermediates.verify(context, &untrusted, |context, result| {
            let accepted_by_exception =
                site_collector.is_some_and(|collector| apply_certificate_exception(context, result, collector));
            (result, accepted_by_exception)
        });
    drop(untrusted);
    if accepted_by_exception {
        result = 1;
    }

    let checks_host_name = site_collector.is_some_and(|collector| collector.checks_host_name.get());

    // Only the certificate the user trusted may name another host. Fail the handshake for any other, as on macOS curl
    // would otherwise go on to verify the chain with SecTrust, which then doesn't check the name either.
    if let Some(collector) = site_collector
        && checks_host_name
        && !accepted_by_exception
        && !context
            .certificate()
            .is_some_and(|leaf| leaf.matches_host(&collector.host))
    {
        if result > 0 {
            context.set_error(X509_V_ERR_HOSTNAME_MISMATCH);
        }
        return 0;
    }

    // A chain that only passes because the user made an exception for its certificate says nothing about its
    // intermediates, so those stay out of the cache that every other chain is built with.
    if let Some(collector) = collector
        && result > 0
        && !accepted_by_exception
        && !collector.fetched_intermediates.borrow().is_empty()
    {
        promote_fetched_intermediates(context, collector);
    }

    if let Some(collector) = collector
        && result <= 0
        && OPENSSL_TRUST_STORE_IS_AUTHORITATIVE
    {
        let mut state = shared_state(is_private);
        let mut pending_urls = collector.pending_urls.borrow_mut();
        for url in missing_issuer_urls {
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

/// Accepts certificates of the site with user exceptions, and otherwise records the rejected certificate and its errors
/// in the collector. A certificate of the proxy gets neither.
///
/// During verification, any certificate whose issuer we can't find locally or in the cache of fetched intermediates
/// has its caIssuers URLs appended to the collector's pending URLs (skipping ones already attempted or recently known
/// dead).
///
/// # Safety
/// `ssl_context` must be a live SSL context, and `collector` must point into a live `Rc<AiaCollector>`.
pub unsafe fn apply_aia_verification(ssl_context: *mut SSL_CTX, collector: *const AiaCollector, peer: Peer) {
    // The ex-data slot owns the reference taken here, and collector_ex_data_free() releases it when the SSL_CTX goes
    // away. On a failed set, the pointer isn't stored, so nothing would ever release it. Hand it back here.
    // SAFETY: The caller gave a live context and a collector that an Rc owns. The slot only ever holds a collector
    //         with a reference of its own, and the callback's argument is that same collector, which the slot keeps
    //         alive for as long as the context can verify.
    unsafe {
        Rc::increment_strong_count(collector);
        if SSL_CTX_set_ex_data(ssl_context, collector_ex_data_index(), collector.cast_mut().cast()) != 1 {
            Rc::decrement_strong_count(collector);
            #[cfg(windows)]
            apply_verification_without_aia(ssl_context);
            return;
        }
        let callback = match peer {
            Peer::Site => verify_site_callback,
            Peer::Proxy => verify_proxy_callback,
        };
        SSL_CTX_set_cert_verify_callback(ssl_context, Some(callback), collector.cast_mut().cast());
        (*collector).is_connecting_to_proxy.set(peer == Peer::Proxy);

        // The verify mode may be SSL_VERIFY_NONE, with curl only looking at the verification result once the handshake
        // is done. Then a host name mismatch found during verification has to fail the handshake.
        if peer == Peer::Site && (*collector).checks_host_name.get() {
            SSL_CTX_set_verify(ssl_context, SSL_VERIFY_PEER, SSL_CTX_get_verify_callback(ssl_context));
        }
        (*collector)
            .refusal_fails_handshake
            .set(SSL_CTX_get_verify_mode(ssl_context) != SSL_VERIFY_NONE);
    }
}

/// Has an SSL context without AIA state verify certificates in the same way.
///
/// # Safety
/// `ssl_context` must be a live SSL context.
#[cfg(windows)]
pub unsafe fn apply_verification_without_aia(ssl_context: *mut SSL_CTX) {
    // SAFETY: The caller gave a live context, and the callback takes a null collector.
    unsafe { SSL_CTX_set_cert_verify_callback(ssl_context, Some(verify_site_callback), std::ptr::null_mut()) };
}

#[cfg(test)]
pub(crate) mod tests {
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

    pub(crate) fn decode_base64(base64: &str) -> Vec<u8> {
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

    #[test]
    fn ca_issuers_urls_returns_only_http_ca_issuers() {
        // Of the three access descriptions, only the http caIssuers URL is returned: The https caIssuers URL is skipped
        // (fetching over TLS would itself need verification), and the OCSP URL isn't a caIssuers entry.
        let leaf = parse_der(LEAF_DER_BASE64);
        assert_eq!(ca_issuers_urls(leaf.as_ref()), ["http://aia.test/ca.crt"]);
    }

    #[test]
    fn ca_issuers_urls_is_capped() {
        // The certificate carries six http caIssuers URLs; extraction is capped at five.
        let many = parse_der(MANY_DER_BASE64);
        assert_eq!(ca_issuers_urls(many.as_ref()).len(), 5);
    }

    #[test]
    fn ca_issuers_urls_empty_without_extension() {
        let ca = parse_der(CA_DER_BASE64);
        assert!(ca_issuers_urls(ca.as_ref()).is_empty());
    }

    #[test]
    fn parse_certificates_reads_der() {
        let certificates = parse_certificates(&decode_base64(LEAF_DER_BASE64));
        assert_eq!(certificates.len(), 1);
        assert_eq!(certificates[0].as_ref().subject_common_name(), "leaf.aia.test");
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
        assert_eq!(certificates[0].as_ref().subject_common_name(), "AIA Test Root CA");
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
