/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Parse and serialize credentials, host and port. Retain the original
//! serialization when all three already have their canonical form.

use std::borrow::Cow;

use super::{InputBuffer, Parser};
use crate::url::host::{self, Ipv6Host, ends_in_a_number_checker, ipv4_serialization, parse_ipv6_address};
use crate::url::percent_encoding::{self, PercentEncodeSet, percent_encode_str_into};
use crate::url::scan::{self, HOST, LOWERCASE_HOST};
use crate::url::{HostKind, ParsedUrl, SchemeType, State, URL_OFFSET_NONE, Url, UrlComponents, UrlInput, idna};

#[inline]
pub(super) fn authority_components(
    scheme_type: SchemeType,
    start: usize,
    host_kind: HostKind,
    end: usize,
) -> UrlComponents {
    UrlComponents {
        scheme_type,
        scheme_end: (start - 3) as u32,
        host_kind,
        username_end: start as u32,
        host_start: start as u32,
        host_end: end as u32,
        path_start: end as u32,
        ..UrlComponents::default()
    }
}

// Rewriting the host or credentials can grow the authority even if the
// suffix needs no changes. Check the actual prefix before copying the tail.
#[inline]
pub(super) fn finish_clean_authority<'a>(
    mut serialization: String,
    tail: &str,
    components: UrlComponents,
) -> Option<ParsedUrl<'a>> {
    super::checked_offset(serialization.len(), tail.len())?;
    serialization.push_str(tail);
    Some(ParsedUrl {
        serialization: Cow::Owned(serialization),
        components,
        blob_url_entry: (),
    })
}

// The consumed length may differ from the serialized length. Strip leading
// zeroes and omit the default port without formatting it back into decimal.
#[inline(always)]
pub(super) fn port_length(input: &[u8], scheme_type: SchemeType) -> Option<(usize, usize, u16)> {
    let (length, value) = super::parse_port(UrlInput::Latin1(input))?;
    if length == 0 || Some(value) == scheme_type.default_port() {
        return Some((length, 0, 0));
    }
    let significant = if value < 10 {
        1
    } else if length > 1 && input[0] == b'0' {
        1 + value.ilog10() as usize
    } else {
        length
    };
    Some((length, significant, value))
}

#[inline(always)]
pub(super) fn split_port(input: &str, scheme_type: SchemeType) -> Option<(usize, &str, u16)> {
    let (length, digits, value) = port_length(input.as_bytes(), scheme_type)?;
    let significant = if digits == 0 {
        ""
    } else if digits == length {
        &input[..length]
    } else {
        &input[length - digits..length]
    };
    Some((length, significant, value))
}

pub(super) fn file_url(input: &str) -> Url {
    const PREFIX: &str = "file://";
    let mut serialization =
        String::with_capacity(PREFIX.len() + 1 + input.len() + scan::escape_growth(input.as_bytes()));
    serialization.push_str(PREFIX);
    Url {
        serialization,
        components: authority_components(SchemeType::File, PREFIX.len(), HostKind::Domain, PREFIX.len()),
        blob_url_entry: None,
    }
}

// https://url.spec.whatwg.org/#authority-state
#[inline]
pub(super) fn split_credentials(input: &str, special: bool) -> Option<(&str, &str)> {
    let bytes = input.as_bytes();
    if let Some(rest) = input.strip_prefix('@')
        && !rest.as_bytes().contains(&b'@')
    {
        return Some(("", rest));
    }
    if !special && bytes.len() <= 64 && !bytes.contains(&b'@') {
        return None;
    }
    let end = if special {
        scan::SPECIAL_AUTHORITY_END.find(bytes)
    } else {
        scan::OPAQUE_AUTHORITY_END.find(bytes)
    };
    let at = if end < 8 {
        bytes[..end].iter().rposition(|&b| b == b'@')?
    } else {
        memchr::memrchr(b'@', &bytes[..end])?
    };
    if at + 1 == end || bytes[at + 1] == b':' {
        return None;
    }
    Some((&input[..at], &input[at + 1..]))
}

// Everything before the last '@' goes through the userinfo encode
// set, except for the first ':'. An empty password loses its separator.
struct Credentials<'a> {
    text: &'a str,
    username_end: usize,
    encoded_length: usize,
}

impl<'a> Credentials<'a> {
    fn new(mut text: &'a str) -> Option<Self> {
        if text.len() >= 32 {
            let username_end = memchr::memchr(b':', text.as_bytes()).unwrap_or(text.len());
            if username_end + 1 == text.len() {
                text = &text[..username_end];
            }
            let growth = scan::USERINFO.growth(text.as_bytes()) - 2 * usize::from(username_end != text.len());
            return Some(Self {
                text,
                username_end,
                encoded_length: text.len().checked_add(growth)?,
            });
        }
        let mut escapes = 0;
        let mut separator = None;
        const USERINFO: [bool; 256] = PercentEncodeSet::Userinfo.table();
        for (i, byte) in text.bytes().enumerate() {
            if byte == b':' && separator.is_none() {
                separator = Some(i);
            } else if USERINFO[usize::from(byte)] {
                escapes += 1;
            }
        }
        let username_end = separator.unwrap_or(text.len());
        if username_end + 1 == text.len() {
            text = &text[..username_end];
        }
        Some(Self {
            text,
            username_end,
            encoded_length: text.len() + 2 * escapes,
        })
    }

    fn host_start(&self, start: usize) -> Option<u32> {
        // Nonempty credentials are followed by '@'.
        let length = self.encoded_length.checked_add(usize::from(self.encoded_length != 0))?;
        super::checked_offset(start, length)
    }

    fn append(self, output: &mut String, components: &mut UrlComponents) {
        if self.encoded_length == 0 {
            return;
        }
        if self.encoded_length == self.text.len() {
            output.push_str(self.text);
        } else if self.text.len() >= 32 {
            let (username, password) = self.text.split_at(self.username_end);
            percent_encode_str_into(username, PercentEncodeSet::Userinfo, false, output);
            components.username_end = output.len() as u32;
            if let Some(password) = password.strip_prefix(':') {
                output.push(':');
                percent_encode_str_into(password, PercentEncodeSet::Userinfo, false, output);
            }
        } else {
            // Escapes are common in passwords. Emit an escaped run without
            // starting another scan at the separator.
            const USERINFO: [bool; 256] = PercentEncodeSet::Userinfo.table();
            for (index, byte) in self.text.bytes().enumerate() {
                if index == self.username_end {
                    components.username_end = output.len() as u32;
                    output.push(':');
                } else if USERINFO[usize::from(byte)] {
                    percent_encoding::append_percent_encoded_byte(output, byte);
                } else {
                    output.push(char::from(byte));
                }
            }
            if self.username_end == self.text.len() {
                components.username_end = output.len() as u32;
            }
        }
        output.push('@');
    }
}

struct Authority<'a> {
    host: &'a str,
    rest: &'a str,
    uppercase: bool,
    encoded: bool,
    ipv6: bool,
    port_digits: &'a str,
    port_value: u16,
    canonical_port: bool,
}

#[inline(always)]
fn host_and_port(input: &str, scheme_type: SchemeType, mut host_length: usize) -> Option<Authority<'_>> {
    let special = scheme_type.is_special();
    let bytes = input.as_bytes();
    let ipv6 = bytes.first() == Some(&b'[');
    let mut uppercase = false;
    let mut encoded = false;
    if ipv6 {
        let end = scan::IPV6_HOST_END.find_short(bytes);
        if bytes.get(end) != Some(&b']') {
            return None;
        }
        host_length = end + 1;
    } else {
        uppercase = special && bytes.get(host_length).is_some_and(u8::is_ascii_uppercase);
        if uppercase {
            host_length += HOST.find_short(&bytes[host_length..]);
        }
        // A forbidden domain code point can combine with a following mark during
        // normalization. Check those characters on the ASCII result.
        encoded = bytes.get(host_length).is_some_and(|&byte| {
            if special {
                !matches!(byte, b'/' | b'\\' | b'?' | b'#' | b':' | b'@')
            } else {
                !byte.is_ascii() || byte.is_ascii_control()
            }
        });
        if encoded {
            let tail = &bytes[host_length..];
            host_length += if special {
                scan::SPECIAL_HOST_END.find_short(tail)
            } else {
                scan::OPAQUE_HOST_END.find_short(tail)
            };
        }
    }
    let host = &input[..host_length];
    let mut rest = &input[host_length..];
    let mut port_digits = "";
    let mut port_value = 0;
    let mut unchanged = true;
    if scheme_type != SchemeType::File
        && let Some(port) = rest.strip_prefix(':')
    {
        let (length, digits, value) = split_port(port, scheme_type)?;
        port_digits = digits;
        port_value = value;
        unchanged = length > 0 && port_digits.len() == length;
        rest = &port[length..];
    }
    if !matches!(rest.as_bytes().first(), Some(b'/' | b'?' | b'#') | None) && !(special && rest.starts_with('\\')) {
        return None;
    }
    Some(Authority {
        host,
        rest,
        uppercase,
        encoded,
        ipv6,
        port_digits,
        port_value,
        canonical_port: unchanged,
    })
}

impl Parser {
    pub(super) fn parse_authority_url<'a>(
        self,
        original: Option<&'a str>,
        scheme: &str,
        scheme_type: SchemeType,
        input: &str,
    ) -> Option<ParsedUrl<'a>> {
        let host_length = if scheme_type.is_special() {
            LOWERCASE_HOST.find_short(input.as_bytes())
        } else {
            scan::OPAQUE_HOST.find_short(input.as_bytes())
        };
        let prefix = match original {
            Some(text) => &text[..scheme.len() + 3],
            None => scheme_type.authority_prefix().unwrap_or(scheme),
        };
        self.authority_url(original, prefix, scheme.len(), scheme_type, input, host_length)
    }

    pub(super) fn authority_url<'a>(
        self,
        original: Option<&'a str>,
        prefix: &str,
        scheme_end: usize,
        scheme_type: SchemeType,
        mut input: &str,
        mut host_length: usize,
    ) -> Option<ParsedUrl<'a>> {
        let special = scheme_type.is_special();
        let file = scheme_type == SchemeType::File;
        if special && !file && matches!(input.as_bytes().first(), Some(b'/' | b'\\')) {
            return self.special_network(input, scheme_type);
        }
        if file && input.len() >= 2 && super::starts_with_windows_drive_letter(input) {
            #[cfg(feature = "debug-validation-errors")]
            self.error(State::FileHost, &input[2..], "file-invalid-Windows-drive-letter-host");
            let url = file_url(input);
            return self.finish_url(url, input);
        }
        let mut credentials = None;
        let authority = loop {
            if let Some(fields) = host_and_port(input, scheme_type, host_length) {
                break fields;
            }
            // Only a prefix of credentials can make an otherwise invalid host or port valid.
            if file || credentials.is_some() {
                return None;
            }
            let (userinfo, remaining) = split_credentials(input, special)?;
            #[cfg(feature = "debug-validation-errors")]
            for (index, _) in input[..=userinfo.len()].match_indices('@') {
                self.error(State::Authority, &input[index..], "invalid-credentials");
            }
            credentials = Some(userinfo);
            input = remaining;
            host_length = if special {
                LOWERCASE_HOST.find_short(input.as_bytes())
            } else {
                scan::OPAQUE_HOST.find_short(input.as_bytes())
            };
        };
        if authority.host.is_empty() && ((special && !file) || input.starts_with(':') || credentials.is_some()) {
            return None;
        }
        let Authority {
            mut host,
            rest,
            mut uppercase,
            mut encoded,
            ipv6,
            port_digits,
            port_value,
            canonical_port,
        } = authority;
        let mut mapped = idna::AsciiDomain::new();
        if special && encoded {
            let result = if host.is_ascii() {
                host::map_encoded_domain(host, host_length, &mut mapped)
            } else if !host.as_bytes().contains(&b'%') {
                idna::mapped_ascii(host, &mut mapped)
            } else {
                Err(idna::MappingError::Fallback)
            };
            match result {
                Ok(()) => {
                    host = mapped.as_str();
                    uppercase = false;
                    encoded = false;
                }
                Err(idna::MappingError::Fallback) => (),
                Err(idna::MappingError::Invalid) => {
                    super::report_validation_error(State::Host, 0, None, "domain-to-ASCII");
                    return None;
                }
            }
        }
        let host_length = host.len();
        let bytes = host.as_bytes();
        #[cfg(feature = "debug-validation-errors")]
        if special && !host.is_empty() && !encoded && !host.starts_with('[') {
            idna::validate_ascii_domain(host);
        }
        let mut unchanged = !encoded && canonical_port && mapped.is_empty();
        let mut ipv4_buffer = [0; 16];
        let mut ipv6_buffer = [0; 64];
        let kind = if ipv6 {
            match parse_ipv6_address(&bytes[1..host_length - 1], &mut ipv6_buffer)? {
                Ipv6Host::Canonical { uppercase: mixed_case } => uppercase = mixed_case,
                Ipv6Host::Rewritten(text) => {
                    host = text;
                    uppercase = false;
                    unchanged = false;
                }
            }
            HostKind::Ipv6
        } else if encoded {
            HostKind::Null
        } else if !special {
            HostKind::Opaque
        } else if ends_in_a_number_checker(host.as_bytes()) {
            let address = ipv4_serialization(host, &mut ipv4_buffer)?;
            unchanged &= std::ptr::eq(host, address);
            host = address;
            uppercase = false;
            HostKind::Ipv4
        } else {
            HostKind::Domain
        };
        let host_length = host.len();
        let localhost = file && host.eq_ignore_ascii_case("localhost");
        let mut start = scheme_end + 3;
        let mut components = authority_components(scheme_type, start, kind, start);
        if matches!(credentials, Some("" | ":")) {
            unchanged = false;
            credentials = None;
        }
        let credentials = if let Some(user) = credentials {
            let credentials = Credentials::new(user)?;
            components.host_start = credentials.host_start(start)?;
            components.username_end = super::checked_offset(start, credentials.username_end)?;
            start = components.host_start as usize;
            unchanged &= credentials.encoded_length == user.len();
            Some(credentials)
        } else {
            None
        };
        components.has_port = !port_digits.is_empty();
        components.port = port_value;
        let port_length = port_digits.len() + usize::from(components.has_port);
        // For a host that still needs mapping, check the actual length once
        // it has been written. The input can be longer than the result.
        if !encoded && !localhost {
            components.host_end = super::checked_offset(start, host_length)?;
            components.path_start = super::checked_offset(components.host_end as usize, port_length)?;
        }
        let slash = special && !rest.starts_with('/');
        let drive = file && rest.as_bytes().get(2) == Some(&b'|');
        if let Some(text) = original
            && unchanged
            && !slash
            && !localhost
            && !drive
        {
            let end = text.len() - rest.len();
            components.path_start = end as u32;
            if rest.len() <= 1 && (rest.is_empty() || rest == "/")
                || self.scan_suffix(rest.as_bytes(), end, &mut components).is_some()
            {
                let mut serialization = Cow::Borrowed(text);
                if uppercase {
                    serialization.to_mut()[start..start + host_length].make_ascii_lowercase();
                }
                return Some(ParsedUrl {
                    serialization,
                    components,
                    blob_url_entry: (),
                });
            }
            let state = match rest.as_bytes()[0] {
                b'/' => State::Path,
                b'?' => State::Query,
                b'#' => State::Fragment,
                _ => unreachable!(),
            };
            let mut parsed = self.normalize(&text[..end], &rest[1..], components, state)?;
            if uppercase {
                parsed.serialization.to_mut()[start..start + host_length].make_ascii_lowercase();
            }
            return Some(parsed);
        }
        if special && !file && credentials.is_none() && !encoded && prefix.len() == scheme_end + 3 {
            #[cfg(feature = "debug-validation-errors")]
            if rest.starts_with('\\') {
                self.error(State::PathStart, rest, "invalid-reverse-solidus");
            }
            return self.rewrite_special_authority::<true>(
                prefix,
                Some(host),
                port_digits,
                super::strip_slash(rest),
                components,
                uppercase,
            );
        }
        let extra = if encoded {
            if special {
                8 + host.len() / 2
            } else {
                PercentEncodeSet::C0Control.delimiters().growth(host.as_bytes())
            }
        } else {
            0
        };
        let path_start = components.path_start as usize;
        let mut tail = rest;
        let clean = if drive || localhost || encoded {
            false
        } else {
            if special {
                #[cfg(feature = "debug-validation-errors")]
                if rest.starts_with('\\') {
                    self.error(State::PathStart, rest, "invalid-reverse-solidus");
                }
                tail = super::strip_slash(rest);
            }
            tail.is_empty()
                || self
                    .scan_suffix(tail.as_bytes(), path_start + usize::from(special), &mut components)
                    .is_some()
        };
        let growth = if clean || rest.is_empty() || rest == "/" {
            0
        } else {
            scan::escape_growth(rest.as_bytes())
        };
        let mut output =
            String::with_capacity(start + host.len() + port_length + rest.len() + usize::from(slash) + extra + growth);
        output.push_str(prefix);
        if prefix.len() == scheme_end {
            output.make_ascii_lowercase();
            output.push_str("://");
        } else if prefix.len() == scheme_end + 1 {
            output.push_str("//");
        }
        if let Some(credentials) = credentials {
            credentials.append(&mut output, &mut components);
        }
        if encoded {
            if special {
                components.host_kind = host::parse_domain(host.into(), &mut output)?;
                if file && &output[start..] == "localhost" {
                    output.truncate(start);
                }
            } else {
                percent_encode_str_into(host, PercentEncodeSet::C0Control, false, &mut output);
                components.host_kind = HostKind::Opaque;
            }
        } else if !localhost {
            output.push_str(host);
            if uppercase {
                output[start..].make_ascii_lowercase();
            }
        }
        components.host_end = u32::try_from(output.len()).ok()?;
        if components.has_port {
            output.push(':');
            output.push_str(port_digits);
        }
        components.path_start = u32::try_from(output.len()).ok()?;
        if clean || rest.is_empty() || rest == "/" {
            if slash {
                output.push('/');
            }
            return finish_clean_authority(output, if slash { tail } else { rest }, components);
        }
        let rest =
            if slash && (components.query_start != URL_OFFSET_NONE || components.fragment_start != URL_OFFSET_NONE) {
                output.push('/');
                tail
            } else {
                rest
            };
        self.finish_url(
            Url {
                serialization: output,
                components,
                blob_url_entry: None,
            },
            rest,
        )
    }

    #[inline(never)]
    pub(super) fn rewrite_special_authority<'a, const PREPROCESSED: bool>(
        self,
        prefix: &str,
        host: Option<&str>,
        port_digits: &str,
        tail: &str,
        mut components: UrlComponents,
        uppercase: bool,
    ) -> Option<ParsedUrl<'a>> {
        let path_start = components.path_start as usize;
        let start = components.host_start as usize;
        let clean = tail.is_empty()
            || self
                .scan_suffix(tail.as_bytes(), path_start + 1, &mut components)
                .is_some();
        let mut buffer;
        let cleaned;
        let mut extra = 0;
        let mut tail = tail;
        if !clean {
            if !PREPROCESSED {
                buffer = InputBuffer::new();
                cleaned = self.clean_suffix(tail, &mut buffer);
                tail = &cleaned;
            }
            extra = scan::escape_growth(tail.as_bytes());
        }
        let mut output = String::with_capacity(path_start + 1 + tail.len() + extra);
        output.push_str(prefix);
        if let Some(host) = host {
            output.push_str(host);
            if uppercase {
                output[start..].make_ascii_lowercase();
            }
            if components.has_port {
                output.push(':');
            }
        }
        if components.has_port {
            output.push_str(port_digits);
        }
        if clean {
            output.push('/');
            return finish_clean_authority(output, tail, components);
        }
        let mut url = Url {
            serialization: output,
            components,
            blob_url_entry: None,
        };
        if components.fragment_start != URL_OFFSET_NONE || components.query_start != URL_OFFSET_NONE {
            url.serialization.push('/');
            return self.finish_url(url, tail);
        }
        self.append_tail::<false>(&mut url, tail, State::Path);
        if url.serialization.len() > URL_OFFSET_NONE as usize {
            return None;
        }
        Some(ParsedUrl {
            serialization: Cow::Owned(url.serialization),
            components: url.components,
            blob_url_entry: (),
        })
    }
}

#[test]
fn encoded_credentials_must_fit_before_the_host() {
    // Each space becomes "%20". Move the prefix up to the limit to test
    // both sides of the boundary without a large allocation.
    for spaces in [10, 64] {
        let user = " ".repeat(spaces);
        let credentials = Credentials::new(&user).unwrap();
        let length = 3 * spaces + 1;
        let start = u32::MAX as usize - length;
        assert_eq!(credentials.host_start("http://".len()), Some((7 + length) as u32));
        assert_eq!(credentials.host_start(start), Some(u32::MAX));
        assert_eq!(credentials.host_start(start + 1), None);
    }
}
