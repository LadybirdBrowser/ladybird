/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Basic URL parser with a state override. These calls edit an existing URL.

use encoding_rs::{Encoding, UTF_8};

use super::{Parser, exceeds_maximum_length, output_encoding, report_validation_error};
use crate::url::host::parse_host_into;
use crate::url::{HostKind, SchemeType, State, Url, UrlInput, is_special_scheme, scan};

#[cfg(feature = "debug-validation-errors")]
use super::validate_url_units;
use crate::url::percent_encoding::PercentEncodeSet;

impl<Slot> Url<String, Slot> {
    /// Clear the path and run the basic URL parser with a path start override.
    pub fn parse_and_set_path<'a>(&mut self, input: impl Into<UrlInput<'a>>) {
        if !self.has_opaque_path() {
            parse_component::<true, _>(input.into(), self, State::PathStart, None);
        }
    }

    /// Set a non-null query from unencoded input, excluding the leading '?'.
    pub fn parse_and_set_query<'a>(&mut self, input: impl Into<UrlInput<'a>>, encoding: Option<&str>) {
        parse_component::<true, _>(input.into(), self, State::Query, encoding);
    }

    /// Set a non-null fragment from unencoded input, excluding the leading '#'.
    pub fn parse_and_set_fragment<'a>(&mut self, input: impl Into<UrlInput<'a>>) {
        parse_component::<true, _>(input.into(), self, State::Fragment, None);
    }
}

pub(in crate::url) fn basic_parse_with_state_override<Slot>(
    input: UrlInput<'_>,
    url: &mut Url<String, Slot>,
    state_override: State,
    encoding: Option<&str>,
) -> bool {
    parse_component::<false, _>(input, url, state_override, encoding)
}

#[inline]
fn parse_component<const REPLACE: bool, Slot>(
    input: UrlInput<'_>,
    url: &mut Url<String, Slot>,
    state_override: State,
    encoding: Option<&str>,
) -> bool {
    // When the operation starts by emptying the component we can replace
    // it in one move. Otherwise the state override appends to it.
    if let UrlInput::Utf8(text) = input
        && text.len()
            < (u32::MAX as usize)
                .saturating_sub(url.serialization.len())
                .saturating_sub(3)
    {
        let bytes = text.as_bytes();
        let appended = match state_override {
            State::PathStart
                if url.scheme_type() != SchemeType::File
                    && scan::scan_path(bytes, 0, url.is_special()) == bytes.len() =>
            {
                url.write_path_text(text, REPLACE);
                true
            }
            State::Query if scan::QUERY.find(bytes) == bytes.len() => {
                if REPLACE {
                    url.set_query(Some(text));
                } else {
                    url.append_query_text(text);
                }
                true
            }
            State::Fragment if scan::FRAGMENT.find(bytes) == bytes.len() => {
                if REPLACE {
                    url.set_fragment(Some(text));
                } else {
                    if url.components.fragment_start == u32::MAX {
                        url.serialization.reserve(1 + text.len());
                        url.set_fragment_to_empty();
                    }
                    url.serialization.push_str(text);
                }
                true
            }
            _ => false,
        };
        if appended {
            #[cfg(feature = "debug-validation-errors")]
            validate_url_units(input, state_override, 0);
            #[cfg(debug_assertions)]
            url.as_url_ref().verify_invariants();
            return true;
        }
    }
    if !cfg!(feature = "debug-validation-errors")
        && (state_override == State::Fragment
            || (state_override == State::Query && output_encoding(encoding) == UTF_8)
            || (state_override == State::PathStart
                && !matches!(input, UrlInput::Utf8(_))
                && url.scheme_type() != SchemeType::File))
        && input.len() < (u32::MAX as usize).saturating_sub(url.serialization.len()) / 9
    {
        encode_override(input, url, state_override, REPLACE);
        return true;
    }
    if !REPLACE && url.serialization.len() < u32::MAX as usize - 8 {
        match state_override {
            State::Port if !input.contains_tab_or_newline() => return parse_and_set_port(url, input),
            State::Host | State::Hostname
                if !cfg!(feature = "debug-validation-errors")
                    && url.is_special()
                    && url.scheme_type() != SchemeType::File
                    && input.len() < u32::MAX as usize - 8 - url.serialization.len()
                    && let UrlInput::Utf8(text) = input
                    && let Some(result) = set_domain(url, text, state_override) =>
            {
                return result;
            }
            _ => (),
        }
    }
    if REPLACE {
        match state_override {
            State::PathStart => url.set_path([]),
            State::Query => url.set_query(Some("")),
            State::Fragment => url.set_fragment(Some("")),
            _ => unreachable!(),
        }
    }
    override_slow(input, url, state_override, encoding)
}

// No byte can change state inside a query or fragment setter. Discard
// tabs and newlines in the same pass that transcodes and escapes the input.
fn encode_override<Slot>(input: UrlInput<'_>, url: &mut Url<String, Slot>, state: State, replace: bool) {
    use crate::url::percent_encoding::PercentEncoder;
    use PercentEncodeSet::{Fragment, Path, Query, SpecialQuery};
    const fn table(set: PercentEncodeSet) -> [[u8; 4]; 256] {
        let mut table = set.short_table();
        table[b'\t' as usize] = [0; 4];
        table[b'\n' as usize] = [0; 4];
        table[b'\r' as usize] = [0; 4];
        table
    }
    let mut buffer = if state == State::Fragment {
        PercentEncoder::<259>::new(Fragment, &const { table(Fragment) })
    } else if state == State::PathStart {
        PercentEncoder::new(Path, &const { table(Path) })
    } else if url.is_special() {
        PercentEncoder::new(SpecialQuery, &const { table(SpecialQuery) })
    } else {
        PercentEncoder::new(Query, &const { table(Query) })
    };
    buffer.field(input);
    buffer.finish_with(|text| {
        if state == State::PathStart {
            if scan::scan_path(text.as_bytes(), 0, url.is_special()) == text.len() {
                url.write_path_text(&text, replace);
            } else {
                if replace {
                    url.set_path([]);
                }
                override_slow(UrlInput::Utf8(&text), url, state, None);
            }
        } else if state == State::Query {
            if replace {
                url.set_query(Some(&text));
            } else {
                url.append_query_text(&text);
            }
        } else if replace || url.components.fragment_start == u32::MAX {
            url.set_fragment(Some(&text));
        } else {
            url.serialization.push_str(&text);
        }
    });
}

#[inline(never)]
fn override_slow<Slot>(
    input: UrlInput<'_>,
    url: &mut Url<String, Slot>,
    state_override: State,
    encoding: Option<&str>,
) -> bool {
    // Reuse the serialization, including any spare capacity. Keep a backup only
    // when expansion might overflow a component offset. Allow room for URL
    // punctuation and for even a compatibility decomposition followed by
    // Punycode, or a percent-encoded numeric character reference.
    let available = (u32::MAX as usize).saturating_sub(url.serialization.len());
    let mut parsed = Url {
        serialization: if available >= 16 && input.len() <= (available - 16) / 256 {
            std::mem::take(&mut url.serialization)
        } else {
            url.serialization.clone()
        },
        components: url.components,
        blob_url_entry: None,
    };
    let result = apply_override(input, &mut parsed, state_override, output_encoding(encoding));
    if exceeds_maximum_length(&parsed) {
        return false;
    }
    #[cfg(debug_assertions)]
    parsed.verify_invariants();
    url.serialization = parsed.serialization;
    url.components = parsed.components;
    result
}

fn apply_override(
    input: UrlInput<'_>,
    parsed_url: &mut Url,
    state_override: State,
    encoding: &'static Encoding,
) -> bool {
    // NB: States that append to url's path, query, or fragment do so at the end of url's serialization, so detach
    //     everything that follows that component while parsing.
    let tail = match state_override {
        State::PathStart | State::Path | State::OpaquePath => parsed_url.detach_tail(true),
        State::Query => {
            let tail = parsed_url.detach_tail(false);
            if parsed_url.query().is_none() {
                parsed_url.set_query_to_empty();
            }
            tail
        }
        State::Fragment => {
            if parsed_url.fragment().is_none() {
                parsed_url.set_fragment_to_empty();
            }
            None
        }
        _ => None,
    };

    let result = parse_override(input, parsed_url, state_override, encoding);

    if let Some(tail) = tail {
        parsed_url.reattach(tail);
    }
    if parsed_url.host_kind() == HostKind::Null
        && matches!(state_override, State::Path | State::PathStart | State::OpaquePath)
    {
        parsed_url.update_empty_first_segment_marker();
    }
    result
}

// The host and hostname setters stop at a path, query or fragment delimiter.
// For an ordinary domain the first interesting byte is also the end of the host.
#[inline]
fn set_domain<Slot>(url: &mut Url<String, Slot>, text: &str, state: State) -> Option<bool> {
    let bytes = text.as_bytes();
    let end = scan::LOWERCASE_HOST.find_short(bytes);
    if end == 0 || crate::url::host::ends_in_a_number_checker(&bytes[..end]) {
        return None;
    }
    let port = match bytes.get(end) {
        Some(b':') => {
            if state == State::Hostname {
                return Some(false);
            }
            let port = UrlInput::Utf8(&text[end + 1..]);
            if port.contains_tab_or_newline() {
                return None;
            }
            Some(port)
        }
        None | Some(b'/' | b'\\' | b'?' | b'#') => None,
        _ => return None,
    };
    url.set_host(HostKind::Domain, &text[..end]);
    Some(port.is_none_or(|port| parse_and_set_port(url, port)))
}

// https://url.spec.whatwg.org/#host-state
fn parse_host_override(url: &mut Url, input: UrlInput<'_>, state: State) -> Option<()> {
    let is_special = url.is_special();
    let length = match input {
        UrlInput::Utf8(input) => {
            let bytes = input.as_bytes();
            let end = memchr::memchr3(b'/', b'?', b'#', bytes).unwrap_or(bytes.len());
            if is_special {
                memchr::memchr(b'\\', &bytes[..end]).unwrap_or(end)
            } else {
                end
            }
        }
        _ => input
            .find_ascii(|byte| matches!(byte, b'/' | b'?' | b'#') || (is_special && byte == b'\\'))
            .unwrap_or(input.len()),
    };
    let authority = input.slice(0..length);

    // https://url.spec.whatwg.org/#hostname-state
    // 2, 4. A colon inside an IPv6 literal does not start a port. Brackets anywhere
    // else will be rejected by the host parser.
    let port_start = if authority.starts_with("[") {
        let Some(bracket) = authority.find(']') else {
            report_validation_error(State::Host, 0, None, "IPv6-unclosed");
            return None;
        };
        let end = bracket + 1;
        authority.suffix(end).find(':').map(|i| end + i)
    } else {
        authority.find(':')
    };
    let host = authority.slice(0..port_start.unwrap_or(authority.len()));

    // 2.1, 3.1. A special URL or a URL with a port requires a host.
    if host.is_empty() && (is_special || port_start.is_some()) {
        return None;
    }
    // 2.2. The hostname setter cannot also set the port.
    if port_start.is_some() && state == State::Hostname {
        return None;
    }
    // 3.2. An empty host cannot have credentials or a port.
    if host.is_empty() && (url.includes_credentials() || url.port().is_some()) {
        return None;
    }

    // 2.3–5, 3.3–5. Set the host before parsing the port. If the port is invalid, the
    // host setter still takes effect.
    if !parse_and_set_host(url, host) {
        return None;
    }
    if let Some(colon) = port_start
        && !parse_and_set_port(url, authority.suffix(colon + 1))
    {
        return None;
    }
    Some(())
}

// https://url.spec.whatwg.org/#port-state
fn parse_and_set_port<Slot>(url: &mut Url<String, Slot>, input: UrlInput<'_>) -> bool {
    // With an override, stop at the first non-digit and ignore the rest.
    let Some((length, value)) = super::parse_port(input) else {
        return false;
    };
    if length == 0 {
        return false;
    }
    url.set_port((Some(value) != url.scheme_type().default_port()).then_some(value));
    true
}

// Parse into scratch space because a failed parse must leave the previous host in place.
fn parse_and_set_host(url: &mut Url, input: UrlInput<'_>) -> bool {
    if let UrlInput::Utf8(host) = input
        && url.is_special()
        && !host.is_empty()
        && scan::LOWERCASE_HOST.find_short(host.as_bytes()) == host.len()
        && !crate::url::host::ends_in_a_number_checker(host.as_bytes())
    {
        #[cfg(feature = "debug-validation-errors")]
        crate::url::idna::validate_ascii_domain(host);
        let host = if url.scheme_type() == SchemeType::File && host == "localhost" {
            ""
        } else {
            host
        };
        url.set_host(HostKind::Domain, host);
        return true;
    }
    let mut host = String::new();
    let Some(kind) = parse_host_into(input, !url.is_special(), &mut host) else {
        return false;
    };
    if url.scheme_type() == SchemeType::File && kind == HostKind::Domain && host == "localhost" {
        host.clear();
    }
    url.set_host(kind, &host);
    true
}

// https://url.spec.whatwg.org/#concept-basic-url-parser
// With a state override no scheme or base URL resolution is needed. Leave
// leading and trailing controls alone, but still discard tabs and newlines.
fn clean_override_input<'a>(input: UrlInput<'a>, state: State, storage: &'a mut String) -> UrlInput<'a> {
    if !input.contains_tab_or_newline() {
        return input;
    }
    report_validation_error(state, 0, input.first_code_point(), "invalid-URL-unit");
    storage.extend(input.chars().filter(|c| !matches!(c, '\t' | '\r' | '\n')));
    UrlInput::Utf8(storage)
}

fn parse_override(input: UrlInput<'_>, url: &mut Url, mut state: State, encoding: &'static Encoding) -> bool {
    let mut cleaned = String::new();
    let mut input = clean_override_input(input, state, &mut cleaned);
    #[cfg(feature = "debug-validation-errors")]
    let length = input.len();

    // States that precede a host or path pass the unconsumed input on to
    // the corresponding component parser.
    loop {
        match state {
            State::SchemeStart | State::Scheme => return parse_scheme_override(input, url, state, false),
            State::NoScheme | State::Relative | State::RelativeSlash => return false,
            State::SpecialRelativeOrAuthority
            | State::SpecialAuthoritySlashes
            | State::SpecialAuthorityIgnoreSlashes => {
                if state == State::SpecialRelativeOrAuthority && !input.starts_with("//") {
                    return false;
                }
                let slashes = input.ascii_prefix_length(|b| matches!(b, b'/' | b'\\'));
                input = input.suffix(slashes);
                url.append_authority_start();
                state = State::Authority;
            }
            State::PathOrAuthority => {
                if input.starts_with("/") {
                    input = input.suffix(1);
                    url.append_authority_start();
                    state = State::Authority;
                } else {
                    url.start_path();
                    state = State::Path;
                }
            }
            // https://url.spec.whatwg.org/#host-state
            State::Authority | State::Host | State::Hostname => {
                if url.scheme_type() != SchemeType::File {
                    return parse_host_override(url, input, state).is_some();
                }
                state = State::FileHost;
            }
            State::Port => return parse_and_set_port(url, input),
            State::File => {
                url.serialization.clear();
                url.append_scheme("file");
                url.append_authority_start();
                if matches!(input.first_code_point(), Some('/' | '\\')) {
                    input = input.suffix(1);
                    state = State::FileSlash;
                } else {
                    url.start_path();
                    state = State::Path;
                }
            }
            State::FileSlash => {
                if matches!(input.first_code_point(), Some('/' | '\\')) {
                    input = input.suffix(1);
                    state = State::FileHost;
                } else {
                    url.start_path();
                    state = State::Path;
                }
            }
            // https://url.spec.whatwg.org/#file-host-state
            State::FileHost => {
                let end = input
                    .find_ascii(|b| matches!(b, b'/' | b'\\' | b'?' | b'#'))
                    .unwrap_or(input.len());
                if end == 0 {
                    url.set_host(HostKind::Domain, "");
                    return true;
                }
                return parse_and_set_host(url, input.slice(0..end));
            }
            // https://url.spec.whatwg.org/#path-start-state
            State::PathStart => {
                if url.is_special() && input.starts_with("\\") {
                    report_validation_error(state, 0, Some('\\'), "invalid-reverse-solidus");
                    input = input.suffix(1);
                } else if input.starts_with("/") {
                    input = input.suffix(1);
                } else if !url.is_special() && input.is_empty() && url.host_kind() != HostKind::Null {
                    return true;
                }
                state = State::Path;
            }
            State::Path | State::OpaquePath | State::Query | State::Fragment => {
                let converted;
                let text = match input {
                    UrlInput::Utf8(text) => text,
                    _ => {
                        converted = input.chars().collect::<String>();
                        converted.as_str()
                    }
                };
                Parser {
                    encoding,
                    #[cfg(feature = "debug-validation-errors")]
                    input_length: length - input.len() + text.len(),
                }
                .append_tail::<true>(url, text, state);
                return true;
            }
        }
    }
}

impl<Slot> Url<String, Slot> {
    /// Basic URL parse with a scheme start override and an implicit trailing colon.
    // https://url.spec.whatwg.org/#dom-url-protocol
    pub fn set_protocol<'a>(&mut self, input: impl Into<UrlInput<'a>>) -> bool {
        let mut cleaned = String::new();
        let input = clean_override_input(input.into(), State::SchemeStart, &mut cleaned);
        parse_scheme_override(input, self, State::SchemeStart, true)
    }
}

// https://url.spec.whatwg.org/#scheme-state
fn parse_scheme_override<Slot>(
    input: UrlInput<'_>,
    url: &mut Url<String, Slot>,
    state: State,
    implicit_colon: bool,
) -> bool {
    if state == State::SchemeStart && !input.first_code_point().is_some_and(|c| c.is_ascii_alphabetic()) {
        return false;
    }
    let length = input.ascii_prefix_length(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'));
    if !(implicit_colon && length == input.len() || input.suffix(length).starts_with(":")) {
        return false;
    }
    let input = input.slice(0..length);
    let mut lower = String::new();
    let scheme = match input {
        UrlInput::Utf8(text) if !text.bytes().any(|b| b.is_ascii_uppercase()) => text,
        _ => {
            input.append_ascii_lowercase_to(&mut lower);
            lower.as_str()
        }
    };

    // A special URL cannot change into a non-special URL or vice versa.
    if url.is_special() != is_special_scheme(scheme.as_bytes())
        || ((url.includes_credentials() || url.port().is_some()) && scheme == "file")
        || (url.scheme_type() == SchemeType::File && url.has_empty_host())
    {
        return true;
    }
    if length > u32::MAX as usize - (url.as_str().len() - url.scheme().len()) {
        return false;
    }
    url.set_scheme(scheme);
    if url.port().is_some() && url.port() == url.scheme_type().default_port() {
        url.set_port(None);
    }
    true
}
