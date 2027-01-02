/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Reading JSON from a client or a page, neither of which is trusted to send JSON that can be read.

use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

/// A JSON object, which keeps its members in the order they were set in.
pub type Object = Map<String, Value>;

/// How deep arrays and objects may nest in the JSON of a whole tree. All other JSON may nest 128 levels deep.
pub const MAXIMUM_TREE_DEPTH: usize = 512;

/// Reads JSON as a type. A surrogate without its other half, which a page's text may have, becomes U+FFFD.
pub fn parse<T: DeserializeOwned>(text: &str) -> serde_json::Result<T> {
    parse_or_repair(text, |text| serde_json::from_str(text))
}

/// Reads the JSON of a tree, such as the DOM's, that may nest up to `MAXIMUM_TREE_DEPTH` levels deep.
pub fn parse_tree(text: &str) -> serde_json::Result<Value> {
    if depth(text) > MAXIMUM_TREE_DEPTH {
        return Err(serde::de::Error::custom("the tree is too deep"));
    }
    parse_or_repair(text, |text| {
        let mut deserializer = serde_json::Deserializer::from_str(text);
        // NB: The depth was checked above, so that the recursion stays within the stack.
        deserializer.disable_recursion_limit();
        let value = Value::deserialize(&mut deserializer)?;
        deserializer.end()?;
        Ok(value)
    })
}

fn parse_or_repair<T>(text: &str, parse: impl Fn(&str) -> serde_json::Result<T>) -> serde_json::Result<T> {
    parse(text).or_else(|error| match replace_lone_surrogates(text) {
        Some(text) => parse(&text),
        None => Err(error),
    })
}

/// A number as JavaScript writes it: without a fraction when it has none, and null when JSON has no such number.
pub fn number(number: f64) -> Value {
    const MAXIMUM_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;
    if number.fract() == 0.0 && number.abs() <= MAXIMUM_SAFE_INTEGER {
        return Value::from(number as i64);
    }
    Value::from(number)
}

fn depth(text: &str) -> usize {
    let mut depth = 0_usize;
    let mut maximum_depth = 0;
    let mut bytes = text.bytes();
    while let Some(byte) = bytes.next() {
        match byte {
            b'"' => {
                while let Some(byte) = bytes.next() {
                    match byte {
                        b'"' => break,
                        b'\\' => {
                            bytes.next();
                        }
                        _ => {}
                    }
                }
            }
            b'[' | b'{' => {
                depth += 1;
                maximum_depth = maximum_depth.max(depth);
            }
            b']' | b'}' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    maximum_depth
}

/// The code unit of the escape that the text starts with, if it is one such as \ud83d.
fn escaped_code_unit(text: &str) -> Option<u16> {
    let digits = text.strip_prefix("\\u")?.get(..4)?;
    if !digits.bytes().all(|digit| digit.is_ascii_hexdigit()) {
        return None;
    }
    u16::from_str_radix(digits, 16).ok()
}

/// The text with the escapes of surrogates that are not in a pair replaced, or nothing if it has none.
fn replace_lone_surrogates(text: &str) -> Option<String> {
    const ESCAPE_LENGTH: usize = "\\ud83d".len();
    let mut result = String::new();
    let mut rest = text;
    let mut did_replace = false;
    while let Some(position) = rest.find('\\') {
        let (before, escape) = rest.split_at(position);
        result.push_str(before);
        let length = match escaped_code_unit(escape) {
            Some(0xd800..=0xdbff)
                if matches!(
                    escape.get(ESCAPE_LENGTH..).and_then(escaped_code_unit),
                    Some(0xdc00..=0xdfff)
                ) =>
            {
                2 * ESCAPE_LENGTH
            }
            Some(0xd800..=0xdfff) => {
                result.push_str("\\ufffd");
                did_replace = true;
                rest = &escape[ESCAPE_LENGTH..];
                continue;
            }
            Some(_) => ESCAPE_LENGTH,
            // The backslash and the character that it escapes, which need not be ASCII in invalid JSON.
            None => escape.chars().take(2).map(char::len_utf8).sum(),
        };
        let (escape, after) = escape.split_at(length);
        result.push_str(escape);
        rest = after;
    }
    result.push_str(rest);
    did_replace.then_some(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn lone_surrogates_are_replaced() {
        assert_eq!(parse::<String>(r#""a\ud83d b""#).unwrap(), "a\u{fffd} b");
        assert_eq!(
            parse::<String>(r#""\ude00\ud83d\ude00\ud83d""#).unwrap(),
            "\u{fffd}\u{1f600}\u{fffd}"
        );
        assert_eq!(parse::<String>(r#""\ud83d\n\\ud83d""#).unwrap(), "\u{fffd}\n\\ud83d");
        assert!(parse::<String>(r#""\ud83d"#).is_err());
        assert!(parse::<String>("\"\\ud8\u{1f600}\"").is_err());
        assert!(parse::<String>("\"\\\u{1f600}\"").is_err());
        assert!(parse::<String>("\\").is_err());
    }

    #[test]
    fn a_tree_may_be_deeper_than_other_json() {
        let nested = |depth: usize| "[".repeat(depth) + &"]".repeat(depth);
        assert!(parse::<Value>(&nested(100)).is_ok());
        assert!(parse::<Value>(&nested(200)).is_err());
        assert!(parse_tree(&nested(MAXIMUM_TREE_DEPTH)).is_ok());
        assert!(parse_tree(&nested(MAXIMUM_TREE_DEPTH + 1)).is_err());
        assert!(parse_tree(&nested(1_000_000)).is_err());
        assert!(parse_tree("[] []").is_err());
        assert_eq!(depth(r#"{"[[[\"[[": [1, {}]}"#), 3);
        assert_eq!(depth("]]]["), 1);
    }

    #[test]
    fn numbers_look_as_in_javascript() {
        assert_eq!(number(3.0), json!(3));
        assert_eq!(number(3.25), json!(3.25));
        assert_eq!(number(f64::NAN), Value::Null);
        assert_eq!(number(f64::INFINITY), Value::Null);
        assert_eq!(number(1e300), json!(1e300));
    }
}
