/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The AK functions that unit tests reference without linking AK. The tests only use short ASCII strings, which live
//! in the word itself.
//!
//! Also the LibURL and LibUnicode functions that the URL parser references. The tests only parse URLs with ASCII
//! hosts, which do not reach IDNA, and no blob: URL with a blob URL entry.

use std::ffi::c_void;

#[unsafe(no_mangle)]
extern "C" fn ladybird_utf16_string_unref(_raw: usize) {}

#[unsafe(no_mangle)]
extern "C" fn ladybird_utf16_string_create_uninitialized(_length: usize, _has_latin1_storage: bool) -> usize {
    unreachable!("no unit test makes a string the host owns");
}

#[unsafe(no_mangle)]
extern "C" fn ladybird_utf16_string_from_utf8(_data: *const u8, _length: usize) -> usize {
    unreachable!("no unit test makes a string the host owns");
}

#[unsafe(no_mangle)]
extern "C" fn url_rust_blob_url_entry_ref(_entry: *const c_void) {}

#[unsafe(no_mangle)]
extern "C" fn url_rust_blob_url_entry_unref(_entry: *const c_void) {}

#[unsafe(no_mangle)]
extern "C" fn unicode_rust_idna_to_ascii(
    _domain: *const u16,
    _domain_length: usize,
    _options: *const c_void,
    _context: *mut c_void,
    _on_success: unsafe extern "C" fn(*mut c_void, *const u8, usize),
) {
    unreachable!("no unit test parses a URL with a host that is not ASCII");
}
