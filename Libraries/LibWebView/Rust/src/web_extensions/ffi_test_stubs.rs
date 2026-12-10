/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The LibUnicode function that the URL parser references, which unit tests do not link. The tests only parse match
//! patterns with ASCII hosts, which do not reach IDNA.

use std::ffi::c_void;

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
