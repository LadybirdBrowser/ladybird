/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::collections::BTreeSet;

use ak::parse_ascii_digits;

use crate::http::{is_forbidden_method, is_header_name, is_http_tab_or_space, is_http_whitespace};

// https://fetch.spec.whatwg.org/#concept-header
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Header {
    pub name: Vec<u8>,
    pub value: Vec<u8>,
}

impl Header {
    pub fn new(name: impl Into<Vec<u8>>, value: impl Into<Vec<u8>>) -> Self {
        Self {
            name: name.into(),
            value: value.into(),
        }
    }

    // https://fetch.spec.whatwg.org/#extract-header-values
    pub fn extract_header_values(&self) -> Option<Vec<Vec<u8>>> {
        extract_header_values(&self.name, &self.value)
    }
}

pub(crate) fn is_one_of_ignoring_ascii_case(name: &[u8], candidates: &[&[u8]]) -> bool {
    candidates.iter().any(|candidate| name.eq_ignore_ascii_case(candidate))
}

fn trim(bytes: &[u8], is_trimmed: impl Fn(u8) -> bool) -> &[u8] {
    let start = bytes.iter().position(|&byte| !is_trimmed(byte)).unwrap_or(bytes.len());
    let end = bytes
        .iter()
        .rposition(|&byte| !is_trimmed(byte))
        .map_or(start, |position| position + 1);
    bytes.get(start..end).unwrap_or_default()
}

// https://www.rfc-editor.org/rfc/rfc9110.html#name-recipient-requirements
fn extract_token_headers(value: &[u8]) -> Option<Vec<Vec<u8>>> {
    let mut result = Vec::new();
    for part in value.split(|&byte| byte == b',') {
        let trimmed = trim(part, is_http_whitespace);
        if trimmed.is_empty() {
            continue;
        }
        if !is_header_name(trimmed) {
            return None;
        }
        result.push(trimmed.to_vec());
    }
    Some(result)
}

fn extract_serialized_policies(value: &[u8]) -> Vec<Vec<u8>> {
    value
        .split(|&byte| byte == b',')
        .map(|part| trim(part, |byte| matches!(byte, b'\t' | b'\n' | 0x0C | b'\r' | b' ')))
        .filter(|trimmed| !trimmed.is_empty())
        .map(<[u8]>::to_vec)
        .collect()
}

// https://fetch.spec.whatwg.org/#extract-header-values
pub fn extract_header_values(name: &[u8], value: &[u8]) -> Option<Vec<Vec<u8>>> {
    // NB: There is some specification work to try and rework this function, see: https://github.com/whatwg/fetch/issues/814

    // 1. If parsing header’s value, per the ABNF for header’s name, fails, then return failure.
    // 2. Return one or more values resulting from parsing header’s value, per the ABNF for header’s name.

    // ABNF taken from:
    //  * https://fetch.spec.whatwg.org/#http-new-header-syntax
    //  * https://httpwg.org/specs/rfc9110.html#field.accept-ranges

    // Access-Control-Expose-Headers = #field-name (field-name = token)
    // Access-Control-Allow-Headers  = #field-name (field-name = token)
    // Access-Control-Allow-Methods  = #method     (method = token)
    if is_one_of_ignoring_ascii_case(
        name,
        &[
            b"Access-Control-Expose-Headers",
            b"Access-Control-Allow-Headers",
            b"Access-Control-Allow-Methods",
        ],
    ) {
        return extract_token_headers(value);
    }

    // Access-Control-Request-Headers = 1#field-name      (field-name = token)
    // Accept-Ranges                  = acceptable-ranges (acceptable-ranges = 1#range-unit, range-unit = token)
    // Referrer-Policy                = 1#policy-token    (https://w3c.github.io/webappsec-referrer-policy/#referrer-policy-header)
    if is_one_of_ignoring_ascii_case(
        name,
        &[b"Access-Control-Request-Headers", b"Accept-Ranges", b"Referrer-Policy"],
    ) {
        return extract_token_headers(value).filter(|headers| !headers.is_empty());
    }

    // Content-Security-Policy             = 1#serialized-policy (https://w3c.github.io/webappsec-csp/#csp-header)
    // Content-Security-Policy-Report-Only = 1#serialized-policy (https://w3c.github.io/webappsec-csp/#cspro-header)
    if is_one_of_ignoring_ascii_case(
        name,
        &[b"Content-Security-Policy", b"Content-Security-Policy-Report-Only"],
    ) {
        // AD-HOC: A policy that does not match its ABNF is not a failure, as parsing a serialized CSP accepts any
        //         string. See https://github.com/w3c/webappsec-csp/issues/414
        return Some(extract_serialized_policies(value));
    }

    // FIXME: What other headers should we handle here (or elsewhere?)
    Some(vec![value.to_vec()])
}

// https://fetch.spec.whatwg.org/#forbidden-header-name
pub fn is_forbidden_request_header(name: &[u8], value: &[u8]) -> bool {
    // 1. If name is a byte-case-insensitive match for one of:
    // [...]
    // then return true.
    if is_one_of_ignoring_ascii_case(
        name,
        &[
            b"Accept-Charset",
            b"Accept-Encoding",
            b"Access-Control-Request-Headers",
            b"Access-Control-Request-Method",
            b"Connection",
            b"Content-Length",
            b"Cookie",
            b"Cookie2",
            b"Date",
            b"DNT",
            b"Expect",
            b"Host",
            b"Keep-Alive",
            b"Origin",
            b"Referer",
            b"Set-Cookie",
            b"TE",
            b"Trailer",
            b"Transfer-Encoding",
            b"Upgrade",
            b"Via",
        ],
    ) {
        return true;
    }

    // 2. If name when byte-lowercased starts with `proxy-` or `sec-`, then return true.
    let starts_with_ignoring_ascii_case = |prefix: &[u8]| {
        name.get(..prefix.len())
            .is_some_and(|start| start.eq_ignore_ascii_case(prefix))
    };
    if starts_with_ignoring_ascii_case(b"proxy-") || starts_with_ignoring_ascii_case(b"sec-") {
        return true;
    }

    // 3. If name is a byte-case-insensitive match for one of:
    // - `X-HTTP-Method`
    // - `X-HTTP-Method-Override`
    // - `X-Method-Override`
    // then:
    if is_one_of_ignoring_ascii_case(
        name,
        &[b"X-HTTP-Method", b"X-HTTP-Method-Override", b"X-Method-Override"],
    ) {
        // 1. Let parsedValues be the result of getting, decoding, and splitting value.
        let parsed_values = split_header_value(value, SplitMode::Plain);

        // 2. For each method of parsedValues: if the isomorphic encoding of method is a forbidden method, then return true.
        // NB: The values are kept as bytes, which are their isomorphic encodings.
        if parsed_values.iter().any(|method| is_forbidden_method(method)) {
            return true;
        }
    }

    // 4. Return false.
    false
}

// https://fetch.spec.whatwg.org/#forbidden-response-header-name
pub fn is_forbidden_response_header_name(header_name: &[u8]) -> bool {
    // A forbidden response-header name is a header name that is a byte-case-insensitive match for one of:
    // - `Set-Cookie`
    // - `Set-Cookie2`
    is_one_of_ignoring_ascii_case(header_name, &[b"Set-Cookie", b"Set-Cookie2"])
}

// https://infra.spec.whatwg.org/#isomorphic-decode
pub fn isomorphic_decode(bytes: &[u8]) -> String {
    bytes.iter().map(|&byte| char::from(byte)).collect()
}

// https://fetch.spec.whatwg.org/#collect-an-http-quoted-string
// NB: This is the algorithm without the extract-value flag, which returns the code points from positionStart to
//     position. It returns the position after them.
fn collect_an_http_quoted_string(input: &[u8], position_start: usize) -> usize {
    // 3. Assert: the code point at position within input is U+0022 (").
    assert_eq!(input.get(position_start), Some(&b'"'));

    // 4. Advance position by 1.
    let mut position = position_start + 1;

    // 5. While true:
    loop {
        // 1. Append the result of collecting a sequence of code points that are not U+0022 (") or U+005C (\) from
        //    input, given position, to value.
        while input.get(position).is_some_and(|&byte| byte != b'"' && byte != b'\\') {
            position += 1;
        }

        // 2. If position is past the end of input, then break.
        // 3. Let quoteOrBackslash be the code point at position within input.
        let Some(&quote_or_backslash) = input.get(position) else {
            break;
        };

        // 4. Advance position by 1.
        position += 1;

        // 5. If quoteOrBackslash is U+005C (\), then:
        if quote_or_backslash == b'\\' {
            // 1. If position is past the end of input, then append U+005C (\) to value and break.
            if position >= input.len() {
                break;
            }

            // 2. Append the code point at position within input to value.
            // 3. Advance position by 1.
            position += 1;
        }
        // 6. Otherwise:
        else {
            // 1. Assert: quoteOrBackslash is U+0022 (").
            // 2. Break.
            break;
        }
    }

    // 7. Return the code points from positionStart to position, inclusive, within input.
    position
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SplitMode {
    Plain,
    Link,
}

// https://fetch.spec.whatwg.org/#header-value-get-decode-and-split
// NB: The values are the isomorphic encodings of the strings of the algorithm, which only looks at ASCII code points.
fn split_header_value(input: &[u8], mode: SplitMode) -> Vec<Vec<u8>> {
    // 1. Let input be the result of isomorphic decoding value.
    // 2. Let position be a position variable for input, initially pointing at the start of input.
    let mut position = 0;

    // 3. Let values be a list of strings, initially « ».
    let mut values = Vec::new();

    // 4. Let temporaryValue be the empty string.
    let mut temporary_value = Vec::new();

    // 5. While true:
    loop {
        // 1. Append the result of collecting a sequence of code points that are not U+0022 (") or U+002C (,) from
        //    input, given position, to temporaryValue.
        // NOTE: The result might be the empty string.
        let start = position;
        while input
            .get(position)
            .is_some_and(|&byte| byte != b'"' && byte != b',' && !(mode == SplitMode::Link && byte == b'<'))
        {
            position += 1;
        }
        temporary_value.extend_from_slice(&input[start..position]);

        // 2. If position is not past the end of input and the code point at position within input is U+0022 ("):
        if input.get(position) == Some(&b'"') {
            // 1. Append the result of collecting an HTTP quoted string from input, given position, to temporaryValue.
            let end = collect_an_http_quoted_string(input, position);
            temporary_value.extend_from_slice(&input[position..end]);
            position = end;

            // 2. If position is not past the end of input, then continue.
            if position < input.len() {
                continue;
            }
        }
        // AD-HOC: For a link header, step 1 also stops at U+003C (<). Append the code points from there up to and
        //         including the next U+003E (>), and continue unless that reached the end of input.
        else if input.get(position) == Some(&b'<') {
            let start = position;
            while input.get(position).is_some_and(|&byte| byte != b'>') {
                position += 1;
            }
            if position < input.len() {
                position += 1;
            }
            temporary_value.extend_from_slice(&input[start..position]);
            if position < input.len() {
                continue;
            }
        }

        // 3. Remove all HTTP tab or space from the start and end of temporaryValue.
        // 4. Append temporaryValue to values.
        values.push(trim(&temporary_value, is_http_tab_or_space).to_vec());

        // 5. Set temporaryValue to the empty string.
        temporary_value.clear();

        // 6. If position is past the end of input, then return values.
        if position >= input.len() {
            return values;
        }

        // 7. Assert: the code point at position within input is U+002C (,).
        assert_eq!(input[position], b',');

        // 8. Advance position by 1.
        position += 1;
    }
}

// https://fetch.spec.whatwg.org/#header-value-get-decode-and-split
pub fn get_decode_and_split_header_value(value: &[u8]) -> Vec<String> {
    split_header_value(value, SplitMode::Plain)
        .iter()
        .map(|value| isomorphic_decode(value))
        .collect()
}

// https://fetch.spec.whatwg.org/#header-value-get-decode-and-split
// AD-HOC: This does not split at a comma within a link's <...> target, which a URL may contain.
pub fn get_decode_and_split_link_header_value(value: &[u8]) -> Vec<String> {
    split_header_value(value, SplitMode::Link)
        .iter()
        .map(|value| isomorphic_decode(value))
        .collect()
}

// https://fetch.spec.whatwg.org/#convert-header-names-to-a-sorted-lowercase-set
pub fn convert_header_names_to_a_sorted_lowercase_set<'a>(
    header_names: impl IntoIterator<Item = &'a [u8]>,
) -> Vec<Vec<u8>> {
    // 1. Let headerNamesSet be a new ordered set.
    // 2. For each name of headerNames, append the result of byte-lowercasing name to headerNamesSet.
    // 3. Return the result of sorting headerNamesSet in ascending order with byte less than.
    header_names
        .into_iter()
        .map(<[u8]>::to_ascii_lowercase)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

// https://fetch.spec.whatwg.org/#build-a-content-range
pub fn build_content_range(range_start: u64, range_end: u64, full_length: u64) -> Vec<u8> {
    // 1. Let contentRange be `bytes `.
    // 2. Append rangeStart, serialized and isomorphic encoded, to contentRange.
    // 3. Append 0x2D (-) to contentRange.
    // 4. Append rangeEnd, serialized and isomorphic encoded to contentRange.
    // 5. Append 0x2F (/) to contentRange.
    // 6. Append fullLength, serialized and isomorphic encoded to contentRange.
    // 7. Return contentRange.
    format!("bytes {range_start}-{range_end}/{full_length}").into_bytes()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RangeHeaderValue {
    pub start: Option<u64>,
    pub end: Option<u64>,
}

/// Takes the bytes at the start of `data` that match the predicate.
fn collect_while<'a>(data: &mut &'a [u8], predicate: impl Fn(u8) -> bool) -> &'a [u8] {
    let length = data.iter().position(|&byte| !predicate(byte)).unwrap_or(data.len());
    let (collected, rest) = data.split_at(length);
    *data = rest;
    collected
}

/// Takes the byte at the start of `data` if it is `expected`.
fn consume_specific(data: &mut &[u8], expected: u8) -> bool {
    let Some(rest) = data.strip_prefix(&[expected]) else {
        return false;
    };
    *data = rest;
    true
}

// https://fetch.spec.whatwg.org/#simple-range-header-value
pub fn parse_single_range_header_value(value: &[u8], allow_whitespace: bool) -> Option<RangeHeaderValue> {
    // 1. Let data be the isomorphic decoding of value.
    // NB: The algorithm only looks at ASCII code points, so it runs on the bytes.

    // 2. If data does not start with "bytes", then return failure.
    // 3. Let position be a position variable for data, initially pointing at the 5th code point of data.
    let mut data = value.strip_prefix(b"bytes")?;

    let skip_whitespace = |data: &mut &[u8]| {
        if allow_whitespace {
            collect_while(data, is_http_tab_or_space);
        }
    };

    // 4. If allowWhitespace is true, collect a sequence of code points that are HTTP tab or space, from data given position.
    skip_whitespace(&mut data);

    // 5. If the code point at position within data is not U+003D (=), then return failure.
    // 6. Advance position by 1.
    if !consume_specific(&mut data, b'=') {
        return None;
    }

    // 7. If allowWhitespace is true, collect a sequence of code points that are HTTP tab or space, from data given position.
    skip_whitespace(&mut data);

    // 8. Let rangeStart be the result of collecting a sequence of code points that are ASCII digits, from data given position.
    let range_start = collect_while(&mut data, |byte| byte.is_ascii_digit());

    // NB: A number that does not fit is the largest one that does, so that it stays a number.
    let interpret_as_decimal_number =
        |digits: &[u8]| (!digits.is_empty()).then(|| parse_ascii_digits::<u64>(digits, 10).unwrap_or(u64::MAX));

    // 9. Let rangeStartValue be rangeStart, interpreted as decimal number, if rangeStart is not the empty string;
    //    otherwise null.
    let range_start_value = interpret_as_decimal_number(range_start);

    // 10. If allowWhitespace is true, collect a sequence of code points that are HTTP tab or space, from data given position.
    skip_whitespace(&mut data);

    // 11. If the code point at position within data is not U+002D (-), then return failure.
    // 12. Advance position by 1.
    if !consume_specific(&mut data, b'-') {
        return None;
    }

    // 13. If allowWhitespace is true, collect a sequence of code points that are HTTP tab or space, from data given position.
    skip_whitespace(&mut data);

    // 14. Let rangeEnd be the result of collecting a sequence of code points that are ASCII digits, from data given position.
    let range_end = collect_while(&mut data, |byte| byte.is_ascii_digit());

    // 15. Let rangeEndValue be rangeEnd, interpreted as decimal number, if rangeEnd is not the empty string; otherwise null.
    let range_end_value = interpret_as_decimal_number(range_end);

    // 16. If position is not past the end of data, then return failure.
    if !data.is_empty() {
        return None;
    }

    // NB: The digits are compared, as two numbers that do not fit are no longer apart once interpreted.
    fn significant_digits(digits: &[u8]) -> (usize, &[u8]) {
        let leading_zero_count = digits.iter().take_while(|&&digit| digit == b'0').count();
        (digits.len() - leading_zero_count, &digits[leading_zero_count..])
    }

    match (range_start_value, range_end_value) {
        // 17. If rangeEndValue and rangeStartValue are null, then return failure.
        (None, None) => None,
        // 18. If rangeStartValue and rangeEndValue are numbers, and rangeStartValue is greater than rangeEndValue, then
        //     return failure.
        (Some(_), Some(_)) if significant_digits(range_start) > significant_digits(range_end) => None,
        // 19. Return (rangeStartValue, rangeEndValue).
        (start, end) => Some(RangeHeaderValue { start, end }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[allow(clippy::unnecessary_wraps)]
    fn values(values: &[&str]) -> Option<Vec<Vec<u8>>> {
        Some(values.iter().map(|value| value.as_bytes().to_vec()).collect())
    }

    #[test]
    fn extracts_token_lists() {
        for (name, needs_a_value) in [
            ("Access-Control-Expose-Headers", false),
            ("access-control-allow-headers", false),
            ("Access-Control-Allow-Methods", false),
            ("Access-Control-Request-Headers", true),
            ("Accept-Ranges", true),
            ("Referrer-Policy", true),
        ] {
            let extract = |value: &str| extract_header_values(name.as_bytes(), value.as_bytes());
            assert_eq!(extract("bb-8"), values(&["bb-8"]));
            assert_eq!(extract("bb-8, no"), values(&["bb-8", "no"]));
            assert_eq!(extract(" a ,, b\t"), values(&["a", "b"]));
            assert_eq!(extract("no no"), None);
            assert_eq!(extract(""), if needs_a_value { None } else { values(&[]) });
        }
    }

    #[test]
    fn extracts_serialized_policies_and_other_headers() {
        assert_eq!(
            extract_header_values(b"Content-Security-Policy", b" default-src 'self' ,\x0c, img-src * "),
            values(&["default-src 'self'", "img-src *"])
        );
        assert_eq!(extract_header_values(b"X-Other", b"a, b"), values(&["a, b"]));
    }

    #[test]
    fn forbidden_request_headers() {
        assert!(is_forbidden_request_header(b"cookie", b""));
        assert!(is_forbidden_request_header(b"Proxy-Authorization", b""));
        assert!(is_forbidden_request_header(b"SEC-fetch-mode", b""));
        assert!(!is_forbidden_request_header(b"Se", b""));
        assert!(!is_forbidden_request_header(b"X-Custom", b"TRACE"));
        assert!(is_forbidden_request_header(b"X-HTTP-Method", b"GET, trace"));
        assert!(!is_forbidden_request_header(
            b"X-HTTP-Method-Override",
            b"GET, \"TRACE\""
        ));
        assert!(!is_forbidden_request_header(b"X-Method-Override", b"PUT"));
        assert!(is_forbidden_response_header_name(b"set-cookie2"));
        assert!(!is_forbidden_response_header_name(b"set-cookie3"));
    }

    #[test]
    fn splits_header_values() {
        let split = |value: &str| get_decode_and_split_header_value(value.as_bytes());
        assert_eq!(split(""), [""]);
        assert_eq!(split("nosniff, "), ["nosniff", ""]);
        assert_eq!(split("text/html;\", x/x"), ["text/html;\", x/x"]);
        assert_eq!(split("x/x;test=\"hi\",y/y"), ["x/x;test=\"hi\"", "y/y"]);
        assert_eq!(split("x / x,,,1"), ["x / x", "", "", "1"]);
        assert_eq!(split("\"1,2\", 3"), ["\"1,2\"", "3"]);
        assert_eq!(split("\"a\\\",b\" , c"), ["\"a\\\",b\"", "c"]);
        assert_eq!(split("a\\"), ["a\\"]);
        assert_eq!(get_decode_and_split_header_value(b"\xe9, b"), ["\u{e9}", "b"]);
    }

    #[test]
    fn splits_link_header_values() {
        let split = |value: &str| get_decode_and_split_link_header_value(value.as_bytes());
        assert_eq!(
            split("<https://a.test/?a,b>; rel=preload, </c>; rel=\"x,y\""),
            ["<https://a.test/?a,b>; rel=preload", "</c>; rel=\"x,y\""]
        );
        assert_eq!(split("<a,b"), ["<a,b"]);
        assert_eq!(get_decode_and_split_header_value(b"<a,b>"), ["<a", "b>"]);
    }

    #[test]
    fn sorted_lowercase_set() {
        assert_eq!(
            convert_header_names_to_a_sorted_lowercase_set([b"B".as_slice(), b"a", b"b", b"A-c"]),
            [b"a".to_vec(), b"a-c".to_vec(), b"b".to_vec()]
        );
    }

    #[test]
    fn single_range_header_values() {
        let range = |start, end| Some(RangeHeaderValue { start, end });
        assert_eq!(
            parse_single_range_header_value(b"bytes=0-9", false),
            range(Some(0), Some(9))
        );
        assert_eq!(
            parse_single_range_header_value(b"bytes=5-", false),
            range(Some(5), None)
        );
        assert_eq!(
            parse_single_range_header_value(b"bytes=-5", false),
            range(None, Some(5))
        );
        assert_eq!(parse_single_range_header_value(b"bytes=-", false), None);
        assert_eq!(parse_single_range_header_value(b"bytes=9-0", false), None);
        assert_eq!(parse_single_range_header_value(b"bytes=0-9,", false), None);
        assert_eq!(parse_single_range_header_value(b"items=0-9", false), None);
        assert_eq!(parse_single_range_header_value(b"bytes = 0 - 9", false), None);
        assert_eq!(
            parse_single_range_header_value(b"bytes \t= 0 - 9", true),
            range(Some(0), Some(9))
        );
        assert_eq!(
            parse_single_range_header_value(b"bytes=99999999999999999999-5", false),
            None
        );
        assert_eq!(
            parse_single_range_header_value(b"bytes=5-99999999999999999999", false),
            range(Some(5), Some(u64::MAX))
        );
        assert_eq!(
            parse_single_range_header_value(b"bytes=18446744073709551617-18446744073709551616", false),
            None
        );
        assert_eq!(
            parse_single_range_header_value(b"bytes=007-10", false),
            range(Some(7), Some(10))
        );
        assert_eq!(build_content_range(0, 9, 100), b"bytes 0-9/100");
    }
}
