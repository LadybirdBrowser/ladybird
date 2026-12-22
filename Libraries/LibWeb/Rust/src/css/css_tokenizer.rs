/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use ak::Utf16FlyString;
use ak::unicode_utils::{
    code_point_at, code_point_to_utf16, code_unit_length_for_code_point, is_utf16_high_surrogate,
    is_utf16_low_surrogate,
};
use libwebcommon_rust::infra::character_types::is_ascii_whitespace;
use smallvec::SmallVec;
use std::borrow::Cow;
use std::ffi::c_void;
use std::ops::Range;
#[cfg(test)]
use std::ptr;
use std::sync::Arc;

use crate::css::parser::block::Unit;
use crate::css::parser::lexer::{
    Kind, Lexer, Text, Token, flag, is_ident, is_ident_start, name_of, number_of, string_of, url_of,
};
use crate::css::serialize::trim_ascii_whitespace_start;

const REPLACEMENT_CHARACTER: u32 = char::REPLACEMENT_CHARACTER as u32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C)]
#[expect(clippy::upper_case_acronyms, reason = "C++ names the tokens CDO and CDC")]
pub enum CssTokenType {
    EndOfFile,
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
    Whitespace,
    CDO,
    CDC,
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C)]
pub enum CssNumberType {
    Number,
    IntegerWithExplicitSign,
    Integer,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C)]
pub struct CssSyntaxToken {
    pub token_type: CssTokenType,
    pub start_line: usize,
    pub start_column: usize,
    pub end_line: usize,
    pub end_column: usize,
}

/// # Safety
/// - `input` and `input_len` must point to a valid string
/// - `ctx` must be a valid pointer to a CallbackContext
/// - Parameters provided to `callback` must be valid pointers
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_css_tokenize_for_syntax_highlighting(
    ascii_input: *const u8,
    utf16_input: *const u16,
    input_len: usize,
    ctx: *mut c_void,
    callback: unsafe extern "C" fn(ctx: *mut c_void, token: *const CssSyntaxToken),
) {
    let Some(input) = (unsafe { TokenizerInput::from_raw_parts(ascii_input, utf16_input, input_len) }) else {
        return;
    };
    let emit = |token: CssSyntaxToken| unsafe { callback(ctx, &raw const token) };
    match filter_code_points(input).as_input() {
        TokenizerInput::Latin1(units) => highlight(units, emit),
        TokenizerInput::Utf16(units) => highlight(units, emit),
    }
}

fn highlight<U: Unit>(units: &[U], mut emit: impl FnMut(CssSyntaxToken)) {
    for (token, range) in positioned_tokens(units) {
        let token_type = match token.kind {
            Kind::EndOfFile => CssTokenType::EndOfFile,
            Kind::Ident => CssTokenType::Ident,
            Kind::Function => CssTokenType::Function,
            Kind::AtKeyword => CssTokenType::AtKeyword,
            Kind::Hash => CssTokenType::Hash,
            Kind::String => CssTokenType::String,
            Kind::BadString => CssTokenType::BadString,
            Kind::Url => CssTokenType::Url,
            Kind::BadUrl => CssTokenType::BadUrl,
            Kind::Delim => CssTokenType::Delim,
            Kind::Number => CssTokenType::Number,
            Kind::Percentage => CssTokenType::Percentage,
            Kind::Dimension => CssTokenType::Dimension,
            Kind::Whitespace | Kind::Comment => CssTokenType::Whitespace,
            Kind::Cdo => CssTokenType::CDO,
            Kind::Cdc => CssTokenType::CDC,
            Kind::Colon => CssTokenType::Colon,
            Kind::Semicolon => CssTokenType::Semicolon,
            Kind::Comma => CssTokenType::Comma,
            Kind::OpenSquare => CssTokenType::OpenSquare,
            Kind::CloseSquare => CssTokenType::CloseSquare,
            Kind::OpenParen => CssTokenType::OpenParen,
            Kind::CloseParen => CssTokenType::CloseParen,
            Kind::OpenCurly => CssTokenType::OpenCurly,
            Kind::CloseCurly => CssTokenType::CloseCurly,
        };
        emit(CssSyntaxToken {
            token_type,
            start_line: range.start.line as usize,
            start_column: range.start.column as usize,
            end_line: range.end.line as usize,
            end_column: range.end.column as usize,
        });
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct SourcePosition {
    pub line: u32,
    pub column: u32,
}

/// Finds the line and column of places in a source that it is asked for in order.
#[derive(Default)]
pub(crate) struct LineCursor {
    offset: usize,
    line: usize,
    column: usize,
}

impl LineCursor {
    pub(crate) fn position<U: Unit>(&mut self, units: &[U], offset: usize) -> SourcePosition {
        if offset < self.offset {
            *self = Self::default();
        }
        // NB: The places are near each other, so this reads the units between them once.
        let units = &units[self.offset..offset];
        let mut lines = 0;
        let mut line_start = 0;
        // NB: The source has no lone surrogate, so each low surrogate is the second unit of a code point.
        let mut low_surrogates = 0;
        for (index, unit) in units.iter().enumerate() {
            let code = unit.code();
            if code == u32::from(b'\n') {
                lines += 1;
                line_start = index + 1;
                low_surrogates = 0;
            } else if U::WIDE && is_utf16_low_surrogate(code as u16) {
                low_surrogates += 1;
            }
        }
        if lines != 0 {
            self.line += lines;
            self.column = 0;
        }
        self.column += units.len() - line_start - low_surrogates;
        self.offset = offset;
        SourcePosition {
            // NB: A position past what 32 bits hold is at the last one, as no sheet is that long.
            line: u32::try_from(self.line).unwrap_or(u32::MAX),
            column: u32::try_from(self.column).unwrap_or(u32::MAX),
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum TokenizerInput<'a> {
    Latin1(&'a [u8]),
    Utf16(&'a [u16]),
}

impl PartialEq for TokenizerInput<'_> {
    fn eq(&self, other: &Self) -> bool {
        match (*self, *other) {
            (TokenizerInput::Latin1(first), TokenizerInput::Latin1(second)) => first == second,
            (TokenizerInput::Utf16(first), TokenizerInput::Utf16(second)) => first == second,
            // NB: Text up to U+00FF may be kept as bytes or as UTF-16, whichever it arrived as.
            (TokenizerInput::Latin1(bytes), TokenizerInput::Utf16(units))
            | (TokenizerInput::Utf16(units), TokenizerInput::Latin1(bytes)) => {
                bytes.iter().copied().map(u16::from).eq(units.iter().copied())
            }
        }
    }
}

impl Eq for TokenizerInput<'_> {}

impl std::hash::Hash for TokenizerInput<'_> {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        // Equal inputs must make the same calls to the hasher, regardless of their storage width.
        // Widen Latin-1 in chunks so neither encoding needs an allocation or a write per character.
        const CHUNK: usize = 64;
        self.len().hash(state);
        match self {
            Self::Latin1(units) => {
                let mut widened = [0u16; CHUNK];
                for chunk in units.chunks(CHUNK) {
                    for (unit, destination) in chunk.iter().zip(widened.iter_mut()) {
                        *destination = u16::from(*unit);
                    }
                    u16::hash_slice(&widened[..chunk.len()], state);
                }
            }
            Self::Utf16(units) => {
                for chunk in units.chunks(CHUNK) {
                    u16::hash_slice(chunk, state);
                }
            }
        }
    }
}

impl Default for TokenizerInput<'_> {
    fn default() -> Self {
        Self::Latin1(&[])
    }
}

impl TokenizerInput<'_> {
    /// # Safety
    /// Exactly one non-empty input pointer must identify `length` readable units.
    pub(crate) unsafe fn from_raw_parts(latin1: *const u8, utf16: *const u16, length: usize) -> Option<Self> {
        if length == 0 {
            return Some(Self::Latin1(&[]));
        }
        match (latin1.is_null(), utf16.is_null()) {
            (false, true) => Some(Self::Latin1(unsafe { ak::slice_from_raw_parts(latin1, length) })),
            (true, false) => Some(Self::Utf16(unsafe { ak::slice_from_raw_parts(utf16, length) })),
            _ => None,
        }
    }

    pub(crate) fn len(self) -> usize {
        match self {
            Self::Latin1(units) => units.len(),
            Self::Utf16(units) => units.len(),
        }
    }

    pub(crate) fn is_empty(self) -> bool {
        self.len() == 0
    }

    pub(crate) fn code_unit_at(self, index: usize) -> u16 {
        match self {
            Self::Latin1(units) => u16::from(units[index]),
            Self::Utf16(units) => units[index],
        }
    }

    pub(crate) fn slice(self, range: Range<usize>) -> Self {
        match self {
            Self::Latin1(units) => Self::Latin1(&units[range]),
            Self::Utf16(units) => Self::Utf16(&units[range]),
        }
    }

    /// A short, unescaped ASCII identifier that takes up the whole input, as in a keyword value.
    /// Leave leading hyphens, escapes and any input that needs filtering to the full tokenizer.
    pub(crate) fn short_identifier(self) -> Option<ParserString> {
        let mut name = SmallVec::new();
        if self.is_empty() || self.len() > name.inline_size() || !is_ident_start(self.code_unit_at(0).into()) {
            return None;
        }
        for index in 0..self.len() {
            let unit = self.code_unit_at(index);
            if unit > 0x7f || !is_ident(unit.into()) {
                return None;
            }
            name.push(unit);
        }
        Some(ParserString::Inline(name))
    }

    pub(crate) fn append_to(self, output: &mut Vec<u16>) {
        match self {
            Self::Latin1(units) => output.extend(units.iter().copied().map(u16::from)),
            Self::Utf16(units) => output.extend_from_slice(units),
        }
    }
}

pub(crate) enum FilteredTokenizerInput<'a> {
    Borrowed(TokenizerInput<'a>),
    Owned(Vec<u16>),
}

impl FilteredTokenizerInput<'_> {
    pub(crate) fn as_input(&self) -> TokenizerInput<'_> {
        match self {
            Self::Borrowed(input) => *input,
            Self::Owned(units) => TokenizerInput::Utf16(units),
        }
    }
}

// https://drafts.csswg.org/css-syntax-3/#input-preprocessing
pub(crate) fn filter_code_points(input: TokenizerInput<'_>) -> FilteredTokenizerInput<'_> {
    let needs_filtering = match input {
        TokenizerInput::Latin1(units) => units.iter().any(|unit| matches!(unit, b'\r' | b'\x0c' | b'\0')),
        TokenizerInput::Utf16(units) => {
            let mut index = 0;
            let mut needs_filtering = false;
            while index < units.len() {
                let unit = units[index];
                if matches!(unit, 0 | 0x0c | 0x0d) {
                    needs_filtering = true;
                    break;
                }
                if is_utf16_high_surrogate(unit) && units.get(index + 1).copied().is_some_and(is_utf16_low_surrogate) {
                    index += 2;
                    continue;
                }
                if ak::character_types::is_unicode_surrogate(u32::from(unit)) {
                    needs_filtering = true;
                    break;
                }
                index += 1;
            }
            needs_filtering
        }
    };
    if !needs_filtering {
        return FilteredTokenizerInput::Borrowed(input);
    }

    let mut output = Vec::with_capacity(input.len());
    let mut index = 0;
    let mut last_was_carriage_return = false;
    while index < input.len() {
        let (code_point, length) = match input {
            TokenizerInput::Latin1(units) => (u32::from(units[index]), 1),
            TokenizerInput::Utf16(units) => {
                let code_point = code_point_at(units, index);
                (code_point, code_unit_length_for_code_point(code_point))
            }
        };
        index += length;

        // Replace any U+000D CARRIAGE RETURN (CR) code points, U+000C FORM FEED (FF) code points,
        // or pairs of U+000D CARRIAGE RETURN (CR) followed by U+000A LINE FEED (LF) in input by a single
        // U+000A LINE FEED (LF) code point.
        if code_point == u32::from(b'\r') {
            if last_was_carriage_return {
                output.push(u16::from(b'\n'));
            } else {
                last_was_carriage_return = true;
            }
            continue;
        }

        if last_was_carriage_return {
            output.push(u16::from(b'\n'));
        }

        match code_point {
            value if value == u32::from(b'\n') => {
                if !last_was_carriage_return {
                    output.push(u16::from(b'\n'));
                }
            }
            value if value == u32::from(b'\x0c') => output.push(u16::from(b'\n')),
            // Replace any U+0000 NULL or surrogate code points in input with U+FFFD REPLACEMENT CHARACTER (�).
            value if value == 0 || ak::character_types::is_unicode_surrogate(value) => {
                output.push(REPLACEMENT_CHARACTER as u16);
            }
            value => code_point_to_utf16(value, |unit| output.push(unit)),
        }
        last_was_carriage_return = false;
    }

    if last_was_carriage_return {
        output.push(u16::from(b'\n'));
    }

    FilteredTokenizerInput::Owned(output)
}

impl<'a> From<ak::Utf16StringUnits<'a>> for TokenizerInput<'a> {
    fn from(value: ak::Utf16StringUnits<'a>) -> Self {
        match value {
            ak::Utf16StringUnits::Ascii(units) | ak::Utf16StringUnits::Latin1(units) => Self::Latin1(units),
            ak::Utf16StringUnits::Utf16(units) => Self::Utf16(units),
        }
    }
}

impl<'a> From<&'a [u8]> for TokenizerInput<'a> {
    fn from(value: &'a [u8]) -> Self {
        assert!(value.is_ascii());
        Self::Latin1(value)
    }
}

impl<'a> From<&'a [u16]> for TokenizerInput<'a> {
    fn from(value: &'a [u16]) -> Self {
        Self::Utf16(value)
    }
}

impl<'a, const N: usize> From<&'a [u8; N]> for TokenizerInput<'a> {
    fn from(value: &'a [u8; N]) -> Self {
        Self::from(value.as_slice())
    }
}

impl<'a> From<&'a Vec<u8>> for TokenizerInput<'a> {
    fn from(value: &'a Vec<u8>) -> Self {
        Self::from(value.as_slice())
    }
}

impl<'a> From<&'a Vec<u16>> for TokenizerInput<'a> {
    fn from(value: &'a Vec<u16>) -> Self {
        Self::Utf16(value)
    }
}

const INLINE_STRING_CAPACITY: usize = 16;

#[derive(Clone, Debug)]
pub(crate) enum ParserString {
    Inline(SmallVec<[u16; INLINE_STRING_CAPACITY]>),
    Owned(Box<[u16]>),
    Shared {
        storage: Arc<[u16]>,
        range: Range<usize>,
    },
    Interned {
        storage: Arc<[u16]>,
        range: Range<usize>,
        value: Utf16FlyString,
    },
    Pending(Range<usize>),
}

impl ParserString {
    pub(crate) fn fly_string(&self) -> Cow<'_, Utf16FlyString> {
        match self {
            Self::Interned { value, .. } => Cow::Borrowed(value),
            _ => Cow::Owned(Utf16FlyString::from_utf16(self)),
        }
    }

    /// Moves the string out of the storage it shares with the other strings of its tokens (see `TextDetacher`).
    pub(crate) fn detach(&mut self, detacher: &mut TextDetacher) {
        match self {
            Self::Shared { storage, range } | Self::Interned { storage, range, .. } => detacher.string(storage, range),
            _ => {}
        }
    }
}

impl From<Text<'_>> for ParserString {
    fn from(text: Text<'_>) -> Self {
        fn widen<T: Copy + Into<u16>>(units: &[T]) -> ParserString {
            if units.len() <= INLINE_STRING_CAPACITY {
                ParserString::Inline(units.iter().map(|&unit| unit.into()).collect())
            } else {
                ParserString::Owned(units.iter().map(|&unit| unit.into()).collect())
            }
        }
        match text {
            Text::Source(TokenizerInput::Latin1(units)) => widen(units),
            Text::Source(TokenizerInput::Utf16(units)) => widen(units),
            Text::Unescaped(units) if units.len() <= INLINE_STRING_CAPACITY => {
                ParserString::Inline(SmallVec::from_slice(&units))
            }
            Text::Unescaped(units) => ParserString::Owned(units.into_boxed_slice()),
        }
    }
}

impl AsRef<[u16]> for ParserString {
    fn as_ref(&self) -> &[u16] {
        match self {
            Self::Inline(value) => value,
            Self::Owned(value) => value,
            Self::Shared { storage, range } | Self::Interned { storage, range, .. } => &storage[range.clone()],
            Self::Pending(_) => unreachable!(),
        }
    }
}

impl std::ops::Deref for ParserString {
    type Target = [u16];

    fn deref(&self) -> &Self::Target {
        self.as_ref()
    }
}

impl PartialEq for ParserString {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Interned { value: a, .. }, Self::Interned { value: b, .. }) => a == b,
            _ => self.as_ref() == other.as_ref(),
        }
    }
}

impl From<Box<[u16]>> for ParserString {
    fn from(value: Box<[u16]>) -> Self {
        Self::Owned(value)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum ParserTokenKind {
    EndOfFile,
    Ident(ParserString),
    Function(ParserString),
    AtKeyword(ParserString),
    Hash {
        value: ParserString,
        is_id: bool,
    },
    String(ParserString),
    BadString,
    Url(ParserString),
    BadUrl,
    Delim(u32),
    Number {
        value: f64,
        number_type: CssNumberType,
    },
    Percentage {
        value: f64,
        number_type: CssNumberType,
    },
    Dimension {
        value: f64,
        number_type: CssNumberType,
        unit: ParserString,
    },
    Whitespace,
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

impl ParserTokenKind {
    pub(crate) fn from_lexer<U: Unit>(units: &[U], token: Token, storage: Option<&mut Vec<u16>>) -> ParserTokenKind {
        let string = |text: Text<'_>| {
            let Some(storage) = storage else {
                return ParserString::from(text);
            };
            let start = storage.len();
            text.input().append_to(storage);
            ParserString::Pending(start..storage.len())
        };
        let number = || {
            let (start, end) = token.number_range();
            let number_type = if !token.has(flag::INTEGER) {
                CssNumberType::Number
            } else if token.has(flag::SIGNED) {
                CssNumberType::IntegerWithExplicitSign
            } else {
                CssNumberType::Integer
            };
            (number_of(&units[start..end]), number_type)
        };
        match token.kind {
            Kind::EndOfFile => ParserTokenKind::EndOfFile,
            Kind::Whitespace | Kind::Comment => ParserTokenKind::Whitespace,
            Kind::Ident => ParserTokenKind::Ident(string(name_of(units, token))),
            Kind::Function => ParserTokenKind::Function(string(name_of(units, token))),
            Kind::AtKeyword => ParserTokenKind::AtKeyword(string(name_of(units, token))),
            Kind::Hash => ParserTokenKind::Hash {
                value: string(name_of(units, token)),
                is_id: token.has(flag::ID),
            },
            Kind::String => ParserTokenKind::String(string(string_of(units, token))),
            Kind::BadString => ParserTokenKind::BadString,
            Kind::Url => ParserTokenKind::Url(string(url_of(units, token))),
            Kind::BadUrl => ParserTokenKind::BadUrl,
            Kind::Delim => ParserTokenKind::Delim(units[token.start as usize].code()),
            Kind::Number => {
                let (value, number_type) = number();
                ParserTokenKind::Number { value, number_type }
            }
            Kind::Percentage => {
                let (value, number_type) = number();
                ParserTokenKind::Percentage { value, number_type }
            }
            Kind::Dimension => {
                let (value, number_type) = number();
                ParserTokenKind::Dimension {
                    value,
                    number_type,
                    unit: string(name_of(units, token)),
                }
            }
            Kind::Cdo => ParserTokenKind::Cdo,
            Kind::Cdc => ParserTokenKind::Cdc,
            Kind::Colon => ParserTokenKind::Colon,
            Kind::Semicolon => ParserTokenKind::Semicolon,
            Kind::Comma => ParserTokenKind::Comma,
            Kind::OpenSquare => ParserTokenKind::OpenSquare,
            Kind::CloseSquare => ParserTokenKind::CloseSquare,
            Kind::OpenParen => ParserTokenKind::OpenParen,
            Kind::CloseParen => ParserTokenKind::CloseParen,
            Kind::OpenCurly => ParserTokenKind::OpenCurly,
            Kind::CloseCurly => ParserTokenKind::CloseCurly,
        }
    }

    /// Detaches the token's string, if it has one (see `ParserString::detach`).
    pub(crate) fn detach(&mut self, detacher: &mut TextDetacher) {
        if let Some(string) = self.string_mut() {
            string.detach(detacher);
        }
    }

    fn finish_shared_string(&mut self, storage: &Arc<[u16]>) {
        let intern = matches!(self, Self::Ident(_));
        let Some(string) = self.string_mut() else {
            return;
        };
        let ParserString::Pending(range) = string else {
            unreachable!("the tokenizer records the range of each string in the shared storage");
        };
        let range = range.clone();
        let storage = storage.clone();
        *string = if intern {
            let value = Utf16FlyString::from_utf16(&storage[range.clone()]);
            ParserString::Interned { storage, range, value }
        } else {
            ParserString::Shared { storage, range }
        };
    }

    fn string_mut(&mut self) -> Option<&mut ParserString> {
        match self {
            Self::Ident(value)
            | Self::Function(value)
            | Self::AtKeyword(value)
            | Self::String(value)
            | Self::Url(value) => Some(value),
            Self::Hash { value, .. } => Some(value),
            Self::Dimension { unit, .. } => Some(unit),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ParserToken {
    pub kind: ParserTokenKind,
    pub source: ParserSource,
    pub start_position: SourcePosition,
    pub end_position: SourcePosition,
}

#[derive(Clone, Debug)]
pub(crate) enum ParserSource {
    Empty,
    Owned(Box<[u16]>),
    Shared {
        storage: Arc<SourceStorage>,
        range: Range<usize>,
    },
}

#[derive(Debug)]
pub(crate) enum SourceStorage {
    Latin1(Box<[u8]>),
    Utf16(Box<[u16]>),
}

impl SourceStorage {
    pub(crate) fn from_input(input: TokenizerInput<'_>) -> Self {
        match input {
            TokenizerInput::Latin1(units) => Self::Latin1(units.into()),
            TokenizerInput::Utf16(units) => Self::Utf16(units.into()),
        }
    }

    pub(crate) fn as_input(&self) -> TokenizerInput<'_> {
        match self {
            Self::Latin1(units) => TokenizerInput::Latin1(units),
            Self::Utf16(units) => TokenizerInput::Utf16(units),
        }
    }

    fn len(&self) -> usize {
        self.as_input().len()
    }
}

/// Moves the text that values outliving their parse keep out of the storage they share with the rest of the sheet, so
/// that keeping them does not keep the whole sheet's text alive. The values are walked twice: once to find the span of
/// each storage they keep, and once to point them into one copy of that span (or the storage itself, when they keep all
/// of it).
#[derive(Default)]
pub(crate) struct TextDetacher {
    sources: DetachedSpans<SourceStorage>,
    strings: DetachedSpans<[u16]>,
}

/// Each storage values keep text of, the span of it they keep, and its copy once it is made.
type DetachedSpans<T> = Vec<(Arc<T>, Range<usize>, Option<Arc<T>>)>;

impl TextDetacher {
    /// Detaches the text of the values `walk` hands to the detacher, by calling it twice.
    pub(crate) fn detach(mut walk: impl FnMut(&mut Self)) {
        let mut detacher = Self::default();
        walk(&mut detacher);
        for (storage, span, copy) in &mut detacher.sources {
            *copy = Some(if *span == (0..storage.len()) {
                Arc::clone(storage)
            } else {
                Arc::new(match storage.as_ref() {
                    SourceStorage::Latin1(units) => SourceStorage::Latin1(units[span.clone()].into()),
                    SourceStorage::Utf16(units) => SourceStorage::Utf16(units[span.clone()].into()),
                })
            });
        }
        for (storage, span, copy) in &mut detacher.strings {
            *copy = Some(if *span == (0..storage.len()) {
                Arc::clone(storage)
            } else {
                storage[span.clone()].into()
            });
        }
        walk(&mut detacher);
    }

    fn source(&mut self, storage: &mut Arc<SourceStorage>, range: &mut Range<usize>) {
        Self::visit(&mut self.sources, storage, range);
    }

    fn string(&mut self, storage: &mut Arc<[u16]>, range: &mut Range<usize>) {
        Self::visit(&mut self.strings, storage, range);
    }

    fn visit<T: ?Sized>(spans: &mut DetachedSpans<T>, storage: &mut Arc<T>, range: &mut Range<usize>) {
        let Some((_, span, copy)) = spans.iter_mut().find(|(candidate, ..)| Arc::ptr_eq(candidate, storage)) else {
            spans.push((Arc::clone(storage), range.clone(), None));
            return;
        };
        match copy {
            None => {
                span.start = span.start.min(range.start);
                span.end = span.end.max(range.end);
            }
            Some(copy) => {
                *storage = Arc::clone(copy);
                *range = range.start - span.start..range.end - span.start;
            }
        }
    }
}

pub(crate) enum ParserSourceIter<'a> {
    Empty,
    Owned(std::slice::Iter<'a, u16>),
    Ascii(std::slice::Iter<'a, u8>),
    Utf16(std::slice::Iter<'a, u16>),
}

impl Iterator for ParserSourceIter<'_> {
    type Item = u16;

    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::Empty => None,
            Self::Owned(units) | Self::Utf16(units) => units.next().copied(),
            Self::Ascii(units) => units.next().copied().map(u16::from),
        }
    }
}

impl ParserSource {
    pub(crate) fn empty() -> Self {
        Self::Empty
    }

    pub(crate) fn shared(storage: Arc<SourceStorage>, range: Range<usize>) -> Self {
        Self::Shared { storage, range }
    }

    /// Moves the source text out of the whole source it shares with every other token (see `TextDetacher`).
    pub(crate) fn detach(&mut self, detacher: &mut TextDetacher) {
        if let Self::Shared { storage, range } = self {
            detacher.source(storage, range);
        }
    }

    pub(crate) fn covering(first: &Self, last: &Self) -> Option<Self> {
        let Self::Shared {
            storage: first_storage,
            range: first_range,
        } = first
        else {
            return None;
        };
        let Self::Shared {
            storage: last_storage,
            range: last_range,
        } = last
        else {
            return None;
        };
        Arc::ptr_eq(first_storage, last_storage).then(|| Self::Shared {
            storage: first_storage.clone(),
            range: first_range.start..last_range.end,
        })
    }

    pub(crate) fn len(&self) -> usize {
        match self {
            Self::Empty => 0,
            Self::Owned(source) => source.len(),
            Self::Shared { range, .. } => range.len(),
        }
    }

    pub(crate) fn iter(&self) -> ParserSourceIter<'_> {
        match self {
            Self::Empty => ParserSourceIter::Empty,
            Self::Owned(source) => ParserSourceIter::Owned(source.iter()),
            Self::Shared { storage, range } => match storage.as_ref() {
                SourceStorage::Latin1(source) => ParserSourceIter::Ascii(source[range.clone()].iter()),
                SourceStorage::Utf16(source) => ParserSourceIter::Utf16(source[range.clone()].iter()),
            },
        }
    }

    pub(crate) fn append_to(&self, target: &mut Vec<u16>) {
        match self {
            Self::Empty => {}
            Self::Owned(source) => target.extend_from_slice(source),
            Self::Shared { storage, range } => match storage.as_ref() {
                SourceStorage::Latin1(source) => target.extend(source[range.clone()].iter().copied().map(u16::from)),
                SourceStorage::Utf16(source) => target.extend_from_slice(&source[range.clone()]),
            },
        }
    }

    pub(crate) fn to_vec(&self) -> Vec<u16> {
        let mut result = Vec::with_capacity(self.len());
        self.append_to(&mut result);
        result
    }
}

impl PartialEq for ParserSource {
    fn eq(&self, other: &Self) -> bool {
        self.iter().eq(other.iter())
    }
}

impl Eq for ParserSource {}

fn positioned_tokens<U: Unit>(units: &[U]) -> impl Iterator<Item = (Token, Range<SourcePosition>)> {
    let mut lexer = Lexer::new(units);
    let mut cursor = LineCursor::default();
    let mut next_start = Some(SourcePosition::default());
    std::iter::from_fn(move || {
        let start = next_start?;
        let token = lexer.next_with_whitespace();
        let end = cursor.position(units, token.end as usize);
        next_start = (token.kind != Kind::EndOfFile).then_some(end);
        Some((token, start..end))
    })
}

/// The component parser consumes these tokens without retaining their source.
pub(crate) fn tokens_without_source<U: Unit>(units: &[U]) -> impl Iterator<Item = ParserToken> {
    positioned_tokens(units)
        .take_while(|(token, _)| token.kind != Kind::EndOfFile)
        .map(|(token, range)| ParserToken {
            kind: ParserTokenKind::from_lexer(units, token, None),
            source: ParserSource::Empty,
            start_position: range.start,
            end_position: range.end,
        })
}

pub(crate) fn tokenize_for_parser<'a>(input: impl Into<TokenizerInput<'a>>) -> Vec<ParserToken> {
    tokenize_for_parser_with_comments(input.into(), Comments::AsWhitespace)
}

/// The tokens of `input`, whose comments tokenize as `comments` says.
pub(crate) fn tokenize_for_parser_with_comments(input: TokenizerInput<'_>, comments: Comments) -> Vec<ParserToken> {
    let source = Arc::new(SourceStorage::from_input(filter_code_points(input).as_input()));
    match source.as_ref() {
        SourceStorage::Latin1(units) => tokens_with_source(units, &source, comments),
        SourceStorage::Utf16(units) => tokens_with_source(units, &source, comments),
    }
}

fn tokens_with_source<U: Unit>(units: &[U], source: &Arc<SourceStorage>, comments: Comments) -> Vec<ParserToken> {
    let mut tokens = Vec::with_capacity(units.len() / 3);
    let mut string_storage = Vec::new();
    for (token, range) in positioned_tokens(units) {
        if token.kind == Kind::EndOfFile {
            break;
        }
        if comments == Comments::Separating && token.kind == Kind::Comment {
            continue;
        }
        let kind = ParserTokenKind::from_lexer(units, token, Some(&mut string_storage));
        tokens.push(ParserToken {
            kind,
            source: ParserSource::shared(source.clone(), token.start as usize..token.end as usize),
            start_position: range.start,
            end_position: range.end,
        });
    }
    finish_shared_strings(&mut tokens, string_storage);
    tokens
}

/// What a comment between two tokens tokenizes as.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Comments {
    /// A whitespace token, as in text an author wrote, for serializing custom properties as written.
    AsWhitespace,
    /// Nothing: in text the engine serialized from tokens, a comment only keeps two tokens apart
    /// that would otherwise tokenize as one.
    Separating,
}

fn finish_shared_strings(tokens: &mut [ParserToken], string_storage: Vec<u16>) {
    let string_storage: Arc<[u16]> = string_storage.into();
    for token in tokens {
        token.kind.finish_shared_string(&string_storage);
    }
}

pub(crate) fn trim_component_value_boundary_whitespace(source: &[u16]) -> &[u16] {
    let source = trim_ascii_whitespace_start(source);
    if !source.last().copied().is_some_and(is_ascii_whitespace) {
        return source;
    }

    let mut source_end = source.len();
    let code_points = filter_code_points(source.into());
    let TokenizerInput::Utf16(units) = code_points.as_input() else {
        unreachable!("preprocessing UTF-16 preserves its storage width");
    };
    let mut lexer = Lexer::new(units);
    let mut expected_closings = SmallVec::<[Kind; 8]>::new();
    let mut trailing_whitespace_length = 0;
    let mut follows_backslash = false;
    loop {
        let token = lexer.next_with_whitespace();
        if token.kind == Kind::EndOfFile {
            break;
        }
        if let Some(closer) = token.kind.closer() {
            expected_closings.push(closer);
        } else if expected_closings.last() == Some(&token.kind) {
            expected_closings.pop();
        }
        if token.kind == Kind::Whitespace {
            trailing_whitespace_length = token.end - token.start;
        } else {
            trailing_whitespace_length = 0;
            follows_backslash = token.kind == Kind::Delim && units[token.start as usize] == u16::from(b'\\');
        }
    }

    // Whitespace inside an unclosed function or block belongs to that component value.
    if !expected_closings.is_empty() {
        return source;
    }

    // Token source lengths count CRLF as a single code point after input preprocessing.
    for _ in 0..trailing_whitespace_length {
        let is_crlf = source[..source_end].ends_with(&[u16::from(b'\r'), u16::from(b'\n')]);
        source_end -= if is_crlf { 2 } else { 1 };
    }

    if follows_backslash {
        // Preserve the newline required to serialize a U+005C delimiter.
        source_end += 1;
    }
    &source[..source_end]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn debug_string(value: &[u16]) -> String {
        format!("{:?}", String::from_utf16_lossy(value))
    }

    fn debug_number(value: f64) -> String {
        if value.is_finite() && value.abs() < 1e21 && value.fract() == 0.0 {
            return format!("{value:.0}");
        }
        let value = format!("{value:?}");
        if let Some((mantissa, exponent)) = value.split_once('e')
            && !exponent.starts_with(['+', '-'])
        {
            return format!("{mantissa}e+{exponent}");
        }
        value
    }

    fn debug_token(token: Token, range: Range<SourcePosition>, units: &[u16]) -> String {
        let source = &units[token.start as usize..token.end as usize];
        let kind = ParserTokenKind::from_lexer(units, token, None);
        let (name, mut fields) = match &kind {
            ParserTokenKind::EndOfFile => ("__EOF__", vec![]),
            ParserTokenKind::Ident(value) => ("Ident", vec![format!("value={}", debug_string(value))]),
            ParserTokenKind::Function(name) => ("Function", vec![format!("value={}", debug_string(name))]),
            ParserTokenKind::AtKeyword(name) => ("AtKeyword", vec![format!("value={}", debug_string(name))]),
            ParserTokenKind::Hash { is_id, value } => (
                "Hash",
                vec![
                    format!("value={}", debug_string(value)),
                    format!("hash_type={}", if *is_id { "Id" } else { "Unrestricted" }),
                ],
            ),
            ParserTokenKind::String(value) => ("String", vec![format!("value={}", debug_string(value))]),
            ParserTokenKind::BadString => ("BadString", vec![]),
            ParserTokenKind::Url(value) => ("Url", vec![format!("value={}", debug_string(value))]),
            ParserTokenKind::BadUrl => ("BadUrl", vec![]),
            ParserTokenKind::Delim(value) => (
                "Delim",
                vec![
                    format!("value={}", debug_string(&[*value as u16])),
                    format!("code_point=U+{value:04X}"),
                ],
            ),
            ParserTokenKind::Number { value, number_type } => (
                "Number",
                vec![
                    format!("value={}", debug_number(*value)),
                    format!("number_type={number_type:?}"),
                ],
            ),
            ParserTokenKind::Percentage { value, number_type } => (
                "Percentage",
                vec![
                    format!("value={}", debug_number(*value)),
                    format!("number_type={number_type:?}"),
                ],
            ),
            ParserTokenKind::Dimension {
                value,
                number_type,
                unit,
            } => (
                "Dimension",
                vec![
                    format!("value={}", debug_number(*value)),
                    format!("number_type={number_type:?}"),
                    format!("unit={}", debug_string(unit)),
                ],
            ),
            ParserTokenKind::Whitespace => ("Whitespace", vec![]),
            ParserTokenKind::Cdo => ("CDO", vec![]),
            ParserTokenKind::Cdc => ("CDC", vec![]),
            ParserTokenKind::Colon => ("Colon", vec![]),
            ParserTokenKind::Semicolon => ("Semicolon", vec![]),
            ParserTokenKind::Comma => ("Comma", vec![]),
            ParserTokenKind::OpenSquare => ("OpenSquare", vec![]),
            ParserTokenKind::CloseSquare => ("CloseSquare", vec![]),
            ParserTokenKind::OpenParen => ("OpenParen", vec![]),
            ParserTokenKind::CloseParen => ("CloseParen", vec![]),
            ParserTokenKind::OpenCurly => ("OpenCurly", vec![]),
            ParserTokenKind::CloseCurly => ("CloseCurly", vec![]),
        };
        fields.push(format!("source={}", debug_string(source)));
        fields.push(format!("start={}:{}", range.start.line, range.start.column));
        fields.push(format!("end={}:{}", range.end.line, range.end.column));
        format!("{name}({})", fields.join(", "))
    }

    fn check_tokenizer_corpus(input: Vec<u16>, expected: &str) {
        let filtered = filter_code_points(TokenizerInput::Utf16(&input));
        let TokenizerInput::Utf16(units) = filtered.as_input() else {
            unreachable!();
        };
        let actual = positioned_tokens(units)
            .map(|(token, range)| debug_token(token, range, units))
            .collect::<Vec<_>>();
        assert_eq!(actual.join("\n") + "\n", expected);
    }

    #[test]
    fn tokenizer_golden_corpus() {
        macro_rules! check_utf8 {
            ($name:literal) => {
                check_tokenizer_corpus(
                    String::from_utf8(
                        include_bytes!(concat!(
                            "../../../../../Tests/LibWeb/CSSTokenizer/input/",
                            $name,
                            ".css"
                        ))
                        .to_vec(),
                    )
                    .unwrap()
                    .encode_utf16()
                    .collect(),
                    include_str!(concat!(
                        "../../../../../Tests/LibWeb/CSSTokenizer/expected/",
                        $name,
                        ".txt"
                    )),
                );
            };
        }

        check_utf8!("at-hash-function-delim");
        check_utf8!("basic-rules");
        check_utf8!("brackets-and-cdo-cdc");
        check_utf8!("comments-and-whitespace");
        check_utf8!("malformed-bad-string-recovery");
        check_utf8!("malformed-bad-url-recovery");
        check_utf8!("malformed-invalid-escape-extra-braces");
        check_utf8!("malformed-unterminated-comment");
        check_utf8!("malformed-unterminated-string-eof");
        check_utf8!("numeric-clamping");
        check_utf8!("numeric-tokens");
        check_utf8!("strings-and-escapes");
        check_utf8!("urls-and-bad-url");

        let utf16le = include_bytes!("../../../../../Tests/LibWeb/CSSTokenizer/input/utf-16le-crlf.css");
        let utf16le = utf16le
            .as_chunks::<2>()
            .0
            .iter()
            .map(|bytes| u16::from_le_bytes(*bytes))
            .skip_while(|&unit| unit == 0xfeff)
            .collect();
        check_tokenizer_corpus(
            utf16le,
            include_str!("../../../../../Tests/LibWeb/CSSTokenizer/expected/utf-16le-crlf.txt"),
        );

        let windows_1252 =
            include_bytes!("../../../../../Tests/LibWeb/CSSTokenizer/input/windows-1252-curly-quotes.css")
                .iter()
                .map(|&byte| match byte {
                    0x93 => 0x201c,
                    0x94 => 0x201d,
                    _ => u16::from(byte),
                })
                .collect();
        check_tokenizer_corpus(
            windows_1252,
            include_str!("../../../../../Tests/LibWeb/CSSTokenizer/expected/windows-1252-curly-quotes.txt"),
        );
    }

    #[test]
    fn trims_only_whitespace_outside_component_values() {
        for (input, expected) in [
            ("  a\r\n  ", "a"),
            (" a /**/  ", "a /**/"),
            (" a /* unfinished  ", "a /* unfinished  "),
            (" f([a]  ", "f([a]  "),
            (" f([a])  ", "f([a])"),
            (" \\61  ", "\\61 "),
            (" \\\n  ", "\\\n"),
        ] {
            let units = input.encode_utf16().collect::<Vec<_>>();
            assert_eq!(
                String::from_utf16(trim_component_value_boundary_whitespace(&units)).unwrap(),
                expected
            );
        }
    }

    #[test]
    fn separating_comments_keep_tokens_apart_without_adding_whitespace() {
        let input = TokenizerInput::Latin1(b"a/**/b /**/ c");
        let authored = tokenize_for_parser(input);
        let serialized = tokenize_for_parser_with_comments(input, Comments::Separating);
        let sources = |tokens: &[ParserToken]| {
            tokens
                .iter()
                .map(|token| String::from_utf16(&token.source.to_vec()).unwrap())
                .collect::<Vec<_>>()
        };
        assert_eq!(sources(&authored), ["a", "/**/", "b", " ", "/**/", " ", "c"]);
        assert_eq!(sources(&serialized), ["a", "b", " ", " ", "c"]);
        assert_eq!(serialized[1].start_position.column, 5);
    }

    #[test]
    fn standalone_values_keep_the_same_tokens_with_or_without_source() {
        let text = r#"var(--color, rgb(1 2 3)) /**/ -2.5e2px url(a\ b) "é" \61 bc"#;
        let units: Vec<u16> = text.encode_utf16().collect();
        let mut retained = tokenize_for_parser(&units);
        for token in &mut retained {
            token.source = ParserSource::Empty;
        }
        assert!(tokens_without_source(&units).eq(retained));
    }

    #[test]
    fn ascii_and_utf16_inputs_tokenize_equivalently() {
        let ascii = b"color: rgb(1 2 3)";
        let utf16 = ascii.iter().copied().map(u16::from).collect::<Vec<_>>();

        assert_eq!(tokenize_for_parser(ascii), tokenize_for_parser(&utf16));
    }

    #[test]
    fn filters_code_points_before_tokenizing() {
        let unfiltered = vec![
            b'a' as u16,
            b'\r' as u16,
            b'b' as u16,
            b'\r' as u16,
            b'\n' as u16,
            b'c' as u16,
            b'\x0c' as u16,
            b'd' as u16,
            0,
            b'e' as u16,
            0xd800,
            b'f' as u16,
        ];
        let filtered = "a\nb\nc\nd\u{fffd}e\u{fffd}f".encode_utf16().collect::<Vec<_>>();

        assert_eq!(tokenize_for_parser(&unfiltered), tokenize_for_parser(&filtered));
    }

    #[test]
    fn clean_input_is_not_copied_by_code_point_filtering() {
        let input = b"color: red";
        let FilteredTokenizerInput::Borrowed(TokenizerInput::Latin1(filtered)) =
            filter_code_points(TokenizerInput::Latin1(input))
        else {
            panic!("clean input should remain borrowed");
        };
        assert!(std::ptr::eq(input.as_ptr(), filtered.as_ptr()));
    }

    #[test]
    fn filtering_converts_a_trailing_carriage_return_to_a_newline() {
        let FilteredTokenizerInput::Owned(filtered) =
            filter_code_points(TokenizerInput::Utf16(&[b'a' as u16, b'\r' as u16]))
        else {
            panic!("a carriage return should require filtering");
        };
        assert_eq!(filtered, vec![b'a' as u16, b'\n' as u16]);
    }

    #[test]
    fn token_sources_preserve_the_input_storage_representation() {
        let ascii_tokens = tokenize_for_parser(b"color");
        let ParserSource::Shared { storage, range } = &ascii_tokens[0].source else {
            panic!("token source should use shared storage");
        };
        assert!(matches!(storage.as_ref(), SourceStorage::Latin1(_)));
        assert_eq!(range.clone(), 0..5);

        let utf16 = "café".encode_utf16().collect::<Vec<_>>();
        let utf16_tokens = tokenize_for_parser(&utf16);
        let ParserSource::Shared { storage, range } = &utf16_tokens[0].source else {
            panic!("token source should use shared storage");
        };
        assert!(matches!(storage.as_ref(), SourceStorage::Utf16(_)));
        assert_eq!(range.clone(), 0..utf16.len());
        assert_eq!(utf16_tokens[0].source.to_vec(), utf16);
    }

    #[test]
    fn highlights_function_parentheses_and_counts_unicode_columns() {
        let units: Vec<u16> = "𐀀/**/url(  'x')".encode_utf16().collect();
        let mut spans = Vec::new();
        highlight(&units, |token| {
            spans.push((token.token_type, token.start_column, token.end_column));
        });
        assert_eq!(
            spans,
            [
                (CssTokenType::Ident, 0, 1),
                (CssTokenType::Whitespace, 1, 5),
                (CssTokenType::Function, 5, 9),
                (CssTokenType::Whitespace, 9, 11),
                (CssTokenType::String, 11, 14),
                (CssTokenType::CloseParen, 14, 15),
                (CssTokenType::EndOfFile, 15, 15),
            ]
        );
    }

    #[test]
    fn syntax_highlighting_tokens_only_contain_types_and_positions() {
        let input = b"color:\r\n rgb(1 2 3)";
        let mut tokens = Vec::<CssSyntaxToken>::new();

        unsafe extern "C" fn append_token(ctx: *mut c_void, token: *const CssSyntaxToken) {
            unsafe {
                let tokens = &mut *ctx.cast::<Vec<CssSyntaxToken>>();
                tokens.push(*token);
            }
        }

        unsafe {
            rust_css_tokenize_for_syntax_highlighting(
                input.as_ptr(),
                ptr::null(),
                input.len(),
                (&raw mut tokens).cast(),
                append_token,
            );
        }

        let tokens = tokens
            .iter()
            .map(|token| {
                (
                    token.token_type,
                    token.start_line,
                    token.start_column,
                    token.end_line,
                    token.end_column,
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(
            tokens,
            vec![
                (CssTokenType::Ident, 0, 0, 0, 5),
                (CssTokenType::Colon, 0, 5, 0, 6),
                (CssTokenType::Whitespace, 0, 6, 1, 1),
                (CssTokenType::Function, 1, 1, 1, 5),
                (CssTokenType::Number, 1, 5, 1, 6),
                (CssTokenType::Whitespace, 1, 6, 1, 7),
                (CssTokenType::Number, 1, 7, 1, 8),
                (CssTokenType::Whitespace, 1, 8, 1, 9),
                (CssTokenType::Number, 1, 9, 1, 10),
                (CssTokenType::CloseParen, 1, 10, 1, 11),
                (CssTokenType::EndOfFile, 1, 11, 1, 11),
            ]
        );
    }
}
