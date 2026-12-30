/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The certificates that Windows trusts to vouch for servers.

use core::ffi::CStr;

use windows_sys::Win32::Foundation::{CRYPT_E_NOT_FOUND, ERROR_NO_MORE_FILES, FILETIME, GetLastError};
use windows_sys::Win32::Security::Cryptography::{
    CERT_CONTEXT, CERT_KEY_CERT_SIGN_KEY_USAGE, CERT_STORE_PROV_SYSTEM_W, CERT_STORE_READONLY_FLAG,
    CERT_SYSTEM_STORE_CURRENT_USER, CTL_USAGE, CertCloseStore, CertEnumCertificatesInStore, CertGetEnhancedKeyUsage,
    CertGetIntendedKeyUsage, CertOpenStore, szOID_PKIX_KP_SERVER_AUTH,
};
use windows_sys::Win32::System::SystemInformation::GetSystemTimeAsFileTime;

use crate::openssl::Certificate;
use crate::tls::{WindowsCertificates, mozilla_roots};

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
        if CertGetEnhancedKeyUsage(certificate, 0, std::ptr::null_mut(), &raw mut size) == 0 {
            return false;
        }
        let word_count = (size as usize).max(size_of::<CTL_USAGE>()).div_ceil(size_of::<u64>());
        let mut buffer = vec![0u64; word_count];
        let usage = buffer.as_mut_ptr().cast::<CTL_USAGE>();
        if CertGetEnhancedKeyUsage(certificate, 0, usage, &raw mut size) == 0 {
            return false;
        }

        // With an empty usage list, the last error tells whether the certificate is good for every use or for none.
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

/// Reads the certificates of a store. Each certificate from ROOT and CA comes with whether it may vouch for servers.
/// Returns false if the store can't be opened or if Disallowed can't be read in full.
fn read_certificates_of_store(name: &str, certificates: &mut WindowsCertificates) -> bool {
    let disallowed = name == "Disallowed";
    let name: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();

    let mut complete = true;

    // SAFETY: The store is alive until it is closed below. It keeps the enumerated certificate alive until the next
    //         one is asked for, which frees the previous one. A certificate's encoding is as long as it says.
    unsafe {
        // NB: The store is opened read-only. A low-integrity process, which RequestServer is in its sandbox, may not
        //     write to the user's stores.
        let store = CertOpenStore(
            CERT_STORE_PROV_SYSTEM_W,
            0,
            0,
            CERT_SYSTEM_STORE_CURRENT_USER | CERT_STORE_READONLY_FLAG,
            name.as_ptr().cast(),
        );
        if store.is_null() {
            return false;
        }

        let mut now = FILETIME::default();
        GetSystemTimeAsFileTime(&raw mut now);
        let now = ticks_of(now);

        let mut certificate = std::ptr::null_mut::<CERT_CONTEXT>();
        loop {
            certificate = CertEnumCertificatesInStore(store, certificate);
            if certificate.is_null() {
                if disallowed {
                    let error = GetLastError();
                    complete &= error as i32 == CRYPT_E_NOT_FOUND || error == ERROR_NO_MORE_FILES;
                }
                break;
            }
            if (*certificate).pbCertEncoded.is_null() {
                complete &= !disallowed;
                continue;
            }
            let der = ak::slice_from_raw_parts(
                (*certificate).pbCertEncoded.cast_const(),
                (*certificate).cbCertEncoded as usize,
            )
            .to_vec();
            if disallowed {
                certificates.disallowed.get_or_insert_default().insert(der);
                continue;
            }

            let (_, allowed) = certificates.installed.push_mut((der, false));
            let info = (*certificate).pCertInfo;
            if ticks_of((*info).NotBefore) > now || now > ticks_of((*info).NotAfter) {
                continue;
            }

            // If the certificate restricts its key usage, that usage has to include signing certificates.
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

            *allowed = true;
        }

        CertCloseStore(store, 0);
    }
    complete
}

/// The certificates trusted for servers on Windows, including Mozilla's roots. There are none if ROOT can't be opened.
pub fn certificates_trusted_by_system() -> Vec<Certificate> {
    let mut certificates = WindowsCertificates::new();
    // Roots first, then intermediate authorities, which are no substitute for the roots.
    if !read_certificates_of_store("ROOT", &mut certificates) {
        return Vec::new();
    }
    read_certificates_of_store("CA", &mut certificates);
    if !read_certificates_of_store("Disallowed", &mut certificates) {
        ak::warnln!("RequestServer: Couldn't read the Windows Disallowed store. Using only installed certificates.");
        certificates.disallowed = None;
    }
    certificates.trusted(mozilla_roots())
}
