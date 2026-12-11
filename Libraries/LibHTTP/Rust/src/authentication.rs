/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::http::{is_http_tab_or_space, is_http_token_code_point};

/// A challenge of a `WWW-Authenticate` or `Proxy-Authenticate` header value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Challenge {
    pub scheme: Vec<u8>,
    /// The names are in ASCII lowercase, and the values of quoted strings are unescaped.
    pub parameters: Vec<(Vec<u8>, Vec<u8>)>,
}

impl Challenge {
    pub fn parameter(&self, name: &[u8]) -> Option<&[u8]> {
        self.parameters
            .iter()
            .find(|(parameter_name, _)| parameter_name == name)
            .map(|(_, value)| value.as_slice())
    }

    pub fn realm(&self) -> Option<&[u8]> {
        self.parameter(b"realm")
    }

    pub fn takes_credentials(&self) -> bool {
        self.scheme.eq_ignore_ascii_case(b"Basic") || self.scheme.eq_ignore_ascii_case(b"Digest")
    }

    pub fn has_a_supported_scheme(&self) -> bool {
        // FIXME: Support the Digest scheme.
        self.scheme.eq_ignore_ascii_case(b"Basic")
    }
}

/// The first challenge of the `WWW-Authenticate` header values that credentials are sent for.
pub fn find_a_challenge_for_credentials<'a>(values: impl IntoIterator<Item = &'a [u8]>) -> Option<Challenge> {
    values
        .into_iter()
        .flat_map(parse_challenges)
        .find(Challenge::has_a_supported_scheme)
}

fn is_token68_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~' | b'+' | b'/')
}

struct Parser<'a> {
    input: &'a [u8],
    position: usize,
}

impl<'a> Parser<'a> {
    fn peek(&self) -> Option<u8> {
        self.input.get(self.position).copied()
    }

    fn skip_while(&mut self, predicate: impl Fn(u8) -> bool) -> &'a [u8] {
        let start = self.position;
        while self.peek().is_some_and(&predicate) {
            self.position += 1;
        }
        &self.input[start..self.position]
    }

    fn skip_whitespace(&mut self) {
        self.skip_while(is_http_tab_or_space);
    }

    fn token(&mut self) -> &'a [u8] {
        self.skip_while(is_http_token_code_point)
    }

    fn quoted_string(&mut self) -> Vec<u8> {
        let mut value = Vec::new();
        self.position += 1;
        while let Some(byte) = self.peek() {
            self.position += 1;
            match byte {
                b'"' => break,
                b'\\' => {
                    if let Some(escaped) = self.peek() {
                        value.push(escaped);
                        self.position += 1;
                    }
                }
                _ => value.push(byte),
            }
        }
        value
    }

    fn skip_token68(&mut self) {
        let start = self.position;
        if self.skip_while(is_token68_byte).is_empty() {
            return;
        }
        self.skip_while(|byte| byte == b'=');
        self.skip_whitespace();
        // An auth-param starts like a token68, so a token68 is only what ends at a comma or at the end of the input.
        if !matches!(self.peek(), None | Some(b',')) {
            self.position = start;
        }
    }
}

// https://httpwg.org/specs/rfc9110.html#challenge.and.response
// challenge = auth-scheme [ 1*SP ( token68 / #auth-param ) ]
// auth-param = token BWS "=" BWS ( token / quoted-string )
pub fn parse_challenges(value: &[u8]) -> Vec<Challenge> {
    let mut challenges: Vec<Challenge> = Vec::new();
    let mut parser = Parser {
        input: value,
        position: 0,
    };

    loop {
        parser.skip_while(|byte| is_http_tab_or_space(byte) || byte == b',');
        if parser.peek().is_none() {
            break;
        }

        let name = parser.token();
        if name.is_empty() {
            parser.position += 1;
            continue;
        }
        parser.skip_whitespace();

        // A token that no "=" follows is the scheme of the next challenge.
        if parser.peek() != Some(b'=') {
            challenges.push(Challenge {
                scheme: name.to_vec(),
                parameters: Vec::new(),
            });
            parser.skip_token68();
            continue;
        }
        parser.position += 1;
        parser.skip_whitespace();

        let parameter_value = if parser.peek() == Some(b'"') {
            parser.quoted_string()
        } else {
            parser.token().to_vec()
        };
        if let Some(challenge) = challenges.last_mut() {
            challenge.parameters.push((name.to_ascii_lowercase(), parameter_value));
        }
    }

    challenges
}

#[cfg(test)]
mod tests {
    use super::*;

    fn challenge(scheme: &str, parameters: &[(&str, &str)]) -> Challenge {
        Challenge {
            scheme: scheme.as_bytes().to_vec(),
            parameters: parameters
                .iter()
                .map(|(name, value)| (name.as_bytes().to_vec(), value.as_bytes().to_vec()))
                .collect(),
        }
    }

    #[test]
    fn finds_the_first_challenge_that_takes_credentials() {
        let values: [&[u8]; 2] = [
            b"Negotiate, Bearer realm=\"token\"",
            b"BASIC realm=\"one\", Basic realm=\"two\"",
        ];
        assert_eq!(
            find_a_challenge_for_credentials(values),
            Some(challenge("BASIC", &[("realm", "one")]))
        );
        assert_eq!(find_a_challenge_for_credentials([b"Negotiate".as_slice()]), None);

        let digest = &parse_challenges(b"Digest realm=\"one\", nonce=\"abc\"")[0];
        assert!(digest.takes_credentials());
        assert!(!digest.has_a_supported_scheme());
        assert_eq!(
            find_a_challenge_for_credentials([b"Digest realm=\"one\"".as_slice()]),
            None
        );
    }

    #[test]
    fn parses_a_challenge() {
        assert_eq!(
            parse_challenges(b"Basic realm=\"simple\""),
            [challenge("Basic", &[("realm", "simple")])]
        );
        assert_eq!(
            parse_challenges(b"basic realm=\"Zope\", charset=\"UTF-8\""),
            [challenge("basic", &[("realm", "Zope"), ("charset", "UTF-8")])]
        );
        assert_eq!(
            parse_challenges(b"Basic REALM = token"),
            [challenge("Basic", &[("realm", "token")])]
        );
        assert_eq!(parse_challenges(b"Basic"), [challenge("Basic", &[])]);
        assert!(parse_challenges(b"").is_empty());
    }

    #[test]
    fn unescapes_quoted_strings() {
        assert_eq!(
            parse_challenges(br#"Basic realm="a \"quoted\", name""#),
            [challenge("Basic", &[("realm", "a \"quoted\", name")])]
        );
        assert_eq!(
            parse_challenges(b"Basic realm=\"unterminated"),
            [challenge("Basic", &[("realm", "unterminated")])]
        );
        assert_eq!(
            parse_challenges(b"Basic realm=\"\""),
            [challenge("Basic", &[("realm", "")])]
        );
    }

    #[test]
    fn parses_a_list_of_challenges() {
        assert_eq!(
            parse_challenges(
                b"Digest realm=\"DUFS\", nonce=\"6b19\", qop=\"auth\", Basic realm=\"DUFS\", Negotiate, NTLM"
            ),
            [
                challenge("Digest", &[("realm", "DUFS"), ("nonce", "6b19"), ("qop", "auth")]),
                challenge("Basic", &[("realm", "DUFS")]),
                challenge("Negotiate", &[]),
                challenge("NTLM", &[]),
            ]
        );
        assert_eq!(
            parse_challenges(b" , Basic realm=a ,, Bearer"),
            [challenge("Basic", &[("realm", "a")]), challenge("Bearer", &[])]
        );
    }

    #[test]
    fn skips_a_token68() {
        assert_eq!(
            parse_challenges(b"Negotiate YII+abc/def==, Basic realm=\"a\""),
            [challenge("Negotiate", &[]), challenge("Basic", &[("realm", "a")])]
        );
        assert_eq!(parse_challenges(b"NTLM TlRMTVNTUAAC"), [challenge("NTLM", &[])]);
    }

    #[test]
    fn skips_what_is_no_challenge() {
        assert!(parse_challenges(b"realm=\"a\"").is_empty());
        assert_eq!(parse_challenges(b"Basic realm="), [challenge("Basic", &[])]);
    }

    #[test]
    fn finds_the_realm() {
        let challenges = parse_challenges(b"Basic charset=\"UTF-8\", realm=\"first\", realm=\"second\"");
        assert_eq!(challenges[0].realm(), Some(b"first".as_slice()));
        assert_eq!(parse_challenges(b"Basic")[0].realm(), None);
    }
}
