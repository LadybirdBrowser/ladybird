/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The UI process grants exceptions for user-trusted certificates that fail verification. Each is limited to one host
//! and port and to the errors the user reviewed, and lasts for this process's lifetime.

use core::ffi::c_uint;
use std::collections::HashMap;
use std::fmt::Write;
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};

use crate::ipc_types::Requests_CertificateError;
use crate::openssl_sys::{EVP_MAX_MD_SIZE, EVP_sha256, X509, X509_digest};

/// The errors a certificate is trusted in spite of.
struct TrustedCertificate {
    errors: Requests_CertificateError,
    error_details: String,
}

/// The trusted certificates of a host and port, by fingerprint.
type TrustedCertificates = HashMap<String, TrustedCertificate>;

// NB: Only the one thread of the service reaches the exceptions, both from its tasks and from the callbacks that
//     OpenSSL calls on it. The lock is there to make the static sound, and is never held across a call into OpenSSL.
static CERTIFICATE_EXCEPTIONS: LazyLock<Mutex<HashMap<String, TrustedCertificates>>> = LazyLock::new(Mutex::default);

fn certificate_exceptions() -> MutexGuard<'static, HashMap<String, TrustedCertificates>> {
    CERTIFICATE_EXCEPTIONS.lock().unwrap_or_else(PoisonError::into_inner)
}

fn exception_key(host: &str, port: u16) -> String {
    format!("{host}:{port}")
}

/// The hex-encoded SHA-256 digest of a certificate's DER encoding, or an empty string if it cannot be computed.
///
/// # Safety
/// `certificate` must point to a live certificate.
pub unsafe fn certificate_fingerprint(certificate: *const X509) -> String {
    let mut digest = [0u8; EVP_MAX_MD_SIZE];
    let mut digest_length: c_uint = 0;
    // SAFETY: The caller gave a live certificate, and the buffer has room for the longest digest there is.
    if unsafe { X509_digest(certificate, EVP_sha256(), digest.as_mut_ptr(), &raw mut digest_length) } != 1 {
        return String::new();
    }

    let mut fingerprint = String::with_capacity(2 * digest_length as usize);
    for byte in &digest[..digest_length as usize] {
        let _ = write!(fingerprint, "{byte:02x}");
    }
    fingerprint
}

pub fn add_certificate_exception(
    host: &str,
    port: u16,
    fingerprint: String,
    errors: Requests_CertificateError,
    error_details: String,
) {
    if fingerprint.is_empty() {
        return;
    }
    // The latest review covers all current errors and replaces earlier approvals.
    certificate_exceptions()
        .entry(exception_key(host, port))
        .or_default()
        .insert(fingerprint, TrustedCertificate { errors, error_details });
}

pub fn has_certificate_exception(
    host: &str,
    port: u16,
    fingerprint: &str,
    errors: Requests_CertificateError,
    error_details: &str,
) -> bool {
    if fingerprint.is_empty() {
        return false;
    }
    let exceptions = certificate_exceptions();
    let Some(trusted) = exceptions
        .get(&exception_key(host, port))
        .and_then(|trusted_certificates| trusted_certificates.get(fingerprint))
    else {
        return false;
    };
    // A certificate that has since begun to fail for another reason goes back to the user.
    if !errors.difference(trusted.errors).is_none() {
        return false;
    }
    // Descriptions distinguish errors sharing the Other flag.
    !errors.has_flag(Requests_CertificateError::OTHER) || error_details == trusted.error_details
}

pub fn has_any_certificate_exception(host: &str, port: u16) -> bool {
    certificate_exceptions().contains_key(&exception_key(host, port))
}
