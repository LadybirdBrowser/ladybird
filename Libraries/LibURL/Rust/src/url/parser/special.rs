/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Special URLs with an explicit authority. Validate the common form
//! during the scan and hand unusual authorities to the general parser.

use std::borrow::Cow;

use super::authority::{authority_components, port_length, split_credentials, split_port};
use super::{InputBuffer, Parser};
use crate::url::host::{ends_in_a_number_checker, ipv4_serialization};
use crate::url::scan::{self, HOST, LOWERCASE_HOST};
use crate::url::{HostKind, ParsedUrl, SchemeType, State, URL_OFFSET_NONE, UrlComponents, UrlInput, UrlRef};

enum SpecialUrl {
    Canonical(UrlComponents),
    AddSlash(UrlComponents, usize),
    Normalize(UrlComponents, usize),
    LeadingZero(UrlComponents, usize),
    Numeric(usize),
    InvalidPort(usize, usize),
    Authority(usize),
}

#[inline]
pub(super) fn special_scheme(bytes: &[u8]) -> Option<(usize, SchemeType)> {
    if bytes.starts_with(b"https://") {
        return Some((8, SchemeType::Https));
    }
    match bytes.first()? {
        b'h' if bytes.starts_with(b"http://") => Some((7, SchemeType::Http)),
        b'w' if bytes.starts_with(b"wss://") => Some((6, SchemeType::Wss)),
        b'w' if bytes.starts_with(b"ws://") => Some((5, SchemeType::Ws)),
        b'f' if bytes.starts_with(b"ftp://") => Some((6, SchemeType::Ftp)),
        _ => None,
    }
}

#[cfg(any(target_feature = "ssse3", target_feature = "neon"))]
#[inline]
pub(super) fn missing_host(prefix: &[u8]) -> bool {
    special_scheme(prefix).is_some_and(|(start, _)| matches!(prefix.get(start), Some(b'?' | b'#')))
}

// Parsing a path, query or fragment cannot fail once the authority
// and output size are known. Check that prefix only for URL.canParse.
// Leave uncertain cases to the same parser that constructs URL records.
pub(in crate::url) fn can_parse_prefix(input: ak::Utf16StringUnits<'_>, base: Option<&UrlRef<'_>>) -> Option<bool> {
    // At most nine bytes per percent-encoded UTF-16 code unit, plus
    // a slash and the optional "/." disambiguation marker.
    let available = (URL_OFFSET_NONE as usize).saturating_sub(base.map_or(0, |base| base.as_str().len()));
    if available < 3 || input.len() > (available - 3) / 9 {
        return None;
    }
    match input {
        ak::Utf16StringUnits::Ascii(bytes) | ak::Utf16StringUnits::Latin1(bytes) => can_parse_bytes(bytes, true, base),
        ak::Utf16StringUnits::Utf16(units) => {
            // Only ASCII bytes affect the prefix checks. Narrow a bounded
            // prefix, keeping all other characters outside the ASCII range.
            let mut prefix = [0; 64];
            for (dst, src) in prefix.iter_mut().zip(units) {
                *dst = (*src).min(255) as u8;
            }
            can_parse_bytes(
                &prefix[..units.len().min(prefix.len())],
                units.len() <= prefix.len(),
                base,
            )
        }
    }
}

#[inline]
fn can_parse_bytes(input: &[u8], complete: bool, base: Option<&UrlRef<'_>>) -> Option<bool> {
    if let Some((start, _)) = special_scheme(input) {
        let authority = &input[start..];
        if (complete && authority.is_empty()) || matches!(authority.first(), Some(b'?' | b'#')) {
            return Some(false);
        }
        let length = HOST.find_short(authority);
        if length == 0 || ends_in_a_number_checker(&authority[..length]) {
            return None;
        }
        let mut suffix = &authority[length..];
        if let Some(port) = suffix.strip_prefix(b":") {
            let (n, _) = super::parse_port(UrlInput::Latin1(port))?;
            suffix = &port[n..];
        }
        if (complete && suffix.is_empty()) || matches!(suffix.first(), Some(b'/' | b'\\' | b'?' | b'#')) {
            return Some(true);
        }
        return None;
    }
    // An ordinary relative reference inherits a validated authority.
    match input.first() {
        Some(0..=32) => return None,
        Some(b'#') => return Some(base.is_some()),
        Some(b'/' | b'\\') if matches!(input.get(1), Some(b'/' | b'\\' | b'\r' | b'\n' | b'\t')) => return None,
        Some(c) if c.is_ascii_alphabetic() => {
            let end = scan::SCHEME_END.find_short(input);
            if (!complete && end == input.len()) || matches!(input.get(end), Some(b':' | b'\r' | b'\n' | b'\t')) {
                return None;
            }
        }
        _ => (),
    }
    Some(base.is_some_and(|base| !base.has_opaque_path()))
}

impl Parser {
    #[inline]
    pub(in crate::url) fn parse_ascii(
        self,
        input: &[u8],
        base: Option<UrlRef<'_>>,
    ) -> Option<(UrlComponents, Option<String>)> {
        super::checked_offset(0, input.len())?;
        let parser = Self {
            #[cfg(feature = "debug-validation-errors")]
            input_length: input.len(),
            ..self
        };
        let parsed = if let Some((start, scheme)) = special_scheme(input) {
            #[cfg(all(target_feature = "avx512vbmi", not(feature = "debug-validation-errors")))]
            if let Some(components) = self.canonical_special(input, start, scheme) {
                return Some((components, None));
            }
            let scanned = parser.scan_special_url(input, start, scheme);
            if let SpecialUrl::Canonical(components) = scanned {
                return Some((components, None));
            }
            parser.finish_special(crate::url::input::validated_str(input), start, scheme, scanned)?
        } else {
            parser.parse(crate::url::input::validated_str(input), base.as_ref())?
        };
        let rewritten = match parsed.serialization {
            Cow::Borrowed(_) => None,
            Cow::Owned(output) => Some(output),
        };
        Some((parsed.components, rewritten))
    }

    // A lowercase special URL with a path, no credentials and no port can be
    // validated while finding its component boundaries. The scans reject all
    // characters removed by preprocessing, including embedded tabs and newlines.
    // The browser can share the original ASCII storage on success.
    #[inline(always)]
    fn scan_special_url(self, input: &[u8], start: usize, scheme_type: SchemeType) -> SpecialUrl {
        let bytes = &input[start..];
        let lower_length = if bytes.len() < 8 {
            LOWERCASE_HOST.find_scalar(bytes)
        } else {
            LOWERCASE_HOST.find(bytes)
        };
        if lower_length == 0 || !matches!(bytes.get(lower_length), Some(b'/' | b'?' | b'#' | b':') | None) {
            return SpecialUrl::Authority(lower_length);
        }
        if ends_in_a_number_checker(&bytes[..lower_length]) {
            return SpecialUrl::Numeric(lower_length);
        }
        let end = start + lower_length;
        #[cfg(feature = "debug-validation-errors")]
        crate::url::idna::validate_ascii_domain(crate::url::input::validated_str(&bytes[..lower_length]));
        let mut components = authority_components(scheme_type, start, HostKind::Domain, end);
        if input.get(end) == Some(&b'/') {
            return if end + 1 == input.len() || self.scan_suffix(&input[end + 1..], end + 1, &mut components).is_some()
            {
                SpecialUrl::Canonical(components)
            } else {
                SpecialUrl::Normalize(components, end)
            };
        }
        let mut suffix = &input[end..];
        if matches!(suffix.first(), Some(b'?' | b'#')) {
            return if self
                .scan_query_and_fragment(suffix, 0, end + 1, &mut components)
                .is_some()
            {
                SpecialUrl::AddSlash(components, end)
            } else {
                SpecialUrl::Normalize(components, end)
            };
        }
        if let Some(port) = suffix.strip_prefix(b":") {
            let Some((length, digits, value)) = port_length(port, scheme_type) else {
                return SpecialUrl::InvalidPort(lower_length, end + 1);
            };
            suffix = &port[length..];
            match suffix.first() {
                Some(b'/' | b'?' | b'#' | b'\\') | None => (),
                Some(0..=32) => return SpecialUrl::Authority(lower_length),
                _ => return SpecialUrl::InvalidPort(lower_length, end + 1 + length),
            }
            if digits != 0 {
                components.has_port = true;
                components.port = value;
                components.path_start += 1 + digits as u32;
                if length != digits && value != 0 {
                    return SpecialUrl::LeadingZero(components, input.len() - suffix.len());
                }
            }
        }
        let offset = input.len() - suffix.len();
        let slash = suffix.starts_with(b"/");
        let tail = if slash || suffix.starts_with(b"\\") {
            &suffix[1..]
        } else {
            suffix
        };
        if !tail.is_empty()
            && self
                .scan_suffix(tail, components.path_start as usize + 1, &mut components)
                .is_none()
        {
            SpecialUrl::Normalize(components, offset)
        } else if slash && offset == components.path_start as usize {
            SpecialUrl::Canonical(components)
        } else {
            #[cfg(feature = "debug-validation-errors")]
            if suffix.starts_with(b"\\") {
                self.error(State::PathStart, "\\", "invalid-reverse-solidus");
            }
            SpecialUrl::AddSlash(components, input.len() - tail.len())
        }
    }

    #[cfg(all(target_feature = "avx512vbmi", not(feature = "debug-validation-errors")))]
    #[inline(never)]
    pub(super) fn special_url(self, text: &str, start: usize, scheme_type: SchemeType) -> Option<ParsedUrl<'_>> {
        #[cfg(all(target_feature = "avx512vbmi", not(feature = "debug-validation-errors")))]
        if let Some(components) = self.canonical_special(text.as_bytes(), start, scheme_type) {
            return Some(ParsedUrl {
                serialization: Cow::Borrowed(text),
                components,
                blob_url_entry: (),
            });
        }
        self.special_url_full(text, start, scheme_type)
    }

    #[cfg(all(target_feature = "avx512vbmi", not(feature = "debug-validation-errors")))]
    #[inline(always)]
    fn canonical_special(self, input: &[u8], start: usize, scheme_type: SchemeType) -> Option<UrlComponents> {
        let bytes = &input[start..];
        if !(16..128).contains(&bytes.len()) {
            return None;
        }
        let (length, query, fragment) = scan::clean_special(bytes, start as u32)?;
        if crate::url::host::may_be_numeric(bytes[length - 1])
            && crate::url::host::last_label_is_numeric(&bytes[..length])
        {
            return None;
        }
        let mut components = authority_components(scheme_type, start, HostKind::Domain, start + length);
        components.query_start = query;
        components.fragment_start = fragment;
        Some(components)
    }

    pub(super) fn special_url_full(self, text: &str, start: usize, scheme_type: SchemeType) -> Option<ParsedUrl<'_>> {
        let scanned = self.scan_special_url(text.as_bytes(), start, scheme_type);
        self.finish_special(text, start, scheme_type, scanned)
    }

    #[inline]
    fn finish_special(
        self,
        text: &str,
        start: usize,
        scheme_type: SchemeType,
        scanned: SpecialUrl,
    ) -> Option<ParsedUrl<'_>> {
        let lower_length = match scanned {
            SpecialUrl::Canonical(components) => {
                return Some(ParsedUrl {
                    serialization: Cow::Borrowed(text),
                    components,
                    blob_url_entry: (),
                });
            }
            SpecialUrl::Normalize(components, offset) => return self.normalize_special_path(text, offset, components),
            SpecialUrl::LeadingZero(components, offset) => {
                let suffix = &text[offset..];
                let tail = super::strip_slash(suffix);
                let digits = (components.path_start - components.host_end - 1) as usize;
                return self.rewrite_special_authority::<false>(
                    &text[..components.host_end as usize + 1],
                    None,
                    &text[offset - digits..offset],
                    tail,
                    components,
                    false,
                );
            }
            SpecialUrl::AddSlash(components, offset) => {
                let end = components.path_start as usize;
                let length = super::checked_offset(end, 1 + (text.len() - offset))?;
                let mut output = String::with_capacity(length as usize);
                output.push_str(&text[..end]);
                output.push('/');
                if offset != text.len() {
                    output.push_str(&text[offset..]);
                }
                return Some(ParsedUrl {
                    serialization: Cow::Owned(output),
                    components,
                    blob_url_entry: (),
                });
            }
            SpecialUrl::InvalidPort(lower_length, offset) => {
                let tail = &text[offset..];
                // Only a credentials delimiter can turn an invalid port
                // into a password and allow the authority to parse.
                if !tail.starts_with('@') {
                    split_credentials(tail, true)?;
                }
                return self.other_authority(text, scheme_type, start, lower_length);
            }
            SpecialUrl::Numeric(lower_length) => {
                return self.special_authority(text, scheme_type, start, lower_length, true);
            }
            SpecialUrl::Authority(lower_length) => lower_length,
        };
        match text.as_bytes().get(start + lower_length) {
            Some(b'A'..=b'Z') => self.special_authority(text, scheme_type, start, lower_length, false),
            None | Some(b'/' | b'?' | b'#' | b':' | b'\\' | b'\r' | b'\n' | b'\t') if lower_length != 0 => {
                self.special_authority(text, scheme_type, start, lower_length, false)
            }
            _ => self.other_authority(text, scheme_type, start, lower_length),
        }
    }

    fn normalize_special_path(self, text: &str, end: usize, components: UrlComponents) -> Option<ParsedUrl<'_>> {
        let mut buffer = InputBuffer::new();
        let suffix = self.clean_suffix(&text[end..], &mut buffer);
        #[cfg(feature = "debug-validation-errors")]
        if suffix.starts_with('\\') {
            self.error(State::PathStart, &suffix, "invalid-reverse-solidus");
        }
        self.normalize(
            &text[..components.path_start as usize],
            super::strip_slash(&suffix),
            components,
            State::Path,
        )
    }

    // A domain with a port or uppercase letters, or a numeric host. Only
    // allocate if rewriting the host, dropping a port or inserting a slash.
    fn special_authority(
        self,
        text: &str,
        scheme_type: SchemeType,
        start: usize,
        lower_length: usize,
        numeric: bool,
    ) -> Option<ParsedUrl<'_>> {
        let bytes = text.as_bytes();
        let mut end = start + lower_length;
        let uppercase = bytes.get(end).is_some_and(u8::is_ascii_uppercase);
        if uppercase {
            end += HOST.find_short(&bytes[end..]);
        }
        let raw = &text[start..end];
        let mut suffix = &text[end..];
        if matches!(suffix.as_bytes().first(), Some(b'\t' | b'\r' | b'\n')) {
            #[cfg(feature = "debug-validation-errors")]
            self.error(State::SchemeStart, suffix, "invalid-URL-unit");
            suffix = &suffix[scan::skip_tabs_and_newlines(suffix.as_bytes())..];
        }
        let mut components = authority_components(scheme_type, start, HostKind::Domain, end);
        let mut digits = "";
        let has_port = suffix.starts_with(':');
        if has_port {
            let port = &suffix[1..];
            let Some((length, significant, value)) = split_port(port, scheme_type) else {
                split_credentials(port, true)?;
                return self.other_authority(text, scheme_type, start, lower_length);
            };
            digits = significant;
            suffix = &port[length..];
            if !digits.is_empty() {
                components.has_port = true;
                components.port = value;
                components.path_start += 1 + digits.len() as u32;
            }
        }
        if has_port && matches!(suffix.as_bytes().first(), Some(b'\t' | b'\r' | b'\n')) {
            #[cfg(feature = "debug-validation-errors")]
            self.error(State::SchemeStart, suffix, "invalid-URL-unit");
            suffix = &suffix[scan::skip_tabs_and_newlines(suffix.as_bytes())..];
            // Removing a tab or newline can expose more digits in the port.
            if suffix.as_bytes().first().is_some_and(u8::is_ascii_digit) {
                return self.other_authority(text, scheme_type, start, lower_length);
            }
        }
        if matches!(suffix.as_bytes().last(), Some(0..=32)) {
            #[cfg(feature = "debug-validation-errors")]
            self.error(State::SchemeStart, suffix, "invalid-URL-unit");
            suffix = scan::trim_end_controls(suffix);
        }
        match suffix.as_bytes().first() {
            None | Some(b'/' | b'?' | b'#' | b'\\') => (),
            _ => {
                if has_port {
                    split_credentials(suffix, true)?;
                }
                return self.other_authority(text, scheme_type, start, lower_length);
            }
        }
        #[cfg(feature = "debug-validation-errors")]
        crate::url::idna::validate_ascii_domain(raw);
        #[cfg(feature = "debug-validation-errors")]
        if suffix.starts_with('\\') {
            self.error(State::PathStart, suffix, "invalid-reverse-solidus");
        }
        let tail = super::strip_slash(suffix);
        if numeric || ends_in_a_number_checker(raw.as_bytes()) {
            components.host_kind = HostKind::Ipv4;
            let mut address = [0; 16];
            let host = ipv4_serialization(raw, &mut address)?;
            if !std::ptr::eq(host, raw) {
                components.host_end = (start + host.len()) as u32;
                components.path_start = components.host_end + u32::from(components.has_port) + digits.len() as u32;
                // The decimal prefix is still usable after removing a trailing dot.
                if host.as_ptr() != raw.as_ptr() {
                    return self.rewrite_special_authority::<false>(
                        &text[..start],
                        Some(host),
                        digits,
                        tail,
                        components,
                        false,
                    );
                }
                end = start + host.len();
            }
        }
        let prefix_len = components.path_start as usize;
        let same_prefix = prefix_len + suffix.len() == text.len();
        if components.has_port && !same_prefix && !(components.port == 0 && text[end..].starts_with(":0")) {
            return self.rewrite_special_authority::<false>(
                &text[..start],
                Some(&text[start..end]),
                digits,
                tail,
                components,
                uppercase,
            );
        }
        let prefix = &text[..prefix_len];
        let mut serialization = if !tail.is_empty()
            && self
                .scan_suffix(tail.as_bytes(), prefix_len + 1, &mut components)
                .is_none()
        {
            let mut buffer = InputBuffer::new();
            let tail = self.clean_suffix(tail, &mut buffer);
            let url = self.normalize(prefix, &tail, components, State::Path)?;
            components = url.components;
            url.serialization
        } else if same_prefix && suffix.starts_with('/') {
            Cow::Borrowed(text)
        } else {
            let length = super::checked_offset(prefix_len, 1 + tail.len())?;
            let mut output = String::with_capacity(length as usize);
            output.push_str(prefix);
            output.push('/');
            output.push_str(tail);
            Cow::Owned(output)
        };
        if uppercase {
            serialization.to_mut()[start..end].make_ascii_lowercase();
        }
        Some(ParsedUrl {
            serialization,
            components,
            blob_url_entry: (),
        })
    }

    fn other_authority(
        self,
        text: &str,
        scheme_type: SchemeType,
        start: usize,
        lower_length: usize,
    ) -> Option<ParsedUrl<'_>> {
        let rest = &text.as_bytes()[start + lower_length..];
        if lower_length == 0 && matches!(rest.first(), Some(b'/' | b'\\')) {
            return self.special_network(&self.clean_suffix(&text[start..], &mut InputBuffer::new()), scheme_type);
        }
        let tab = if matches!(rest.first(), Some(b'\t' | b'\n' | b'\r')) {
            0
        } else {
            scan::TAB_OR_NEWLINE.find(rest)
        };
        if tab != rest.len() || matches!(text.as_bytes().last(), Some(0..=32)) {
            return self.preprocess_with(text, start + lower_length + tab, |parser, input| {
                let authority = &input[start..];
                let length = if tab == 0 {
                    LOWERCASE_HOST.find_short(authority.as_bytes())
                } else {
                    lower_length
                };
                parser.authority_url(Some(input), &input[..start], start - 3, scheme_type, authority, length)
            });
        }
        self.authority_url(
            Some(text),
            &text[..start],
            start - 3,
            scheme_type,
            &text[start..],
            lower_length,
        )
    }
}
