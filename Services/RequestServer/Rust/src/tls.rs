/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the service offers in its TLS handshakes, and how it has libcurl verify the certificates of servers.

use core::ffi::{CStr, c_int, c_void};
use std::ffi::CString;
use std::rc::Rc;
#[cfg(windows)]
use std::sync::Mutex;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(windows)]
use std::time::{Duration, Instant};

use crate::aia::{AiaCollector, Peer, apply_aia_verification};
use crate::certificate_exceptions::has_any_certificate_exception;
use crate::curl::{self, Easy};
use crate::curl_sys::*;
#[cfg(windows)]
use crate::openssl::{Certificate, CertificateStore};
use crate::openssl::{CertificateRef, VerificationContext};
use crate::openssl_sys::*;
#[cfg(windows)]
use crate::system_trust_windows::certificates_trusted_by_system;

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

/// The certificates that Windows trusts, as of when they were last read.
#[cfg(windows)]
struct SystemTrust {
    certificates: Vec<Certificate>,
    /// A store of just these certificates, which is made for the first connection that can use it.
    store: Option<CertificateStore>,
    expiry: Option<Instant>,
}

#[cfg(windows)]
impl SystemTrust {
    /// As often as curl would replace a store that it caches.
    const LIFETIME: Duration = Duration::from_secs(24 * 60 * 60);

    const fn new() -> Self {
        Self {
            certificates: Vec::new(),
            store: None,
            expiry: None,
        }
    }

    /// Reads the DER encodings of the certificates with `read`, if that is due.
    fn update(&mut self, now: Instant, read: impl FnOnce() -> Vec<Vec<u8>>) {
        if self.expiry.is_some_and(|expiry| now < expiry) {
            return;
        }
        let certificates: Vec<Certificate> = read()
            .iter()
            .filter_map(|encoded_certificate| Certificate::from_der(encoded_certificate))
            .collect();

        // NB: If the certificates could not be read, keep what was read before and try again for the next connection.
        if certificates.is_empty() {
            return;
        }
        self.certificates = certificates;
        self.store = None;
        self.expiry = Some(now + Self::LIFETIME);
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
                self.store = unsafe { CertificateStore::new(&self.certificates, ssl_context) };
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

/// Has another thread read the certificates that Windows trusts, which the first connection would otherwise do before
/// its handshake. A connection that comes before they are read waits for the rest.
#[cfg(windows)]
pub fn read_certificates_of_system_ahead() {
    // NB: Without the thread, the first connection reads them.
    let _ = std::thread::Builder::new()
        .name("System certificates".to_owned())
        .spawn(|| {
            SYSTEM_TRUST
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .update(Instant::now(), certificates_trusted_by_system);
        });
}

/// curl can read the certificates that Windows trusts by itself (CURLSSLOPT_NATIVE_CA), but it then parses all of them
/// for every connection, before the handshake starts. It also opens their stores for writing, which the system refuses
/// to a low-integrity process, as RequestServer is in its sandbox. Opening the stores read-only still works, so we read
/// them here, and all connections share one parsed store.
///
/// # Safety
/// `ssl_context` must be a live SSL context.
#[cfg(windows)]
unsafe fn trust_certificates_of_system(ssl_context: *mut SSL_CTX) {
    let mut system_trust = SYSTEM_TRUST.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    system_trust.update(Instant::now(), certificates_trusted_by_system);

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

/// The `CURLOPT_SSL_CTX_FUNCTION` callback, which libcurl calls with each SSL context it makes for a handle. The
/// collector arrives as `CURLOPT_SSL_CTX_DATA`, and is null on handles that lack AIA state.
///
/// # Safety
/// `ssl_context` must be the live SSL context of libcurl's TLS backend, and `aia_collector` must be null or point
/// into a live `Rc<AiaCollector>`.
unsafe extern "C" fn configure_ssl_context(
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
            apply_aia_verification(ssl_context, aia_collector.cast::<AiaCollector>().cast_const(), peer);
        }
    }

    CURLE_OK
}

#[cfg(all(test, windows))]
mod tests {
    use core::ffi::c_ulong;

    use super::*;

    unsafe extern "C" {
        fn X509_STORE_set_flags(store: *mut X509_STORE, flags: c_ulong) -> c_int;
        fn X509_VERIFY_PARAM_get_flags(parameters: *const X509_VERIFY_PARAM) -> c_ulong;
    }

    const X509_V_FLAG_PARTIAL_CHAIN: c_ulong = 0x80000;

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

    /// The first certificates that this machine trusts.
    fn system_certificates(count: usize) -> Vec<Vec<u8>> {
        let mut certificates = certificates_trusted_by_system();
        certificates.dedup();
        assert!(certificates.len() >= count);
        certificates.truncate(count);
        certificates
    }

    #[test]
    fn connections_share_one_store_of_system_certificates() {
        let mut system_trust = SystemTrust::new();
        system_trust.update(Instant::now(), || system_certificates(2));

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
        let mut system_trust = SystemTrust::new();
        system_trust.update(Instant::now(), || system_certificates(2));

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
    fn system_certificates_are_reread_once_they_expire() {
        let mut system_trust = SystemTrust::new();
        let start = Instant::now();
        system_trust.update(start, || system_certificates(1));
        let before = Context::new();
        before.trust(&mut system_trust, true);

        system_trust.update(start + SystemTrust::LIFETIME / 2, || {
            unreachable!("nothing has expired")
        });
        system_trust.update(start + SystemTrust::LIFETIME, || system_certificates(2));
        let after = Context::new();
        after.trust(&mut system_trust, true);
        assert_eq!(before.trusted_certificate_count(), 1);
        assert_eq!(after.trusted_certificate_count(), 2);
    }

    #[test]
    fn failed_read_of_system_certificates_is_not_kept() {
        let mut system_trust = SystemTrust::new();
        let start = Instant::now();
        system_trust.update(start, Vec::new);
        let context = Context::new();
        let own_store = context.store();
        context.trust(&mut system_trust, true);
        assert_eq!(context.store(), own_store);

        // The next connection tries again.
        system_trust.update(start, || system_certificates(2));
        context.trust(&mut system_trust, true);
        assert_eq!(context.trusted_certificate_count(), 2);

        // A failed reread leaves what was read before in place, and the next connection tries again as well.
        let expiry = start + SystemTrust::LIFETIME;
        system_trust.update(expiry, Vec::new);
        let context = Context::new();
        context.trust(&mut system_trust, true);
        assert_eq!(context.trusted_certificate_count(), 2);
        system_trust.update(expiry, || system_certificates(1));
        let context = Context::new();
        context.trust(&mut system_trust, true);
        assert_eq!(context.trusted_certificate_count(), 1);
    }
}
