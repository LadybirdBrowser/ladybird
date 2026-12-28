/*
 * Copyright (c) 2026, Shannon Booth <shannon@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The basic URL parser. Find component boundaries before allocating since
//! the input can already be the complete serialization. Only normalization
//! and resolving a base URL require constructing a new string.

mod authority;
mod path;
mod preprocess;
mod setters;

use std::borrow::Cow;

use encoding_rs::{Encoding, UTF_8};

use super::{ParsedUrl, SchemeType, State, URL_OFFSET_NONE, Url, UrlComponents, UrlInput, UrlRef};
use crate::textcodec::get_output_encoding;

use super::host::parse_host_into;
use super::percent_encoding::{PercentEncodeSet, percent_encode_input_into};
use super::{ExcludeFragment, HostKind, is_special_scheme};
use authority::file_url;
use preprocess::InputBuffer;
pub(super) use setters::basic_parse_with_state_override;

#[cfg(feature = "debug-validation-errors")]
fn starts_with_two_ascii_hex_digits(remaining: UrlInput<'_>) -> bool {
    let mut characters = remaining.chars().skip(1);
    characters.next().is_some_and(|character| character.is_ascii_hexdigit())
        && characters.next().is_some_and(|character| character.is_ascii_hexdigit())
}

// https://url.spec.whatwg.org/#validation-error
pub(super) fn report_validation_error(state: State, pointer: usize, code_point: Option<char>, message: &str) {
    #[cfg(not(feature = "debug-validation-errors"))]
    let _ = (state, pointer, code_point, message);

    #[cfg(feature = "debug-validation-errors")]
    {
        let rendered_code_point = code_point
            .map(|code_point| format!("{code_point:?}"))
            .unwrap_or_else(|| "EOF".to_string());
        ak::warnln!(
            "URL validation error: state={state:?} pointer={pointer} code_point={rendered_code_point} message={message}"
        );
    }
}

// https://infra.spec.whatwg.org/#c0-control-or-space
pub(super) fn is_ascii_c0_control_or_space(code_point: char) -> bool {
    code_point <= ' '
}

// https://url.spec.whatwg.org/#url-code-points
#[cfg(feature = "debug-validation-errors")]
fn is_url_code_point(code_point: char) -> bool {
    // The URL code points are ASCII alphanumeric, U+0021 (!), U+0024 ($), U+0026 (&),
    // U+0027 ('), U+0028 LEFT PARENTHESIS, U+0029 RIGHT PARENTHESIS, U+002A (*),
    // U+002B (+), U+002C (,), U+002D (-), U+002E (.), U+002F (/), U+003A (:),
    // U+003B (;), U+003D (=), U+003F (?), U+0040 (@), U+005F (_), U+007E (~), and code
    // points in the range U+00A0 to U+10FFFD, inclusive, excluding surrogates and
    // noncharacters.
    code_point.is_ascii() && is_ascii_url_code_point_byte(code_point as u8)
}

#[cfg(feature = "debug-validation-errors")]
#[inline]
fn is_ascii_url_code_point_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric()
        || matches!(
            byte,
            b'!' | b'$'
                | b'&'
                | b'\''
                | b'('
                | b')'
                | b'*'
                | b'+'
                | b','
                | b'-'
                | b'.'
                | b'/'
                | b':'
                | b';'
                | b'='
                | b'?'
                | b'@'
                | b'_'
                | b'~'
        )
}

#[cfg(feature = "debug-validation-errors")]
fn validate_url_units(input: UrlInput<'_>, state: State, pointer: usize) {
    for (offset, character) in input.char_indices() {
        if state == State::OpaquePath && character == ' ' {
            continue;
        }
        if (!is_url_code_point(character) && character != '%')
            || (character == '%' && !starts_with_two_ascii_hex_digits(input.suffix(offset)))
        {
            report_validation_error(state, pointer + offset, Some(character), "invalid-URL-unit");
        }
    }
}

// https://url.spec.whatwg.org/#single-dot-path-segment
pub fn is_single_dot_path_segment(input: &[u8]) -> bool {
    // A single-dot URL path segment is a URL path segment that is "." or an ASCII case-insensitive match for "%2e".
    input == b"." || input.eq_ignore_ascii_case(b"%2e")
}

// https://url.spec.whatwg.org/#double-dot-path-segment
pub fn is_double_dot_path_segment(input: &[u8]) -> bool {
    // A double-dot URL path segment is a URL path segment that is ".." or an ASCII case-insensitive match for
    // ".%2e", "%2e.", or "%2e%2e".
    input == b".."
        || input.eq_ignore_ascii_case(b".%2e")
        || input.eq_ignore_ascii_case(b"%2e.")
        || input.eq_ignore_ascii_case(b"%2e%2e")
}

// https://url.spec.whatwg.org/#start-with-a-windows-drive-letter
fn starts_with_windows_drive_letter(input: &str) -> bool {
    matches!(input.as_bytes(), [first, b':' | b'|', rest @ ..]
        if first.is_ascii_alphabetic() && matches!(rest.first(), None | Some(b'/' | b'\\' | b'?' | b'#')))
}

// Consume one path separator following a special authority.
#[inline]
fn strip_slash(text: &str) -> &str {
    if matches!(text.as_bytes().first(), Some(b'/' | b'\\')) {
        &text[1..]
    } else {
        text
    }
}

#[inline(always)]
fn parse_port(input: UrlInput<'_>) -> Option<(usize, u16)> {
    #[inline]
    fn parse<T: Copy + Into<u32>>(units: &[T], mut value: u32, skip: usize) -> Option<(usize, u16)> {
        for (i, &unit) in units.iter().enumerate() {
            let digit = unit.into().wrapping_sub(u32::from(b'0'));
            if digit > 9 {
                return Some((skip + i, value as u16));
            }
            value = value * 10 + digit;
            if value > u32::from(u16::MAX) {
                return None;
            }
        }
        Some((units.len() + skip, value as u16))
    }
    let bytes = match input {
        UrlInput::Utf8(input) => input.as_bytes(),
        UrlInput::Latin1(input) => input,
        UrlInput::Utf16(input) => return parse(input, 0, 0),
    };
    if let Some((chunk, rest)) = bytes.split_first_chunk::<4>() {
        let v = u32::from_le_bytes(*chunk);
        let digits = v.wrapping_sub(0x30303030);
        let invalid = (digits | v.wrapping_add(0x46464646)) & 0x80808080;
        if invalid == 0 {
            let pairs = ((digits & 0xff00ff) * 10) + ((digits >> 8) & 0xff00ff);
            let mut rest = rest;
            if digits == 0 {
                while let Some(tail) = rest.strip_prefix(b"00000000") {
                    rest = tail;
                }
            }
            return parse(rest, (pairs & 255) * 100 + (pairs >> 16), bytes.len() - rest.len());
        }
        if invalid & 0xffff == 0 {
            let pair = (digits & 255) * 10 + ((digits >> 8) & 255);
            if invalid & 0xff0000 != 0 {
                return Some((2, pair as u16));
            }
            return Some((3, (pair * 10 + ((digits >> 16) & 255)) as u16));
        }
    }
    parse(bytes, 0, 0)
}

#[derive(Clone, Copy)]
pub(super) struct Parser {
    #[cfg(feature = "debug-validation-errors")]
    input_length: usize,
    encoding: &'static Encoding,
}

#[inline]
fn output_encoding(label: Option<&str>) -> &'static Encoding {
    match label {
        None | Some("utf-8" | "UTF-8") => UTF_8,
        Some(label) => lookup_encoding(label),
    }
}

#[inline(never)]
fn lookup_encoding(label: &str) -> &'static Encoding {
    get_output_encoding(Encoding::for_label(label.as_bytes()).expect("URL encoding should be a valid encoding label"))
}

#[inline(always)]
pub(super) fn basic_parse<'a>(
    input: UrlInput<'a>,
    base_url: Option<UrlRef<'_>>,
    encoding: Option<&str>,
) -> Option<ParsedUrl<'a>> {
    let parser = Parser::new(encoding);
    let base_url = base_url.as_ref();
    let url = match input {
        UrlInput::Utf8(input) => parser.parse(input, base_url),
        _ => parser.parse_buffer(input.to_utf8()?, base_url),
    };
    #[cfg(debug_assertions)]
    if let Some(url) = &url {
        url.verify_invariants();
    }
    url
}

fn owned<'a>(url: Url) -> ParsedUrl<'a> {
    ParsedUrl {
        serialization: Cow::Owned(url.serialization),
        components: url.components,
        blob_url_entry: (),
    }
}

// AD-HOC: Component offsets are 32-bit, so longer URLs are treated as failure.
fn exceeds_maximum_length(url: &Url) -> bool {
    url.as_str().len() > u32::MAX as usize
}

#[cfg(feature = "debug-validation-errors")]
impl Parser {
    fn error(self, state: State, remaining: &str, message: &str) {
        report_validation_error(
            state,
            self.input_length - remaining.len(),
            remaining.chars().next(),
            message,
        );
    }

    fn validate_tail<const OVERRIDE: bool>(self, mut text: &str, mut state: State, special: bool) {
        if matches!(state, State::Path | State::OpaquePath) {
            let end = if OVERRIDE && state == State::Path {
                text.len()
            } else {
                text.find(['?', '#']).unwrap_or(text.len())
            };
            let mut start = 0;
            if special && state == State::Path {
                for (i, _) in text[..end].match_indices('\\') {
                    validate_url_units(text[start..i].into(), state, self.input_length - text.len() + start);
                    self.error(state, &text[i..], "invalid-reverse-solidus");
                    start = i + 1;
                }
            }
            validate_url_units(text[start..end].into(), state, self.input_length - text.len() + start);
            if end == text.len() {
                return;
            }
            state = if text.as_bytes()[end] == b'?' {
                State::Query
            } else {
                State::Fragment
            };
            text = &text[end + 1..];
        }
        if !OVERRIDE
            && state == State::Query
            && let Some((query, fragment)) = text.split_once('#')
        {
            validate_url_units(query.into(), state, self.input_length - text.len());
            state = State::Fragment;
            text = fragment;
        }
        validate_url_units(text.into(), state, self.input_length - text.len());
    }
}

impl Parser {
    #[inline]
    pub(super) fn new(encoding: Option<&str>) -> Self {
        Self {
            #[cfg(feature = "debug-validation-errors")]
            input_length: 0,
            encoding: output_encoding(encoding),
        }
    }

    fn parse_buffer<'a>(self, text: String, base: Option<&UrlRef<'_>>) -> Option<ParsedUrl<'a>> {
        let url = self.parse(&text, base)?;
        let components = url.components;
        let text = match url.serialization {
            Cow::Borrowed(_) => text,
            Cow::Owned(output) => output,
        };
        Some(ParsedUrl {
            serialization: Cow::Owned(text),
            components,
            blob_url_entry: (),
        })
    }

    #[inline]
    fn parse<'a>(self, text: &'a str, base: Option<&UrlRef<'_>>) -> Option<ParsedUrl<'a>> {
        if text.len() >= URL_OFFSET_NONE as usize {
            return None;
        }
        let parser = Self {
            #[cfg(feature = "debug-validation-errors")]
            input_length: text.len(),
            ..self
        };
        if matches!(text.as_bytes().first(), Some(0..=32)) {
            return parser.parse_trimmed(text, base);
        }
        if base.is_some() {
            return self.parse_with_base(text, base);
        }
        parser.parse_other_schemes(text, base)
    }

    fn parse_other_schemes<'a>(self, text: &'a str, base: Option<&UrlRef<'_>>) -> Option<ParsedUrl<'a>> {
        // A nonempty reference to an opaque base needs either its own scheme
        // or a fragment. Leading controls may still be trimmed.
        if text
            .as_bytes()
            .first()
            .is_none_or(|b| *b > b' ' && !b.is_ascii_alphabetic())
            && base.is_none_or(|base| base.has_opaque_path())
        {
            return None;
        }
        let bytes = text.as_bytes();
        // A reference without a scheme can stop at the first non-scheme
        // character, unless preprocessing could remove it.
        if bytes.first().is_some_and(u8::is_ascii_alphabetic) {
            let (end, mixed) = super::scan::scheme_end(bytes);
            match bytes.get(end) {
                Some(b':') => {
                    return self.parse_other(text, end, mixed);
                }
                // Recheck the scheme only if it can end with a colon.
                Some(b'\t' | b'\n' | b'\r') => {
                    let rest = &bytes[end + 1..];
                    if rest.get(super::scan::RAW_SCHEME_END.find_short(rest)) == Some(&b':') {
                        return self.preprocess(text, end, base);
                    }
                }
                _ => (),
            }
        }
        None
    }

    // https://url.spec.whatwg.org/#scheme-state
    fn parse_other<'a>(self, text: &'a str, scheme_end: usize, mixed: bool) -> Option<ParsedUrl<'a>> {
        let scheme = &text[..scheme_end];
        let raw = &text[scheme_end + 1..];
        let scheme_type = if mixed {
            match scheme.len() {
                2 if scheme.eq_ignore_ascii_case("ws") => SchemeType::Ws,
                3 if scheme.eq_ignore_ascii_case("wss") => SchemeType::Wss,
                3 if scheme.eq_ignore_ascii_case("ftp") => SchemeType::Ftp,
                4 if scheme.eq_ignore_ascii_case("file") => SchemeType::File,
                4 if scheme.eq_ignore_ascii_case("http") => SchemeType::Http,
                5 if scheme.eq_ignore_ascii_case("https") => SchemeType::Https,
                _ => SchemeType::NotSpecial,
            }
        } else {
            SchemeType::from_scheme(scheme)
        };
        let mut buffer = InputBuffer::new();
        if scheme_type == SchemeType::NotSpecial && !raw.starts_with("//") {
            // For a non-special URL without an authority the path scan also
            // detects all characters that preprocessing would remove.
            let start = scheme_end + 1;
            let raw = super::scan::trim_end_controls(raw);
            let rooted = raw.starts_with('/');
            let tail = if rooted { &raw[1..] } else { raw };
            let mut components = UrlComponents {
                scheme_end: scheme_end as u32,
                username_end: start as u32,
                host_start: start as u32,
                host_end: start as u32,
                path_start: start as u32,
                has_opaque_path: !rooted,
                ..UrlComponents::default()
            };
            if self
                .scan_suffix(tail.as_bytes(), start + usize::from(rooted), &mut components)
                .is_some()
            {
                let mut serialization = if start + raw.len() == text.len() {
                    Cow::Borrowed(text)
                } else {
                    #[cfg(feature = "debug-validation-errors")]
                    self.error(State::SchemeStart, &text[start + raw.len()..], "invalid-URL-unit");
                    Cow::Owned(text[..start + raw.len()].to_owned())
                };
                if mixed {
                    serialization.to_mut()[..scheme_end].make_ascii_lowercase();
                }
                return Some(ParsedUrl {
                    serialization,
                    components,
                    blob_url_entry: (),
                });
            }
            let cleaned = self.clean_suffix(tail, &mut buffer);
            let rest = cleaned.as_ref();
            // Removing a tab can expose the second slash of an authority.
            let mut url = if rooted {
                if let Some(authority) = rest.strip_prefix('/') {
                    return self.parse_authority_url(None, scheme, scheme_type, authority);
                }
                self.normalize(&text[..start], rest, components, State::Path)?
            } else if let Some(path) = rest.strip_prefix('/') {
                if let Some(authority) = path.strip_prefix('/') {
                    return self.parse_authority_url(None, scheme, scheme_type, authority);
                }
                components.has_opaque_path = false;
                self.normalize(&text[..start], path, components, State::Path)?
            } else {
                self.normalize(&text[..start], rest, components, State::OpaquePath)?
            };
            if mixed {
                url.serialization.to_mut()[..scheme_end].make_ascii_lowercase();
            }
            return Some(url);
        }
        let cleaned = self.clean_suffix(raw, &mut buffer);
        let unchanged = !mixed && cleaned.len() == raw.len();
        let rest = cleaned.as_ref();
        if let Some(authority) = rest.strip_prefix("//") {
            return self.parse_authority_url(unchanged.then_some(text), scheme, scheme_type, authority);
        }
        #[cfg(feature = "debug-validation-errors")]
        {
            let state = if scheme_type == SchemeType::File {
                State::Scheme
            } else {
                State::SpecialAuthoritySlashes
            };
            self.error(state, rest, "special-scheme-missing-following-solidus");
        }
        match scheme_type {
            SchemeType::File => {
                if rest.len() >= 2 && rest.as_bytes()[..2].iter().all(|&b| matches!(b, b'/' | b'\\')) {
                    return self.parse_authority_url(None, "file", scheme_type, &rest[2..]);
                }
                let url = file_url(rest);
                self.finish_url(url, rest)
            }
            _ => {
                // https://url.spec.whatwg.org/#special-relative-or-authority-state
                self.special_network(rest, scheme_type)
            }
        }
    }

    fn parse_with_base<'a>(self, text: &str, base: Option<&UrlRef<'_>>) -> Option<ParsedUrl<'a>> {
        let input = UrlInput::Utf8(text);
        let mut url = Url {
            serialization: String::with_capacity(text.len() + base.map_or(0, |base| base.as_str().len())),
            ..Url::default()
        };
        if !run_basic_url_parser(input, &mut url, base.copied(), self.encoding, None) || exceeds_maximum_length(&url) {
            return None;
        }
        url.update_empty_first_segment_marker();
        Some(owned(url))
    }
}
fn preprocess_input(input: UrlInput<'_>, url_is_given: bool) -> (UrlInput<'_>, Option<Vec<u16>>) {
    let input = if url_is_given { input } else { input.trim_ascii_c0() };
    let cleaned = input.find_ascii(|byte| matches!(byte, b'\t' | b'\n' | b'\r')).map(|_| {
        let mut output = Vec::new();
        for character in input
            .chars()
            .filter(|character| !matches!(character, '\t' | '\n' | '\r'))
        {
            output.extend_from_slice(character.encode_utf16(&mut [0; 2]));
        }
        output
    });
    (input, cleaned)
}

// https://url.spec.whatwg.org/#start-with-a-windows-drive-letter
fn starts_with_windows_drive_letter_input(input: UrlInput<'_>) -> bool {
    // A string starts with a Windows drive letter if all of the following are true:

    // * its length is greater than or equal to 2
    let mut code_points = input.chars();
    let Some(first) = code_points.next() else {
        return false;
    };
    let Some(second) = code_points.next() else {
        return false;
    };

    // * its first two code points are a Windows drive letter
    if !first.is_ascii_alphabetic() || !matches!(second, ':' | '|') {
        return false;
    }

    // * its length is 2 or its third code point is U+002F (/), U+005C (\), U+003F (?), or U+0023 (#).
    match code_points.next() {
        None => true,
        Some(third) => matches!(third, '/' | '\\' | '?' | '#'),
    }
}

fn is_windows_drive_letter_input(input: UrlInput<'_>) -> bool {
    // A Windows drive letter is two code points, of which the first is an ASCII alpha and the second is either U+003A (:) or U+007C (|).
    let mut code_points = input.chars();
    matches!(
        (code_points.next(), code_points.next(), code_points.next()),
        (Some(first), Some(':' | '|'), None) if first.is_ascii_alphabetic()
    )
}

// https://url.spec.whatwg.org/#normalized-windows-drive-letter
pub(super) fn is_normalized_windows_drive_letter(input: &str) -> bool {
    // A normalized Windows drive letter is a Windows drive letter of which the second code point is U+003A (:).
    let bytes = input.as_bytes();
    bytes.len() == 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

// https://url.spec.whatwg.org/#shorten-a-urls-path
fn shorten_urls_path(url: &mut Url) {
    // 1. Assert: url does not have an opaque path.
    assert!(!url.has_opaque_path());

    // 2. Let path be url’s path.
    // NB: The path being shortened is always at the end of url's serialization.
    let path_start = url.components.path_start as usize;
    let path = &url.serialization[path_start..];

    // 3. If url’s scheme is "file", path’s size is 1, and path[0] is a normalized Windows drive letter, then return.
    if url.scheme_type() == SchemeType::File && path.len() == 3 && is_normalized_windows_drive_letter(&path[1..]) {
        return;
    }

    // 4. Remove path’s last item, if any.
    if let Some(last_segment_start) = path.rfind('/') {
        url.serialization.truncate(path_start + last_segment_start);
    }
}

// https://url.spec.whatwg.org/#concept-basic-url-parser
fn run_basic_url_parser(
    input: UrlInput<'_>,
    url: &mut Url,
    base_url: Option<UrlRef<'_>>,
    encoding: &'static Encoding,
    state_override: Option<State>,
) -> bool {
    let url_is_given = state_override.is_some();

    // 1. If url is not given:
    if !url_is_given {
        // 1. Set url to a new URL.
        // NB: basic_parse() passes a new URL.

        // 2. If input contains any leading or trailing C0 control or space, invalid-URL-unit validation error.
        // 3. Remove any leading and trailing C0 control or space from input.
        if input.trim_ascii_c0().len() != input.len() {
            report_validation_error(State::SchemeStart, 0, input.chars().next(), "invalid-URL-unit");
        }
    }

    // 2. If input contains any ASCII tab or newline, invalid-URL-unit validation error.
    // 3. Remove all ASCII tab or newline from input.
    let (trimmed_input, cleaned_input) = preprocess_input(input, url_is_given);
    let processed_input = cleaned_input.as_deref().map(UrlInput::Utf16).unwrap_or(trimmed_input);

    // 4. Let state be state override if given, or scheme start state otherwise.
    let mut state = state_override.unwrap_or(State::SchemeStart);

    // 6. Let buffer be the empty string.
    // NB: Only the scheme and port states use buffer. The host states borrow a range of input, and the path state
    //     writes buffer in place, after the U+002F (/) that precedes it in url's serialization.
    let mut buffer = String::new();
    let mut buffer_start = None;
    let mut host = String::new();

    // 7. Let atSignSeen, insideBrackets, and passwordTokenSeen be false.
    let mut inside_brackets = false;
    let mut at_sign_seen = false;
    let mut password_token_seen = false;

    // 8. Let pointer be a pointer for input.
    let mut pointer = 0usize;

    // 9. Keep running the following state machine by switching on state.
    //    If after a run pointer points to the EOF code point, go to the next step.
    //    Otherwise, increase pointer by 1 and continue with the state machine.
    loop {
        let remaining = if pointer < processed_input.len() {
            processed_input.suffix(pointer)
        } else {
            processed_input.suffix(processed_input.len())
        };
        let code_point = remaining.first_code_point();
        let remaining_after_code_point = || {
            code_point
                .map(|code_point| remaining.suffix(remaining.char_length(code_point)))
                .unwrap_or(remaining)
        };

        match state {
            // -> scheme start state, https://url.spec.whatwg.org/#scheme-start-state
            State::SchemeStart => {
                // 1. If c is an ASCII alpha, append c, lowercased, to buffer, and set state to scheme state.
                if let Some(code_point) = code_point.filter(|code_point| code_point.is_ascii_alphabetic()) {
                    buffer.push(code_point.to_ascii_lowercase());
                    state = State::Scheme;
                }
                // 2. Otherwise, if state override is not given, set state to no scheme state and decrease pointer by 1.
                else if state_override.is_none() {
                    state = State::NoScheme;
                    continue;
                }
                // 3. Otherwise, return failure.
                else {
                    return false;
                }
            }
            // -> scheme state, https://url.spec.whatwg.org/#scheme-state
            State::Scheme => {
                // 1. If c is an ASCII alphanumeric, U+002B (+), U+002D (-), or U+002E (.), append c, lowercased, to buffer.
                if code_point.is_some_and(|code_point| {
                    code_point.is_ascii_alphanumeric() || matches!(code_point, '+' | '-' | '.')
                }) {
                    // OPTIMIZATION: Append the run of ASCII scheme code points starting at c in bulk.
                    let prefix_length = remaining
                        .ascii_prefix_length(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'-' | b'.'));
                    remaining.slice(0..prefix_length).append_ascii_lowercase_to(&mut buffer);
                    pointer += prefix_length;
                    continue;
                }
                // 2. Otherwise, if c is U+003A (:), then:
                else if code_point == Some(':') {
                    // 1. If state override is given, then:
                    if state_override.is_some() {
                        // 1. If url’s scheme is a special scheme and buffer is not a special scheme, then return.
                        if url.is_special() && !is_special_scheme(buffer.as_bytes()) {
                            return true;
                        }

                        // 2. If url’s scheme is not a special scheme and buffer is a special scheme, then return.
                        if !url.is_special() && is_special_scheme(buffer.as_bytes()) {
                            return true;
                        }

                        // 3. If url includes credentials or has a non-null port, and buffer is "file", then return.
                        if (url.includes_credentials() || url.port().is_some()) && buffer == "file" {
                            return true;
                        }

                        // 4. If url’s scheme is "file" and its host is an empty host, then return.
                        if url.scheme_type() == SchemeType::File && url.has_empty_host() {
                            return true;
                        }
                    }

                    // 2. Set url’s scheme to buffer.
                    if state_override.is_some() {
                        url.set_scheme(&buffer);
                    } else {
                        url.append_scheme(&buffer);
                    }

                    // 3. If state override is given, then:
                    if state_override.is_some() {
                        // 1. If url’s port is url’s scheme’s default port, then set url’s port to null.
                        if url.port().is_some() && url.port() == url.scheme_type().default_port() {
                            url.set_port(None);
                        }

                        // 2. Return.
                        return true;
                    }

                    // 4. Set buffer to the empty string.
                    buffer.clear();

                    // 5. If url’s scheme is "file", then:
                    if url.scheme_type() == SchemeType::File {
                        // 1. If remaining does not start with "//", special-scheme-missing-following-solidus validation error.
                        if !remaining_after_code_point().starts_with("//") {
                            report_validation_error(
                                State::Scheme,
                                pointer,
                                code_point,
                                "special-scheme-missing-following-solidus",
                            );
                        }

                        // 2. Set state to file state.
                        state = State::File;
                    }
                    // 6. Otherwise, if url is special, base is non-null, and base’s scheme is url’s scheme:
                    else if url.is_special() && base_url.is_some_and(|base_url| base_url.scheme() == url.scheme()) {
                        // 1. Assert: base is special (and therefore does not have an opaque path).
                        assert!(base_url.unwrap().is_special());

                        // 2. Set state to special relative or authority state.
                        state = State::SpecialRelativeOrAuthority;
                    }
                    // 7. Otherwise, if url is special, set state to special authority slashes state.
                    else if url.is_special() {
                        state = State::SpecialAuthoritySlashes;
                    }
                    // 8. Otherwise, if remaining starts with an U+002F (/), set state to path or authority state and
                    //    increase pointer by 1.
                    else if remaining_after_code_point().starts_with("/") {
                        state = State::PathOrAuthority;
                        pointer += 1;
                    }
                    // 9. Otherwise, set url’s path to the empty string and set state to opaque path state.
                    else {
                        url.start_opaque_path();
                        state = State::OpaquePath;
                    }
                }
                // 3. Otherwise, if state override is not given, set buffer to the empty string, state to no scheme state,
                //    and start over (from the first code point in input).
                else if state_override.is_none() {
                    buffer.clear();
                    state = State::NoScheme;
                    pointer = 0;
                    continue;
                }
                // 4. Otherwise, return failure.
                else {
                    return false;
                }
            }
            // -> no scheme state, https://url.spec.whatwg.org/#no-scheme-state
            State::NoScheme => {
                // 1. If base is null...
                let Some(base_url) = base_url else {
                    return false;
                };

                // ... or base has an opaque path and c is not U+0023 (#), missing-scheme-non-relative-URL
                //     validation error, return failure.
                if base_url.has_opaque_path() && code_point != Some('#') {
                    return false;
                }
                // 2. Otherwise, if base has an opaque path and c is U+0023 (#), set url’s scheme to base’s scheme, url’s
                //    path to base’s path, url’s query to base’s query, url’s fragment to the empty string, and set state
                //    to fragment state.
                else if base_url.has_opaque_path() && code_point == Some('#') {
                    url.serialization.push_str(base_url.serialize(ExcludeFragment::Yes));
                    url.components = base_url.components();
                    url.set_fragment_to_empty();
                    state = State::Fragment;
                }
                // 3. Otherwise, if base’s scheme is not "file", set state to relative state and decrease pointer by 1.
                else if base_url.scheme_type() != SchemeType::File {
                    state = State::Relative;
                    continue;
                }
                // 4. Otherwise, set state to file state and decrease pointer by 1.
                else {
                    state = State::File;
                    continue;
                }
            }
            // -> special relative or authority state, https://url.spec.whatwg.org/#special-relative-or-authority-state
            State::SpecialRelativeOrAuthority => {
                // 1. If c is U+002F (/) and remaining starts with U+002F (/), then set state to special authority ignore
                //    slashes state and increase pointer by 1.
                if code_point == Some('/') && remaining.chars().nth(1) == Some('/') {
                    state = State::SpecialAuthorityIgnoreSlashes;
                    pointer += 1;
                }
                // 2. Otherwise, special-scheme-missing-following-solidus validation error, set state to relative state
                //    and decrease pointer by 1.
                else {
                    report_validation_error(
                        State::SpecialRelativeOrAuthority,
                        pointer,
                        code_point,
                        "special-scheme-missing-following-solidus",
                    );
                    state = State::Relative;
                    continue;
                }
            }
            // -> path or authority state, https://url.spec.whatwg.org/#path-or-authority-state
            State::PathOrAuthority => {
                // 1. If c is U+002F (/), then set state to authority state.
                if code_point == Some('/') {
                    url.append_authority_start();
                    state = State::Authority;
                }
                // 2. Otherwise, set state to path state, and decrease pointer by 1.
                else {
                    url.start_path();
                    state = State::Path;
                    continue;
                }
            }
            // -> relative state, https://url.spec.whatwg.org/#relative-state
            State::Relative => {
                // 1. Assert: base’s scheme is not "file".
                let base_url = base_url.expect("relative state requires a base URL");
                assert!(base_url.scheme_type() != SchemeType::File);

                // 2. Set url’s scheme to base’s scheme.
                url.serialization.clear();
                url.append_scheme(base_url.scheme());

                // 3. If c is U+002F (/), then set state to relative slash state.
                if code_point == Some('/') {
                    state = State::RelativeSlash;
                }
                // 4. Otherwise, if url is special and c is U+005C (\), invalid-reverse-solidus validation error, set
                //    state to relative slash state.
                else if url.is_special() && code_point == Some('\\') {
                    report_validation_error(State::Relative, pointer, code_point, "invalid-reverse-solidus");
                    state = State::RelativeSlash;
                }
                // 5. Otherwise:
                else {
                    // 1. Set url’s username to base’s username, url’s password to base’s password, url’s host to base’s
                    //    host, url’s port to base’s port, url’s path to a clone of base’s path, and url’s query to base’s
                    //    query.
                    // NB: base's query is only copied where the steps below do not replace it.
                    url.copy_credentials_host_and_port_from(base_url);
                    url.start_path();
                    url.copy_path_from(base_url);

                    // 2. If c is U+003F (?), then set url’s query to the empty string, and state to query state.
                    if code_point == Some('?') {
                        url.set_query_to_empty();
                        state = State::Query;
                    }
                    // 3. Otherwise, if c is U+0023 (#), set url’s fragment to the empty string and state to fragment state.
                    else if code_point == Some('#') {
                        url.copy_query_from(base_url);
                        url.set_fragment_to_empty();
                        state = State::Fragment;
                    }
                    // 4. Otherwise, if c is not the EOF code point:
                    else if code_point.is_some() {
                        // 1. Set url’s query to null.

                        // 2. Shorten url’s path.
                        shorten_urls_path(url);

                        // 3. Set state to path state and decrease pointer by 1.
                        state = State::Path;
                        continue;
                    } else {
                        url.copy_query_from(base_url);
                    }
                }
            }
            // -> relative slash state, https://url.spec.whatwg.org/#relative-slash-state
            State::RelativeSlash => {
                // 1. If url is special and c is U+002F (/) or U+005C (\), then:
                let base_url = base_url.expect("relative slash state requires a base URL");
                if url.is_special() && matches!(code_point, Some('/' | '\\')) {
                    // 1. If c is U+005C (\), invalid-reverse-solidus validation error.
                    if code_point == Some('\\') {
                        report_validation_error(State::RelativeSlash, pointer, code_point, "invalid-reverse-solidus");
                    }

                    // 2. Set state to special authority ignore slashes state.
                    state = State::SpecialAuthorityIgnoreSlashes;
                }
                // 2. Otherwise, if c is U+002F (/), then set state to authority state.
                else if code_point == Some('/') {
                    url.append_authority_start();
                    state = State::Authority;
                }
                // 3. Otherwise, set url’s username to base’s username, url’s password to base’s password, url’s host to
                //    base’s host, url’s port to base’s port, state to path state, and then, decrease pointer by 1.
                else {
                    url.copy_credentials_host_and_port_from(base_url);
                    url.start_path();
                    state = State::Path;
                    continue;
                }
            }
            // -> special authority slashes state, https://url.spec.whatwg.org/#special-authority-slashes-state
            State::SpecialAuthoritySlashes => {
                // 1. If c is U+002F (/) and remaining starts with U+002F (/), then
                // set state to special authority ignore slashes state and increase pointer by 1.
                if code_point == Some('/') && remaining.chars().nth(1) == Some('/') {
                    state = State::SpecialAuthorityIgnoreSlashes;
                    pointer += 1;
                }
                // 2. Otherwise, special-scheme-missing-following-solidus validation error,
                // set state to special authority ignore slashes state and decrease pointer by 1.
                else {
                    report_validation_error(
                        State::SpecialAuthoritySlashes,
                        pointer,
                        code_point,
                        "special-scheme-missing-following-solidus",
                    );
                    state = State::SpecialAuthorityIgnoreSlashes;
                    continue;
                }
            }
            // -> special authority ignore slashes state, https://url.spec.whatwg.org/#special-authority-ignore-slashes-state
            State::SpecialAuthorityIgnoreSlashes => {
                // 1. If c is neither U+002F (/) nor U+005C (\), then set state to authority state and decrease pointer by 1.
                if code_point != Some('/') && code_point != Some('\\') {
                    url.append_authority_start();
                    state = State::Authority;
                    continue;
                }
                // 2. Otherwise, special-scheme-missing-following-solidus validation error.
                else {
                    report_validation_error(
                        State::SpecialAuthorityIgnoreSlashes,
                        pointer,
                        code_point,
                        "special-scheme-missing-following-solidus",
                    );
                }
            }
            // -> authority state, https://url.spec.whatwg.org/#authority-state
            State::Authority => {
                // Authority is delimited by '@/?#' and additionally '\' for special URLs
                let is_special = url.is_special();
                let authority_end = remaining
                    .find_ascii(|byte| matches!(byte, b'@' | b'/' | b'?' | b'#') || (is_special && byte == b'\\'));
                let authority_length = authority_end.unwrap_or(remaining.len());
                let authority = remaining.slice(0..authority_length);
                let delimiter_code_point = remaining.suffix(authority_length).first_code_point();

                // 1. If c is U+0040 (@), then:
                if delimiter_code_point == Some('@') {
                    // 1. Invalid-credentials validation error.
                    report_validation_error(
                        State::Authority,
                        pointer + authority_length,
                        delimiter_code_point,
                        "invalid-credentials",
                    );

                    // 2. If atSignSeen is true, then prepend "%40" to buffer.
                    // NB: The username and password are written in place, so the username is complete once
                    //     passwordTokenSeen is true.
                    if at_sign_seen {
                        url.serialization.push_str("%40");
                        if !password_token_seen {
                            url.components.username_end = url.end_offset();
                        }
                    }

                    // 3. Set atSignSeen to true.
                    at_sign_seen = true;

                    // 4. For each codePoint in buffer:
                    //     1. If codePoint is U+003A (:) and passwordTokenSeen is false, then set passwordTokenSeen to true and continue.
                    //     2. Let encodedCodePoints be the result of running UTF-8 percent-encode codePoint using the userinfo percent-encode set.
                    //     3. If passwordTokenSeen is true, then append encodedCodePoints to url’s password.
                    //     4. Otherwise, append encodedCodePoints to url’s username.
                    if password_token_seen {
                        percent_encode_input_into(authority, PercentEncodeSet::Userinfo, false, &mut url.serialization);
                    } else if let Some(password_end) = authority.find(':') {
                        percent_encode_input_into(
                            authority.slice(0..password_end),
                            PercentEncodeSet::Userinfo,
                            false,
                            &mut url.serialization,
                        );
                        url.components.username_end = url.end_offset();
                        url.serialization.push(':');
                        password_token_seen = true;
                        percent_encode_input_into(
                            authority.suffix(password_end + 1),
                            PercentEncodeSet::Userinfo,
                            false,
                            &mut url.serialization,
                        );
                    } else {
                        percent_encode_input_into(authority, PercentEncodeSet::Userinfo, false, &mut url.serialization);
                        url.components.username_end = url.end_offset();
                    }

                    // NB: Since we have batch processed the username/password, we need to move the pointer past those
                    //     code points and the U+0040 (@) delimiter.
                    pointer += authority_length + '@'.len_utf8();
                    continue;
                }
                // 2. Otherwise, if one of the following is true:
                //    * c is the EOF code point, U+002F (/), U+003F (?), or U+0023 (#)
                //    * url is special and c is U+005C (\)
                // NB: This is always the case per our search over authority above.
                else {
                    // then:

                    // 1. If atSignSeen is true and buffer is the empty string, host-missing validation error, return failure.
                    if at_sign_seen && authority.is_empty() {
                        return false;
                    }

                    // NB: A password separator is only kept for a non-empty password, and U+0040 (@) only for
                    //     non-empty credentials.
                    if password_token_seen && url.end_offset() == url.components.username_end + 1 {
                        url.serialization.truncate(url.components.username_end as usize);
                    }
                    if url.end_offset() > url.components.scheme_end + 3 {
                        url.serialization.push('@');
                    }
                    url.start_host();

                    // 2. Decrease pointer by buffer’s code point length + 1, set buffer to the empty string, and set state to host state.
                    buffer.clear();
                    state = State::Host;
                    continue;
                }
            }
            // -> host state, https://url.spec.whatwg.org/#host-state
            // -> hostname state, https://url.spec.whatwg.org/#hostname-state
            State::Host | State::Hostname => {
                let start = *buffer_start.get_or_insert(pointer);
                let host_input = processed_input.slice(start..pointer);
                // 1. If state override is given and url’s scheme is "file", then decrease pointer by 1 and set state to file host state.
                if state_override.is_some() && url.scheme_type() == SchemeType::File {
                    state = State::FileHost;
                    continue;
                }
                // 2. Otherwise, if c is U+003A (:) and insideBrackets is false:
                else if code_point == Some(':') && !inside_brackets {
                    // 1. If buffer is the empty string, host-missing validation error, return failure.
                    if host_input.is_empty() {
                        return false;
                    }

                    // 2. If state override is given and state override is hostname state, then return failure.
                    if state_override == Some(State::Hostname) {
                        return false;
                    }

                    // 3. Let host be the result of host parsing buffer with url is not special.
                    // 4. If host is failure, then return failure.
                    host.clear();
                    let Some(host_kind) = parse_host_into(host_input, !url.is_special(), &mut host) else {
                        return false;
                    };

                    // 5. Set url’s host to host, buffer to the empty string, and state to port state.
                    url.set_host(host_kind, &host);
                    buffer_start = None;
                    state = State::Port;
                }
                // 3. Otherwise, if one of the following is true:
                //     * c is the EOF code point, U+002F (/), U+003F (?), or U+0023 (#)
                //     * url is special and c is U+005C (\)
                else if matches!(code_point, None | Some('/' | '?' | '#'))
                    || (url.is_special() && code_point == Some('\\'))
                {
                    // then decrease pointer by 1, and:

                    // 1. If url is special and buffer is the empty string, host-missing validation error, return failure.
                    if url.is_special() && host_input.is_empty() {
                        return false;
                    }

                    // 2. Otherwise, if state override is given, buffer is the empty string, and either url
                    //    includes credentials or url’s port is non-null, then return failure.
                    if state_override.is_some()
                        && host_input.is_empty()
                        && (url.includes_credentials() || url.port().is_some())
                    {
                        return false;
                    }

                    // 3. Let host be the result of host parsing buffer with url is not special.
                    host.clear();
                    let Some(host_kind) = parse_host_into(host_input, !url.is_special(), &mut host) else {
                        return false;
                    };

                    // 4. If host is failure, then return failure.
                    // NB: Handled by the let-else above.

                    // 5. Set url’s host to host, buffer to the empty string, and state to path start state.
                    url.set_host(host_kind, &host);
                    buffer_start = None;
                    state = State::PathStart;

                    // 6. If state override is given, then return.
                    if state_override.is_some() {
                        return true;
                    }

                    continue;
                }
                // 4. Otherwise:
                else if let Some(byte) = code_point {
                    // OPTIMIZATION: The hostname buffer is a borrowed range of processed_input. Extend it over the run of
                    //               ASCII code points that do not change state in bulk.
                    let prefix_length = remaining
                        .ascii_prefix_length(|byte| !matches!(byte, b':' | b'/' | b'?' | b'#' | b'\\' | b'[' | b']'));
                    if prefix_length > 0 {
                        pointer += prefix_length;
                        continue;
                    }

                    // 1. If c is U+005B ([), then set insideBrackets to true.
                    if byte == '[' {
                        inside_brackets = true;
                    }
                    // 2. If c is U+005D (]), then set insideBrackets to false.
                    else if byte == ']' {
                        inside_brackets = false;
                    }
                }
            }
            // -> port state, https://url.spec.whatwg.org/#port-state
            State::Port => {
                // 1. If c is an ASCII digit, append c to buffer.
                if let Some(byte) = code_point.filter(|byte| byte.is_ascii_digit()) {
                    buffer.push(byte);
                }
                // 2. Otherwise, if one of the following is true:
                //     * c is the EOF code point, U+002F (/), U+003F (?), or U+0023 (#);
                //     * url is special and c is U+005C (\); or
                //     * state override is given,
                else if matches!(code_point, None | Some('/' | '?' | '#'))
                    || (url.is_special() && code_point == Some('\\'))
                    || state_override.is_some()
                {
                    // 1. If buffer is not the empty string:
                    if !buffer.is_empty() {
                        // 1. Let port be the mathematical integer value that is represented by buffer in radix-10 using
                        //    ASCII digits for digits with values 0 through 9.
                        // 2. If port is not a 16-bit unsigned integer, port-out-of-range validation error, return failure.
                        let Ok(port) = buffer.parse::<u16>() else {
                            return false;
                        };

                        // 3. Set url’s port to null, if port is url’s scheme’s default port; otherwise to port.
                        let port = (Some(port) != url.scheme_type().default_port()).then_some(port);
                        url.set_port(port);

                        // 4. Set buffer to the empty string.
                        buffer.clear();

                        // 5. If state override is given, then return.
                        if state_override.is_some() {
                            return true;
                        }
                    }

                    // 2. If state override is given, then return failure.
                    if state_override.is_some() {
                        return false;
                    }

                    // 3. Set state to path start state and decrease pointer by 1.
                    state = State::PathStart;
                    continue;
                }
                // 3. Otherwise, port-invalid validation error, return failure.
                else {
                    return false;
                }
            }
            // -> file state, https://url.spec.whatwg.org/#file-state
            State::File => {
                // 1. Set url’s scheme to "file".
                url.serialization.clear();
                url.append_scheme("file");

                // 2. Set url’s host to the empty string.
                url.set_host(HostKind::Domain, "");

                // 3. If c is U+002F (/) or U+005C (\), then:
                if matches!(code_point, Some('/' | '\\')) {
                    // 1. If c is U+005C (\), invalid-reverse-solidus validation error.
                    if code_point == Some('\\') {
                        report_validation_error(State::File, pointer, code_point, "invalid-reverse-solidus");
                    }

                    // 2. Set state to file slash state.
                    state = State::FileSlash;
                }
                // 4. Otherwise, if base is non-null and base’s scheme is "file":
                else if let Some(base_url) = base_url.filter(|base_url| base_url.scheme_type() == SchemeType::File) {
                    // 1. Set url’s host to base’s host, url’s path to a clone of base’s path, and url’s query to base’s query.
                    // NB: base's query is only copied where the steps below do not replace it.
                    url.copy_host_from(base_url);
                    url.start_path();
                    url.copy_path_from(base_url);

                    // 2. If c is U+003F (?), then set url’s query to the empty string and state to query state.
                    if code_point == Some('?') {
                        url.set_query_to_empty();
                        state = State::Query;
                    }
                    // 3. Otherwise, if c is U+0023 (#), set url’s fragment to the empty string and state to fragment state.
                    else if code_point == Some('#') {
                        url.copy_query_from(base_url);
                        url.set_fragment_to_empty();
                        state = State::Fragment;
                    }
                    // 4. Otherwise, if c is not the EOF code point:
                    else if code_point.is_some() {
                        // 1. Set url’s query to null.

                        // 2. If the code point substring from pointer to the end of input does not start with a Windows
                        //    drive letter, then shorten url’s path.
                        if !starts_with_windows_drive_letter_input(remaining) {
                            shorten_urls_path(url);
                        }
                        // 3. Otherwise:
                        else {
                            // 1. File-invalid-Windows-drive-letter validation error.
                            report_validation_error(
                                State::File,
                                pointer,
                                code_point,
                                "file-invalid-Windows-drive-letter",
                            );

                            // 2. Set url’s path to « ».
                            // NOTE: This is a (platform-independent) Windows drive letter quirk.
                            url.serialization.truncate(url.components.path_start as usize);
                        }

                        // 4. Set state to path state and decrease pointer by 1.
                        state = State::Path;
                        continue;
                    } else {
                        url.copy_query_from(base_url);
                    }
                }
                // 5. Otherwise, set state to path state, and decrease pointer by 1.
                else {
                    url.start_path();
                    state = State::Path;
                    continue;
                }
            }
            // -> file slash state, https://url.spec.whatwg.org/#file-slash-state
            State::FileSlash => {
                // 1. If c is U+002F (/) or U+005C (\), then:
                if matches!(code_point, Some('/' | '\\')) {
                    // 1. If c is U+005C (\), invalid-reverse-solidus validation error.
                    if code_point == Some('\\') {
                        report_validation_error(State::FileSlash, pointer, code_point, "invalid-reverse-solidus");
                    }

                    // 2. Set state to file host state.
                    state = State::FileHost;
                }
                // 2. Otherwise:
                else {
                    // 1. If base is non-null and base’s scheme is "file", then:
                    if let Some(base_url) = base_url.filter(|base_url| base_url.scheme_type() == SchemeType::File) {
                        // 1. Set url’s host to base’s host.
                        url.copy_host_from(base_url);
                        url.start_path();

                        // 2. If the code point substring from pointer to the end of input does not start with a Windows
                        //    drive letter and base’s path[0] is a normalized Windows drive letter, then append base’s
                        //    path[0] to url’s path.
                        // NOTE: This is a (platform-independent) Windows drive letter quirk.
                        if let Some(base_first_segment) = base_url.path_segments().next()
                            && !starts_with_windows_drive_letter_input(remaining)
                            && is_normalized_windows_drive_letter(base_first_segment)
                        {
                            url.serialization.push('/');
                            url.serialization.push_str(base_first_segment);
                        }
                    } else {
                        url.start_path();
                    }

                    // 2. Set state to path state, and decrease pointer by 1.
                    state = State::Path;
                    continue;
                }
            }
            // -> file host state, https://url.spec.whatwg.org/#file-host-state
            State::FileHost => {
                let start = *buffer_start.get_or_insert(pointer);
                let host_input = processed_input.slice(start..pointer);
                // 1. If c is the EOF code point, U+002F (/), U+005C (\), U+003F (?), or U+0023 (#), then decrease pointer by 1 and then:
                if matches!(code_point, None | Some('/' | '\\' | '?' | '#')) {
                    // 1. If state override is not given and buffer is a Windows drive letter,
                    //    file-invalid-Windows-drive-letter-host validation error, set state to path state.
                    //
                    // NOTE: This is a (platform-independent) Windows drive letter quirk. buffer is not reset here and
                    //       instead used in the path state.
                    if state_override.is_none() && is_windows_drive_letter_input(host_input) {
                        report_validation_error(
                            State::FileHost,
                            pointer,
                            code_point,
                            "file-invalid-Windows-drive-letter-host",
                        );
                        url.start_path();
                        // Reconsume the drive letter as the first path segment.
                        pointer = start;
                        state = State::Path;
                        continue;
                    }
                    // 2. Otherwise, if buffer is the empty string, then:
                    else if host_input.is_empty() {
                        // 1. Set url’s host to the empty string.
                        url.set_host(HostKind::Domain, "");

                        // 2. If state override is given, then return.
                        if state_override.is_some() {
                            return true;
                        }

                        // 3. Set state to path start state.
                        state = State::PathStart;
                    }
                    // 3. Otherwise, run these steps:
                    else {
                        // 1. Let host be the result of host parsing buffer with url is not special.
                        // 2. If host is failure, then return failure.
                        host.clear();
                        let Some(host_kind) = parse_host_into(host_input, !url.is_special(), &mut host) else {
                            return false;
                        };

                        // 3. If host is "localhost", then set host to the empty string.
                        if host_kind == HostKind::Domain && host == "localhost" {
                            host.clear();
                        }

                        // 4. Set url’s host to host.
                        url.set_host(host_kind, &host);

                        // 5. If state override is given, then return.
                        if state_override.is_some() {
                            return true;
                        }

                        // 6. Set buffer to the empty string and state to path start state.
                        buffer_start = None;
                        state = State::PathStart;
                    }

                    continue;
                }
                // OPTIMIZATION: Advancing pointer extends the borrowed hostname buffer, so skip the run of ASCII code
                //               points that do not end it in bulk.
                let prefix_length = remaining.ascii_prefix_length(|byte| !matches!(byte, b'/' | b'\\' | b'?' | b'#'));
                if prefix_length > 0 {
                    pointer += prefix_length;
                    continue;
                }
            }
            // -> path start state, https://url.spec.whatwg.org/#path-start-state
            State::PathStart => {
                if state_override.is_none() {
                    url.start_path();
                }

                // 1. If url is special, then:
                if url.is_special() {
                    // 1. If c is U+005C (\), invalid-reverse-solidus validation error.
                    if code_point == Some('\\') {
                        report_validation_error(State::PathStart, pointer, code_point, "invalid-reverse-solidus");
                    }

                    // 2. Set state to path state.
                    state = State::Path;

                    // 3. If c is neither U+002F (/) nor U+005C (\), then decrease pointer by 1.
                    if code_point != Some('/') && code_point != Some('\\') {
                        continue;
                    }
                }
                // 2. Otherwise, if state override is not given and c is U+003F (?), set url’s query to the empty string
                //    and state to query state.
                else if state_override.is_none() && code_point == Some('?') {
                    url.set_query_to_empty();
                    state = State::Query;
                }
                // 3. Otherwise, if state override is not given and c is U+0023 (#), set url’s fragment to the empty
                //    string and state to fragment state.
                else if state_override.is_none() && code_point == Some('#') {
                    url.set_fragment_to_empty();
                    state = State::Fragment;
                }
                // 4. Otherwise, if c is not the EOF code point:
                else if code_point.is_some() {
                    // 1. Set state to path state.
                    state = State::Path;

                    // 2. If c is not U+002F (/), then decrease pointer by 1.
                    if code_point != Some('/') {
                        continue;
                    }
                }
                // 5. Otherwise, if state override is given and url’s host is null, append the empty string to url’s path.
                else if state_override.is_some() && url.host_kind() == HostKind::Null {
                    url.serialization.push('/');
                }
            }
            State::Path | State::OpaquePath | State::Query | State::Fragment => {
                let converted;
                let text = match remaining {
                    UrlInput::Utf8(text) => text,
                    _ => {
                        converted = remaining.chars().collect::<String>();
                        converted.as_str()
                    }
                };
                let parser = Parser {
                    encoding,
                    #[cfg(feature = "debug-validation-errors")]
                    input_length: pointer + text.len(),
                };
                parser.append_final_component(url, text, state);
                return true;
            }
        }

        if code_point.is_none() {
            break;
        }
        pointer += remaining.char_length(code_point.unwrap());
    }

    true
}
