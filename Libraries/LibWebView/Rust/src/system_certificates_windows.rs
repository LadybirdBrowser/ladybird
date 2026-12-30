/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Reads the certificates of Windows' stores for RequestServer, whose sandbox can keep it from opening them.

use core::ffi::c_void;

use windows::Win32::Foundation::{CRYPT_E_NOT_FOUND, ERROR_NO_MORE_FILES, FILETIME, GetLastError};
use windows::Win32::Security::Cryptography::{
    CERT_CONTEXT, CERT_KEY_CERT_SIGN_KEY_USAGE, CERT_OPEN_STORE_FLAGS, CERT_QUERY_ENCODING_TYPE,
    CERT_STORE_PROV_SYSTEM_W, CERT_STORE_READONLY_FLAG, CERT_SYSTEM_STORE_CURRENT_USER, CTL_USAGE, CertCloseStore,
    CertEnumCertificatesInStore, CertGetEnhancedKeyUsage, CertGetIntendedKeyUsage, CertOpenStore,
    szOID_PKIX_KP_SERVER_AUTH,
};
use windows::Win32::System::SystemInformation::GetSystemTimeAsFileTime;
use windows::core::{HRESULT, PCSTR};

use crate::ffi_bytes::FfiBytes;
use crate::rust_panic::abort_on_panic;

fn ticks_of(time: FILETIME) -> u64 {
    u64::from(time.dwHighDateTime) << 32 | u64::from(time.dwLowDateTime)
}

/// Whether the enhanced key usage that Windows keeps for a certificate allows server authentication.
///
/// # Safety
/// `certificate` must point to a live certificate of a store.
unsafe fn may_vouch_for_servers(certificate: *const CERT_CONTEXT) -> bool {
    // SAFETY: The caller gave a live certificate. Its usage list is written to a buffer as large as the system asks
    //         for, aligned as the list requires. The list points into that buffer.
    unsafe {
        let mut size = 0;
        if CertGetEnhancedKeyUsage(certificate, 0, None, &raw mut size).is_err() {
            return false;
        }
        let word_count = (size as usize).max(size_of::<CTL_USAGE>()).div_ceil(size_of::<u64>());
        let mut buffer = vec![0u64; word_count];
        let usage = buffer.as_mut_ptr().cast::<CTL_USAGE>();
        if CertGetEnhancedKeyUsage(certificate, 0, Some(usage), &raw mut size).is_err() {
            return false;
        }

        // With an empty usage list, the last error tells whether the certificate is good for every use or for none.
        if (*usage).cUsageIdentifier == 0 {
            return GetLastError().to_hresult() == CRYPT_E_NOT_FOUND;
        }

        (0..(*usage).cUsageIdentifier as usize).any(|i| {
            let identifier = PCSTR((*(*usage).rgpszUsageIdentifier.add(i)).0);
            identifier.as_bytes() == szOID_PKIX_KP_SERVER_AUTH.as_bytes()
        })
    }
}

/// Whether a server's certificate may be verified with this certificate, going by its dates and what it may be used for.
///
/// # Safety
/// `certificate` must point to a live certificate of a store.
unsafe fn is_trusted_for_servers(certificate: *const CERT_CONTEXT) -> bool {
    // SAFETY: The caller gave a live certificate, which keeps its description alive. The key usage is written to a
    //         buffer of the size that is passed.
    unsafe {
        let info = (*certificate).pCertInfo;
        let now = ticks_of(GetSystemTimeAsFileTime());
        if ticks_of((*info).NotBefore) > now || now > ticks_of((*info).NotAfter) {
            return false;
        }

        // If the certificate restricts its key usage, that usage has to include signing certificates.
        let mut key_usage = [0u8; 2];
        match CertGetIntendedKeyUsage((*certificate).dwCertEncodingType, info, &mut key_usage) {
            Ok(()) if u32::from(key_usage[0]) & CERT_KEY_CERT_SIGN_KEY_USAGE == 0 => return false,
            // NB: Without a usage in the certificate, the call fails with no error.
            Err(error) if error.code().is_err() => return false,
            _ => {}
        }

        may_vouch_for_servers(certificate)
    }
}

enum StoreError {
    NotOpened(HRESULT),
    NotReadToTheEnd(HRESULT),
}

/// Hands `on_certificate` each certificate of a store along with its encoding.
fn read_store(name: &str, mut on_certificate: impl FnMut(*const CERT_CONTEXT, &[u8])) -> Result<(), StoreError> {
    let name: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();

    // SAFETY: The store is alive until it is closed below. It keeps the enumerated certificate alive until the next
    //         one is asked for, which frees the previous one. A certificate's encoding is as long as it says.
    unsafe {
        let store = CertOpenStore(
            CERT_STORE_PROV_SYSTEM_W,
            CERT_QUERY_ENCODING_TYPE::default(),
            None,
            CERT_OPEN_STORE_FLAGS(CERT_SYSTEM_STORE_CURRENT_USER) | CERT_STORE_READONLY_FLAG,
            Some(name.as_ptr().cast()),
        )
        .map_err(|error| StoreError::NotOpened(error.code()))?;

        let mut certificate = std::ptr::null_mut::<CERT_CONTEXT>();
        let end = loop {
            certificate = CertEnumCertificatesInStore(store, Some(certificate));
            if certificate.is_null() {
                break GetLastError();
            }
            on_certificate(
                certificate,
                ak::slice_from_raw_parts(
                    (*certificate).pbCertEncoded.cast_const(),
                    (*certificate).cbCertEncoded as usize,
                ),
            );
        };
        let _ = CertCloseStore(Some(store), 0);

        let end = end.to_hresult();
        if end == CRYPT_E_NOT_FOUND || end == ERROR_NO_MORE_FILES.to_hresult() {
            Ok(())
        } else {
            Err(StoreError::NotReadToTheEnd(end))
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub enum FfiCertificateStore {
    Root,
    Ca,
    Disallowed,
}

/// Hands over the certificates of a store of the user, each with whether it is trusted to vouch for servers. They live
/// for the call. Returns whether the whole store was read, and warns if it wasn't.
///
/// # Safety
/// `on_certificate` must accept `context`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_read_certificate_store_of_windows(
    store: FfiCertificateStore,
    context: *mut c_void,
    on_certificate: unsafe extern "C" fn(context: *mut c_void, certificate: FfiBytes, is_trusted_for_servers: bool),
) -> bool {
    abort_on_panic(|| {
        let name = match store {
            FfiCertificateStore::Root => "ROOT",
            FfiCertificateStore::Ca => "CA",
            FfiCertificateStore::Disallowed => "Disallowed",
        };
        // SAFETY: The store hands over a live certificate, and the caller gave a callback that takes the context.
        let result = read_store(name, |certificate, encoding| unsafe {
            on_certificate(
                context,
                FfiBytes::from_slice(encoding),
                is_trusted_for_servers(certificate),
            );
        });
        match result {
            Ok(()) => return true,
            Err(StoreError::NotOpened(error)) => {
                ak::warnln!(
                    "Couldn't open the certificate store {name} of Windows: error {:#x}",
                    error.0
                );
            }
            Err(StoreError::NotReadToTheEnd(error)) => {
                ak::warnln!(
                    "Couldn't read all of the certificate store {name} of Windows: error {:#x}",
                    error.0
                );
            }
        }
        false
    })
}
