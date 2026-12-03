/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! HTTP Strict Transport Security: <https://www.rfc-editor.org/rfc/rfc6797>

use crate::http::is_http_tab_or_space;
use crate::time::Duration;

/// <https://www.rfc-editor.org/rfc/rfc6797#section-6.1>
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ParsedHstsPolicy {
    /// <https://www.rfc-editor.org/rfc/rfc6797#section-6.1.1>
    pub max_age: Duration,
    /// <https://www.rfc-editor.org/rfc/rfc6797#section-6.1.2>
    pub include_sub_domains: bool,
}

/// <https://www.rfc-editor.org/rfc/rfc7230#section-3.2.6>
fn is_token(bytes: &[u8]) -> bool {
    !bytes.is_empty()
        && bytes
            .iter()
            .all(|&byte| byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte))
}

fn trim_http_tab_or_space(mut bytes: &[u8]) -> &[u8] {
    while let [first, rest @ ..] = bytes
        && is_http_tab_or_space(*first)
    {
        bytes = rest;
    }
    while let [rest @ .., last] = bytes
        && is_http_tab_or_space(*last)
    {
        bytes = rest;
    }
    bytes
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

    fn consume(&mut self) -> Option<u8> {
        let byte = self.peek()?;
        self.position += 1;
        Some(byte)
    }

    fn ignore_tabs_and_spaces(&mut self) {
        while self.peek().is_some_and(is_http_tab_or_space) {
            self.position += 1;
        }
    }

    fn consume_until(&mut self, stop: impl Fn(u8) -> bool) -> &'a [u8] {
        let start = self.position;
        while self.peek().is_some_and(|byte| !stop(byte)) {
            self.position += 1;
        }
        &self.input[start..self.position]
    }

    /// <https://www.rfc-editor.org/rfc/rfc7230#section-3.2.6>
    fn consume_quoted_string(&mut self) -> Option<String> {
        if self.peek() != Some(b'"') {
            return None;
        }
        self.position += 1;

        let mut value = Vec::new();
        while let Some(byte) = self.consume() {
            match byte {
                // RFC 7230 quoted-string permits obs-text = %x80-FF, so the collected bytes are not guaranteed to be
                // valid UTF-8. Treat a malformed encoding as a parse error.
                b'"' => return String::from_utf8(value).ok(),
                b'\\' => value.push(self.consume()?),
                _ => value.push(byte),
            }
        }
        None
    }
}

/// <https://www.rfc-editor.org/rfc/rfc6797#section-6.1>
///
/// ```text
/// Strict-Transport-Security = "Strict-Transport-Security" ":"
///                             [ directive ]  *( ";" [ directive ] )
/// directive                 = directive-name [ "=" directive-value ]
/// directive-name            = token
/// directive-value           = token | quoted-string
/// ```
pub fn parse_header(header_value: &[u8]) -> Option<ParsedHstsPolicy> {
    let mut lexer = Lexer {
        input: header_value,
        position: 0,
    };

    let mut max_age: Option<u64> = None;
    let mut include_sub_domains = false;

    // 1. The order of appearance of directives is not significant.
    while !lexer.is_eof() {
        lexer.ignore_tabs_and_spaces();
        if lexer.is_eof() {
            break;
        }

        // 3. Directive names are case-insensitive.
        let directive_name = trim_http_tab_or_space(lexer.consume_until(|byte| byte == b'=' || byte == b';'));

        // directive-name = token. Empty is only valid when no value follows (i.e. successive ';' separators or
        // trailing ';'); a non-empty name must be a valid token.
        if directive_name.is_empty() {
            if lexer.peek() == Some(b'=') {
                return None;
            }
        } else if !is_token(directive_name) {
            return None;
        }

        let mut directive_value: Option<String> = None;
        if lexer.peek() == Some(b'=') {
            lexer.position += 1;
            lexer.ignore_tabs_and_spaces();

            if lexer.peek() == Some(b'"') {
                directive_value = Some(lexer.consume_quoted_string()?);

                // NB: A quoted-string directive-value must end at a directive boundary; trailing token characters are
                //     malformed.
                lexer.ignore_tabs_and_spaces();
                if lexer.peek().is_some_and(|byte| byte != b';') {
                    return None;
                }
            } else {
                let token_value = trim_http_tab_or_space(lexer.consume_until(|byte| byte == b';'));
                if !is_token(token_value) {
                    return None;
                }
                // NB: is_token guarantees ASCII-only bytes, which are trivially valid UTF-8.
                directive_value = Some(String::from_utf8_lossy(token_value).into_owned());
            }
        }

        if directive_name.eq_ignore_ascii_case(b"max-age") {
            // https://www.rfc-editor.org/rfc/rfc6797#section-6.1.1
            // The REQUIRED "max-age" directive specifies the number of seconds, after the reception of the STS header
            // field, during which the UA regards the host (from whom the message was received) as a Known HSTS Host.
            // max-age-value = delta-seconds
            // delta-seconds = 1*DIGIT
            let value = directive_value?;
            if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
                return None;
            }

            // 2. All directives MUST appear only once in an STS header field.
            if max_age.is_some() {
                return None;
            }
            max_age = Some(value.parse().unwrap_or(u64::MAX));
        } else if directive_name.eq_ignore_ascii_case(b"includeSubDomains") {
            // https://www.rfc-editor.org/rfc/rfc6797#section-6.1.2
            // The OPTIONAL "includeSubDomains" directive is a valueless directive which, if present (i.e., it is
            // "asserted"), signals the UA that the HSTS Policy applies to this HSTS Host as well as any subdomains of
            // the host's domain name.
            // NB: An asserted value on a valueless directive (e.g. "includeSubDomains=anything") is malformed.
            if directive_value.is_some() {
                return None;
            }

            // 2. All directives MUST appear only once in an STS header field.
            if include_sub_domains {
                return None;
            }
            include_sub_domains = true;
        }

        // 5. If an STS header field contains directive(s) not recognized by the UA, the UA MUST ignore the
        //    unrecognized directives, and if the STS header field otherwise satisfies the above requirements
        //    (1 through 4), the UA MUST process the recognized directives.
        if lexer.peek() == Some(b';') {
            lexer.position += 1;
        }
    }

    // 4. UAs MUST ignore any STS header field containing directives, or other header field value data, that does not
    //    conform to the syntax defined in this specification.
    // The max-age directive is REQUIRED.
    let max_age = max_age?;

    // NB: Clamp delta-seconds to the largest signed 64-bit number of seconds.
    let clamped_seconds = i64::try_from(max_age).unwrap_or(i64::MAX);

    Some(ParsedHstsPolicy {
        max_age: Duration::from_seconds(clamped_seconds),
        include_sub_domains,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(header_value: &[u8]) -> Option<(i64, bool)> {
        parse_header(header_value).map(|policy| (policy.max_age.to_seconds(), policy.include_sub_domains))
    }

    #[test]
    fn parses_policies() {
        assert_eq!(parse(b"max-age=31536000"), Some((31_536_000, false)));
        assert_eq!(parse(b"max-age=0; includeSubDomains"), Some((0, true)));
        assert_eq!(parse(b" includesubdomains ; MAX-AGE=\"60\" ;"), Some((60, true)));
        assert_eq!(parse(b"max-age=10; preload; unknown=\"a;b\""), Some((10, false)));
        assert_eq!(parse(b"max-age=99999999999999999999999"), Some((i64::MAX, false)));
    }

    #[test]
    fn rejects_malformed_policies() {
        assert_eq!(parse(b""), None);
        assert_eq!(parse(b"includeSubDomains"), None);
        assert_eq!(parse(b"max-age"), None);
        assert_eq!(parse(b"max-age=abc"), None);
        assert_eq!(parse(b"max-age=1; max-age=2"), None);
        assert_eq!(parse(b"max-age=1; includeSubDomains=1"), None);
        assert_eq!(parse(b"max-age=1; includeSubDomains; includeSubDomains"), None);
        assert_eq!(parse(b"=1; max-age=1"), None);
        assert_eq!(parse(b"max-age=\"1\"x"), None);
        assert_eq!(parse(b"max age=1"), None);
    }
}
