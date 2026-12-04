/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The certificates that Windows trusts to vouch for servers.

use core::ffi::CStr;

use windows_sys::Win32::Foundation::{CRYPT_E_NOT_FOUND, FILETIME, GetLastError};
use windows_sys::Win32::Security::Cryptography::{
    CERT_CONTEXT, CERT_KEY_CERT_SIGN_KEY_USAGE, CERT_STORE_PROV_SYSTEM_W, CERT_STORE_READONLY_FLAG,
    CERT_SYSTEM_STORE_CURRENT_USER, CTL_USAGE, CertCloseStore, CertEnumCertificatesInStore, CertGetEnhancedKeyUsage,
    CertGetIntendedKeyUsage, CertOpenStore, szOID_PKIX_KP_SERVER_AUTH,
};
use windows_sys::Win32::System::SystemInformation::GetSystemTimeAsFileTime;

fn ticks_of(time: FILETIME) -> u64 {
    u64::from(time.dwHighDateTime) << 32 | u64::from(time.dwLowDateTime)
}

/// Whether a certificate may vouch for a server, as far as the uses that Windows keeps for it go.
///
/// # Safety
/// `certificate` must point to a live certificate of a store.
unsafe fn may_vouch_for_servers(certificate: *const CERT_CONTEXT) -> bool {
    // SAFETY: The caller gave a live certificate. Its uses are written to a buffer that is as large as the system asks
    //         for, and that is aligned as a list of uses is. The list points into that buffer.
    unsafe {
        let mut size = 0;
        if CertGetEnhancedKeyUsage(certificate, 0, std::ptr::null_mut(), &raw mut size) == 0 {
            return false;
        }
        let word_count = (size as usize).max(size_of::<CTL_USAGE>()).div_ceil(size_of::<u64>());
        let mut buffer = vec![0u64; word_count];
        let usage = buffer.as_mut_ptr().cast::<CTL_USAGE>();
        if CertGetEnhancedKeyUsage(certificate, 0, usage, &raw mut size) == 0 {
            return false;
        }

        // A certificate without a list of uses says through the last error whether it is good for every use or for
        // none.
        if (*usage).cUsageIdentifier == 0 {
            return GetLastError() as i32 == CRYPT_E_NOT_FOUND;
        }

        let server_authentication = CStr::from_ptr(szOID_PKIX_KP_SERVER_AUTH.cast());
        (0..(*usage).cUsageIdentifier as usize).any(|i| {
            let identifier = *(*usage).rgpszUsageIdentifier.add(i);
            CStr::from_ptr(identifier.cast()) == server_authentication
        })
    }
}

/// Reads the certificates of a store that vouch for servers today. These are the ones that curl takes from a store
/// when it is asked for the certificates of the system.
fn read_certificates_of_store(name: &str, certificates: &mut Vec<Vec<u8>>) {
    let name: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();

    // SAFETY: The store is alive until it is closed below, and keeps the certificate that it enumerates alive until
    //         the next one is asked for, which frees the one before. What a certificate points to is as long as it
    //         says.
    unsafe {
        // NB: The store is opened to be read. A process of low integrity may not write to the stores of the user, and
        //     RequestServer is one in its sandbox.
        let store = CertOpenStore(
            CERT_STORE_PROV_SYSTEM_W,
            0,
            0,
            CERT_SYSTEM_STORE_CURRENT_USER | CERT_STORE_READONLY_FLAG,
            name.as_ptr().cast(),
        );
        if store.is_null() {
            return;
        }

        let mut now = FILETIME::default();
        GetSystemTimeAsFileTime(&raw mut now);
        let now = ticks_of(now);

        let mut certificate = std::ptr::null_mut::<CERT_CONTEXT>();
        loop {
            certificate = CertEnumCertificatesInStore(store, certificate);
            if certificate.is_null() {
                break;
            }
            if (*certificate).pbCertEncoded.is_null() {
                continue;
            }
            let info = (*certificate).pCertInfo;
            if ticks_of((*info).NotBefore) > now || now > ticks_of((*info).NotAfter) {
                continue;
            }

            // A certificate that says what its key is for has to say that it is for signing certificates.
            let mut key_usage = [0u8; 2];
            if CertGetIntendedKeyUsage(
                (*certificate).dwCertEncodingType,
                info,
                key_usage.as_mut_ptr(),
                key_usage.len() as u32,
            ) != 0
            {
                if u32::from(key_usage[0]) & CERT_KEY_CERT_SIGN_KEY_USAGE == 0 {
                    continue;
                }
            } else if GetLastError() != 0 {
                continue;
            }

            if !may_vouch_for_servers(certificate) {
                continue;
            }

            certificates.push(
                ak::slice_from_raw_parts(
                    (*certificate).pbCertEncoded.cast_const(),
                    (*certificate).cbCertEncoded as usize,
                )
                .to_vec(),
            );
        }

        CertCloseStore(store, 0);
    }
}

/// The certificates that the system trusts to vouch for servers, each as its DER encoding.
pub fn certificates_trusted_by_system() -> Vec<Vec<u8>> {
    let mut certificates = Vec::new();
    // The roots, and then the authorities between a root and a server.
    for name in ["ROOT", "CA"] {
        read_certificates_of_store(name, &mut certificates);
    }
    certificates
}
