/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The interface of the crate to LibFetch's C++ code, which only LibFetch's copy of the crate has.

use core::ffi::c_void;

use ak::{Span, Utf16String};

use crate::rust_panic::abort_on_panic;
use crate::sri;

/// The code units of a lent AK::Utf16String.
fn lent_code_units<R>(string: usize, f: impl FnOnce(&[u16]) -> R) -> R {
    // SAFETY: The caller lends a live AK::Utf16String for the duration of the call.
    let string = unsafe { Utf16String::from_raw_borrowed(string) };
    f(&string.to_utf16())
}

/// Whether parsing the integrity metadata, a lent AK::Utf16String, gives any metadata.
#[unsafe(no_mangle)]
pub extern "C" fn fetch_sri_has_metadata(metadata: usize) -> bool {
    abort_on_panic(|| lent_code_units(metadata, |metadata| !sri::parse_metadata(metadata).is_empty()))
}

/// Parses the integrity metadata, a lent AK::Utf16String, and calls `append` with the algorithm and the base64 value of
/// each item, which are lent for the call.
#[unsafe(no_mangle)]
pub extern "C" fn fetch_sri_parse_metadata(
    metadata: usize,
    context: *mut c_void,
    append: extern "C" fn(context: *mut c_void, algorithm: Span<'_, u8>, base64_value: Span<'_, u8>),
) {
    abort_on_panic(|| {
        lent_code_units(metadata, |metadata| {
            for item in sri::parse_metadata(metadata) {
                append(
                    context,
                    Span::new(item.algorithm.name().as_bytes()),
                    Span::new(&item.base64_value),
                );
            }
        })
    })
}

/// Whether the bytes match the metadata list, a lent AK::Utf16String.
#[unsafe(no_mangle)]
pub extern "C" fn fetch_sri_do_bytes_match_metadata_list(bytes: Span<'_, u8>, metadata_list: usize) -> bool {
    abort_on_panic(|| {
        lent_code_units(metadata_list, |metadata_list| {
            sri::do_bytes_match_metadata_list(bytes.as_slice(), metadata_list)
        })
    })
}
