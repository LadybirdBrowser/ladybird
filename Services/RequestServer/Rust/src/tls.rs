/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the service offers in its TLS handshakes, and how it has libcurl verify the certificates of servers.

use core::ffi::{CStr, c_int, c_long, c_void};
use std::ffi::CString;
use std::rc::Rc;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::aia::{AiaCollector, apply_aia_verification};
use crate::certificate_exceptions::has_any_certificate_exception;
use crate::curl_sys::*;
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
                let count = if enabled.is_null() { 0 } else { OPENSSL_sk_num(enabled) };
                for i in 0..count {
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

/// The version of the OpenSSL that libcurl says it uses, in what `curl_version_info()` has as its `ssl_version`.
fn openssl_version_from_curl_ssl_version(ssl_version: &str) -> Option<&str> {
    // MultiSSL builds list every backend and parenthesize the inactive ones, in no particular order.
    ssl_version
        .split(' ')
        .find_map(|backend| backend.strip_prefix("OpenSSL/"))
}

fn openssl_version_used_by_curl() -> Option<&'static str> {
    // SAFETY: libcurl gives a description of itself that lives as long as the process, as do the strings in it.
    let ssl_version = unsafe {
        let version_info = curl_version_info(CURLVERSION_NOW);
        assert!(!version_info.is_null());
        let ssl_version = (*version_info).ssl_version;
        if ssl_version.is_null() {
            return None;
        }
        CStr::from_ptr(ssl_version)
    };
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

/// Sets what the handle offers in its TLS handshakes. `configure_certificate_verification()` does this as well.
/// Returns a `CURLcode`.
///
/// # Safety
/// `easy` must be a live easy handle.
pub unsafe fn configure_tls_handshake(easy: *mut CURL) -> c_int {
    // Other TLS backends read these options in a syntax of their own.
    static TLS_BACKEND_IS_OPENSSL: OnceLock<bool> = OnceLock::new();
    if !*TLS_BACKEND_IS_OPENSSL.get_or_init(|| openssl_version_used_by_curl().is_some()) {
        return CURLE_OK;
    }

    static SUPPORTS_HTTPS_PROXIES: OnceLock<bool> = OnceLock::new();
    let supports_https_proxies = *SUPPORTS_HTTPS_PROXIES.get_or_init(|| {
        // SAFETY: libcurl gives a description of itself that lives as long as the process.
        unsafe { (*curl_version_info(CURLVERSION_NOW)).features & CURL_VERSION_HTTPS_PROXY != 0 }
    });
    let set_cipher_suites = |option: c_int, proxy_option: c_int, cipher_suites: &CStr| {
        // The host's configuration enables none of our cipher suites, so its own list stays.
        if cipher_suites.is_empty() {
            return CURLE_OK;
        }
        // SAFETY: The caller gave a live easy handle, and the option takes a string, which libcurl copies.
        let result = unsafe { curl_easy_setopt(easy, option, cipher_suites.as_ptr()) };
        if result != CURLE_OK || !supports_https_proxies {
            return result;
        }
        // SAFETY: As above.
        unsafe { curl_easy_setopt(easy, proxy_option, cipher_suites.as_ptr()) }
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

/// Makes the handle verify the certificates of servers the way the service wants them verified: with the exceptions
/// that the user granted, and collecting in `collector` what a refused certificate was refused for and where its
/// missing issuers can be fetched from. Returns a `CURLcode`.
///
/// # Safety
/// `easy` must be a live easy handle, and the collector must stay alive for as long as the handle may start a
/// connection.
pub unsafe fn configure_certificate_verification(easy: *mut CURL, collector: &Rc<AiaCollector>) -> c_int {
    // SAFETY: The caller gave a live easy handle.
    let result = unsafe { configure_tls_handshake(easy) };
    if result != CURLE_OK {
        return result;
    }

    // Exceptions may allow another host name, so our OpenSSL verifier must check names instead of curl.
    // Other backends keep curl's host name checks.
    collector
        .checks_host_name
        .set(curl_uses_openssl() && has_any_certificate_exception(&collector.host, collector.port));

    let callback: curl_ssl_ctx_callback = configure_ssl_context;
    // SAFETY: The caller gave a live easy handle. The first option takes a function with this signature, and the
    //         second a pointer that libcurl hands that function, which the caller keeps alive for as long as libcurl
    //         may do so.
    let result = unsafe { curl_easy_setopt(easy, CURLOPT_SSL_CTX_FUNCTION, callback) };
    if result != CURLE_OK {
        return result;
    }
    // SAFETY: As above.
    let result = unsafe { curl_easy_setopt(easy, CURLOPT_SSL_CTX_DATA, Rc::as_ptr(collector)) };
    if result != CURLE_OK {
        return result;
    }
    let verify_host: c_long = if collector.checks_host_name.get() { 0 } else { 2 };
    // SAFETY: The caller gave a live easy handle, and the option takes a long.
    unsafe { curl_easy_setopt(easy, CURLOPT_SSL_VERIFYHOST, verify_host) }
}

/// curl reads the certificates that Windows trusts when it is asked to, and opens the stores that they are in as
/// something to write to as well. The system refuses that to a process of low integrity, which RequestServer is in its
/// sandbox, and curl then goes on with no certificate that it trusts, so it would turn every server away. The stores
/// can still be opened to be read, so they are read here, and what is in them is added to what curl trusts. They are
/// read again as often as curl would read them again.
///
/// # Safety
/// `ssl_context` must be a live SSL context.
#[cfg(windows)]
unsafe fn trust_certificates_of_system(ssl_context: *mut SSL_CTX) {
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    use crate::system_trust_windows::certificates_trusted_by_system;

    struct Certificates {
        certificates: Vec<*mut X509>,
        expiry: Option<Instant>,
    }
    // SAFETY: OpenSSL counts the references to a certificate atomically.
    unsafe impl Send for Certificates {}

    const LIFETIME_OF_CERTIFICATES: Duration = Duration::from_secs(24 * 60 * 60);
    static CERTIFICATES: Mutex<Certificates> = Mutex::new(Certificates {
        certificates: Vec::new(),
        expiry: None,
    });

    let now = Instant::now();
    let mut trusted = CERTIFICATES.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    // SAFETY: Each certificate is parsed from bytes that are as long as is said, and is alive until it is freed here,
    //         when newer ones take its place. The caller gave a live context, which keeps its store alive.
    unsafe {
        if trusted.expiry.is_none_or(|expiry| now >= expiry) {
            let mut certificates = Vec::new();
            for encoded_certificate in certificates_trusted_by_system() {
                let mut bytes = encoded_certificate.as_ptr();
                let certificate = d2i_X509(
                    std::ptr::null_mut(),
                    &raw mut bytes,
                    encoded_certificate.len() as core::ffi::c_long,
                );
                if certificate.is_null() {
                    ERR_clear_error();
                } else {
                    certificates.push(certificate);
                }
            }

            // NB: Stores that could not be read leave what was read before, and are read again for the next
            //     connection.
            if !certificates.is_empty() {
                for certificate in std::mem::replace(&mut trusted.certificates, certificates) {
                    X509_free(certificate);
                }
                trusted.expiry = Some(now + LIFETIME_OF_CERTIFICATES);
            }
        }

        // NB: The store takes a reference of its own to what it is given. curl shares a store between connections, so
        //     a certificate may be in it already, which OpenSSL does not take for an error.
        let store = SSL_CTX_get_cert_store(ssl_context);
        for &certificate in &trusted.certificates {
            if X509_STORE_add_cert(store, certificate) != 1 {
                ERR_clear_error();
            }
        }
    }
}

/// curl matches the server's certificate against its Common Name when the certificate has no DNS or IP subject
/// alternative name. Fail verification of such certificates, so that only subject alternative names identify a server.
unsafe extern "C" fn verify_server_certificate_has_subject_alt_name(
    preverify_ok: c_int,
    context: *mut X509_STORE_CTX,
) -> c_int {
    // SAFETY: OpenSSL passes a live context.
    if preverify_ok == 0 || unsafe { X509_STORE_CTX_get_error_depth(context) } != 0 {
        return preverify_ok;
    }

    // SAFETY: The context is alive, and keeps the certificate that it is at alive. This extension decodes to a stack
    //         of general names, which the caller of the decoder owns and which is freed here. A certificate without
    //         the extension gives a null stack, which has no entries and which freeing does nothing for.
    let has_host_name = unsafe {
        let names: *mut OPENSSL_STACK = X509_get_ext_d2i(
            X509_STORE_CTX_get_current_cert(context),
            NID_subject_alt_name,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
        .cast();
        let count = if names.is_null() { 0 } else { OPENSSL_sk_num(names) };
        let has_host_name = (0..count).any(|i| {
            let name_type = (*OPENSSL_sk_value(names, i).cast::<GENERAL_NAME>()).type_;
            name_type == GEN_DNS || name_type == GEN_IPADD
        });
        GENERAL_NAMES_free(names);
        has_host_name
    };

    if has_host_name {
        return 1;
    }
    // SAFETY: The context is alive.
    unsafe { X509_STORE_CTX_set_error(context, X509_V_ERR_HOSTNAME_MISMATCH) };
    0
}

/// What libcurl calls with each SSL context that it makes for a handle, as `CURLOPT_SSL_CTX_FUNCTION`. The collector
/// arrives as `CURLOPT_SSL_CTX_DATA`, and is null on handles that lack AIA state.
///
/// # Safety
/// `ssl_context` must be the live SSL context of libcurl's TLS backend, and `aia_collector` must be null or point
/// into a live `Rc<AiaCollector>`.
pub unsafe extern "C" fn configure_ssl_context(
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

        // Keep curl's verify mode: it sets SSL_VERIFY_NONE and checks the verification result once the handshake is
        // done.
        SSL_CTX_set_verify(
            ssl_context,
            SSL_CTX_get_verify_mode(ssl_context),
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
        unsafe { apply_aia_verification(ssl_context, aia_collector.cast::<AiaCollector>().cast_const()) };
    }

    CURLE_OK
}
