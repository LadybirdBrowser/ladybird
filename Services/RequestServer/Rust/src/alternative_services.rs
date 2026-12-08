/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! HTTP Alternative Services: <https://www.rfc-editor.org/rfc/rfc7838>

use std::collections::HashMap;

use ak::time::{Duration, UnixDateTime};

// https://www.rfc-editor.org/rfc/rfc7838#section-3.1
// When an alternative service is advertised using Alt-Svc, it is considered fresh for 24 hours from generation of the
// message.
const DEFAULT_MAX_AGE_IN_SECONDS: i64 = 86400;
const MAXIMUM_MAX_AGE_IN_SECONDS: i64 = 86400 * 365;

const MAXIMUM_ALTERNATIVES_PER_ORIGIN: usize = 8;
const MAXIMUM_ORIGINS: usize = 1024;
const BROKEN_ALTERNATIVE_TIMEOUT: Duration = Duration::from_seconds(300);

// HTTP/2 alternatives are unsupported: libcurl cannot require HTTP/2 negotiation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AlternativeService {
    /// Empty when the alternative is on the origin's own host.
    pub host: String,
    pub port: u16,
    pub expires_at: UnixDateTime,
    pub received_at: UnixDateTime,
}

fn is_tchar(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte)
}

struct Lexer<'a> {
    input: &'a [u8],
    position: usize,
}

impl<'a> Lexer<'a> {
    fn is_eof(&self) -> bool {
        self.position >= self.input.len()
    }

    fn peek(&self) -> Option<u8> {
        self.input.get(self.position).copied()
    }

    fn consume_specific(&mut self, byte: u8) -> bool {
        let is_next = self.peek() == Some(byte);
        if is_next {
            self.position += 1;
        }
        is_next
    }

    fn consume_while(&mut self, predicate: impl Fn(u8) -> bool) -> &'a [u8] {
        let start = self.position;
        while self.peek().is_some_and(&predicate) {
            self.position += 1;
        }
        &self.input[start..self.position]
    }

    fn skip_optional_whitespace(&mut self) {
        self.consume_while(|byte| byte == b' ' || byte == b'\t');
    }

    fn consume_token(&mut self) -> Option<&'a [u8]> {
        let token = self.consume_while(is_tchar);
        (!token.is_empty()).then_some(token)
    }

    fn consume_quoted_string(&mut self) -> Option<Vec<u8>> {
        if !self.consume_specific(b'"') {
            return None;
        }
        let mut string = Vec::new();
        while let Some(mut byte) = self.peek() {
            self.position += 1;
            if byte == b'"' {
                return Some(string);
            }
            if byte == b'\\' {
                byte = self.peek()?;
                self.position += 1;
            }
            string.push(byte);
        }
        None
    }
}

fn percent_decode(string: &[u8]) -> Option<Vec<u8>> {
    let hex_digit = |byte: u8| char::from(byte).to_digit(16).and_then(|digit| u8::try_from(digit).ok());

    let mut decoded = Vec::with_capacity(string.len());
    let mut index = 0;
    while index < string.len() {
        if string[index] != b'%' {
            decoded.push(string[index]);
            index += 1;
            continue;
        }
        if index + 2 >= string.len() {
            return None;
        }
        decoded.push(hex_digit(string[index + 1])? * 16 + hex_digit(string[index + 2])?);
        index += 3;
    }
    Some(decoded)
}

/// alt-authority = quoted-string ; containing [ uri-host ] ":" port
fn parse_alt_authority(authority: &[u8]) -> Option<(String, u16)> {
    let port_start = authority.iter().rposition(|&byte| byte == b':')?;

    let mut host = &authority[..port_start];
    if host.starts_with(b"[") {
        if !host.ends_with(b"]") || host.len() < 2 {
            return None;
        }
        host = &host[1..host.len() - 1];
    } else if host.contains(&b':') {
        return None;
    }
    if !host
        .iter()
        .all(|&byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b':'))
    {
        return None;
    }

    let port = &authority[port_start + 1..];
    if port.is_empty() || !port.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let port = std::str::from_utf8(port)
        .ok()?
        .parse::<u16>()
        .ok()
        .filter(|&port| port != 0)?;

    Some((String::from_utf8_lossy(host).to_ascii_lowercase(), port))
}

/// <https://www.rfc-editor.org/rfc/rfc7838#section-3>
///
/// ```text
/// Alt-Svc       = clear / 1#alt-value
/// clear         = %s"clear"; "clear", case-sensitive
/// alt-value     = alternative *( OWS ";" OWS parameter )
/// alternative   = protocol-id "=" alt-authority
/// protocol-id   = token ; percent-encoded ALPN protocol name
/// alt-authority = quoted-string ; containing [ uri-host ] ":" port
/// parameter     = token "=" ( token / quoted-string )
/// ```
///
/// Alternatives with other protocols are left out, so "clear" and a value listing no HTTP/3 alternative both parse to
/// an empty list.
pub fn parse_alt_svc(value: &[u8], now: UnixDateTime, age: Duration) -> Option<Vec<AlternativeService>> {
    let is_space_or_tab = |byte: &u8| *byte == b' ' || *byte == b'\t';
    let start = value
        .iter()
        .position(|byte| !is_space_or_tab(byte))
        .unwrap_or(value.len());
    let end = value
        .iter()
        .rposition(|byte| !is_space_or_tab(byte))
        .map_or(start, |end| end + 1);
    let value = &value[start..end];

    if value == b"clear" {
        return Some(Vec::new());
    }

    let mut alternatives = Vec::new();
    let mut alt_value_count = 0;
    let mut lexer = Lexer {
        input: value,
        position: 0,
    };

    loop {
        lexer.consume_while(|byte| matches!(byte, b' ' | b'\t' | b','));
        if lexer.is_eof() {
            break;
        }

        let protocol_id = lexer.consume_token()?;
        if !lexer.consume_specific(b'=') {
            return None;
        }
        let authority = lexer.consume_quoted_string()?;

        let mut alternative = parse_alt_authority(&authority);
        if percent_decode(protocol_id)? != b"h3" {
            alternative = None;
        }

        let mut max_age = DEFAULT_MAX_AGE_IN_SECONDS;
        loop {
            lexer.skip_optional_whitespace();
            if !lexer.consume_specific(b';') {
                break;
            }
            lexer.skip_optional_whitespace();

            let name = lexer.consume_token()?;
            if !lexer.consume_specific(b'=') {
                return None;
            }
            let parameter_value = if lexer.peek() == Some(b'"') {
                lexer.consume_quoted_string()?
            } else {
                lexer.consume_token()?.to_vec()
            };

            // https://www.rfc-editor.org/rfc/rfc7838#section-3.1
            // The delta-seconds value indicates the number of seconds since the response was generated for which the
            // alternative service is considered fresh.
            if name.eq_ignore_ascii_case(b"ma") {
                if parameter_value.is_empty() || !parameter_value.iter().all(u8::is_ascii_digit) {
                    return None;
                }
                max_age = std::str::from_utf8(&parameter_value)
                    .ok()
                    .and_then(|value| value.parse().ok())
                    .unwrap_or(MAXIMUM_MAX_AGE_IN_SECONDS);
            }
        }

        lexer.skip_optional_whitespace();
        if !lexer.is_eof() && lexer.peek() != Some(b',') {
            return None;
        }

        alt_value_count += 1;
        let Some((host, port)) = alternative else {
            continue;
        };
        alternatives.push(AlternativeService {
            host,
            port,
            expires_at: now + (Duration::from_seconds(max_age.min(MAXIMUM_MAX_AGE_IN_SECONDS)) - age),
            received_at: now,
        });
    }

    if alt_value_count == 0 {
        return None;
    }
    Some(alternatives)
}

/// The alternative services that origins advertised, for private clients apart from the others.
#[derive(Default)]
pub struct AlternativeServiceCache {
    alternatives: HashMap<String, Vec<AlternativeService>>,
    broken_until: HashMap<String, UnixDateTime>,
}

fn key_for(is_private: bool, origin_host: &str, origin_port: u16) -> String {
    format!("{}|{origin_host}:{origin_port}", if is_private { 'p' } else { 'n' })
}

fn broken_key_for(origin_key: &str, alternative: &AlternativeService) -> String {
    format!("{origin_key}|{}:{}", alternative.host, alternative.port)
}

impl AlternativeServiceCache {
    /// Takes the Alt-Svc header that an origin sent, in a response of the given age.
    pub fn update(
        &mut self,
        is_private: bool,
        origin_host: &str,
        origin_port: u16,
        alt_svc: &[u8],
        now: UnixDateTime,
        age: Duration,
    ) {
        let Some(mut alternatives) = parse_alt_svc(alt_svc, now, age) else {
            return;
        };

        let key = key_for(is_private, origin_host, origin_port);

        // https://www.rfc-editor.org/rfc/rfc7838#section-3.1
        // When an Alt-Svc response header field is received from an origin, its value invalidates and replaces all
        // cached alternative services for that origin.
        if alternatives.is_empty() {
            self.alternatives.remove(&key);
            return;
        }

        alternatives.truncate(MAXIMUM_ALTERNATIVES_PER_ORIGIN);

        if !self.alternatives.contains_key(&key) && self.alternatives.len() >= MAXIMUM_ORIGINS {
            let oldest = self
                .alternatives
                .iter()
                .min_by_key(|(_, alternatives)| alternatives[0].received_at)
                .map(|(key, _)| key.clone());
            if let Some(oldest) = oldest {
                self.alternatives.remove(&oldest);
            }
        }

        self.alternatives.insert(key, alternatives);
    }

    pub fn find(
        &mut self,
        is_private: bool,
        origin_host: &str,
        origin_port: u16,
        now: UnixDateTime,
    ) -> Option<AlternativeService> {
        let key = key_for(is_private, origin_host, origin_port);
        let alternatives = self.alternatives.get_mut(&key)?;

        alternatives.retain(|alternative| alternative.expires_at > now);
        if alternatives.is_empty() {
            self.alternatives.remove(&key);
            return None;
        }

        self.broken_until.retain(|_, until| *until > now);

        // The field value lists alternatives in the server's order of preference.
        let broken_until = &self.broken_until;
        self.alternatives
            .get(&key)?
            .iter()
            .find(|alternative| !broken_until.contains_key(&broken_key_for(&key, alternative)))
            .cloned()
    }

    /// Suppresses a failed alternative even if the origin advertises it again.
    pub fn mark_broken(
        &mut self,
        is_private: bool,
        origin_host: &str,
        origin_port: u16,
        alternative: &AlternativeService,
        now: UnixDateTime,
    ) {
        let key = broken_key_for(&key_for(is_private, origin_host, origin_port), alternative);
        self.broken_until.insert(key, now + BROKEN_ALTERNATIVE_TIMEOUT);
    }

    pub fn remove_entries_received_since(&mut self, since: UnixDateTime) {
        self.broken_until.clear();
        self.alternatives.retain(|_, alternatives| {
            alternatives.retain(|alternative| alternative.received_at < since);
            !alternatives.is_empty()
        });
    }

    pub fn clear(&mut self, is_private: bool) {
        let prefix = if is_private { "p|" } else { "n|" };
        self.alternatives.retain(|key, _| !key.starts_with(prefix));
        self.broken_until.retain(|key, _| !key.starts_with(prefix));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: UnixDateTime = UnixDateTime::from_seconds_since_epoch(1_000_000);

    fn later(seconds: i64) -> UnixDateTime {
        NOW + Duration::from_seconds(seconds)
    }

    fn parse(value: &str) -> Option<Vec<AlternativeService>> {
        parse_alt_svc(value.as_bytes(), NOW, Duration::zero())
    }

    #[test]
    fn parses_alt_svc() {
        let alternatives = parse("h3=\":443\"; ma=86400, h3=\"alt.example:8443\"; persist=1").unwrap();
        assert_eq!(alternatives.len(), 2);
        assert_eq!(alternatives[0].host, "");
        assert_eq!(alternatives[0].port, 443);
        assert_eq!(alternatives[0].expires_at, later(86400));
        assert_eq!(alternatives[1].host, "alt.example");
        assert_eq!(alternatives[1].port, 8443);

        let alternatives = parse_alt_svc(b"h3=\"[2001:db8::1]:443\"", NOW, Duration::from_seconds(60)).unwrap();
        assert_eq!(alternatives[0].host, "2001:db8::1");
        assert_eq!(alternatives[0].expires_at, later(86400 - 60));

        let alternatives = parse("%68%33=\":443\"; ma=\"60\"").unwrap();
        assert_eq!(alternatives.len(), 1);
        assert_eq!(alternatives[0].expires_at, later(60));
    }

    #[test]
    fn leaves_out_other_protocols() {
        let alternatives = parse("h2=\":443\", h3-29=\":443\", h3=\":8443\"").unwrap();
        assert_eq!(alternatives.len(), 1);
        assert_eq!(alternatives[0].port, 8443);

        assert_eq!(parse("h2=\":443\""), Some(Vec::new()));
        assert_eq!(parse("clear"), Some(Vec::new()));
    }

    #[test]
    fn rejects_malformed_values() {
        assert_eq!(parse(""), None);
        assert_eq!(parse("Clear"), None);
        assert_eq!(parse("h3=:443"), None);
        assert_eq!(parse("h3=\":443"), None);
        assert_eq!(parse("h3=\":443\"; ma=-1"), None);
        assert_eq!(parse("h3=\":443\"; ma"), None);
        assert_eq!(parse("h3=\":443\" junk"), None);
        assert_eq!(parse("%6=\":443\""), None);

        let alternatives = parse("h3=\"no-port\", h3=\"a b:1\", h3=\":0\", h3=\":443\"").unwrap();
        assert_eq!(alternatives.len(), 1);
    }

    #[test]
    fn cache() {
        let mut cache = AlternativeServiceCache::default();
        let update = |cache: &mut AlternativeServiceCache, value: &str, now| {
            cache.update(false, "example.com", 443, value.as_bytes(), now, Duration::zero());
        };

        update(&mut cache, "h3=\":443\"; ma=60", NOW);
        assert!(cache.find(false, "example.com", 443, NOW).is_some());
        assert_eq!(cache.find(false, "example.com", 8443, NOW), None);
        assert_eq!(cache.find(true, "example.com", 443, NOW), None);

        assert_eq!(cache.find(false, "example.com", 443, later(60)), None);

        update(&mut cache, "h3=\":443\"", NOW);
        update(&mut cache, "h3=\"alt.example:443\"", NOW);
        assert_eq!(cache.find(false, "example.com", 443, NOW).unwrap().host, "alt.example");
        update(&mut cache, "clear", NOW);
        assert_eq!(cache.find(false, "example.com", 443, NOW), None);

        update(&mut cache, "h3=\":443\"", NOW);
        update(&mut cache, "h3=", NOW);
        assert!(cache.find(false, "example.com", 443, NOW).is_some());

        update(&mut cache, "h3=\":443\", h3=\":8443\"", NOW);
        let first = cache.find(false, "example.com", 443, NOW).unwrap();
        cache.mark_broken(false, "example.com", 443, &first, NOW);
        assert_eq!(cache.find(false, "example.com", 443, NOW).unwrap().port, 8443);
        update(&mut cache, "h3=\":443\"", NOW);
        assert_eq!(cache.find(false, "example.com", 443, NOW), None);
        let after_timeout = NOW + BROKEN_ALTERNATIVE_TIMEOUT;
        update(&mut cache, "h3=\":443\"", after_timeout);
        assert_eq!(cache.find(false, "example.com", 443, after_timeout).unwrap().port, 443);
    }

    #[test]
    fn cache_clearing() {
        let mut cache = AlternativeServiceCache::default();
        cache.update(false, "first.example", 443, b"h3=\":443\"", NOW, Duration::zero());
        cache.update(
            false,
            "second.example",
            443,
            b"h3=\":443\"",
            later(10),
            Duration::zero(),
        );
        cache.update(true, "first.example", 443, b"h3=\":443\"", NOW, Duration::zero());

        cache.remove_entries_received_since(later(5));
        assert!(cache.find(false, "first.example", 443, NOW).is_some());
        assert_eq!(cache.find(false, "second.example", 443, NOW), None);

        cache.clear(true);
        assert_eq!(cache.find(true, "first.example", 443, NOW), None);
        assert!(cache.find(false, "first.example", 443, NOW).is_some());
    }

    #[test]
    fn cache_is_bounded() {
        let mut cache = AlternativeServiceCache::default();

        let many: Vec<String> = (0..MAXIMUM_ALTERNATIVES_PER_ORIGIN + 4)
            .map(|index| format!("h3=\":{}\"", 1000 + index))
            .collect();
        cache.update(
            false,
            "example.com",
            443,
            many.join(", ").as_bytes(),
            NOW,
            Duration::zero(),
        );

        for index in 0..=MAXIMUM_ORIGINS {
            let host = format!("host{index}.example");
            cache.update(
                false,
                &host,
                443,
                b"h3=\":443\"",
                later(index as i64 + 1),
                Duration::zero(),
            );
        }

        assert_eq!(cache.find(false, "example.com", 443, NOW), None);
        let newest_host = format!("host{MAXIMUM_ORIGINS}.example");
        assert!(cache.find(false, &newest_host, 443, NOW).is_some());
    }
}
