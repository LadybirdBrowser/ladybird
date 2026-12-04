/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the trust evaluation of macOS says about a certificate chain, and why it refuses one.

use core::ffi::{CStr, c_char, c_long, c_void};

use crate::ipc_types::Requests_CertificateError;
use crate::openssl_sys::*;

type CFTypeRef = *const c_void;
type CFIndex = isize;
type CFTypeID = usize;
type Boolean = u8;
type OSStatus = i32;

const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
const ERR_SEC_SUCCESS: OSStatus = 0;

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFTypeArrayCallBacks: c_void;

    fn CFRelease(object: CFTypeRef);
    fn CFGetTypeID(object: CFTypeRef) -> CFTypeID;
    fn CFDataCreate(allocator: CFTypeRef, bytes: *const u8, length: CFIndex) -> CFTypeRef;
    fn CFDataGetBytePtr(data: CFTypeRef) -> *const u8;
    fn CFDataGetLength(data: CFTypeRef) -> CFIndex;
    fn CFStringGetTypeID() -> CFTypeID;
    fn CFStringCreateWithCString(allocator: CFTypeRef, string: *const c_char, encoding: u32) -> CFTypeRef;
    fn CFStringGetLength(string: CFTypeRef) -> CFIndex;
    fn CFStringGetMaximumSizeForEncoding(length: CFIndex, encoding: u32) -> CFIndex;
    fn CFStringGetCString(string: CFTypeRef, buffer: *mut c_char, buffer_size: CFIndex, encoding: u32) -> Boolean;
    fn CFArrayGetTypeID() -> CFTypeID;
    fn CFArrayCreateMutable(allocator: CFTypeRef, capacity: CFIndex, callbacks: *const c_void) -> CFTypeRef;
    fn CFArrayAppendValue(array: CFTypeRef, value: CFTypeRef);
    fn CFArrayGetCount(array: CFTypeRef) -> CFIndex;
    fn CFArrayGetValueAtIndex(array: CFTypeRef, index: CFIndex) -> CFTypeRef;
    fn CFDictionaryGetTypeID() -> CFTypeID;
    fn CFDictionaryGetCount(dictionary: CFTypeRef) -> CFIndex;
    fn CFDictionaryGetKeysAndValues(dictionary: CFTypeRef, keys: *mut CFTypeRef, values: *mut CFTypeRef);
    fn CFDictionaryGetValue(dictionary: CFTypeRef, key: CFTypeRef) -> CFTypeRef;
    fn CFErrorCopyDescription(error: CFTypeRef) -> CFTypeRef;
}

#[link(name = "Security", kind = "framework")]
unsafe extern "C" {
    fn SecCertificateCreateWithData(allocator: CFTypeRef, data: CFTypeRef) -> CFTypeRef;
    fn SecCertificateCopyData(certificate: CFTypeRef) -> CFTypeRef;
    fn SecPolicyCreateSSL(is_for_server: Boolean, host_name: CFTypeRef) -> CFTypeRef;
    fn SecTrustCreateWithCertificates(certificates: CFTypeRef, policies: CFTypeRef, trust: *mut CFTypeRef) -> OSStatus;
    fn SecTrustEvaluateWithError(trust: CFTypeRef, error: *mut CFTypeRef) -> bool;
    fn SecTrustCopyResult(trust: CFTypeRef) -> CFTypeRef;
    fn SecTrustCopyCertificateChain(trust: CFTypeRef) -> CFTypeRef;
}

/// A reference to a Core Foundation object that is released when this goes away.
struct Owned(CFTypeRef);

impl Owned {
    /// Takes over the caller's reference to an object, if there is one.
    fn new(object: CFTypeRef) -> Option<Self> {
        (!object.is_null()).then_some(Self(object))
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: This holds a reference to a live object, which it gives up here.
        unsafe { CFRelease(self.0) };
    }
}

#[derive(Default)]
pub struct SystemTrustVerdict {
    pub errors: Requests_CertificateError,
    /// What the system says about the errors that have no flag of their own.
    pub details: String,
}

/// # Safety
/// `certificate` must point to a live certificate.
unsafe fn create_certificate(certificate: *mut X509) -> Option<Owned> {
    let mut der = std::ptr::null_mut();
    // SAFETY: The caller gave a live certificate, which is encoded into memory that OpenSSL allocates and that is
    //         freed here, once the system has copied it.
    unsafe {
        let length = i2d_X509(certificate, &raw mut der);
        if length <= 0 {
            return None;
        }
        let data = Owned::new(CFDataCreate(std::ptr::null(), der, length as CFIndex));
        CRYPTO_free(der.cast(), c"".as_ptr(), 0);
        Owned::new(SecCertificateCreateWithData(std::ptr::null(), data?.0))
    }
}

/// # Safety
/// `string` must be null or a live CFString.
unsafe fn string_from(string: CFTypeRef) -> String {
    if string.is_null() {
        return String::new();
    }
    // SAFETY: The caller gave a live string, which is copied into a buffer that is as large as the string can get,
    //         and that the system terminates with a NUL.
    unsafe {
        let length = CFStringGetMaximumSizeForEncoding(CFStringGetLength(string), K_CF_STRING_ENCODING_UTF8) + 1;
        let mut buffer = vec![0 as c_char; length as usize];
        if CFStringGetCString(string, buffer.as_mut_ptr(), length, K_CF_STRING_ENCODING_UTF8) == 0 {
            return String::new();
        }
        CStr::from_ptr(buffer.as_ptr()).to_string_lossy().into_owned()
    }
}

/// Rechecks the dates: the system may add certificates OpenSSL never saw, such as keychain intermediates.
///
/// # Safety
/// `certificate` must be a live SecCertificate.
unsafe fn add_validity_period_error(
    certificate: CFTypeRef,
    verdict: &mut SystemTrustVerdict,
    unnamed_reasons: &mut Vec<String>,
) {
    // SAFETY: The caller gave a live certificate, whose encoding is alive while it is parsed. The parsed certificate
    //         is freed once its dates are compared.
    let (is_expired, is_not_yet_valid) = unsafe {
        let Some(data) = Owned::new(SecCertificateCopyData(certificate)) else {
            unnamed_reasons.push("TemporalValidity".to_owned());
            return;
        };
        let mut bytes = CFDataGetBytePtr(data.0);
        let parsed = d2i_X509(std::ptr::null_mut(), &raw mut bytes, CFDataGetLength(data.0) as c_long);
        if parsed.is_null() {
            (false, false)
        } else {
            let is_expired = X509_cmp_current_time(X509_get0_notAfter(parsed)) < 0;
            let is_not_yet_valid = X509_cmp_current_time(X509_get0_notBefore(parsed)) > 0;
            X509_free(parsed);
            (is_expired, is_not_yet_valid)
        }
    };

    if is_expired {
        verdict.errors.insert(Requests_CertificateError::EXPIRED);
    } else if is_not_yet_valid {
        verdict.errors.insert(Requests_CertificateError::NOT_YET_VALID);
    } else {
        unnamed_reasons.push("TemporalValidity".to_owned());
    }
}

/// # Safety
/// `certificate_details` must be a live CFDictionary, and `certificate` null or a live SecCertificate.
unsafe fn add_reasons(
    certificate_details: CFTypeRef,
    certificate: CFTypeRef,
    verdict: &mut SystemTrustVerdict,
    unnamed_reasons: &mut Vec<String>,
) {
    // SAFETY: The caller gave a live dictionary, which has as many keys as it says and keeps them alive.
    let keys = unsafe {
        let count = CFDictionaryGetCount(certificate_details);
        let mut keys: Vec<CFTypeRef> = vec![std::ptr::null(); count as usize];
        CFDictionaryGetKeysAndValues(certificate_details, keys.as_mut_ptr(), std::ptr::null_mut());
        keys
    };

    for key in keys {
        // SAFETY: The dictionary keeps its keys alive, and the key is only read as a string if it is one.
        let name = unsafe {
            if CFGetTypeID(key) != CFStringGetTypeID() {
                continue;
            }
            string_from(key)
        };
        match name.as_str() {
            // The chain ends at a root that isn't trusted.
            "AnchorTrusted" => verdict.errors.insert(Requests_CertificateError::SELF_SIGNED),
            "MissingIntermediate" => verdict.errors.insert(Requests_CertificateError::UNKNOWN_ISSUER),
            "TemporalValidity" if !certificate.is_null() => {
                // SAFETY: The caller gave a live certificate.
                unsafe { add_validity_period_error(certificate, verdict, unnamed_reasons) };
            }
            // The caller checks host names. StatusCodes lists codes for the other errors.
            "SSLHostname" | "StatusCodes" => {}
            _ => {
                if !unnamed_reasons.contains(&name) {
                    unnamed_reasons.push(name);
                }
            }
        }
    }
}

/// Asks the system whether it trusts the chain to identify a TLS server, whatever the name of the server.
///
/// # Safety
/// `leaf` and every one of `intermediates` must point to a live certificate.
pub unsafe fn system_trust_verdict(leaf: *mut X509, intermediates: &[*mut X509]) -> SystemTrustVerdict {
    let mut verdict = SystemTrustVerdict::default();

    // SAFETY: The array retains what is appended to it, and is alive until this returns.
    let Some(certificates) =
        Owned::new(unsafe { CFArrayCreateMutable(std::ptr::null(), 0, &raw const kCFTypeArrayCallBacks) })
    else {
        verdict.errors.insert(Requests_CertificateError::OTHER);
        return verdict;
    };
    let chain = std::iter::once(leaf).chain(
        intermediates
            .iter()
            .copied()
            // SAFETY: The caller gave live certificates.
            .filter(|&intermediate| unsafe { X509_cmp(intermediate, leaf) } != 0),
    );
    for certificate in chain {
        // SAFETY: The caller gave live certificates, and the array is alive.
        unsafe {
            if let Some(system_certificate) = create_certificate(certificate) {
                CFArrayAppendValue(certificates.0, system_certificate.0);
            }
        }
    }

    // The caller checks host names using curl's matching rules.
    // SAFETY: A policy for servers needs no name.
    let policy = Owned::new(unsafe { SecPolicyCreateSSL(1, std::ptr::null()) });

    let mut trust = std::ptr::null();
    // SAFETY: The array and the policy are alive, and `trust` is a place to write a new reference to.
    let has_trust = unsafe {
        CFArrayGetCount(certificates.0) != 0
            && policy.as_ref().is_some_and(|policy| {
                SecTrustCreateWithCertificates(certificates.0, policy.0, &raw mut trust) == ERR_SEC_SUCCESS
            })
    };
    let trust = Owned::new(trust);
    let Some(trust) = trust.filter(|_| has_trust) else {
        verdict.errors.insert(Requests_CertificateError::OTHER);
        return verdict;
    };

    let mut error = std::ptr::null();
    // SAFETY: The trust is alive, and `error` is a place to write a new reference to.
    if unsafe { SecTrustEvaluateWithError(trust.0, &raw mut error) } {
        return verdict;
    }
    let error = Owned::new(error);

    // Undocumented per-certificate details distinguish rejection reasons. Without them, use the system's description.
    let mut unnamed_reasons = Vec::new();
    // SAFETY: The trust is alive. What it copies out is released when this block ends, and keeps what is read out of
    //         it alive until then. Nothing is read as an array or a dictionary unless it is one.
    unsafe {
        if let Some(result) = Owned::new(SecTrustCopyResult(trust.0)) {
            // Details follow the system's certificate chain order.
            let chain = Owned::new(SecTrustCopyCertificateChain(trust.0));
            let key = Owned::new(CFStringCreateWithCString(
                std::ptr::null(),
                c"TrustResultDetails".as_ptr(),
                K_CF_STRING_ENCODING_UTF8,
            ));
            let details = key.map_or(std::ptr::null(), |key| CFDictionaryGetValue(result.0, key.0));
            if !details.is_null() && CFGetTypeID(details) == CFArrayGetTypeID() {
                for i in 0..CFArrayGetCount(details) {
                    let certificate_details = CFArrayGetValueAtIndex(details, i);
                    if CFGetTypeID(certificate_details) != CFDictionaryGetTypeID() {
                        continue;
                    }
                    let certificate = chain
                        .as_ref()
                        .filter(|chain| i < CFArrayGetCount(chain.0))
                        .map_or(std::ptr::null(), |chain| CFArrayGetValueAtIndex(chain.0, i));
                    add_reasons(certificate_details, certificate, &mut verdict, &mut unnamed_reasons);
                }
            }
        }
    }

    if unnamed_reasons.is_empty() && !verdict.errors.is_none() {
        return verdict;
    }

    // The description names only the most serious reason. Include all unnamed reasons so exceptions cannot cover
    // reasons the user didn't review.
    verdict.errors.insert(Requests_CertificateError::OTHER);
    // SAFETY: The error is alive, and its description is released once it is copied.
    let description = error.map_or_else(String::new, |error| unsafe {
        Owned::new(CFErrorCopyDescription(error.0)).map_or_else(String::new, |description| string_from(description.0))
    });
    unnamed_reasons.sort();
    let unnamed_reasons = unnamed_reasons.join(", ");
    verdict.details = if unnamed_reasons.is_empty() {
        description
    } else if description.is_empty() {
        unnamed_reasons
    } else {
        format!("{description} ({unnamed_reasons})")
    };
    verdict
}
