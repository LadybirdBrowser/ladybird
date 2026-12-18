/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::ffi::c_void;

use ak::Span;
use libhttp_rust::header::{
    convert_header_names_to_a_sorted_lowercase_set, is_forbidden_response_header_name, isomorphic_decode,
    parse_single_range_header_value,
};

use crate::mime_sniff::mime_type::MimeType;
use crate::rust_panic::abort_on_panic;

// https://fetch.spec.whatwg.org/#cors-safelisted-request-header
pub fn is_cors_safelisted_request_header(name: &[u8], value: &[u8]) -> bool {
    // 1. If value’s length is greater than 128, then return false.
    if value.len() > 128 {
        return false;
    }

    // 2. Byte-lowercase name and switch on the result:
    let name = name.to_ascii_lowercase();
    match name.as_slice() {
        // `accept`
        b"accept" => {
            // If value contains a CORS-unsafe request-header byte, then return false.
            if value.iter().copied().any(is_cors_unsafe_request_header_byte) {
                return false;
            }
        }
        // `accept-language`
        // `content-language`
        b"accept-language" | b"content-language" => {
            // If value contains a byte that is not in the range 0x30 (0) to 0x39 (9), inclusive, is not in the range
            // 0x41 (A) to 0x5A (Z), inclusive, is not in the range 0x61 (a) to 0x7A (z), inclusive, and is not 0x20
            // (SP), 0x2A (*), 0x2C (,), 0x2D (-), 0x2E (.), 0x3B (;), or 0x3D (=), then return false.
            if value
                .iter()
                .any(|byte| !(byte.is_ascii_alphanumeric() || b" *,-.;=".contains(byte)))
            {
                return false;
            }
        }
        // `content-type`
        b"content-type" => {
            // 1. If value contains a CORS-unsafe request-header byte, then return false.
            if value.iter().copied().any(is_cors_unsafe_request_header_byte) {
                return false;
            }

            // 2. Let mimeType be the result of parsing the result of isomorphic decoding value.
            let decoded: Vec<char> = isomorphic_decode(value).chars().collect();

            // 3. If mimeType is failure, then return false.
            let Some(mime_type) = MimeType::parse(&decoded) else {
                return false;
            };

            // 4. If mimeType’s essence is not "application/x-www-form-urlencoded", "multipart/form-data", or
            //    "text/plain", then return false.
            let essence = mime_type.essence();
            if !essence.is("application/x-www-form-urlencoded")
                && !essence.is("multipart/form-data")
                && !essence.is("text/plain")
            {
                return false;
            }
        }
        // `range`
        b"range" => {
            // 1. Let rangeValue be the result of parsing a single range header value given value and false.
            // 2. If rangeValue is failure, then return false.
            let Some(range_value) = parse_single_range_header_value(value, false) else {
                return false;
            };

            // 3. If rangeValue[0] is null, then return false.
            // NOTE: As web browsers have historically not emitted ranges such as `bytes=-500` this algorithm does not
            //       safelist them.
            if range_value.start.is_none() {
                return false;
            }
        }
        // Otherwise
        _ => {
            // Return false.
            return false;
        }
    }

    // 3. Return true.
    true
}

// https://fetch.spec.whatwg.org/#cors-unsafe-request-header-byte
pub fn is_cors_unsafe_request_header_byte(byte: u8) -> bool {
    // A CORS-unsafe request-header byte is a byte byte for which one of the following is true:
    // - byte is less than 0x20 and is not 0x09 HT
    // - byte is 0x22 ("), 0x28 (left parenthesis), 0x29 (right parenthesis), 0x3A (:), 0x3C (<), 0x3E (>), 0x3F (?),
    //   0x40 (@), 0x5B ([), 0x5C (\), 0x5D (]), 0x7B ({), 0x7D (}), or 0x7F DEL.
    (byte < 0x20 && byte != 0x09)
        || matches!(
            byte,
            0x22 | 0x28 | 0x29 | 0x3A | 0x3C | 0x3E | 0x3F | 0x40 | 0x5B | 0x5C | 0x5D | 0x7B | 0x7D | 0x7F
        )
}

// https://fetch.spec.whatwg.org/#cors-unsafe-request-header-names
pub fn get_cors_unsafe_header_names<'a>(headers: impl IntoIterator<Item = (&'a [u8], &'a [u8])>) -> Vec<Vec<u8>> {
    // 1. Let unsafeNames be a new list.
    let mut unsafe_names: Vec<&[u8]> = Vec::new();

    // 2. Let potentiallyUnsafeNames be a new list.
    let mut potentially_unsafe_names: Vec<&[u8]> = Vec::new();

    // 3. Let safelistValueSize be 0.
    let mut safelist_value_size: usize = 0;

    // 4. For each header of headers:
    for (name, value) in headers {
        // 1. If header is not a CORS-safelisted request-header, then append header’s name to unsafeNames.
        if !is_cors_safelisted_request_header(name, value) {
            unsafe_names.push(name);
        }
        // 2. Otherwise, append header’s name to potentiallyUnsafeNames and increase safelistValueSize by header’s
        //    value’s length.
        else {
            potentially_unsafe_names.push(name);
            safelist_value_size = safelist_value_size.saturating_add(value.len());
        }
    }

    // 5. If safelistValueSize is greater than 1024, then for each name of potentiallyUnsafeNames, append name to
    //    unsafeNames.
    if safelist_value_size > 1024 {
        unsafe_names.extend(potentially_unsafe_names);
    }

    // 6. Return the result of convert header names to a sorted-lowercase set with unsafeNames.
    convert_header_names_to_a_sorted_lowercase_set(unsafe_names)
}

// https://fetch.spec.whatwg.org/#privileged-no-cors-request-header-name
pub fn is_privileged_no_cors_request_header_name(header_name: &[u8]) -> bool {
    // A privileged no-CORS request-header name is a header name that is a byte-case-insensitive match for one of
    // - `Range`.
    header_name.eq_ignore_ascii_case(b"Range")
}

// https://fetch.spec.whatwg.org/#cors-safelisted-response-header-name
pub fn is_cors_safelisted_response_header_name<'a>(
    header_name: &[u8],
    list: impl IntoIterator<Item = &'a [u8]>,
) -> bool {
    // A CORS-safelisted response-header name, given a list of header names list, is a header name that is a
    // byte-case-insensitive match for one of
    // - `Cache-Control`
    // - `Content-Language`
    // - `Content-Length`
    // - `Content-Type`
    // - `Expires`
    // - `Last-Modified`
    // - `Pragma`
    // - Any item in list that is not a forbidden response-header name.
    [
        b"Cache-Control".as_slice(),
        b"Content-Language",
        b"Content-Length",
        b"Content-Type",
        b"Expires",
        b"Last-Modified",
        b"Pragma",
    ]
    .iter()
    .any(|candidate| header_name.eq_ignore_ascii_case(candidate))
        || list.into_iter().any(|list_header_name| {
            header_name.eq_ignore_ascii_case(list_header_name) && !is_forbidden_response_header_name(list_header_name)
        })
}

// https://fetch.spec.whatwg.org/#no-cors-safelisted-request-header-name
pub fn is_no_cors_safelisted_request_header_name(header_name: &[u8]) -> bool {
    // A no-CORS-safelisted request-header name is a header name that is a byte-case-insensitive match for one of
    // - `Accept`
    // - `Accept-Language`
    // - `Content-Language`
    // - `Content-Type`
    [
        b"Accept".as_slice(),
        b"Accept-Language",
        b"Content-Language",
        b"Content-Type",
    ]
    .iter()
    .any(|candidate| header_name.eq_ignore_ascii_case(candidate))
}

// https://fetch.spec.whatwg.org/#no-cors-safelisted-request-header
pub fn is_no_cors_safelisted_request_header(name: &[u8], value: &[u8]) -> bool {
    // 1. If name is not a no-CORS-safelisted request-header name, then return false.
    if !is_no_cors_safelisted_request_header_name(name) {
        return false;
    }

    // 2. Return whether (name, value) is a CORS-safelisted request-header.
    is_cors_safelisted_request_header(name, value)
}

type OnBytes = unsafe extern "C" fn(ctx: *mut c_void, bytes: Span<'_, u8>);

/// Calls `on_name` with each name of the CORS-unsafe request-header names of the header list whose headers have the
/// names `names` and the values `values`.
///
/// # Safety
///
/// `on_name` must be safe to call with `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fetch_get_cors_unsafe_header_names(
    names: Span<'_, Span<'_, u8>>,
    values: Span<'_, Span<'_, u8>>,
    ctx: *mut c_void,
    on_name: OnBytes,
) {
    abort_on_panic(|| {
        assert_eq!(names.as_slice().len(), values.as_slice().len());
        let headers = names
            .as_slice()
            .iter()
            .zip(values.as_slice())
            .map(|(name, value)| (name.as_slice(), value.as_slice()));
        for name in &get_cors_unsafe_header_names(headers) {
            // SAFETY: The caller passes a callback for `ctx`.
            unsafe { on_name(ctx, Span::new(name)) };
        }
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn fetch_is_cors_safelisted_response_header_name(
    header_name: Span<'_, u8>,
    list: Span<'_, Span<'_, u8>>,
) -> bool {
    abort_on_panic(|| {
        is_cors_safelisted_response_header_name(
            header_name.as_slice(),
            list.as_slice().iter().map(|name| name.as_slice()),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cors_safelisted_request_headers() {
        assert!(is_cors_safelisted_request_header(b"Accept", b"text/html"));
        assert!(!is_cors_safelisted_request_header(b"Accept", b"text/html\""));
        assert!(is_cors_safelisted_request_header(
            b"Content-Type",
            b"text/plain;charset=utf-8"
        ));
        assert!(!is_cors_safelisted_request_header(b"Content-Type", b"application/json"));
        assert!(is_cors_safelisted_request_header(b"Range", b"bytes=0-"));
        assert!(!is_cors_safelisted_request_header(b"Range", b"bytes=-500"));
        assert!(!is_cors_safelisted_request_header(b"X-Custom", b"value"));
        assert!(!is_cors_safelisted_request_header(b"Accept", &[b'a'; 129]));
    }

    #[test]
    fn cors_unsafe_header_names() {
        let value = [b'a'; 128];
        let headers: Vec<(&[u8], &[u8])> = (0..9).map(|_| (b"Accept".as_slice(), value.as_slice())).collect();
        assert!(get_cors_unsafe_header_names(headers.iter().copied().take(8)).is_empty());
        assert_eq!(get_cors_unsafe_header_names(headers), vec![b"accept".to_vec()]);
        assert_eq!(
            get_cors_unsafe_header_names([(b"X-B".as_slice(), b"".as_slice()), (b"x-a", b""), (b"X-b", b"")]),
            vec![b"x-a".to_vec(), b"x-b".to_vec()]
        );
    }

    #[test]
    fn cors_safelisted_response_header_names() {
        assert!(is_cors_safelisted_response_header_name(b"content-type", []));
        assert!(is_cors_safelisted_response_header_name(b"x-foo", [b"X-Foo".as_slice()]));
        assert!(!is_cors_safelisted_response_header_name(
            b"set-cookie",
            [b"Set-Cookie".as_slice()]
        ));
    }
}
