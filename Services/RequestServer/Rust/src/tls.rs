/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the service offers in its TLS handshakes, and how it has libcurl verify the certificates of servers.

use core::ffi::{CStr, c_int, c_void};
use std::collections::HashSet;
use std::ffi::CString;
use std::rc::Rc;
#[cfg(windows)]
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

#[cfg(windows)]
use crate::aia::apply_verification_without_aia;
use crate::aia::{AiaCollector, Peer, apply_aia_verification, missing_issuer_urls};
use crate::certificate_exceptions::has_any_certificate_exception;
use crate::curl::{self, Easy};
use crate::curl_sys::*;
#[cfg(any(windows, test))]
use crate::openssl::CertificateStore;
use crate::openssl::{Certificate, CertificateRef, VerificationContext, clear_errors};
use crate::openssl_sys::*;

// The cipher suites that browsers offer, in their order of preference.
const TLS13_CIPHER_SUITES: [&str; 3] = [
    "TLS_AES_128_GCM_SHA256",
    "TLS_AES_256_GCM_SHA384",
    "TLS_CHACHA20_POLY1305_SHA256",
];

const TLS12_CIPHER_SUITES: [&str; 12] = [
    "ECDHE-ECDSA-AES128-GCM-SHA256",
    "ECDHE-RSA-AES128-GCM-SHA256",
    "ECDHE-ECDSA-AES256-GCM-SHA384",
    "ECDHE-RSA-AES256-GCM-SHA384",
    "ECDHE-ECDSA-CHACHA20-POLY1305",
    "ECDHE-RSA-CHACHA20-POLY1305",
    // Servers that support none of the suites above need one of these.
    "ECDHE-RSA-AES128-SHA",
    "ECDHE-RSA-AES256-SHA",
    "AES128-GCM-SHA256",
    "AES256-GCM-SHA384",
    "AES128-SHA",
    "AES256-SHA",
];

struct CipherSuiteLists {
    tls13: CString,
    tls12: CString,
}

/// The host's OpenSSL configuration can disable cipher suites, and we leave those out of what we offer.
fn enabled_cipher_suites() -> &'static CipherSuiteLists {
    static LISTS: OnceLock<CipherSuiteLists> = OnceLock::new();
    LISTS.get_or_init(|| {
        let mut enabled_names: Vec<&'static [u8]> = Vec::new();
        // SAFETY: The context is freed here once its cipher suites are read. The stack of cipher suites belongs to
        //         the context, and each of its entries is a cipher suite that OpenSSL keeps for as long as the process
        //         lives, as it does the name of each.
        unsafe {
            let context = SSL_CTX_new(TLS_client_method());
            if !context.is_null() {
                let enabled = SSL_CTX_get_ciphers(context);
                for i in 0..stack_length(enabled) {
                    let name = SSL_CIPHER_get_name(OPENSSL_sk_value(enabled, i).cast());
                    enabled_names.push(CStr::from_ptr(name).to_bytes());
                }
                SSL_CTX_free(context);
            }
        }

        let join_enabled = |cipher_suites: &[&str]| {
            let names: Vec<&str> = cipher_suites
                .iter()
                .copied()
                .filter(|cipher_suite| enabled_names.contains(&cipher_suite.as_bytes()))
                .collect();
            CString::new(names.join(":")).expect("the names of cipher suites hold no NUL")
        };
        CipherSuiteLists {
            tls13: join_enabled(&TLS13_CIPHER_SUITES),
            tls12: join_enabled(&TLS12_CIPHER_SUITES),
        }
    })
}

/// Reads what the handshakes need from the system. OpenSSL reads its configuration for this, which the sandbox may not
/// allow later, so this has to be called before the sandbox is applied.
pub fn initialize(uses_custom_root_certificates: bool) {
    USES_CUSTOM_ROOT_CERTIFICATES.store(uses_custom_root_certificates, Ordering::Relaxed);
    let _ = enabled_cipher_suites();
}

/// Whether the service was told which root certificates to trust, in place of those that the system trusts.
static USES_CUSTOM_ROOT_CERTIFICATES: AtomicBool = AtomicBool::new(false);

/// curl parses the system's root certificates for every connection on macOS, because it keeps its store cache off when
/// verifying through the system trust APIs, and the parsed store costs about 1 MiB for as long as the connection lives.
/// So all connections share one parsed store, replaced as often as curl would replace a store it caches.
///
/// # Safety
/// `ssl_context` must be a live SSL context.
#[cfg(target_os = "macos")]
unsafe fn share_certificate_store(ssl_context: *mut SSL_CTX) {
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    struct SharedStore {
        store: *mut X509_STORE,
        expiry: Instant,
    }
    // SAFETY: OpenSSL counts the references to a store atomically, and locks the store when it reads it.
    unsafe impl Send for SharedStore {}

    const SHARED_STORE_LIFETIME: Duration = Duration::from_secs(24 * 60 * 60);
    static SHARED_STORE: Mutex<Option<SharedStore>> = Mutex::new(None);

    // NB: A custom certificate is only trusted by the handles that set it, so those handles can't share a store.
    if USES_CUSTOM_ROOT_CERTIFICATES.load(Ordering::Relaxed) {
        return;
    }

    let now = Instant::now();
    let mut shared_store = SHARED_STORE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    // SAFETY: The caller gave a live context, which keeps its store alive, and the shared store holds a reference to
    //         the store that it names.
    unsafe {
        match &*shared_store {
            Some(shared) if now < shared.expiry => {
                // NB: The SSL_CTX takes over the reference, and frees the store curl just parsed for it.
                if X509_STORE_up_ref(shared.store) == 1 {
                    SSL_CTX_set_cert_store(ssl_context, shared.store);
                }
            }
            _ => {
                // NB: curl ignores errors when it loads the store. An empty store stays with this connection only,
                //     and the next connection tries again.
                let store = SSL_CTX_get_cert_store(ssl_context);
                if store.is_null()
                    || OPENSSL_sk_num(X509_STORE_get0_objects(store)) == 0
                    || X509_STORE_up_ref(store) != 1
                {
                    return;
                }
                if let Some(expired) = shared_store.replace(SharedStore {
                    store,
                    expiry: now + SHARED_STORE_LIFETIME,
                }) {
                    X509_STORE_free(expired.store);
                }
            }
        }
    }
}

/// Extracts the OpenSSL version from the `ssl_version` string of `curl_version_info()`.
fn openssl_version_from_curl_ssl_version(ssl_version: &str) -> Option<&str> {
    // MultiSSL builds list every backend and parenthesize the inactive ones, in no particular order.
    ssl_version
        .split(' ')
        .find_map(|backend| backend.strip_prefix("OpenSSL/"))
}

fn openssl_version_used_by_curl() -> Option<&'static str> {
    let ssl_version = curl::version_info().ssl_version;
    if ssl_version.is_null() {
        return None;
    }
    // SAFETY: The strings in libcurl's description of itself live as long as the process.
    let ssl_version = unsafe { CStr::from_ptr(ssl_version) };
    openssl_version_from_curl_ssl_version(ssl_version.to_str().ok()?)
}

/// Our SSL context callbacks require OpenSSL's SSL_CTX.
fn curl_uses_openssl() -> bool {
    // Those callbacks change curl's SSL_CTX through the OpenSSL we link, which only holds when curl uses that same
    // OpenSSL. A system curl can load another one, for instance once the system has moved on to a newer OpenSSL than
    // the one Ladybird was built against. Both are then loaded, and the structures of one handed to the other corrupt
    // memory, so leave curl's SSL_CTX alone in that case.
    static USES_OPENSSL: OnceLock<bool> = OnceLock::new();
    *USES_OPENSSL.get_or_init(|| {
        let Some(curl_openssl_version) = openssl_version_used_by_curl() else {
            return false;
        };

        // The Browser tells the user about this as well, from what the system probe found.
        // SAFETY: These only read the version of the OpenSSL that is linked.
        let our_openssl_version = unsafe {
            format!(
                "{}.{}.{}",
                OPENSSL_version_major(),
                OPENSSL_version_minor(),
                OPENSSL_version_patch()
            )
        };
        if curl_openssl_version != our_openssl_version {
            ak::warnln!(
                "RequestServer: curl uses OpenSSL {curl_openssl_version}, but Ladybird uses OpenSSL {our_openssl_version}. Ladybird has to be rebuilt against the OpenSSL that curl uses, until then it leaves curl's TLS configuration as it is."
            );
            return false;
        }
        true
    })
}

fn supports_https_proxies() -> bool {
    curl::version_info().features & CURL_VERSION_HTTPS_PROXY != 0
}

/// Has the handle trust the root certificates in the file, for sites and proxies alike. Returns a `CURLcode`.
pub fn trust_root_certificates_in(easy: &Easy, certificate_path: &CStr) -> c_int {
    let result = easy.set_string(CURLOPT_CAINFO, certificate_path.to_bytes());
    if result != CURLE_OK || !supports_https_proxies() {
        return result;
    }
    easy.set_string(CURLOPT_PROXY_CAINFO, certificate_path.to_bytes())
}

/// Sets what the handle offers in its TLS handshakes. `configure_certificate_verification()` does this as well.
/// Returns a `CURLcode`.
pub fn configure_tls_handshake(easy: &Easy) -> c_int {
    // Other TLS backends read these options in a syntax of their own.
    static TLS_BACKEND_IS_OPENSSL: OnceLock<bool> = OnceLock::new();
    if !*TLS_BACKEND_IS_OPENSSL.get_or_init(|| openssl_version_used_by_curl().is_some()) {
        return CURLE_OK;
    }

    let supports_https_proxies = supports_https_proxies();
    let set_cipher_suites = |option, proxy_option, cipher_suites: &CStr| {
        // The host's configuration enables none of our cipher suites, so its own list stays.
        if cipher_suites.is_empty() {
            return CURLE_OK;
        }
        let result = easy.set_string(option, cipher_suites.to_bytes());
        if result != CURLE_OK || !supports_https_proxies {
            return result;
        }
        easy.set_string(proxy_option, cipher_suites.to_bytes())
    };

    let cipher_suites = enabled_cipher_suites();
    let result = set_cipher_suites(CURLOPT_TLS13_CIPHERS, CURLOPT_PROXY_TLS13_CIPHERS, &cipher_suites.tls13);
    if result != CURLE_OK {
        return result;
    }
    set_cipher_suites(
        CURLOPT_SSL_CIPHER_LIST,
        CURLOPT_PROXY_SSL_CIPHER_LIST,
        &cipher_suites.tls12,
    )
}

/// Has the handle make its TLS connections our way, short of how it verifies server certificates. Returns a
/// `CURLcode`.
pub fn configure_tls_without_certificate_verification(easy: &Easy) -> c_int {
    // SAFETY: The callback takes a null collector.
    let result = unsafe { easy.set_ssl_context_callback::<AiaCollector>(configure_ssl_context, None) };
    if result != CURLE_OK {
        return result;
    }
    configure_tls_handshake(easy)
}

/// Makes the handle verify server certificates our way: honoring the exceptions the user granted, and recording in
/// `collector` why a certificate was refused and where its missing issuers can be fetched. Returns a `CURLcode`.
pub fn configure_certificate_verification(easy: &Easy, collector: &Rc<AiaCollector>) -> c_int {
    let result = configure_tls_handshake(easy);
    if result != CURLE_OK {
        return result;
    }

    // libcurl calls the SSL context callback for connections to a proxy too, without saying so. So have it name the
    // highest TLS version for those alone, which changes nothing about them, and which peer_of() looks for.
    if supports_https_proxies() {
        let result = easy.set_long(CURLOPT_PROXY_SSLVERSION, CURL_SSLVERSION_MAX_TLSV1_3);
        if result != CURLE_OK {
            return result;
        }
    }

    // Exceptions may allow another host name, so our OpenSSL verifier must check names instead of curl.
    // Other backends keep curl's host name checks.
    collector
        .checks_host_name
        .set(curl_uses_openssl() && has_any_certificate_exception(&collector.host, collector.port));

    // SAFETY: The callback takes a collector.
    let result = unsafe { easy.set_ssl_context_callback(configure_ssl_context, Some(collector.clone())) };
    if result != CURLE_OK {
        return result;
    }
    easy.set_long(
        CURLOPT_SSL_VERIFYHOST,
        if collector.checks_host_name.get() { 0 } else { 2 },
    )
}

#[cfg(any(windows, test))]
pub(crate) struct WindowsCertificates {
    pub roots: Vec<(Vec<u8>, bool)>,
    pub intermediates: Vec<(Vec<u8>, bool)>,
    pub disallowed: HashSet<Vec<u8>>,
    /// Whether `roots` and `disallowed` have everything that Windows distrusts or limits.
    pub knows_all_restrictions: bool,
}

#[cfg(any(windows, test))]
pub(crate) fn mozilla_roots() -> impl Iterator<Item = &'static [u8]> {
    webpki_root_certs::TLS_SERVER_ROOT_CERTS.iter().map(AsRef::as_ref)
}

#[cfg(any(windows, test))]
impl WindowsCertificates {
    #[cfg(test)]
    pub fn new() -> Self {
        Self {
            roots: Vec::new(),
            intermediates: Vec::new(),
            disallowed: HashSet::new(),
            knows_all_restrictions: true,
        }
    }

    pub fn trusted<'a>(&self, roots: impl IntoIterator<Item = &'a [u8]>) -> Vec<Certificate> {
        // The bundle omits the CKA_NSS_SERVER_DISTRUST_AFTER dates in NSS's certdata.txt. Check these SHA-256
        // fingerprints against that file whenever webpki-root-certs changes.
        const EXCLUDED_ROOTS: [&str; 4] = [
            "2530cc8e98321502bad96f9b1fba1b099e2d299e0f4548bb914f363bc0d4531f", // Izenpe.com
            "57de0583efd2b26e0361da99da9df4648def7ee8441c3b728afa9bcde0f9b26a", // Firmaprofesional
            "40f6af0346a99aa1cd1d555a4e9cce62c7f9634603ee406615833dc8c8d00367", // emSign Root CA - G1
            "6c61dac3a2def031506be036d2a6fe401994fbd13df9c8d466599274c446ec98", // NetLock Arany, removed from NSS
        ];

        let mut trusted = Vec::new();
        let mut seen: HashSet<&[u8]> = self.disallowed.iter().map(Vec::as_slice).collect();
        for (der, allowed) in &self.roots {
            if *allowed
                && seen.insert(der.as_slice())
                && let Some(certificate) = Certificate::from_der(der)
            {
                trusted.push(certificate);
            }
        }

        // The bundle could have a root that Windows distrusts or limits.
        if !self.knows_all_restrictions {
            return trusted;
        }

        // An installed certificate that Windows won't use for servers mustn't come back through the bundle.
        let installed = self.roots.iter().chain(&self.intermediates);
        seen.extend(installed.filter(|(_, allowed)| !allowed).map(|(der, _)| der.as_slice()));
        for der in roots {
            if !seen.insert(der) {
                continue;
            }
            if let Some(certificate) = Certificate::from_der(der) {
                let fingerprint = certificate.as_ref().fingerprint();
                if !fingerprint.is_empty() && !EXCLUDED_ROOTS.contains(&fingerprint.as_str()) {
                    trusted.push(certificate);
                }
            }
        }
        trusted
    }

    /// Which of the intermediates lead to a root by themselves can change only along with the roots, so that's worked out
    /// once, rather than for every connection.
    fn intermediates_for(&self, roots: &[Certificate]) -> SystemIntermediates {
        // One that's self-signed leads nowhere.
        let mut others: Vec<Certificate> = self
            .intermediates
            .iter()
            .filter(|(der, allowed)| *allowed && !self.disallowed.contains(der))
            .filter_map(|(der, _)| Certificate::from_der(der))
            .filter(|certificate| !certificate.as_ref().is_self_signed())
            .collect();
        let mut leading_to_root: Vec<Certificate> = Vec::new();
        if let Some(store) = CertificateStore::new(roots) {
            loop {
                let (found, left) = others
                    .into_iter()
                    .partition::<Vec<_>, _>(|certificate| store.has_chain_from(certificate, &leading_to_root));
                others = left;
                if found.is_empty() {
                    break;
                }
                leading_to_root.extend(found);
            }
        }
        SystemIntermediates {
            leading_to_root,
            others,
            disallowed: Some(Arc::new(signed_parts(self.disallowed.iter()))),
        }
    }

    pub fn parse<'a>(&self, bundled_roots: impl IntoIterator<Item = &'a [u8]>) -> SystemTrust {
        let certificates = self.trusted(bundled_roots);
        SystemTrust {
            intermediates: self.intermediates_for(&certificates),
            certificates,
            store: None,
        }
    }
}

/// Certificates that lead from the certificate of a server to a root, for servers that don't send them. These
/// stay out of the store of roots.
#[derive(Clone)]
pub(crate) struct SystemIntermediates {
    leading_to_root: Vec<Certificate>,
    /// Those that can lead to a root only along with a certificate that isn't among them.
    others: Vec<Certificate>,
    /// The signed parts of the certificates that no chain may have.
    disallowed: Option<Arc<HashSet<Vec<u8>>>>,
}

/// The part of a DER-encoded certificate that its issuer signed, which is the first element in it. One certificate can
/// have several valid signatures, so only this part tells which certificate it is.
fn signed_part(certificate: &[u8]) -> Option<&[u8]> {
    // Returns how long the header of an element is, and the whole element.
    let lengths_of = |element: &[u8]| {
        let (header_length, content_length) = match *element.get(1)? {
            length @ 0..=0x7f => (2, usize::from(length)),
            count @ 0x81..=0x84 => {
                let header_length = 2 + usize::from(count & 0x7f);
                let length = element.get(2..header_length)?;
                (
                    header_length,
                    length.iter().fold(0, |length, &byte| length << 8 | usize::from(byte)),
                )
            }
            _ => return None,
        };
        Some((header_length, header_length.checked_add(content_length)?))
    };
    let (header_length, length) = lengths_of(certificate)?;
    let content = certificate.get(header_length..length)?;
    let (_, length) = lengths_of(content)?;
    content.get(..length)
}

#[cfg(any(windows, test))]
fn signed_parts<'a>(certificates: impl IntoIterator<Item = &'a Vec<u8>>) -> HashSet<Vec<u8>> {
    certificates
        .into_iter()
        .filter_map(|certificate| signed_part(certificate))
        .map(<[u8]>::to_vec)
        .collect()
}

impl SystemIntermediates {
    const fn new() -> Self {
        Self {
            leading_to_root: Vec::new(),
            others: Vec::new(),
            disallowed: None,
        }
    }

    fn is_disallowed(&self, certificate: CertificateRef<'_>) -> bool {
        // One that can't be encoded can't be looked up either, so it counts as disallowed.
        self.disallowed.as_ref().is_some_and(|disallowed| {
            !disallowed.is_empty()
                && certificate
                    .to_der()
                    .is_none_or(|der| signed_part(&der).is_none_or(|signed_part| disallowed.contains(signed_part)))
        })
    }

    /// Verifies the certificate of a server with these and with the `fetched` ones. Calls `finish` with the result, while
    /// the context still has the certificates that led to it. Returns what that returned, along with where the issuers
    /// that any attempt missed can be fetched. An address that only a certificate of the system names may be long gone, so
    /// those come last.
    pub fn verify<R>(
        &self,
        context: &mut VerificationContext<'_>,
        fetched: &[Certificate],
        finish: impl Fn(&mut VerificationContext<'_>, c_int) -> R,
    ) -> (R, Vec<String>) {
        let is_disallowed = |certificate: CertificateRef<'_>| self.is_disallowed(certificate);
        // A server can send an intermediate that leads nowhere, so first come those that are known to lead to a root.
        let known_first = [fetched, &self.others].concat();
        let known_last = [fetched, &self.leading_to_root, &self.others].concat();
        let attempts = [
            (!self.leading_to_root.is_empty()).then_some((&*self.leading_to_root, &*known_first)),
            (!known_last[fetched.len()..].is_empty()).then_some((&[][..], &*known_last)),
        ];
        let mut issuer_urls = Vec::new();
        for (before, after) in attempts.into_iter().flatten() {
            let finished = context.with_untrusted(before, after, is_disallowed, |context| {
                let result = context.verify_unless(is_disallowed);
                issuer_urls.extend(missing_issuer_urls(context));
                (result > 0 || self.fails_with_any_chain(context)).then(|| finish(context, result))
            });
            if let Some(finished) = finished {
                return (finished, issuer_urls);
            }
            clear_errors();
        }

        // Whatever verifies without the system's intermediates also has to verify with them, and what's missing from a
        // chain has to be fetched just the same. OpenSSL never goes back to try another issuer, so only an attempt
        // without them ensures that.
        context.with_untrusted(&[], fetched, is_disallowed, |context| {
            let result = context.verify_unless(is_disallowed);
            let issuer_urls = [missing_issuer_urls(context), issuer_urls].concat();
            (finish(context, result), issuer_urls)
        })
    }

    /// Whether the verification failed because of the certificate of the server itself.
    fn fails_with_any_chain(&self, context: &VerificationContext<'_>) -> bool {
        if context
            .certificate()
            .is_some_and(|certificate| self.is_disallowed(certificate))
        {
            return true;
        }
        context.error_depth() == 0
            && matches!(
                context.error(),
                X509_V_ERR_CERT_NOT_YET_VALID
                    | X509_V_ERR_CERT_HAS_EXPIRED
                    | X509_V_ERR_INVALID_PURPOSE
                    | X509_V_ERR_HOSTNAME_MISMATCH
                    | X509_V_ERR_EE_KEY_TOO_SMALL
            )
    }
}

#[cfg(any(windows, test))]
pub(crate) struct SystemTrust {
    certificates: Vec<Certificate>,
    intermediates: SystemIntermediates,
    /// A store of just these certificates, which is made for the first connection that can use it.
    store: Option<CertificateStore>,
}

#[cfg(any(windows, test))]
impl SystemTrust {
    const fn new() -> Self {
        Self {
            certificates: Vec::new(),
            intermediates: SystemIntermediates::new(),
            store: None,
        }
    }

    /// Has an SSL context trust the certificates. They replace what the context trusted if `replaces_store` is set.
    ///
    /// # Safety
    /// `ssl_context` must be a live SSL context.
    unsafe fn apply_to(&mut self, ssl_context: *mut SSL_CTX, replaces_store: bool) {
        if self.certificates.is_empty() {
            return;
        }

        if replaces_store {
            if self.store.is_none() {
                // SAFETY: The caller gave a live context.
                self.store = CertificateStore::new(&self.certificates)
                    .filter(|store| unsafe { store.use_rules_of(ssl_context) });
            }
            if let Some(store) = &self.store {
                // SAFETY: The caller gave a live context.
                unsafe { store.use_in(ssl_context) };
                return;
            }
        }

        // NB: curl shares a store between connections, so a certificate may be in it already.
        for certificate in &self.certificates {
            // SAFETY: The caller gave a live context.
            unsafe { certificate.as_ref().add_to_trusted_certificates_of(ssl_context) };
        }
    }
}

#[cfg(windows)]
static SYSTEM_TRUST: Mutex<SystemTrust> = Mutex::new(SystemTrust::new());

/// Parses the certificates that the UI process read from Windows' stores, on another thread.
#[cfg(windows)]
pub(crate) async fn parse_certificates_of_system(certificates: WindowsCertificates) -> Option<SystemTrust> {
    tokio::task::spawn_blocking(move || certificates.parse(mozilla_roots()))
        .await
        .ok()
}

/// Connections that are made from now on trust these certificates.
#[cfg(windows)]
pub(crate) fn set_certificates_of_system(certificates: SystemTrust) {
    *SYSTEM_TRUST.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = certificates;
}

/// The certificates that the system has for building chains, none of which is trusted by itself.
pub(crate) fn intermediates_of_system() -> SystemIntermediates {
    #[cfg(windows)]
    return SYSTEM_TRUST
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .intermediates
        .clone();
    #[cfg(not(windows))]
    SystemIntermediates::new()
}

/// Whether no server can be verified, since there are no roots to verify it with.
pub fn has_no_roots() -> bool {
    #[cfg(windows)]
    return !USES_CUSTOM_ROOT_CERTIFICATES.load(Ordering::Relaxed)
        && SYSTEM_TRUST
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .certificates
            .is_empty();
    #[cfg(not(windows))]
    false
}

/// curl can read the certificates that Windows trusts by itself (CURLSSLOPT_NATIVE_CA), but it then parses all of them
/// for every connection, before the handshake starts. And the sandbox can keep this process from opening their stores.
/// So the UI process reads them, and all connections share one parsed store.
///
/// # Safety
/// `ssl_context` must be a live SSL context.
#[cfg(windows)]
unsafe fn trust_certificates_of_system(ssl_context: *mut SSL_CTX) {
    let mut system_trust = SYSTEM_TRUST.lock().unwrap_or_else(std::sync::PoisonError::into_inner);

    // NB: A custom certificate is only trusted by the handles that set it, so those handles can't share a store. They
    //     trust the certificates of the system as well.
    let uses_custom_root_certificates = USES_CUSTOM_ROOT_CERTIFICATES.load(Ordering::Relaxed);
    // SAFETY: The caller gave a live context.
    unsafe { system_trust.apply_to(ssl_context, !uses_custom_root_certificates) };
}

/// curl matches the server's certificate against its Common Name when the certificate has no DNS or IP subject
/// alternative name. Fail verification of such certificates, so that only subject alternative names identify a server.
unsafe extern "C" fn verify_server_certificate_has_subject_alt_name(
    preverify_ok: c_int,
    context: *mut X509_STORE_CTX,
) -> c_int {
    // SAFETY: OpenSSL passes the live context that it is in the middle of verifying with, and waits for this to return
    //         before it uses the context again.
    let Some(context) = (unsafe { VerificationContext::from_ptr(context) }) else {
        return preverify_ok;
    };
    if preverify_ok == 0 || context.error_depth() != 0 {
        return preverify_ok;
    }

    if context.current_certificate().is_some_and(CertificateRef::names_a_host) {
        return 1;
    }
    context.set_error(X509_V_ERR_HOSTNAME_MISMATCH);
    0
}

/// Whose certificate the connections of an SSL context verify, see `configure_certificate_verification()`.
///
/// # Safety
/// `ssl_context` must be a live SSL context.
unsafe fn peer_of(ssl_context: *mut SSL_CTX) -> Peer {
    // SAFETY: The caller gave a live context.
    if unsafe { SSL_CTX_get_max_proto_version(ssl_context) } == TLS1_3_VERSION {
        Peer::Proxy
    } else {
        Peer::Site
    }
}

/// # Safety
/// `ssl` must be a live connection.
unsafe extern "C" fn restrict_renegotiation_after_handshake(ssl: *const SSL, location: c_int, _: c_int) {
    if location & SSL_CB_HANDSHAKE_DONE == 0 {
        return;
    }
    let ssl = ssl.cast_mut();
    // SAFETY: Guaranteed by the caller.
    unsafe {
        if SSL_ctrl(ssl, SSL_CTRL_GET_RI_SUPPORT, 0, core::ptr::null_mut()) == 0 {
            SSL_set_options(ssl, SSL_OP_NO_RENEGOTIATION);
        }
        SSL_clear_options(ssl, SSL_OP_LEGACY_SERVER_CONNECT);
    }
}

/// The `CURLOPT_SSL_CTX_FUNCTION` callback, which libcurl calls with each SSL context it makes for a handle. The
/// collector arrives as `CURLOPT_SSL_CTX_DATA`, and is null on handles that lack AIA state.
///
/// # Safety
/// `ssl_context` must be the live SSL context of libcurl's TLS backend, and `aia_collector` must be null or point
/// into a live `Rc<AiaCollector>`.
pub(crate) unsafe extern "C" fn configure_ssl_context(
    _: *mut CURL,
    ssl_context: *mut c_void,
    aia_collector: *mut c_void,
) -> c_int {
    if !curl_uses_openssl() {
        return CURLE_OK;
    }
    let ssl_context: *mut SSL_CTX = ssl_context.cast();

    // SAFETY: libcurl uses the OpenSSL that is linked here, so what it passes is a live SSL_CTX of it.
    unsafe {
        // Some HTTPS servers, including the Python server used by WPT, close the connection without sending the
        // mandatory TLS close-notify alert. Treating such a post-handshake transport EOF as a clean TLS EOF is what
        // keeps those servers working. curl stays responsible for detecting incomplete HTTP framing.
        SSL_CTX_set_options(ssl_context, SSL_OP_IGNORE_UNEXPECTED_EOF);

        // On macOS, a certificate that OpenSSL refuses must not fail the handshake, as curl asks SecTrust about it once
        // the handshake is done. curl has a verify callback that ignores the refusal for this, but ours replaces it.
        // Note that curl still checks the verification result after the handshake, and refuses the connection if
        // neither OpenSSL nor SecTrust trusts the certificate.
        let verify_mode = if cfg!(target_os = "macos") {
            SSL_VERIFY_NONE
        } else {
            SSL_CTX_get_verify_mode(ssl_context)
        };
        SSL_CTX_set_verify(
            ssl_context,
            verify_mode,
            Some(verify_server_certificate_has_subject_alt_name),
        );

        // Offer only modern key exchange groups, with key shares for the two X25519 based groups. Some CDNs reject
        // requests that have a browser User-Agent and the TLS fingerprint of a default OpenSSL client. OpenSSL older
        // than 3.5 does not understand this syntax. It rejects the list and keeps its default groups.
        if SSL_CTX_set1_groups_list(ssl_context, c"*X25519MLKEM768:*X25519:P-256:P-384".as_ptr()) != 1 {
            ERR_clear_error();
        }
    }

    #[cfg(target_os = "macos")]
    // SAFETY: The context is alive.
    unsafe {
        share_certificate_store(ssl_context);
    }

    #[cfg(windows)]
    // SAFETY: The context is alive.
    unsafe {
        trust_certificates_of_system(ssl_context);
    }

    // curl keeps one SSL context callback per handle, and AIA has to run against the same SSL_CTX configured above. So
    // both are applied here.
    // NB: On macOS, curl uses SecTrust only if OpenSSL has not already verified the certificate.
    if !aia_collector.is_null() {
        // SAFETY: The context is alive, and the caller gave a collector that an Rc owns.
        unsafe {
            let peer = peer_of(ssl_context);
            if peer == Peer::Site {
                // By default, OpenSSL 3 refuses servers without secure renegotiation (RFC 5746). We allow this for
                // sites, but not for proxies and DNS servers.
                SSL_CTX_set_options(ssl_context, SSL_OP_LEGACY_SERVER_CONNECT);
                SSL_CTX_set_info_callback(ssl_context, Some(restrict_renegotiation_after_handshake));
            }
            apply_aia_verification(ssl_context, aia_collector.cast::<AiaCollector>().cast_const(), peer);
        }
    } else {
        #[cfg(windows)]
        // SAFETY: The context is alive.
        unsafe {
            apply_verification_without_aia(ssl_context);
        }
    }

    CURLE_OK
}

#[cfg(test)]
mod tests {
    use core::ffi::c_ulong;

    use super::*;

    unsafe extern "C" {
        fn X509_STORE_set_flags(store: *mut X509_STORE, flags: c_ulong) -> c_int;
        fn X509_VERIFY_PARAM_get_flags(parameters: *const X509_VERIFY_PARAM) -> c_ulong;
    }

    /// An SSL context as a new connection has one, with a store of its own that trusts nothing.
    struct Context(*mut SSL_CTX);

    impl Context {
        fn new() -> Self {
            // SAFETY: The context is made here, and it keeps its store alive.
            unsafe {
                let context = SSL_CTX_new(TLS_client_method());
                assert!(!context.is_null());
                X509_STORE_set_flags(SSL_CTX_get_cert_store(context), X509_V_FLAG_PARTIAL_CHAIN);
                Self(context)
            }
        }

        fn store(&self) -> *mut X509_STORE {
            // SAFETY: The context is alive.
            unsafe { SSL_CTX_get_cert_store(self.0) }
        }

        fn trusted_certificate_count(&self) -> usize {
            // SAFETY: The context keeps its store alive.
            unsafe { stack_length(X509_STORE_get0_objects(self.store())) as usize }
        }

        fn trust(&self, system_trust: &mut SystemTrust, replaces_store: bool) {
            // SAFETY: The context is alive.
            unsafe { system_trust.apply_to(self.0, replaces_store) };
        }
    }

    impl Drop for Context {
        fn drop(&mut self) {
            // SAFETY: The context is alive, and nothing uses it after this.
            unsafe { SSL_CTX_free(self.0) };
        }
    }

    fn system_certificates(count: usize) -> SystemTrust {
        let system_trust = WindowsCertificates::new().parse(mozilla_roots().take(count));
        assert_eq!(system_trust.certificates.len(), count);
        system_trust
    }

    #[test]
    fn connections_share_one_store_of_system_certificates() {
        let mut system_trust = system_certificates(2);

        let (first, second) = (Context::new(), Context::new());
        let store_of_second = second.store();
        first.trust(&mut system_trust, true);
        second.trust(&mut system_trust, true);
        assert_eq!(first.store(), second.store());
        assert_ne!(second.store(), store_of_second);
        assert_eq!(first.trusted_certificate_count(), 2);
        // SAFETY: The context keeps its store alive.
        let flags = unsafe { X509_VERIFY_PARAM_get_flags(X509_STORE_get0_param(first.store())) };
        assert_ne!(flags & X509_V_FLAG_PARTIAL_CHAIN, 0);

        // The store outlives the connections that use it.
        drop((first, second));
        let third = Context::new();
        third.trust(&mut system_trust, true);
        assert_eq!(third.trusted_certificate_count(), 2);
    }

    #[test]
    fn connections_with_custom_certificates_keep_stores_of_their_own() {
        let mut system_trust = system_certificates(2);

        let context = Context::new();
        let own_store = context.store();
        context.trust(&mut system_trust, false);
        assert_eq!(context.store(), own_store);
        assert_eq!(context.trusted_certificate_count(), 2);

        let another_context = Context::new();
        another_context.trust(&mut system_trust, true);
        assert_ne!(another_context.store(), own_store);
    }

    #[test]
    fn replaced_system_certificates_apply_to_later_connections() {
        let mut system_trust = SystemTrust::new();
        let context = Context::new();
        let own_store = context.store();
        context.trust(&mut system_trust, true);
        assert_eq!(context.store(), own_store);

        system_trust = system_certificates(1);
        let before = Context::new();
        before.trust(&mut system_trust, true);
        system_trust = system_certificates(2);
        let after = Context::new();
        after.trust(&mut system_trust, true);
        assert_eq!(before.trusted_certificate_count(), 1);
        assert_eq!(after.trusted_certificate_count(), 2);
    }

    // A test CA and its two certificates for server.test, one for server authentication and one for client authentication.
    const ROOT: &str = "MIIBJzCBzqADAgECAgEBMAoGCCqGSM49BAMCMBIxEDAOBgNVBAMMB1Rlc3QgQ0EwIBcNMjAwMTAxMDAwMDAwWhgPMjA1MDAxMDEwMDAwMDBaMBIxEDAOBgNVBAMMB1Rlc3QgQ0EwWTATBgcqhkjOPQIBBggqhkjOPQMBBwNCAARYEGsZQmoO9Bel7PBkkcH/znpn5KReIndVIdfK6zztzXokY1YE7hZ5k1mrVIxiLSG062XDrDmT3ngdaANrUc8+oxMwETAPBgNVHRMBAf8EBTADAQH/MAoGCCqGSM49BAMCA0gAMEUCIQDOFiBTxKfBhLD5wA6w+31IJO/vfslqn3Pcm4GXnRKmrwIgIGr3d5GOjJ2TH437LIj5aGV3knpiuGaf/JQ7QwjwqCk=";
    const SERVER: &str = "MIIBUzCB+qADAgECAgECMAoGCCqGSM49BAMCMBIxEDAOBgNVBAMMB1Rlc3QgQ0EwHhcNMjAwMTAxMDAwMDAwWhcNMzAwMTAxMDAwMDAwWjAWMRQwEgYDVQQDDAtzZXJ2ZXIudGVzdDBZMBMGByqGSM49AgEGCCqGSM49AwEHA0IABOQGijBRkXL5wOxUVCrViIfOga8n1foERB3NIQAHSN5C2xyOd1O5uY7Zq73bS6QrfmLf4A0bXw4meq+PxRkcR1qjPTA7MAwGA1UdEwEB/wQCMAAwFgYDVR0RBA8wDYILc2VydmVyLnRlc3QwEwYDVR0lBAwwCgYIKwYBBQUHAwEwCgYIKoZIzj0EAwIDSAAwRQIhANjArSKo0wROVt6HGd3Mug/rqVh5HGke1XNDtt0MBW2eAiBz1GQ3lk4WpENt1A8JyFUt8dv9kyQqNWC9gXDD6blebQ==";
    const CLIENT: &str = "MIIBUzCB+qADAgECAgEDMAoGCCqGSM49BAMCMBIxEDAOBgNVBAMMB1Rlc3QgQ0EwHhcNMjAwMTAxMDAwMDAwWhcNMzAwMTAxMDAwMDAwWjAWMRQwEgYDVQQDDAtzZXJ2ZXIudGVzdDBZMBMGByqGSM49AgEGCCqGSM49AwEHA0IABGKp0iMZ7pumv19fZ7YsoAukQ1F/4k0LNJmOB1ZvswGi02YIkvlHISdssigSnaU9d5cVSTKnEHX64t+fbtOVPDKjPTA7MAwGA1UdEwEB/wQCMAAwFgYDVR0RBA8wDYILc2VydmVyLnRlc3QwEwYDVR0lBAwwCgYIKwYBBQUHAwIwCgYIKoZIzj0EAwIDSAAwRQIgBTPHzqVZacoPOA0t74sxkCyzxYPW2dnsso96mSxzHUECIQCIsnYFVDTKC2T8L7zypxh/dny9zvy9FPGW76RdOZuEBQ==";

    fn decode(encoded: &str) -> Vec<u8> {
        ak::base64::decode(
            ak::Utf16View::Latin1(encoded.as_bytes()),
            ak::base64::Alphabet::Standard,
            ak::base64::LastChunkHandling::Strict,
        )
        .unwrap()
    }

    const VALID_TIME: libc::time_t = 1_735_689_600;

    fn verify(certificates: Vec<Certificate>, leaf: &str, host: Option<&CStr>, time: libc::time_t) -> c_int {
        verify_chain(certificates, leaf, &[], host, time)
    }

    fn verify_chain(
        certificates: Vec<Certificate>,
        leaf: &str,
        untrusted: &[&str],
        host: Option<&CStr>,
        time: libc::time_t,
    ) -> c_int {
        let mut trust = SystemTrust::new();
        trust.certificates = certificates;
        verify_with(&mut trust, leaf, untrusted, host, time)
    }

    fn verify_with(
        trust: &mut SystemTrust,
        leaf: &str,
        sent: &[&str],
        host: Option<&CStr>,
        time: libc::time_t,
    ) -> c_int {
        verify_with_fetched(trust, leaf, sent, &[], host, time).0
    }

    fn verify_with_fetched(
        trust: &mut SystemTrust,
        leaf: &str,
        sent: &[&str],
        fetched: &[&str],
        host: Option<&CStr>,
        time: libc::time_t,
    ) -> (c_int, Vec<String>) {
        unsafe extern "C" {
            fn X509_STORE_CTX_set_default(context: *mut X509_STORE_CTX, name: *const core::ffi::c_char) -> c_int;
            fn SSL_CTX_get_security_level(context: *const SSL_CTX) -> c_int;
            fn X509_VERIFY_PARAM_set_time(parameters: *mut X509_VERIFY_PARAM, time: libc::time_t);
            fn X509_VERIFY_PARAM_set1_host(
                parameters: *mut X509_VERIFY_PARAM,
                host: *const core::ffi::c_char,
                length: usize,
            ) -> c_int;
        }
        let context = Context::new();
        context.trust(trust, true);
        let leaf = Certificate::from_der(&decode(leaf)).unwrap();
        let parse = |certificates: &[&str]| -> Vec<_> {
            certificates
                .iter()
                .map(|certificate| Certificate::from_der(&decode(certificate)).unwrap())
                .collect()
        };
        let (sent, fetched) = (parse(sent), parse(fetched));
        // SAFETY: The store and leaf outlive the verification context, which owns the parameters and copies the host.
        unsafe {
            let raw = X509_STORE_CTX_new();
            assert!(!raw.is_null());
            assert_eq!(
                X509_STORE_CTX_init(raw, context.store(), leaf.as_ref().as_ptr(), std::ptr::null_mut()),
                1
            );
            if let Some(host) = host {
                assert_eq!(X509_STORE_CTX_set_default(raw, c"ssl_server".as_ptr()), 1);
                assert_eq!(
                    X509_VERIFY_PARAM_set1_host(X509_STORE_CTX_get0_param(raw), host.as_ptr(), 0),
                    1
                );
            }
            let parameters = X509_STORE_CTX_get0_param(raw);
            X509_VERIFY_PARAM_set_time(parameters, time);
            X509_VERIFY_PARAM_set_auth_level(parameters, SSL_CTX_get_security_level(context.0));
            let mut verification = VerificationContext::from_ptr(raw).unwrap();
            let (result, issuer_urls) = verification.with_untrusted(
                &sent,
                &[],
                |_| false,
                |verification| trust.intermediates.verify(verification, &fetched, |_, result| result),
            );
            let error = verification.error();
            assert_eq!(result == 1, error == X509_V_OK);
            X509_STORE_CTX_free(raw);
            (error, issuer_urls)
        }
    }

    fn verify_server(certificates: Vec<Certificate>) -> c_int {
        verify(certificates, SERVER, Some(c"server.test"), VALID_TIME)
    }

    #[test]
    fn bundled_root_verifies_a_chain_missing_from_windows() {
        let windows = WindowsCertificates::new();
        assert_eq!(
            verify_server(windows.trusted([])),
            X509_V_ERR_UNABLE_TO_GET_ISSUER_CERT_LOCALLY
        );
        assert_eq!(verify_server(windows.trusted([decode(ROOT).as_slice()])), X509_V_OK);
    }

    #[test]
    fn digicert_global_root_g2_verifies_its_intermediate_without_windows_roots() {
        // https://cacerts.digicert.com/DigiCertGlobalG2TLSRSASHA2562020CA1-1.crt
        const INTERMEDIATE: &str = concat!(
            "MIIEyDCCA7CgAwIBAgIQDPW9BitWAvR6uFAsI8zwZjANBgkqhkiG9w0BAQsFADBhMQswCQYDVQQGEwJVUzEVMBMGA1UEChMMRGln",
            "aUNlcnQgSW5jMRkwFwYDVQQLExB3d3cuZGlnaWNlcnQuY29tMSAwHgYDVQQDExdEaWdpQ2VydCBHbG9iYWwgUm9vdCBHMjAeFw0y",
            "MTAzMzAwMDAwMDBaFw0zMTAzMjkyMzU5NTlaMFkxCzAJBgNVBAYTAlVTMRUwEwYDVQQKEwxEaWdpQ2VydCBJbmMxMzAxBgNVBAMT",
            "KkRpZ2lDZXJ0IEdsb2JhbCBHMiBUTFMgUlNBIFNIQTI1NiAyMDIwIENBMTCCASIwDQYJKoZIhvcNAQEBBQADggEPADCCAQoCggEB",
            "AMz3EGJPprtjb+2QUlbFbSd7ehJWivH0+dbn4Y+9lavyYEEVcNsSAPonCrVXOFt9slGTcZUOakGUWzUb+nv6u8W+JDD+Vu/E832X",
            "4xT1FE3LpxDyFuqrIvAxIhFhaZAmunjZlx/jfWardUSVc8is/+9dCopZQ+GssjoP80j812s3wWPc3kbW20X+fSP9kOhRBx5Ro1/t",
            "SUZUfyyIxfQTnJcVPAPooTncaQwywa8WV0yUR0J8osicfebUTVSvQpmowQTCd5zWSOTOEeAqgJnwQ3DPP3Zr0UxJqyRewg2C/Uao",
            "q2yTzGJSQnWS+Jr6Xl6ysGHlHx+5fwmY6D36g39HaaECAwEAAaOCAYIwggF+MBIGA1UdEwEB/wQIMAYBAf8CAQAwHQYDVR0OBBYE",
            "FHSFgMBmx9833s+9KTeqAx2+7c0XMB8GA1UdIwQYMBaAFE4iVCAYlebjbuYP+vq5Eu0GF485MA4GA1UdDwEB/wQEAwIBhjAdBgNV",
            "HSUEFjAUBggrBgEFBQcDAQYIKwYBBQUHAwIwdgYIKwYBBQUHAQEEajBoMCQGCCsGAQUFBzABhhhodHRwOi8vb2NzcC5kaWdpY2Vy",
            "dC5jb20wQAYIKwYBBQUHMAKGNGh0dHA6Ly9jYWNlcnRzLmRpZ2ljZXJ0LmNvbS9EaWdpQ2VydEdsb2JhbFJvb3RHMi5jcnQwQgYD",
            "VR0fBDswOTA3oDWgM4YxaHR0cDovL2NybDMuZGlnaWNlcnQuY29tL0RpZ2lDZXJ0R2xvYmFsUm9vdEcyLmNybDA9BgNVHSAENjA0",
            "MAsGCWCGSAGG/WwCATAHBgVngQwBATAIBgZngQwBAgEwCAYGZ4EMAQICMAgGBmeBDAECAzANBgkqhkiG9w0BAQsFAAOCAQEAkPFw",
            "yyiXaZd8dP3A+iZ7U6utzWX9upwGnIrXWkOH7U1MVl+twcW1BSAuWdH/SvWgKtiwla3JLko716f2b4gp/DA/JIS7w7d7kwcsr4dr",
            "djPtAFVSslme5LnQ89/nD/7d+MS5EHKBCQRfz5eeLjJ1js+aWNJXMX43AYGyZm0pGrFmCW3RbpD0ufovARTFXFZkAdl9h6g4U5+L",
            "XUZtXMYnhIHUfoyMo5tS58aI7Dd8KvvwVVo4chDYABPPTHPbqjc1qCmBaZx2vN4Ye5DUys/vZwP9BFohFrH/6j/f3IL16/RZkiMN",
            "JCqVJUzKoZHm1Lesh3Sz8W2jmdv51b2EQJ8HmA==",
        );
        let certificates = WindowsCertificates::new().trusted(mozilla_roots());
        assert!(
            certificates
                .iter()
                .any(|root| root.as_ref().subject_common_name() == "DigiCert Global Root G2")
        );
        assert_eq!(verify(certificates, INTERMEDIATE, None, VALID_TIME), X509_V_OK);
    }

    #[test]
    fn gts_root_r1_verifies_a_chain_that_leads_to_an_untrusted_root() {
        // http://i.pki.goog/wr2.crt
        const INTERMEDIATE: &str = concat!(
            "MIIFCzCCAvOgAwIBAgIQf/AFoHxM3tEArZ1mpRB7mDANBgkqhkiG9w0BAQsFADBHMQswCQYDVQQGEwJVUzEiMCAGA1UEChMZR29v",
            "Z2xlIFRydXN0IFNlcnZpY2VzIExMQzEUMBIGA1UEAxMLR1RTIFJvb3QgUjEwHhcNMjMxMjEzMDkwMDAwWhcNMjkwMjIwMTQwMDAw",
            "WjA7MQswCQYDVQQGEwJVUzEeMBwGA1UEChMVR29vZ2xlIFRydXN0IFNlcnZpY2VzMQwwCgYDVQQDEwNXUjIwggEiMA0GCSqGSIb3",
            "DQEBAQUAA4IBDwAwggEKAoIBAQCp/5x/RR5wqFOfytnlDd5GV1d9vI+aWqxG8YSau5HbyfsvAfuSCQAWXqAc+MGr+XgvSszYhaLY",
            "WTwO0xj7sfUkDSbutltkdnwUxy96zqhMt/TZCPzfhyM1IKjiaeKMTj+xWfpgoh6zySBTGYLKNlNtYE3pAJH8do1cCA8Kwtzxc2vF",
            "E24KT3rC8gIcLrRjg9ox9i11MLL7q8Ju26nADrn5Z9TDJVd06wW06Y613ijNzHoU5HEDy01hLmFXxRmpC5iEGuh5KdmyjS//V2pm",
            "4M6rlagplmNwEmceOuHbsCFx13ye/aoXbv4r+zgXFNFmp6+atXDMyGOBOozAKql2N87jAgMBAAGjgf4wgfswDgYDVR0PAQH/BAQD",
            "AgGGMB0GA1UdJQQWMBQGCCsGAQUFBwMBBggrBgEFBQcDAjASBgNVHRMBAf8ECDAGAQH/AgEAMB0GA1UdDgQWBBTeGx7teRXUPjck",
            "wyG77DQ5bUKyMDAfBgNVHSMEGDAWgBTkrysmcRorSCeFL1JmLO/wiRNxPjA0BggrBgEFBQcBAQQoMCYwJAYIKwYBBQUHMAKGGGh0",
            "dHA6Ly9pLnBraS5nb29nL3IxLmNydDArBgNVHR8EJDAiMCCgHqAchhpodHRwOi8vYy5wa2kuZ29vZy9yL3IxLmNybDATBgNVHSAE",
            "DDAKMAgGBmeBDAECATANBgkqhkiG9w0BAQsFAAOCAgEARXWL5R87RBOWGqtY8TXJbz3S0DNKhjO6V1FP7sQ02hYSTL8Tnw3UVOlI",
            "ecAwPJQl8hr0ujKUtjNyC4XuCRElNJThb0Lbgpt7fyqaqf9/qdLeSiDLs/sDA7j4BwXaWZIvGEaYzq9yviQmsR4ATb0IrZNBRAq7",
            "x9UBhb+TV+PfdBJTDhEl05vc3ssnbrPCuTNiOcLgNeFbpwkuGcuRKnZc8d/KI4RApW//mkHgte8y0YWuryUJ8GLFbsLIbjL9uNri",
            "zkqRSvOFVU6xddZIMy9vhNkSXJ/UcZhjJY1pXAprffJBvei7j+Qi151lRehMCofa6WBmiA4fx+FOVsV2/7R6V2nyAiIJJkEd2nSi",
            "5SnzxJrlXdaqev3htytmOPvoKWa676ATL/hzfvDaQBEcXd2Ppvy+275W+DKcH0FBbX62xevGiza3F4ydzxl6NJ8hk8R+dDXSqv1M",
            "bRT1ybB5W0k8878XSOjvmiYTDIfyc9acxVJrY/cykHipa+te1pOhv7wYPYtZ9orGBV5SGOJm4NrB3K1aJar0RfzxC3ikr7Dyc6Qw",
            "qDTBU39CluVIQeuQRgwG3MuSxl7zRERDRilGoKb8uY45JzmxWuKxrfwT/478JuHU/oTxUFqOl2stKnn7QGTq8z29W+GgBLCXSBxC",
            "9epaHM0myFH/FJlniXJfHeytWt0=",
        );
        // GTS Root R1, as signed by GlobalSign Root CA
        const CROSS_SIGNED_ROOT: &str = concat!(
            "MIIFYjCCBEqgAwIBAgIQd70NbNs2+RrqIQ/E8FjTDTANBgkqhkiG9w0BAQsFADBXMQswCQYDVQQGEwJCRTEZMBcGA1UEChMQR2xv",
            "YmFsU2lnbiBudi1zYTEQMA4GA1UECxMHUm9vdCBDQTEbMBkGA1UEAxMSR2xvYmFsU2lnbiBSb290IENBMB4XDTIwMDYxOTAwMDA0",
            "MloXDTI4MDEyODAwMDA0MlowRzELMAkGA1UEBhMCVVMxIjAgBgNVBAoTGUdvb2dsZSBUcnVzdCBTZXJ2aWNlcyBMTEMxFDASBgNV",
            "BAMTC0dUUyBSb290IFIxMIICIjANBgkqhkiG9w0BAQEFAAOCAg8AMIICCgKCAgEAthECix7joXebO9y/lD63ladAPKH9gvl9MgaC",
            "cfb2jH/76Nu8ai6Xl6OMS/kr9rH5zoQdsfnFl97vufKj6bwSiV6nqlKr+CMny6SxnGPb15l+8Ape62im9MZaRw1NEDPjTrETo8gY",
            "bEvs/AmQ351kKSUjB6G00j0uYODP0gmHu81I8E3CwnqIiru6z1kZ1q+PsAewnjHxgsHA3y6mbWwZDrXYfiYaRQM9sHmklCitD38m",
            "5agI/pboPGiUU+6DOogrFZYJsuB6jC511pzrp1Zkj5ZPaK49l8KEj8C8QMALXL32h7M1bKwYUH+E4EzNktMg6TO8UpmvMrUpsyUq",
            "tEj5cuHKZPfmghCN6J3Cioj6OGaK/GP5Afl4/Xtcd/p2h/rs37EOeZVXtL0m79YB0esWCruOC7XFxYpVq9Os6pFLKcwZpDIlTirx",
            "ZUTQAs6qzkm06p98g7BAe+dDq6dso499iYH6TKX/1Y7DzkvgtdizjkXPdsDtQCv9Uw+wp9U7DbGKogPeMa3Md+pvez7W35EiEua+",
            "+tgy/BBjFFFy3l3WFpO9KWgz7zpm7AeKJt8T11dleCfeXkkUAKIAf5qoIbapsZWwpbkNFhHax2xIPEDgfg1azVY80ZcFuctL7TlL",
            "nMQ/0lUTbiSw1nH69MG6zO0b9f6BQdgAmD06yK56mDcYBZUCAwEAAaOCATgwggE0MA4GA1UdDwEB/wQEAwIBhjAPBgNVHRMBAf8E",
            "BTADAQH/MB0GA1UdDgQWBBTkrysmcRorSCeFL1JmLO/wiRNxPjAfBgNVHSMEGDAWgBRge2YaRQ2XyolQL30EzTSo//z9SzBgBggr",
            "BgEFBQcBAQRUMFIwJQYIKwYBBQUHMAGGGWh0dHA6Ly9vY3NwLnBraS5nb29nL2dzcjEwKQYIKwYBBQUHMAKGHWh0dHA6Ly9wa2ku",
            "Z29vZy9nc3IxL2dzcjEuY3J0MDIGA1UdHwQrMCkwJ6AloCOGIWh0dHA6Ly9jcmwucGtpLmdvb2cvZ3NyMS9nc3IxLmNybDA7BgNV",
            "HSAENDAyMAgGBmeBDAECATAIBgZngQwBAgIwDQYLKwYBBAHWeQIFAwIwDQYLKwYBBAHWeQIFAwMwDQYJKoZIhvcNAQELBQADggEB",
            "ADSkHrEoo9C0dhemMXoh6dFSPsjbdBZBiLg9NR3t5P+T4Vxfq7vqfM/b5A3Ri1fyJm9bvhdGaJQ3b2t6yMAYN/olUazsaL+yyEn9",
            "WprKASOshIArAoyZl+tJaox118fessmXn1hIVw41oeQa1v1vg4Fv74zPl6/AhSrw9U5pCZEt4Wi4wStz6dTZ/CLANx8LZh1J7QJV",
            "j2fhMtfTJr9w4z30Z209fOU0iOMy+qduBmpvvYuR7hZL6Dupszfnw0Skfths18dG9ZKb59UhvmaSGZRVbNQpsg3BZlvid0lIKO2d",
            "1xozclOzgjXPYovJJIultzkMu34qQb9Sz/yilrbCgj8=",
        );
        // http://pki.goog/gsr1/gsr1.crt
        const UNTRUSTED_ROOT: &str = concat!(
            "MIIDdTCCAl2gAwIBAgILBAAAAAABFUtaw5QwDQYJKoZIhvcNAQEFBQAwVzELMAkGA1UEBhMCQkUxGTAXBgNVBAoTEEdsb2JhbFNp",
            "Z24gbnYtc2ExEDAOBgNVBAsTB1Jvb3QgQ0ExGzAZBgNVBAMTEkdsb2JhbFNpZ24gUm9vdCBDQTAeFw05ODA5MDExMjAwMDBaFw0y",
            "ODAxMjgxMjAwMDBaMFcxCzAJBgNVBAYTAkJFMRkwFwYDVQQKExBHbG9iYWxTaWduIG52LXNhMRAwDgYDVQQLEwdSb290IENBMRsw",
            "GQYDVQQDExJHbG9iYWxTaWduIFJvb3QgQ0EwggEiMA0GCSqGSIb3DQEBAQUAA4IBDwAwggEKAoIBAQDaDuaZjc6j40+Kfvvxi4Ml",
            "a+pIH/EqsLmVEQS98GPR4mdmzxzdzxtIK+6NiY6arymAZavpxy0Sy6scTHAHoT0KMM0VjU/43dSMUBUc71DuxC73/OlS8pF94G3V",
            "NTCOXkNz8kHp1Wrjsok6Vjk4bwY8iGlbKk3Fp1S4bInMm/k8yuX9ifUSPJJ4ltbcdG6TRGHRjcdGsnUOhugZitVtbNV4FpWi6cgK",
            "OOvyJBNPc1STE4U6G7weNLWLBYy5d4ux2x8gkasJU26Qzns3dLlwR5EiUWMWea6xrkEmCMgZK9FGqkjWZCrXgzT/LCrBbBlDSgeF",
            "59N89iFo7+ryUp9/k5DPAgMBAAGjQjBAMA4GA1UdDwEB/wQEAwIBBjAPBgNVHRMBAf8EBTADAQH/MB0GA1UdDgQWBBRge2YaRQ2X",
            "yolQL30EzTSo//z9SzANBgkqhkiG9w0BAQUFAAOCAQEA1nPnfE920I2/7LqivjTFKDK1fPxsnCwrvQmeU79rXqoRSLblCKOzyj1h",
            "TdNGCbM+w6DjY1Ub8rrvrTnhQ7k4o+YviiY776BQVvnGCv04zcQLcFGUl5gE38NflNUVyRRBnMRddWQVDf9VMOyGj/8N7yy5Y0b2",
            "qvzfvGn9LhJIZJrglfCm7ymPAbEVtQwdpf5pLGkkeB6zpxxxYu7KyJesF12KwvhHhm4qxFYxldBniYUr+WymXUadDKqC5JlR3XC3",
            "21Y9YeRq4VzW9v493kHMB65jUr9TU/Qr6cf9tveCX4XSQRjbgbMEHMUfpIBvFSDJ3gyICh3WZlXi/EjJKSZp4A==",
        );
        let verify = |certificates| {
            let untrusted = [CROSS_SIGNED_ROOT, UNTRUSTED_ROOT];
            verify_chain(certificates, INTERMEDIATE, &untrusted, None, VALID_TIME)
        };
        let windows = WindowsCertificates::new();
        assert_eq!(verify(windows.trusted([])), X509_V_ERR_SELF_SIGNED_CERT_IN_CHAIN);
        assert_eq!(verify(windows.trusted(mozilla_roots())), X509_V_OK);
    }

    #[test]
    fn disallowed_bundled_root_is_not_trusted() {
        let root = decode(ROOT);
        let mut windows = WindowsCertificates::new();
        windows.disallowed.insert(root.clone());
        assert_eq!(
            verify_server(windows.trusted([root.as_slice()])),
            X509_V_ERR_UNABLE_TO_GET_ISSUER_CERT_LOCALLY
        );
    }

    #[test]
    fn disallowed_installed_root_is_not_trusted() {
        let root = decode(ROOT);
        let mut windows = WindowsCertificates::new();
        windows.disallowed.insert(root.clone());
        windows.roots.push((root, true));
        assert_eq!(
            verify_server(windows.trusted([])),
            X509_V_ERR_UNABLE_TO_GET_ISSUER_CERT_LOCALLY
        );
    }

    // Two roots, an intermediate that each of them signed, and a server certificate that the intermediate signed.
    const FIRST_ROOT: &str = "MIIBLDCB0qADAgECAgEBMAoGCCqGSM49BAMCMBQxEjAQBgNVBAMMCVRlc3QgUm9vdDAgFw0yMDAxMDEwMDAwMDBaGA8yMDUwMDEwMTAwMDAwMFowFDESMBAGA1UEAwwJVGVzdCBSb290MFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEQUwLjhY60mMsd8kxXpgiuYZJt14M/Qp3KYjY+7IvEAKyB/SeFnwwsrm8Z5vSDgfKoVd1g/VFsRZyhs0/VrcEMKMTMBEwDwYDVR0TAQH/BAUwAwEB/zAKBggqhkjOPQQDAgNJADBGAiEAqOzZN4ikwkOH4hJGJJnzAm3Vv/re8qSZTZsPsdguTvECIQCxUX15oDxD21ZSDx9gj4doWv9Lw8yANN4TynGiRrYcpg==";
    const SECOND_ROOT: &str = "MIIBKzCB1KADAgECAgECMAoGCCqGSM49BAMCMBUxEzARBgNVBAMMCk90aGVyIFJvb3QwIBcNMjAwMTAxMDAwMDAwWhgPMjA1MDAxMDEwMDAwMDBaMBUxEzARBgNVBAMMCk90aGVyIFJvb3QwWTATBgcqhkjOPQIBBggqhkjOPQMBBwNCAAQXkH7Qftx78OFRrgssij9hfNW30WFWrWyTs6ugUb/COqPSmaIm3LvioiJ22O03GiQC7gvTyJhDlllWUGUE9gPdoxMwETAPBgNVHRMBAf8EBTADAQH/MAoGCCqGSM49BAMCA0YAMEMCHxmtmotuA/lC0U1ze95rbuzaD4wyatVqpZWi1IlYbigCID2CZxWTvrrph9avnPPpsGvJEQ1x+qi1LkWmHS9NUnmn";
    const INTERMEDIATE: &str = "MIIBMjCB2qADAgECAgEDMAoGCCqGSM49BAMCMBQxEjAQBgNVBAMMCVRlc3QgUm9vdDAgFw0yMDAxMDEwMDAwMDBaGA8yMDUwMDEwMTAwMDAwMFowHDEaMBgGA1UEAwwRVGVzdCBJbnRlcm1lZGlhdGUwWTATBgcqhkjOPQIBBggqhkjOPQMBBwNCAASP1o47scYn92mEAWTKg/OPXWS/CieBvql+pt5HIAReeVu76WlPho5IdKITBEfEVrHAgp7Tj+txmvVPNOccsB6AoxMwETAPBgNVHRMBAf8EBTADAQH/MAoGCCqGSM49BAMCA0cAMEQCIAMeNi4HFyO/zPm8r0EKE1iZvaYBPVRQyVxi/3BPQs8qAiAM/ETgW9lHw8r7mfd1HlHt/LgR8I44xfOSUKUJwSuDCw==";
    const INTERMEDIATE_WITH_ANOTHER_SIGNATURE: &str = "MIIBMzCB2qADAgECAgEDMAoGCCqGSM49BAMCMBQxEjAQBgNVBAMMCVRlc3QgUm9vdDAgFw0yMDAxMDEwMDAwMDBaGA8yMDUwMDEwMTAwMDAwMFowHDEaMBgGA1UEAwwRVGVzdCBJbnRlcm1lZGlhdGUwWTATBgcqhkjOPQIBBggqhkjOPQMBBwNCAASP1o47scYn92mEAWTKg/OPXWS/CieBvql+pt5HIAReeVu76WlPho5IdKITBEfEVrHAgp7Tj+txmvVPNOccsB6AoxMwETAPBgNVHRMBAf8EBTADAQH/MAoGCCqGSM49BAMCA0gAMEUCIAMeNi4HFyO/zPm8r0EKE1iZvaYBPVRQyVxi/3BPQs8qAiEA8wO7HqQmuD01BGYIiuGuEcAu6L0Y3tiRYWkluTs3okY=";
    const INTERMEDIATE_OF_SECOND_ROOT: &str = "MIIBNTCB26ADAgECAgEEMAoGCCqGSM49BAMCMBUxEzARBgNVBAMMCk90aGVyIFJvb3QwIBcNMjAwMTAxMDAwMDAwWhgPMjA1MDAxMDEwMDAwMDBaMBwxGjAYBgNVBAMMEVRlc3QgSW50ZXJtZWRpYXRlMFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEj9aOO7HGJ/dphAFkyoPzj11kvwongb6pfqbeRyAEXnlbu+lpT4aOSHSiEwRHxFaxwIKe04/rcZr1TzTnHLAegKMTMBEwDwYDVR0TAQH/BAUwAwEB/zAKBggqhkjOPQQDAgNJADBGAiEAirF1XKbS0bd3ADKOg1g2E3kvphZmsXos9fR4vJ0o4DsCIQDXK5zlvlX/TC77KWoPdVBDlj0Kv/WKlaeuEnaLNEyu7A==";
    const FIRST_ROOT_SIGNED_BY_SECOND_ROOT: &str = "MIIBKzCB06ADAgECAgEFMAoGCCqGSM49BAMCMBUxEzARBgNVBAMMCk90aGVyIFJvb3QwIBcNMjAwMTAxMDAwMDAwWhgPMjA1MDAxMDEwMDAwMDBaMBQxEjAQBgNVBAMMCVRlc3QgUm9vdDBZMBMGByqGSM49AgEGCCqGSM49AwEHA0IABEFMC44WOtJjLHfJMV6YIrmGSbdeDP0KdymI2PuyLxACsgf0nhZ8MLK5vGeb0g4HyqFXdYP1RbEWcobNP1a3BDCjEzARMA8GA1UdEwEB/wQFMAMBAf8wCgYIKoZIzj0EAwIDRwAwRAIgS+MK2O1t3P9Gd3/66eCH517/KUSJbG039RlP+A1Bl2oCIH3k2Dl/AKkDhc0NahUA1ojFBdMB1qod1Pk/uG/P8x0q";
    const SECOND_ROOT_SIGNED_BY_FIRST_ROOT: &str = "MIIBdTCCARqgAwIBAgIBBzAKBggqhkjOPQQDAjAUMRIwEAYDVQQDDAlUZXN0IFJvb3QwIBcNMjAwMTAxMDAwMDAwWhgPMjA1MDAxMDEwMDAwMDBaMBUxEzARBgNVBAMMCk90aGVyIFJvb3QwWTATBgcqhkjOPQIBBggqhkjOPQMBBwNCAAQXkH7Qftx78OFRrgssij9hfNW30WFWrWyTs6ugUb/COqPSmaIm3LvioiJ22O03GiQC7gvTyJhDlllWUGUE9gPdo1owWDAPBgNVHRMBAf8EBTADAQH/MB0GA1UdDgQWBBTFlr3pSPKCr/Y/xV+qEDLLcwzVhDAmBgNVHSMEHzAdoRikFjAUMRIwEAYDVQQDDAlUZXN0IFJvb3SCAQEwCgYIKoZIzj0EAwIDSQAwRgIhANwUqNdfnv802KIkim6ZncWnrsuYorSoL20WtBan4fhfAiEA3ktjcNspHMBJrqV16ECmrfqbQnxAPLcsm+4AN7CYw4s=";
    const EXPIRED_INTERMEDIATE: &str = "MIIBeDCCAR+gAwIBAgIBCDAKBggqhkjOPQQDAjAUMRIwEAYDVQQDDAlUZXN0IFJvb3QwHhcNMjAwMTAxMDAwMDAwWhcNMjEwMTAxMDAwMDAwWjAcMRowGAYDVQQDDBFUZXN0IEludGVybWVkaWF0ZTBZMBMGByqGSM49AgEGCCqGSM49AwEHA0IABI/Wjjuxxif3aYQBZMqD849dZL8KJ4G+qX6m3kcgBF55W7vpaU+Gjkh0ohMER8RWscCCntOP63Ga9U805xywHoCjWjBYMA8GA1UdEwEB/wQFMAMBAf8wHQYDVR0OBBYEFFFsYdoCZKYOUDw7anRJiTRHRPfpMCYGA1UdIwQfMB2hGKQWMBQxEjAQBgNVBAMMCVRlc3QgUm9vdIIBATAKBggqhkjOPQQDAgNHADBEAiB85XXQqW/VBESXjzG2PGGrXgdPeNmkvDGkG01c2NMO5gIgBojUJYOGKKRwvUgxwDQ0WiNn6TlG9ohF7qcT7oI7URs=";
    const SHA1_INTERMEDIATE: &str = "MIIBeTCCASCgAwIBAgIBCTAJBgcqhkjOPQQBMBQxEjAQBgNVBAMMCVRlc3QgUm9vdDAgFw0yMDAxMDEwMDAwMDBaGA8yMDUwMDEwMTAwMDAwMFowHDEaMBgGA1UEAwwRVGVzdCBJbnRlcm1lZGlhdGUwWTATBgcqhkjOPQIBBggqhkjOPQMBBwNCAASP1o47scYn92mEAWTKg/OPXWS/CieBvql+pt5HIAReeVu76WlPho5IdKITBEfEVrHAgp7Tj+txmvVPNOccsB6Ao1owWDAPBgNVHRMBAf8EBTADAQH/MB0GA1UdDgQWBBRRbGHaAmSmDlA8O2p0SYk0R0T36TAmBgNVHSMEHzAdoRikFjAUMRIwEAYDVQQDDAlUZXN0IFJvb3SCAQEwCQYHKoZIzj0EAQNIADBFAiBinxWnFOyjaho38+pRhmlBfJbbumo52ipvDmG6ZPPRHgIhAPauxlCUvf3jJyw68dV4ZAwnP2epzwrUoRs5xNGUFzzH";
    const RENEWED_INTERMEDIATE: &str = "MIIBfDCCASGgAwIBAgIBCjAKBggqhkjOPQQDAjAUMRIwEAYDVQQDDAlUZXN0IFJvb3QwIBcNMjAwMTAxMDAwMDAwWhgPMjA1MDAxMDEwMDAwMDBaMBwxGjAYBgNVBAMMEVRlc3QgSW50ZXJtZWRpYXRlMFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEj9aOO7HGJ/dphAFkyoPzj11kvwongb6pfqbeRyAEXnlbu+lpT4aOSHSiEwRHxFaxwIKe04/rcZr1TzTnHLAegKNaMFgwDwYDVR0TAQH/BAUwAwEB/zAdBgNVHQ4EFgQUUWxh2gJkpg5QPDtqdEmJNEdE9+kwJgYDVR0jBB8wHaEYpBYwFDESMBAGA1UEAwwJVGVzdCBSb290ggEBMAoGCCqGSM49BAMCA0kAMEYCIQDPvd1SgLE+VNPh0VRqcoEnrRgmeh53hxSYBT6qLocEMwIhAIbiw8UzeYoF3X5MuTpPyNnus5KT/6bNqAevW0I4dMJt";
    const POLICY: &str = "MIIBdDCCARugAwIBAgIBCzAKBggqhkjOPQQDAjAUMRIwEAYDVQQDDAlUZXN0IFJvb3QwIBcNMjAwMTAxMDAwMDAwWhgPMjA1MDAxMDEwMDAwMDBaMBYxFDASBgNVBAMMC1Rlc3QgUG9saWN5MFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEB5pBLoOgrfh7JBSRSIVVtoTMP7Na51aVsQpjPMlZsoB69Mx16MRAkCHI+1R18ndrY1KUcIRAm+LaTF6xesR1aKNaMFgwDwYDVR0TAQH/BAUwAwEB/zAdBgNVHQ4EFgQUCRcfY32fgR4WzMgSjj4YTd952HwwJgYDVR0jBB8wHaEYpBYwFDESMBAGA1UEAwwJVGVzdCBSb290ggEBMAoGCCqGSM49BAMCA0cAMEQCIEZzmjfkafGA+IgtMZF7gAo0xUEtsWMOrMcQ3o3vHuVbAiBzCSwbw33NG5SVCi2+jMdbtZQgSRtTkFIHPsPQ6LPruw==";
    const POLICY_WITHOUT_INTERMEDIATES: &str = "MIIBeDCCAR6gAwIBAgIBDDAKBggqhkjOPQQDAjAUMRIwEAYDVQQDDAlUZXN0IFJvb3QwIBcNMjAwMTAxMDAwMDAwWhgPMjA1MDAxMDEwMDAwMDBaMBYxFDASBgNVBAMMC1Rlc3QgUG9saWN5MFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEB5pBLoOgrfh7JBSRSIVVtoTMP7Na51aVsQpjPMlZsoB69Mx16MRAkCHI+1R18ndrY1KUcIRAm+LaTF6xesR1aKNdMFswEgYDVR0TAQH/BAgwBgEB/wIBADAdBgNVHQ4EFgQUCRcfY32fgR4WzMgSjj4YTd952HwwJgYDVR0jBB8wHaEYpBYwFDESMBAGA1UEAwwJVGVzdCBSb290ggEBMAoGCCqGSM49BAMCA0gAMEUCIQDdSjzajkCMJ7MBSDTcWQvLNTwGSrEsDzYlzsWk28DxCwIgSipOzaDQaaMhjnW6rHPzbnIT8bMOZYl3bNjYfZbDVgc=";
    const INTERMEDIATE_OF_POLICY: &str = "MIIBdzCCARygAwIBAgIBDTAKBggqhkjOPQQDAjAWMRQwEgYDVQQDDAtUZXN0IFBvbGljeTAgFw0yMDAxMDEwMDAwMDBaGA8yMDUwMDEwMTAwMDAwMFowHDEaMBgGA1UEAwwRVGVzdCBJbnRlcm1lZGlhdGUwWTATBgcqhkjOPQIBBggqhkjOPQMBBwNCAASP1o47scYn92mEAWTKg/OPXWS/CieBvql+pt5HIAReeVu76WlPho5IdKITBEfEVrHAgp7Tj+txmvVPNOccsB6Ao1MwUTAPBgNVHRMBAf8EBTADAQH/MB0GA1UdDgQWBBRRbGHaAmSmDlA8O2p0SYk0R0T36TAfBgNVHSMEGDAWgBQJFx9jfZ+BHhbMyBKOPhhN33nYfDAKBggqhkjOPQQDAgNJADBGAiEAkZ+WXscSOva3gwp3wtCMLmA/hOVrgQhgyrw2xHmDpk0CIQCf0ZXseMFAkdZIAvZjPhIvYRwoGQ28/HCScNT31rMc/Q==";
    const SITE_WITH_ADDRESS_OF_ITS_ISSUER: &str = "MIIBnDCCAUOgAwIBAgIBEjAKBggqhkjOPQQDAjAcMRowGAYDVQQDDBFUZXN0IEludGVybWVkaWF0ZTAgFw0yMDAxMDEwMDAwMDBaGA8yMDUwMDEwMTAwMDAwMFowFjEUMBIGA1UEAwwLc2VydmVyLnRlc3QwWTATBgcqhkjOPQIBBggqhkjOPQMBBwNCAATa6RF9hrstDuIKFwRgl0PWyCiBLtT+LYiZmsOY8Lnk+ruybO+JepuOcmxZicQnxe/F/JMq0T7wyjQFMFkaOOBBo3oweDAWBgNVHREEDzANggtzZXJ2ZXIudGVzdDA/BggrBgEFBQcBAQQzMDEwLwYIKwYBBQUHMAKGI2h0dHA6Ly9pc3N1ZXIudGVzdC9pbnRlcm1lZGlhdGUuY3J0MB0GA1UdDgQWBBSyAcNxFd12pzy7Qizc0WtjhvOTHzAKBggqhkjOPQQDAgNHADBEAiACjVW5sau2xNqNTSlWCQ1MwhK3nSQWBexfsrRtuMdx7gIgNhOPBcqfQVm0eiluttg85D1KglQHBqZUioIJHMbQfCo=";
    const INTERMEDIATE_WITH_ADDRESS_OF_ITS_ISSUER: &str = "MIIBsjCCAVmgAwIBAgIBETAKBggqhkjOPQQDAjAWMRQwEgYDVQQDDAtUZXN0IFBvbGljeTAgFw0yMDAxMDEwMDAwMDBaGA8yMDUwMDEwMTAwMDAwMFowHDEaMBgGA1UEAwwRVGVzdCBJbnRlcm1lZGlhdGUwWTATBgcqhkjOPQIBBggqhkjOPQMBBwNCAASP1o47scYn92mEAWTKg/OPXWS/CieBvql+pt5HIAReeVu76WlPho5IdKITBEfEVrHAgp7Tj+txmvVPNOccsB6Ao4GPMIGMMA8GA1UdEwEB/wQFMAMBAf8wOQYIKwYBBQUHAQEELTArMCkGCCsGAQUFBzAChh1odHRwOi8vaXNzdWVyLnRlc3QvcG9saWN5LmNydDAdBgNVHQ4EFgQUUWxh2gJkpg5QPDtqdEmJNEdE9+kwHwYDVR0jBBgwFoAUCRcfY32fgR4WzMgSjj4YTd952HwwCgYIKoZIzj0EAwIDRwAwRAIgUyc6vIoYrJK5pE0H2J+x6NkBq6ttN6vvyiuMvAUC8L4CIHac33vo0K+0ym8qdYVN77NqrAHWFSU4haLQ7ePgDpol";
    const SITE_NAMING_ITS_ISSUER: &str = "MIIBhDCCASqgAwIBAgIBDjAKBggqhkjOPQQDAjAcMRowGAYDVQQDDBFUZXN0IEludGVybWVkaWF0ZTAgFw0yMDAxMDEwMDAwMDBaGA8yMDUwMDEwMTAwMDAwMFowFjEUMBIGA1UEAwwLc2VydmVyLnRlc3QwWTATBgcqhkjOPQIBBggqhkjOPQMBBwNCAATa6RF9hrstDuIKFwRgl0PWyCiBLtT+LYiZmsOY8Lnk+ruybO+JepuOcmxZicQnxe/F/JMq0T7wyjQFMFkaOOBBo2EwXzAWBgNVHREEDzANggtzZXJ2ZXIudGVzdDAmBgNVHSMEHzAdoRikFjAUMRIwEAYDVQQDDAlUZXN0IFJvb3SCAQMwHQYDVR0OBBYEFLIBw3EV3XanPLtCLNzRa2OG85MfMAoGCCqGSM49BAMCA0gAMEUCIFVgQu8XpNhecbIppWzmz4d6TsudySx309R0qSTLnH/JAiEAxZEqHM7JLBUD8KfM7ZSSSmjeJOBOZLv9OKVYGNJWZM0=";
    const CLIENT_SITE: &str = "MIIBqTCCAU+gAwIBAgIBEDAKBggqhkjOPQQDAjAcMRowGAYDVQQDDBFUZXN0IEludGVybWVkaWF0ZTAgFw0yMDAxMDEwMDAwMDBaGA8yMDUwMDEwMTAwMDAwMFowFjEUMBIGA1UEAwwLc2VydmVyLnRlc3QwWTATBgcqhkjOPQIBBggqhkjOPQMBBwNCAATa6RF9hrstDuIKFwRgl0PWyCiBLtT+LYiZmsOY8Lnk+ruybO+JepuOcmxZicQnxe/F/JMq0T7wyjQFMFkaOOBBo4GFMIGCMAwGA1UdEwEB/wQCMAAwFgYDVR0RBA8wDYILc2VydmVyLnRlc3QwEwYDVR0lBAwwCgYIKwYBBQUHAwIwHQYDVR0OBBYEFLIBw3EV3XanPLtCLNzRa2OG85MfMCYGA1UdIwQfMB2hGKQWMBQxEjAQBgNVBAMMCVRlc3QgUm9vdIIBAzAKBggqhkjOPQQDAgNIADBFAiBNWPMUkkRAz5Z8f81XHQW60SgOtxHtbYE1tSBFuPJ9KgIhALbjJ/Kx0/EPEh3JOobjv57rpIvGbwfxnfU/+tk0Qpdw";
    const EXPIRED_SITE: &str = "MIIBpzCCAU2gAwIBAgIBDzAKBggqhkjOPQQDAjAcMRowGAYDVQQDDBFUZXN0IEludGVybWVkaWF0ZTAeFw0yMDAxMDEwMDAwMDBaFw0yMTAxMDEwMDAwMDBaMBYxFDASBgNVBAMMC3NlcnZlci50ZXN0MFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAE2ukRfYa7LQ7iChcEYJdD1sgogS7U/i2ImZrDmPC55Pq7smzviXqbjnJsWYnEJ8XvxfyTKtE+8Mo0BTBZGjjgQaOBhTCBgjAMBgNVHRMBAf8EAjAAMBYGA1UdEQQPMA2CC3NlcnZlci50ZXN0MBMGA1UdJQQMMAoGCCsGAQUFBwMBMB0GA1UdDgQWBBSyAcNxFd12pzy7Qizc0WtjhvOTHzAmBgNVHSMEHzAdoRikFjAUMRIwEAYDVQQDDAlUZXN0IFJvb3SCAQMwCgYIKoZIzj0EAwIDSAAwRQIhAMng4zyGsIwH/8Sr+9PzDqPXZ82oU11aGAjDzME1f1KbAiBR320Bu3NbVcp1phYuy221x7Kev/O93+4XltuXoagSnw==";
    const SITE: &str = "MIIBXzCCAQagAwIBAgIBBjAKBggqhkjOPQQDAjAcMRowGAYDVQQDDBFUZXN0IEludGVybWVkaWF0ZTAgFw0yMDAxMDEwMDAwMDBaGA8yMDUwMDEwMTAwMDAwMFowFjEUMBIGA1UEAwwLc2VydmVyLnRlc3QwWTATBgcqhkjOPQIBBggqhkjOPQMBBwNCAASJ+7mRhy0YfO2cHyKDmLAzShnuFQokT249LKDLS2/WHoRqp6ar8iu/JLg9psJDSE0Ty6QafcYI4ad/puNkmoMsoz0wOzAMBgNVHRMBAf8EAjAAMBYGA1UdEQQPMA2CC3NlcnZlci50ZXN0MBMGA1UdJQQMMAoGCCsGAQUFBwMBMAoGCCqGSM49BAMCA0cAMEQCIF75NqRLcAssk3/cS2L5qNvKKV7v4eu/cm1sH29JMaANAiBar1MvC+L4WPgIjbII+ryjCVsmxvHv1C3AzhDnMCXPvw==";

    fn fingerprint_of(certificate: &str) -> String {
        Certificate::from_der(&decode(certificate))
            .unwrap()
            .as_ref()
            .fingerprint()
    }

    fn leading_to_root(windows: &WindowsCertificates) -> Vec<Certificate> {
        windows.parse([]).intermediates.leading_to_root
    }

    /// Verifies the certificate of a server that also sends the certificates in `sent`.
    fn verify_site(windows: &WindowsCertificates, sent: &[&str]) -> c_int {
        verify_with(&mut windows.parse([]), SITE, sent, Some(c"server.test"), VALID_TIME)
    }

    #[test]
    fn intermediate_verifies_a_server_only_if_its_root_does() {
        let mut windows = WindowsCertificates::new();
        windows.roots.push((decode(SECOND_ROOT), true));
        windows.intermediates.push((decode(INTERMEDIATE), true));
        assert_eq!(verify_site(&windows, &[]), X509_V_ERR_UNABLE_TO_GET_ISSUER_CERT_LOCALLY);
        assert_eq!(
            verify_site(&windows, &[INTERMEDIATE]),
            X509_V_ERR_UNABLE_TO_GET_ISSUER_CERT_LOCALLY
        );
        assert_eq!(
            verify_site(&windows, &[INTERMEDIATE, FIRST_ROOT]),
            X509_V_ERR_SELF_SIGNED_CERT_IN_CHAIN
        );

        windows.roots.push((decode(FIRST_ROOT), true));
        assert_eq!(verify_site(&windows, &[]), X509_V_OK);

        windows.disallowed.insert(decode(FIRST_ROOT));
        assert_eq!(verify_site(&windows, &[]), X509_V_ERR_UNABLE_TO_GET_ISSUER_CERT_LOCALLY);
        assert_eq!(
            verify_site(&windows, &[INTERMEDIATE, FIRST_ROOT]),
            X509_V_ERR_UNABLE_TO_GET_ISSUER_CERT_LOCALLY
        );
    }

    #[test]
    fn chain_leads_past_a_disallowed_root_to_a_trusted_one() {
        let mut windows = WindowsCertificates::new();
        windows.roots.push((decode(FIRST_ROOT), true));
        windows.roots.push((decode(SECOND_ROOT), true));
        windows.disallowed.insert(decode(FIRST_ROOT));
        windows.intermediates.push((decode(INTERMEDIATE), true));
        assert_eq!(
            verify_site(&windows, &[INTERMEDIATE, FIRST_ROOT_SIGNED_BY_SECOND_ROOT]),
            X509_V_OK
        );

        windows
            .intermediates
            .push((decode(FIRST_ROOT_SIGNED_BY_SECOND_ROOT), true));
        assert_eq!(verify_site(&windows, &[]), X509_V_OK);
    }

    #[test]
    fn disallowed_intermediate_is_in_no_chain() {
        let mut windows = WindowsCertificates::new();
        windows.roots.push((decode(FIRST_ROOT), true));
        windows.roots.push((decode(SECOND_ROOT), true));
        windows.intermediates.push((decode(INTERMEDIATE), true));
        windows.disallowed.insert(decode(INTERMEDIATE));
        assert_eq!(verify_site(&windows, &[]), X509_V_ERR_UNABLE_TO_GET_ISSUER_CERT_LOCALLY);
        assert_eq!(
            verify_site(&windows, &[INTERMEDIATE]),
            X509_V_ERR_UNABLE_TO_GET_ISSUER_CERT_LOCALLY
        );
        assert_eq!(
            verify_site(&windows, &[INTERMEDIATE, INTERMEDIATE_OF_SECOND_ROOT]),
            X509_V_OK
        );

        windows.intermediates.push((decode(INTERMEDIATE_OF_SECOND_ROOT), true));
        assert_eq!(verify_site(&windows, &[INTERMEDIATE]), X509_V_OK);
    }

    #[test]
    fn disallowed_intermediate_is_known_by_its_signed_part() {
        let mut windows = WindowsCertificates::new();
        windows.roots.push((decode(FIRST_ROOT), true));
        for certificate in [INTERMEDIATE, INTERMEDIATE_WITH_ANOTHER_SIGNATURE] {
            windows.disallowed.clear();
            assert_eq!(verify_site(&windows, &[certificate]), X509_V_OK);
            windows.disallowed.insert(decode(INTERMEDIATE));
            assert_eq!(
                verify_site(&windows, &[certificate]),
                X509_V_ERR_UNABLE_TO_GET_ISSUER_CERT_LOCALLY
            );
        }
    }

    #[test]
    fn disallowed_certificate_that_is_trusted_already_is_rejected() {
        let mut windows = WindowsCertificates::new();
        windows.roots.push((decode(FIRST_ROOT), true));
        for intermediates in [vec![], vec![(decode(INTERMEDIATE), true)]] {
            windows.intermediates = intermediates;
            assert_eq!(verify_site(&windows, &[INTERMEDIATE]), X509_V_OK);
            for certificate in [SITE, FIRST_ROOT] {
                let mut trust = windows.parse([]);
                trust.intermediates.disallowed = Some(Arc::new(signed_parts(&[decode(certificate)])));
                let host = Some(c"server.test");
                assert_eq!(
                    verify_with(&mut trust, SITE, &[INTERMEDIATE], host, VALID_TIME),
                    X509_V_ERR_CERT_REJECTED
                );
            }
        }
    }

    #[test]
    fn root_that_is_an_intermediate_as_well_stays_a_root() {
        let mut windows = WindowsCertificates::new();
        windows.roots.push((decode(INTERMEDIATE), true));
        windows.intermediates.push((decode(INTERMEDIATE), true));
        assert_eq!(verify_site(&windows, &[]), X509_V_OK);

        windows.roots[0] = (decode(FIRST_ROOT), true);
        windows.intermediates[0] = (decode(FIRST_ROOT), true);
        assert_eq!(verify_site(&windows, &[INTERMEDIATE]), X509_V_OK);
    }

    #[test]
    fn intermediate_that_is_not_for_servers_leads_to_no_root() {
        let mut windows = WindowsCertificates::new();
        windows.roots.push((decode(FIRST_ROOT), true));
        windows.intermediates.push((decode(INTERMEDIATE), false));
        assert_eq!(verify_site(&windows, &[]), X509_V_ERR_UNABLE_TO_GET_ISSUER_CERT_LOCALLY);
    }

    #[test]
    fn intermediate_that_leads_nowhere_does_not_hide_another_one() {
        for [first, second] in [
            [INTERMEDIATE, INTERMEDIATE_OF_SECOND_ROOT],
            [INTERMEDIATE_OF_SECOND_ROOT, INTERMEDIATE],
        ] {
            let mut windows = WindowsCertificates::new();
            windows.roots.push((decode(FIRST_ROOT), true));
            windows.intermediates.push((decode(first), true));
            windows.intermediates.push((decode(second), true));
            assert_eq!(verify_site(&windows, &[]), X509_V_OK);
            assert_eq!(verify_site(&windows, &[INTERMEDIATE_OF_SECOND_ROOT]), X509_V_OK);
            assert_eq!(
                verify_site(&windows, &[INTERMEDIATE_OF_SECOND_ROOT, SECOND_ROOT]),
                X509_V_OK
            );

            windows.intermediates.push((decode(SECOND_ROOT), true));
            assert_eq!(verify_site(&windows, &[]), X509_V_OK);
        }
    }

    #[test]
    fn expired_intermediate_does_not_hide_a_valid_one() {
        for [first, second] in [
            [INTERMEDIATE, EXPIRED_INTERMEDIATE],
            [EXPIRED_INTERMEDIATE, INTERMEDIATE],
        ] {
            let mut windows = WindowsCertificates::new();
            windows.roots.push((decode(FIRST_ROOT), true));
            windows.intermediates.push((decode(first), true));
            windows.intermediates.push((decode(second), true));
            let intermediates = leading_to_root(&windows);
            assert_eq!(intermediates.len(), 1);
            assert_eq!(intermediates[0].as_ref().fingerprint(), fingerprint_of(INTERMEDIATE));
            assert_eq!(verify_site(&windows, &[]), X509_V_OK);
            assert_eq!(verify_site(&windows, &[EXPIRED_INTERMEDIATE]), X509_V_OK);
        }
    }

    #[test]
    fn intermediate_with_a_weak_signature_does_not_hide_another_one() {
        let mut windows = WindowsCertificates::new();
        windows.roots.push((decode(FIRST_ROOT), true));
        windows.intermediates.push((decode(SHA1_INTERMEDIATE), true));
        assert_ne!(verify_site(&windows, &[]), X509_V_OK);
        assert_eq!(verify_site(&windows, &[INTERMEDIATE]), X509_V_OK);
        windows.intermediates.push((decode(INTERMEDIATE), true));
        assert_eq!(verify_site(&windows, &[]), X509_V_OK);
        assert_eq!(verify_site(&windows, &[SHA1_INTERMEDIATE]), X509_V_OK);
    }

    #[test]
    fn intermediates_with_the_same_key_are_told_apart() {
        for [first, second] in [
            [INTERMEDIATE, RENEWED_INTERMEDIATE],
            [RENEWED_INTERMEDIATE, INTERMEDIATE],
        ] {
            let mut windows = WindowsCertificates::new();
            windows.roots.push((decode(FIRST_ROOT), true));
            windows.intermediates.push((decode(first), true));
            windows.intermediates.push((decode(second), true));
            let host = Some(c"server.test");
            let mut trust = windows.parse([]);
            assert_eq!(
                verify_with(&mut trust, SITE_NAMING_ITS_ISSUER, &[], host, VALID_TIME),
                X509_V_OK
            );
        }
    }

    #[test]
    fn intermediate_leads_to_a_root_along_with_one_that_the_server_sends() {
        let mut windows = WindowsCertificates::new();
        windows.roots.push((decode(FIRST_ROOT), true));
        windows.intermediates.push((decode(INTERMEDIATE_OF_POLICY), true));
        assert_eq!(verify_site(&windows, &[]), X509_V_ERR_UNABLE_TO_GET_ISSUER_CERT_LOCALLY);
        assert_eq!(verify_site(&windows, &[POLICY]), X509_V_OK);
    }

    #[test]
    fn issuer_that_an_intermediate_of_the_system_names_can_be_fetched() {
        let mut windows = WindowsCertificates::new();
        windows.roots.push((decode(FIRST_ROOT), true));
        windows
            .intermediates
            .push((decode(INTERMEDIATE_WITH_ADDRESS_OF_ITS_ISSUER), true));
        let verify = |site, fetched: &[&str]| {
            let host = Some(c"server.test");
            verify_with_fetched(&mut windows.parse([]), site, &[], fetched, host, VALID_TIME)
        };

        let (error, urls) = verify(SITE, &[]);
        assert_eq!(error, X509_V_ERR_UNABLE_TO_GET_ISSUER_CERT_LOCALLY);
        assert_eq!(urls, ["http://issuer.test/policy.crt"]);
        assert_eq!(verify(SITE, &[POLICY]).0, X509_V_OK);

        let (_, urls) = verify(SITE_WITH_ADDRESS_OF_ITS_ISSUER, &[]);
        assert_eq!(
            urls,
            ["http://issuer.test/intermediate.crt", "http://issuer.test/policy.crt"]
        );
        assert_eq!(verify(SITE_WITH_ADDRESS_OF_ITS_ISSUER, &[INTERMEDIATE]).0, X509_V_OK);
    }

    #[test]
    fn intermediate_that_no_chain_may_have_does_not_hide_the_one_that_the_server_sends() {
        let mut windows = WindowsCertificates::new();
        windows.roots.push((decode(FIRST_ROOT), true));
        windows.intermediates.push((decode(POLICY_WITHOUT_INTERMEDIATES), true));
        windows.intermediates.push((decode(INTERMEDIATE_OF_POLICY), true));
        assert_ne!(verify_site(&windows, &[]), X509_V_OK);
        assert_eq!(verify_site(&windows, &[INTERMEDIATE]), X509_V_OK);
    }

    #[test]
    fn intermediates_of_the_system_never_break_a_chain() {
        let certificates = [
            INTERMEDIATE,
            INTERMEDIATE_OF_SECOND_ROOT,
            SHA1_INTERMEDIATE,
            EXPIRED_INTERMEDIATE,
            POLICY,
            POLICY_WITHOUT_INTERMEDIATES,
            INTERMEDIATE_OF_POLICY,
            SECOND_ROOT_SIGNED_BY_FIRST_ROOT,
        ];
        let mut choices = vec![Vec::new()];
        for first in certificates {
            choices.push(vec![first]);
            for second in certificates {
                if second != first {
                    choices.push(vec![first, second]);
                }
            }
        }

        let mut repaired = 0;
        for site in [SITE, SITE_NAMING_ITS_ISSUER] {
            for sent in &choices {
                let verify = |trust: &mut SystemTrust| verify_with(trust, site, sent, Some(c"server.test"), VALID_TIME);
                let mut windows = WindowsCertificates::new();
                windows.roots.push((decode(FIRST_ROOT), true));
                let expected = verify(&mut windows.parse([]));
                for installed in &choices {
                    windows.intermediates = installed
                        .iter()
                        .map(|&certificate| (decode(certificate), true))
                        .collect();
                    let actual = verify(&mut windows.parse([]));
                    // The error decides what's fetched, so it has to be the same one.
                    assert!(
                        actual == X509_V_OK || actual == expected,
                        "{actual} rather than {expected}, sent: {sent:?}, installed: {installed:?}"
                    );
                    repaired += usize::from(actual != expected);
                }
            }
        }
        assert_ne!(repaired, 0);
    }

    #[test]
    fn unusable_intermediate_does_not_keep_another_one_from_being_fetched() {
        for unusable in [INTERMEDIATE_OF_SECOND_ROOT, SHA1_INTERMEDIATE] {
            let mut windows = WindowsCertificates::new();
            windows.roots.push((decode(FIRST_ROOT), true));
            windows.intermediates.push((decode(unusable), true));
            assert_eq!(verify_site(&windows, &[]), X509_V_ERR_UNABLE_TO_GET_ISSUER_CERT_LOCALLY);
            let (mut trust, host) = (windows.parse([]), Some(c"server.test"));
            assert_eq!(
                verify_with_fetched(&mut trust, SITE, &[], &[INTERMEDIATE], host, VALID_TIME).0,
                X509_V_OK
            );
        }
    }

    #[test]
    fn error_of_the_site_itself_is_kept() {
        let mut windows = WindowsCertificates::new();
        windows.roots.push((decode(FIRST_ROOT), true));
        windows.intermediates.push((decode(INTERMEDIATE), true));
        let mut trust = windows.parse([]);
        for (site, host, error) in [
            (EXPIRED_SITE, c"server.test", X509_V_ERR_CERT_HAS_EXPIRED),
            (CLIENT_SITE, c"server.test", X509_V_ERR_INVALID_PURPOSE),
            (SITE, c"wrong.test", X509_V_ERR_HOSTNAME_MISMATCH),
        ] {
            assert_eq!(verify_with(&mut trust, site, &[], Some(host), VALID_TIME), error);
        }
    }

    #[test]
    fn intermediate_that_leads_only_to_a_disallowed_root_is_left_out() {
        let mut windows = WindowsCertificates::new();
        windows.roots.push((decode(FIRST_ROOT), true));
        windows.intermediates.push((decode(INTERMEDIATE), true));
        assert_eq!(leading_to_root(&windows).len(), 1);
        windows.disallowed.insert(decode(FIRST_ROOT));
        assert!(leading_to_root(&windows).is_empty());

        windows.roots.push((decode(SECOND_ROOT), true));
        assert!(leading_to_root(&windows).is_empty());
        windows
            .intermediates
            .push((decode(FIRST_ROOT_SIGNED_BY_SECOND_ROOT), true));
        assert_eq!(leading_to_root(&windows).len(), 2);
        assert_eq!(verify_site(&windows, &[]), X509_V_OK);
    }

    #[test]
    fn roots_that_signed_each_other_end_a_chain() {
        let mut windows = WindowsCertificates::new();
        windows.roots.push((decode(FIRST_ROOT), true));
        windows.roots.push((decode(SECOND_ROOT), true));
        for certificate in [
            FIRST_ROOT_SIGNED_BY_SECOND_ROOT,
            SECOND_ROOT_SIGNED_BY_FIRST_ROOT,
            INTERMEDIATE,
        ] {
            windows.intermediates.push((decode(certificate), true));
        }
        assert_eq!(leading_to_root(&windows).len(), 3);
        assert_eq!(verify_site(&windows, &[]), X509_V_OK);

        windows.roots.remove(0);
        assert_eq!(leading_to_root(&windows).len(), 2);
        assert_eq!(verify_site(&windows, &[]), X509_V_OK);
    }

    #[test]
    fn self_signed_intermediate_is_no_root() {
        let mut windows = WindowsCertificates::new();
        windows.roots.push((decode(SECOND_ROOT), true));
        windows.intermediates.push((decode(FIRST_ROOT), true));
        windows.intermediates.push((decode(INTERMEDIATE), true));
        assert!(leading_to_root(&windows).is_empty());
        assert_eq!(verify_site(&windows, &[]), X509_V_ERR_UNABLE_TO_GET_ISSUER_CERT_LOCALLY);
        assert_eq!(
            verify_site(&windows, &[INTERMEDIATE, FIRST_ROOT]),
            X509_V_ERR_SELF_SIGNED_CERT_IN_CHAIN
        );
    }

    #[test]
    fn certificate_of_a_server_can_be_a_root() {
        let mut windows = WindowsCertificates::new();
        windows.intermediates.push((decode(SITE), true));
        assert_eq!(verify_site(&windows, &[]), X509_V_ERR_UNABLE_TO_GET_ISSUER_CERT_LOCALLY);
        windows.roots.push((decode(SITE), true));
        assert_eq!(verify_site(&windows, &[]), X509_V_OK);
        assert_eq!(verify_site(&windows, &[INTERMEDIATE]), X509_V_OK);
    }

    #[test]
    fn unknown_restrictions_leave_only_windows_trust() {
        let root = decode(ROOT);
        let mut windows = WindowsCertificates::new();
        windows.knows_all_restrictions = false;
        assert_eq!(
            verify_server(windows.trusted([root.as_slice()])),
            X509_V_ERR_UNABLE_TO_GET_ISSUER_CERT_LOCALLY
        );
        windows.roots.push((root.clone(), true));
        let certificates = windows.trusted(mozilla_roots());
        assert_eq!(certificates.len(), 1);
        assert_eq!(verify_server(certificates), X509_V_OK);

        windows.disallowed.insert(root);
        assert!(windows.trusted(mozilla_roots()).is_empty());
    }

    #[test]
    fn bundled_root_cannot_override_windows_usage() {
        let root = decode(ROOT);
        let mut windows = WindowsCertificates::new();
        windows.roots.push((root.clone(), false));
        assert_eq!(
            verify_server(windows.trusted([root.as_slice()])),
            X509_V_ERR_UNABLE_TO_GET_ISSUER_CERT_LOCALLY
        );
    }

    #[test]
    fn installed_root_is_trusted_only_once() {
        let root = decode(ROOT);
        let mut windows = WindowsCertificates::new();
        windows.roots.push((root.clone(), true));
        assert_eq!(verify_server(windows.trusted([])), X509_V_OK);
        let certificates = windows.trusted([root.as_slice()]);
        assert_eq!(certificates.len(), 1);
        assert_eq!(verify_server(certificates), X509_V_OK);
    }

    #[test]
    fn excluded_roots_require_windows_trust() {
        let mut excluded = 0;
        for root in mozilla_roots() {
            let certificate = Certificate::from_der(root).unwrap();
            let name = certificate.as_ref().subject_common_name();
            if !matches!(
                name.as_str(),
                "Izenpe.com" | "Autoridad de Certificacion Firmaprofesional CIF A62634068" | "emSign Root CA - G1"
            ) && !name.starts_with("NetLock Arany")
            {
                continue;
            }
            excluded += 1;
            let mut windows = WindowsCertificates::new();
            assert!(windows.trusted([root]).is_empty(), "{name}");
            windows.roots.push((root.to_vec(), true));
            assert_eq!(windows.trusted([root]).len(), 1);
        }
        assert_eq!(excluded, 4);
    }

    #[test]
    fn bundled_roots_parse_completely() {
        let roots = webpki_root_certs::TLS_SERVER_ROOT_CERTS;
        assert!(!roots.is_empty());
        for root in roots {
            assert!(Certificate::from_der(root.as_ref()).is_some());
        }
        let trusted = WindowsCertificates::new().trusted(mozilla_roots());
        assert_eq!(trusted.len(), roots.len() - 4);
    }

    fn bundled_root() -> Vec<Certificate> {
        WindowsCertificates::new().trusted([decode(ROOT).as_slice()])
    }

    #[test]
    fn bundled_root_does_not_allow_another_host() {
        assert_eq!(
            verify(bundled_root(), SERVER, Some(c"wrong.test"), VALID_TIME),
            X509_V_ERR_HOSTNAME_MISMATCH
        );
    }

    #[test]
    fn bundled_root_does_not_allow_an_expired_certificate() {
        assert_eq!(
            verify(bundled_root(), SERVER, Some(c"server.test"), 1_893_456_001),
            X509_V_ERR_CERT_HAS_EXPIRED
        );
    }

    #[test]
    fn bundled_root_does_not_allow_a_client_certificate() {
        assert_eq!(
            verify(bundled_root(), CLIENT, Some(c"server.test"), VALID_TIME),
            X509_V_ERR_INVALID_PURPOSE
        );
    }
}
