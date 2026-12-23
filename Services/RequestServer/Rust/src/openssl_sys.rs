/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The part of OpenSSL's C interface that the service uses to verify the certificates of servers.
//!
//! NB: These declarations follow the headers of OpenSSL 3.x. Macros in those headers are functions here that do what
//!     the macro expands to.

#![allow(
    non_camel_case_types,
    non_snake_case,
    non_upper_case_globals,
    clippy::upper_case_acronyms
)]

#[cfg(any(windows, test))]
use core::ffi::c_ulong;
use core::ffi::{c_char, c_int, c_long, c_uchar, c_uint, c_void};

macro_rules! opaque_types {
    ($($name:ident),* $(,)?) => {
        $(
            #[repr(C)]
            pub struct $name {
                _opaque: [u8; 0],
            }
        )*
    };
}

opaque_types!(
    ASN1_OBJECT,
    ASN1_STRING,
    BIO,
    CRYPTO_EX_DATA,
    EVP_MD,
    OPENSSL_STACK,
    SSL,
    SSL_CIPHER,
    SSL_CTX,
    SSL_METHOD,
    X509,
    X509_STORE,
    X509_STORE_CTX,
    X509_VERIFY_PARAM,
);

#[cfg(target_os = "macos")]
opaque_types!(ASN1_TIME);

#[cfg(test)]
opaque_types!(X509_NAME);

/// `GENERAL_NAME`. Every member of the union `d` is a pointer, and the service only reads the names that are strings.
#[repr(C)]
pub struct GENERAL_NAME {
    pub type_: c_int,
    pub d: *mut ASN1_STRING,
}

#[repr(C)]
pub struct ACCESS_DESCRIPTION {
    pub method: *mut ASN1_OBJECT,
    pub location: *mut GENERAL_NAME,
}

/// The common prefix of `PKCS7_SIGNED` and `PKCS7_SIGN_ENVELOPE`, which is all the service reads of either.
#[repr(C)]
pub struct PKCS7_SIGNED {
    pub version: *mut c_void,
    pub md_algs: *mut OPENSSL_STACK,
    pub cert: *mut OPENSSL_STACK,
}

/// The prefix of `PKCS7` that the service reads. Every member of the union `d` is a pointer.
#[repr(C)]
pub struct PKCS7 {
    pub asn1: *mut c_uchar,
    pub length: c_long,
    pub state: c_int,
    pub detached: c_int,
    pub type_: *mut ASN1_OBJECT,
    pub d: *mut PKCS7_SIGNED,
}

pub type pem_password_cb = unsafe extern "C" fn(*mut c_char, c_int, c_int, *mut c_void) -> c_int;
pub type SSL_verify_cb = unsafe extern "C" fn(c_int, *mut X509_STORE_CTX) -> c_int;
pub type X509_STORE_CTX_verify_cb = unsafe extern "C" fn(c_int, *mut X509_STORE_CTX) -> c_int;
pub type SSL_CTX_cert_verify_cb = unsafe extern "C" fn(*mut X509_STORE_CTX, *mut c_void) -> c_int;
pub type CRYPTO_EX_new =
    unsafe extern "C" fn(*mut c_void, *mut c_void, *mut CRYPTO_EX_DATA, c_int, c_long, *mut c_void);
pub type CRYPTO_EX_dup = unsafe extern "C" fn(
    *mut CRYPTO_EX_DATA,
    *const CRYPTO_EX_DATA,
    *mut *mut c_void,
    c_int,
    c_long,
    *mut c_void,
) -> c_int;
pub type CRYPTO_EX_free =
    unsafe extern "C" fn(*mut c_void, *mut c_void, *mut CRYPTO_EX_DATA, c_int, c_long, *mut c_void);

pub const EVP_MAX_MD_SIZE: usize = 64;

pub const NID_pkcs7_signed: c_int = 22;
pub const NID_pkcs7_signedAndEnveloped: c_int = 24;
pub const NID_subject_alt_name: c_int = 85;
pub const NID_info_access: c_int = 177;
pub const NID_ad_ca_issuers: c_int = 179;
#[cfg(test)]
pub const NID_commonName: c_int = 13;

pub const GEN_DNS: c_int = 2;
pub const GEN_URI: c_int = 6;
pub const GEN_IPADD: c_int = 7;

pub const X509_CHECK_FLAG_NO_PARTIAL_WILDCARDS: c_uint = 0x4;
pub const X509_CHECK_FLAG_NEVER_CHECK_SUBJECT: c_uint = 0x20;

pub const X509_V_OK: c_int = 0;
pub const X509_V_ERR_UNSPECIFIED: c_int = 1;
pub const X509_V_ERR_UNABLE_TO_GET_ISSUER_CERT: c_int = 2;
pub const X509_V_ERR_CERT_NOT_YET_VALID: c_int = 9;
pub const X509_V_ERR_CERT_HAS_EXPIRED: c_int = 10;
pub const X509_V_ERR_DEPTH_ZERO_SELF_SIGNED_CERT: c_int = 18;
pub const X509_V_ERR_SELF_SIGNED_CERT_IN_CHAIN: c_int = 19;
pub const X509_V_ERR_UNABLE_TO_GET_ISSUER_CERT_LOCALLY: c_int = 20;
pub const X509_V_ERR_UNABLE_TO_VERIFY_LEAF_SIGNATURE: c_int = 21;
pub const X509_V_ERR_INVALID_PURPOSE: c_int = 26;
pub const X509_V_ERR_CERT_UNTRUSTED: c_int = 27;
pub const X509_V_ERR_CERT_REJECTED: c_int = 28;
pub const X509_V_ERR_HOSTNAME_MISMATCH: c_int = 62;
pub const X509_V_ERR_EE_KEY_TOO_SMALL: c_int = 66;

#[cfg(any(windows, test))]
pub const X509_V_FLAG_PARTIAL_CHAIN: c_ulong = 0x80000;

pub const SSL_VERIFY_NONE: c_int = 0x00;
pub const SSL_VERIFY_PEER: c_int = 0x01;
pub const SSL_OP_LEGACY_SERVER_CONNECT: u64 = 1 << 2;
pub const SSL_OP_IGNORE_UNEXPECTED_EOF: u64 = 1 << 7;
pub const SSL_OP_NO_RENEGOTIATION: u64 = 1 << 30;
pub const SSL_CB_HANDSHAKE_DONE: c_int = 0x20;
pub const SSL_CTRL_GET_RI_SUPPORT: c_int = 76;
pub const SSL_CTRL_SET_GROUPS_LIST: c_int = 92;
pub const SSL_CTRL_GET_MAX_PROTO_VERSION: c_int = 131;
pub const TLS1_3_VERSION: c_long = 0x0304;
pub const CRYPTO_EX_INDEX_SSL_CTX: c_int = 1;

// libcrypto
unsafe extern "C" {
    pub fn OPENSSL_version_major() -> c_uint;
    pub fn OPENSSL_version_minor() -> c_uint;
    pub fn OPENSSL_version_patch() -> c_uint;

    pub fn ERR_clear_error();

    pub fn CRYPTO_get_ex_new_index(
        class_index: c_int,
        argl: c_long,
        argp: *mut c_void,
        new_func: Option<CRYPTO_EX_new>,
        dup_func: Option<CRYPTO_EX_dup>,
        free_func: Option<CRYPTO_EX_free>,
    ) -> c_int;

    pub fn OPENSSL_sk_num(stack: *const OPENSSL_STACK) -> c_int;
    pub fn OPENSSL_sk_value(stack: *const OPENSSL_STACK, index: c_int) -> *mut c_void;
    pub fn OPENSSL_sk_new_null() -> *mut OPENSSL_STACK;
    pub fn OPENSSL_sk_free(stack: *mut OPENSSL_STACK);
    pub fn OPENSSL_sk_push(stack: *mut OPENSSL_STACK, data: *const c_void) -> c_int;

    pub fn OBJ_obj2nid(object: *const ASN1_OBJECT) -> c_int;
    pub fn ASN1_STRING_length(string: *const ASN1_STRING) -> c_int;
    pub fn ASN1_STRING_get0_data(string: *const ASN1_STRING) -> *const c_uchar;

    pub fn BIO_new_mem_buf(buffer: *const c_void, length: c_int) -> *mut BIO;
    pub fn BIO_free(bio: *mut BIO) -> c_int;

    pub fn EVP_sha256() -> *const EVP_MD;

    pub fn i2d_X509(certificate: *const X509, output: *mut *mut c_uchar) -> c_int;
    pub fn CRYPTO_free(memory: *mut c_void, file: *const c_char, line: c_int);
    pub fn d2i_X509(certificate: *mut *mut X509, input: *mut *const c_uchar, length: c_long) -> *mut X509;
    pub fn PEM_read_bio_X509(
        bio: *mut BIO,
        certificate: *mut *mut X509,
        callback: Option<pem_password_cb>,
        user_data: *mut c_void,
    ) -> *mut X509;
    pub fn X509_up_ref(certificate: *mut X509) -> c_int;
    pub fn X509_free(certificate: *mut X509);
    pub fn X509_cmp(a: *const X509, b: *const X509) -> c_int;
    pub fn X509_digest(
        certificate: *const X509,
        digest_type: *const EVP_MD,
        digest: *mut c_uchar,
        length: *mut c_uint,
    ) -> c_int;
    pub fn X509_get_ext_d2i(
        certificate: *const X509,
        nid: c_int,
        critical: *mut c_int,
        index: *mut c_int,
    ) -> *mut c_void;
    pub fn X509_check_host(
        certificate: *mut X509,
        name: *const c_char,
        name_length: usize,
        flags: c_uint,
        peer_name: *mut *mut c_char,
    ) -> c_int;
    pub fn X509_check_ip_asc(certificate: *mut X509, address: *const c_char, flags: c_uint) -> c_int;
    pub fn X509_verify_cert(context: *mut X509_STORE_CTX) -> c_int;
    pub fn X509_STORE_CTX_set0_verified_chain(context: *mut X509_STORE_CTX, chain: *mut OPENSSL_STACK);
    pub fn X509_verify_cert_error_string(error: c_long) -> *const c_char;
    #[cfg(test)]
    pub fn X509_get_subject_name(certificate: *const X509) -> *mut X509_NAME;
    #[cfg(test)]
    pub fn X509_NAME_get_text_by_NID(name: *const X509_NAME, nid: c_int, buffer: *mut c_char, length: c_int) -> c_int;

    /// Frees a `STACK_OF(ACCESS_DESCRIPTION)` and what it holds.
    pub fn AUTHORITY_INFO_ACCESS_free(authority_info_access: *mut OPENSSL_STACK);
    /// Frees a `STACK_OF(GENERAL_NAME)` and what it holds.
    pub fn GENERAL_NAMES_free(names: *mut OPENSSL_STACK);

    pub fn d2i_PKCS7(pkcs7: *mut *mut PKCS7, input: *mut *const c_uchar, length: c_long) -> *mut PKCS7;
    pub fn PKCS7_free(pkcs7: *mut PKCS7);

    pub fn X509_STORE_CTX_new() -> *mut X509_STORE_CTX;
    pub fn X509_STORE_CTX_free(context: *mut X509_STORE_CTX);
    pub fn X509_STORE_CTX_init(
        context: *mut X509_STORE_CTX,
        trust_store: *mut X509_STORE,
        target: *mut X509,
        untrusted: *mut OPENSSL_STACK,
    ) -> c_int;
    pub fn X509_STORE_CTX_get0_store(context: *const X509_STORE_CTX) -> *mut X509_STORE;
    pub fn X509_STORE_CTX_get0_cert(context: *const X509_STORE_CTX) -> *mut X509;
    pub fn X509_STORE_CTX_get0_untrusted(context: *const X509_STORE_CTX) -> *mut OPENSSL_STACK;
    pub fn X509_STORE_CTX_set0_untrusted(context: *mut X509_STORE_CTX, untrusted: *mut OPENSSL_STACK);
    pub fn X509_STORE_CTX_get0_chain(context: *const X509_STORE_CTX) -> *mut OPENSSL_STACK;
    pub fn X509_STORE_CTX_get0_param(context: *const X509_STORE_CTX) -> *mut X509_VERIFY_PARAM;
    pub fn X509_STORE_CTX_set_verify_cb(context: *mut X509_STORE_CTX, verify: Option<X509_STORE_CTX_verify_cb>);
    pub fn X509_STORE_CTX_get_error(context: *const X509_STORE_CTX) -> c_int;
    pub fn X509_STORE_CTX_set_error(context: *mut X509_STORE_CTX, error: c_int);
    pub fn X509_STORE_CTX_get_error_depth(context: *const X509_STORE_CTX) -> c_int;
    pub fn X509_STORE_CTX_get_current_cert(context: *const X509_STORE_CTX) -> *mut X509;
    pub fn X509_STORE_CTX_set_ex_data(context: *mut X509_STORE_CTX, index: c_int, data: *mut c_void) -> c_int;
    pub fn X509_STORE_CTX_get_ex_data(context: *const X509_STORE_CTX, index: c_int) -> *mut c_void;
    pub fn X509_VERIFY_PARAM_set1(to: *mut X509_VERIFY_PARAM, from: *const X509_VERIFY_PARAM) -> c_int;
}

// Used only by the macOS system trust support.
#[cfg(target_os = "macos")]
unsafe extern "C" {
    pub fn X509_cmp_current_time(time: *const ASN1_TIME) -> c_int;
    pub fn X509_get0_notBefore(certificate: *const X509) -> *const ASN1_TIME;
    pub fn X509_get0_notAfter(certificate: *const X509) -> *const ASN1_TIME;
}

// Used only by the macOS system trust support, and by the tests of the Windows one.
#[cfg(any(target_os = "macos", test))]
unsafe extern "C" {
    pub fn X509_STORE_get0_objects(store: *const X509_STORE) -> *mut OPENSSL_STACK;
}

// Used only by the macOS and Windows system trust support.
#[cfg(any(target_os = "macos", windows, test))]
unsafe extern "C" {
    pub fn X509_STORE_up_ref(store: *mut X509_STORE) -> c_int;
    pub fn X509_STORE_free(store: *mut X509_STORE);
    pub fn SSL_CTX_set_cert_store(context: *mut SSL_CTX, store: *mut X509_STORE);
    pub fn SSL_CTX_get_cert_store(context: *const SSL_CTX) -> *mut X509_STORE;
}

// Used only by the Windows system trust support.
#[cfg(any(windows, test))]
unsafe extern "C" {
    pub fn X509_STORE_new() -> *mut X509_STORE;
    pub fn X509_STORE_get0_param(store: *const X509_STORE) -> *mut X509_VERIFY_PARAM;
    pub fn X509_STORE_set1_param(store: *mut X509_STORE, param: *const X509_VERIFY_PARAM) -> c_int;
    pub fn X509_STORE_add_cert(store: *mut X509_STORE, certificate: *mut X509) -> c_int;
    pub fn X509_self_signed(certificate: *mut X509, verify_signature: c_int) -> c_int;
    pub fn X509_VERIFY_PARAM_set_flags(parameters: *mut X509_VERIFY_PARAM, flags: c_ulong) -> c_int;
    pub fn X509_VERIFY_PARAM_set_auth_level(parameters: *mut X509_VERIFY_PARAM, level: c_int);
}

// libssl
unsafe extern "C" {
    pub fn TLS_client_method() -> *const SSL_METHOD;
    pub fn SSL_CTX_new(method: *const SSL_METHOD) -> *mut SSL_CTX;
    pub fn SSL_CTX_free(context: *mut SSL_CTX);
    pub fn SSL_CTX_ctrl(context: *mut SSL_CTX, command: c_int, long_argument: c_long, argument: *mut c_void) -> c_long;
    pub fn SSL_CTX_set_options(context: *mut SSL_CTX, options: u64) -> u64;
    pub fn SSL_CTX_set_info_callback(
        context: *mut SSL_CTX,
        callback: Option<unsafe extern "C" fn(ssl: *const SSL, location: c_int, value: c_int)>,
    );
    pub fn SSL_ctrl(ssl: *mut SSL, command: c_int, long_argument: c_long, argument: *mut c_void) -> c_long;
    pub fn SSL_set_options(ssl: *mut SSL, options: u64) -> u64;
    pub fn SSL_clear_options(ssl: *mut SSL, options: u64) -> u64;
    pub fn SSL_CTX_get_ciphers(context: *const SSL_CTX) -> *mut OPENSSL_STACK;
    pub fn SSL_CIPHER_get_name(cipher: *const SSL_CIPHER) -> *const c_char;
    pub fn SSL_CTX_get_verify_mode(context: *const SSL_CTX) -> c_int;
    pub fn SSL_CTX_get_verify_callback(context: *const SSL_CTX) -> Option<SSL_verify_cb>;
    pub fn SSL_CTX_set_verify(context: *mut SSL_CTX, mode: c_int, callback: Option<SSL_verify_cb>);
    pub fn SSL_CTX_set_cert_verify_callback(
        context: *mut SSL_CTX,
        callback: Option<SSL_CTX_cert_verify_cb>,
        argument: *mut c_void,
    );
    pub fn SSL_CTX_set_ex_data(context: *mut SSL_CTX, index: c_int, data: *mut c_void) -> c_int;
}

/// The number of entries in a stack, where a null stack has none.
///
/// # Safety
/// `stack` must be null or point to a live stack.
pub unsafe fn stack_length(stack: *const OPENSSL_STACK) -> c_int {
    if stack.is_null() {
        return 0;
    }
    // SAFETY: The caller gave a live stack.
    unsafe { OPENSSL_sk_num(stack) }
}

/// # Safety
/// As for `CRYPTO_get_ex_new_index`.
pub unsafe fn SSL_CTX_get_ex_new_index(
    argl: c_long,
    argp: *mut c_void,
    new_func: Option<CRYPTO_EX_new>,
    dup_func: Option<CRYPTO_EX_dup>,
    free_func: Option<CRYPTO_EX_free>,
) -> c_int {
    // SAFETY: The caller upholds what the function asks for.
    unsafe { CRYPTO_get_ex_new_index(CRYPTO_EX_INDEX_SSL_CTX, argl, argp, new_func, dup_func, free_func) }
}

/// # Safety
/// `context` must be a live SSL context, and `groups` a string that ends with a NUL.
pub unsafe fn SSL_CTX_set1_groups_list(context: *mut SSL_CTX, groups: *const c_char) -> c_long {
    // SAFETY: The caller gave a live context and a string, which OpenSSL only reads.
    unsafe { SSL_CTX_ctrl(context, SSL_CTRL_SET_GROUPS_LIST, 0, groups.cast_mut().cast()) }
}

/// # Safety
/// `context` must be a live SSL context.
pub unsafe fn SSL_CTX_get_max_proto_version(context: *mut SSL_CTX) -> c_long {
    // SAFETY: The caller gave a live context, which OpenSSL only reads.
    unsafe { SSL_CTX_ctrl(context, SSL_CTRL_GET_MAX_PROTO_VERSION, 0, std::ptr::null_mut()) }
}

/// # Safety
/// `context` must be a live verification context.
pub unsafe fn X509_STORE_CTX_set_app_data(context: *mut X509_STORE_CTX, data: *mut c_void) -> c_int {
    // SAFETY: The caller gave a live context.
    unsafe { X509_STORE_CTX_set_ex_data(context, 0, data) }
}

/// # Safety
/// `context` must be a live verification context.
pub unsafe fn X509_STORE_CTX_get_app_data(context: *const X509_STORE_CTX) -> *mut c_void {
    // SAFETY: The caller gave a live context.
    unsafe { X509_STORE_CTX_get_ex_data(context, 0) }
}
