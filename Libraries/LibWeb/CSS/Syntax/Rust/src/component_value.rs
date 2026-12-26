/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#![expect(clippy::result_unit_err, reason = "The only error is exceeding the nesting limit.")]

use std::fmt::Write;

use crate::css_tokenizer::{
    ParserSource, ParserString, ParserToken, ParserTokenKind, SourcePosition, TextDetacher, TokenizerInput,
    filter_code_points, tokens_without_source,
};
use crate::serialize::{
    StringUnits, TextSink, serialize_a_string, serialize_an_identifier, serialize_component_values_to_utf16,
};
use smallvec::SmallVec;

pub const MAXIMUM_COMPONENT_VALUE_NESTING_DEPTH: usize = 256;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ComponentValueList<T = Vec<ComponentValue>> {
    values: T,
    pub token_count: usize,
}

pub type ComponentValueSlice<'a> = ComponentValueList<&'a [ComponentValue]>;

impl<T: AsRef<[ComponentValue]>> ComponentValueList<T> {
    #[inline]
    pub fn new(values: T) -> Self {
        let token_count = values.as_ref().iter().map(ComponentValue::token_count).sum();
        Self { values, token_count }
    }

    #[inline]
    pub fn with_token_count(values: T, token_count: usize) -> Self {
        Self { values, token_count }
    }

    #[inline]
    pub fn as_slice(&self) -> ComponentValueSlice<'_> {
        ComponentValueSlice::with_token_count(self.values.as_ref(), self.token_count)
    }
}

impl ComponentValueList {
    #[inline]
    pub fn into_vec(self) -> Vec<ComponentValue> {
        self.values
    }

    #[inline]
    pub fn into_boxed(self) -> ComponentValueList<Box<[ComponentValue]>> {
        ComponentValueList {
            values: self.values.into_boxed_slice(),
            token_count: self.token_count,
        }
    }
}

impl<T: AsRef<[ComponentValue]>> std::ops::Deref for ComponentValueList<T> {
    type Target = [ComponentValue];

    #[inline]
    fn deref(&self) -> &Self::Target {
        self.values.as_ref()
    }
}

impl<T: AsRef<[ComponentValue]>> From<T> for ComponentValueList<T> {
    #[inline]
    fn from(values: T) -> Self {
        Self::new(values)
    }
}

impl<'a, T: AsRef<[ComponentValue]>> From<&'a ComponentValueList<T>> for ComponentValueSlice<'a> {
    #[inline]
    fn from(values: &'a ComponentValueList<T>) -> Self {
        values.as_slice()
    }
}

impl ComponentValueSlice<'_> {
    #[inline]
    pub fn trim_whitespace(self) -> Self {
        let values = trim_whitespace(self.values);
        Self {
            values,
            token_count: self.token_count - (self.values.len() - values.len()),
        }
    }

    #[inline]
    pub fn trim_end_whitespace(mut self) -> Self {
        while self.values.last().is_some_and(ComponentValue::is_whitespace) {
            self.values = &self.values[..self.values.len() - 1];
            self.token_count -= 1;
        }
        self
    }

    #[inline]
    pub fn to_owned(self) -> ComponentValueList {
        ComponentValueList::with_token_count(self.values.to_vec(), self.token_count)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum ComponentKind {
    Token(ParserTokenKind),
    Function {
        name: ParserString,
        values: ComponentValueList<Box<[ComponentValue]>>,
    },
    SimpleBlock {
        opening: ParserTokenKind,
        values: ComponentValueList<Box<[ComponentValue]>>,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct ComponentValue {
    pub kind: ComponentKind,
    pub original_source_text: ParserSource,
    pub opening_source_length: usize,
    pub closing_source_length: usize,
    pub start_position: SourcePosition,
    pub end_position: SourcePosition,
}

impl ComponentValue {
    /// An identifier spanning a whole ASCII input. As in tokens_without_source(), retain
    /// the positions but no copy of the source.
    #[inline]
    pub fn identifier(name: ParserString) -> Self {
        let column = name.as_ref().len() as u32;
        Self {
            kind: ComponentKind::Token(ParserTokenKind::Ident(name)),
            original_source_text: ParserSource::Empty,
            opening_source_length: 0,
            closing_source_length: 0,
            start_position: SourcePosition::default(),
            end_position: SourcePosition { line: 0, column },
        }
    }

    /// Copies the value's text out of the sheet's source and token storage, for a value that outlives its parse.
    /// Otherwise the value keeps the text of the whole sheet alive.
    pub fn detach(&mut self, detacher: &mut TextDetacher) {
        self.original_source_text.detach(detacher);
        match &mut self.kind {
            ComponentKind::Token(token) => token.detach(detacher),
            ComponentKind::Function { name, values } => {
                name.detach(detacher);
                values.values.iter_mut().for_each(|value| value.detach(detacher));
            }
            ComponentKind::SimpleBlock { opening, values } => {
                opening.detach(detacher);
                values.values.iter_mut().for_each(|value| value.detach(detacher));
            }
        }
    }

    #[inline]
    pub fn token_count(&self) -> usize {
        match &self.kind {
            ComponentKind::Token(_) => 1,
            // Include closing delimiters even when the component is closed at EOF.
            ComponentKind::Function { values, .. } | ComponentKind::SimpleBlock { values, .. } => {
                2 + values.token_count
            }
        }
    }

    #[inline]
    pub fn is_whitespace(&self) -> bool {
        matches!(self.kind, ComponentKind::Token(ParserTokenKind::Whitespace))
    }

    #[inline]
    pub fn is_comma(&self) -> bool {
        matches!(self.kind, ComponentKind::Token(ParserTokenKind::Comma))
    }

    #[inline]
    pub fn is_colon(&self) -> bool {
        matches!(self.kind, ComponentKind::Token(ParserTokenKind::Colon))
    }

    #[inline]
    pub fn is(&self, expected: &ParserTokenKind) -> bool {
        matches!(&self.kind, ComponentKind::Token(kind) if is_same_token_kind(kind, expected))
    }

    #[inline]
    pub fn is_delim(&self, expected: u8) -> bool {
        matches!(self.kind, ComponentKind::Token(ParserTokenKind::Delim(value)) if value == u32::from(expected))
    }

    #[inline]
    pub fn ident(&self) -> Option<&[u16]> {
        self.ident_string().map(AsRef::as_ref)
    }

    #[inline]
    pub fn ident_string(&self) -> Option<&ParserString> {
        match &self.kind {
            ComponentKind::Token(ParserTokenKind::Ident(value)) => Some(value),
            _ => None,
        }
    }

    #[inline]
    pub fn string(&self) -> Option<&[u16]> {
        match &self.kind {
            ComponentKind::Token(ParserTokenKind::String(value)) => Some(value.as_ref()),
            _ => None,
        }
    }

    #[inline]
    pub fn function(&self) -> Option<(&[u16], &[ComponentValue])> {
        match &self.kind {
            ComponentKind::Function { name, values } => Some((name.as_ref(), values)),
            _ => None,
        }
    }

    #[inline]
    pub fn square_block(&self) -> Option<&[ComponentValue]> {
        match &self.kind {
            ComponentKind::SimpleBlock {
                opening: ParserTokenKind::OpenSquare,
                values,
            } => Some(values),
            _ => None,
        }
    }
}

pub fn trim_whitespace(mut values: &[ComponentValue]) -> &[ComponentValue] {
    while values.first().is_some_and(ComponentValue::is_whitespace) {
        values = &values[1..];
    }
    while values.last().is_some_and(ComponentValue::is_whitespace) {
        values = &values[..values.len() - 1];
    }
    values
}

#[derive(Clone, Copy)]
pub enum ComponentSerializationMode {
    Normalized,
    PreserveNumericSource,
    Retokenize,
}

fn is_numeric(value: &ComponentValue) -> bool {
    matches!(
        value.kind,
        ComponentKind::Token(
            ParserTokenKind::Number { .. } | ParserTokenKind::Percentage { .. } | ParserTokenKind::Dimension { .. }
        )
    )
}

fn is_function_or_paren(value: &ComponentValue) -> bool {
    matches!(
        value.kind,
        ComponentKind::Function { .. }
            | ComponentKind::SimpleBlock {
                opening: ParserTokenKind::OpenParen,
                ..
            }
    )
}

fn token_needs_comment_between(first: &ComponentValue, second: &ComponentValue) -> bool {
    let second_kind = match &second.kind {
        ComponentKind::Token(kind) => Some(kind),
        _ => None,
    };
    let second_is = |predicate: fn(&ParserTokenKind) -> bool| second_kind.is_some_and(predicate);
    let second_is_common = || {
        second_is(|kind| {
            matches!(
                kind,
                ParserTokenKind::Ident(_)
                    | ParserTokenKind::Url(_)
                    | ParserTokenKind::BadUrl
                    | ParserTokenKind::Number { .. }
                    | ParserTokenKind::Percentage { .. }
                    | ParserTokenKind::Dimension { .. }
                    | ParserTokenKind::Cdc
            )
        })
    };
    let second_is_dash =
        || second_is(|kind| matches!(kind, ParserTokenKind::Delim(value) if *value == u32::from(b'-')));

    match &first.kind {
        ComponentKind::Token(ParserTokenKind::Ident(_)) => {
            is_function_or_paren(second)
                || second_is_dash()
                || second_is_common()
                || second_is(|kind| matches!(kind, ParserTokenKind::OpenParen))
        }
        ComponentKind::Token(
            ParserTokenKind::AtKeyword(_) | ParserTokenKind::Hash { .. } | ParserTokenKind::Dimension { .. },
        ) => matches!(second.kind, ComponentKind::Function { .. }) || second_is_dash() || second_is_common(),
        ComponentKind::Token(ParserTokenKind::Delim(value)) if matches!(*value, 0x23 | 0x2d) => {
            matches!(second.kind, ComponentKind::Function { .. }) || second_is_dash() || second_is_common()
        }
        ComponentKind::Token(ParserTokenKind::Number { .. }) => {
            matches!(second.kind, ComponentKind::Function { .. })
                || second_is_common()
                || second_is(|kind| matches!(kind, ParserTokenKind::Delim(value) if *value == u32::from(b'%')))
        }
        ComponentKind::Token(ParserTokenKind::Delim(value)) if *value == u32::from(b'@') => {
            matches!(second.kind, ComponentKind::Function { .. })
                || second_is_dash()
                || second_is(|kind| {
                    matches!(
                        kind,
                        ParserTokenKind::Ident(_)
                            | ParserTokenKind::Url(_)
                            | ParserTokenKind::BadUrl
                            | ParserTokenKind::Cdc
                    )
                })
        }
        ComponentKind::Token(ParserTokenKind::Delim(value)) if matches!(*value, 0x2e | 0x2b) => second_is(|kind| {
            matches!(
                kind,
                ParserTokenKind::Number { .. } | ParserTokenKind::Percentage { .. } | ParserTokenKind::Dimension { .. }
            )
        }),
        ComponentKind::Token(ParserTokenKind::Delim(value)) if *value == u32::from(b'/') => {
            second_is(|kind| matches!(kind, ParserTokenKind::Delim(value) if *value == u32::from(b'*')))
        }
        _ => false,
    }
}

fn serialize_token(sink: &mut TextSink, kind: &ParserTokenKind) {
    match kind {
        ParserTokenKind::EndOfFile | ParserTokenKind::BadString => {}
        ParserTokenKind::Ident(value) => serialize_an_identifier(sink, &StringUnits::Utf16(value)),
        ParserTokenKind::Function(value) => {
            serialize_an_identifier(sink, &StringUnits::Utf16(value));
            sink.push_ascii("(");
        }
        ParserTokenKind::AtKeyword(value) => {
            sink.push_ascii("@");
            serialize_an_identifier(sink, &StringUnits::Utf16(value));
        }
        ParserTokenKind::Hash { value, is_id } => {
            sink.push_ascii("#");
            if *is_id {
                serialize_an_identifier(sink, &StringUnits::Utf16(value));
            } else {
                value.iter().for_each(|&unit| sink.push_code_unit(unit));
            }
        }
        ParserTokenKind::String(value) => serialize_a_string(sink, &StringUnits::Utf16(value)),
        ParserTokenKind::Url(value) => {
            sink.push_ascii("url(");
            serialize_a_string(sink, &StringUnits::Utf16(value));
            sink.push_ascii(")");
        }
        ParserTokenKind::BadUrl => sink.push_ascii("url()"),
        ParserTokenKind::Delim(value) => sink.push_code_point(*value),
        ParserTokenKind::Number { value, .. } => write!(sink, "{value}").unwrap(),
        ParserTokenKind::Percentage { value, .. } => write!(sink, "{value}%").unwrap(),
        ParserTokenKind::Dimension { value, unit, .. } => {
            write!(sink, "{value}").unwrap();
            unit.iter().for_each(|&code_unit| sink.push_code_unit(code_unit));
        }
        ParserTokenKind::Whitespace => sink.push_ascii(" "),
        ParserTokenKind::Cdo => sink.push_ascii("<!--"),
        ParserTokenKind::Cdc => sink.push_ascii("-->"),
        ParserTokenKind::Colon => sink.push_ascii(":"),
        ParserTokenKind::Semicolon => sink.push_ascii(";"),
        ParserTokenKind::Comma => sink.push_ascii(","),
        ParserTokenKind::OpenSquare => sink.push_ascii("["),
        ParserTokenKind::CloseSquare => sink.push_ascii("]"),
        ParserTokenKind::OpenParen => sink.push_ascii("("),
        ParserTokenKind::CloseParen => sink.push_ascii(")"),
        ParserTokenKind::OpenCurly => sink.push_ascii("{"),
        ParserTokenKind::CloseCurly => sink.push_ascii("}"),
    }
}

fn append_original_source(sink: &mut TextSink, source: &ParserSource) -> bool {
    if source.is_empty() {
        return false;
    }
    source.iter().for_each(|unit| sink.push_code_unit(unit));
    true
}

/// Whether the source text of a string token ends with the quote it starts with, rather than at the end of its input.
fn string_source_is_closed(source: &ParserSource) -> bool {
    let units: Vec<u16> = source.iter().collect();
    let [quote, .., last] = units[..] else {
        return false;
    };
    if !matches!(quote, 0x22 | 0x27) || last != quote {
        return false;
    }
    let escapes = units[1..units.len() - 1]
        .iter()
        .rev()
        .take_while(|&&unit| unit == u16::from(b'\\'))
        .count();
    escapes % 2 == 0
}

/// Whether the source text of a url token ends with its closing parenthesis, rather than at the end of its input.
fn url_source_is_closed(source: &ParserSource) -> bool {
    let units: Vec<u16> = source.iter().collect();
    let Some((&last, rest)) = units.split_last() else {
        return false;
    };
    if last != u16::from(b')') {
        return false;
    }
    let escapes = rest.iter().rev().take_while(|&&unit| unit == u16::from(b'\\')).count();
    escapes % 2 == 0
}

fn serialize_component(sink: &mut TextSink, value: &ComponentValue, mode: ComponentSerializationMode) -> bool {
    if matches!(mode, ComponentSerializationMode::PreserveNumericSource) && is_numeric(value) {
        return append_original_source(sink, &value.original_source_text);
    }
    if matches!(mode, ComponentSerializationMode::Retokenize)
        && (is_numeric(value)
            || matches!(
                value.kind,
                ComponentKind::Token(ParserTokenKind::BadString | ParserTokenKind::BadUrl)
            ))
    {
        return append_original_source(sink, &value.original_source_text);
    }
    // NB: An unterminated token could consume part of the text that follows it after substitution.
    if matches!(mode, ComponentSerializationMode::Retokenize)
        && match &value.kind {
            ComponentKind::Token(ParserTokenKind::Whitespace) => !value.original_source_text.is_empty(),
            ComponentKind::Token(ParserTokenKind::String(_)) => string_source_is_closed(&value.original_source_text),
            ComponentKind::Token(ParserTokenKind::Url(_)) => url_source_is_closed(&value.original_source_text),
            ComponentKind::Token(
                ParserTokenKind::Ident(_) | ParserTokenKind::Hash { .. } | ParserTokenKind::AtKeyword(_),
            ) => {
                !value.original_source_text.is_empty()
                    && value.original_source_text.iter().last() != Some(u16::from(b'\\'))
            }
            _ => false,
        }
    {
        return append_original_source(sink, &value.original_source_text);
    }

    match &value.kind {
        ComponentKind::Token(kind) => serialize_token(sink, kind),
        ComponentKind::Function { name, values } => {
            if matches!(mode, ComponentSerializationMode::Retokenize) {
                let mut opening = value.original_source_text.to_vec();
                opening.truncate(value.opening_source_length);
                if opening.is_empty() {
                    return false;
                }
                opening.into_iter().for_each(|unit| sink.push_code_unit(unit));
            } else {
                serialize_an_identifier(sink, &StringUnits::Utf16(name));
                sink.push_ascii("(");
            }
            let nested_mode = if matches!(mode, ComponentSerializationMode::PreserveNumericSource) {
                ComponentSerializationMode::Normalized
            } else {
                mode
            };
            if !serialize_component_values_into(sink, values, nested_mode) {
                return false;
            }
            if matches!(mode, ComponentSerializationMode::Retokenize) {
                if value.closing_source_length == 0 {
                    return false;
                }
                let source = value.original_source_text.to_vec();
                source[source.len() - value.closing_source_length..]
                    .iter()
                    .for_each(|&unit| sink.push_code_unit(unit));
            } else {
                sink.push_ascii(")");
            }
        }
        ComponentKind::SimpleBlock { opening, values } => {
            let (normalized_opening, normalized_closing) = match opening {
                ParserTokenKind::OpenSquare => ("[", "]"),
                ParserTokenKind::OpenParen => ("(", ")"),
                ParserTokenKind::OpenCurly => ("{", "}"),
                _ => unreachable!(),
            };
            if matches!(mode, ComponentSerializationMode::Retokenize) {
                let source = value.original_source_text.to_vec();
                if value.opening_source_length == 0 {
                    return false;
                }
                source[..value.opening_source_length]
                    .iter()
                    .for_each(|&unit| sink.push_code_unit(unit));
            } else {
                sink.push_ascii(normalized_opening);
            }
            let nested_mode = if matches!(mode, ComponentSerializationMode::PreserveNumericSource) {
                ComponentSerializationMode::Normalized
            } else {
                mode
            };
            if !serialize_component_values_into(sink, values, nested_mode) {
                return false;
            }
            if matches!(mode, ComponentSerializationMode::Retokenize) {
                if value.closing_source_length == 0 {
                    return false;
                }
                let source = value.original_source_text.to_vec();
                source[source.len() - value.closing_source_length..]
                    .iter()
                    .for_each(|&unit| sink.push_code_unit(unit));
            } else {
                sink.push_ascii(normalized_closing);
            }
        }
    }
    true
}

pub fn serialize_component_values_into(
    sink: &mut TextSink,
    values: &[ComponentValue],
    mode: ComponentSerializationMode,
) -> bool {
    for (index, value) in values.iter().enumerate() {
        if !serialize_component(sink, value, mode) {
            return false;
        }
        if values
            .get(index + 1)
            .is_some_and(|next| token_needs_comment_between(value, next))
        {
            sink.push_ascii("/**/");
        }
    }
    true
}

fn append_original_source_text(target: &mut Vec<u16>, values: &[ComponentValue]) {
    for value in values {
        value.original_source_text.append_to(target);
    }
}

fn is_same_token_kind(left: &ParserTokenKind, right: &ParserTokenKind) -> bool {
    std::mem::discriminant(left) == std::mem::discriminant(right)
}

fn consume_component_values(
    tokens: &mut std::iter::Peekable<impl Iterator<Item = ParserToken>>,
    ending: Option<ParserTokenKind>,
    depth: usize,
) -> Result<ComponentValueList, ()> {
    if depth > MAXIMUM_COMPONENT_VALUE_NESTING_DEPTH {
        return Err(());
    }

    let mut values = Vec::with_capacity(4);
    let mut token_count = 0;
    while let Some(token) =
        tokens.next_if(|token| ending.as_ref().is_none_or(|end| !is_same_token_kind(&token.kind, end)))
    {
        let value = consume_a_component_value(token, tokens, depth)?;
        token_count += value.token_count();
        values.push(value);
    }
    Ok(ComponentValueList::with_token_count(values, token_count))
}

// https://drafts.csswg.org/css-syntax-3/#consume-component-value
fn consume_a_component_value(
    token: ParserToken,
    tokens: &mut std::iter::Peekable<impl Iterator<Item = ParserToken>>,
    depth: usize,
) -> Result<ComponentValue, ()> {
    let opening_source_length = token.source.len();
    let ending = match token.kind {
        ParserTokenKind::Function(_) | ParserTokenKind::OpenParen => ParserTokenKind::CloseParen,
        ParserTokenKind::OpenSquare => ParserTokenKind::CloseSquare,
        ParserTokenKind::OpenCurly => ParserTokenKind::CloseCurly,
        kind => {
            return Ok(ComponentValue {
                kind: ComponentKind::Token(kind),
                original_source_text: token.source,
                opening_source_length,
                closing_source_length: 0,
                start_position: token.start_position,
                end_position: token.end_position,
            });
        }
    };

    // Functions and simple blocks both consume up to their matching delimiter or the end of the input.
    let values = consume_component_values(tokens, Some(ending), depth + 1)?;
    let closing = tokens.next();
    let closing_source = closing.as_ref().map(|token| &token.source);
    let last_source = closing_source.or_else(|| values.last().map(|value| &value.original_source_text));
    let original_source_text = ParserSource::covering(&token.source, last_source.unwrap_or(&token.source))
        .unwrap_or_else(|| {
            let mut source = token.source.to_vec();
            append_original_source_text(&mut source, &values);
            if let Some(closing_source) = closing_source {
                closing_source.append_to(&mut source);
            }
            ParserSource::Owned(source.into_boxed_slice())
        });
    let values = values.into_boxed();
    Ok(ComponentValue {
        kind: match token.kind {
            ParserTokenKind::Function(name) => ComponentKind::Function { name, values },
            opening => ComponentKind::SimpleBlock { opening, values },
        },
        original_source_text,
        opening_source_length,
        closing_source_length: closing_source.map_or(0, ParserSource::len),
        start_position: token.start_position,
        end_position: closing.as_ref().map_or(token.end_position, |token| token.end_position),
    })
}

// https://drafts.csswg.org/css-syntax-3/#consume-list-of-component-values
pub fn consume_a_list_of_component_values(tokens: Vec<ParserToken>) -> Result<Vec<ComponentValue>, ()> {
    consume_a_counted_list_of_component_values(tokens).map(ComponentValueList::into_vec)
}

/// Whether `values` nest deeper than a list of component values consumed from text may.
pub fn exceeds_component_value_nesting_limit(values: &[ComponentValue]) -> bool {
    fn exceeds(values: &[ComponentValue], depth: usize) -> bool {
        values.iter().any(|value| match &value.kind {
            ComponentKind::Token(_) => false,
            ComponentKind::Function { values, .. } | ComponentKind::SimpleBlock { values, .. } => {
                depth >= MAXIMUM_COMPONENT_VALUE_NESTING_DEPTH || exceeds(values, depth + 1)
            }
        })
    }
    exceeds(values, 0)
}

pub fn consume_a_counted_list_of_component_values(tokens: Vec<ParserToken>) -> Result<ComponentValueList, ()> {
    consume_component_values(&mut tokens.into_iter().peekable(), None, 0)
}

pub fn consume_a_small_list_of_component_values(
    tokens: impl Iterator<Item = ParserToken>,
) -> Result<SmallVec<[ComponentValue; 8]>, ()> {
    let mut values = SmallVec::new();
    let mut tokens = tokens.peekable();
    while let Some(token) = tokens.next() {
        values.push(consume_a_component_value(token, &mut tokens, 0)?);
    }
    Ok(values)
}

/// The text of a contiguous sequence of component values, including comments between the tokens.
pub fn component_values_source_text(values: &[ComponentValue]) -> SmallVec<[u16; 128]> {
    match values {
        [] => return SmallVec::new(),
        [value] if !value.original_source_text.is_empty() => return value.original_source_text.iter().collect(),
        [first, .., last] => {
            if let Some(source) = ParserSource::covering(&first.original_source_text, &last.original_source_text) {
                return source.iter().collect();
            }
        }
        _ => {}
    }
    // NB: Without a shared source, insert comments where needed to keep adjacent tokens separate.
    SmallVec::from_vec(serialize_component_values_to_utf16(
        values,
        ComponentSerializationMode::Retokenize,
    ))
}

pub fn component_values_from_source<'a>(
    source: impl Into<TokenizerInput<'a>>,
) -> Result<smallvec::SmallVec<[ComponentValue; 8]>, ()> {
    let source = source.into();
    if let Some(name) = source.short_identifier() {
        return Ok(smallvec::smallvec![ComponentValue::identifier(name)]);
    }
    match filter_code_points(source).as_input() {
        TokenizerInput::Latin1(units) => consume_a_small_list_of_component_values(tokens_without_source(units)),
        TokenizerInput::Utf16(units) => consume_a_small_list_of_component_values(tokens_without_source(units)),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ComponentKind, ComponentSerializationMode, ComponentValueSlice, consume_a_counted_list_of_component_values,
        consume_a_list_of_component_values, serialize_component_values_into,
    };
    use crate::css_tokenizer::{ParserTokenKind, tokenize_for_parser};
    use crate::serialize::TextSink;

    fn parse(input: &str) -> Vec<super::ComponentValue> {
        consume_a_list_of_component_values(tokenize_for_parser(input.as_bytes())).unwrap()
    }

    fn utf16(value: &str) -> Box<[u16]> {
        value.encode_utf16().collect()
    }

    fn serialize(values: &[super::ComponentValue], mode: ComponentSerializationMode) -> Option<String> {
        let mut sink = TextSink::new();
        serialize_component_values_into(&mut sink, values, mode)
            .then(|| String::from_utf16(&sink.into_utf16()).unwrap())
    }

    #[test]
    fn retains_underlying_token_counts() {
        for (source, expected) in [
            ("", 0),
            ("a 1", 3),
            ("f([a])", 5),
            ("f([a", 5),
            ("[{}]", 4),
            (" f([a]) ", 7),
        ] {
            let values = consume_a_counted_list_of_component_values(tokenize_for_parser(source.as_bytes())).unwrap();
            assert_eq!(values.token_count, expected, "{source}");
            let trimmed = values.as_slice().trim_whitespace().to_owned();
            assert_eq!(
                trimmed.token_count,
                ComponentValueSlice::new(&trimmed[..]).token_count,
                "{source}"
            );
        }
    }

    #[test]
    fn consumes_nested_functions_and_blocks() {
        let values = parse("outer([inner({ value })]) tail");
        assert_eq!(values.len(), 3);
        assert_eq!(
            values[0].original_source_text.to_vec(),
            utf16("outer([inner({ value })])").as_ref()
        );
        let ComponentKind::Function { name, values } = &values[0].kind else {
            panic!("expected a function");
        };
        assert_eq!(name.as_ref(), utf16("outer").as_ref());
        let ComponentKind::SimpleBlock { values, .. } = &values[0].kind else {
            panic!("expected a square block");
        };
        let ComponentKind::Function { name, values } = &values[0].kind else {
            panic!("expected a nested function");
        };
        assert_eq!(name.as_ref(), utf16("inner").as_ref());
        let ComponentKind::SimpleBlock { values, .. } = &values[0].kind else {
            panic!("expected a nested curly block");
        };
        assert_eq!(values.len(), 3);
    }

    #[test]
    fn retains_bad_string_and_bad_url_tokens() {
        let values = parse("\"bad\n url(foo\"bar)");
        assert!(matches!(
            values[0].kind,
            ComponentKind::Token(ParserTokenKind::BadString)
        ));
        assert!(
            values
                .iter()
                .any(|value| matches!(value.kind, ComponentKind::Token(ParserTokenKind::BadUrl)))
        );
    }

    #[test]
    fn closes_unterminated_constructs_at_eof() {
        let values = parse("function([value");
        assert_eq!(values.len(), 1);
        assert_eq!(
            values[0].original_source_text.to_vec(),
            utf16("function([value").as_ref()
        );
        let ComponentKind::Function { values, .. } = &values[0].kind else {
            panic!("expected a function");
        };
        assert!(matches!(values[0].kind, ComponentKind::SimpleBlock { .. }));
    }

    #[test]
    fn serializes_component_values_in_each_mode() {
        let values = parse("a b 1.00PX url(value) [x 2.00PX]");
        assert_eq!(
            serialize(&values, ComponentSerializationMode::Normalized).as_deref(),
            Some("a b 1PX url(\"value\") [x 2PX]")
        );
        assert_eq!(
            serialize(&values, ComponentSerializationMode::PreserveNumericSource).as_deref(),
            Some("a b 1.00PX url(\"value\") [x 2PX]")
        );
        assert_eq!(
            serialize(&values, ComponentSerializationMode::Retokenize).as_deref(),
            Some("a b 1.00PX url(value) [x 2.00PX]")
        );

        let mut adjacent_identifiers = parse("a b");
        adjacent_identifiers.remove(1);
        assert_eq!(
            serialize(&adjacent_identifiers, ComponentSerializationMode::Normalized).as_deref(),
            Some("a/**/b")
        );

        let blocks = parse("(12/**/0) [12/**/0]");
        assert_eq!(blocks[0].original_source_text.to_vec(), utf16("(12/**/0)").as_ref());
        assert_eq!(blocks[2].original_source_text.to_vec(), utf16("[12/**/0]").as_ref());
    }

    #[test]
    fn retokenization_requires_complete_nested_source() {
        let values = parse("function([value");
        assert_eq!(
            serialize(&values, ComponentSerializationMode::Normalized).as_deref(),
            Some("function([value])")
        );
        assert_eq!(serialize(&values, ComponentSerializationMode::Retokenize), None);
    }
}
