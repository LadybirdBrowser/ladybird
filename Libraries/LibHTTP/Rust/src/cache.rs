/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What an HTTP cache has to decide about requests and responses, as RFC 9111 has it.

use ak::parse_ascii_digits;

use crate::header::{Header, is_one_of_ignoring_ascii_case};
use crate::header_list::{HeaderList, HeaderListView};
use crate::http::normalize_header_value;
use ak::time::{Duration, UnixDateTime, days_since_epoch};

pub const TEST_CACHE_ENABLED_HEADER: &str = "X-Ladybird-Enable-Disk-Cache";
pub const TEST_CACHE_STATUS_HEADER: &str = "X-Ladybird-Disk-Cache-Status";
pub const TEST_CACHE_REVALIDATION_STATUS_HEADER: &str = "X-Ladybird-Revalidation-Status";
pub const TEST_CACHE_REQUEST_TIME_OFFSET: &str = "X-Ladybird-Request-Time-Offset";

const KIB: u64 = 1024;
const MIB: u64 = 1024 * KIB;
const GIB: u64 = 1024 * MIB;

pub const DEFAULT_MAXIMUM_DISK_CACHE_SIZE: u64 = 5 * GIB;

pub const MAXIMUM_VARY_FIELD_COUNT: usize = 32;
pub const MAXIMUM_CACHE_ENTRY_VARIANT_COUNT: usize = 16;

#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CacheMode {
    /// The cache is searched for a matching response. The cache is updated with the server's response.
    #[default]
    Default,

    /// The cache is not searched for a matching response. The cache is not updated with the server's response.
    NoStore,

    /// The cache is not searched for a matching response. The cache is updated with the server's response.
    Reload,

    /// The cache is searched for a matching response, but must always revalidate. The cache is updated with the
    /// server's response.
    NoCache,

    /// The cache is searched for a matching fresh or stale response. The cache is updated with the server's response.
    ForceCache,

    /// The cache is searched for a matching fresh or stale response. A cache miss results in a network error.
    OnlyIfCached,
}

impl CacheMode {
    /// The cache mode of the value, or the default one if no cache mode has it.
    pub fn from_u8(value: u8) -> Self {
        match value {
            1 => Self::NoStore,
            2 => Self::Reload,
            3 => Self::NoCache,
            4 => Self::ForceCache,
            5 => Self::OnlyIfCached,
            _ => Self::Default,
        }
    }

    pub fn permits_stale_responses(self) -> bool {
        matches!(self, Self::ForceCache | Self::OnlyIfCached)
    }
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CacheLifetimeStatus {
    Fresh,
    Expired,
    MustRevalidate,
    StaleWhileRevalidate,
}

fn trim_http_whitespace(bytes: &[u8]) -> &[u8] {
    normalize_header_value(bytes)
}

// https://httpwg.org/specs/rfc9111.html#delta-seconds
fn parse_delta_seconds(value: &[u8]) -> Option<Duration> {
    // delta-seconds = 1*DIGIT
    if value.is_empty() || !value.iter().all(u8::is_ascii_digit) {
        return None;
    }

    // If a cache receives a delta-seconds value greater than the greatest integer it can represent, or if any of its
    // subsequent calculations overflows, the cache MUST consider the value to be 2147483648 (2^31) or the greatest
    // positive integer it can conveniently represent.
    const MAXIMUM_DELTA_SECONDS: i64 = 2_147_483_648;
    let seconds = parse_ascii_digits::<u64>(value, 10)
        .and_then(|seconds| i64::try_from(seconds).ok())
        .map_or(MAXIMUM_DELTA_SECONDS, |seconds| seconds.min(MAXIMUM_DELTA_SECONDS));
    Some(Duration::from_seconds(seconds))
}

// https://httpwg.org/specs/rfc9110.html#field.date
pub fn parse_http_date(date: &[u8]) -> Option<UnixDateTime> {
    const SHORT_DAY_NAMES: [&[u8]; 7] = [b"Sun", b"Mon", b"Tue", b"Wed", b"Thu", b"Fri", b"Sat"];
    const SHORT_MONTH_NAMES: [&[u8]; 12] = [
        b"Jan", b"Feb", b"Mar", b"Apr", b"May", b"Jun", b"Jul", b"Aug", b"Sep", b"Oct", b"Nov", b"Dec",
    ];

    fn consume_name(date: &mut &[u8], names: &[&[u8]]) -> Option<i64> {
        let (name, rest) = date.split_at_checked(3)?;
        let index = names
            .iter()
            .position(|candidate| name.eq_ignore_ascii_case(candidate))?;
        *date = rest;
        i64::try_from(index).ok()
    }

    fn consume_literal(date: &mut &[u8], literal: &[u8]) -> Option<()> {
        *date = date.strip_prefix(literal)?;
        Some(())
    }

    // NB: A number may have a sign and any number of digits, and one that is out of the range of its field carries
    //     over into the next field, as with timegm().
    fn consume_number(date: &mut &[u8]) -> Option<i64> {
        let (is_negative, rest) = match date.split_first() {
            Some((b'-', rest)) => (true, rest),
            Some((b'+', rest)) => (false, rest),
            _ => (false, *date),
        };
        let digit_count = rest
            .iter()
            .position(|byte| !byte.is_ascii_digit())
            .unwrap_or(rest.len());
        let (digits, rest) = rest.split_at(digit_count);
        let number =
            i64::from(parse_ascii_digits::<u32>(digits, 10).filter(|&number| number <= i32::MAX.unsigned_abs())?);
        *date = rest;
        Some(if is_negative { -number } else { number })
    }

    // <day-name>, <day> <month> <year> <hour>:<minute>:<second> GMT
    let mut date = date;
    consume_name(&mut date, &SHORT_DAY_NAMES)?;
    consume_literal(&mut date, b", ")?;
    let day = consume_number(&mut date)?;
    consume_literal(&mut date, b" ")?;
    let month = consume_name(&mut date, &SHORT_MONTH_NAMES)?;
    consume_literal(&mut date, b" ")?;
    let year = consume_number(&mut date)?;
    consume_literal(&mut date, b" ")?;
    let hour = consume_number(&mut date)?;
    consume_literal(&mut date, b":")?;
    let minute = consume_number(&mut date)?;
    consume_literal(&mut date, b":")?;
    let second = consume_number(&mut date)?;
    if date != b" GMT" {
        return None;
    }

    let month = u32::try_from(month).ok()? + 1;
    let seconds = days_since_epoch(year, month, day) * 86_400 + hour * 3600 + minute * 60 + second;

    // NB: This is what timegm() returns for a time it cannot represent.
    if seconds == -1 {
        return None;
    }
    Some(UnixDateTime::from_seconds_since_epoch(seconds))
}

pub fn compute_maximum_disk_cache_size(free_bytes: u64, limit_maximum_disk_cache_size: u64) -> i64 {
    let cache_size = if free_bytes <= 100 * MIB {
        free_bytes * 8 / 10 // Up to 80 MiB
    } else if free_bytes <= 800 * MIB {
        free_bytes * 6 / 10 // Up to 480 MiB
    } else if free_bytes <= 2 * GIB {
        free_bytes * 4 / 10 // Up to 820 MiB
    } else if free_bytes <= 10 * GIB {
        free_bytes * 2 / 10 // Up to 2 GiB
    } else {
        limit_maximum_disk_cache_size
    };

    // The index accounts for sizes in SQLite's signed integer domain, so the limit lives there too.
    i64::try_from(cache_size.min(limit_maximum_disk_cache_size)).unwrap_or(i64::MAX)
}

pub fn compute_maximum_disk_cache_entry_size(maximum_disk_cache_size: i64) -> i64 {
    const MAXIMUM_DISK_CACHE_ENTRY_SIZE: i64 = 256 * 1024 * 1024;

    (maximum_disk_cache_size / 8).min(MAXIMUM_DISK_CACHE_ENTRY_SIZE)
}

/// A SHA-256 digest. It is not truncated, so that pages cannot construct colliding requests.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct CacheDigest {
    pub bytes: [u8; 32],
}

#[cfg(any(feature = "disk-cache-keys", test))]
mod keys {
    use std::path::{Path, PathBuf};

    use libcrypto_rust::{ShaHashKind, sha_digest};

    use super::{CacheDigest, normalize_request_vary_header_values, vary_field_names};
    use crate::header_list::HeaderListView;

    /// What a SHA-256 digest is taken of.
    #[derive(Default)]
    struct Hasher {
        input: Vec<u8>,
    }

    impl Hasher {
        fn update(&mut self, bytes: &[u8]) {
            self.input.extend_from_slice(bytes);
        }

        fn update_with_count(&mut self, count: usize) {
            self.update(&(count as u64).to_ne_bytes());
        }

        // Length prefixes prevent distinct fields from hashing the same byte sequence.
        fn update_with_length(&mut self, bytes: &[u8]) {
            self.update_with_count(bytes.len());
            self.update(bytes);
        }

        fn finish(self) -> [u8; 32] {
            sha_digest(ShaHashKind::Sha256, &self.input)
                .expect("OpenSSL has SHA-256")
                .try_into()
                .expect("a SHA-256 digest is 32 bytes")
        }
    }

    /// The key of the responses to requests with the method for the URL, which is serialized without its fragment, in
    /// a cache partition.
    pub fn create_cache_key(partition: &[u16], url: &[u8], method: &[u8]) -> CacheDigest {
        let mut hasher = Hasher::default();

        // NB: Hash the code units rather than the string's storage, so the same text always gives the same key.
        hasher.update_with_count(partition.len());
        for code_unit in partition {
            hasher.update(&code_unit.to_le_bytes());
        }
        hasher.update_with_length(url);
        hasher.update_with_length(method);

        CacheDigest { bytes: hasher.finish() }
    }

    /// The key of the variant of a response that the request selects, or nothing if the response cannot be matched.
    pub fn create_vary_key(
        request_headers: &(impl HeaderListView + ?Sized),
        response_headers: &(impl HeaderListView + ?Sized),
    ) -> Option<CacheDigest> {
        let field_names = vary_field_names(response_headers)?;
        if field_names.is_empty() {
            return Some(CacheDigest::default());
        }

        let mut hasher = Hasher::default();

        for field_name in &field_names {
            hasher.update_with_length(field_name);

            // If (after any normalization that might take place) a header field is absent from a request, it can only
            // match another request if it is also absent there.
            //
            // NB: Offset present-field counts to distinguish absent and empty fields.
            let values = normalize_request_vary_header_values(field_name, request_headers);

            // AD-HOC: RequestServer adds stored credentials after cache lookup, so a request without an `Authorization`
            //         header cannot be matched against a response that varies on it.
            if values.is_none() && field_name == b"authorization" {
                return None;
            }

            hasher.update_with_count(values.as_ref().map_or(0, |values| values.len() + 1));

            for value in values.iter().flatten() {
                hasher.update_with_length(value);
            }
        }

        Some(CacheDigest { bytes: hasher.finish() })
    }

    /// The name of the file that holds the cache entry of the keys.
    pub fn cache_entry_file_name(cache_key: &CacheDigest, vary_key: &CacheDigest) -> String {
        let mut hasher = Hasher::default();
        hasher.update(&cache_key.bytes);
        hasher.update(&vary_key.bytes);

        hasher.finish()[..16].iter().map(|byte| format!("{byte:02x}")).collect()
    }

    pub fn path_for_cache_entry(cache_directory: &Path, cache_key: &CacheDigest, vary_key: &CacheDigest) -> PathBuf {
        cache_directory.join(cache_entry_file_name(cache_key, vary_key))
    }
}

#[cfg(any(feature = "disk-cache-keys", test))]
pub use keys::{cache_entry_file_name, create_cache_key, create_vary_key, path_for_cache_entry};

/// Calls `callback` with each member of the Vary headers, until it returns false.
pub fn for_each_vary_header<'a>(
    headers: &'a (impl HeaderListView + ?Sized),
    mut callback: impl FnMut(&'a [u8]) -> bool,
) {
    for value in headers.values_of(b"Vary") {
        for header in value.split(|&byte| byte == b',').filter(|header| !header.is_empty()) {
            if !callback(normalize_header_value(header)) {
                return;
            }
        }
    }
}

// https://httpwg.org/specs/rfc9111.html#caching.negotiated.responses
/// The names of the request fields that the response varies on, lowercase and sorted, or nothing if no request can be
/// matched against the response.
pub fn vary_field_names(response_headers: &(impl HeaderListView + ?Sized)) -> Option<Vec<Vec<u8>>> {
    let mut field_names: Vec<Vec<u8>> = Vec::new();
    let mut is_matchable = true;

    for_each_vary_header(response_headers, |header| {
        // A stored response with a Vary header field value containing a member "*" always fails to match.
        // AD-HOC: RequestServer adds cookies after cache lookup, so we cannot match Vary: Cookie.
        if header == b"*" || header.eq_ignore_ascii_case(b"Cookie") {
            is_matchable = false;
            return false;
        }

        if header.is_empty() {
            return true;
        }

        let field_name = header.to_ascii_lowercase();
        if field_names.contains(&field_name) {
            return true;
        }

        // AD-HOC: Bound the cost of matching variants against nominated fields.
        if field_names.len() == MAXIMUM_VARY_FIELD_COUNT {
            is_matchable = false;
            return false;
        }

        field_names.push(field_name);
        true
    });

    if !is_matchable {
        return None;
    }

    field_names.sort();
    Some(field_names)
}

// https://httpwg.org/specs/rfc9111.html#response.cacheability
pub fn is_cacheable_request(method: &[u8], request_headers: &(impl HeaderListView + ?Sized)) -> bool {
    // A cache MUST NOT store a response to a request unless:

    // * the request method is understood by the cache;
    if method != b"GET" && method != b"HEAD" {
        return false;
    }

    // https://httpwg.org/specs/rfc9111.html#cache-request-directive.no-store
    // The no-store request directive indicates that a cache MUST NOT store any part of either this request or any
    // response to it.
    if request_headers
        .get(b"Cache-Control")
        .is_some_and(|cache_control| contains_cache_control_directive(&cache_control, b"no-store"))
    {
        return false;
    }

    // FIXME: Neither the disk cache nor the memory cache handle partial responses yet. So we don't cache them for now.
    !request_headers.contains(b"Range")
}

// https://httpwg.org/specs/rfc9110.html#preconditions
pub fn has_preconditions(request_headers: &(impl HeaderListView + ?Sized)) -> bool {
    [
        b"If-Match".as_slice(),
        b"If-None-Match",
        b"If-Modified-Since",
        b"If-Unmodified-Since",
        b"If-Range",
    ]
    .iter()
    .any(|name| request_headers.contains(name))
}

// AD-HOC: The "force-cache" cache mode uses a stored response "not paying attention to staleness". But a request that
//         carries a no-cache directive of its own asks for a response that the origin validated, so it does not get a
//         stale one. This is checked when the cache is looked up, as only then does the request have its final headers.
//         As RFC 7234 put it, "When the Cache-Control header field is also present and understood in a request, Pragma
//         is ignored."
pub fn request_permits_stale_responses(
    cache_mode: CacheMode,
    request_headers: &(impl HeaderListView + ?Sized),
) -> bool {
    if !cache_mode.permits_stale_responses() {
        return false;
    }
    if cache_mode != CacheMode::ForceCache {
        return true;
    }

    if let Some(cache_control) = request_headers.get(b"Cache-Control") {
        return !contains_cache_control_directive(&cache_control, b"no-cache");
    }
    if let Some(pragma) = request_headers.get(b"Pragma") {
        return !contains_cache_control_directive(&pragma, b"no-cache");
    }

    true
}

// https://datatracker.ietf.org/doc/html/rfc9110#name-overview-of-status-codes
fn is_heuristically_cacheable_status(status_code: u32) -> bool {
    // Responses with status codes that are defined as heuristically cacheable
    // (e.g., 200, 203, 204, 206, 300, 301, 308, 404, 405, 410, 414, and 501)
    // can be reused by a cache with heuristic expiration [...]
    matches!(
        status_code,
        200 | 203 | 204 | 206 | 300 | 301 | 308 | 404 | 405 | 410 | 414 | 501
    )
}

fn has_unterminated_quoted_string(value: &[u8]) -> bool {
    let mut in_quoted_string = false;

    let mut bytes = value.iter();
    while let Some(&byte) = bytes.next() {
        if in_quoted_string && byte == b'\\' {
            bytes.next();
        } else if byte == b'"' {
            in_quoted_string = !in_quoted_string;
        }
    }

    in_quoted_string
}

// https://httpwg.org/specs/rfc9111.html#response.cacheability
pub fn is_cacheable_response(status_code: u32, headers: &(impl HeaderListView + ?Sized)) -> bool {
    // A cache MUST NOT store a response to a request unless:

    // * the response status code is final (see Section 15 of [HTTP]);
    if status_code < 200 {
        return false;
    }

    // FIXME: Neither the disk cache nor the memory cache handle partial responses yet. So we don't cache them for now.
    if status_code == 206 {
        return false;
    }

    // AD-HOC: A response that asks for credentials is not stored. The request that sends the credentials would get the
    //         stored response otherwise.
    if status_code == 401 || status_code == 407 {
        return false;
    }

    // FIXME: If the response contains `Vary: *`, we don't cache it for now, as it "signals that other aspects of the
    //        request might have played a role in selecting the response representation, possibly including aspects
    //        outside the message syntax". Rather than guessing which cached response might be a fit for a new request,
    //        we will issue an unconditional request for now.
    //        https://httpwg.org/specs/rfc9110.html#field.vary
    //
    // NB: This also rejects responses that nominate more request fields than we are willing to match on.
    if vary_field_names(headers).is_none() {
        return false;
    }

    let cache_control = headers.get(b"Cache-Control");
    let cache_control = cache_control.as_deref();

    // AD-HOC: An unterminated quoted-string may hide directives that forbid storage.
    if cache_control.is_some_and(has_unterminated_quoted_string) {
        return false;
    }

    // * if the response status code is 206 or 304, or the must-understand cache directive (see Section 5.2.2.3) is
    //   present: the cache understands the response status code;
    //
    // NB: This cache implements the semantics of 304 for revalidation. 206 is excluded above.
    let has_must_understand = cache_control.is_some_and(|cache_control| {
        extract_cache_control_directive_with(cache_control, b"must-understand", AllowArgument::No).is_some()
    });

    if has_must_understand {
        if !is_heuristically_cacheable_status(status_code) && status_code != 304 {
            return false;
        }

        // https://httpwg.org/specs/rfc9111.html#cache-response-directive.must-understand
        // The must-understand response directive limits caching of the response to a cache that understands and
        // conforms to the requirements for that response's status code.
        //
        // A response that contains the must-understand directive SHOULD also contain the no-store directive. When a
        // cache that implements the must-understand directive receives a response that includes it, the cache SHOULD
        // ignore the no-store directive if it understands and implements the status code's caching requirements.
    } else {
        // * the no-store cache directive is not present in the response (see Section 5.2.2.5);
        if cache_control.is_some_and(|cache_control| contains_cache_control_directive(cache_control, b"no-store")) {
            return false;
        }
    }

    // * if the cache is shared: the private response directive is either not present or allows a shared cache to store
    //   a modified response; see Section 5.2.2.7);
    //
    // Not applicable: this is a private UA cache.

    // * if the cache is shared: the Authorization header field is not present in the request (see Section 11.6.2 of
    //   [HTTP]) or a response directive is present that explicitly allows shared caching (see Section 3.5); and
    //
    // Not applicable: this is a private UA cache.

    // * the response contains at least one of the following:
    //     - a public response directive (see Section 5.2.2.9);
    //     - a private response directive, if the cache is not shared (see Section 5.2.2.7);
    //     - an Expires header field (see Section 5.3);
    //     - a max-age response directive (see Section 5.2.2.1);
    //     - if the cache is shared: an s-maxage response directive (see Section 5.2.2.10);
    //     - a cache extension that allows it to be cached (see Section 5.2.3); or
    //     - a status code that is defined as heuristically cacheable (see Section 4.2.2).
    //
    // FIXME: cache extensions that explicitly allow caching are not interpreted.
    //
    // Note that, in normal operation, some caches will not store a response that has neither a cache validator nor an
    // explicit expiration time, as such responses are not usually useful to store. However, caches are not prohibited
    // from storing such responses.
    //
    // This function only answers whether storage is permitted by the protocol.
    headers.contains(b"Expires")
        || is_heuristically_cacheable_status(status_code)
        || cache_control.is_some_and(|cache_control| {
            contains_cache_control_directive(cache_control, b"public")
                || contains_cache_control_directive(cache_control, b"private")
                || extract_cache_control_duration_directive(cache_control, b"max-age", None).is_some()
        })
}

// https://httpwg.org/specs/rfc9111.html#storing.fields
pub fn is_header_exempted_from_storage(name: &[u8]) -> bool {
    // Caches MUST include all received response header fields -- including unrecognized ones -- when storing a response;
    // this assures that new HTTP header fields can be successfully deployed. However, the following exceptions are
    // made:
    is_one_of_ignoring_ascii_case(
        name,
        &[
            // * The Connection header field and fields whose names are listed in it are required by Section 7.6.1 of
            //   [HTTP] to be removed before forwarding the message. This MAY be implemented by doing so before storage.
            b"Connection",
            b"Keep-Alive",
            b"Proxy-Connection",
            b"TE",
            b"Transfer-Encoding",
            b"Upgrade",
            // * Likewise, some fields' semantics require them to be removed before forwarding the message, and this MAY
            //   be implemented by doing so before storage; see Section 7.6.1 of [HTTP] for some examples.

            // * The no-cache (Section 5.2.2.4) and private (Section 5.2.2.7) cache directives can have arguments that
            //   prevent storage of header fields by all caches and shared caches, respectively.

            // * Header fields that are specific to the proxy that a cache uses when forwarding a request MUST NOT be
            //   stored, unless the cache incorporates the identity of the proxy into the cache key. Effectively, this
            //   is limited to Proxy-Authenticate (Section 11.7.1 of [HTTP]), Proxy-Authentication-Info (Section 11.7.3
            //   of [HTTP]), and Proxy-Authorization (Section 11.7.2 of [HTTP]).

            // AD-HOC: Exclude fields that change the user agent's state when a response is received. They are acted on
            //         only for the response that carried them, so a cached copy could only replay stale cookies or HSTS
            //         policies.
            b"Set-Cookie",
            b"Strict-Transport-Security",
            // AD-HOC: Exclude headers used only for testing.
            TEST_CACHE_ENABLED_HEADER.as_bytes(),
            TEST_CACHE_STATUS_HEADER.as_bytes(),
            TEST_CACHE_REQUEST_TIME_OFFSET.as_bytes(),
        ],
    )
}

// https://httpwg.org/specs/rfc9111.html#storing.fields
pub fn remove_connection_specific_fields(headers: &(impl HeaderListView + ?Sized)) -> HeaderList {
    // * The Connection header field and fields whose names are listed in it are required by Section 7.6.1 of [HTTP]
    //   to be removed before forwarding the message. This MAY be implemented by doing so before storage.
    //
    // NB: Strip these before deciding cacheability too.
    let connection_options: Vec<&[u8]> = headers
        .values_of(b"Connection")
        .flat_map(|value| value.split(|&byte| byte == b','))
        .map(trim_http_whitespace)
        .filter(|connection_option| !connection_option.is_empty())
        .collect();

    let mut result = HeaderList::new();

    for (name, value) in headers.header_pairs() {
        let is_connection_specific = connection_options
            .iter()
            .any(|connection_option| name.eq_ignore_ascii_case(connection_option));
        if !is_connection_specific {
            result.append(Header::new(name, value));
        }
    }

    result
}

// https://httpwg.org/specs/rfc9111.html#heuristic.freshness
fn calculate_heuristic_freshness_lifetime(headers: &(impl HeaderListView + ?Sized), now: UnixDateTime) -> Duration {
    // Since origin servers do not always provide explicit expiration times, a cache MAY assign a heuristic expiration
    // time when an explicit time is not specified, employing algorithms that use other field values (such as the
    // Last-Modified time) to estimate a plausible expiration time. This specification does not provide specific
    // algorithms, but it does impose worst-case constraints on their results.
    //
    // A cache MUST NOT use heuristics to determine freshness when an explicit expiration time is present in the stored
    // response. Because of the requirements in Section 3, heuristics can only be used on responses without explicit
    // freshness whose status codes are defined as heuristically cacheable and on responses without explicit freshness
    // that have been marked as explicitly cacheable (e.g., with a public response directive).
    //
    // If the response has a Last-Modified header field, caches are encouraged to use a heuristic expiration value that
    // is no more than some fraction of the interval since that time. A typical setting of this fraction might be 10%.
    let Some(last_modified) = headers.get(b"Last-Modified").and_then(|date| parse_http_date(&date)) else {
        return Duration::zero();
    };

    // 10% heuristic, clamped at >= 0.
    let seconds = (now - last_modified).to_seconds();
    Duration::from_seconds((seconds / 10).max(0))
}

// https://httpwg.org/specs/rfc9111.html#calculating.freshness.lifetime
pub fn calculate_freshness_lifetime(
    status_code: u32,
    headers: &(impl HeaderListView + ?Sized),
    current_time_offset_for_testing: Duration,
) -> Duration {
    calculate_freshness_lifetime_at(
        status_code,
        headers,
        UnixDateTime::now() + current_time_offset_for_testing,
    )
}

fn calculate_freshness_lifetime_at(
    status_code: u32,
    headers: &(impl HeaderListView + ?Sized),
    now: UnixDateTime,
) -> Duration {
    // A cache can calculate the freshness lifetime (denoted as freshness_lifetime) of a response by evaluating the
    // following rules and using the first match:

    let cache_control = headers.get(b"Cache-Control");
    let cache_control = cache_control.as_deref();

    // * If the cache is shared and the s-maxage response directive (Section 5.2.2.10) is present, use its value, or
    //
    // Not a shared cache; s-maxage is ignored here.

    // * If the max-age response directive (Section 5.2.2.1) is present, use its value, or
    if let Some(max_age) = cache_control
        .and_then(|cache_control| extract_cache_control_duration_directive(cache_control, b"max-age", None))
    {
        return max_age;
    }

    // * If the Expires response header field (Section 5.3) is present, use its value minus the value of the Date
    //   response header field (using the time the message was received if it is not present, as per Section 6.6.1 of
    //   [HTTP]), or
    if let Some(expires_header) = headers.get(b"Expires") {
        // https://httpwg.org/specs/rfc9111.html#field.expires
        // A cache recipient MUST interpret invalid date formats, especially the value "0", as representing a time in
        // the past (i.e., "already expired").
        let Some(expires) = parse_http_date(&expires_header) else {
            return Duration::zero();
        };

        let date = headers
            .get(b"Date")
            .and_then(|date| parse_http_date(&date))
            .unwrap_or(now);

        return expires - date;
    }

    // * Otherwise, no explicit expiration time is present in the response. A heuristic freshness lifetime might be
    //   applicable; see Section 4.2.2.

    // Because of the requirements in Section 3, heuristics can only be used on responses without explicit freshness
    // whose status codes are defined as heuristically cacheable and on responses without explicit freshness that have
    // been marked as explicitly cacheable (e.g., with a public response directive).
    let heuristics_allowed = is_heuristically_cacheable_status(status_code)
        || cache_control.is_some_and(|cache_control| contains_cache_control_directive(cache_control, b"public"));

    if heuristics_allowed {
        // INTEROP: Engines disagree on 301 and 308 responses without explicit freshness: some treat them as
        //          indefinitely fresh, others give 301 responses a one-year lifetime. Use the more conservative
        //          one-year lifetime for both permanent redirect status codes.
        if status_code == 301 || status_code == 308 {
            return Duration::from_seconds(365 * 24 * 60 * 60);
        }

        return calculate_heuristic_freshness_lifetime(headers, now);
    }

    // No explicit expiration time, and heuristics not allowed or not applicable.
    Duration::zero()
}

// https://httpwg.org/specs/rfc9111.html#age.calculations
pub fn calculate_age(
    headers: &(impl HeaderListView + ?Sized),
    request_time: UnixDateTime,
    response_time: UnixDateTime,
    current_time_offset_for_testing: Duration,
) -> Duration {
    calculate_age_at(
        headers,
        request_time,
        response_time,
        UnixDateTime::now() + current_time_offset_for_testing,
    )
}

fn calculate_age_at(
    headers: &(impl HeaderListView + ?Sized),
    request_time: UnixDateTime,
    response_time: UnixDateTime,
    now: UnixDateTime,
) -> Duration {
    // The term "age_value" denotes the value of the Age header field (Section 5.1), in a form appropriate for
    // arithmetic operation; or 0, if not available.
    let age_value = headers
        .get(b"Age")
        .and_then(|age| parse_delta_seconds(&age))
        .unwrap_or(Duration::zero());

    // The term "now" means the current value of this implementation's clock (Section 5.6.7 of [HTTP]).

    // The term "date_value" denotes the value of the Date header field, in a form appropriate for arithmetic
    // operations. See Section 6.6.1 of [HTTP] for the definition of the Date header field and for requirements
    // regarding responses without it.
    let date_value = headers
        .get(b"Date")
        .and_then(|date| parse_http_date(&date))
        .unwrap_or(now);

    let apparent_age = (response_time - date_value).max(Duration::zero());

    let response_delay = response_time - request_time;
    let corrected_age_value = age_value + response_delay;

    let corrected_initial_age = apparent_age.max(corrected_age_value);

    let resident_time = now - response_time;
    corrected_initial_age + resident_time
}

// https://httpwg.org/specs/rfc5861.html#n-the-stale-while-revalidate-cache-control-extension
pub fn calculate_stale_while_revalidate_lifetime(
    headers: &(impl HeaderListView + ?Sized),
    freshness_lifetime: Duration,
) -> Duration {
    headers
        .get(b"Cache-Control")
        .and_then(|cache_control| {
            extract_cache_control_duration_directive(&cache_control, b"stale-while-revalidate", None)
        })
        .map_or(Duration::zero(), |stale_while_revalidate| {
            freshness_lifetime + stale_while_revalidate
        })
}

pub fn cache_lifetime_status(
    request_headers: &(impl HeaderListView + ?Sized),
    response_headers: &(impl HeaderListView + ?Sized),
    freshness_lifetime: Duration,
    current_age: Duration,
) -> CacheLifetimeStatus {
    let revalidation_status = |revalidation_type| {
        // In order to revalidate a cache entry, we must have one of these headers to attach to the revalidation
        // request.
        if response_headers.contains(b"Last-Modified") || response_headers.contains(b"ETag") {
            revalidation_type
        } else {
            CacheLifetimeStatus::Expired
        }
    };

    let request_cache_control = request_headers.get(b"Cache-Control");
    let response_cache_control = response_headers.get(b"Cache-Control");

    // https://httpwg.org/specs/rfc9111.html#cache-response-directive.no-cache
    // The no-cache response directive, in its unqualified form (without an argument), indicates that the response MUST
    // NOT be used to satisfy any other request without forwarding it for validation and receiving a successful response
    //
    // FIXME: Handle the qualified form of the no-cache directive, which may allow us to re-use the response.
    if response_cache_control
        .as_deref()
        .is_some_and(|cache_control| contains_cache_control_directive(cache_control, b"no-cache"))
    {
        return revalidation_status(CacheLifetimeStatus::MustRevalidate);
    }

    // AD-HOC: RFC 9111 deprecates Pragma, but clients still send it. Keep the rule of RFC 7234:
    //         https://www.rfc-editor.org/rfc/rfc7234#section-5.4
    //         "When the Cache-Control header field is not present in a request, caches MUST consider the no-cache
    //         request pragma-directive as having the same effect as if "Cache-Control: no-cache" were present"
    if request_cache_control.is_none()
        && request_headers
            .get(b"Pragma")
            .is_some_and(|pragma| contains_cache_control_directive(&pragma, b"no-cache"))
    {
        return revalidation_status(CacheLifetimeStatus::MustRevalidate);
    }

    if let Some(request_cache_control) = &request_cache_control {
        // https://httpwg.org/specs/rfc9111.html#cache-request-directive.no-cache
        // The no-cache request directive indicates that the client prefers a stored response not be used to satisfy the
        // request without successful validation on the origin server.
        if contains_cache_control_directive(request_cache_control, b"no-cache") {
            return revalidation_status(CacheLifetimeStatus::MustRevalidate);
        }

        // https://httpwg.org/specs/rfc9111.html#cache-request-directive.max-age
        // The max-age request directive indicates that the client prefers a response whose age is less than or equal to
        // the specified number of seconds. Unless the max-stale request directive is also present, the client doesn't
        // wish to receive a stale response.
        //
        // NB: This doesn't preclude validating the stored response: per Section 4, a stored response may also be reused
        //     if it's "successfully validated (see Section 4.3)". Clients send "Cache-Control: max-age=0" to request
        //     exactly that. Notably, Fetch attaches it to requests whose cache mode is "no-cache", which is how a
        //     browser reload forces revalidation of the document.
        if extract_cache_control_duration_directive(request_cache_control, b"max-age", None)
            .is_some_and(|max_age| max_age <= current_age)
        {
            return revalidation_status(CacheLifetimeStatus::MustRevalidate);
        }

        // https://httpwg.org/specs/rfc9111.html#cache-request-directive.min-fresh
        // The min-fresh request directive indicates that the client prefers a response whose freshness lifetime is no
        // less than its current age plus the specified time in seconds. That is, the client wants a response that will
        // still be fresh for at least the specified number of seconds.
        if extract_cache_control_duration_directive(request_cache_control, b"min-fresh", None)
            .is_some_and(|min_fresh| freshness_lifetime < current_age + min_fresh)
        {
            return CacheLifetimeStatus::Expired;
        }
    }

    // https://httpwg.org/specs/rfc9111.html#expiration.model
    if freshness_lifetime > current_age {
        return CacheLifetimeStatus::Fresh;
    }

    // https://httpwg.org/specs/rfc9111.html#cache-response-directive.must-revalidate
    // The must-revalidate response directive indicates that once the response has become stale, a cache MUST NOT reuse
    // that response to satisfy another request until it has been successfully validated by the origin
    //
    // NB: A max-stale request directive does not permit reuse of such a response either, so check this first.
    let has_must_revalidate = response_cache_control
        .as_deref()
        .is_some_and(|cache_control| contains_cache_control_directive(cache_control, b"must-revalidate"));

    if let Some(request_cache_control) = &request_cache_control
        && !has_must_revalidate
    {
        // https://httpwg.org/specs/rfc9111.html#cache-request-directive.max-stale
        // The max-stale request directive indicates that the client will accept a response that has exceeded its
        // freshness lifetime. If a value is present, then the client is willing to accept a response that has exceeded
        // its freshness lifetime by no more than the specified number of seconds. If no value is assigned to max-stale,
        // then the client will accept a stale response of any age.
        if extract_cache_control_duration_directive(request_cache_control, b"max-stale", Some(Duration::max()))
            .is_some_and(|max_stale| freshness_lifetime + max_stale > current_age)
        {
            return CacheLifetimeStatus::Fresh;
        }
    }

    // AD-HOC: If there isn't a Cache-Control response header, we have already at least determined the response is
    //         heuristically cacheable by the time we reach here. Allow revalidating these responses. This is expected
    //         by WPT.
    if response_cache_control.is_none() {
        return revalidation_status(CacheLifetimeStatus::MustRevalidate);
    }

    // NB: must-revalidate takes precedence over stale-while-revalidate, as per
    //     https://httpwg.org/specs/rfc9111.html#serving.stale.responses:
    //     A cache MUST NOT generate a stale response if it is prohibited by an explicit in-protocol directive (e.g., by
    //     a no-cache response directive, a must-revalidate response directive, or an applicable s-maxage or
    //     proxy-revalidate response directive; see Section 5.2.2).
    if has_must_revalidate {
        return revalidation_status(CacheLifetimeStatus::MustRevalidate);
    }

    // https://httpwg.org/specs/rfc5861.html#n-the-stale-while-revalidate-cache-control-extension
    // When present in an HTTP response, the stale-while-revalidate Cache-Control extension indicates that caches MAY
    // serve the response it appears in after it becomes stale, up to the indicated number of seconds.
    if calculate_stale_while_revalidate_lifetime(response_headers, freshness_lifetime) > current_age {
        return revalidation_status(CacheLifetimeStatus::StaleWhileRevalidate);
    }

    // https://httpwg.org/specs/rfc9111.html#validation.model
    // When a cache has one or more stored responses for a requested URI, but cannot serve any of them (e.g., because
    // they are not fresh, or one cannot be chosen), it can use the conditional request mechanism in the forwarded
    // request to give the next inbound server an opportunity to choose a valid stored response to use, updating the
    // stored metadata in the process, or to replace the stored response(s) with a new response.
    revalidation_status(CacheLifetimeStatus::MustRevalidate)
}

// https://httpwg.org/specs/rfc9111.html#validation.sent
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RevalidationAttributes {
    pub etag: Option<Vec<u8>>,
    pub last_modified: Option<Vec<u8>>,
}

impl RevalidationAttributes {
    pub fn create(headers: &(impl HeaderListView + ?Sized)) -> Self {
        Self {
            etag: headers.get(b"ETag"),
            last_modified: headers.get(b"Last-Modified"),
        }
    }
}

// https://httpwg.org/specs/rfc9111.html#storing.fields
pub fn store_header_and_trailer_fields(
    stored_headers: &mut HeaderList,
    response_headers: &(impl HeaderListView + ?Sized),
) {
    for (name, value) in response_headers.header_pairs() {
        if !is_header_exempted_from_storage(name) {
            stored_headers.append(Header::new(name, value));
        }
    }
}

// https://httpwg.org/specs/rfc9110.html#field.etag
fn is_weak_entity_tag(entity_tag: &[u8]) -> bool {
    // entity-tag = [ weak ] opaque-tag
    // weak       = %s"W/"
    entity_tag.starts_with(b"W/")
}

// https://httpwg.org/specs/rfc9110.html#entity.tag.comparison
fn entity_tags_match_strongly(first: &[u8], second: &[u8]) -> bool {
    // "Strong comparison": two entity tags are equivalent if both are not weak and their opaque-tags match
    // character-by-character.
    !is_weak_entity_tag(first) && !is_weak_entity_tag(second) && first == second
}

fn entity_tags_match_weakly(first: &[u8], second: &[u8]) -> bool {
    // "Weak comparison": two entity tags are equivalent if their opaque-tags match character-by-character, regardless
    // of either or both being tagged as "weak".
    let opaque_tag = |entity_tag| <[u8]>::strip_prefix(entity_tag, b"W/").unwrap_or(entity_tag);
    opaque_tag(first) == opaque_tag(second)
}

// https://httpwg.org/specs/rfc9111.html#freshening.responses
pub fn can_freshen_stored_response(
    stored_headers: &(impl HeaderListView + ?Sized),
    not_modified_headers: &(impl HeaderListView + ?Sized),
) -> bool {
    // When a cache receives a 304 (Not Modified) response, it needs to identify stored responses that are suitable for
    // updating with the new information provided, and then do so.
    //
    // The initial set of stored responses to update are those that could have been chosen for that request -- i.e.,
    // those that meet the requirements in Section 4, except the last requirement to be fresh, able to be served stale,
    // or just validated.
    //
    // NB: A changed Vary would prevent the validating request from selecting this entry.
    if not_modified_headers.contains(b"Vary")
        && vary_field_names(not_modified_headers) != vary_field_names(stored_headers)
    {
        return false;
    }

    // Then, that initial set of stored responses is further filtered by the first match of:
    let stored_entity_tag = stored_headers.get(b"ETag");

    if let Some(entity_tag) = not_modified_headers.get(b"ETag") {
        // * If the new response contains one or more "strong validators" (see Section 8.8.1 of [HTTP]), then each of
        //   those strong validators identifies a selected representation for update. All the stored responses in the
        //   initial set with one of those same strong validators are identified for update. If none of the initial set
        //   contains at least one of the same strong validators, then the cache MUST NOT use the new response to update
        //   any stored responses.
        //
        // NB: Last-Modified is implicitly weak, so only an entity tag is taken to be a strong validator here.
        //
        // * If the new response contains no strong validators but does contain one or more "weak validators", and those
        //   validators correspond to one of the initial set's stored responses, then the most recent of those matching
        //   stored responses is identified for update.
        return stored_entity_tag.is_some_and(|stored_entity_tag| {
            if is_weak_entity_tag(&entity_tag) {
                entity_tags_match_weakly(&stored_entity_tag, &entity_tag)
            } else {
                entity_tags_match_strongly(&stored_entity_tag, &entity_tag)
            }
        });
    }

    if let Some(last_modified) = not_modified_headers.get(b"Last-Modified") {
        return stored_headers.get(b"Last-Modified") == Some(last_modified);
    }

    // * If the new response does not include any form of validator (such as where a client generates an
    //   If-Modified-Since request from a source other than the Last-Modified response header field), and there is only
    //   one stored response in the initial set, and that stored response also lacks a validator, then that stored
    //   response is identified for update.
    //
    // AD-HOC: Only this entry's validators made the request conditional, so a validator-less 304 refers to it.
    true
}

// https://httpwg.org/specs/rfc9111.html#update
pub fn update_header_fields(
    stored_headers: &mut HeaderList,
    received_updated_headers: &(impl HeaderListView + ?Sized),
) {
    let updated_headers = remove_connection_specific_fields(received_updated_headers);

    // Caches are required to update a stored response's header fields from another (typically newer) response in
    // several situations; for example, see Sections 3.4, 4.3.4, and 4.3.5.

    // When doing so, the cache MUST add each header field in the provided response to the stored response, replacing
    // field values that are already present, with the following exceptions:
    let is_header_exempted_from_update = |name: &[u8]| {
        // * Header fields excepted from storage in Section 3.1,
        is_header_exempted_from_storage(name)
            // * Header fields that the cache's stored response depends upon, as described below,
            //
            // NB: The stored response is indexed by the request fields its Vary header nominates.
            || name.eq_ignore_ascii_case(b"Vary")
            // * Header fields that are automatically processed and removed by the recipient, as described below, and

            // * The Content-Length header field.
            || name.eq_ignore_ascii_case(b"Content-Length")
            // In some cases, caches (especially in user agents) store the results of processing the received response,
            // rather than the response itself, and updating header fields that affect that processing can cause
            // inconsistent behavior and security issues. Caches in this situation MAY omit these header fields from
            // updating stored responses on an exceptional basis but SHOULD limit such omission to those fields
            // necessary to ensure integrity of the stored response.
            //
            // NB: These describe the stored body, which a 304 does not replace. Some servers send a default
            //     Content-Type with every 304.
            || is_one_of_ignoring_ascii_case(name, &[b"Content-Encoding", b"Content-Range", b"Content-Type"])
    };

    let updated_headers: Vec<Header> = updated_headers
        .into_headers()
        .into_iter()
        .filter(|updated_header| !is_header_exempted_from_update(&updated_header.name))
        .collect();

    for updated_header in &updated_headers {
        stored_headers.delete(&updated_header.name);
    }

    for updated_header in updated_headers {
        stored_headers.append(updated_header);
    }
}

pub fn contains_cache_control_directive(cache_control: &[u8], directive: &[u8]) -> bool {
    extract_cache_control_directive(cache_control, directive).is_some()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AllowArgument {
    No,
    Yes,
}

// This is a modified version of the "get, decode, and split" algorithm. This version stops at the first match found,
// does not un-escape quoted strings, and deals only with ASCII encodings. See:
// https://fetch.spec.whatwg.org/#header-value-get-decode-and-split
/// The argument of the first directive of the name, which is empty for a directive without one.
pub fn extract_cache_control_directive<'a>(cache_control: &'a [u8], directive: &[u8]) -> Option<&'a [u8]> {
    extract_cache_control_directive_with(cache_control, directive, AllowArgument::Yes)
}

fn extract_cache_control_directive_with<'a>(
    cache_control: &'a [u8],
    directive: &[u8],
    allow_argument: AllowArgument,
) -> Option<&'a [u8]> {
    assert!(!directive.is_empty());

    let mut position = 0;
    let mut directive_start = 0;

    loop {
        while cache_control
            .get(position)
            .is_some_and(|&byte| byte != b'"' && byte != b',')
        {
            position += 1;
        }

        if cache_control.get(position) == Some(&b'"') {
            // FIXME: We currently bail if we come across an unterminated quoted string. Should this try to move on by
            //        finding the next comma instead?
            let mut end = position + 1;
            loop {
                match cache_control.get(end)? {
                    b'\\' => end += 2,
                    b'"' => break,
                    _ => end += 1,
                }
            }
            position = end + 1;

            if position < cache_control.len() {
                continue;
            }
        }

        let mut name = &cache_control[directive_start..position];
        let mut value: &[u8] = &[];

        let mut has_argument = false;
        if let Some(index) = name.iter().position(|&byte| byte == b'=' || byte == b'"')
            && name[index] == b'='
        {
            has_argument = true;
            value = &name[index + 1..];
            name = &name[..index];
        }

        if trim_http_whitespace(name).eq_ignore_ascii_case(directive)
            && (allow_argument == AllowArgument::Yes || !has_argument)
        {
            return Some(trim_http_whitespace(value));
        }
        if position >= cache_control.len() {
            return None;
        }

        // NB: The scan above stopped at a comma.
        position += 1;
        directive_start = position;
    }
}

/// The argument of the first directive of the name as a number of seconds, or `valueless_fallback` if the directive
/// has no argument.
pub fn extract_cache_control_duration_directive(
    cache_control: &[u8],
    directive: &[u8],
    valueless_fallback: Option<Duration>,
) -> Option<Duration> {
    let value = extract_cache_control_directive(cache_control, directive)?;
    if value.is_empty() {
        return valueless_fallback;
    }
    parse_delta_seconds(value)
}

// Split on commas outside quoted-strings.
fn split_list_based_field_value(value: &[u8]) -> Vec<&[u8]> {
    let mut members = Vec::new();
    let mut member_start = 0;
    let mut in_quoted_string = false;

    let mut index = 0;
    while let Some(&byte) = value.get(index) {
        if in_quoted_string {
            if byte == b'\\' {
                index += 1;
            } else if byte == b'"' {
                in_quoted_string = false;
            }
        } else if byte == b'"' {
            in_quoted_string = true;
        } else if byte == b',' {
            members.push(&value[member_start..index]);
            member_start = index + 1;
        }
        index += 1;
    }

    members.push(&value[member_start..]);
    members
}

// Quoted-string contents may be case-sensitive.
fn to_lowercase_outside_quoted_strings(member: &[u8]) -> Vec<u8> {
    let mut result = Vec::with_capacity(member.len());
    let mut in_quoted_string = false;

    let mut bytes = member.iter().copied().peekable();
    while let Some(mut byte) = bytes.next() {
        if in_quoted_string {
            if byte == b'\\'
                && let Some(escaped_byte) = bytes.next()
            {
                result.push(byte);
                byte = escaped_byte;
            } else if byte == b'"' {
                in_quoted_string = false;
            }
        } else if byte == b'"' {
            in_quoted_string = true;
        } else {
            byte = byte.to_ascii_lowercase();
        }

        result.push(byte);
    }

    result
}

// https://httpwg.org/specs/rfc9111.html#caching.negotiated.responses
pub fn normalize_request_vary_header_values(
    header: &[u8],
    request_headers: &(impl HeaderListView + ?Sized),
) -> Option<Vec<Vec<u8>>> {
    // The header fields from two requests are defined to match if and only if those in the first request can be
    // transformed to those in the second request by applying any of the following:
    // * adding or removing whitespace, where allowed in the header field's syntax
    // * combining multiple header field lines with the same field name (see Section 5.2 of [HTTP])
    // * normalizing both header field values in a way that is known to have identical semantics, according to the
    //   header field's specification (e.g., reordering field values when order is not significant;
    //   case-normalization, where values are defined to be case-insensitive)
    let combined_value = request_headers.get(header)?;

    // FIXME: Find a definitive list of headers that are allowed to be normalized. The Cookie header, for example,
    //        cannot be normalized as order and case matters. So we err on the side of caution here.
    if !is_one_of_ignoring_ascii_case(header, &[b"Accept", b"Accept-Encoding", b"Accept-Language"]) {
        return Some(vec![combined_value]);
    }

    let mut values: Vec<Vec<u8>> = request_headers
        .values_of(header)
        .flat_map(split_list_based_field_value)
        .map(trim_http_whitespace)
        .filter(|member| !member.is_empty())
        .map(to_lowercase_outside_quoted_strings)
        .collect();

    values.sort();
    Some(values)
}

/// How far a test moved the clock of a request, which only a cache that is being tested looks at.
pub fn compute_current_time_offset_for_testing(
    is_testing_cache: bool,
    request_headers: &(impl HeaderListView + ?Sized),
) -> Duration {
    if !is_testing_cache {
        return Duration::zero();
    }

    request_headers
        .get(TEST_CACHE_REQUEST_TIME_OFFSET.as_bytes())
        .and_then(|header| std::str::from_utf8(header.trim_ascii()).ok()?.parse::<i64>().ok())
        .map_or(Duration::zero(), Duration::from_seconds)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(headers: &[(&str, &str)]) -> HeaderList {
        headers
            .iter()
            .map(|(name, value)| Header::new(*name, *value))
            .collect::<Vec<_>>()
            .into()
    }

    fn seconds(seconds: i64) -> Duration {
        Duration::from_seconds(seconds)
    }

    // Thu, 03 Dec 2026 01:02:03 GMT
    const NOW: UnixDateTime = UnixDateTime::from_seconds_since_epoch(1_796_259_723);

    #[test]
    fn http_dates() {
        let date = |date: &str| parse_http_date(date.as_bytes()).map(UnixDateTime::seconds_since_epoch);
        assert_eq!(date("Thu, 03 Dec 2026 01:02:03 GMT"), Some(1_796_259_723));
        assert_eq!(date("thu, 3 dec 2026 1:2:3 GMT"), Some(1_796_259_723));
        assert_eq!(date("Thu, 01 Jan 1970 00:00:00 GMT"), Some(0));
        assert_eq!(date("Wed, 31 Dec 1969 23:59:58 GMT"), Some(-2));
        assert_eq!(date("Wed, 31 Dec 1969 23:59:59 GMT"), None);
        // A day that is out of range carries over into the next month.
        assert_eq!(date("Thu, 32 Nov 2026 25:02:03 GMT"), Some(1_796_259_723));
        for invalid in [
            "",
            "0",
            "Thu, 03 Dec 2026 01:02:03",
            "Thu, 03 Dec 2026 01:02:03 UTC",
            "Thu, 03 Dec 2026 01:02:03 GMT ",
            "Thu 03 Dec 2026 01:02:03 GMT",
            "Thursday, 03 Dec 2026 01:02:03 GMT",
            "Thu, 03 Dez 2026 01:02:03 GMT",
            "Thu, 03 Dec 2026 01:02 GMT",
            "Thu, Dec 03 2026 01:02:03 GMT",
        ] {
            assert_eq!(date(invalid), None, "{invalid}");
        }
    }

    #[test]
    fn delta_seconds() {
        assert_eq!(parse_delta_seconds(b"60"), Some(seconds(60)));
        assert_eq!(parse_delta_seconds(b"0"), Some(seconds(0)));
        assert_eq!(parse_delta_seconds(b""), None);
        assert_eq!(parse_delta_seconds(b"-1"), None);
        assert_eq!(parse_delta_seconds(b"1.5"), None);
        assert_eq!(parse_delta_seconds(b"2147483649"), Some(seconds(2_147_483_648)));
        assert_eq!(
            parse_delta_seconds(b"99999999999999999999999"),
            Some(seconds(2_147_483_648))
        );
    }

    #[test]
    fn cache_control_directives() {
        let extract = |cache_control: &'static str, directive: &str| {
            extract_cache_control_directive(cache_control.as_bytes(), directive.as_bytes())
                .map(|value| std::str::from_utf8(value).unwrap())
        };
        assert_eq!(extract("no-store", "no-store"), Some(""));
        assert_eq!(extract("No-Store", "no-store"), Some(""));
        assert_eq!(extract("max-age=4", "max-age"), Some("4"));
        assert_eq!(extract(" max-age = 4 , public", "max-age"), Some("4"));
        assert_eq!(extract("public, max-age=4", "max-age"), Some("4"));
        assert_eq!(extract("public, max-age=4", "public"), Some(""));
        assert_eq!(extract("public, max-age=4", "private"), None);
        assert_eq!(extract("max-age=4, max-age=5", "max-age"), Some("4"));
        assert_eq!(extract("xmax-age=4", "max-age"), None);
        assert_eq!(extract("private=\"a, max-age=1\", max-age=2", "max-age"), Some("2"));
        assert_eq!(extract("private=\"a\\\", max-age=1\", max-age=2", "max-age"), Some("2"));
        assert_eq!(extract("private=\"a, b\"", "private"), Some("\"a, b\""));
        assert_eq!(extract("\"max-age\"=4", "max-age"), None);
        assert_eq!(extract("private=\"a, max-age=2", "max-age"), None);
        assert_eq!(extract("max-age=2, private=\"a", "max-age"), Some("2"));
        assert_eq!(extract("", "max-age"), None);
        assert_eq!(extract(",,max-age=1", "max-age"), Some("1"));

        let duration = |cache_control: &str, fallback| {
            extract_cache_control_duration_directive(cache_control.as_bytes(), b"max-stale", fallback)
        };
        assert_eq!(duration("max-stale=5", None), Some(seconds(5)));
        assert_eq!(duration("max-stale", None), None);
        assert_eq!(duration("max-stale", Some(Duration::max())), Some(Duration::max()));
        assert_eq!(duration("max-stale=x", Some(Duration::max())), None);
        assert_eq!(duration("public", Some(Duration::max())), None);
    }

    #[test]
    fn cacheable_requests() {
        assert!(is_cacheable_request(b"GET", &list(&[])));
        assert!(is_cacheable_request(b"HEAD", &list(&[])));
        assert!(!is_cacheable_request(b"POST", &list(&[])));
        assert!(!is_cacheable_request(b"get", &list(&[])));
        assert!(!is_cacheable_request(b"GET", &list(&[("Cache-Control", "No-Store")])));
        assert!(is_cacheable_request(
            b"GET",
            &list(&[("Cache-Control", "example=\"no-store\"")])
        ));
        assert!(!is_cacheable_request(b"GET", &list(&[("Range", "bytes=0-1")])));
        assert!(has_preconditions(&list(&[("if-none-match", "\"a\"")])));
        assert!(!has_preconditions(&list(&[("If", "\"a\"")])));
    }

    #[test]
    fn stale_responses_by_cache_mode() {
        let permits =
            |cache_mode, headers: &[(&str, &str)]| request_permits_stale_responses(cache_mode, &list(headers));
        assert!(!permits(CacheMode::Default, &[]));
        assert!(permits(CacheMode::OnlyIfCached, &[("Cache-Control", "no-cache")]));
        assert!(permits(CacheMode::ForceCache, &[]));
        assert!(!permits(CacheMode::ForceCache, &[("Cache-Control", "no-cache")]));
        assert!(!permits(CacheMode::ForceCache, &[("Pragma", "no-cache")]));
        assert!(permits(
            CacheMode::ForceCache,
            &[("Cache-Control", "max-age=0"), ("Pragma", "no-cache")]
        ));
    }

    #[test]
    fn cacheable_responses() {
        let cacheable = |status_code, headers: &[(&str, &str)]| is_cacheable_response(status_code, &list(headers));
        assert!(cacheable(200, &[]));
        assert!(!cacheable(100, &[]));
        assert!(!cacheable(206, &[]));
        assert!(!cacheable(302, &[]));
        assert!(cacheable(302, &[("Expires", "0")]));
        assert!(cacheable(302, &[("Cache-Control", "max-age=1")]));
        assert!(cacheable(302, &[("Cache-Control", "private")]));
        assert!(!cacheable(302, &[("Cache-Control", "max-age")]));
        assert!(cacheable(403, &[("Cache-Control", "max-age=1")]));
        assert!(!cacheable(401, &[("Cache-Control", "max-age=1")]));
        assert!(!cacheable(407, &[("Cache-Control", "max-age=1")]));
        assert!(!cacheable(200, &[("Vary", "*")]));
        assert!(!cacheable(200, &[("Vary", "cookie")]));
        assert!(cacheable(200, &[("Vary", "Accept")]));
        assert!(!cacheable(200, &[("Cache-Control", "max-age=1, private=\"a")]));

        let must_understand = "must-understand, no-store, max-age=3600";
        assert!(cacheable(200, &[("Cache-Control", must_understand)]));
        assert!(!cacheable(202, &[("Cache-Control", must_understand)]));
        assert!(cacheable(304, &[("Cache-Control", must_understand)]));
        assert!(!cacheable(200, &[("Cache-Control", "no-store, max-age=3600")]));
        assert!(!cacheable(299, &[("Cache-Control", "must-understand, max-age=3600")]));
        assert!(!cacheable(
            200,
            &[("Cache-Control", "must-understand=x, no-store, max-age=3600")]
        ));
    }

    #[test]
    fn vary_fields() {
        let names = |headers: &[(&str, &str)]| {
            vary_field_names(&list(headers)).map(|names| {
                names
                    .into_iter()
                    .map(|name| String::from_utf8(name).unwrap())
                    .collect::<Vec<_>>()
            })
        };
        assert_eq!(names(&[]), Some(vec![]));
        assert_eq!(
            names(&[("Vary", "Origin, accept ,, ORIGIN"), ("vary", "Accept-Language")]),
            Some(vec!["accept".into(), "accept-language".into(), "origin".into()])
        );
        assert_eq!(names(&[("Vary", "Accept, *")]), None);
        assert_eq!(names(&[("Vary", "Accept"), ("Vary", "Cookie")]), None);

        let many_names = |count: usize| {
            (0..count)
                .map(|index| format!("x-{index}"))
                .collect::<Vec<_>>()
                .join(",")
        };
        assert_eq!(
            names(&[("Vary", &many_names(MAXIMUM_VARY_FIELD_COUNT))]).map(|names| names.len()),
            Some(MAXIMUM_VARY_FIELD_COUNT)
        );
        assert_eq!(names(&[("Vary", &many_names(MAXIMUM_VARY_FIELD_COUNT + 1))]), None);
    }

    #[test]
    fn normalized_vary_values() {
        let values = |header: &str, headers: &[(&str, &str)]| {
            normalize_request_vary_header_values(header.as_bytes(), &list(headers)).map(|values| {
                values
                    .into_iter()
                    .map(|value| String::from_utf8(value).unwrap())
                    .collect::<Vec<_>>()
            })
        };
        assert_eq!(values("Accept", &[]), None);
        assert_eq!(
            values(
                "accept",
                &[("Accept", "Text/HTML , a/b;q=\"X,\\\"Y\""), ("Accept", "*/*")]
            ),
            Some(vec!["*/*".into(), "a/b;q=\"X,\\\"Y\"".into(), "text/html".into()])
        );
        assert_eq!(
            values("X-Other", &[("X-Other", "B, a"), ("x-other", "C")]),
            Some(vec!["B, a, C".into()])
        );
    }

    #[test]
    fn connection_specific_fields() {
        let headers = list(&[
            ("Connection", "close, X-Hop"),
            ("x-hop", "1"),
            ("X-Keep", "2"),
            ("connection", " x-other "),
            ("X-Other", "3"),
        ]);
        assert_eq!(
            remove_connection_specific_fields(&headers),
            list(&[
                ("Connection", "close, X-Hop"),
                ("X-Keep", "2"),
                ("Connection", " x-other ")
            ])
        );

        let mut stored_headers = HeaderList::new();
        store_header_and_trailer_fields(&mut stored_headers, &headers);
        assert_eq!(
            stored_headers,
            list(&[("x-hop", "1"), ("X-Keep", "2"), ("X-Other", "3")])
        );
    }

    #[test]
    fn freshness_lifetimes() {
        let lifetime =
            |status_code, headers: &[(&str, &str)]| calculate_freshness_lifetime_at(status_code, &list(headers), NOW);
        assert_eq!(lifetime(200, &[("Cache-Control", "max-age=60")]), seconds(60));
        assert_eq!(
            lifetime(
                200,
                &[
                    ("Cache-Control", "max-age=60"),
                    ("Expires", "Thu, 03 Dec 2026 01:02:13 GMT")
                ]
            ),
            seconds(60)
        );
        assert_eq!(
            lifetime(200, &[("Expires", "Thu, 03 Dec 2026 01:02:13 GMT")]),
            seconds(10)
        );
        assert_eq!(
            lifetime(
                200,
                &[
                    ("Expires", "Thu, 03 Dec 2026 01:02:13 GMT"),
                    ("Date", "Thu, 03 Dec 2026 01:01:13 GMT")
                ]
            ),
            seconds(60)
        );
        assert_eq!(lifetime(200, &[("Expires", "0")]), Duration::zero());
        assert_eq!(lifetime(301, &[]), seconds(365 * 24 * 60 * 60));
        assert_eq!(lifetime(308, &[]), seconds(365 * 24 * 60 * 60));
        assert_eq!(lifetime(302, &[]), Duration::zero());
        assert_eq!(lifetime(200, &[]), Duration::zero());
        assert_eq!(
            lifetime(200, &[("Last-Modified", "Thu, 03 Dec 2026 01:00:23 GMT")]),
            seconds(10)
        );
        assert_eq!(
            lifetime(200, &[("Last-Modified", "Thu, 03 Dec 2026 02:00:00 GMT")]),
            Duration::zero()
        );
        assert_eq!(
            lifetime(302, &[("Last-Modified", "Thu, 03 Dec 2026 01:00:23 GMT")]),
            Duration::zero()
        );
        assert_eq!(
            lifetime(
                302,
                &[
                    ("Last-Modified", "Thu, 03 Dec 2026 01:00:23 GMT"),
                    ("Cache-Control", "public")
                ]
            ),
            seconds(10)
        );
    }

    #[test]
    fn ages() {
        let request_time = NOW + seconds(-20);
        let response_time = NOW + seconds(-18);
        let age = |headers: &[(&str, &str)]| calculate_age_at(&list(headers), request_time, response_time, NOW);
        // Without a date, the response is as old as it took to arrive, plus the time it was stored for.
        assert_eq!(age(&[]), seconds(20));
        assert_eq!(age(&[("Age", "100")]), seconds(120));
        assert_eq!(age(&[("Age", "bogus")]), seconds(20));
        assert_eq!(age(&[("Date", "Thu, 03 Dec 2026 01:00:45 GMT")]), seconds(78));
        assert_eq!(age(&[("Date", "Thu, 03 Dec 2026 01:02:45 GMT")]), seconds(20));
    }

    #[test]
    fn lifetime_statuses() {
        let status = |request: &[(&str, &str)], response: &[(&str, &str)], freshness_lifetime, current_age| {
            cache_lifetime_status(
                &list(request),
                &list(response),
                seconds(freshness_lifetime),
                seconds(current_age),
            )
        };
        let validator = ("ETag", "\"a\"");
        let max_age = ("Cache-Control", "max-age=60");

        assert_eq!(status(&[], &[max_age], 60, 10), CacheLifetimeStatus::Fresh);
        assert_eq!(status(&[], &[max_age], 60, 60), CacheLifetimeStatus::Expired);
        assert_eq!(
            status(&[], &[max_age, validator], 60, 60),
            CacheLifetimeStatus::MustRevalidate
        );
        assert_eq!(status(&[], &[], 0, 10), CacheLifetimeStatus::Expired);
        assert_eq!(status(&[], &[validator], 0, 10), CacheLifetimeStatus::MustRevalidate);

        let no_cache = ("Cache-Control", "no-cache");
        assert_eq!(status(&[], &[no_cache], 60, 10), CacheLifetimeStatus::Expired);
        assert_eq!(
            status(&[], &[no_cache, validator], 60, 10),
            CacheLifetimeStatus::MustRevalidate
        );
        assert_eq!(
            status(&[no_cache], &[max_age, validator], 60, 10),
            CacheLifetimeStatus::MustRevalidate
        );
        assert_eq!(
            status(&[("Pragma", "no-cache")], &[max_age, validator], 60, 10),
            CacheLifetimeStatus::MustRevalidate
        );
        assert_eq!(
            status(&[("Pragma", "no-cache"), max_age], &[max_age, validator], 60, 10),
            CacheLifetimeStatus::Fresh
        );

        assert_eq!(
            status(&[("Cache-Control", "max-age=0")], &[max_age, validator], 60, 0),
            CacheLifetimeStatus::MustRevalidate
        );
        assert_eq!(
            status(&[("Cache-Control", "min-fresh=55")], &[max_age, validator], 60, 10),
            CacheLifetimeStatus::Expired
        );
        assert_eq!(
            status(&[("Cache-Control", "min-fresh=50")], &[max_age, validator], 60, 10),
            CacheLifetimeStatus::Fresh
        );

        assert_eq!(
            status(&[("Cache-Control", "max-stale")], &[max_age], 60, 1000),
            CacheLifetimeStatus::Fresh
        );
        assert_eq!(
            status(&[("Cache-Control", "max-stale=10")], &[max_age], 60, 65),
            CacheLifetimeStatus::Fresh
        );
        assert_eq!(
            status(&[("Cache-Control", "max-stale=10")], &[max_age], 60, 70),
            CacheLifetimeStatus::Expired
        );
        let must_revalidate = ("Cache-Control", "max-age=60, must-revalidate");
        assert_eq!(
            status(&[("Cache-Control", "max-stale")], &[must_revalidate, validator], 60, 70),
            CacheLifetimeStatus::MustRevalidate
        );

        let stale_while_revalidate = ("Cache-Control", "max-age=60, stale-while-revalidate=30");
        assert_eq!(
            status(&[], &[stale_while_revalidate, validator], 60, 70),
            CacheLifetimeStatus::StaleWhileRevalidate
        );
        assert_eq!(
            status(&[], &[stale_while_revalidate], 60, 70),
            CacheLifetimeStatus::Expired
        );
        assert_eq!(
            status(&[], &[stale_while_revalidate, validator], 60, 90),
            CacheLifetimeStatus::MustRevalidate
        );
        assert_eq!(
            status(
                &[],
                &[
                    (
                        "Cache-Control",
                        "max-age=60, stale-while-revalidate=30, must-revalidate"
                    ),
                    validator
                ],
                60,
                70
            ),
            CacheLifetimeStatus::MustRevalidate
        );
    }

    #[test]
    fn freshening() {
        let can_freshen = |stored: &[(&str, &str)], not_modified: &[(&str, &str)]| {
            can_freshen_stored_response(&list(stored), &list(not_modified))
        };
        assert!(can_freshen(&[], &[]));
        assert!(can_freshen(&[("ETag", "\"a\"")], &[]));
        assert!(can_freshen(&[("ETag", "\"a\"")], &[("ETag", "\"a\"")]));
        assert!(!can_freshen(&[("ETag", "\"a\"")], &[("ETag", "\"b\"")]));
        assert!(!can_freshen(&[], &[("ETag", "\"a\"")]));
        assert!(!can_freshen(&[("ETag", "W/\"a\"")], &[("ETag", "\"a\"")]));
        assert!(can_freshen(&[("ETag", "\"a\"")], &[("ETag", "W/\"a\"")]));
        assert!(can_freshen(&[("ETag", "W/\"a\"")], &[("ETag", "W/\"a\"")]));
        assert!(can_freshen(&[("Last-Modified", "x")], &[("Last-Modified", "x")]));
        assert!(!can_freshen(&[("Last-Modified", "x")], &[("Last-Modified", "y")]));
        assert!(!can_freshen(&[], &[("Last-Modified", "y")]));
        assert!(can_freshen(&[("Vary", "Accept")], &[("Vary", "accept")]));
        assert!(!can_freshen(&[("Vary", "Accept")], &[("Vary", "Origin")]));
        assert!(can_freshen(&[("Vary", "Accept")], &[]));
    }

    #[test]
    fn updating_header_fields() {
        let mut stored_headers = list(&[
            ("Content-Length", "10"),
            ("Content-Type", "text/html"),
            ("Vary", "Accept"),
            ("X-A", "1"),
            ("x-a", "2"),
            ("X-B", "3"),
        ]);
        update_header_fields(
            &mut stored_headers,
            &list(&[
                ("Connection", "X-Hop"),
                ("X-Hop", "h"),
                ("Content-Length", "0"),
                ("Content-Type", "text/plain"),
                ("Content-Encoding", "gzip"),
                ("Vary", "Origin"),
                ("Set-Cookie", "a=b"),
                ("x-a", "4"),
                ("X-A", "5"),
                ("X-C", "6"),
            ]),
        );
        assert_eq!(
            stored_headers,
            list(&[
                ("Content-Length", "10"),
                ("Content-Type", "text/html"),
                ("Vary", "Accept"),
                ("X-B", "3"),
                ("x-a", "4"),
                ("x-a", "5"),
                ("X-C", "6"),
            ])
        );
    }

    #[test]
    fn disk_cache_sizes() {
        assert_eq!(
            compute_maximum_disk_cache_size(100 * MIB, DEFAULT_MAXIMUM_DISK_CACHE_SIZE),
            80 * 1024 * 1024
        );
        assert_eq!(
            compute_maximum_disk_cache_size(GIB, DEFAULT_MAXIMUM_DISK_CACHE_SIZE),
            4 * 1024 * 1024 * 1024 / 10
        );
        assert_eq!(
            compute_maximum_disk_cache_size(100 * GIB, DEFAULT_MAXIMUM_DISK_CACHE_SIZE),
            5 * 1024 * 1024 * 1024
        );
        assert_eq!(compute_maximum_disk_cache_size(100 * GIB, MIB), 1024 * 1024);
        assert_eq!(compute_maximum_disk_cache_size(u64::MAX, u64::MAX), i64::MAX);
        assert_eq!(
            compute_maximum_disk_cache_entry_size(80 * 1024 * 1024),
            10 * 1024 * 1024
        );
        assert_eq!(compute_maximum_disk_cache_entry_size(i64::MAX), 256 * 1024 * 1024);
    }

    #[test]
    fn time_offsets_for_testing() {
        let headers = list(&[(TEST_CACHE_REQUEST_TIME_OFFSET, " -30 ")]);
        assert_eq!(compute_current_time_offset_for_testing(true, &headers), seconds(-30));
        assert_eq!(
            compute_current_time_offset_for_testing(false, &headers),
            Duration::zero()
        );
        assert_eq!(
            compute_current_time_offset_for_testing(true, &list(&[])),
            Duration::zero()
        );
    }

    #[cfg(any(feature = "disk-cache-keys", test))]
    #[test]
    fn cache_keys() {
        let partition: Vec<u16> = "https://example.com".encode_utf16().collect();
        let key = create_cache_key(&partition, b"https://example.com/a", b"GET");
        assert_eq!(key, create_cache_key(&partition, b"https://example.com/a", b"GET"));
        assert_ne!(key, create_cache_key(&partition, b"https://example.com/a", b"HEAD"));
        assert_ne!(key, create_cache_key(&partition, b"https://example.com/aG", b"ET"));
        assert_ne!(key, create_cache_key(&[], b"https://example.com/a", b"GET"));

        let response = list(&[("Vary", "Accept, X-Other")]);
        let vary_key = |request: &[(&str, &str)]| create_vary_key(&list(request), &response).unwrap();
        assert_eq!(create_vary_key(&list(&[]), &list(&[])), Some(CacheDigest::default()));
        assert_eq!(create_vary_key(&list(&[]), &list(&[("Vary", "*")])), None);
        assert_eq!(
            vary_key(&[("Accept", "a, B")]),
            vary_key(&[("accept", "b"), ("Accept", "A")])
        );
        assert_ne!(vary_key(&[("Accept", "a")]), vary_key(&[("Accept", "b")]));
        assert_ne!(vary_key(&[]), vary_key(&[("X-Other", "")]));
        assert_ne!(vary_key(&[("X-Other", "a")]), vary_key(&[("X-Other", "A")]));

        let path = path_for_cache_entry(std::path::Path::new("/cache"), &key, &CacheDigest::default());
        let name = path.file_name().unwrap().to_str().unwrap();
        assert_eq!(path.parent(), Some(std::path::Path::new("/cache")));
        assert_eq!(name.len(), 32);
        assert!(
            name.bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
        );
    }
}
