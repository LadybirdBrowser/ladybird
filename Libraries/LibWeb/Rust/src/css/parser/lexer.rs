/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The tokenizer of the style sheet parser. It runs on demand, one token ahead of whoever reads it, and a token is
//! where it is in the source and what kind it is, with no value: a name, a string or a number is validated and left in
//! the source, and read from there by whoever needs it.
//!
//! By default a token says whether whitespace or comments came before it. Consumers that need the
//! original text can read the intervening runs as tokens too.
//!
//! The source is preprocessed text: it holds no U+000D, U+000C, U+0000 or lone surrogate. Then every code unit from
//! 0x80 up is an ident code point, and the lexer never decodes a surrogate pair.
//!
//! https://drafts.csswg.org/css-syntax-3/#tokenization

use super::block::{BLOCK, Unit, eq_mask, ident_mask};
use crate::css::css_tokenizer::TokenizerInput;
use ak::character_types::is_ascii_digit;
use std::ops::Range;

const MAX_ESCAPE_DIGITS: usize = 6;

/// The code of the units past the end of the source.
const END: u32 = u32::MAX;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum Kind {
    EndOfFile,
    Whitespace,
    Comment,
    Ident,
    Function,
    AtKeyword,
    Hash,
    String,
    BadString,
    Url,
    BadUrl,
    Delim,
    Number,
    Percentage,
    Dimension,
    Cdo,
    Cdc,
    Colon,
    Semicolon,
    Comma,
    OpenSquare,
    CloseSquare,
    OpenParen,
    CloseParen,
    OpenCurly,
    CloseCurly,
}

impl Kind {
    #[inline]
    pub(crate) fn closer(self) -> Option<Kind> {
        match self {
            Kind::Function | Kind::OpenParen => Some(Kind::CloseParen),
            Kind::OpenSquare => Some(Kind::CloseSquare),
            Kind::OpenCurly => Some(Kind::CloseCurly),
            _ => None,
        }
    }
}

pub(crate) mod flag {
    /// Whitespace came before the token.
    pub(crate) const SPACE_BEFORE: u8 = 1;
    /// A comment came before the token.
    pub(crate) const COMMENT_BEFORE: u8 = 1 << 1;
    /// The text of the token has a U+005C REVERSE SOLIDUS (\), so its value is not its text as written.
    pub(crate) const ESCAPED: u8 = 1 << 2;
    /// A numeric token is written as an integer.
    pub(crate) const INTEGER: u8 = 1 << 3;
    /// A numeric token is written with a sign.
    pub(crate) const SIGNED: u8 = 1 << 4;
    /// A hash token's value is a valid identifier.
    pub(crate) const ID: u8 = 1 << 5;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Token {
    /// Where the token starts in the source, and where it ends.
    pub start: u32,
    pub end: u32,
    /// Where the unit of a dimension starts, or the contents of a URL.
    pub part: u32,
    pub kind: Kind,
    pub flags: u8,
}

const _: () = assert!(size_of::<Token>() == 16);

impl Token {
    pub(crate) fn has(self, flag: u8) -> bool {
        self.flags & flag != 0
    }

    /// Whether whitespace or a comment came before the token.
    pub(crate) fn follows_a_gap(self) -> bool {
        self.has(flag::SPACE_BEFORE | flag::COMMENT_BEFORE)
    }

    /// Where the name of the token is in the source: an ident as a whole, a function without its parenthesis, an
    /// at-keyword or a hash without its first character, and the unit of a dimension.
    pub(crate) fn name_range(self) -> (usize, usize) {
        let (start, end) = match self.kind {
            Kind::Function => (self.start, self.end - 1),
            Kind::AtKeyword | Kind::Hash => (self.start + 1, self.end),
            Kind::Dimension => (self.part, self.end),
            _ => (self.start, self.end),
        };
        (start as usize, end as usize)
    }

    /// Where the number of a numeric token is in the source.
    pub(crate) fn number_range(self) -> (usize, usize) {
        let end = match self.kind {
            Kind::Dimension => self.part,
            Kind::Percentage => self.end - 1,
            _ => self.end,
        };
        (self.start as usize, end as usize)
    }
}

// https://drafts.csswg.org/css-syntax-3/#whitespace
#[inline(always)]
fn is_whitespace(code: u32) -> bool {
    code == u32::from(b' ') || code == u32::from(b'\t') || code == u32::from(b'\n')
}

#[inline(always)]
fn hex_digit(code: u32) -> Option<u32> {
    let byte = u8::try_from(code).ok()?;
    char::from(byte).to_digit(16)
}

// https://drafts.csswg.org/css-syntax-3/#ident-start-code-point
#[inline(always)]
fn is_ident_start(code: u32) -> bool {
    if code >= 0x80 {
        return code != END;
    }
    matches!(code as u8, b'a'..=b'z' | b'A'..=b'Z' | b'_')
}

// https://drafts.csswg.org/css-syntax-3/#ident-code-point
#[inline(always)]
fn is_ident(code: u32) -> bool {
    is_ident_start(code) || is_ascii_digit(code) || code == u32::from(b'-')
}

// https://drafts.csswg.org/css-syntax-3/#non-printable-code-point
#[inline(always)]
fn is_non_printable(code: u32) -> bool {
    code <= 0x08 || code == 0x0B || (0x0E..=0x1F).contains(&code) || code == 0x7F
}

// https://drafts.csswg.org/css-syntax-3/#starts-with-a-valid-escape
#[inline(always)]
fn is_valid_escape(first: u32, second: u32) -> bool {
    first == u32::from(b'\\') && second != u32::from(b'\n')
}

// https://drafts.csswg.org/css-syntax-3/#would-start-an-identifier
#[inline(always)]
fn would_start_an_ident_sequence(first: u32, second: u32, third: u32) -> bool {
    if first == u32::from(b'-') {
        return is_ident_start(second) || second == u32::from(b'-') || is_valid_escape(second, third);
    }
    is_ident_start(first) || is_valid_escape(first, second)
}

#[inline]
fn is_quote(code: u32) -> bool {
    code == u32::from(b'"') || code == u32::from(b'\'')
}

#[inline]
fn is_sign(code: u32) -> bool {
    code == u32::from(b'+') || code == u32::from(b'-')
}

// https://drafts.csswg.org/css-syntax-3/#starts-with-a-number
#[inline(always)]
fn would_start_a_number(first: u32, second: u32, third: u32) -> bool {
    if is_sign(first) {
        return is_ascii_digit(second) || (second == u32::from(b'.') && is_ascii_digit(third));
    }
    if first == u32::from(b'.') {
        return is_ascii_digit(second);
    }
    is_ascii_digit(first)
}

pub(crate) struct Lexer<'a, U: Unit> {
    units: &'a [U],
    position: usize,
}

impl<'a, U: Unit> Lexer<'a, U> {
    /// A lexer of `units`, which are preprocessed text.
    pub(crate) fn new(units: &'a [U]) -> Self {
        // NB: Tokens hold 32-bit offsets. Nothing loads a style sheet of 4 GiB, so what is past that is not read.
        let units = &units[..units.len().min(u32::MAX as usize - 1)];
        Self { units, position: 0 }
    }

    pub(crate) fn units(&self) -> &'a [U] {
        self.units
    }

    /// Makes the lexer go on from `position`, which is where a token starts or ends.
    pub(crate) fn set_position(&mut self, position: usize) {
        self.position = position;
    }

    #[inline(always)]
    fn at(&self, index: usize) -> u32 {
        match self.units.get(index) {
            Some(unit) => unit.code(),
            None => END,
        }
    }

    #[inline]
    fn position_after<const N: usize>(&self, position: usize, pattern: &[u8; N]) -> Option<usize> {
        let units = self.units.get(position..)?.first_chunk::<N>()?;
        units
            .iter()
            .zip(pattern)
            .all(|(unit, &byte)| unit.code() == u32::from(byte))
            .then_some(position + N)
    }

    #[inline(always)]
    fn block(&self, index: usize) -> Option<super::block::Block> {
        Some(U::load(self.units.get(index..)?.first_chunk::<BLOCK>()?))
    }

    #[inline(always)]
    fn token(&mut self, kind: Kind, flags: u8, start: usize, end: usize) -> Token {
        self.token_with_part(kind, flags, start, end, 0)
    }

    #[inline(always)]
    fn token_with_part(&mut self, kind: Kind, flags: u8, start: usize, end: usize, part: usize) -> Token {
        self.position = end;
        Token {
            start: start as u32,
            end: end as u32,
            part: part as u32,
            kind,
            flags,
        }
    }

    #[inline(always)]
    pub(crate) fn gap_at(&self, start: usize) -> Option<(Kind, usize)> {
        let code = self.at(start);
        if is_whitespace(code) {
            let mut end = start + 1;
            while is_whitespace(self.at(end)) {
                end += 1;
            }
            return Some((Kind::Whitespace, end));
        }
        if code != u32::from(b'/') {
            return None;
        }
        let end = self.consume_comments(start);
        (end != start).then_some((Kind::Comment, end))
    }

    pub(crate) fn next_with_whitespace(&mut self) -> Token {
        let start = self.position;
        if let Some((kind, end)) = self.gap_at(start) {
            return self.token(kind, 0, start, end);
        }
        self.consume_token(start, 0)
    }

    pub(crate) fn next(&mut self) -> Token {
        let mut flags = 0;
        let mut start = self.position;
        while let Some((kind, end)) = self.gap_at(start) {
            flags |= if kind == Kind::Whitespace {
                flag::SPACE_BEFORE
            } else {
                flag::COMMENT_BEFORE
            };
            start = end;
        }
        self.consume_token(start, flags)
    }

    // https://drafts.csswg.org/css-syntax-3/#consume-token
    fn consume_token(&mut self, start: usize, mut flags: u8) -> Token {
        let code = self.at(start);
        let simple = |kind| (kind, start + 1);
        let (kind, end) = match u8::try_from(code) {
            Err(_) if code == END => (Kind::EndOfFile, start),
            Ok(b'"' | b'\'') => return self.string(flags, start, code),
            Ok(b'#') => {
                let (first, second, third) = (self.at(start + 1), self.at(start + 2), self.at(start + 3));
                // If the next input code point is an ident code point or the next two input code points are a valid
                // escape, then:
                if is_ident(first) || is_valid_escape(first, second) {
                    // 1. Create a <hash-token>.
                    // 2. If the next 3 input code points would start an ident sequence, set the <hash-token>’s type
                    // flag to "id".
                    if would_start_an_ident_sequence(first, second, third) {
                        flags |= flag::ID;
                    }
                    // 3. Consume an ident sequence, and set the <hash-token>’s value to the returned string.
                    let end = self.ident_sequence(start + 1, &mut flags);
                    // 4. Return the <hash-token>.
                    (Kind::Hash, end)
                } else {
                    // Otherwise, return a <delim-token> with its value set to the current input code point.
                    simple(Kind::Delim)
                }
            }
            Ok(b'(') => simple(Kind::OpenParen),
            Ok(b')') => simple(Kind::CloseParen),
            Ok(b'+' | b'.') => {
                if would_start_a_number(code, self.at(start + 1), self.at(start + 2)) {
                    return self.numeric(flags, start);
                }
                simple(Kind::Delim)
            }
            Ok(b',') => simple(Kind::Comma),
            Ok(b'-') => {
                let (second, third) = (self.at(start + 1), self.at(start + 2));
                if would_start_a_number(code, second, third) {
                    return self.numeric(flags, start);
                }
                if let Some(end) = self.position_after(start, b"-->") {
                    (Kind::Cdc, end)
                } else if would_start_an_ident_sequence(code, second, third) {
                    return self.ident_like(flags, start);
                } else {
                    simple(Kind::Delim)
                }
            }
            Ok(b'0'..=b'9') => return self.numeric(flags, start),
            Ok(b':') => simple(Kind::Colon),
            Ok(b';') => simple(Kind::Semicolon),
            Ok(b'<') => {
                if let Some(end) = self.position_after(start, b"<!--") {
                    (Kind::Cdo, end)
                } else {
                    simple(Kind::Delim)
                }
            }
            Ok(b'@') => {
                if would_start_an_ident_sequence(self.at(start + 1), self.at(start + 2), self.at(start + 3)) {
                    let end = self.ident_sequence(start + 1, &mut flags);
                    (Kind::AtKeyword, end)
                } else {
                    simple(Kind::Delim)
                }
            }
            Ok(b'[') => simple(Kind::OpenSquare),
            Ok(b'\\') => {
                if is_valid_escape(code, self.at(start + 1)) {
                    return self.ident_like(flags, start);
                }
                simple(Kind::Delim)
            }
            Ok(b']') => simple(Kind::CloseSquare),
            Ok(b'{') => simple(Kind::OpenCurly),
            Ok(b'}') => simple(Kind::CloseCurly),
            _ if is_ident_start(code) => return self.ident_like(flags, start),
            _ => simple(Kind::Delim),
        };
        self.token(kind, flags, start, end)
    }

    // https://drafts.csswg.org/css-syntax-3/#consume-comment
    fn consume_comments(&self, mut position: usize) -> usize {
        // If the next two input code point are U+002F SOLIDUS (/) followed by a U+002A ASTERISK (*), consume them
        // and all following code points up to and including the first U+002A ASTERISK (*) followed by a U+002F
        // SOLIDUS (/), or up to an EOF code point. Return to the start of this step.
        while let Some(contents) = self.position_after(position, b"/*") {
            position = contents;
            loop {
                while let Some(block) = self.block(position) {
                    let asterisks = eq_mask(block, b'*');
                    if asterisks != 0 {
                        position += asterisks.trailing_zeros() as usize;
                        break;
                    }
                    position += BLOCK;
                }
                if position == self.units.len() {
                    // If the preceding paragraph ended by consuming an EOF code point, this is a parse error.
                    return position;
                }
                if let Some(end) = self.position_after(position, b"*/") {
                    position = end;
                    break;
                }
                position += 1;
            }
        }
        // Return nothing.
        position
    }

    // https://drafts.csswg.org/css-syntax-3/#consume-escaped-code-point
    fn skip_escape(&self, mut position: usize) -> usize {
        let code = self.at(position);
        if code == END {
            return position;
        }
        position += 1;
        if hex_digit(code).is_none() {
            return position;
        }
        let mut digits = 1;
        while digits < MAX_ESCAPE_DIGITS && hex_digit(self.at(position)).is_some() {
            digits += 1;
            position += 1;
        }
        position + usize::from(is_whitespace(self.at(position)))
    }

    // https://drafts.csswg.org/css-syntax-3/#consume-name
    #[inline(always)]
    fn ident_sequence(&self, mut position: usize, flags: &mut u8) -> usize {
        loop {
            while let Some(block) = self.block(position) {
                let others = !ident_mask(block) & 0xFFFF;
                if others != 0 {
                    position += others.trailing_zeros() as usize;
                    break;
                }
                position += BLOCK;
            }
            let code = self.at(position);
            if is_ident(code) {
                position += 1;
            } else if is_valid_escape(code, self.at(position + 1)) {
                *flags |= flag::ESCAPED;
                position = self.skip_escape(position + 1);
            } else {
                return position;
            }
        }
    }

    // https://drafts.csswg.org/css-syntax-3/#consume-ident-like-token
    fn ident_like(&mut self, mut flags: u8, start: usize) -> Token {
        let end = self.ident_sequence(start, &mut flags);
        if self.at(end) != u32::from(b'(') {
            return self.token(Kind::Ident, flags, start, end);
        }
        if !self.is_url(start, end, flags) {
            return self.token(Kind::Function, flags, start, end + 1);
        }
        let mut position = end + 1;
        while is_whitespace(self.at(position)) && is_whitespace(self.at(position + 1)) {
            position += 1;
        }
        let (first, second) = (self.at(position), self.at(position + 1));
        if is_quote(first) || (is_whitespace(first) && is_quote(second)) {
            return self.token(Kind::Function, flags, start, end + 1);
        }
        self.url(flags, start, end + 1)
    }

    fn is_url(&self, start: usize, end: usize, flags: u8) -> bool {
        let mut name = smallvec::SmallVec::<[u16; 3]>::new();
        let units = &self.units[start..end];
        let view = if flags & flag::ESCAPED != 0 {
            unescape(units, Escapes::Name, &mut name);
            ak::Utf16View::Utf16(&name)
        } else {
            match U::input(units) {
                TokenizerInput::Latin1(units) => ak::Utf16View::Latin1(units),
                TokenizerInput::Utf16(units) => ak::Utf16View::Utf16(units),
            }
        };
        view.eq_ignore_ascii_case("url")
    }

    // https://drafts.csswg.org/css-syntax-3/#consume-url-token
    fn url(&mut self, mut flags: u8, start: usize, mut position: usize) -> Token {
        // 1. Initially create a <url-token> with its value set to the empty string.
        // 2. Consume as much whitespace as possible.
        while is_whitespace(self.at(position)) {
            position += 1;
        }
        let contents = position;
        // 3. Repeatedly consume the next input code point from the stream:
        loop {
            let code = self.at(position);
            if code == u32::from(b')') {
                // Return the <url-token>.
                position += 1;
                break;
            }
            if code == END {
                // This is a parse error. Return the <url-token>.
                break;
            }
            if is_whitespace(code) {
                // Consume as much whitespace as possible. If the next input code point is U+0029 RIGHT PARENTHESIS ())
                // or EOF, consume it and return the <url-token> (if EOF was encountered, this is a parse error);
                // otherwise, consume the remnants of a bad url, create a <bad-url-token>, and return it.
                while is_whitespace(self.at(position)) {
                    position += 1;
                }
                let next = self.at(position);
                if next == u32::from(b')') {
                    position += 1;
                } else if next != END {
                    return self.bad_url(flags, start, position);
                }
                break;
            }
            if is_quote(code) || code == u32::from(b'(') || is_non_printable(code) {
                // This is a parse error. Consume the remnants of a bad url, create a <bad-url-token>, and return it.
                return self.bad_url(flags, start, position + 1);
            }
            if code == u32::from(b'\\') {
                position += 1;
                // If the stream starts with a valid escape, consume an escaped code point and append the returned code
                // point to the <url-token>’s value.
                if is_valid_escape(code, self.at(position)) {
                    flags |= flag::ESCAPED;
                    position = self.skip_escape(position);
                    continue;
                }
                // Otherwise, this is a parse error. Consume the remnants of a bad url, create a <bad-url-token>, and
                // return it.
                return self.bad_url(flags, start, position);
            }
            // Append the current input code point to the <url-token>’s value.
            position += 1;
        }
        self.token_with_part(Kind::Url, flags, start, position, contents)
    }

    // https://drafts.csswg.org/css-syntax-3/#consume-remnants-of-bad-url
    fn bad_url(&mut self, flags: u8, start: usize, mut position: usize) -> Token {
        loop {
            let code = self.at(position);
            if code == END {
                break;
            }
            position += 1;
            if code == u32::from(b')') {
                break;
            }
            if is_valid_escape(code, self.at(position)) {
                position = self.skip_escape(position);
            }
        }
        self.token(Kind::BadUrl, flags, start, position)
    }

    // https://drafts.csswg.org/css-syntax-3/#consume-numeric-token
    fn numeric(&mut self, mut flags: u8, start: usize) -> Token {
        // Consume a number and let number be the result.
        let position = self.consume_number(start, &mut flags);

        // If the next 3 input code points would start an ident sequence, then:
        let (first, second, third) = (self.at(position), self.at(position + 1), self.at(position + 2));
        if would_start_an_ident_sequence(first, second, third) {
            // 1. Create a <dimension-token> with the same value, type flag, and sign character as number, and a unit
            // set initially to the empty string.
            // 2. Consume an ident sequence. Set the <dimension-token>’s unit to the returned value.
            let end = self.ident_sequence(position, &mut flags);
            // 3. Return the <dimension-token>.
            return self.token_with_part(Kind::Dimension, flags, start, end, position);
        }
        // Otherwise, if the next input code point is U+0025 PERCENTAGE SIGN (%), consume it. Create a
        // <percentage-token> with the same value and sign character as number, and return it.
        if first == u32::from(b'%') {
            return self.token(Kind::Percentage, flags, start, position + 1);
        }
        // Otherwise, create a <number-token> with the same value, type flag, and sign character as number, and return
        // it.
        self.token(Kind::Number, flags, start, position)
    }

    // https://drafts.csswg.org/css-syntax-3/#consume-number
    fn consume_number(&self, mut position: usize, flags: &mut u8) -> usize {
        // 1. Let type be the string "integer". Let number part and exponent part be the empty string.
        *flags |= flag::INTEGER;
        // 2. If the next input code point is U+002B PLUS SIGN (+) or U+002D HYPHEN-MINUS (-), consume it. Append it to
        // number part and set sign character to it.
        if is_sign(self.at(position)) {
            *flags |= flag::SIGNED;
            position += 1;
        }
        // 3. While the next input code point is a digit, consume it and append it to number part.
        while is_ascii_digit(self.at(position)) {
            position += 1;
        }
        // 4. If the next 2 input code points are U+002E FULL STOP (.) followed by a digit, then:
        if self.at(position) == u32::from(b'.') && is_ascii_digit(self.at(position + 1)) {
            // 1. Consume the next input code point and append it to number part.
            position += 1;
            // 2. While the next input code point is a digit, consume it and append it to number part.
            while is_ascii_digit(self.at(position)) {
                position += 1;
            }
            // 3. Set type to "number".
            *flags &= !flag::INTEGER;
        }
        // 5. If the next 2 or 3 input code points are U+0045 LATIN CAPITAL LETTER E (E) or U+0065 LATIN SMALL LETTER E
        // (e), optionally followed by U+002D HYPHEN-MINUS (-) or U+002B PLUS SIGN (+), followed by a digit, then:
        let code = self.at(position);
        if code == u32::from(b'E') || code == u32::from(b'e') {
            let has_sign = is_sign(self.at(position + 1));
            if is_ascii_digit(self.at(position + 1 + usize::from(has_sign))) {
                // 1. Consume the next input code point.
                position += 1;
                // 2. If the next input code point is "+" or "-", consume it and append it to exponent part.
                if has_sign {
                    position += 1;
                }
                // 3. While the next input code point is a digit, consume it and append it to exponent part.
                while is_ascii_digit(self.at(position)) {
                    position += 1;
                }
                // 4. Set type to "number".
                *flags &= !flag::INTEGER;
            }
        }
        // 6. Let value be the result of interpreting number part as a base-10 number.
        // If exponent part is non-empty, interpret it as a base-10 integer, then raise 10 to the power of the result,
        // multiply it by value, and set value to that result.
        // NB: number_of() reads the value from this range on demand.
        // 7. Return value, type, and sign character.
        position
    }

    // https://drafts.csswg.org/css-syntax-3/#consume-string-token
    fn string(&mut self, mut flags: u8, start: usize, quote: u32) -> Token {
        // Initially create a <string-token> with its value set to the empty string.
        let mut position = start + 1;
        // Repeatedly consume the next input code point from the stream:
        loop {
            while let Some(block) = self.block(position) {
                let stops = eq_mask(block, quote as u8) | eq_mask(block, b'\\') | eq_mask(block, b'\n');
                if stops != 0 {
                    position += stops.trailing_zeros() as usize;
                    break;
                }
                position += BLOCK;
            }
            let code = self.at(position);
            if code == quote {
                // Return the <string-token>.
                return self.token(Kind::String, flags, start, position + 1);
            }
            if code == END {
                // This is a parse error. Return the <string-token>.
                return self.token(Kind::String, flags, start, position);
            }
            if code == u32::from(b'\n') {
                // This is a parse error. Reconsume the current input code point, create a <bad-string-token>, and
                // return it.
                return self.token(Kind::BadString, flags, start, position);
            }
            if code == u32::from(b'\\') {
                flags |= flag::ESCAPED;
                position += 1;
                let next = self.at(position);
                // If the next input code point is EOF, do nothing.
                if next == END {
                    continue;
                }
                // Otherwise, if the next input code point is a newline, consume it.
                if next == u32::from(b'\n') {
                    position += 1;
                    continue;
                }
                // Otherwise, (the stream starts with a valid escape) consume an escaped code point and append the
                // returned code point to the <string-token>’s value.
                position = self.skip_escape(position);
                continue;
            }
            // Append the current input code point to the <string-token>’s value.
            position += 1;
        }
    }
}

/// What the text of an escape is part of, which says where the text ends and what an escape at its end means.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Escapes {
    /// An ident sequence, which is all of the text.
    Name,
    /// A string, which ends at the first quote like this one that is not escaped.
    String(u32),
    /// The contents of a URL, which end at the first whitespace or parenthesis that is not escaped.
    Url,
}

/// What takes the code units that a text means.
pub(crate) trait UnitSink {
    fn push(&mut self, unit: u16);
}

impl UnitSink for Vec<u16> {
    #[inline]
    fn push(&mut self, unit: u16) {
        Vec::push(self, unit);
    }
}

impl<const N: usize> UnitSink for smallvec::SmallVec<[u16; N]>
where
    [u16; N]: smallvec::Array<Item = u16>,
{
    #[inline]
    fn push(&mut self, unit: u16) {
        smallvec::SmallVec::push(self, unit);
    }
}

/// Appends what `units` mean to `output`, which is not the units themselves where they have escapes.
pub(crate) fn unescape<U: Unit>(units: &[U], escapes: Escapes, output: &mut impl UnitSink) {
    let at = |index: usize| units.get(index).map_or(END, |unit| unit.code());
    let mut position = 0;
    loop {
        let code = at(position);
        if code == END {
            return;
        }
        match escapes {
            Escapes::String(quote) if code == quote => return,
            Escapes::Url if is_whitespace(code) || code == u32::from(b')') => return,
            _ => {}
        }
        position += 1;
        if code != u32::from(b'\\') {
            output.push(code as u16);
            continue;
        }
        // https://drafts.csswg.org/css-syntax-3/#consume-escaped-code-point
        let escaped = at(position);
        let is_string = matches!(escapes, Escapes::String(_));
        if escaped == END {
            if !is_string {
                output.push(char::REPLACEMENT_CHARACTER as u16);
            }
            return;
        }
        position += 1;
        if is_string && escaped == u32::from(b'\n') {
            continue;
        }
        let Some(mut value) = hex_digit(escaped) else {
            output.push(escaped as u16);
            continue;
        };
        for _ in 1..MAX_ESCAPE_DIGITS {
            let Some(digit) = hex_digit(at(position)) else { break };
            value = value * 16 + digit;
            position += 1;
        }
        position += usize::from(is_whitespace(at(position)));
        let character = char::from_u32(value)
            .filter(|&c| c != '\0')
            .unwrap_or(char::REPLACEMENT_CHARACTER);
        for &unit in character.encode_utf16(&mut [0; 2]).iter() {
            output.push(unit);
        }
    }
}

/// The text of a token, which is either the source as it is or what its escapes mean.
pub(crate) enum Text<'a> {
    Source(TokenizerInput<'a>),
    Unescaped(Vec<u16>),
}

#[cfg(test)]
impl Text<'_> {
    pub(crate) fn input(&self) -> TokenizerInput<'_> {
        match self {
            Self::Source(input) => *input,
            Self::Unescaped(units) => TokenizerInput::Utf16(units),
        }
    }
}

/// The name of `token`: see [`Token::name_range`].
pub(crate) fn name_of<U: Unit>(units: &[U], token: Token) -> Text<'_> {
    let (start, end) = token.name_range();
    let units = &units[start..end];
    if !token.has(flag::ESCAPED) {
        return Text::Source(U::input(units));
    }
    let mut output = Vec::with_capacity(units.len());
    unescape(units, Escapes::Name, &mut output);
    Text::Unescaped(output)
}

/// Where the value of `token`, which is a string, is in `units`, and the escapes to remove from it, if it has any.
pub(crate) fn string_range<U: Unit>(units: &[U], token: Token) -> (Range<usize>, Option<Escapes>) {
    debug_assert_eq!(token.kind, Kind::String);
    let (start, end) = (token.start as usize, token.end as usize);
    if token.has(flag::ESCAPED) {
        return (start + 1..end, Some(Escapes::String(units[start].code())));
    }
    // NB: Without escapes, the string is closed if it ends in its quote, which is then not the quote it opens with.
    let closed = end - start >= 2 && units[end - 1] == units[start];
    (start + 1..end - usize::from(closed), None)
}

/// The value of `token`, which is a string.
pub(crate) fn string_of<U: Unit>(units: &[U], token: Token) -> Text<'_> {
    let (range, escapes) = string_range(units, token);
    let units = &units[range];
    let Some(escapes) = escapes else {
        return Text::Source(U::input(units));
    };
    let mut output = Vec::with_capacity(units.len());
    unescape(units, escapes, &mut output);
    Text::Unescaped(output)
}

/// The value of `token`, which is a URL.
pub(crate) fn url_of<U: Unit>(units: &[U], token: Token) -> Text<'_> {
    debug_assert_eq!(token.kind, Kind::Url);
    let (start, mut end) = (token.part as usize, token.end as usize);
    if !token.has(flag::ESCAPED) {
        end -= usize::from(end > start && units[end - 1].code() == u32::from(b')'));
        while end > start && is_whitespace(units[end - 1].code()) {
            end -= 1;
        }
        return Text::Source(U::input(&units[start..end]));
    }
    let mut output = Vec::with_capacity(end - start);
    unescape(&units[start..end], Escapes::Url, &mut output);
    Text::Unescaped(output)
}

// https://drafts.csswg.org/css-syntax-3/#convert-string-to-number
pub(crate) fn number_of<U: Unit>(units: &[U]) -> f64 {
    // OPTIMIZATION: A number of at most 15 digits and no exponent is the quotient of two integers that a double holds
    //               exactly, and that quotient is the double nearest to the number.
    const POWERS_OF_TEN: [f64; 16] = [
        1e0, 1e1, 1e2, 1e3, 1e4, 1e5, 1e6, 1e7, 1e8, 1e9, 1e10, 1e11, 1e12, 1e13, 1e14, 1e15,
    ];
    let (negative, digits) = match units {
        [first, rest @ ..] if is_sign(first.code()) => (first.code() == u32::from(b'-'), rest),
        _ => (false, units),
    };
    if digits.len() <= POWERS_OF_TEN.len() {
        let mut mantissa = 0u64;
        let mut digit_count = 0;
        let mut fraction_digits = None;
        let mut is_simple = true;
        for unit in digits {
            let code = unit.code();
            if is_ascii_digit(code) {
                mantissa = mantissa * 10 + u64::from(code - u32::from(b'0'));
                digit_count += 1;
                if let Some(fraction_digits) = &mut fraction_digits {
                    *fraction_digits += 1;
                }
            } else if code == u32::from(b'.') && fraction_digits.is_none() {
                fraction_digits = Some(0);
            } else {
                is_simple = false;
                break;
            }
        }
        if is_simple && digit_count < POWERS_OF_TEN.len() {
            let value = mantissa as f64 / POWERS_OF_TEN[fraction_digits.unwrap_or(0)];
            return if negative { -value } else { value };
        }
    }

    let text: String = units.iter().map(|unit| unit.code() as u8 as char).collect();
    text.parse::<f64>()
        .expect("the lexer validated the number")
        .clamp(f64::from(f32::MIN), f64::from(f32::MAX))
}

#[cfg(test)]
mod tests {
    use super::{Kind, Lexer, Text, flag, name_of, number_of};
    use crate::css::css_tokenizer::{ParserTokenKind, TokenizerInput, tokenize_for_parser};
    use crate::css::parser::block::Unit;

    fn text(text: Text<'_>) -> Vec<u16> {
        let mut units = Vec::new();
        text.input().append_to(&mut units);
        units
    }

    /// Checks that the lexer finds the tokens in `units` that the tokenizer it replaces finds: the same kinds and
    /// values, the same source for each, and whitespace or a comment in the same places.
    #[test]
    fn ascii_punctuation_only_matches_whole_code_units() {
        // NB: The low bytes of these code units are a semicolon, a double quote and a closing parenthesis.
        let units: Vec<u16> = "\u{13b} \"\u{122}\" url(\u{129})".encode_utf16().collect();
        let mut lexer = Lexer::new(&units);
        for (kind, end) in [
            (Kind::Ident, 1),
            (Kind::String, 5),
            (Kind::Url, 12),
            (Kind::EndOfFile, 12),
        ] {
            let token = lexer.next();
            assert_eq!((token.kind, token.end), (kind, end));
        }
    }

    #[test]
    fn token_ranges_and_flags() {
        fn check_tokens<U: Unit>(units: &[U]) {
            let mut lexer = Lexer::new(units);
            for (kind, range, flags) in [
                (Kind::Ident, 0..6, flag::ESCAPED),
                (Kind::Comment, 6..14, 0),
                (Kind::Whitespace, 14..16, 0),
                (Kind::Url, 16..22, 0),
                (Kind::Dimension, 22..26, flag::INTEGER | flag::SIGNED),
                (Kind::Comment, 26..30, 0),
                (Kind::EndOfFile, 30..30, 0),
            ] {
                let token = lexer.next_with_whitespace();
                assert_eq!((token.kind, token.start..token.end, token.flags), (kind, range, flags));
            }
        }
        let source = r"\66 oo/**//**/  URL(x)-2px/*ab";
        check_tokens(source.as_bytes());
        check_tokens(&source.encode_utf16().collect::<Vec<_>>());
    }

    fn check_against_the_tokenizer<U: Unit>(units: &[U]) -> Result<usize, String> {
        let expected = tokenize_for_parser(U::input(units));
        let mut expected = expected.iter().peekable();
        let mut lexer = Lexer::new(units);
        let mut count = 0;
        loop {
            let token = lexer.next();
            let mut expected_gap = false;
            while expected
                .peek()
                .is_some_and(|token| token.kind == ParserTokenKind::Whitespace)
            {
                expected_gap = true;
                expected.next();
            }
            let at = || {
                let start = token.start as usize;
                let end = (start + 60).min(units.len());
                let around: String = units[start..end]
                    .iter()
                    .map(|unit| char::from_u32(unit.code()).unwrap_or('?'))
                    .collect();
                format!("at {start}: {around:?}")
            };
            if token.follows_a_gap() != expected_gap {
                return Err(format!("a gap is {} {}", token.follows_a_gap(), at()));
            }
            let Some(expected) = expected.next() else {
                return if token.kind == Kind::EndOfFile {
                    Ok(count)
                } else {
                    Err(format!("{token:?} is past the last token {}", at()))
                };
            };
            let kind = ParserTokenKind::from_lexer(units, token);
            if kind != expected.kind {
                return Err(format!("{kind:?} is not {:?} {}", expected.kind, at()));
            }
            let source: Vec<u16> = expected.source.iter().collect();
            let own_source = text(Text::Source(U::input(&units[token.start as usize..token.end as usize])));
            // NB: The tokenizer in `css_tokenizer` puts the whitespace it skips after `url(` in a function token,
            //     where one space before a quote is left over. Here all of that whitespace is the gap before the
            //     string.
            let is_same_source = if token.kind == Kind::Function {
                source.starts_with(&own_source) && source[own_source.len()..].iter().all(|&unit| unit == 0x20)
            } else {
                source == own_source
            };
            if !is_same_source {
                return Err(format!("the source of {kind:?} is not that of the old token {}", at()));
            }
            count += 1;
        }
    }

    #[track_caller]
    fn check(source: &str) {
        if source.is_ascii() {
            check_against_the_tokenizer(source.as_bytes()).unwrap_or_else(|error| panic!("{source:?}: {error}"));
            // NB: Text right before the end of the source takes the paths that read no block.
            let padded = format!("{source}{}", " ".repeat(40));
            check_against_the_tokenizer(padded.as_bytes()).unwrap_or_else(|error| panic!("{padded:?}: {error}"));
        }
        let wide: Vec<u16> = source.encode_utf16().collect();
        check_against_the_tokenizer(&wide).unwrap_or_else(|error| panic!("{source:?} as UTF-16: {error}"));
    }

    #[test]
    fn finds_the_tokens_of_the_old_tokenizer() {
        for source in [
            "",
            " ",
            "a",
            "a{color:red}",
            ".class-name > #id::before { margin: -1.5em +2px 3% .5e3 1e-2 1E+2px 12e 12ex -0 +.5 }",
            "@media (min-width: 100px) and (max-width:200PX){a,b{c:d!important}}",
            "a /* comment */ b/**/c /* a */ /* b */ d/* unterminated */",
            "<!-- a --> -- -a --a -1 - -- -\\a --> <! <!-",
            "'string' \"string\" 'a\\'b' \"a\\\"b\" 'a\\\nb' 'a\\62 c' 'bad\nstring' \"unterminated",
            "'unterminated \\",
            "'\\",
            "\"",
            "url(a) url( a ) url(a b) url(a\\ b) url('a') url( 'a' ) url(  \"a\"  ) URL(a) u\\72l(a) url(a\\) url(a(b)",
            "url(a\"b) c url(a\nb) d url(\\\n) e url(a\\29 b) url(",
            "url(   ",
            "url(a   ",
            "url(a\\",
            "url(\u{1}) x",
            "url(a) url()",
            "func(a, b) calc(1px + 2px) rgb(0 0 0 / 50%) var(--x, ) translate(-10px,20px)",
            "#fff #-a #--a #1a #-1 #\\31 a # #_ #é",
            "\\66 oo \\000066oo \\0 \\110000 \\d800 \\a\\b \\",
            "a\\",
            "é ü\u{10000}x 日本語{}",
            "--custom-property: value; -webkit-thing: 1; _a -_ -",
            "1 12 1.5 1. .5 1.5.5 1e3 1e 1e+ 1e+3 1e-3 1e3e3 1x 1\\78 1-2 1--2 1- 1%% 1e3% 1.e3 +1 -1 +a 1_a",
            "123456789012345678901234567890 0.1234567890123456789 1e400 -1e400 0.000001 100000000000000000000px",
            "0.1 0.2 0.3 1.1 2.675 1234.5678 99999.99999 0.30000000000000004 3.141592653589793",
            "[a=b] [a~='b' i] a|b *|* a||b a:not(.b):nth-child(2n+1) a:nth-child(-n+3) a:nth-child(2n-1)",
            "$ % & * + , . / : ; < = > ? @ ^ ` | ~ ! @a @-a @--a @-1 @\\61",
            "a{b:c}/*",
            "a{b:c}/",
            "/***/a/****/b/* * / */c",
            "a\tb\nc\n\n\t d",
            "very-long-identifier-that-goes-past-one-block-of-code-units{another-long-property-name:another-long-value}",
            "'a string that is longer than one block of code units' 'and one with an \\'escape\\' after the first block'",
            "/* a comment that is longer than one block of code units */a/* and * one ** with * asterisks ***/b",
        ] {
            check(source);
        }
    }

    #[test]
    fn keeps_runs_of_comments_and_whitespace_separate() {
        let input = b"a /**/ /**//**/b/* unfinished";
        let mut lexer = Lexer::new(input);
        for (kind, source) in [
            (Kind::Ident, "a"),
            (Kind::Whitespace, " "),
            (Kind::Comment, "/**/"),
            (Kind::Whitespace, " "),
            (Kind::Comment, "/**//**/"),
            (Kind::Ident, "b"),
            (Kind::Comment, "/* unfinished"),
            (Kind::EndOfFile, ""),
        ] {
            let token = lexer.next_with_whitespace();
            assert_eq!(token.kind, kind);
            assert_eq!(&input[token.start as usize..token.end as usize], source.as_bytes());
        }
    }

    #[test]
    fn an_unterminated_comment_goes_on_to_the_end_of_the_source() {
        for source in ["a/**", "a/* *", "a/* b", "a/*"] {
            let mut lexer = Lexer::new(source.as_bytes());
            assert_eq!(lexer.next().kind, Kind::Ident);
            let end = lexer.next();
            assert_eq!(end.kind, Kind::EndOfFile, "{source}");
            assert!(end.has(flag::COMMENT_BEFORE));
            assert_eq!(end.start as usize, source.len());
        }
    }

    #[test]
    fn converts_numbers_like_the_standard_library() {
        for number in [
            "0",
            "1",
            "007",
            "1.5",
            "0.1",
            "123456789.123456",
            "999999999999999",
            ".5",
            "5.0",
            "+1.25",
        ] {
            let expected: f64 = number.parse().unwrap();
            assert_eq!(number_of(number.as_bytes()).to_bits(), expected.to_bits(), "{number}");
            let negative = format!("-{}", number.trim_start_matches('+'));
            let expected: f64 = negative.parse().unwrap();
            assert_eq!(
                number_of(negative.as_bytes()).to_bits(),
                expected.to_bits(),
                "{negative}"
            );
        }
    }

    #[test]
    fn input_type_of_text_is_the_source_width() {
        let token = Lexer::new(b"abc".as_slice()).next();
        assert!(matches!(
            name_of(b"abc".as_slice(), token),
            Text::Source(TokenizerInput::Latin1(b"abc"))
        ));
    }
}
