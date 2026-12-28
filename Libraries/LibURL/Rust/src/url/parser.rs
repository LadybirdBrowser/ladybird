/*
 * Copyright (c) 2026, Shannon Booth <shannon@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The basic URL parser. Find component boundaries before allocating since
//! the input can already be the complete serialization. Only normalization
//! and resolving a base URL require constructing a new string.

mod authority;
mod native;
mod network;
mod path;
mod preprocess;
mod relative;
mod setters;
mod special;

use std::borrow::Cow;

use encoding_rs::{Encoding, UTF_8};

use super::{ParsedUrl, SchemeType, State, Url, UrlComponents, UrlInput, UrlRef};
use crate::textcodec::get_output_encoding;

use authority::file_url;
use preprocess::InputBuffer;
pub(super) use setters::basic_parse_with_state_override;
pub(super) use special::can_parse_prefix;
use special::special_scheme;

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

// https://url.spec.whatwg.org/#normalized-windows-drive-letter
// The base path is already serialized. Its first segment, if it is
// a drive letter, ends in ':' and is followed by a slash or the end.
#[inline]
fn path_has_drive_letter(path: &str) -> bool {
    matches!(path.as_bytes(), [b'/', first, b':', rest @ ..]
        if first.is_ascii_alphabetic() && matches!(rest.first(), None | Some(b'/')))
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
        _ => parser.parse_converted(input, base_url),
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

// The end offset can be u32::MAX. An optional delimiter, when present,
// always points to a byte before the end of the serialization.
#[inline]
fn checked_offset(start: usize, length: usize) -> Option<u32> {
    u32::try_from(start.checked_add(length)?).ok()
}

#[inline]
fn delimiter_offset(start: usize, length: usize) -> Option<u32> {
    checked_offset(start, length).filter(|&offset| offset != super::URL_OFFSET_NONE)
}

// AD-HOC: Component offsets are 32-bit, so longer URLs are treated as failure.
fn exceeds_maximum_length(url: &Url) -> bool {
    checked_offset(0, url.as_str().len()).is_none()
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

    #[inline]
    fn parse<'a>(self, text: &'a str, base: Option<&UrlRef<'_>>) -> Option<ParsedUrl<'a>> {
        checked_offset(0, text.len())?;
        let parser = Self {
            #[cfg(feature = "debug-validation-errors")]
            input_length: text.len(),
            ..self
        };
        if matches!(text.as_bytes().first(), Some(0..=32)) {
            return parser.parse_trimmed(text, base);
        }
        if let Some(base) = base {
            match text.as_bytes() {
                [b'/', ..] if !base.has_opaque_path() => return parser.rooted(text, base),
                [b'\\', ..] if base.is_special() => return parser.rooted(text, base),
                [b'#', ..] => return parser.inherit_path(text, base),
                [b'.', ..] if !base.has_opaque_path() => return parser.resolve_path(text, base, false),
                [] | [b'?', ..] if !base.has_opaque_path() => return parser.inherit_path(text, base),
                _ => (),
            }
        }
        if let Some((start, scheme)) = special_scheme(text.as_bytes()) {
            #[cfg(all(target_feature = "avx512vbmi", not(feature = "debug-validation-errors")))]
            if (16..128).contains(&(text.len() - start))
                && !super::scan::LOWERCASE_HOST.contains(text.as_bytes()[start])
            {
                return parser.special_url(text, start, scheme);
            }
            return parser.special_url_full(text, start, scheme);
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
                    return self.parse_other(text, base, end, mixed);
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
        let base = base?;
        self.relative(text, base)
    }

    // https://url.spec.whatwg.org/#scheme-state
    fn parse_other<'a>(
        self,
        text: &'a str,
        base: Option<&UrlRef<'_>>,
        scheme_end: usize,
        mixed: bool,
    ) -> Option<ParsedUrl<'a>> {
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
            } else if base.is_some_and(|url| url.scheme_type() == scheme_type) {
                State::SpecialRelativeOrAuthority
            } else {
                State::SpecialAuthoritySlashes
            };
            self.error(state, rest, "special-scheme-missing-following-solidus");
        }
        match scheme_type {
            SchemeType::File => {
                if let Some(base) = base.filter(|base| base.scheme_type() == SchemeType::File) {
                    return self.relative(rest, base);
                }
                if rest.len() >= 2 && rest.as_bytes()[..2].iter().all(|&b| matches!(b, b'/' | b'\\')) {
                    return self.parse_authority_url(None, "file", scheme_type, &rest[2..]);
                }
                let url = file_url(rest);
                self.finish_url(url, rest)
            }
            _ => {
                // https://url.spec.whatwg.org/#special-relative-or-authority-state
                if let Some(base) = base.filter(|base| base.scheme_type() == scheme_type) {
                    return self.relative(rest, base);
                }
                self.special_network(rest, scheme_type)
            }
        }
    }
}

#[test]
fn input_and_output_accept_the_same_length_limit() {
    let end = checked_offset("http://".len(), u32::MAX as usize - "http://".len()).unwrap();
    assert_eq!(checked_offset(0, end as usize), Some(u32::MAX));
    assert_eq!(checked_offset(end as usize, 1), None);
}

#[test]
fn relative_query_must_leave_room_for_the_fragment_delimiter() {
    // A reference like "?q#needs space" can resume at the fragment.
    let end = u32::MAX as usize;
    assert_eq!(delimiter_offset(end - 3, 2), Some(u32::MAX - 1));
    assert_eq!(delimiter_offset(end - 2, 2), None);
    assert_eq!(delimiter_offset(end - 1, 2), None);
}

#[test]
fn rewritten_authority_must_leave_room_for_the_suffix() {
    // Exercise the length boundary without allocating a multi-gigabyte URL.
    let prefix = "http://0.0.0.0/".len();
    let remaining = u32::MAX as usize - prefix;
    assert_eq!(checked_offset(prefix, remaining), Some(u32::MAX));
    assert_eq!(checked_offset(prefix, remaining + 1), None);

    let tail = u32::MAX as usize - 1 - "http://0/".len();
    assert_eq!(checked_offset(prefix, tail), None);

    // A delimiter after a long path must not wrap into the authority.
    let mut components = UrlComponents::default();
    for suffix in [b"a?".as_slice(), b"a#", b"aa?", b"aa#", b"aa?x", b"aa#x"] {
        let start = u32::MAX as usize - 1;
        assert!(Parser::new(None).scan_suffix(suffix, start, &mut components).is_none());
        assert_eq!(components.query_start, super::URL_OFFSET_NONE);
        assert_eq!(components.fragment_start, super::URL_OFFSET_NONE);
    }
}
