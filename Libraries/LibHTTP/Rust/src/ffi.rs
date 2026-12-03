/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The C ABI through which LibHTTP's C++ reaches the crate. C++ lends its byte strings and header lists to the crate
//! as spans, and the crate lends what it makes back to a callback the same way.

use core::ffi::c_void;

use ak::Span;

use crate::cache::{
    CacheDigest, CacheLifetimeStatus, CacheMode, cache_entry_file_name, cache_lifetime_status, calculate_age,
    calculate_freshness_lifetime, calculate_stale_while_revalidate_lifetime, can_freshen_stored_response,
    compute_current_time_offset_for_testing, compute_maximum_disk_cache_entry_size, compute_maximum_disk_cache_size,
    contains_cache_control_directive, create_cache_key, create_vary_key, extract_cache_control_directive,
    extract_cache_control_duration_directive, has_preconditions, is_cacheable_request, is_cacheable_response,
    is_header_exempted_from_storage, normalize_request_vary_header_values, remove_connection_specific_fields,
    request_permits_stale_responses, update_header_fields, vary_field_names,
};
use crate::cookie::{
    CookieToValidate, ParsedCookie, SameSite, cookie_contains_invalid_control_character, default_path, domain_matches,
    expiry_time_from_max_age_attribute, parse_cookie, parse_cookie_date, path_matches,
};
use crate::header::Header;
use crate::header::{
    convert_header_names_to_a_sorted_lowercase_set, extract_header_values, get_decode_and_split_header_value,
    get_decode_and_split_link_header_value, is_forbidden_request_header, is_forbidden_response_header_name,
    parse_single_range_header_value,
};
use crate::header_list::{ExtractedHeaderListValues, ExtractedLength, HeaderList, HeaderListView};
use crate::http::{is_header_name, is_header_value, normalize_header_value};
use crate::rust_panic::abort_on_panic;
use crate::time::{Duration, UnixDateTime};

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

/// The string that C++ lends, unless it is not UTF-8. An AK string may hold lone surrogates, which UTF-8 has no
/// encoding for, so a string that C++ validated may still not be UTF-8.
fn str_from_span(span: Span<'_, u8>) -> Option<&str> {
    std::str::from_utf8(span.as_slice()).ok()
}

/// The string of bytes that C++ does not promise to be UTF-8, with what is not UTF-8 replaced.
fn lossy_str_from_span(span: Span<'_, u8>) -> std::borrow::Cow<'_, str> {
    String::from_utf8_lossy(span.as_slice())
}

/// A time as the seconds and nanoseconds of its offset from the Unix epoch, or no time.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct FfiOptionalUnixDateTime {
    pub has_value: bool,
    pub seconds: i64,
    pub nanoseconds: u32,
}

impl From<Option<UnixDateTime>> for FfiOptionalUnixDateTime {
    fn from(time: Option<UnixDateTime>) -> Self {
        Self {
            has_value: time.is_some(),
            seconds: time.map_or(0, UnixDateTime::seconds_since_epoch),
            nanoseconds: time.map_or(0, UnixDateTime::nanoseconds_within_second),
        }
    }
}

/// A parsed cookie whose strings, which are UTF-8, its lender keeps alive.
#[repr(C)]
pub struct FfiParsedCookie<'a> {
    pub name: Span<'a, u8>,
    pub value: Span<'a, u8>,
    pub same_site_attribute: SameSite,
    pub expiry_time_from_expires_attribute: FfiOptionalUnixDateTime,
    pub expiry_time_from_max_age_attribute: FfiOptionalUnixDateTime,
    pub has_domain: bool,
    pub domain: Span<'a, u8>,
    pub has_path: bool,
    pub path: Span<'a, u8>,
    pub secure_attribute_present: bool,
    pub http_only_attribute_present: bool,
}

/// The fields of a stored cookie that say whether it may be set. Its strings are AK strings, which are UTF-8 but for
/// the lone surrogates that they may hold.
#[repr(C)]
pub struct FfiCookieToValidate<'a> {
    pub name: Span<'a, u8>,
    pub value: Span<'a, u8>,
    pub same_site: SameSite,
    pub expiry_time_seconds: i64,
    pub expiry_time_nanoseconds: u32,
    pub domain: Span<'a, u8>,
    pub path: Span<'a, u8>,
    pub secure: bool,
    pub http_only: bool,
    pub host_only: bool,
    pub persistent: bool,
}

type OnParsedCookie = unsafe extern "C" fn(ctx: *mut c_void, cookie: *const FfiParsedCookie<'_>);

/// # Safety
///
/// `on_cookie` must be safe to call with `ctx`.
unsafe fn lend_parsed_cookie(cookie: &ParsedCookie, ctx: *mut c_void, on_cookie: OnParsedCookie) {
    fn optional_string(string: Option<&str>) -> Span<'_, u8> {
        Span::new(string.unwrap_or_default().as_bytes())
    }
    let ffi_cookie = FfiParsedCookie {
        name: Span::new(cookie.name.as_bytes()),
        value: Span::new(cookie.value.as_bytes()),
        same_site_attribute: cookie.same_site_attribute,
        expiry_time_from_expires_attribute: cookie.expiry_time_from_expires_attribute.into(),
        expiry_time_from_max_age_attribute: cookie.expiry_time_from_max_age_attribute.into(),
        has_domain: cookie.domain.is_some(),
        domain: optional_string(cookie.domain.as_deref()),
        has_path: cookie.path.is_some(),
        path: optional_string(cookie.path.as_deref()),
        secure_attribute_present: cookie.secure_attribute_present,
        http_only_attribute_present: cookie.http_only_attribute_present,
    };
    // SAFETY: The caller passes a callback for `ctx`, and the cookie outlives the call.
    unsafe { on_cookie(ctx, &raw const ffi_cookie) };
}

#[unsafe(no_mangle)]
pub extern "C" fn http_cookie_contains_invalid_control_character(cookie_string: Span<'_, u8>) -> bool {
    abort_on_panic(|| cookie_contains_invalid_control_character(&lossy_str_from_span(cookie_string)))
}

/// Parses a set-cookie-string received for a request whose URL has the path `uri_path`, and calls `on_cookie` with the
/// cookie if that succeeds. Returns whether it succeeded.
///
/// # Safety
///
/// `on_cookie` must be safe to call with `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn http_parse_cookie(
    uri_path: Span<'_, u8>,
    cookie_string: Span<'_, u8>,
    ctx: *mut c_void,
    on_cookie: OnParsedCookie,
) -> bool {
    abort_on_panic(|| {
        // NB: A set-cookie-string that is not UTF-8 is ignored, as one that does not parse is.
        let (Some(uri_path), Some(cookie_string)) = (str_from_span(uri_path), str_from_span(cookie_string)) else {
            return false;
        };
        let Some(cookie) = parse_cookie(uri_path, cookie_string) else {
            return false;
        };
        // SAFETY: The caller passes a callback for `ctx`.
        unsafe { lend_parsed_cookie(&cookie, ctx, on_cookie) };
        true
    })
}

/// Calls `on_cookie` with the cookie as parsing a set-cookie-string for it would give it, or `on_error` with why the
/// cookie may not be set. The error is a string that lives as long as the process.
///
/// # Safety
///
/// `cookie` must be valid for the call, and `on_cookie` and `on_error` must be safe to call with `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn http_parsed_cookie_from_cookie(
    cookie: *const FfiCookieToValidate<'_>,
    ctx: *mut c_void,
    on_cookie: OnParsedCookie,
    on_error: OnBytes,
) {
    abort_on_panic(|| {
        // SAFETY: The caller lends a cookie for the call.
        let cookie = unsafe { &*cookie };
        let (Some(name), Some(value), Some(domain), Some(path)) = (
            str_from_span(cookie.name),
            str_from_span(cookie.value),
            str_from_span(cookie.domain),
            str_from_span(cookie.path),
        ) else {
            // SAFETY: The caller passes a callback for `ctx`.
            unsafe { on_error(ctx, Span::new("Cookie strings must be valid UTF-8".as_bytes())) };
            return;
        };
        let cookie = CookieToValidate {
            name,
            value,
            same_site: cookie.same_site,
            expiry_time: UnixDateTime::from_parts(cookie.expiry_time_seconds, cookie.expiry_time_nanoseconds),
            domain,
            path,
            secure: cookie.secure,
            http_only: cookie.http_only,
            host_only: cookie.host_only,
            persistent: cookie.persistent,
        };
        match ParsedCookie::from_cookie(&cookie) {
            // SAFETY: The caller passes a callback for `ctx`.
            Ok(parsed_cookie) => unsafe { lend_parsed_cookie(&parsed_cookie, ctx, on_cookie) },
            // SAFETY: The caller passes a callback for `ctx`.
            Err(error) => unsafe { on_error(ctx, Span::new(error.as_bytes())) },
        }
    });
}

/// The expiry time that a Max-Age attribute with the value gives a cookie, or no time if the attribute is ignored.
#[unsafe(no_mangle)]
pub extern "C" fn http_cookie_expiry_time_from_max_age_attribute(
    attribute_value: Span<'_, u8>,
) -> FfiOptionalUnixDateTime {
    // NB: A value that is not UTF-8 is not a number, so the attribute is ignored.
    abort_on_panic(|| {
        str_from_span(attribute_value)
            .and_then(expiry_time_from_max_age_attribute)
            .into()
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn http_parse_cookie_date(date_string: Span<'_, u8>) -> FfiOptionalUnixDateTime {
    abort_on_panic(|| parse_cookie_date(&lossy_str_from_span(date_string)).into())
}

#[unsafe(no_mangle)]
pub extern "C" fn http_same_site_from_string(same_site_mode: Span<'_, u8>) -> SameSite {
    abort_on_panic(|| {
        // NB: A string that is not UTF-8 matches no mode.
        str_from_span(same_site_mode).map_or(SameSite::Default, SameSite::from_string)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn http_cookie_domain_matches(string: Span<'_, u8>, domain_string: Span<'_, u8>) -> bool {
    abort_on_panic(|| domain_matches(&lossy_str_from_span(string), &lossy_str_from_span(domain_string)))
}

#[unsafe(no_mangle)]
pub extern "C" fn http_cookie_path_matches(request_path: Span<'_, u8>, cookie_path: Span<'_, u8>) -> bool {
    abort_on_panic(|| path_matches(&lossy_str_from_span(request_path), &lossy_str_from_span(cookie_path)))
}

/// Returns the length of the start of `uri_path` that is its default path, or zero if the default path is "/".
#[unsafe(no_mangle)]
pub extern "C" fn http_cookie_default_path_length(uri_path: Span<'_, u8>) -> usize {
    // NB: The path of a URL is ASCII, so one that is not UTF-8 is no path, and its default path is "/".
    abort_on_panic(|| match str_from_span(uri_path).map(default_path) {
        None | Some("/") => 0,
        Some(path) => path.len(),
    })
}

/// A span of time as its whole seconds, rounded down, and the nanoseconds past them.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct FfiDuration {
    pub seconds: i64,
    pub nanoseconds: u32,
}

impl From<Duration> for FfiDuration {
    fn from(duration: Duration) -> Self {
        Self {
            seconds: duration.to_floored_seconds(),
            nanoseconds: duration.nanoseconds_within_second(),
        }
    }
}

impl From<FfiDuration> for Duration {
    fn from(duration: FfiDuration) -> Self {
        Duration::from_parts(duration.seconds, duration.nanoseconds)
    }
}

impl From<FfiDuration> for UnixDateTime {
    fn from(offset: FfiDuration) -> Self {
        UnixDateTime::from_parts(offset.seconds, offset.nanoseconds)
    }
}

#[repr(C)]
pub struct FfiOptionalDuration {
    pub has_value: bool,
    pub duration: FfiDuration,
}

impl From<Option<Duration>> for FfiOptionalDuration {
    fn from(duration: Option<Duration>) -> Self {
        Self {
            has_value: duration.is_some(),
            duration: duration.unwrap_or(Duration::ZERO).into(),
        }
    }
}

impl From<FfiOptionalDuration> for Option<Duration> {
    fn from(duration: FfiOptionalDuration) -> Self {
        duration.has_value.then(|| duration.duration.into())
    }
}

/// A part of a byte string that the caller lent, or nothing.
#[repr(C)]
pub struct FfiOptionalSubrange {
    pub has_value: bool,
    pub subrange: FfiSubrange,
}

#[repr(C)]
pub struct FfiCacheDigest {
    pub bytes: [u8; 32],
}

#[repr(u8)]
pub enum FfiCacheLifetimeStatus {
    Fresh,
    Expired,
    MustRevalidate,
    StaleWhileRevalidate,
}

/// Calls `on_header` with each header of the list.
///
/// # Safety
///
/// `on_header` must be safe to call with `ctx`.
unsafe fn lend_headers(headers: &HeaderList, ctx: *mut c_void, on_header: OnHeader) {
    for header in headers.headers() {
        // SAFETY: The caller passes a callback for `ctx`.
        unsafe { on_header(ctx, Span::new(&header.name), Span::new(&header.value)) };
    }
}

/// Calls `on_value` with each of the byte strings, if there are any. Returns whether there are.
///
/// # Safety
///
/// `on_value` must be safe to call with `ctx`.
unsafe fn lend_optional_byte_strings(values: Option<&[Vec<u8>]>, ctx: *mut c_void, on_value: OnBytes) -> bool {
    for value in values.into_iter().flatten() {
        // SAFETY: The caller passes a callback for `ctx`.
        unsafe { on_value(ctx, Span::new(value)) };
    }
    values.is_some()
}

#[unsafe(no_mangle)]
pub extern "C" fn http_compute_maximum_disk_cache_size(free_bytes: u64, limit_maximum_disk_cache_size: u64) -> i64 {
    abort_on_panic(|| compute_maximum_disk_cache_size(free_bytes, limit_maximum_disk_cache_size))
}

#[unsafe(no_mangle)]
pub extern "C" fn http_compute_maximum_disk_cache_entry_size(maximum_disk_cache_size: i64) -> i64 {
    abort_on_panic(|| compute_maximum_disk_cache_entry_size(maximum_disk_cache_size))
}

#[unsafe(no_mangle)]
pub extern "C" fn http_create_cache_key(
    partition: Span<'_, u16>,
    url: Span<'_, u8>,
    method: Span<'_, u8>,
) -> FfiCacheDigest {
    abort_on_panic(|| FfiCacheDigest {
        bytes: create_cache_key(partition.as_slice(), url.as_slice(), method.as_slice()).bytes,
    })
}

/// Calls `on_name` with each request field name that the response varies on, unless no request can be matched against
/// the response. Returns whether one can.
///
/// # Safety
///
/// `on_name` must be safe to call with `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn http_vary_field_names(
    response_headers: Span<'_, FfiHeader<'_>>,
    ctx: *mut c_void,
    on_name: OnBytes,
) -> bool {
    abort_on_panic(|| {
        let field_names = vary_field_names(response_headers.as_slice());
        // SAFETY: The caller passes a callback for `ctx`.
        unsafe { lend_optional_byte_strings(field_names.as_deref(), ctx, on_name) }
    })
}

/// Writes the key of the variant that the request selects to `vary_key`, unless the response cannot be matched.
/// Returns whether it can.
#[unsafe(no_mangle)]
pub extern "C" fn http_create_vary_key(
    request_headers: Span<'_, FfiHeader<'_>>,
    response_headers: Span<'_, FfiHeader<'_>>,
    vary_key: &mut FfiCacheDigest,
) -> bool {
    abort_on_panic(|| {
        let Some(key) = create_vary_key(request_headers.as_slice(), response_headers.as_slice()) else {
            return false;
        };
        vary_key.bytes = key.bytes;
        true
    })
}

/// Calls `on_name` with the name of the file that holds the cache entry of the keys.
///
/// # Safety
///
/// `on_name` must be safe to call with `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn http_cache_entry_file_name(
    cache_key: &FfiCacheDigest,
    vary_key: &FfiCacheDigest,
    ctx: *mut c_void,
    on_name: OnBytes,
) {
    abort_on_panic(|| {
        let name = cache_entry_file_name(
            &CacheDigest { bytes: cache_key.bytes },
            &CacheDigest { bytes: vary_key.bytes },
        );
        // SAFETY: The caller passes a callback for `ctx`.
        unsafe { on_name(ctx, Span::new(name.as_bytes())) };
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn http_is_cacheable_request(method: Span<'_, u8>, request_headers: Span<'_, FfiHeader<'_>>) -> bool {
    abort_on_panic(|| is_cacheable_request(method.as_slice(), request_headers.as_slice()))
}

#[unsafe(no_mangle)]
pub extern "C" fn http_has_preconditions(request_headers: Span<'_, FfiHeader<'_>>) -> bool {
    abort_on_panic(|| has_preconditions(request_headers.as_slice()))
}

/// `cache_mode` is the value of an HTTP::CacheMode, which may have come from another process unchecked.
#[unsafe(no_mangle)]
pub extern "C" fn http_request_permits_stale_responses(
    cache_mode: u8,
    request_headers: Span<'_, FfiHeader<'_>>,
) -> bool {
    abort_on_panic(|| request_permits_stale_responses(CacheMode::from_u8(cache_mode), request_headers.as_slice()))
}

#[unsafe(no_mangle)]
pub extern "C" fn http_is_cacheable_response(status_code: u32, headers: Span<'_, FfiHeader<'_>>) -> bool {
    abort_on_panic(|| is_cacheable_response(status_code, headers.as_slice()))
}

#[unsafe(no_mangle)]
pub extern "C" fn http_is_header_exempted_from_storage(name: Span<'_, u8>) -> bool {
    abort_on_panic(|| is_header_exempted_from_storage(name.as_slice()))
}

/// Calls `on_header` with each header that is not specific to the connection.
///
/// # Safety
///
/// `on_header` must be safe to call with `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn http_remove_connection_specific_fields(
    headers: Span<'_, FfiHeader<'_>>,
    ctx: *mut c_void,
    on_header: OnHeader,
) {
    abort_on_panic(|| {
        let headers = remove_connection_specific_fields(headers.as_slice());
        // SAFETY: The caller passes a callback for `ctx`.
        unsafe { lend_headers(&headers, ctx, on_header) };
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn http_calculate_freshness_lifetime(
    status_code: u32,
    headers: Span<'_, FfiHeader<'_>>,
    current_time_offset_for_testing: FfiDuration,
) -> FfiDuration {
    abort_on_panic(|| {
        calculate_freshness_lifetime(status_code, headers.as_slice(), current_time_offset_for_testing.into()).into()
    })
}

/// Returns the age of a response, given the offsets of the times of its request and response from the Unix epoch.
#[unsafe(no_mangle)]
pub extern "C" fn http_calculate_age(
    headers: Span<'_, FfiHeader<'_>>,
    request_time: FfiDuration,
    response_time: FfiDuration,
    current_time_offset_for_testing: FfiDuration,
) -> FfiDuration {
    abort_on_panic(|| {
        calculate_age(
            headers.as_slice(),
            request_time.into(),
            response_time.into(),
            current_time_offset_for_testing.into(),
        )
        .into()
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn http_calculate_stale_while_revalidate_lifetime(
    headers: Span<'_, FfiHeader<'_>>,
    freshness_lifetime: FfiDuration,
) -> FfiDuration {
    abort_on_panic(|| calculate_stale_while_revalidate_lifetime(headers.as_slice(), freshness_lifetime.into()).into())
}

#[unsafe(no_mangle)]
pub extern "C" fn http_cache_lifetime_status(
    request_headers: Span<'_, FfiHeader<'_>>,
    response_headers: Span<'_, FfiHeader<'_>>,
    freshness_lifetime: FfiDuration,
    current_age: FfiDuration,
) -> FfiCacheLifetimeStatus {
    abort_on_panic(|| {
        match cache_lifetime_status(
            request_headers.as_slice(),
            response_headers.as_slice(),
            freshness_lifetime.into(),
            current_age.into(),
        ) {
            CacheLifetimeStatus::Fresh => FfiCacheLifetimeStatus::Fresh,
            CacheLifetimeStatus::Expired => FfiCacheLifetimeStatus::Expired,
            CacheLifetimeStatus::MustRevalidate => FfiCacheLifetimeStatus::MustRevalidate,
            CacheLifetimeStatus::StaleWhileRevalidate => FfiCacheLifetimeStatus::StaleWhileRevalidate,
        }
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn http_can_freshen_stored_response(
    stored_headers: Span<'_, FfiHeader<'_>>,
    not_modified_headers: Span<'_, FfiHeader<'_>>,
) -> bool {
    abort_on_panic(|| can_freshen_stored_response(stored_headers.as_slice(), not_modified_headers.as_slice()))
}

/// Calls `on_header` with each header of the stored headers as the received headers update them.
///
/// # Safety
///
/// `on_header` must be safe to call with `ctx`, and must not change the headers that were lent.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn http_update_header_fields(
    stored_headers: Span<'_, FfiHeader<'_>>,
    received_updated_headers: Span<'_, FfiHeader<'_>>,
    ctx: *mut c_void,
    on_header: OnHeader,
) {
    abort_on_panic(|| {
        let mut headers: HeaderList = stored_headers
            .as_slice()
            .header_pairs()
            .map(|(name, value)| Header::new(name, value))
            .collect::<Vec<_>>()
            .into();
        update_header_fields(&mut headers, received_updated_headers.as_slice());
        // SAFETY: The caller passes a callback for `ctx`.
        unsafe { lend_headers(&headers, ctx, on_header) };
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn http_contains_cache_control_directive(cache_control: Span<'_, u8>, directive: Span<'_, u8>) -> bool {
    abort_on_panic(|| contains_cache_control_directive(cache_control.as_slice(), directive.as_slice()))
}

/// Returns the part of `cache_control` that is the argument of the directive, if it has the directive.
#[unsafe(no_mangle)]
pub extern "C" fn http_extract_cache_control_directive(
    cache_control: Span<'_, u8>,
    directive: Span<'_, u8>,
) -> FfiOptionalSubrange {
    abort_on_panic(|| {
        let cache_control = cache_control.as_slice();
        let value = extract_cache_control_directive(cache_control, directive.as_slice());
        FfiOptionalSubrange {
            has_value: value.is_some(),
            subrange: match value {
                // NB: An empty argument is no particular part of the value.
                Some(value) if !value.is_empty() => FfiSubrange {
                    offset: value.as_ptr().addr() - cache_control.as_ptr().addr(),
                    length: value.len(),
                },
                _ => FfiSubrange { offset: 0, length: 0 },
            },
        }
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn http_extract_cache_control_duration_directive(
    cache_control: Span<'_, u8>,
    directive: Span<'_, u8>,
    valueless_fallback: FfiOptionalDuration,
) -> FfiOptionalDuration {
    abort_on_panic(|| {
        extract_cache_control_duration_directive(
            cache_control.as_slice(),
            directive.as_slice(),
            valueless_fallback.into(),
        )
        .into()
    })
}

/// Calls `on_value` with each normalized value of the request header, if the request has the header. Returns whether
/// it does.
///
/// # Safety
///
/// `on_value` must be safe to call with `ctx`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn http_normalize_request_vary_header_values(
    header: Span<'_, u8>,
    request_headers: Span<'_, FfiHeader<'_>>,
    ctx: *mut c_void,
    on_value: OnBytes,
) -> bool {
    abort_on_panic(|| {
        let values = normalize_request_vary_header_values(header.as_slice(), request_headers.as_slice());
        // SAFETY: The caller passes a callback for `ctx`.
        unsafe { lend_optional_byte_strings(values.as_deref(), ctx, on_value) }
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn http_compute_current_time_offset_for_testing(
    is_testing_cache: bool,
    request_headers: Span<'_, FfiHeader<'_>>,
) -> FfiDuration {
    abort_on_panic(|| compute_current_time_offset_for_testing(is_testing_cache, request_headers.as_slice()).into())
}
