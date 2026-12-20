/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The LibUnicode and LibURL functions that the URL parser references, which unit tests do not link. The tests only
//! parse URLs and match patterns with ASCII hosts, which do not reach IDNA, no blob URLs, and take no origin of a file
//! URL.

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
    _domain: *const u16,
    _domain_length: usize,
    _options: *const c_void,
    _context: *mut c_void,
    _on_success: unsafe extern "C" fn(*mut c_void, *const u8, usize),
) {
    unreachable!("no unit test parses a match pattern with a host that is not ASCII");
}

#[unsafe(no_mangle)]
extern "C" fn url_rust_registrable_domain(
    _domain: *const u8,
    _domain_length: usize,
    _ctx: *mut c_void,
    _on_success: unsafe extern "C" fn(*mut c_void, *const u8, usize),
) {
}
