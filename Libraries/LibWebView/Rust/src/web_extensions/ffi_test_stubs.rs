/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The LibUnicode and LibURL functions that the crate references, which unit tests do not link. The tests only have
//! ASCII hosts, no blob URLs, and take no origin of a file URL.

use std::ffi::c_void;

use liburl_rust::FfiOrigin;

#[unsafe(no_mangle)]
extern "C" fn url_rust_file_scheme_urls_have_tuple_origins() -> bool {
    false
}

#[unsafe(no_mangle)]
extern "C" fn url_rust_blob_url_entry_ref(_entry: *const c_void) {}

#[unsafe(no_mangle)]
extern "C" fn url_rust_blob_url_entry_unref(_entry: *const c_void) {}

#[unsafe(no_mangle)]
extern "C" fn url_rust_blob_url_entry_environment_origin(
    _entry: *const c_void,
    _origin: *mut c_void,
    _on_origin: unsafe extern "C" fn(*mut c_void, *const FfiOrigin),
) {
    unreachable!("no unit test has a blob URL entry");
}

#[unsafe(no_mangle)]
extern "C" fn unicode_rust_idna_to_ascii(
    domain: *const u16,
    domain_length: usize,
    _options: *const c_void,
    context: *mut c_void,
    on_success: unsafe extern "C" fn(*mut c_void, *const u8, usize),
) {
    // SAFETY: The caller lends the domain.
    let domain = String::from_utf16_lossy(unsafe { ak::slice_from_raw_parts(domain, domain_length) });
    assert!(domain.is_ascii(), "no unit test has a host that is not ASCII");
    // SAFETY: The callback takes the context that it came with.
    unsafe { on_success(context, domain.as_ptr(), domain.len()) };
}

/// Mirrors UnicodeIntlText in LibUnicode/IntlExports.h.
#[repr(C)]
struct UnicodeIntlText {
    latin1: *const u8,
    utf16: *const u16,
    length: usize,
    is_ascii: bool,
}

#[unsafe(no_mangle)]
extern "C" fn unicode_is_locale_available(locale: UnicodeIntlText) -> bool {
    // SAFETY: The caller lends the text.
    let locale = unsafe { ak::slice_from_raw_parts(locale.latin1, locale.length) };
    matches!(locale, b"en" | b"en-US" | b"fr" | b"de" | b"de-AT")
}

#[unsafe(no_mangle)]
extern "C" fn url_rust_registrable_domain(
    _domain: *const u8,
    _domain_length: usize,
    _ctx: *mut c_void,
    _on_success: unsafe extern "C" fn(*mut c_void, *const u8, usize),
) {
}
