/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Certificates and their verification, as OpenSSL has them, behind types that are safe to use.

use core::ffi::{CStr, c_char, c_int, c_long, c_uint, c_void};
use std::ffi::CString;
use std::fmt::Write as _;
use std::marker::PhantomData;
use std::ptr::NonNull;

use crate::openssl_sys::*;

/// Drops what failed OpenSSL calls queued on this thread, so that it can't later be mistaken for the error of an
/// unrelated call.
pub fn clear_errors() {
    // SAFETY: This only touches the error queue of this thread.
    unsafe { ERR_clear_error() };
}

/// OpenSSL's description of a verification error.
pub fn verification_error_string(verify_error: c_int) -> String {
    // SAFETY: OpenSSL has a string that lives forever for every error, known or not.
    let description = unsafe { CStr::from_ptr(X509_verify_cert_error_string(c_long::from(verify_error))) };
    description.to_string_lossy().into_owned()
}

/// A reference to a certificate, which is released when this goes away.
pub struct Certificate(NonNull<X509>);

// SAFETY: OpenSSL counts the references to a certificate atomically, and the service only touches certificates from
//         its one thread. This is what lets process-wide caches hold them.
unsafe impl Send for Certificate {}

impl Certificate {
    /// Takes over the caller's reference to a certificate.
    ///
    /// # Safety
    /// `certificate` must be null, or point to a live certificate with a reference that the caller gives away.
    unsafe fn from_owned(certificate: *mut X509) -> Option<Self> {
        NonNull::new(certificate).map(Self)
    }

    /// Decodes the certificate that the DER starts with. What follows the certificate is not looked at.
    pub fn from_der(der: &[u8]) -> Option<Self> {
        let length = c_long::try_from(der.len()).ok()?;
        let mut input = der.as_ptr();
        // SAFETY: The decoder reads no more than the length of the input, and gives its caller the certificate that
        //         it decodes.
        let certificate = unsafe { Self::from_owned(d2i_X509(std::ptr::null_mut(), &raw mut input, length)) };
        if certificate.is_none() {
            clear_errors();
        }
        certificate
    }

    pub fn as_ref(&self) -> CertificateRef<'_> {
        CertificateRef(self.0, PhantomData)
    }
}

impl Clone for Certificate {
    fn clone(&self) -> Self {
        self.as_ref().to_owned()
    }
}

impl Drop for Certificate {
    fn drop(&mut self) {
        // SAFETY: This owns a reference to the certificate.
        unsafe { X509_free(self.0.as_ptr()) };
    }
}

/// A reference to a store of trusted certificates, which is released when this goes away.
#[cfg(any(windows, test))]
pub struct CertificateStore(NonNull<X509_STORE>);

// SAFETY: OpenSSL counts the references to a store atomically, and locks the store when it reads it.
#[cfg(any(windows, test))]
unsafe impl Send for CertificateStore {}

#[cfg(any(windows, test))]
impl CertificateStore {
    /// Makes a store of just these certificates. Returns nothing if OpenSSL is out of memory.
    pub fn new(certificates: &[Certificate]) -> Option<Self> {
        // SAFETY: The new store belongs to what is returned. The certificates are alive, and it takes its own references
        //         to them.
        unsafe {
            let store = Self(NonNull::new(X509_STORE_new())?);
            for certificate in certificates {
                if X509_STORE_add_cert(store.0.as_ptr(), certificate.0.as_ptr()) != 1 {
                    clear_errors();
                    return None;
                }
            }
            Some(store)
        }
    }

    /// Verifies by the same rules as the store that an SSL context has. Returns whether that worked.
    ///
    /// # Safety
    /// `ssl_context` must be a live SSL context.
    pub unsafe fn use_rules_of(&self, ssl_context: *mut SSL_CTX) -> bool {
        // SAFETY: The caller gave a live context, which keeps its store alive, and this store copies its parameters.
        let has_rules = unsafe {
            let parameters = X509_STORE_get0_param(SSL_CTX_get_cert_store(ssl_context));
            X509_STORE_set1_param(self.0.as_ptr(), parameters) == 1
        };
        clear_errors();
        has_rules
    }

    /// Whether a chain leads from the certificate to one in this store, with the help of `intermediates`.
    pub fn has_chain_from(&self, certificate: &Certificate, intermediates: &[Certificate]) -> bool {
        // OpenSSL's default for connections, which rules out SHA-1 signatures and RSA keys under 2048 bits.
        const SECURITY_LEVEL: c_int = 2;

        // SAFETY: The store and the certificates outlive the context. Freeing a context that could not be allocated does
        //         nothing.
        let has_chain = unsafe {
            let raw = X509_STORE_CTX_new();
            let mut has_chain = false;
            if let Some(mut context) = VerificationContext::from_ptr(raw)
                && X509_STORE_CTX_init(raw, self.0.as_ptr(), certificate.0.as_ptr(), std::ptr::null_mut()) == 1
            {
                let parameters = X509_STORE_CTX_get0_param(raw);
                X509_VERIFY_PARAM_set_auth_level(parameters, SECURITY_LEVEL);
                has_chain = X509_VERIFY_PARAM_set_flags(parameters, X509_V_FLAG_PARTIAL_CHAIN) == 1
                    && context.with_untrusted(&[], intermediates, |_| false, VerificationContext::verify) == 1;
            }
            X509_STORE_CTX_free(raw);
            has_chain
        };
        clear_errors();
        has_chain
    }

    /// Has an SSL context trust the certificates of this store, in place of those that it trusted before.
    ///
    /// # Safety
    /// `ssl_context` must be a live SSL context.
    pub unsafe fn use_in(&self, ssl_context: *mut SSL_CTX) {
        // SAFETY: The store is alive, and the caller gave a live context, which takes over the new reference and
        //         releases the store that it had.
        unsafe {
            let result = X509_STORE_up_ref(self.0.as_ptr());
            assert_eq!(result, 1, "OpenSSL counts another reference to a certificate store");
            SSL_CTX_set_cert_store(ssl_context, self.0.as_ptr());
        }
    }
}

#[cfg(any(windows, test))]
impl Drop for CertificateStore {
    fn drop(&mut self) {
        // SAFETY: This owns a reference to the store.
        unsafe { X509_STORE_free(self.0.as_ptr()) };
    }
}

/// A certificate that something else keeps alive for as long as this is around.
#[derive(Clone, Copy)]
pub struct CertificateRef<'a>(NonNull<X509>, PhantomData<&'a Certificate>);

impl CertificateRef<'_> {
    /// # Safety
    /// `certificate` must be null, or point to a certificate that stays alive for as long as what is returned.
    pub unsafe fn from_ptr(certificate: *mut X509) -> Option<Self> {
        NonNull::new(certificate).map(|certificate| Self(certificate, PhantomData))
    }

    pub(crate) fn as_ptr(self) -> *mut X509 {
        self.0.as_ptr()
    }

    /// Takes a reference of its own to the certificate.
    pub fn to_owned(self) -> Certificate {
        // SAFETY: The certificate is alive.
        let result = unsafe { X509_up_ref(self.as_ptr()) };
        assert_eq!(result, 1, "OpenSSL counts another reference to a certificate");
        Certificate(self.0)
    }

    #[cfg(any(windows, test))]
    pub fn is_self_signed(self) -> bool {
        // SAFETY: The certificate is alive.
        unsafe { X509_self_signed(self.as_ptr(), 0) == 1 }
    }

    pub fn is_same_as(self, other: CertificateRef<'_>) -> bool {
        // SAFETY: Both certificates are alive.
        unsafe { X509_cmp(self.as_ptr(), other.as_ptr()) == 0 }
    }

    /// The hex-encoded SHA-256 digest of the certificate's DER encoding, or an empty string if it cannot be computed.
    pub fn fingerprint(self) -> String {
        let mut digest = [0u8; EVP_MAX_MD_SIZE];
        let mut digest_length: c_uint = 0;
        // SAFETY: The certificate is alive, and the buffer has room for the longest digest there is.
        if unsafe { X509_digest(self.as_ptr(), EVP_sha256(), digest.as_mut_ptr(), &raw mut digest_length) } != 1 {
            return String::new();
        }

        let mut fingerprint = String::with_capacity(2 * digest_length as usize);
        for byte in &digest[..digest_length as usize] {
            let _ = write!(fingerprint, "{byte:02x}");
        }
        fingerprint
    }

    /// Whether the certificate identifies a host, by the rules that curl matches names with.
    pub fn matches_host(self, host: &str) -> bool {
        let address = host
            .strip_prefix('[')
            .and_then(|address| address.strip_suffix(']'))
            .unwrap_or(host);

        // An IP literal only matches iPAddress names, and partial wildcards such as w*.example.com match nothing,
        // which is how curl matches names too. X509_check_ip_asc() returns -2 when the input is not an IP address.
        let Ok(address) = CString::new(address) else {
            return false;
        };
        // SAFETY: The certificate is alive, and the address ends with a NUL.
        let result = unsafe { X509_check_ip_asc(self.as_ptr(), address.as_ptr(), 0) };
        if result != -2 {
            return result == 1;
        }

        // A fully qualified name such as example.com. matches without its trailing dot, as it does for curl.
        let name = host.strip_suffix('.').unwrap_or(host);
        // NB: Given a length of zero, X509_check_host() reads the name up to a NUL, which this one does not end with.
        if name.is_empty() {
            return false;
        }
        // SAFETY: The certificate is alive, and the name is read for its length only.
        let result = unsafe {
            X509_check_host(
                self.as_ptr(),
                name.as_ptr().cast(),
                name.len(),
                X509_CHECK_FLAG_NEVER_CHECK_SUBJECT | X509_CHECK_FLAG_NO_PARTIAL_WILDCARDS,
                std::ptr::null_mut(),
            )
        };
        result == 1
    }

    /// Whether the certificate has a subject alternative name that is a DNS name or an IP address.
    pub fn names_a_host(self) -> bool {
        // SAFETY: The certificate is alive. This extension decodes to a stack of general names, which the caller of
        //         the decoder owns and which is freed here. A certificate without the extension gives a null stack,
        //         which has no entries and is fine to free.
        unsafe {
            let names: *mut OPENSSL_STACK = X509_get_ext_d2i(
                self.as_ptr(),
                NID_subject_alt_name,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
            .cast();
            let names_a_host = (0..stack_length(names)).any(|i| {
                let name_type = (*OPENSSL_sk_value(names, i).cast::<GENERAL_NAME>()).type_;
                name_type == GEN_DNS || name_type == GEN_IPADD
            });
            GENERAL_NAMES_free(names);
            names_a_host
        }
    }

    /// The locations that the certificate's Authority Information Access extension gives for the certificate of its
    /// issuer, which are URLs.
    pub fn ca_issuers_locations(self) -> Vec<Vec<u8>> {
        let mut locations = Vec::new();

        // SAFETY: The certificate is alive. This extension decodes to a stack of access descriptions, which the caller
        //         of the decoder owns and which is freed here. A decoded access description has a method and a
        //         location, and a location of the URI type holds a string in its union.
        unsafe {
            let authority_info_access: *mut OPENSSL_STACK = X509_get_ext_d2i(
                self.as_ptr(),
                NID_info_access,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
            .cast();
            for i in 0..stack_length(authority_info_access) {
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
                locations.push(ak::slice_from_raw_parts(ASN1_STRING_get0_data(uri), length).to_vec());
            }
            if !authority_info_access.is_null() {
                AUTHORITY_INFO_ACCESS_free(authority_info_access);
            }
        }

        locations
    }

    /// The certificate's DER encoding.
    pub fn to_der(self) -> Option<Vec<u8>> {
        let mut der = std::ptr::null_mut();
        // SAFETY: The certificate is alive, and is encoded into memory that OpenSSL allocates and that is freed here,
        //         once it is copied.
        unsafe {
            let length = usize::try_from(i2d_X509(self.as_ptr(), &raw mut der)).ok()?;
            if der.is_null() {
                return None;
            }
            let encoding = ak::slice_from_raw_parts(der.cast_const(), length).to_vec();
            CRYPTO_free(der.cast(), c"".as_ptr(), 0);
            Some(encoding)
        }
    }

    /// Whether the certificate's validity period is over.
    #[cfg(target_os = "macos")]
    pub fn is_expired(self) -> bool {
        // SAFETY: The certificate is alive, and so is the time that it holds.
        unsafe { X509_cmp_current_time(X509_get0_notAfter(self.as_ptr())) < 0 }
    }

    /// Whether the certificate's validity period has yet to start.
    #[cfg(target_os = "macos")]
    pub fn is_not_yet_valid(self) -> bool {
        // SAFETY: The certificate is alive, and so is the time that it holds.
        unsafe { X509_cmp_current_time(X509_get0_notBefore(self.as_ptr())) > 0 }
    }

    /// Adds the certificate to those that an SSL context trusts, unless the context trusts it already.
    ///
    /// # Safety
    /// `ssl_context` must be a live SSL context.
    #[cfg(any(windows, test))]
    pub unsafe fn add_to_trusted_certificates_of(self, ssl_context: *mut SSL_CTX) {
        // SAFETY: The certificate is alive, and the caller gave a live context, which keeps its store alive. The store
        //         takes its own reference to the certificate.
        if unsafe { X509_STORE_add_cert(SSL_CTX_get_cert_store(ssl_context), self.as_ptr()) } != 1 {
            clear_errors();
        }
    }

    #[cfg(test)]
    pub fn subject_common_name(self) -> String {
        let mut buffer = [0 as c_char; 256];
        // SAFETY: The certificate is alive, and the text is written within the buffer, with a NUL after it.
        unsafe {
            X509_NAME_get_text_by_NID(
                X509_get_subject_name(self.as_ptr()),
                NID_commonName,
                buffer.as_mut_ptr(),
                buffer.len() as c_int,
            );
            CStr::from_ptr(buffer.as_ptr()).to_string_lossy().into_owned()
        }
    }

    /// Has an SSL context present the certificate as its own.
    ///
    /// # Safety
    /// `ssl_context` must be a live SSL context.
    #[cfg(test)]
    pub unsafe fn use_as_certificate_of(self, ssl_context: *mut SSL_CTX) {
        unsafe extern "C" {
            fn SSL_CTX_use_certificate(context: *mut SSL_CTX, certificate: *mut X509) -> c_int;
        }
        // SAFETY: The certificate is alive, and the caller gave a live context, which takes a reference of its own.
        assert_eq!(unsafe { SSL_CTX_use_certificate(ssl_context, self.as_ptr()) }, 1);
    }

    /// Has the servers of an SSL context send the certificate along with their own.
    ///
    /// # Safety
    /// `ssl_context` must be a live SSL context.
    #[cfg(test)]
    pub unsafe fn add_to_chain_of(self, ssl_context: *mut SSL_CTX) {
        const SSL_CTRL_CHAIN_CERT: c_int = 89;
        // SAFETY: The certificate is alive, and the caller gave a live context. A nonzero argument has the context take
        //         a reference of its own.
        let result =
            unsafe { crate::openssl_sys::SSL_CTX_ctrl(ssl_context, SSL_CTRL_CHAIN_CERT, 1, self.as_ptr().cast()) };
        assert_eq!(result, 1);
    }
}

/// The certificates in a PKCS#7 "certs-only" bundle, which is a signed-data structure without a signature.
pub fn certificates_from_pkcs7(der: &[u8]) -> Vec<Certificate> {
    let mut certificates = Vec::new();
    let Ok(length) = c_long::try_from(der.len()) else {
        return certificates;
    };

    let mut input = der.as_ptr();
    // SAFETY: The decoder reads no more than the length of the input. The structure that it gives its caller is alive
    //         until it is freed here. Its type says which member of its union is set, and both of the members read
    //         here start with the same fields. The content is optional, so it may be null, as may the stack of
    //         certificates in it. Each certificate in the stack is alive.
    unsafe {
        let pkcs7 = d2i_PKCS7(std::ptr::null_mut(), &raw mut input, length);
        if !pkcs7.is_null() {
            let content_type = OBJ_obj2nid((*pkcs7).type_);
            let content = (*pkcs7).d;
            if (content_type == NID_pkcs7_signed || content_type == NID_pkcs7_signedAndEnveloped) && !content.is_null()
            {
                certificates.extend(
                    CertificateStack::from_ptr((*content).cert)
                        .iter()
                        .map(CertificateRef::to_owned),
                );
            }
            PKCS7_free(pkcs7);
        }
    }
    clear_errors();
    certificates
}

/// The certificates in a PEM document, up to the first block that is no certificate.
pub fn certificates_from_pem(pem: &[u8]) -> Vec<Certificate> {
    // Without a callback, OpenSSL asks for the password of an encrypted PEM block on the terminal, and blocks until it
    // gets one. No certificate is encrypted, so have it give up on such a block instead.
    extern "C" fn refuse_password(_: *mut c_char, _: c_int, _: c_int, _: *mut c_void) -> c_int {
        -1
    }

    let mut certificates = Vec::new();
    let Ok(length) = c_int::try_from(pem.len()) else {
        return certificates;
    };
    // SAFETY: The document outlives the BIO that reads from it, which is freed here. Each read gives its caller the
    //         certificate that it decodes.
    unsafe {
        let bio = BIO_new_mem_buf(pem.as_ptr().cast(), length);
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
    // The read loop above always ends on a failed read, queueing an error even when certificates were read.
    clear_errors();
    certificates
}

/// A stack of certificates that something else keeps alive, and as it is, for as long as this is around.
#[derive(Clone, Copy)]
pub struct CertificateStack<'a>(*mut OPENSSL_STACK, PhantomData<&'a Certificate>);

impl<'a> CertificateStack<'a> {
    /// # Safety
    /// `stack` must be null, which stands for a stack with nothing in it, or point to a stack of certificates that
    /// stays alive and unchanged for as long as what is returned.
    unsafe fn from_ptr(stack: *mut OPENSSL_STACK) -> Self {
        Self(stack, PhantomData)
    }

    pub fn iter(self) -> impl Iterator<Item = CertificateRef<'a>> {
        // SAFETY: The stack is null or alive.
        let length = unsafe { stack_length(self.0) };
        // SAFETY: The index is within the stack, which holds live certificates.
        (0..length).filter_map(move |i| unsafe { CertificateRef::from_ptr(OPENSSL_sk_value(self.0, i).cast()) })
    }
}

/// The verification of a certificate chain that OpenSSL is in the middle of.
pub struct VerificationContext<'a>(NonNull<X509_STORE_CTX>, PhantomData<&'a mut X509_STORE_CTX>);

impl VerificationContext<'_> {
    /// # Safety
    /// `context` must be null, or point to a verification context that stays alive for as long as what is returned.
    /// Nothing else may use the context meanwhile, other than the callbacks that OpenSSL calls while `verify()` runs.
    pub unsafe fn from_ptr(context: *mut X509_STORE_CTX) -> Option<Self> {
        NonNull::new(context).map(|context| Self(context, PhantomData))
    }

    fn as_ptr(&self) -> *mut X509_STORE_CTX {
        self.0.as_ptr()
    }

    /// The error that the verification is at, or that it ended with.
    pub fn error(&self) -> c_int {
        // SAFETY: The context is alive.
        unsafe { X509_STORE_CTX_get_error(self.as_ptr()) }
    }

    pub fn set_error(&self, verify_error: c_int) {
        // SAFETY: The context is alive.
        unsafe { X509_STORE_CTX_set_error(self.as_ptr(), verify_error) };
    }

    /// How far up the chain the certificate is that the verification is at. The certificate to verify is at 0.
    pub fn error_depth(&self) -> c_int {
        // SAFETY: The context is alive.
        unsafe { X509_STORE_CTX_get_error_depth(self.as_ptr()) }
    }

    /// The certificate to verify.
    pub fn certificate(&self) -> Option<CertificateRef<'_>> {
        // SAFETY: The context is alive, and keeps the certificate that it verifies alive.
        unsafe { CertificateRef::from_ptr(X509_STORE_CTX_get0_cert(self.as_ptr())) }
    }

    /// The certificate that the verification is at, or that it failed at.
    pub fn current_certificate(&self) -> Option<CertificateRef<'_>> {
        // SAFETY: The context is alive, and keeps this certificate alive until it verifies again.
        unsafe { CertificateRef::from_ptr(X509_STORE_CTX_get_current_cert(self.as_ptr())) }
    }

    /// The chain that the verification built, if it built one.
    pub fn chain(&self) -> CertificateStack<'_> {
        // SAFETY: The context is alive, and keeps its chain as it is until it verifies again.
        unsafe { CertificateStack::from_ptr(X509_STORE_CTX_get0_chain(self.as_ptr())) }
    }

    /// The certificates that the verification may build its chain with, but that it does not trust.
    #[cfg(target_os = "macos")]
    pub fn untrusted(&self) -> CertificateStack<'_> {
        // SAFETY: The context is alive, and its untrusted certificates stay as they are while it is borrowed.
        unsafe { CertificateStack::from_ptr(X509_STORE_CTX_get0_untrusted(self.as_ptr())) }
    }

    /// Verifies the certificate, also if the context did that before. Returns what `X509_verify_cert()` does.
    pub fn verify(&mut self) -> c_int {
        // SAFETY: The context is alive, and `chain()` borrows from it, so nothing refers to its last chain any longer.
        unsafe {
            X509_STORE_CTX_set0_verified_chain(self.as_ptr(), std::ptr::null_mut());
            X509_STORE_CTX_set_error(self.as_ptr(), X509_V_OK);
            X509_verify_cert(self.as_ptr())
        }
    }

    /// Calls `run` with other certificates added to the untrusted ones of the context, before and after them, but without
    /// those that `is_disallowed` names. OpenSSL takes the first one that fits, and never goes back to try another.
    pub fn with_untrusted<R>(
        &mut self,
        before: &[Certificate],
        after: &[Certificate],
        is_disallowed: impl Fn(CertificateRef<'_>) -> bool,
        run: impl FnOnce(&mut Self) -> R,
    ) -> R {
        /// Gives a context its own untrusted certificates back.
        struct Restore {
            context: *mut X509_STORE_CTX,
            original: *mut OPENSSL_STACK,
            extended: *mut OPENSSL_STACK,
        }
        impl Drop for Restore {
            fn drop(&mut self) {
                // SAFETY: The context is alive, and gets back the stack that it came with. Nothing refers to the
                //         extended stack any longer, and freeing it leaves the certificates that it borrowed alone.
                unsafe {
                    X509_STORE_CTX_set0_untrusted(self.context, self.original);
                    OPENSSL_sk_free(self.extended);
                }
            }
        }

        // SAFETY: The context is alive. The stack made here only borrows its certificates: those of the context belong
        //         to the context, and the additional ones are borrowed for longer than the stack is in the context.
        let _restore = unsafe {
            let original = X509_STORE_CTX_get0_untrusted(self.as_ptr());
            // Without memory for this stack, it's null, and the verification has no untrusted certificates.
            let extended = OPENSSL_sk_new_null();
            let (before, after) = (
                before.iter().map(Certificate::as_ref),
                after.iter().map(Certificate::as_ref),
            );
            for certificate in before.chain(CertificateStack::from_ptr(original).iter()).chain(after) {
                if !is_disallowed(certificate) {
                    OPENSSL_sk_push(extended, certificate.as_ptr().cast());
                }
            }
            X509_STORE_CTX_set0_untrusted(self.as_ptr(), extended);
            Restore {
                context: self.as_ptr(),
                original,
                extended,
            }
        };
        run(self)
    }

    /// As `verify()`, but rejects a chain with a certificate that `is_disallowed` names.
    pub fn verify_unless(&mut self, is_disallowed: impl Fn(CertificateRef<'_>) -> bool) -> c_int {
        let result = self.verify();
        if result > 0 && self.chain().iter().any(is_disallowed) {
            self.set_error(X509_V_ERR_CERT_REJECTED);
            return 0;
        }
        result
    }

    /// Verifies the certificate again, with the trusted and untrusted certificates and the parameters of this
    /// context, but past errors that would end a verification. Every error that comes up is given to `on_error`.
    pub fn verify_past_errors(&self, mut on_error: impl FnMut(c_int)) {
        unsafe extern "C" fn report_error(_: c_int, context: *mut X509_STORE_CTX) -> c_int {
            // SAFETY: OpenSSL passes the live context that is verified with below, whose application data points to
            //         the function to report to, which nothing else touches while the verification runs.
            unsafe {
                let on_error = X509_STORE_CTX_get_app_data(context).cast::<&mut dyn FnMut(c_int)>();
                (*on_error)(X509_STORE_CTX_get_error(context));
            }
            // Continue verification to collect later errors.
            1
        }

        let mut on_error: &mut dyn FnMut(c_int) = &mut on_error;
        // SAFETY: This context is alive. The second context borrows the store, the certificate, the untrusted
        //         certificates and the parameters of this one, which outlives it. The callback reaches the function
        //         through the pointer taken here, and only while X509_verify_cert() runs. Freeing a context that could
        //         not be allocated does nothing.
        unsafe {
            let full_verification = X509_STORE_CTX_new();
            if !full_verification.is_null()
                && X509_STORE_CTX_init(
                    full_verification,
                    X509_STORE_CTX_get0_store(self.as_ptr()),
                    X509_STORE_CTX_get0_cert(self.as_ptr()),
                    X509_STORE_CTX_get0_untrusted(self.as_ptr()),
                ) == 1
                && X509_VERIFY_PARAM_set1(
                    X509_STORE_CTX_get0_param(full_verification),
                    X509_STORE_CTX_get0_param(self.as_ptr()),
                ) == 1
                // NB: The callback needs the function, so there is no verifying without it.
                && X509_STORE_CTX_set_app_data(full_verification, (&raw mut on_error).cast()) == 1
            {
                X509_STORE_CTX_set_verify_cb(full_verification, Some(report_error));
                let _ = X509_verify_cert(full_verification);
            }
            X509_STORE_CTX_free(full_verification);
        }
        clear_errors();
    }
}
