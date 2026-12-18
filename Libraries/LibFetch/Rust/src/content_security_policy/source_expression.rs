/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Source expressions, https://w3c.github.io/webappsec-csp/#source-expression

use ak::Utf16StringUnits;

/// The code units of a part of a source expression, from `start` up to `end`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Part {
    pub start: usize,
    pub end: usize,
}

impl Part {
    pub fn is_empty(self) -> bool {
        self.start == self.end
    }
}

/// The parts of a source expression that a production gives.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SourceExpression {
    pub scheme_part: Option<Part>,
    pub host_part: Option<Part>,
    pub port_part: Option<Part>,
    pub path_part: Option<Part>,
    pub base64_value: Option<Part>,
    pub hash_algorithm: Option<Part>,
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Production {
    SchemeSource = 0,
    HostSource = 1,
    NonceSource = 2,
    HashSource = 3,
}

fn is_ascii_alpha(code_unit: u16) -> bool {
    matches!(code_unit, 0x41..=0x5A | 0x61..=0x7A)
}

fn is_ascii_digit(code_unit: u16) -> bool {
    matches!(code_unit, 0x30..=0x39)
}

fn is_ascii_hex_digit(code_unit: u16) -> bool {
    matches!(code_unit, 0x30..=0x39 | 0x41..=0x46 | 0x61..=0x66)
}

fn to_ascii_lowercase(code_unit: u16) -> u16 {
    if matches!(code_unit, 0x41..=0x5A) {
        code_unit + 0x20
    } else {
        code_unit
    }
}

/// Whether the code units are an ASCII case-insensitive match for the ASCII string. No code unit above U+007F matches.
pub fn equals_ignoring_ascii_case(units: Utf16StringUnits<'_>, string: &[u8]) -> bool {
    units.len() == string.len()
        && string.iter().enumerate().all(|(index, &byte)| {
            let code_unit = units.code_unit_at(index);
            code_unit <= 0x7F && to_ascii_lowercase(code_unit) == to_ascii_lowercase(u16::from(byte))
        })
}

/// Whether the code units are identical to the bytes.
pub fn equals(units: Utf16StringUnits<'_>, string: &[u8]) -> bool {
    units.len() == string.len()
        && string
            .iter()
            .enumerate()
            .all(|(index, &byte)| units.code_unit_at(index) == u16::from(byte))
}

/// The code units of `part` of `units`.
pub fn units_of(units: Utf16StringUnits<'_>, part: Part) -> Utf16StringUnits<'_> {
    match units {
        Utf16StringUnits::Ascii(units) => Utf16StringUnits::Ascii(&units[part.start..part.end]),
        Utf16StringUnits::Latin1(units) => Utf16StringUnits::Latin1(&units[part.start..part.end]),
        Utf16StringUnits::Utf16(units) => Utf16StringUnits::Utf16(&units[part.start..part.end]),
    }
}

/// https://w3c.github.io/webappsec-csp/#source-expression
struct SourceExpressionParser<'a> {
    input: Utf16StringUnits<'a>,
    position: usize,
    parse_result: SourceExpression,
}

/// The state that a parser restores when a production does not match.
#[derive(Clone, Copy)]
struct State {
    position: usize,
    parse_result: SourceExpression,
}

impl<'a> SourceExpressionParser<'a> {
    fn state(&self) -> State {
        State {
            position: self.position,
            parse_result: self.parse_result,
        }
    }

    fn restore(&mut self, state: State) {
        self.position = state.position;
        self.parse_result = state.parse_result;
    }

    /// Runs `parse` as a transaction: unless it returns true, the state is restored. Gives the part that it parsed.
    fn transaction(&mut self, parse: impl FnOnce(&mut Self) -> bool) -> Option<Part> {
        let saved_state = self.state();
        if !parse(self) {
            self.restore(saved_state);
            return None;
        }
        Some(Part {
            start: saved_state.position,
            end: self.position,
        })
    }

    fn peek(&self) -> Option<u16> {
        (self.position < self.input.len()).then(|| self.input.code_unit_at(self.position))
    }

    fn is_eof(&self) -> bool {
        self.position >= self.input.len()
    }

    fn consume_specific(&mut self, code_unit: u8) -> bool {
        self.consume_specific_with_predicate(|next| next == u16::from(code_unit))
    }

    fn consume_specific_string(&mut self, string: &[u8]) -> bool {
        let end = self.position + string.len();
        if end > self.input.len()
            || !equals(
                units_of(
                    self.input,
                    Part {
                        start: self.position,
                        end,
                    },
                ),
                string,
            )
        {
            return false;
        }
        self.position = end;
        true
    }

    fn consume_specific_with_predicate(&mut self, predicate: impl Fn(u16) -> bool) -> bool {
        if !self.peek().is_some_and(predicate) {
            return false;
        }
        self.position += 1;
        true
    }

    fn consume_while(&mut self, predicate: impl Fn(u16) -> bool) {
        while self.consume_specific_with_predicate(&predicate) {}
    }

    /// Consumes up to `count` code units, fewer at the end of the input.
    fn consume(&mut self, count: usize) -> Utf16StringUnits<'a> {
        let start = self.position;
        self.position = (self.position + count).min(self.input.len());
        units_of(
            self.input,
            Part {
                start,
                end: self.position,
            },
        )
    }

    // https://w3c.github.io/webappsec-csp/#grammardef-scheme-source
    fn parse_scheme_source(&mut self) -> bool {
        // ; Schemes: "https:" / "custom-scheme:" / "another.custom-scheme:"
        // scheme-source = scheme-part ":"
        if !self.parse_scheme_part() {
            return false;
        }

        self.consume_specific(b':')
    }

    // https://w3c.github.io/webappsec-csp/#grammardef-scheme-part
    fn parse_scheme_part(&mut self) -> bool {
        // scheme-part = scheme
        // ; scheme is defined in section 3.1 of RFC 3986.
        let Some(part) = self.transaction(Self::parse_scheme) else {
            return false;
        };
        self.parse_result.scheme_part = Some(part);
        true
    }

    // https://datatracker.ietf.org/doc/html/rfc3986#section-3.1
    fn parse_scheme(&mut self) -> bool {
        // scheme = ALPHA *( ALPHA / DIGIT / "+" / "-" / "." )
        if !self.consume_specific_with_predicate(is_ascii_alpha) {
            return false;
        }

        self.consume_while(|code_unit| {
            is_ascii_alpha(code_unit) || is_ascii_digit(code_unit) || matches!(code_unit, 0x2B | 0x2D | 0x2E)
        });
        true
    }

    // https://w3c.github.io/webappsec-csp/#grammardef-host-source
    fn parse_host_source(&mut self) -> bool {
        // ; Hosts: "example.com" / "*.example.com" / "https://*.example.com:12/path/to/file.js"
        // host-source = [ scheme-part "://" ] host-part [ ":" port-part ] [ path-part ]
        let _ = self.transaction(|parser| parser.parse_scheme_part() && parser.consume_specific_string(b"://"));

        if !self.parse_host_part() {
            return false;
        }

        if self.consume_specific(b':') && !self.parse_port_part() {
            return false;
        }

        let _ = self.parse_path_part();

        true
    }

    // https://w3c.github.io/webappsec-csp/#grammardef-host-part
    fn parse_host_part(&mut self) -> bool {
        // host-part = "*" / [ "*." ] 1*host-char *( "." 1*host-char ) [ "." ]
        let Some(part) = self.transaction(|parser| {
            if parser.consume_specific(b'*') && !parser.consume_specific(b'.') {
                return true;
            }

            if !parser.parse_host_char() {
                return false;
            }

            while parser.parse_host_char() {}

            while parser.consume_specific(b'.') {
                if !parser.parse_host_char() {
                    break;
                }
                while parser.parse_host_char() {}
            }

            true
        }) else {
            return false;
        };
        self.parse_result.host_part = Some(part);
        true
    }

    // https://w3c.github.io/webappsec-csp/#grammardef-host-char
    fn parse_host_char(&mut self) -> bool {
        // host-char = ALPHA / DIGIT / "-"
        self.consume_specific_with_predicate(|code_unit| {
            is_ascii_alpha(code_unit) || is_ascii_digit(code_unit) || code_unit == 0x2D
        })
    }

    // https://w3c.github.io/webappsec-csp/#grammardef-port-part
    fn parse_port_part(&mut self) -> bool {
        // port-part = 1*DIGIT / "*"
        let Some(part) = self.transaction(|parser| {
            if parser.consume_specific(b'*') {
                return true;
            }

            if !parser.consume_specific_with_predicate(is_ascii_digit) {
                return false;
            }

            parser.consume_while(is_ascii_digit);
            true
        }) else {
            return false;
        };
        self.parse_result.port_part = Some(part);
        true
    }

    // https://w3c.github.io/webappsec-csp/#grammardef-path-part
    fn parse_path_part(&mut self) -> bool {
        // path-part = path-absolute (but not including ";" or ",")
        // ; path-absolute is defined in section 3.3 of RFC 3986.
        let Some(part) = self.transaction(Self::parse_path_absolute) else {
            return false;
        };
        self.parse_result.path_part = Some(part);
        true
    }

    // https://datatracker.ietf.org/doc/html/rfc3986#section-3.3
    fn parse_path_absolute(&mut self) -> bool {
        // path-absolute = "/" [ segment-nz *( "/" segment ) ]
        if !self.consume_specific(b'/') {
            return false;
        }

        if self.parse_segment_non_zero() {
            while self.consume_specific(b'/') {
                self.parse_segment();
            }
        }

        true
    }

    // https://datatracker.ietf.org/doc/html/rfc3986#section-3.3
    fn parse_segment(&mut self) {
        // segment = *pchar
        while self.parse_path_character() {}
    }

    // https://datatracker.ietf.org/doc/html/rfc3986#section-3.3
    fn parse_segment_non_zero(&mut self) -> bool {
        // segment-nz = 1*pchar
        if !self.parse_path_character() {
            return false;
        }

        while self.parse_path_character() {}

        true
    }

    // https://datatracker.ietf.org/doc/html/rfc3986#section-3.3
    fn parse_path_character(&mut self) -> bool {
        // pchar = unreserved / pct-encoded / sub-delims / ":" / "@"
        self.parse_unreserved()
            || self.parse_percent_encoded()
            || self.parse_sub_delims()
            || self.consume_specific_with_predicate(|code_unit| matches!(code_unit, 0x3A | 0x40))
    }

    // https://datatracker.ietf.org/doc/html/rfc3986#section-2.3
    fn parse_unreserved(&mut self) -> bool {
        // unreserved = ALPHA / DIGIT / "-" / "." / "_" / "~"
        self.consume_specific_with_predicate(|code_unit| {
            is_ascii_alpha(code_unit) || is_ascii_digit(code_unit) || matches!(code_unit, 0x2D | 0x2E | 0x5F | 0x7E)
        })
    }

    // https://datatracker.ietf.org/doc/html/rfc3986#section-2.1
    fn parse_percent_encoded(&mut self) -> bool {
        // pct-encoded = "%" HEXDIG HEXDIG
        // "The uppercase hexadecimal digits 'A' through 'F' are equivalent to
        //  the lowercase digits 'a' through 'f', respectively.  If two URIs
        //  differ only in the case of hexadecimal digits used in percent-encoded
        //  octets, they are equivalent.  For consistency, URI producers and
        //  normalizers should use uppercase hexadecimal digits for all percent-
        //  encodings."
        // NB: What this consumed stays consumed when it does not match, so a path may end in "%" or in "%" and one
        //     hexadecimal digit.
        self.consume_specific(b'%')
            && self.consume_specific_with_predicate(is_ascii_hex_digit)
            && self.consume_specific_with_predicate(is_ascii_hex_digit)
    }

    // https://datatracker.ietf.org/doc/html/rfc3986#section-2.2
    fn parse_sub_delims(&mut self) -> bool {
        // sub-delims  = "!" / "$" / "&" / "'" / "(" / ")"
        //             / "*" / "+" / "," / ";" / "="
        // NB: This does not contain ';' and ',' as per the requirement specified in parse_path_part.
        self.consume_specific_with_predicate(|code_unit| {
            matches!(code_unit, 0x21 | 0x24 | 0x26 | 0x27 | 0x28 | 0x29 | 0x2A | 0x2B | 0x3D)
        })
    }

    // https://w3c.github.io/webappsec-csp/#grammardef-nonce-source
    fn parse_nonce_source(&mut self) -> bool {
        // ; Nonces: 'nonce-[nonce goes here]'
        // nonce-source = "'nonce-" base64-value "'"
        let prefix = self.consume(7);
        if prefix.len() != 7 || !equals_ignoring_ascii_case(prefix, b"'nonce-") {
            return false;
        }

        if !self.parse_base64_value() {
            return false;
        }

        self.consume_specific(b'\'')
    }

    // https://w3c.github.io/webappsec-csp/#grammardef-base64-value
    fn parse_base64_value(&mut self) -> bool {
        // base64-value = 1*( ALPHA / DIGIT / "+" / "/" / "-" / "_" )*2( "=" )
        let is_main_part = |code_unit| {
            is_ascii_alpha(code_unit) || is_ascii_digit(code_unit) || matches!(code_unit, 0x2B | 0x2F | 0x2D | 0x5F)
        };

        let Some(part) = self.transaction(|parser| {
            if !parser.consume_specific_with_predicate(is_main_part) {
                return false;
            }

            parser.consume_while(is_main_part);
            let _ = parser.consume_specific(b'=');
            let _ = parser.consume_specific(b'=');
            true
        }) else {
            return false;
        };
        self.parse_result.base64_value = Some(part);
        true
    }

    // https://w3c.github.io/webappsec-csp/#grammardef-hash-source
    fn parse_hash_source(&mut self) -> bool {
        // ; Digests: 'sha256-[digest goes here]'
        // hash-source = "'" hash-algorithm "-" base64-value "'"
        self.consume_specific(b'\'')
            && self.parse_hash_algorithm()
            && self.consume_specific(b'-')
            && self.parse_base64_value()
            && self.consume_specific(b'\'')
    }

    // https://w3c.github.io/webappsec-csp/#grammardef-hash-algorithm
    fn parse_hash_algorithm(&mut self) -> bool {
        // hash-algorithm = "sha256" / "sha384" / "sha512"
        let Some(part) = self.transaction(|parser| {
            let hash_algorithm = parser.consume(6);
            hash_algorithm.len() == 6
                && [b"sha256", b"sha384", b"sha512"]
                    .iter()
                    .any(|name| equals_ignoring_ascii_case(hash_algorithm, *name))
        }) else {
            return false;
        };
        self.parse_result.hash_algorithm = Some(part);
        true
    }
}

/// Gives the parts of the input if it matches the production.
pub fn parse_source_expression(production: Production, input: Utf16StringUnits<'_>) -> Option<SourceExpression> {
    let mut parser = SourceExpressionParser {
        input,
        position: 0,
        parse_result: SourceExpression::default(),
    };

    let parsed = match production {
        Production::SchemeSource => parser.parse_scheme_source(),
        Production::HostSource => parser.parse_host_source(),
        Production::NonceSource => parser.parse_nonce_source(),
        Production::HashSource => parser.parse_hash_source(),
    };
    if !parsed {
        return None;
    }

    // NB: If we parsed successfully but didn't reach the end, the string doesn't match the given production.
    if !parser.is_eof() {
        return None;
    }

    Some(parser.parse_result)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(production: Production, input: &str) -> Option<Vec<(&'static str, String)>> {
        let units: Vec<u16> = input.encode_utf16().collect();
        let parts = parse_source_expression(production, Utf16StringUnits::Utf16(&units))?;
        let text = |part: Part| String::from_utf16(&units[part.start..part.end]).unwrap();
        Some(
            [
                ("scheme", parts.scheme_part),
                ("host", parts.host_part),
                ("port", parts.port_part),
                ("path", parts.path_part),
                ("base64", parts.base64_value),
                ("algorithm", parts.hash_algorithm),
            ]
            .into_iter()
            .filter_map(|(name, part)| Some((name, text(part?))))
            .collect(),
        )
    }

    fn parts(parts: &[(&'static str, &str)]) -> Option<Vec<(&'static str, String)>> {
        Some(parts.iter().map(|(name, text)| (*name, (*text).to_owned())).collect())
    }

    #[test]
    fn scheme_source() {
        assert_eq!(parse(Production::SchemeSource, "https:"), parts(&[("scheme", "https")]));
        assert_eq!(
            parse(Production::SchemeSource, "another.custom-scheme+1:"),
            parts(&[("scheme", "another.custom-scheme+1")])
        );
        assert_eq!(parse(Production::SchemeSource, "https"), None);
        assert_eq!(parse(Production::SchemeSource, "1https:"), None);
        assert_eq!(parse(Production::SchemeSource, "https://example.com"), None);
    }

    #[test]
    fn host_source() {
        assert_eq!(
            parse(Production::HostSource, "example.com"),
            parts(&[("host", "example.com")])
        );
        assert_eq!(parse(Production::HostSource, "*"), parts(&[("host", "*")]));
        assert_eq!(
            parse(Production::HostSource, "https://*.example.com:12/path/to/file.js"),
            parts(&[
                ("scheme", "https"),
                ("host", "*.example.com"),
                ("port", "12"),
                ("path", "/path/to/file.js")
            ])
        );
        assert_eq!(
            parse(Production::HostSource, "example.com.:*/"),
            parts(&[("host", "example.com."), ("port", "*"), ("path", "/")])
        );
        // A scheme-part without "://" is not one: "https" is the host-part.
        assert_eq!(parse(Production::HostSource, "https:"), None);
        assert_eq!(parse(Production::HostSource, "example.com:"), None);
        assert_eq!(parse(Production::HostSource, "*example.com"), None);
        assert_eq!(parse(Production::HostSource, "example..com"), None);
        assert_eq!(parse(Production::HostSource, "example.com/a;b"), None);
        assert_eq!(parse(Production::HostSource, "example.com//"), None);
        assert_eq!(parse(Production::HostSource, "exämple.com"), None);
    }

    #[test]
    fn host_source_path_characters() {
        assert_eq!(
            parse(Production::HostSource, "a.com/%41b/c:@!$&'()*+=-._~/"),
            parts(&[("host", "a.com"), ("path", "/%41b/c:@!$&'()*+=-._~/")])
        );
        // NB: A percent sign that does not start a percent-encoded byte stays consumed, so it may end the path.
        assert_eq!(
            parse(Production::HostSource, "a.com/b%"),
            parts(&[("host", "a.com"), ("path", "/b%")])
        );
        assert_eq!(
            parse(Production::HostSource, "a.com/b%4"),
            parts(&[("host", "a.com"), ("path", "/b%4")])
        );
        assert_eq!(parse(Production::HostSource, "a.com/b%4g"), None);
    }

    #[test]
    fn nonce_source() {
        assert_eq!(
            parse(Production::NonceSource, "'nonce-abc+/-_=='"),
            parts(&[("base64", "abc+/-_==")])
        );
        assert_eq!(
            parse(Production::NonceSource, "'NONCE-abc'"),
            parts(&[("base64", "abc")])
        );
        assert_eq!(parse(Production::NonceSource, "'nonce-abc==='"), None);
        assert_eq!(parse(Production::NonceSource, "'nonce-'"), None);
        assert_eq!(parse(Production::NonceSource, "'nonce-abc"), None);
        assert_eq!(parse(Production::NonceSource, "'nonc"), None);
    }

    #[test]
    fn hash_source() {
        assert_eq!(
            parse(Production::HashSource, "'sha256-abc='"),
            parts(&[("base64", "abc="), ("algorithm", "sha256")])
        );
        assert_eq!(
            parse(Production::HashSource, "'SHA512-abc'"),
            parts(&[("base64", "abc"), ("algorithm", "SHA512")])
        );
        assert_eq!(parse(Production::HashSource, "'sha1-abc'"), None);
        assert_eq!(parse(Production::HashSource, "'sha256abc'"), None);
        assert_eq!(parse(Production::HashSource, "'sha25"), None);
    }

    #[test]
    fn latin1_input() {
        let parts = parse_source_expression(Production::HostSource, Utf16StringUnits::Latin1(b"\xe9.com"));
        assert_eq!(parts, None);
        let parts = parse_source_expression(Production::HostSource, Utf16StringUnits::Ascii(b"a.com:80")).unwrap();
        assert_eq!(parts.port_part, Some(Part { start: 6, end: 8 }));
    }
}
