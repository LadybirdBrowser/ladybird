/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The C ABI through which LibHTTP's C++ reaches the crate. C++ lends its byte strings and header lists to the crate
//! as spans, and the crate lends what it makes back to a callback the same way.

use core::ffi::c_void;

use ak::Span;

use crate::header::{
    convert_header_names_to_a_sorted_lowercase_set, extract_header_values, get_decode_and_split_header_value,
    get_decode_and_split_link_header_value, is_forbidden_request_header, is_forbidden_response_header_name,
    parse_single_range_header_value,
};
use crate::header_list::{ExtractedHeaderListValues, ExtractedLength, HeaderListView};
use crate::http::{is_header_name, is_header_value, normalize_header_value};
use crate::rust_panic::abort_on_panic;

/// A header whose name and value its lender keeps alive.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct FfiHeader<'a> {
    pub name: Span<'a, u8>,
    pub value: Span<'a, u8>,
}

impl HeaderListView for [FfiHeader<'_>] {
    fn header_pairs(&self) -> impl Iterator<Item = (&[u8], &[u8])> {
        self.iter()
            .map(|header| (header.name.as_slice(), header.value.as_slice()))
    }
}

type OnBytes = unsafe extern "C" fn(ctx: *mut c_void, bytes: Span<'_, u8>);
type OnHeader = unsafe extern "C" fn(ctx: *mut c_void, name: Span<'_, u8>, value: Span<'_, u8>);

/// What extracting something from a header list came to.
#[repr(u8)]
pub enum FfiExtraction {
    Null,
    Value,
    Failure,
}

/// The `length` bytes at `offset` of a byte string that the caller lent.
#[repr(C)]
pub struct FfiSubrange {
    pub offset: usize,
    pub length: usize,
}

#[repr(C)]
pub struct FfiRangeHeaderValue {
    pub is_valid: bool,
    pub has_start: bool,
    pub start: u64,
    pub has_end: bool,
    pub end: u64,
}

#[repr(C)]
pub struct FfiContentRangeValues {
    pub is_valid: bool,
    pub first_byte_pos: u64,
    pub last_byte_pos: u64,
    pub has_complete_length: bool,
    pub complete_length: u64,
}

#[repr(C)]
pub struct FfiExtractedLength {
    pub extraction: FfiExtraction,
    pub length: u64,
}

/// Whether the bytes are a token, which a header name is.
#[unsafe(no_mangle)]
pub extern "C" fn http_is_token(value: Span<'_, u8>) -> bool {
    abort_on_panic(|| is_header_name(value.as_slice()))
}

#[unsafe(no_mangle)]
pub extern "C" fn http_is_header_value(value: Span<'_, u8>) -> bool {
    abort_on_panic(|| is_header_value(value.as_slice()))
}

/// Returns the part of `potential_value` that is its normalization.
#[unsafe(no_mangle)]
pub extern "C" fn http_normalize_header_value(potential_value: Span<'_, u8>) -> FfiSubrange {
    abort_on_panic(|| {
        let potential_value = potential_value.as_slice();
        let normalized = normalize_header_value(potential_value);
        FfiSubrange {
            // NB: An empty normalization is no particular part of the value.
            offset: if normalized.is_empty() {
                0
            } else {
                normalized.as_ptr().addr() - potential_value.as_ptr().addr()
            },
            length: normalized.len(),
        }
    })
}

/// Calls `on_value` with each value extracted from the header, unless extracting them fails. Returns whether it
/// succeeded.
///
/// # Safety
///
/// `on_value` must be safe to call with `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn http_extract_header_values(
    name: Span<'_, u8>,
    value: Span<'_, u8>,
    ctx: *mut c_void,
    on_value: OnBytes,
) -> bool {
    abort_on_panic(|| {
        let Some(values) = extract_header_values(name.as_slice(), value.as_slice()) else {
            return false;
        };
        for value in &values {
            // SAFETY: The caller passes a callback for `ctx`.
            unsafe { on_value(ctx, Span::new(value)) };
        }
        true
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn http_is_forbidden_request_header(name: Span<'_, u8>, value: Span<'_, u8>) -> bool {
    abort_on_panic(|| is_forbidden_request_header(name.as_slice(), value.as_slice()))
}

#[unsafe(no_mangle)]
pub extern "C" fn http_is_forbidden_response_header_name(name: Span<'_, u8>) -> bool {
    abort_on_panic(|| is_forbidden_response_header_name(name.as_slice()))
}

/// Calls `on_value` with each string that getting, decoding and splitting the header value gives, as UTF-8. The value
/// is split as that of a link header if `is_link_header_value` is set.
///
/// # Safety
///
/// `on_value` must be safe to call with `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn http_get_decode_and_split_header_value(
    value: Span<'_, u8>,
    is_link_header_value: bool,
    ctx: *mut c_void,
    on_value: OnBytes,
) {
    abort_on_panic(|| {
        let values = if is_link_header_value {
            get_decode_and_split_link_header_value(value.as_slice())
        } else {
            get_decode_and_split_header_value(value.as_slice())
        };
        for value in &values {
            // SAFETY: The caller passes a callback for `ctx`.
            unsafe { on_value(ctx, Span::new(value.as_bytes())) };
        }
    });
}

/// Calls `on_name` with each name of the sorted-lowercase set of the header names.
///
/// # Safety
///
/// `on_name` must be safe to call with `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn http_convert_header_names_to_a_sorted_lowercase_set(
    header_names: Span<'_, Span<'_, u8>>,
    ctx: *mut c_void,
    on_name: OnBytes,
) {
    abort_on_panic(|| {
        let names =
            convert_header_names_to_a_sorted_lowercase_set(header_names.as_slice().iter().map(|name| name.as_slice()));
        for name in &names {
            // SAFETY: The caller passes a callback for `ctx`.
            unsafe { on_name(ctx, Span::new(name)) };
        }
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn http_parse_single_range_header_value(
    value: Span<'_, u8>,
    allow_whitespace: bool,
) -> FfiRangeHeaderValue {
    abort_on_panic(|| {
        let range = parse_single_range_header_value(value.as_slice(), allow_whitespace);
        let start = range.and_then(|range| range.start);
        let end = range.and_then(|range| range.end);
        FfiRangeHeaderValue {
            is_valid: range.is_some(),
            has_start: start.is_some(),
            start: start.unwrap_or(0),
            has_end: end.is_some(),
            end: end.unwrap_or(0),
        }
    })
}

/// Calls `on_header` with each header that sorting and combining the header list gives.
///
/// # Safety
///
/// `on_header` must be safe to call with `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn http_header_list_sort_and_combine(
    headers: Span<'_, FfiHeader<'_>>,
    ctx: *mut c_void,
    on_header: OnHeader,
) {
    abort_on_panic(|| {
        for header in &headers.as_slice().sort_and_combine() {
            // SAFETY: The caller passes a callback for `ctx`.
            unsafe { on_header(ctx, Span::new(&header.name), Span::new(&header.value)) };
        }
    });
}

/// Calls `on_value` with each value extracted from the headers of the name, if the list has any and extracting them
/// succeeds.
///
/// # Safety
///
/// `on_value` must be safe to call with `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn http_header_list_extract_header_list_values(
    headers: Span<'_, FfiHeader<'_>>,
    name: Span<'_, u8>,
    ctx: *mut c_void,
    on_value: OnBytes,
) -> FfiExtraction {
    abort_on_panic(
        || match headers.as_slice().extract_header_list_values(name.as_slice()) {
            ExtractedHeaderListValues::Null => FfiExtraction::Null,
            ExtractedHeaderListValues::Failure => FfiExtraction::Failure,
            ExtractedHeaderListValues::Values(values) => {
                for value in &values {
                    // SAFETY: The caller passes a callback for `ctx`.
                    unsafe { on_value(ctx, Span::new(value)) };
                }
                FfiExtraction::Value
            }
        },
    )
}

#[unsafe(no_mangle)]
pub extern "C" fn http_header_list_extract_length(headers: Span<'_, FfiHeader<'_>>) -> FfiExtractedLength {
    abort_on_panic(|| {
        let (extraction, length) = match headers.as_slice().extract_length() {
            ExtractedLength::Null => (FfiExtraction::Null, 0),
            ExtractedLength::Length(length) => (FfiExtraction::Value, length),
            ExtractedLength::Failure => (FfiExtraction::Failure, 0),
        };
        FfiExtractedLength { extraction, length }
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn http_header_list_extract_content_range_values(
    headers: Span<'_, FfiHeader<'_>>,
) -> FfiContentRangeValues {
    abort_on_panic(|| {
        let values = headers.as_slice().extract_content_range_values();
        let complete_length = values.and_then(|values| values.complete_length);
        FfiContentRangeValues {
            is_valid: values.is_some(),
            first_byte_pos: values.map_or(0, |values| values.first_byte_pos),
            last_byte_pos: values.map_or(0, |values| values.last_byte_pos),
            has_complete_length: complete_length.is_some(),
            complete_length: complete_length.unwrap_or(0),
        }
    })
}
