/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The URL as match patterns and globs see it.
//!
//! Patterns and globs must see the same URL. Any difference between the two would let a URL that a match pattern
//! matches slip past an exclude glob, so both are matched against this one view of a parsed URL:
//! - the scheme, as the URL parser lowercases it;
//! - the host as the URL parser serializes it, with any trailing dots of a domain left out;
//! - the port, if the URL has one other than the default port of its scheme;
//! - the path and the query, with percent-encoded unreserved characters decoded and other escapes in uppercase;
//! - no username or password, and no fragment.
//!
//! What a glob must look like: a glob is matched as a string against this view, as in other browsers. Globs are not
//! parsed as URLs, since they may start with "*", so the host in a glob must be written as the view has it: in
//! lowercase, without a trailing dot, and in punycode, as in "https://xn--bcher-kva.de/*". A glob with a host in
//! uppercase, with a trailing dot, or in Unicode never matches. Non-ASCII characters and escapes in a glob are
//! encoded as in a path, so "*café*" matches the path "/caf%C3%A9". A glob may name the default port of the scheme,
//! as in "https://example.com:443/*", and a glob that names no port matches every port.

use std::borrow::Cow;

use liburl_rust::url::{ExcludeFragment, HostKind, UrlRef};

use super::match_pattern::default_port;

/// The host of a URL, as matching sees it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct MatchingHost<'a> {
    /// The host as the URL parser serializes it.
    pub(crate) serialization: &'a str,
    pub(crate) kind: HostKind,
}

impl MatchingHost<'_> {
    /// The host that patterns and globs compare. A domain with a trailing dot names the same host in DNS as the
    /// domain without it, but the URL parser keeps the dot, so it is left out here.
    /// NB: A host of only dots keeps them, so that it never becomes the empty host of a file URL.
    pub(crate) fn name(&self) -> &str {
        if self.kind != HostKind::Domain {
            return self.serialization;
        }
        match without_trailing_dots(self.serialization) {
            "" => self.serialization,
            name => name,
        }
    }
}

pub(crate) fn without_trailing_dots(domain: &str) -> &str {
    domain.trim_end_matches('.')
}

/// A URL as match patterns and globs see it. See the module documentation.
#[derive(Clone, Debug)]
pub(crate) struct MatchingUrl<'a> {
    pub(crate) scheme: &'a str,
    pub(crate) host: Option<MatchingHost<'a>>,
    /// The port, if the URL has one. The URL parser leaves out the default port of a scheme.
    pub(crate) port: Option<u16>,
    /// The path, followed by "?" and the query if the URL has a query.
    pub(crate) path_and_query: Cow<'a, str>,
}

impl<'a> MatchingUrl<'a> {
    pub(crate) fn new(url: &'a UrlRef<'_>) -> Self {
        let host = url.serialized_host().map(|serialization| MatchingHost {
            serialization,
            kind: url.host_kind(),
        });
        let path_start = url.components().path_start as usize;
        Self {
            scheme: url.scheme(),
            host,
            port: url.port(),
            path_and_query: normalize_percent_encoding(&url.serialize(ExcludeFragment::Yes)[path_start..]),
        }
    }

    /// The serializations of the URL that globs are matched against: one with the port, and if the URL has a port, one
    /// without it, so that a glob that names a host without a port matches each port, as a match pattern does. A URL
    /// with no port is also serialized with the default port of its scheme, which a glob may name.
    pub(crate) fn glob_inputs(&self) -> impl Iterator<Item = String> + '_ {
        let other_port = match self.port {
            Some(_) => Some(None),
            None => default_port(self.scheme).map(Some),
        };
        std::iter::once(self.serialize(self.port)).chain(other_port.map(|port| self.serialize(port)))
    }

    fn serialize(&self, port: Option<u16>) -> String {
        let mut serialization = String::with_capacity(self.scheme.len() + self.path_and_query.len() + 32);
        serialization.push_str(self.scheme);
        serialization.push(':');
        if let Some(host) = &self.host {
            serialization.push_str("//");
            serialization.push_str(host.name());
            if let Some(port) = port {
                serialization.push(':');
                serialization.push_str(&port.to_string());
            }
        }
        serialization.push_str(&self.path_and_query);
        serialization
    }
}

fn is_unreserved(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~')
}

/// Decodes percent-encoded unreserved characters, which mean the same as the characters themselves, and writes the
/// hexadecimal digits of other escapes in uppercase, so that "/%6Cogin" and "/login", or "%c3%a9" and "%C3%A9", are the
/// same to matching.
/// https://www.rfc-editor.org/rfc/rfc3986#section-6.2.2
pub(crate) fn normalize_percent_encoding(input: &str) -> Cow<'_, str> {
    if !input.contains('%') {
        return Cow::Borrowed(input);
    }
    let bytes = input.as_bytes();
    let mut output = String::with_capacity(input.len());
    let mut index = 0;
    while index < bytes.len() {
        let escape = (bytes[index] == b'%' && index + 2 < bytes.len())
            .then(|| {
                let high = (bytes[index + 1] as char).to_digit(16)?;
                let low = (bytes[index + 2] as char).to_digit(16)?;
                Some((high * 16 + low) as u8)
            })
            .flatten();
        match escape {
            Some(byte) if is_unreserved(byte) => {
                output.push(byte as char);
                index += 3;
            }
            Some(_) => {
                output.push('%');
                output.push(bytes[index + 1].to_ascii_uppercase() as char);
                output.push(bytes[index + 2].to_ascii_uppercase() as char);
                index += 3;
            }
            // NB: A "%" that starts no escape is a character of its own.
            None if bytes[index] == b'%' => {
                output.push('%');
                index += 1;
            }
            // NB: Copy everything up to the next "%" at once. Both ends are on character boundaries, since "%" is
            //     ASCII.
            None => {
                let next = input[index..].find('%').map_or(input.len(), |offset| index + offset);
                output.push_str(&input[index..next]);
                index = next;
            }
        }
    }
    Cow::Owned(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percent_encoding() {
        assert_eq!(normalize_percent_encoding("/login"), "/login");
        assert_eq!(normalize_percent_encoding("/%6Cogin"), "/login");
        assert_eq!(normalize_percent_encoding("/%6cogin%2D%2e%5F%7e"), "/login-._~");
        assert_eq!(normalize_percent_encoding("/caf%c3%a9"), "/caf%C3%A9");
        assert_eq!(normalize_percent_encoding("/a%2fb%2Fc"), "/a%2Fb%2Fc");
        assert_eq!(normalize_percent_encoding("/%2A%3f%25"), "/%2A%3F%25");
        assert_eq!(normalize_percent_encoding("%"), "%");
        assert_eq!(normalize_percent_encoding("%4"), "%4");
        assert_eq!(normalize_percent_encoding("%zz%41"), "%zzA");
        assert_eq!(normalize_percent_encoding("é%é%41"), "é%éA");
        assert_eq!(normalize_percent_encoding("%%41"), "%A");
        assert_eq!(normalize_percent_encoding("%é"), "%é");
        assert_eq!(normalize_percent_encoding("é%"), "é%");
        assert_eq!(normalize_percent_encoding("%4é%é4"), "%4é%é4");

        // No input makes it panic, and it never changes text that has no escape.
        let pieces = ["%", "4", "1", "é", "a", "%C3", "%a9", "😀", "%7E"];
        for first in pieces {
            for second in pieces {
                for third in pieces {
                    let input = format!("{first}{second}{third}");
                    let output = normalize_percent_encoding(&input);
                    assert_eq!(normalize_percent_encoding(&output), output, "{input}");
                }
            }
        }
    }
}
