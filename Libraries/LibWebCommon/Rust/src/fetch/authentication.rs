/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The challenges of responses that ask for HTTP authentication.

/// The scheme, in lowercase, and the realm of the first challenge of the value of a WWW-Authenticate or a
/// Proxy-Authenticate header.
// https://httpwg.org/specs/rfc9110.html#field.www-authenticate
pub fn first_challenge(value: &[u8]) -> (String, Option<String>) {
    let challenge = String::from_utf8_lossy(value);
    // NB: Recipients ignore empty elements of a list, so commas may come before the first challenge.
    // https://httpwg.org/specs/rfc9110.html#abnf.extension.recipient
    let challenge = challenge.trim_start_matches(|character: char| character == ',' || character.is_ascii_whitespace());
    let (scheme, parameters) = challenge
        .split_once(|character: char| character == ',' || character.is_ascii_whitespace())
        .unwrap_or((challenge, ""));
    (scheme.to_ascii_lowercase(), realm_of(parameters))
}

/// The realm among the parameters of a challenge, as `name=token` or `name="quoted string"` each, separated by commas.
// https://httpwg.org/specs/rfc9110.html#auth.params
fn realm_of(parameters: &str) -> Option<String> {
    let mut rest = parameters;
    loop {
        rest = rest.trim_start_matches(|character: char| character == ',' || character.is_ascii_whitespace());
        let (name, after_name) = rest.split_once('=')?;
        let after_name = after_name.trim_start();
        let (value, after_value) = if let Some(quoted) = after_name.strip_prefix('"') {
            let mut value = String::new();
            let mut characters = quoted.char_indices();
            let mut end = quoted.len();
            while let Some((index, character)) = characters.next() {
                match character {
                    '"' => {
                        end = index + 1;
                        break;
                    }
                    '\\' => value.extend(characters.next().map(|(_, escaped)| escaped)),
                    _ => value.push(character),
                }
            }
            (value, &quoted[end..])
        } else {
            let end = after_name.find(',').unwrap_or(after_name.len());
            (after_name[..end].trim_end().to_owned(), &after_name[end..])
        };
        // NB: A challenge after the first starts with its scheme, which ends this one.
        let name = name.trim();
        if name.contains(|character: char| character.is_ascii_whitespace()) {
            return None;
        }
        if name.eq_ignore_ascii_case("realm") {
            return Some(value);
        }
        rest = after_value;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_challenge_gives_its_scheme_and_realm() {
        assert_eq!(
            first_challenge(b"  Basic realm=\"a \\\"b\\\"\", charset=UTF-8"),
            ("basic".to_owned(), Some("a \"b\"".to_owned()))
        );
        assert_eq!(first_challenge(b"Digest"), ("digest".to_owned(), None));
        assert_eq!(
            first_challenge(b", ,\tBasic realm=\"x\""),
            ("basic".to_owned(), Some("x".to_owned()))
        );
        assert_eq!(
            first_challenge(b"Basic, Digest realm=\"x\""),
            ("basic".to_owned(), None)
        );
        assert_eq!(realm_of("charset=UTF-8, realm=token").as_deref(), Some("token"));
        assert_eq!(realm_of("charset=UTF-8, Bearer realm=other"), None);
    }
}
