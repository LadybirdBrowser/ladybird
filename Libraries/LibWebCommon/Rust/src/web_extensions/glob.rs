/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The globs of match pattern paths, and of the `include_globs` and `exclude_globs` of content scripts.
//! https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/manifest.json/content_scripts#include_globs

use std::fmt;

/// The longest glob, in bytes, that an extension can give. Globs come from extensions, so this bounds the time that
/// matching one against a URL takes.
pub const MAX_GLOB_LENGTH: usize = 4096;

/// Why a string is not a glob.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GlobError {
    /// The glob is longer than `MAX_GLOB_LENGTH`.
    TooLong,
}

impl fmt::Display for GlobError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooLong => write!(formatter, "Glob is longer than {MAX_GLOB_LENGTH} bytes"),
        }
    }
}

impl std::error::Error for GlobError {}

/// Whether a glob treats "?" as a wildcard. A match pattern path does not, since "?" there starts the query.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum QuestionMark {
    Literal,
    Wildcard,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Token {
    Character(char),
    /// "?": exactly one character.
    AnyCharacter,
}

/// The part of a glob between two "*", which matches a run of characters of a fixed count.
#[derive(Clone, Debug, Eq, PartialEq)]
enum Segment {
    /// Characters that must appear as they are.
    Literal(String),
    /// Characters with at least one "?".
    Tokens(Vec<Token>),
}

impl Segment {
    fn new(tokens: Vec<Token>) -> Self {
        if tokens.contains(&Token::AnyCharacter) {
            return Self::Tokens(tokens);
        }
        Self::Literal(
            tokens
                .into_iter()
                .map(|token| match token {
                    Token::Character(character) => character,
                    Token::AnyCharacter => unreachable!(),
                })
                .collect(),
        )
    }

    /// If input starts with a match of the segment, the length in bytes of that match.
    fn match_length_at_start(&self, input: &str) -> Option<usize> {
        match self {
            Self::Literal(literal) => input.starts_with(literal.as_str()).then_some(literal.len()),
            Self::Tokens(tokens) => {
                let mut characters = input.char_indices();
                for token in tokens {
                    let (_, character) = characters.next()?;
                    if let Token::Character(expected) = token
                        && *expected != character
                    {
                        return None;
                    }
                }
                Some(characters.next().map_or(input.len(), |(index, _)| index))
            }
        }
    }

    /// The byte range of the first match of the segment in input.
    fn find(&self, input: &str) -> Option<(usize, usize)> {
        match self {
            // NB: str::find takes time linear in the lengths of both strings.
            Self::Literal(literal) => input.find(literal.as_str()).map(|start| (start, start + literal.len())),
            // NB: This takes time proportional to the length of input times the length of the segment, which the
            //     limit on the length of a glob bounds.
            Self::Tokens(_) => input.char_indices().find_map(|(start, _)| {
                self.match_length_at_start(&input[start..])
                    .map(|length| (start, start + length))
            }),
        }
    }

    /// If input ends with a match of the segment, the byte offset where that match starts.
    fn match_start_at_end(&self, input: &str) -> Option<usize> {
        let start = match self {
            Self::Literal(literal) => input.len().checked_sub(literal.len())?,
            Self::Tokens(tokens) => match tokens.len().checked_sub(1) {
                Some(last_index) => input.char_indices().rev().nth(last_index)?.0,
                None => input.len(),
            },
        };
        if !input.is_char_boundary(start) {
            return None;
        }
        (self.match_length_at_start(&input[start..]) == Some(input.len() - start)).then_some(start)
    }

    fn is_empty(&self) -> bool {
        match self {
            Self::Literal(literal) => literal.is_empty(),
            Self::Tokens(tokens) => tokens.is_empty(),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum GlobKind {
    /// No "*": all of the input must match the segment.
    Exact(Segment),
    /// At least one "*". The input must start with a match of the first segment and end with a match of the last,
    /// with matches of the segments in between, in order, between those two.
    Wildcard {
        first: Segment,
        middle: Vec<Segment>,
        last: Segment,
    },
}

/// A glob, where "*" matches any run of characters and, if asked for, "?" matches any one character. Every other
/// character matches only itself.
///
/// Matching is plain string matching: a glob knows nothing about URLs. Match patterns and the content script matcher
/// give it URL strings in the normalized form that the `matching_url` module describes.
///
/// Matching takes time linear in the length of the input when the glob has no "?" wildcard, and at most the length of
/// the input times the length of the glob otherwise.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Glob {
    kind: GlobKind,
}

impl Glob {
    /// Parses a glob. Any string up to `MAX_GLOB_LENGTH` bytes long is a valid glob.
    pub fn new(glob: &str, question_mark: QuestionMark) -> Result<Self, GlobError> {
        if glob.len() > MAX_GLOB_LENGTH {
            return Err(GlobError::TooLong);
        }

        let mut segments = Vec::new();
        let mut tokens = Vec::new();
        for character in glob.chars() {
            match character {
                '*' => segments.push(Segment::new(std::mem::take(&mut tokens))),
                '?' if question_mark == QuestionMark::Wildcard => tokens.push(Token::AnyCharacter),
                _ => tokens.push(Token::Character(character)),
            }
        }
        segments.push(Segment::new(tokens));

        let kind = if segments.len() == 1 {
            GlobKind::Exact(segments.pop().expect("one segment"))
        } else {
            let last = segments.pop().expect("at least two segments");
            let mut segments = segments.into_iter();
            let first = segments.next().expect("at least two segments");
            // NB: A run of "*" matches what one "*" does.
            let middle = segments.filter(|segment| !segment.is_empty()).collect();
            GlobKind::Wildcard { first, middle, last }
        };
        Ok(Self { kind })
    }

    /// Whether the glob matches all of input.
    pub fn matches(&self, input: &str) -> bool {
        match &self.kind {
            GlobKind::Exact(segment) => segment.match_length_at_start(input) == Some(input.len()),
            GlobKind::Wildcard { first, middle, last } => {
                let Some(mut position) = first.match_length_at_start(input) else {
                    return false;
                };
                let Some(last_start) = last.match_start_at_end(input) else {
                    return false;
                };
                if last_start < position {
                    return false;
                }
                // NB: Each segment between two "*" has a fixed count of characters, so taking the first match of each
                //     leaves the most room for the ones after it.
                for segment in middle {
                    let Some((_, end)) = segment.find(&input[position..last_start]) else {
                        return false;
                    };
                    position += end;
                }
                true
            }
        }
    }

    /// Whether the glob is the prefix followed by "*", and so matches every string that starts with the prefix.
    pub(crate) fn is_prefix_followed_by_wildcard(&self, prefix: &str) -> bool {
        matches!(&self.kind, GlobKind::Wildcard { first: Segment::Literal(first), middle, last }
            if first == prefix && middle.is_empty() && last.is_empty())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn glob(pattern: &str) -> Glob {
        Glob::new(pattern, QuestionMark::Wildcard).unwrap()
    }

    #[test]
    fn literal() {
        assert!(glob("https://example.com/").matches("https://example.com/"));
        assert!(!glob("https://example.com/").matches("https://example.com/a"));
        assert!(!glob("https://example.com/").matches("https://example.com"));
        assert!(glob("").matches(""));
        assert!(!glob("").matches("a"));
    }

    #[test]
    fn star() {
        assert!(glob("*").matches(""));
        assert!(glob("*").matches("anything at all"));
        assert!(glob("https://*.example.com/*").matches("https://www.example.com/page"));
        assert!(!glob("https://*.example.com/*").matches("https://example.com/page"));
        assert!(glob("*example*").matches("https://example.com/"));
        assert!(glob("*/foo").matches("https://a/b/foo"));
        assert!(!glob("*/foo").matches("https://a/b/foo/"));
        assert!(glob("a*b*c").matches("abc"));
        assert!(glob("a*b*c").matches("aXXbYYbZZc"));
        assert!(!glob("a*b*c").matches("aXXbYYcZZ"));
        assert!(glob("a**b").matches("ab"));
        assert!(glob("***").matches("x"));
    }

    #[test]
    fn first_and_last_segments_do_not_overlap() {
        assert!(!glob("ab*ba").matches("aba"));
        assert!(glob("ab*ba").matches("abba"));
        assert!(!glob("a*a").matches("a"));
        assert!(glob("a*a").matches("aa"));
        assert!(glob("a*b*a").matches("aba"));
        assert!(!glob("a*b*a").matches("aab"));
    }

    #[test]
    fn prefix() {
        assert!(glob("https://example.com/*").matches("https://example.com/"));
        assert!(glob("https://example.com/**").matches("https://example.com/a/b"));
        assert!(!glob("https://example.com/*").matches("https://example.org/"));
        assert!(glob("/*").is_prefix_followed_by_wildcard("/"));
        assert!(glob("/**").is_prefix_followed_by_wildcard("/"));
        assert!(!glob("/*a").is_prefix_followed_by_wildcard("/"));
        assert!(!glob("/a*").is_prefix_followed_by_wildcard("/"));
    }

    #[test]
    fn question_mark() {
        assert!(glob("https://example.com/?").matches("https://example.com/a"));
        assert!(!glob("https://example.com/?").matches("https://example.com/"));
        assert!(!glob("https://example.com/?").matches("https://example.com/ab"));
        assert!(glob("??*").matches("ab"));
        assert!(!glob("??*").matches("a"));
        assert!(glob("?é?").matches("aéb"));
        assert!(glob("*?é").matches("aé"));
        assert!(!glob("*?é").matches("é"));
        assert!(glob("*a?c*").matches("xxabcxx"));
        assert!(glob("*a?c*a?c").matches("abcabc"));
        assert!(!glob("*a?c*a?c").matches("abc"));

        let literal = Glob::new("/a?b", QuestionMark::Literal).unwrap();
        assert!(literal.matches("/a?b"));
        assert!(!literal.matches("/aXb"));
    }

    #[test]
    fn too_long() {
        assert!(Glob::new(&"a".repeat(MAX_GLOB_LENGTH), QuestionMark::Wildcard).is_ok());
        assert_eq!(
            Glob::new(&"a".repeat(MAX_GLOB_LENGTH + 1), QuestionMark::Wildcard),
            Err(GlobError::TooLong)
        );
    }

    // Inputs that take a backtracking matcher time exponential, or quadratic, in their length.
    #[test]
    fn pathological_globs_stay_fast() {
        let input = "a".repeat(200_000);

        let many_stars = "*a".repeat(MAX_GLOB_LENGTH / 2 - 1) + "*b";
        assert!(!glob(&many_stars).matches(&input));
        let many_stars = "*b".repeat(MAX_GLOB_LENGTH / 2 - 1) + "*";
        assert!(!glob(&many_stars).matches(&input));
        assert!(glob(&"*a".repeat(MAX_GLOB_LENGTH / 2)).matches(&input));

        let long_segment = format!("*{}b*", "a".repeat(MAX_GLOB_LENGTH - 3));
        assert!(!glob(&long_segment).matches(&input));
        let long_segment_with_wildcard = format!("*{}?b*", "a".repeat(30));
        assert!(!glob(&long_segment_with_wildcard).matches(&input));
    }
}
