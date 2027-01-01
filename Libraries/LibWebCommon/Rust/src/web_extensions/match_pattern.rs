/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Match patterns.
//! https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/Match_patterns

use std::borrow::Cow;
use std::fmt;
use std::fmt::Write;

use liburl_rust::url::{HostKind, UrlRef, is_url_scheme_string, parse_host};
use liburl_rust::{BasicParseOptions, basic_parse};

use super::glob::{Glob, QuestionMark};
use super::matching_url::{MatchingUrl, domain_name, normalize_percent_encoding};

/// The longest match pattern, in bytes, that an extension can give.
pub const MAX_MATCH_PATTERN_LENGTH: usize = super::glob::MAX_GLOB_LENGTH;

/// Why a string is not a match pattern.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MatchPatternError {
    /// The pattern is longer than `MAX_MATCH_PATTERN_LENGTH` bytes, or its path is once percent-encoded.
    TooLong,
    /// The pattern has a line break, which no URL has.
    InvalidCharacter,
    /// There is no ":" after a non-empty scheme.
    MissingScheme,
    /// The scheme is not one a match pattern can name.
    UnsupportedScheme,
    /// The scheme is not followed by "//".
    MissingHostSeparator,
    /// The host is empty, which only a file pattern allows.
    EmptyHost,
    /// A "*" in the host that is not the whole host or followed by "." and a domain, at its start.
    InvalidHostWildcard,
    /// The host is not a valid host of a URL.
    InvalidHost,
    /// The port is not "*" or a number from 0 to 65535, or the scheme has no ports.
    InvalidPort,
    /// Nothing follows the host.
    EmptyPath,
}

impl fmt::Display for MatchPatternError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooLong => write!(
                formatter,
                "Match pattern is longer than {MAX_MATCH_PATTERN_LENGTH} bytes"
            ),
            Self::InvalidCharacter => formatter.write_str("Match pattern has a line break"),
            Self::MissingScheme => formatter.write_str("Match pattern has no scheme"),
            Self::UnsupportedScheme => formatter.write_str("Match pattern has an unsupported scheme"),
            Self::MissingHostSeparator => formatter.write_str("Match pattern has no \"//\" after its scheme"),
            Self::EmptyHost => formatter.write_str("Match pattern has an empty host"),
            Self::InvalidHostWildcard => formatter
                .write_str("\"*\" in the host of a match pattern must be the whole host or be followed by \".\""),
            Self::InvalidHost => formatter.write_str("Match pattern has an invalid host"),
            Self::InvalidPort => formatter.write_str("Match pattern has an invalid port"),
            Self::EmptyPath => formatter.write_str("Match pattern has an empty path"),
        }
    }
}

impl std::error::Error for MatchPatternError {}

// The schemes a match pattern can name, which "<all_urls>" matches. From MDN:
//     Firefox supports "http", "https", "ws", "wss", "file", and "ftp".
//     The special value <all_urls> matches all URLs with these schemes:
//     Firefox and Chrome: matches "http", "https", "ws", "wss", "ftp", and "file".
const PERMITTED_SCHEMES: &[&str] = &["http", "https", "ws", "wss", "ftp", "file"];

// The schemes the "*" scheme matches. From MDN:
//     All browsers match "http" and "https".
//     Firefox also matches "ws" and "wss".
// NB: A content script never runs in a WebSocket URL, so for content scripts this is the same as only "http" and
//     "https".
const WILDCARD_SCHEMES: &[&str] = &["http", "https", "ws", "wss"];

// INTEROP: The schemes that a URL pattern of a webRequest filter may name besides those of a match pattern: those of
//          extension pages and of data URLs. The browser tells no extension of a request for such a URL, other than one of
//          its own pages, so a pattern with one of these schemes is valid and matches nothing else.
const REQUEST_FILTER_SCHEMES_WITHOUT_REQUESTS: &[&str] =
    &["data", "moz-extension", "chrome-extension", "uuid-in-package"];

// INTEROP: The schemes of the URLs of extension pages, which a URL pattern of tabs.query() may name, as other browsers let
//          it name any scheme.
const EXTENSION_PAGE_SCHEMES: &[&str] = &["moz-extension", "chrome-extension"];

pub(crate) fn default_port(scheme: &str) -> Option<u16> {
    match scheme {
        "http" | "ws" => Some(80),
        "https" | "wss" => Some(443),
        "ftp" => Some(21),
        _ => None,
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum Schemes {
    Wildcard,
    AllUrls,
    One(&'static str),
}

impl Schemes {
    fn contains(&self, scheme: &str) -> bool {
        match self {
            Self::Wildcard => WILDCARD_SCHEMES.contains(&scheme),
            Self::AllUrls => PERMITTED_SCHEMES.contains(&scheme),
            Self::One(one) => *one == scheme,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum HostPattern {
    /// "*": any host.
    Any,
    /// "*.domain": the domain and any of its subdomains.
    DomainAndSubdomains {
        domain: String,
        /// Whether the pattern is "file://*.localhost/", which also matches the empty host that the URL parser gives
        /// a file URL for "localhost".
        includes_empty_file_host: bool,
    },
    /// Exactly this host, as matching sees it.
    Exact(String),
}

impl HostPattern {
    fn matches(&self, url: &MatchingUrl<'_>) -> bool {
        let Some(host) = &url.host else {
            return false;
        };
        let name = host.name();
        match self {
            Self::Any => true,
            Self::Exact(exact) => exact == name,
            Self::DomainAndSubdomains {
                domain,
                includes_empty_file_host,
            } => {
                if name == domain {
                    return true;
                }
                if *includes_empty_file_host && url.scheme == "file" && name.is_empty() {
                    return true;
                }
                // NB: An IP address has no subdomains.
                host.kind == HostKind::Domain
                    && name.len() > domain.len()
                    && name.ends_with(domain.as_str())
                    && name.as_bytes()[name.len() - domain.len() - 1] == b'.'
            }
        }
    }

    // Parses the host of a pattern. The pattern names a host the way the URL parser serializes it, so that a host in
    // uppercase, in Unicode, or an IP address in another notation matches.
    fn parse(host: &str, is_file: bool) -> Result<Self, MatchPatternError> {
        if host == "*" {
            return Ok(Self::Any);
        }
        if is_file && host.is_empty() {
            return Ok(Self::Exact(String::new()));
        }
        if host.is_empty() {
            return Err(MatchPatternError::EmptyHost);
        }

        let (host, match_subdomains) = match host.strip_prefix("*.") {
            Some(domain) => (domain, true),
            None => (host, false),
        };
        if host.contains('*') {
            return Err(MatchPatternError::InvalidHostWildcard);
        }
        if host.is_empty() {
            return Err(MatchPatternError::InvalidHostWildcard);
        }

        let parsed = parse_host(host).ok_or(MatchPatternError::InvalidHost)?;
        // NB: The host parser percent-decodes the host, so "%2A" becomes "*", which is no wildcard either.
        if parsed.serialization.contains('*') {
            return Err(MatchPatternError::InvalidHostWildcard);
        }
        if parsed.kind != HostKind::Domain {
            // NB: An IP address has no subdomains. Its host parser would also read the part after "*." as a whole
            //     address, so that "*.10.1" would name 10.0.0.1.
            if match_subdomains {
                return Err(MatchPatternError::InvalidHostWildcard);
            }
            return Ok(Self::Exact(parsed.serialization));
        }
        // NB: The URL parser gives a file URL whose host parses to exactly "localhost" an empty host. With a trailing
        //     dot, it is another host. This looks at the host before the trailing dots are left out.
        let is_file_localhost = is_file && parsed.serialization == "localhost";
        if is_file_localhost && !match_subdomains {
            return Ok(Self::Exact(String::new()));
        }
        if parsed.serialization.bytes().all(|byte| byte == b'.') {
            return Err(MatchPatternError::InvalidHost);
        }
        let domain = domain_name(&parsed.serialization);
        Ok(if match_subdomains {
            Self::DomainAndSubdomains {
                domain: domain.to_owned(),
                includes_empty_file_host: is_file_localhost,
            }
        } else {
            Self::Exact(domain.to_owned())
        })
    }
}

// Splits "host:port" or "[ipv6]:port" into its host and port.
fn split_port(authority: &str) -> Result<(&str, Option<&str>), MatchPatternError> {
    let port_separator = if authority.starts_with('[') {
        let host_end = authority.find(']').ok_or(MatchPatternError::InvalidHost)? + 1;
        match &authority[host_end..] {
            "" => None,
            rest if rest.starts_with(':') => Some(host_end),
            _ => return Err(MatchPatternError::InvalidHost),
        }
    } else {
        authority.find(':')
    };
    Ok(match port_separator {
        Some(separator) => (&authority[..separator], Some(&authority[separator + 1..])),
        None => (authority, None),
    })
}

fn parse_port(port: &str) -> Result<Option<u16>, MatchPatternError> {
    if port == "*" {
        return Ok(None);
    }
    if port.is_empty() || !port.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(MatchPatternError::InvalidPort);
    }
    // NB: As in URLs, a port may have leading zeros. Parsing fails for a port above 65535.
    port.parse().map(Some).map_err(|_| MatchPatternError::InvalidPort)
}

// Percent-encodes what the URL parser percent-encodes in both paths and queries, so that a pattern can name a path
// the way it is written in a URL, such as "/café" for "/caf%C3%A9".
// NB: Characters that the URL parser percent-encodes in only one of the path and the query, such as "{" and "'",
//     must be written in a pattern as they are in the URL. A "#" is left as it is, so that a pattern that has one
//     never matches, since URLs are matched without their fragment.
pub(crate) fn percent_encode_path(path: &str) -> String {
    percent_encode(path, &[' ', '"', '<', '>'])
}

// Percent-encodes what the URL parser percent-encodes in an opaque path, as that of "data:text/html,<b>": only controls
// and what is not ASCII.
// NB: The URL parser also encodes a space that ends the opaque path before a query or a fragment, which the caller
//     does.
fn percent_encode_opaque_path(path: &str) -> String {
    percent_encode(path, &[])
}

fn percent_encode(path: &str, also_encoded: &[char]) -> String {
    let mut encoded = String::with_capacity(path.len());
    for character in path.chars() {
        let needs_encoding = !character.is_ascii() || character.is_ascii_control() || also_encoded.contains(&character);
        if !needs_encoding {
            encoded.push(character);
            continue;
        }
        let mut buffer = [0; 4];
        for byte in character.encode_utf8(&mut buffer).bytes() {
            write!(encoded, "%{byte:02X}").expect("writing to a String does not fail");
        }
    }
    encoded
}

/// A parsed match pattern, which selects URLs by their scheme, host, port, path and query.
///
/// A pattern for a host may name a port, as in "https://example.com:8080/*". It then matches only URLs with that port,
/// counting the default port of the scheme. Without a port, or with the port "*", it matches URLs with any port.
/// INTEROP: Not every browser matches on the port: some accept such a pattern but never match it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MatchPattern {
    schemes: Schemes,
    host: HostPattern,
    /// The port a URL must have; none matches every port.
    port: Option<u16>,
    /// The glob the path and query must match; none matches every path.
    path: Option<Glob>,
}

impl MatchPattern {
    /// Parses a match pattern. A string that is not a valid match pattern gives an error, so it can never match
    /// anything by accident.
    pub fn parse(pattern: &str) -> Result<Self, MatchPatternError> {
        Self::parse_with_schemes(pattern, &[])
    }

    // Parses a match pattern that may also name the other schemes.
    fn parse_with_schemes(pattern: &str, other_schemes: &[&'static str]) -> Result<Self, MatchPatternError> {
        if pattern.len() > MAX_MATCH_PATTERN_LENGTH {
            return Err(MatchPatternError::TooLong);
        }
        if pattern == "<all_urls>" {
            return Ok(Self {
                schemes: Schemes::AllUrls,
                host: HostPattern::Any,
                port: None,
                path: None,
            });
        }
        // NB: No URL has a line break, and other browsers reject patterns with one.
        if pattern.contains(['\n', '\r', '\u{2028}', '\u{2029}']) {
            return Err(MatchPatternError::InvalidCharacter);
        }

        // Scheme.
        let Some(scheme_end) = pattern.find(':').filter(|index| *index > 0) else {
            return Err(MatchPatternError::MissingScheme);
        };
        // NB: The scheme is compared as it is: "HTTPS://example.com/*" is not a valid pattern.
        let scheme = &pattern[..scheme_end];
        let schemes = if scheme == "*" {
            Schemes::Wildcard
        } else if let Some(permitted) = PERMITTED_SCHEMES
            .iter()
            .chain(other_schemes)
            .find(|permitted| **permitted == scheme)
        {
            Schemes::One(permitted)
        } else {
            return Err(MatchPatternError::UnsupportedScheme);
        };
        let is_file = schemes == Schemes::One("file");

        // Host and port.
        let Some(after_separator) = pattern[scheme_end + 1..].strip_prefix("//") else {
            return Err(MatchPatternError::MissingHostSeparator);
        };
        let Some(authority_end) = after_separator.find('/') else {
            return Err(MatchPatternError::EmptyPath);
        };
        let authority = &after_separator[..authority_end];
        let path = &after_separator[authority_end..];

        let (host, port) = if is_file {
            // NB: File URLs have no port, and the host parser rejects a ":" in a host that is not an IPv6 address.
            (HostPattern::parse(authority, true)?, None)
        } else {
            if authority.is_empty() {
                return Err(MatchPatternError::EmptyHost);
            }
            let (host, port) = split_port(authority)?;
            let port = match port {
                Some(port) => parse_port(port)?,
                None => None,
            };
            (HostPattern::parse(host, false)?, port)
        };

        // Path.
        // NB: The path is percent-encoded and normalized as matching sees the path of a URL.
        let path = normalize_percent_encoding(&percent_encode_path(path)).into_owned();
        let path = Glob::new(&path, QuestionMark::Literal).map_err(|_| MatchPatternError::TooLong)?;
        // OPTIMIZATION: "/*" matches every path.
        let path = if path.is_prefix_followed_by_wildcard("/") {
            None
        } else {
            Some(path)
        };

        Ok(Self {
            schemes,
            host,
            port,
            path,
        })
    }

    /// Whether the pattern matches the URL, as the documentation of the `matching_url` module describes.
    pub fn matches<'a>(&self, url: impl Into<UrlRef<'a>>) -> bool {
        self.matches_url(&MatchingUrl::new(&url.into()))
    }

    pub(crate) fn matches_url(&self, url: &MatchingUrl<'_>) -> bool {
        self.matches_host_of_url(url)
            && match &self.path {
                Some(path) => path.matches(&url.path_and_query),
                None => true,
            }
    }

    /// Whether the pattern, as a host permission, grants the URL: whether it matches the scheme, host and port of the
    /// URL, as a host permission does not look at the path.
    // https://developer.chrome.com/docs/extensions/develop/concepts/declare-permissions
    pub fn grants_host_of<'a>(&self, url: impl Into<UrlRef<'a>>) -> bool {
        self.matches_host_of_url(&MatchingUrl::new(&url.into()))
    }

    fn matches_host_of_url(&self, url: &MatchingUrl<'_>) -> bool {
        self.matches_host_of_url_on_any_port(url)
            && (self.schemes == Schemes::AllUrls
                || self
                    .port
                    .is_none_or(|port| url.port.or_else(|| default_port(url.scheme)) == Some(port)))
    }

    fn matches_host_of_url_on_any_port(&self, url: &MatchingUrl<'_>) -> bool {
        let scheme = url.scheme;
        if !self.schemes.contains(scheme) {
            return false;
        }
        if self.schemes == Schemes::AllUrls {
            return true;
        }
        self.host.matches(url)
    }

    /// Whether the pattern, as a host permission, grants the cookies of the domain, as other browsers grant them: those
    /// that the hosts it matches get, whatever their port, over https, or also over http for a cookie that is not
    /// Secure, or for any cookie where `http_is_secure` says that the cookie jar counts http to the domain as secure. A
    /// domain cookie goes to each host that `domain_matches`, given the host and the domain, so a pattern of any of them
    /// grants it too.
    pub fn grants_cookie_of(
        &self,
        domain: &str,
        host_only: bool,
        secure: bool,
        http_is_secure: bool,
        domain_matches: &dyn Fn(&str, &str) -> bool,
    ) -> bool {
        if !self.schemes.contains("https") && ((secure && !http_is_secure) || !self.schemes.contains("http")) {
            return false;
        }
        let Some(url) = basic_parse(&format!("https://{domain}/"), BasicParseOptions::new()) else {
            return false;
        };
        if self.host.matches(&MatchingUrl::new(&UrlRef::from(&url))) {
            return true;
        }
        !host_only
            && match &self.host {
                HostPattern::Any => true,
                // NB: The pattern keeps its host without trailing dots, so the cookie domain is compared without them.
                HostPattern::Exact(host) | HostPattern::DomainAndSubdomains { domain: host, .. } => {
                    domain_matches(host, domain_name(domain))
                }
            }
    }

    /// Whether the pattern matches every URL of the scheme.
    pub fn matches_all_urls_with_scheme(&self, scheme: &str) -> bool {
        self.matches_every_host_with_scheme(scheme) && self.path.is_none()
    }

    /// Whether the pattern grants the hosts of the other one as a host permission: whether it matches URLs of every
    /// scheme, host and port that the other one matches URLs of, as a host permission does not look at the path.
    // https://developer.chrome.com/docs/extensions/reference/api/permissions#method-contains
    pub fn grants_hosts_of(&self, other: &MatchPattern) -> bool {
        if self.schemes == Schemes::AllUrls {
            return true;
        }
        let schemes = match other.schemes {
            Schemes::AllUrls => return false,
            Schemes::Wildcard => self.schemes == Schemes::Wildcard,
            Schemes::One(scheme) => self.schemes.contains(scheme),
        };
        let hosts = match (&self.host, &other.host) {
            (HostPattern::Any, _) => true,
            (_, HostPattern::Any) => false,
            (HostPattern::Exact(host), HostPattern::Exact(other_host)) => host == other_host,
            (HostPattern::Exact(_), HostPattern::DomainAndSubdomains { .. }) => false,
            (
                HostPattern::DomainAndSubdomains {
                    domain,
                    includes_empty_file_host,
                },
                HostPattern::Exact(other_host) | HostPattern::DomainAndSubdomains { domain: other_host, .. },
            ) => {
                let other_includes_empty_file_host = matches!(
                    other.host,
                    HostPattern::DomainAndSubdomains {
                        includes_empty_file_host: true,
                        ..
                    }
                );
                // NB: The empty host of a file URL is one that the pattern matches.
                if *includes_empty_file_host
                    && matches!(&other.host, HostPattern::Exact(other_host) if other_host.is_empty())
                {
                    return schemes && (self.port.is_none() || self.port == other.port);
                }
                (*includes_empty_file_host || !other_includes_empty_file_host)
                    && (other_host == domain
                        || (other_host.len() > domain.len()
                            && other_host.ends_with(domain.as_str())
                            && other_host.as_bytes()[other_host.len() - domain.len() - 1] == b'.'))
            }
        };
        schemes && hosts && (self.port.is_none() || self.port == other.port)
    }

    /// Whether the pattern matches URLs of every host with the scheme, on any port, if only with some paths. A host
    /// permission grants that, as it does not look at the path.
    pub fn matches_every_host_with_scheme(&self, scheme: &str) -> bool {
        self.schemes.contains(scheme) && self.host == HostPattern::Any && self.port.is_none()
    }
}

/// The schemes that a match pattern names, as the browser tells the user.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PatternSchemes {
    /// "<all_urls>": every URL of a scheme that a pattern may name.
    AllUrls,
    /// "*": the schemes of websites.
    Websites,
    One(&'static str),
}

/// The hosts that a match pattern names, as the browser tells the user.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PatternHosts<'a> {
    Any,
    DomainAndSubdomains(&'a str),
    Exact(&'a str),
}

impl MatchPattern {
    pub fn schemes(&self) -> PatternSchemes {
        match self.schemes {
            Schemes::AllUrls => PatternSchemes::AllUrls,
            Schemes::Wildcard => PatternSchemes::Websites,
            Schemes::One(scheme) => PatternSchemes::One(scheme),
        }
    }

    pub fn hosts(&self) -> PatternHosts<'_> {
        match &self.host {
            HostPattern::Any => PatternHosts::Any,
            HostPattern::DomainAndSubdomains { domain, .. } => PatternHosts::DomainAndSubdomains(domain),
            HostPattern::Exact(host) => PatternHosts::Exact(host),
        }
    }

    /// Whether the pattern matches URLs of one port only.
    pub fn has_port(&self) -> bool {
        self.port.is_some()
    }

    /// Whether the pattern matches every path of the hosts that it matches.
    pub fn matches_every_path(&self) -> bool {
        self.path.is_none()
    }

    /// The text of the pattern with the path "/*": the pattern of the URLs that it grants as a host permission, which
    /// does not look at the path. The text of a pattern that is not valid stays as it is. A port is written without
    /// leading zeros, so that a pattern of the longest length with those still parses with the path.
    pub fn with_every_path(pattern: &str) -> String {
        let Some((scheme, rest)) = pattern.split_once("://") else {
            return pattern.to_owned();
        };
        let authority = rest.split_once('/').map_or(rest, |(authority, _)| authority);
        match split_port(authority) {
            Ok((host, Some(port))) if port != "*" => match parse_port(port) {
                Ok(Some(port)) => format!("{scheme}://{host}:{port}/*"),
                _ => format!("{scheme}://{authority}/*"),
            },
            _ => format!("{scheme}://{authority}/*"),
        }
    }
}

/// A list of match patterns, which matches a URL that any of them matches.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct MatchPatternSet {
    patterns: Vec<MatchPattern>,
    /// The patterns of other schemes, such as "abp:*", which only parse_link_targets() gives: each a scheme with the glob
    /// that all of a URL after its ":" must match.
    patterns_without_host: Vec<(String, Glob)>,
}

impl MatchPatternSet {
    /// Parses each pattern, and fails on the first that is not valid.
    pub fn parse<'a>(patterns: impl IntoIterator<Item = &'a str>) -> Result<Self, MatchPatternError> {
        let patterns = patterns
            .into_iter()
            .map(MatchPattern::parse)
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self {
            patterns,
            patterns_without_host: Vec::new(),
        })
    }

    /// Parses each pattern, and fails on the first that is not valid with a message that names it, for an extension to
    /// read.
    pub fn parse_naming_invalid<'a>(patterns: impl IntoIterator<Item = &'a str>) -> Result<Self, String> {
        Self::parse_each(patterns, |_| true, &[])
    }

    /// Parses the URL patterns of tabs.query(), or of the documents that a menu item is for, which may also name the
    /// URLs of the pages of the extension whose URLs have the host, and fails on the first that is not valid with a
    /// message that names it. A pattern of the URLs of extension pages matches only those of the extension: one that
    /// names another extension matches nothing, so that no extension learns of the pages of another.
    pub fn parse_documents<'a>(
        patterns: impl IntoIterator<Item = &'a str>,
        extension_host: &str,
    ) -> Result<Self, String> {
        let mut set = Self::parse_each(patterns, |_| true, EXTENSION_PAGE_SCHEMES)?;
        set.keep_only_own_extension_pages(extension_host);
        Ok(set)
    }

    /// Parses the URL patterns of a webRequest filter of the extension whose URLs have the host, which may also name
    /// schemes of URLs whose requests no extension is told of, and fails on the first that is not valid with a message
    /// that names it. As for tabs.query(), a pattern of the URLs of extension pages matches only those of the extension,
    /// whose requests it may see.
    pub fn parse_request_filter<'a>(
        patterns: impl IntoIterator<Item = &'a str>,
        extension_host: &str,
    ) -> Result<Self, String> {
        let mut set = Self::parse_each(
            patterns,
            |pattern| Self::may_match_requests(pattern) || Self::names_extension_pages(pattern),
            EXTENSION_PAGE_SCHEMES,
        )?;
        set.keep_only_own_extension_pages(extension_host);
        Ok(set)
    }

    /// Parses patterns that select the URLs of links, as the targetUrlPatterns of a menu item do, and fails on the first
    /// that is not valid with a message that names it. As other browsers do, such a pattern may name any scheme: one of a
    /// match pattern or of an extension page has a host, and any other names the rest of the URL after its ":", as in
    /// "abp:*". Such patterns only match, and never grant access to anything.
    pub fn parse_link_targets<'a>(patterns: impl IntoIterator<Item = &'a str>) -> Result<Self, String> {
        let patterns: Vec<&str> = patterns.into_iter().collect();
        let has_host = |pattern: &&str| {
            pattern.split_once(':').is_none_or(|(scheme, _)| {
                scheme == "*" || PERMITTED_SCHEMES.contains(&scheme) || EXTENSION_PAGE_SCHEMES.contains(&scheme)
            })
        };
        let mut set = Self::parse_each(
            patterns.iter().copied().filter(has_host),
            |_| true,
            EXTENSION_PAGE_SCHEMES,
        )?;
        for pattern in patterns.iter().filter(|pattern| !has_host(pattern)) {
            let error = |error: MatchPatternError| {
                let named: String = pattern.chars().take(200).collect();
                format!("The URL pattern {named:?} is not valid: {error}")
            };
            if pattern.len() > MAX_MATCH_PATTERN_LENGTH {
                return Err(error(MatchPatternError::TooLong));
            }
            if pattern.contains(['\n', '\r', '\u{2028}', '\u{2029}']) {
                return Err(error(MatchPatternError::InvalidCharacter));
            }
            let Some((scheme, rest)) = pattern.split_once(':').filter(|(scheme, _)| !scheme.is_empty()) else {
                return Err(error(MatchPatternError::MissingScheme));
            };
            if !is_url_scheme_string(scheme) {
                return Err(error(MatchPatternError::UnsupportedScheme));
            }
            if rest.is_empty() {
                return Err(error(MatchPatternError::EmptyPath));
            }
            // NB: A URL of such a scheme has a path if what follows the scheme starts with "/", and an opaque path
            //     otherwise, which ends at the query or the fragment. A pattern that starts with "*" may stand for
            //     either, so it is kept in both encodings.
            let encode_opaque = || {
                let end = rest.find(['?', '#']).unwrap_or(rest.len());
                let (path, tail) = rest.split_at(end);
                let mut encoded = percent_encode_opaque_path(path);
                if !tail.is_empty() && encoded.ends_with(' ') {
                    encoded.pop();
                    encoded.push_str("%20");
                }
                encoded + &percent_encode_path(tail)
            };
            let encodings = if rest.starts_with('/') {
                vec![percent_encode_path(rest)]
            } else if rest.starts_with('*') {
                vec![percent_encode_path(rest), encode_opaque()]
            } else {
                vec![encode_opaque()]
            };
            for encoded in encodings {
                let encoded = normalize_percent_encoding(&encoded).into_owned();
                let glob = Glob::new(&encoded, QuestionMark::Literal).map_err(|_| error(MatchPatternError::TooLong))?;
                set.patterns_without_host.push((scheme.to_ascii_lowercase(), glob));
            }
        }
        Ok(set)
    }

    fn keep_only_own_extension_pages(&mut self, extension_host: &str) {
        self.patterns.retain_mut(|pattern| {
            let Schemes::One(scheme) = pattern.schemes else {
                return true;
            };
            if !EXTENSION_PAGE_SCHEMES.contains(&scheme) {
                return true;
            }
            let names_extension = match &pattern.host {
                HostPattern::Any => true,
                HostPattern::Exact(host) => host == extension_host,
                HostPattern::DomainAndSubdomains { .. } => false,
            };
            pattern.host = HostPattern::Exact(extension_host.to_owned());
            names_extension && pattern.port.is_none()
        });
    }

    /// Whether a URL pattern names the URLs of extension pages.
    pub fn names_extension_pages(pattern: &str) -> bool {
        pattern
            .split_once(':')
            .is_some_and(|(scheme, _)| EXTENSION_PAGE_SCHEMES.contains(&scheme))
    }

    /// Whether a URL pattern of a webRequest filter may match the requests of web pages, which those of the schemes of
    /// URLs whose requests no extension is told of, and those of extension pages, never do.
    pub fn may_match_requests(pattern: &str) -> bool {
        pattern
            .split_once(':')
            .is_none_or(|(scheme, _)| !REQUEST_FILTER_SCHEMES_WITHOUT_REQUESTS.contains(&scheme))
    }

    fn parse_each<'a>(
        patterns: impl IntoIterator<Item = &'a str>,
        may_match: impl Fn(&str) -> bool,
        other_schemes: &[&'static str],
    ) -> Result<Self, String> {
        // NB: The message names at most this many characters of the pattern.
        const MAX_NAMED_LENGTH: usize = 200;
        let patterns = patterns
            .into_iter()
            .filter(|pattern| may_match(pattern))
            .map(|pattern| {
                MatchPattern::parse_with_schemes(pattern, other_schemes).map_err(|error| {
                    let named: String = pattern.chars().take(MAX_NAMED_LENGTH).collect();
                    let ellipsis = if named.len() < pattern.len() { "..." } else { "" };
                    format!("The URL pattern {named:?}{ellipsis} is not valid: {error}")
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self {
            patterns,
            patterns_without_host: Vec::new(),
        })
    }

    pub fn len(&self) -> usize {
        self.patterns.len() + self.patterns_without_host.len()
    }

    pub fn is_empty(&self) -> bool {
        self.patterns.is_empty() && self.patterns_without_host.is_empty()
    }

    /// Whether any of the patterns matches the URL.
    pub fn matches<'a>(&self, url: impl Into<UrlRef<'a>>) -> bool {
        self.matches_url(&MatchingUrl::new(&url.into()))
    }

    pub(crate) fn matches_url(&self, url: &MatchingUrl<'_>) -> bool {
        if self.patterns.iter().any(|pattern| pattern.matches_url(url)) {
            return true;
        }
        if !self
            .patterns_without_host
            .iter()
            .any(|(scheme, _)| url.scheme == scheme)
        {
            return false;
        }
        // NB: Such a pattern names all of the URL after its ":", the authority too if the URL has one.
        let after_scheme = match &url.host {
            None => Cow::Borrowed(url.path_and_query.as_ref()),
            Some(host) => {
                let port = url.port.map(|port| format!(":{port}")).unwrap_or_default();
                // NB: The URL keeps the percent-encoding of such a host as it is written, which the pattern does not.
                let host = normalize_percent_encoding(host.serialization);
                Cow::Owned(format!("//{host}{port}{}", url.path_and_query))
            }
        };
        self.patterns_without_host
            .iter()
            .any(|(scheme, glob)| url.scheme == scheme && glob.matches(&after_scheme))
    }

    /// Whether any of the patterns, as a host permission, grants the URL, see `MatchPattern::grants_host_of()`.
    pub fn grants_host_of<'a>(&self, url: impl Into<UrlRef<'a>>) -> bool {
        let url = url.into();
        let url = MatchingUrl::new(&url);
        self.patterns.iter().any(|pattern| pattern.matches_host_of_url(&url))
    }

    /// As grants_host_of(), but whatever the port of the URL.
    pub fn grants_host_on_any_port<'a>(&self, url: impl Into<UrlRef<'a>>) -> bool {
        let url = url.into();
        let url = MatchingUrl::new(&url);
        self.patterns
            .iter()
            .any(|pattern| pattern.matches_host_of_url_on_any_port(&url))
    }

    /// Whether any of the patterns, as a host permission, grants the cookies of the domain, see
    /// `MatchPattern::grants_cookie_of()`.
    pub fn grants_cookie_of(
        &self,
        domain: &str,
        host_only: bool,
        secure: bool,
        http_is_secure: bool,
        domain_matches: &dyn Fn(&str, &str) -> bool,
    ) -> bool {
        self.patterns
            .iter()
            .any(|pattern| pattern.grants_cookie_of(domain, host_only, secure, http_is_secure, domain_matches))
    }

    /// Whether the patterns together match every http and https URL.
    pub fn matches_all_web_urls(&self) -> bool {
        let all_with = |scheme| {
            self.patterns
                .iter()
                .any(|pattern| pattern.matches_all_urls_with_scheme(scheme))
        };
        all_with("http") && all_with("https")
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_host_permission_grants_the_cookies_that_its_hosts_get() {
        // NB: apps.example.net stands for a public suffix here.
        let domain_matches = |host: &str, domain: &str| {
            host == domain
                || (host.ends_with(&format!(".{domain}"))
                    && !(domain == "example.net" && host.ends_with("apps.example.net")))
        };
        let grants = |set: &MatchPatternSet, domain, host_only, secure, http_is_secure| {
            set.grants_cookie_of(domain, host_only, secure, http_is_secure, &domain_matches)
        };
        let set = MatchPatternSet::parse(["http://a.example.com:8080/*", "https://*.b.example.org/*"]).unwrap();
        assert!(grants(&set, "a.example.com", true, false, false));
        assert!(!grants(&set, "a.example.com", true, true, false));
        assert!(grants(&set, "a.example.com", true, true, true));
        assert!(grants(&set, "example.com", false, false, false));
        assert!(!grants(&set, "example.com", true, false, false));
        assert!(!grants(&set, "c.example.com", false, false, false));
        assert!(grants(&set, "c.b.example.org", true, true, false));
        assert!(grants(&set, "example.org", false, true, false));
        assert!(!grants(&set, "xb.example.org", false, true, false));
        assert!(grants(&set, "example.com.", false, false, false));
        let dotted = MatchPatternSet::parse(["https://a.example.com./*"]).unwrap();
        assert!(grants(&dotted, "example.com.", false, false, false));
        assert!(!grants(&dotted, "xample.com.", false, false, false));
        let file = MatchPatternSet::parse(["file:///*"]).unwrap();
        assert!(!grants(&file, "example.com", false, false, false));
        let everything = MatchPatternSet::parse(["<all_urls>"]).unwrap();
        assert!(grants(&everything, "example.com", true, true, false));
        let suffix = MatchPatternSet::parse(["https://*.apps.example.net/*", "https://a.apps.example.net/*"]).unwrap();
        assert!(!grants(&suffix, "example.net", false, false, false));
        assert!(grants(&suffix, "a.apps.example.net", false, false, false));
    }

    #[test]
    fn a_host_permission_grants_every_path_of_its_hosts() {
        let set = MatchPatternSet::parse(["https://a.example/only/*", "*://*.b.example:8080/x"]).unwrap();
        assert!(!set.matches(&url("https://a.example/other")));
        assert!(set.grants_host_of(&url("https://a.example/other")));
        assert!(set.grants_host_of(&url("http://c.b.example:8080/")));
        assert!(!set.grants_host_of(&url("http://c.b.example/")));
        assert!(!set.grants_host_of(&url("http://a.example/only/")));
        assert_eq!(
            MatchPattern::with_every_path("https://a.example/only/*"),
            "https://a.example/*"
        );
        assert_eq!(
            MatchPattern::with_every_path("*://*.b.example:8080/x"),
            "*://*.b.example:8080/*"
        );
        assert_eq!(MatchPattern::with_every_path("file:///home/*"), "file:///*");
        assert_eq!(MatchPattern::with_every_path("<all_urls>"), "<all_urls>");
    }

    #[test]
    fn a_port_with_leading_zeros_is_written_without_them() {
        let prefix = "https://a.example:";
        let zeros = "0".repeat(MAX_MATCH_PATTERN_LENGTH - prefix.len() - "443/".len());
        let pattern = format!("{prefix}{zeros}443/");
        assert_eq!(pattern.len(), MAX_MATCH_PATTERN_LENGTH);
        assert!(MatchPattern::parse(&pattern).is_ok());
        let expanded = MatchPattern::with_every_path(&pattern);
        assert_eq!(expanded, "https://a.example:443/*");
        assert!(MatchPattern::parse(&expanded).is_ok());
    }

    #[test]
    fn a_pattern_grants_the_hosts_of_the_patterns_that_it_covers() {
        let grants = |pattern: &str, other: &str| {
            MatchPattern::parse(pattern)
                .unwrap()
                .grants_hosts_of(&MatchPattern::parse(other).unwrap())
        };
        assert!(grants("<all_urls>", "file:///*"));
        assert!(grants("*://*/*", "https://a.example/b"));
        assert!(!grants("*://*/*", "<all_urls>"));
        assert!(!grants("*://*/*", "file:///*"));
        assert!(grants("https://*.example.com/*", "https://a.b.example.com/*"));
        assert!(grants("https://*.example.com/*", "https://*.a.example.com/*"));
        assert!(grants("https://*.example.com/*", "https://example.com/*"));
        assert!(!grants("https://*.example.com/*", "https://badexample.com/*"));
        assert!(!grants("https://*.example.com/*", "http://example.com/*"));
        assert!(!grants("https://example.com/*", "https://*.example.com/*"));
        assert!(!grants("https://example.com/*", "https://*/*"));
        assert!(grants("https://example.com/a/*", "https://example.com/b"));
        assert!(grants("https://example.com/*", "https://example.com:8080/*"));
        assert!(!grants("https://example.com:8080/*", "https://example.com/*"));
        assert!(grants("file://*.localhost/*", "file:///*"));
        assert!(grants("file://*.localhost/*", "file://localhost/*"));
        assert!(!grants("file://*.localhost./*", "file:///*"));
    }

    use super::*;
    use liburl_rust::{BasicParseOptions, Url, basic_parse};

    fn url(spec: &str) -> Url {
        basic_parse(spec, BasicParseOptions::new()).unwrap_or_else(|| panic!("{spec} is a valid URL"))
    }

    fn matches(pattern: &str, spec: &str) -> bool {
        MatchPattern::parse(pattern)
            .unwrap_or_else(|error| panic!("{pattern}: {error}"))
            .matches(&url(spec))
    }

    #[test]
    fn all_urls() {
        for spec in [
            "http://example.org/",
            "https://a.org/some/path/",
            "ws://sockets.somewhere.org/",
            "wss://ws.example.com/stuff/",
            "ftp://files.somewhere.org/",
            "file:///a/b",
            "https://user:password@example.com:1234/a?b#c",
        ] {
            assert!(matches("<all_urls>", spec), "{spec}");
        }
        for spec in [
            "resource://a/b/c/",
            "ftps://files.somewhere.org/",
            "about:blank",
            "blob:https://example.com/0000",
            "data:text/html,hello",
            "javascript:void(0)",
        ] {
            assert!(!matches("<all_urls>", spec), "{spec}");
        }
    }

    #[test]
    fn wildcard_scheme() {
        for spec in [
            "http://example.org/",
            "https://a.org/some/path/",
            "ws://sockets.somewhere.org/",
            "wss://ws.example.com/stuff/",
        ] {
            assert!(matches("*://*/*", spec), "{spec}");
        }
        assert!(!matches("*://*/*", "ftp://ftp.example.org/"));
        assert!(!matches("*://*/*", "file:///a/"));
        assert!(!matches("*://*/*", "data:text/html,a"));
    }

    #[test]
    fn subdomains() {
        let pattern = "*://*.mozilla.org/*";
        for spec in [
            "http://mozilla.org/",
            "https://mozilla.org/",
            "http://a.mozilla.org/",
            "http://a.b.mozilla.org/",
            "https://b.mozilla.org/path/",
            "ws://ws.mozilla.org/",
            "wss://secure.mozilla.org/something",
            "https://MOZILLA.ORG/",
            "https://a.mozilla.org./",
            "https://mozilla.org.:8080/",
        ] {
            assert!(matches(pattern, spec), "{spec}");
        }
        for spec in [
            "ftp://mozilla.org/",
            "http://mozilla.com/",
            "http://firefox.org/",
            "http://amozilla.org/",
            "http://badmozilla.org/",
            "http://mozilla.org.evil.com/",
            "http://mozilla.org@evil.com/",
            "http://evil.com/mozilla.org",
            "http://evil.com/?.mozilla.org",
            "http://evil.com/#.mozilla.org",
        ] {
            assert!(!matches(pattern, spec), "{spec}");
        }
    }

    #[test]
    fn exact_host() {
        let pattern = "*://mozilla.org/";
        for spec in [
            "http://mozilla.org/",
            "https://mozilla.org/",
            "ws://mozilla.org/",
            "wss://mozilla.org/",
            "https://mozilla.org./",
            "https://user:password@mozilla.org/",
            "https://mozilla.org/#fragment",
        ] {
            assert!(matches(pattern, spec), "{spec}");
        }
        assert!(!matches(pattern, "ftp://mozilla.org/"));
        assert!(!matches(pattern, "http://a.mozilla.org/"));
        assert!(!matches(pattern, "http://mozilla.org/a"));
        assert!(!matches(pattern, "http://mozilla.org/?"));
    }

    #[test]
    fn hosts_are_canonicalized() {
        assert!(matches("https://MOZILLA.org/", "https://mozilla.org/"));
        assert!(matches("https://*.MoZiLLa.org/*", "https://www.mozilla.org/"));
        assert!(matches("https://mozilla.org./", "https://mozilla.org/"));
        assert!(matches("https://*.mozilla.org./*", "https://a.mozilla.org/"));
        assert!(matches("https://xn--bcher-kva.de/*", "https://xn--bcher-kva.de/"));
        assert!(matches("https://XN--BCHER-KVA.de/*", "https://xn--bcher-kva.de/"));
        assert!(matches("https://ex%61mple.com/*", "https://example.com/"));
        assert!(matches("http://127.0.0.1/*", "http://127.0.0.1/x"));
        assert!(matches("http://0x7f.1/*", "http://127.0.0.1/x"));
        assert!(matches("http://127.0.0.1/*", "http://2130706433/x"));
    }

    #[test]
    fn ip_addresses() {
        assert!(matches("http://[::1]/*", "http://[::1]/x"));
        assert!(matches("http://[0:0::1]/*", "http://[::1]/x"));
        assert!(matches("http://[::1]:8080/*", "http://[::1]:8080/x"));
        assert!(!matches("http://[::1]:8080/*", "http://[::1]/x"));
        assert!(matches("*://*/*", "http://[2001:db8::1]/"));
        assert!(!matches("http://[::2]/*", "http://[::1]/x"));

        // An IP address in a pattern names the address that the URL parser gives for it, as in a URL.
        assert!(matches("http://10.1/*", "http://10.0.0.1/"));
        assert!(matches("http://10.0.0.1/*", "http://10.1/"));

        // An IP address has no subdomains, and a URL host that ends in a number is an IP address.
        for pattern in [
            "http://*.0.0.1/*",
            "http://*.1.2.3/*",
            "http://*.10.1/*",
            "http://*.1.2.3.4/*",
            "http://*.0x7f.1/*",
        ] {
            assert_eq!(
                MatchPattern::parse(pattern),
                Err(MatchPatternError::InvalidHostWildcard),
                "{pattern}"
            );
        }
    }

    #[test]
    fn ports() {
        assert!(matches("https://mozilla.org:8080/", "https://mozilla.org:8080/"));
        assert!(!matches("https://mozilla.org:8080/", "https://mozilla.org/"));
        assert!(!matches("https://mozilla.org:8080/", "https://mozilla.org:8081/"));
        assert!(matches("https://mozilla.org:443/", "https://mozilla.org/"));
        assert!(matches("https://mozilla.org:443/", "https://mozilla.org:443/"));
        assert!(matches("*://mozilla.org:80/", "ws://mozilla.org/"));
        assert!(!matches("*://mozilla.org:80/", "https://mozilla.org/"));
        assert!(matches("https://mozilla.org:*/", "https://mozilla.org:1234/"));
        assert!(matches("https://*:*/*", "https://mozilla.org:1234/"));
        assert!(matches("https://*.mozilla.org:8080/*", "https://a.mozilla.org:8080/"));
        assert!(matches("https://mozilla.org/", "https://mozilla.org:1234/"));
        assert!(matches("http://mozilla.org:000080/", "http://mozilla.org/"));
        assert!(MatchPattern::parse("<all_urls>").unwrap().port.is_none());
        assert!(
            !MatchPattern::parse("https://*:1/*")
                .unwrap()
                .matches_all_urls_with_scheme("https")
        );
    }

    #[test]
    fn ftp() {
        assert!(matches("ftp://mozilla.org/", "ftp://mozilla.org/"));
        assert!(!matches("ftp://mozilla.org/", "http://mozilla.org/"));
        assert!(!matches("ftp://mozilla.org/", "ftp://sub.mozilla.org/"));
        assert!(!matches("ftp://mozilla.org/", "ftp://mozilla.org/path"));
    }

    #[test]
    fn paths() {
        let pattern = "https://*/path";
        assert!(matches(pattern, "https://mozilla.org/path"));
        assert!(matches(pattern, "https://a.mozilla.org/path"));
        assert!(matches(pattern, "https://mozilla.org/path#fragment"));
        assert!(!matches(pattern, "http://mozilla.org/path"));
        assert!(!matches(pattern, "https://mozilla.org/path/"));
        assert!(!matches(pattern, "https://mozilla.org/"));
        assert!(!matches(pattern, "https://mozilla.org/path?foo=1"));

        let pattern = "https://mozilla.org/*";
        assert!(matches(pattern, "https://mozilla.org/"));
        assert!(matches(pattern, "https://mozilla.org"));
        assert!(matches(pattern, "https://mozilla.org/path/to/doc?foo=1"));
        assert!(!matches(pattern, "https://mozilla.com/path"));

        let pattern = "https://mozilla.org/*/b/*/";
        for spec in [
            "https://mozilla.org/a/b/c/",
            "https://mozilla.org/d/b/f/",
            "https://mozilla.org/a/b/c/d/",
            "https://mozilla.org/a/b/c/d/#section1",
            "https://mozilla.org/a/b/c/d/?foo=/",
            "https://mozilla.org/a?foo=21314&bar=/b/&extra=c/",
        ] {
            assert!(matches(pattern, spec), "{spec}");
        }
        assert!(!matches(pattern, "https://mozilla.org/b/*/"));
        assert!(!matches(pattern, "https://mozilla.org/a/b/"));
        assert!(!matches(pattern, "https://mozilla.org/a/b/c/d/?foo=bar"));

        // "?" is a literal in a match pattern, and "#" never matches since URLs are matched without their fragment.
        assert!(matches("https://a.org/x?y", "https://a.org/x?y"));
        assert!(!matches("https://a.org/x?y", "https://a.org/xzy"));
        assert!(!matches(
            "https://www.mozilla.org/#section1",
            "https://www.mozilla.org/#section1"
        ));
        assert!(!matches(
            "https://www.mozilla.org/#section1",
            "https://www.mozilla.org/"
        ));

        // The path is matched as the URL parser normalizes it.
        assert!(matches("https://a.org/b/*", "https://a.org/b/../b/c"));
        assert!(!matches("https://a.org/b/*", "https://a.org/b/../c"));
        assert!(matches("https://a.org/b/*", "https://a.org\\b\\c"));
    }

    #[test]
    fn percent_encoding() {
        assert!(matches("https://a.org/café", "https://a.org/caf%C3%A9"));
        assert!(matches("https://a.org/café", "https://a.org/café"));
        assert!(matches("https://a.org/caf%C3%A9", "https://a.org/café"));
        assert!(matches("https://a.org/*?q=é", "https://a.org/x?q=é"));
        assert!(matches("https://a.org/a b", "https://a.org/a b"));
        assert!(matches("https://a.org/a%20b", "https://a.org/a b"));
        assert!(matches("https://a.org/<*>", "https://a.org/<x>"));
        // Percent-encoded characters are not decoded, so "%2F" is not "/".
        assert!(!matches("https://a.org/a/b", "https://a.org/a%2Fb"));
        // A "%" that starts no escape never forms one with the escape after it.
        assert!(!matches("https://a.org/%2F*", "https://a.org/%2%46"));

        // A URL whose path was set to no segments has the path "/" to matching.
        let mut no_path = url("https://example.com/x");
        no_path.set_path([]);
        assert!(MatchPattern::parse("https://example.com/*").unwrap().matches(&no_path));
        assert!(!MatchPattern::parse("https://example.com/x*").unwrap().matches(&no_path));

        // Escapes are compared with uppercase hexadecimal digits, and escaped unreserved characters as themselves.
        assert!(matches("https://a.org/caf%c3%a9", "https://a.org/café"));
        assert!(matches("https://a.org/login*", "https://a.org/%6Cogin"));
        assert!(matches("https://a.org/%6cogin", "https://a.org/login"));
        assert!(matches("https://a.org/a%2fb", "https://a.org/a%2Fb"));
        assert!(!matches("https://a.org/a%2Fb", "https://a.org/a/b"));
    }

    #[test]
    fn file() {
        assert!(matches("file:///blah/*", "file:///blah/"));
        assert!(matches("file:///blah/*", "file:///blah/bleh"));
        assert!(!matches("file:///blah/*", "file:///bleh/"));
        assert!(matches("file:///*", "file:///"));
        assert!(matches("file:///*", "file://localhost/a"));
        assert!(matches("file://localhost/*", "file:///a"));
        assert!(matches("file://LOCALHOST/*", "file:///a"));
        assert!(matches("file://LOCALHOST/*", "file://LOCALHOST/a"));
        assert!(matches("file://%6Cocalhost/*", "file://localhost/a"));
        assert!(matches("file://LocalHost/*", "file://%6cocalhost/a"));
        assert!(!matches("file://localhost/*", "file://server/a"));
        // A trailing dot makes "localhost" a host of its own, as in a URL.
        assert!(!matches("file://localhost./*", "file:///a"));
        assert!(matches("file://localhost./*", "file://localhost./a"));
        assert!(!matches("file://localhost/*", "file://localhost./a"));
        // "*.localhost" names localhost, which is the empty host, and its subdomains.
        assert!(matches("file://*.localhost/*", "file:///a"));
        assert!(matches("file://*.LOCALHOST/*", "file://localhost/a"));
        assert!(matches("file://*.localhost/*", "file://a.localhost/b"));
        assert!(!matches("file://*.localhost/*", "file://server/b"));
        // With a trailing dot, the pattern names no empty host, as "localhost." is not the empty host in a URL.
        assert!(!matches("file://*.localhost./*", "file:///tmp/a"));
        assert!(!matches("file://*.localhost./*", "file://localhost/tmp/a"));
        assert!(matches("file://*.localhost./*", "file://a.localhost./x"));
        assert!(matches("file://*.localhost./*", "file://a.localhost/x"));
        assert!(!matches("http://*.localhost/*", "http://example.com/"));
        assert!(matches("http://LOCALHOST/*", "http://localhost/"));
        assert!(!matches("file:///*", "file://server/share"));
        // A domain that looks like an IPv4 address without its trailing dots is not that address.
        assert!(!matches("http://192.168.1.1/*", "http://192.168.1.1../"));
        assert!(matches("http://192.168.1.1../*", "http://192.168.1.1../"));
        // A host of only dots is not the empty host.
        assert!(!matches("file:///*", "file://./share/page.html"));
        assert!(!matches("file:///*", "file://../share/page.html"));
        assert!(!matches("file://*.localhost/*", "file://./share/page.html"));
        assert!(matches("file://*/*", "file://server/share"));
        assert!(matches("file://*/*", "file:///a"));
        assert!(matches("file://server/*", "file://SERVER/share"));
        assert!(!matches("file:///*", "http://a/"));
        assert!(!matches("*://*/*", "file:///a"));
    }

    #[test]
    fn invalid_patterns() {
        let invalid = [
            ("resource://path/", MatchPatternError::UnsupportedScheme),
            ("about:blank", MatchPatternError::UnsupportedScheme),
            ("data:*", MatchPatternError::UnsupportedScheme),
            ("javascript:*", MatchPatternError::UnsupportedScheme),
            ("blob:*", MatchPatternError::UnsupportedScheme),
            ("HTTPS://mozilla.org/", MatchPatternError::UnsupportedScheme),
            ("http*://mozilla.org/", MatchPatternError::UnsupportedScheme),
            ("https://mozilla.org", MatchPatternError::EmptyPath),
            ("*://*", MatchPatternError::EmptyPath),
            ("file://*", MatchPatternError::EmptyPath),
            ("https://mozilla.*.org/", MatchPatternError::InvalidHostWildcard),
            ("https://*zilla.org/", MatchPatternError::InvalidHostWildcard),
            ("https://*./", MatchPatternError::InvalidHostWildcard),
            ("https://*.*.org/", MatchPatternError::InvalidHostWildcard),
            ("https://**/", MatchPatternError::InvalidHostWildcard),
            ("https://example%2A.com/*", MatchPatternError::InvalidHostWildcard),
            ("https://*.%2A.com/*", MatchPatternError::InvalidHostWildcard),
            ("https://%2a/*", MatchPatternError::InvalidHostWildcard),
            ("https:/mozilla.org/", MatchPatternError::MissingHostSeparator),
            ("https:mozilla.org/", MatchPatternError::MissingHostSeparator),
            ("https:///", MatchPatternError::EmptyHost),
            ("https://:80/", MatchPatternError::EmptyHost),
            ("https://./", MatchPatternError::InvalidHost),
            ("https://user@mozilla.org/", MatchPatternError::InvalidHost),
            ("https://mozi lla.org/", MatchPatternError::InvalidHost),
            ("https://mozilla.org?/", MatchPatternError::InvalidHost),
            ("https://[::1/", MatchPatternError::InvalidHost),
            ("https://[::1]x/", MatchPatternError::InvalidHost),
            ("https://[nope]/", MatchPatternError::InvalidHost),
            ("https://1.2.3.256/", MatchPatternError::InvalidHost),
            ("https://mozilla.org:/", MatchPatternError::InvalidPort),
            ("https://mozilla.org:65536/", MatchPatternError::InvalidPort),
            ("https://mozilla.org:0065536/", MatchPatternError::InvalidPort),
            ("https://mozilla.org:-1/", MatchPatternError::InvalidPort),
            ("https://mozilla.org:+1/", MatchPatternError::InvalidPort),
            ("https://mozilla.org:1:2/", MatchPatternError::InvalidPort),
            ("file://host:80/", MatchPatternError::InvalidHost),
            ("https://mozilla.org/\n", MatchPatternError::InvalidCharacter),
            ("https://mozilla.org/\u{2028}", MatchPatternError::InvalidCharacter),
            ("mozilla.org/", MatchPatternError::MissingScheme),
            (":foo", MatchPatternError::MissingScheme),
            ("", MatchPatternError::MissingScheme),
            ("<all_urls> ", MatchPatternError::MissingScheme),
            ("<ALL_URLS>", MatchPatternError::MissingScheme),
        ];
        for (pattern, error) in invalid {
            assert_eq!(MatchPattern::parse(pattern), Err(error), "{pattern}");
        }
    }

    #[test]
    fn too_long() {
        let longest = format!(
            "https://a.org/{}",
            "a".repeat(MAX_MATCH_PATTERN_LENGTH - "https://a.org/".len())
        );
        assert!(matches(&longest, &longest));
        assert_eq!(
            MatchPattern::parse(&format!("{longest}a")),
            Err(MatchPatternError::TooLong)
        );
    }

    #[test]
    fn pathological_path_stays_fast() {
        let pattern = format!("https://a.org/{}", "*a".repeat(1000)) + "*b";
        let spec = format!("https://a.org/{}", "a".repeat(100_000));
        assert!(!matches(&pattern, &spec));
    }

    #[test]
    fn a_request_filter_matches_the_pages_of_its_own_extension_only() {
        let own = "c0ffee00-0000-4000-8000-000000000001";
        let other = "c0ffee00-0000-4000-8000-000000000002";
        let own_page = url(&format!("moz-extension://{own}/war/a.js"));
        let other_page = url(&format!("moz-extension://{other}/war/a.js"));
        let any = MatchPatternSet::parse_request_filter(["moz-extension://*/*"], own).unwrap();
        assert!(any.matches(&own_page));
        assert!(!any.matches(&other_page));
        let named =
            MatchPatternSet::parse_request_filter([format!("moz-extension://{own}/war/*").as_str()], own).unwrap();
        assert!(named.matches(&own_page));
        assert!(!named.matches(&url(&format!("moz-extension://{own}/b.js"))));
        let of_other =
            MatchPatternSet::parse_request_filter([format!("moz-extension://{other}/*").as_str()], own).unwrap();
        assert!(!of_other.matches(&own_page));
        assert!(!of_other.matches(&other_page));
    }

    #[test]
    fn link_targets_are_matched_as_the_url_parser_writes_the_url() {
        let targets = |pattern: &str, spec: &str| {
            MatchPatternSet::parse_link_targets([pattern])
                .unwrap()
                .matches(&url(spec))
        };
        assert!(targets("abp://ex%61mple/x", "abp://ex%61mple/x"));
        assert!(targets("abp://example/x", "abp://ex%61mple/x"));
        assert!(targets("data:text/html,<b>a b</b>", "data:text/html,<b>a b</b>"));
        assert!(targets("data:text/html,caf\u{e9}", "data:text/html,caf\u{e9}"));
        assert!(!targets("data:text/html,<b>", "data:text/html,%3Cb%3E"));
        assert!(targets("x:/a b", "x:/a%20b"));
        assert!(targets("x:/a b", "x:/a b"));
        assert!(targets("x:*a b", "x:/a%20b"));
        assert!(targets("x:*a b", "x:a b"));
        assert!(targets("mailto:a@b.c?subject=a b", "mailto:a@b.c?subject=a b"));
        assert!(targets("mailto:*?subject=a b", "mailto:a@b.c?subject=a%20b"));
        assert!(targets("mailto:a <b>?x", "mailto:a <b>?x"));
        assert!(targets("mailto:a ?x", "mailto:a ?x"));
    }

    #[test]
    fn a_request_filter_may_name_schemes_of_urls_whose_requests_it_never_sees() {
        let own = "c0ffee00-0000-4000-8000-000000000001";
        let set =
            MatchPatternSet::parse_request_filter(["ws://*/*", "wss://*/*", "data:*", "https://a.org/*"], own).unwrap();
        assert!(set.matches(&url("wss://a.org/")));
        assert!(set.matches(&url("https://a.org/")));
        assert!(!set.matches(&url("data:text/plain,a")));
        assert!(!set.matches(&url(&format!("moz-extension://{own}/a.html"))));
        assert_eq!(
            MatchPatternSet::parse_request_filter(["about:*"], own).err(),
            Some(r#"The URL pattern "about:*" is not valid: Match pattern has an unsupported scheme"#.to_owned())
        );
        let long = format!("nope{}", "a".repeat(300));
        assert!(
            MatchPatternSet::parse_naming_invalid([long.as_str()])
                .unwrap_err()
                .starts_with(&format!("The URL pattern {:?}... is not valid", &long[..200]))
        );
        assert!(MatchPatternSet::parse(["data:*"]).is_err());
    }

    #[test]
    fn sets() {
        assert!(MatchPatternSet::parse(["<all_urls>"]).unwrap().matches_all_web_urls());
        assert!(MatchPatternSet::parse(["*://*/*"]).unwrap().matches_all_web_urls());
        assert!(
            MatchPatternSet::parse(["https://*/*", "http://*/*"])
                .unwrap()
                .matches_all_web_urls()
        );
        assert!(!MatchPatternSet::parse(["https://*/*"]).unwrap().matches_all_web_urls());
        assert!(!MatchPatternSet::parse(["*://*/a*"]).unwrap().matches_all_web_urls());
        assert!(
            !MatchPatternSet::parse(["*://*.example.com/*"])
                .unwrap()
                .matches_all_web_urls()
        );

        let set = MatchPatternSet::parse(["https://a.org/*", "https://b.org/*"]).unwrap();
        assert!(set.matches(&url("https://a.org/x")));
        assert!(set.matches(&url("https://b.org/x")));
        assert!(!set.matches(&url("https://c.org/x")));
        assert!(!MatchPatternSet::default().matches(&url("https://a.org/x")));
        assert!(MatchPatternSet::default().is_empty());

        assert_eq!(
            MatchPatternSet::parse(["https://a.org/*", "nope"]),
            Err(MatchPatternError::MissingScheme)
        );
    }
}
