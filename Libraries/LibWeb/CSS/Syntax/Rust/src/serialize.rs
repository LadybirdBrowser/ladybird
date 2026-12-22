/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::component_value::{ComponentSerializationMode, serialize_component_values_into};
use crate::css_tokenizer::TokenizerInput;
use libwebcommon_rust::infra::character_types::is_ascii_whitespace;
use std::fmt::Write;

/// A borrowed string's storage: ASCII bytes or UTF-16 code units.
pub enum StringUnits<'a> {
    Ascii(&'a [u8]),
    Utf16(&'a [u16]),
}

/// Calls `f` with a view of a Rust CSS string or a bound AK fly string.
pub fn with_fly_string_units<'a, R>(string: impl Into<TokenizerInput<'a>>, f: impl FnOnce(StringUnits) -> R) -> R {
    let units = match string.into() {
        TokenizerInput::Latin1(bytes) => StringUnits::Ascii(bytes),
        TokenizerInput::Utf16(units) => StringUnits::Utf16(units),
    };
    f(units)
}

/// Iterates the code points of UTF-16 units the way AK::Utf16View does: surrogate pairs decode
/// to their code point, and unpaired surrogates yield their own code unit value.
pub fn for_each_code_point_utf16(units: &[u16], mut f: impl FnMut(u32)) {
    let mut index = 0;
    while index < units.len() {
        let unit = units[index];
        if (0xD800..=0xDBFF).contains(&unit)
            && let Some(&next) = units.get(index + 1)
            && (0xDC00..=0xDFFF).contains(&next)
        {
            let code_point = 0x10000 + ((u32::from(unit) - 0xD800) << 10) + (u32::from(next) - 0xDC00);
            f(code_point);
            index += 2;
            continue;
        }
        f(u32::from(unit));
        index += 1;
    }
}

/// An ASCII-until-proven-otherwise text accumulator with the shape AK::Utf16String wants.
pub struct TextSink {
    ascii: Vec<u8>,
    utf16: Vec<u16>,
    is_ascii: bool,
}

impl Default for TextSink {
    fn default() -> Self {
        Self::new()
    }
}

impl TextSink {
    #[inline]
    pub fn new() -> Self {
        Self {
            ascii: Vec::new(),
            utf16: Vec::new(),
            is_ascii: true,
        }
    }

    /// Empties the sink and keeps its memory.
    fn clear(&mut self) {
        self.ascii.clear();
        self.utf16.clear();
        self.is_ascii = true;
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    #[inline]
    pub fn as_input(&self) -> TokenizerInput<'_> {
        if self.is_ascii {
            TokenizerInput::Latin1(&self.ascii)
        } else {
            TokenizerInput::Utf16(&self.utf16)
        }
    }

    /// The current length in code units.
    #[inline]
    pub fn len(&self) -> usize {
        if self.is_ascii {
            self.ascii.len()
        } else {
            self.utf16.len()
        }
    }

    fn promote_to_utf16(&mut self) {
        debug_assert!(self.is_ascii);
        self.utf16 = self.ascii.iter().map(|&byte| u16::from(byte)).collect();
        self.ascii = Vec::new();
        self.is_ascii = false;
    }

    #[inline]
    pub fn push_ascii(&mut self, text: &str) {
        debug_assert!(text.is_ascii());
        if self.is_ascii {
            self.ascii.extend_from_slice(text.as_bytes());
        } else {
            self.utf16.extend(text.bytes().map(u16::from));
        }
    }

    #[inline]
    pub fn push_code_unit(&mut self, unit: u16) {
        if self.is_ascii {
            if unit < 0x80 {
                self.ascii.push(unit as u8);
                return;
            }
            self.promote_to_utf16();
        }
        self.utf16.push(unit);
    }

    #[inline]
    pub fn push_string(&mut self, text: &ak::Utf16String) {
        match text.as_units() {
            ak::Utf16StringUnits::Ascii(bytes) | ak::Utf16StringUnits::Latin1(bytes) => {
                bytes.iter().for_each(|&byte| self.push_code_unit(u16::from(byte)));
            }
            ak::Utf16StringUnits::Utf16(units) => units.iter().for_each(|&unit| self.push_code_unit(unit)),
        }
    }

    #[inline]
    pub fn into_utf16_string(self) -> ak::Utf16String {
        if self.is_ascii {
            ak::Utf16String::from_ascii(&self.ascii)
        } else {
            ak::Utf16String::from_utf16(&self.utf16)
        }
    }

    #[inline]
    pub fn into_utf16(self) -> Vec<u16> {
        if self.is_ascii {
            self.ascii.into_iter().map(u16::from).collect()
        } else {
            self.utf16
        }
    }

    /// Appends one code point, encoding non-BMP code points as surrogate pairs. Values in the
    /// surrogate range append as a single (unpaired) code unit, matching AK's builders.
    #[inline]
    pub fn push_code_point(&mut self, code_point: u32) {
        if code_point < 0x10000 {
            self.push_code_unit(code_point as u16);
            return;
        }
        let value = code_point - 0x10000;
        self.push_code_unit(0xD800 + (value >> 10) as u16);
        self.push_code_unit(0xDC00 + (value & 0x3FF) as u16);
    }

    /// Appends another sink's contents.
    pub fn push_sink(&mut self, other: &TextSink) {
        if other.is_ascii {
            if self.is_ascii {
                self.ascii.extend_from_slice(&other.ascii);
            } else {
                self.utf16.extend(other.ascii.iter().map(|&byte| u16::from(byte)));
            }
            return;
        }
        if self.is_ascii {
            self.promote_to_utf16();
        }
        self.utf16.extend_from_slice(&other.utf16);
    }

    #[inline]
    pub fn is_ascii_whitespace(&self) -> bool {
        self.ascii
            .iter()
            .map(|&byte| u16::from(byte))
            .chain(self.utf16.iter().copied())
            .all(|unit| matches!(unit, 9..=13 | 32))
    }

    /// Content equality across storage representations.
    pub fn content_equals(&self, other: &TextSink) -> bool {
        match (self.is_ascii, other.is_ascii) {
            (true, true) => self.ascii == other.ascii,
            (false, false) => self.utf16 == other.utf16,
            (true, false) => {
                other.utf16.len() == self.ascii.len()
                    && self
                        .ascii
                        .iter()
                        .zip(&other.utf16)
                        .all(|(&byte, &unit)| u16::from(byte) == unit)
            }
            (false, true) => other.content_equals(self),
        }
    }

    #[inline]
    pub fn content_equals_ascii_case_insensitive(&self, other: &TextSink) -> bool {
        self.is_ascii && other.is_ascii && self.ascii.eq_ignore_ascii_case(&other.ascii)
    }

    #[inline]
    pub fn into_string(self) -> String {
        if self.is_ascii {
            // SAFETY: The ASCII representation contains only valid UTF-8.
            unsafe { String::from_utf8_unchecked(self.ascii) }
        } else {
            String::from_utf16_lossy(&self.utf16)
        }
    }
}

impl Write for TextSink {
    #[inline]
    fn write_str(&mut self, text: &str) -> std::fmt::Result {
        if text.is_ascii() {
            self.push_ascii(text);
        } else {
            text.chars()
                .for_each(|character| self.push_code_point(u32::from(character)));
        }
        Ok(())
    }
}

pub fn serialize_component_values_to_utf16(
    values: &[crate::component_value::ComponentValue],
    mode: ComponentSerializationMode,
) -> Vec<u16> {
    // NB: Most values are short, and the sink then grows once at most.
    let mut sink = TextSink::new();
    sink.ascii.reserve(64);
    if !serialize_component_values_into(&mut sink, values, mode) {
        sink = TextSink::new();
        assert!(serialize_component_values_into(
            &mut sink,
            values,
            ComponentSerializationMode::Normalized,
        ));
    }
    sink.into_utf16()
}

thread_local! {
    static SERIALIZATION_SINK: std::cell::Cell<Option<TextSink>> = const { std::cell::Cell::new(None) };
}

/// Serializes `values` into `out` in place of what it holds, with the memory of the last serialization of the thread
/// for the work in between.
pub fn serialize_component_values_into_utf16(
    values: &[crate::component_value::ComponentValue],
    mode: ComponentSerializationMode,
    out: &mut Vec<u16>,
) {
    let mut sink = SERIALIZATION_SINK.take().unwrap_or_default();
    sink.clear();
    if !serialize_component_values_into(&mut sink, values, mode) {
        sink.clear();
        assert!(serialize_component_values_into(
            &mut sink,
            values,
            ComponentSerializationMode::Normalized,
        ));
    }
    out.clear();
    if sink.is_ascii {
        out.extend(sink.ascii.iter().map(|&byte| u16::from(byte)));
    } else {
        out.extend_from_slice(&sink.utf16);
    }
    // NB: The thread keeps the memory for the next serialization, but not the memory of one very large one.
    if sink.ascii.capacity() <= 4096 && sink.utf16.capacity() <= 4096 {
        SERIALIZATION_SINK.set(Some(sink));
    }
}

pub fn normalized_component_values_equal(
    first: &[crate::component_value::ComponentValue],
    second: &[crate::component_value::ComponentValue],
) -> bool {
    let mut first_sink = TextSink::new();
    let mut second_sink = TextSink::new();
    assert!(serialize_component_values_into(
        &mut first_sink,
        first,
        ComponentSerializationMode::Normalized,
    ));
    assert!(serialize_component_values_into(
        &mut second_sink,
        second,
        ComponentSerializationMode::Normalized,
    ));
    first_sink.content_equals(&second_sink)
}

/// Whether two component value lists are the same text: their original text when both keep it, else their normalized
/// serialization.
pub fn component_values_text_equal(
    first: &[crate::component_value::ComponentValue],
    second: &[crate::component_value::ComponentValue],
) -> bool {
    if keeps_source_text(first) && keeps_source_text(second) {
        source_texts_equal(first, second)
    } else {
        normalized_component_values_equal(first, second)
    }
}

/// Whether every token of component values, and the opening and closing of every function and block, keeps its text.
fn keeps_source_text(values: &[crate::component_value::ComponentValue]) -> bool {
    use crate::component_value::ComponentKind;
    values.iter().all(|value| match &value.kind {
        ComponentKind::Token(_) => !value.original_source_text.is_empty(),
        ComponentKind::Function { values, .. } | ComponentKind::SimpleBlock { values, .. } => {
            value.opening_source_length != 0
                && value.closing_source_length != 0
                && value.opening_source_length + value.closing_source_length <= value.original_source_text.len()
                && keeps_source_text(values)
        }
    })
}

/// Whether component values that keep their text are the same tokens, each spelled the same. A function or block
/// compares its own opening and closing text, and the values it holds now, which substitution may have replaced.
fn source_texts_equal(
    first: &[crate::component_value::ComponentValue],
    second: &[crate::component_value::ComponentValue],
) -> bool {
    use crate::component_value::{ComponentKind, ComponentValue};
    fn opening(value: &ComponentValue) -> impl Iterator<Item = u16> + '_ {
        value.original_source_text.iter().take(value.opening_source_length)
    }
    fn closing(value: &ComponentValue) -> impl Iterator<Item = u16> + '_ {
        let length = value.original_source_text.len();
        value
            .original_source_text
            .iter()
            .skip(length - value.closing_source_length)
    }
    first.len() == second.len()
        && first
            .iter()
            .zip(second)
            .all(|(first, second)| match (&first.kind, &second.kind) {
                (ComponentKind::Token(_), ComponentKind::Token(_)) => {
                    first.original_source_text.iter().eq(second.original_source_text.iter())
                }
                (
                    ComponentKind::Function {
                        values: first_values, ..
                    },
                    ComponentKind::Function {
                        values: second_values, ..
                    },
                )
                | (
                    ComponentKind::SimpleBlock {
                        values: first_values, ..
                    },
                    ComponentKind::SimpleBlock {
                        values: second_values, ..
                    },
                ) => {
                    opening(first).eq(opening(second))
                        && closing(first).eq(closing(second))
                        && source_texts_equal(first_values, second_values)
                }
                _ => false,
            })
}

pub fn trim_ascii_whitespace_start(value: &[u16]) -> &[u16] {
    let start = value
        .iter()
        .position(|unit| !is_ascii_whitespace(*unit))
        .unwrap_or(value.len());
    &value[start..]
}

/// Serializes UTF-16 text as a CSS string token's source text.
pub fn serialize_string(value: &[u16]) -> Vec<u16> {
    let mut sink = TextSink::new();
    serialize_a_string(&mut sink, &StringUnits::Utf16(value));
    sink.into_utf16()
}

/// https://www.w3.org/TR/cssom-1/#escape-a-character
fn escape_a_character(sink: &mut TextSink, code_point: u32) {
    sink.push_ascii("\\");
    sink.push_code_point(code_point);
}

/// https://www.w3.org/TR/cssom-1/#escape-a-character-as-code-point
fn escape_a_character_as_code_point(sink: &mut TextSink, code_point: u32) {
    sink.push_ascii(&format!("\\{code_point:x} "));
}

/// https://www.w3.org/TR/cssom-1/#serialize-an-identifier
pub fn serialize_an_identifier(sink: &mut TextSink, ident: &StringUnits) {
    let mut code_points = smallvec::SmallVec::<[u32; 48]>::new();
    match ident {
        StringUnits::Ascii(bytes) => code_points.extend(bytes.iter().map(|&byte| u32::from(byte))),
        StringUnits::Utf16(units) => for_each_code_point_utf16(units, |code_point| code_points.push(code_point)),
    }

    let first_character = code_points.first().copied().unwrap_or(0);
    for (character_index, &character) in code_points.iter().enumerate() {
        // If the character is NULL (U+0000), then the REPLACEMENT CHARACTER (U+FFFD).
        if character == 0 {
            sink.push_code_point(0xFFFD);
            continue;
        }
        // If the character is in the range [\1-\1f] (U+0001 to U+001F) or is U+007F,
        // then the character escaped as code point.
        if (0x0001..=0x001F).contains(&character) || character == 0x007F {
            escape_a_character_as_code_point(sink, character);
            continue;
        }
        // If the character is the first character and is in the range [0-9],
        // then the character escaped as code point.
        if character_index == 0 && is_ascii_digit_code_point(character) {
            escape_a_character_as_code_point(sink, character);
            continue;
        }
        // If the character is the second character and is in the range [0-9]
        // and the first character is a "-", then the character escaped as code point.
        if character_index == 1 && first_character == u32::from(b'-') && is_ascii_digit_code_point(character) {
            escape_a_character_as_code_point(sink, character);
            continue;
        }
        // If the character is the first character and is a "-", and there is no second
        // character, then the escaped character.
        if character_index == 0 && character == u32::from(b'-') && code_points.len() == 1 {
            escape_a_character(sink, character);
            continue;
        }
        // If the character is greater than or equal to U+0080, is "-" or "_", or is in one of
        // the ranges [0-9], [A-Z], or [a-z], then the character itself.
        if character >= 0x0080
            || character == u32::from(b'-')
            || character == u32::from(b'_')
            || is_ascii_digit_code_point(character)
            || (u32::from(b'A')..=u32::from(b'Z')).contains(&character)
            || (u32::from(b'a')..=u32::from(b'z')).contains(&character)
        {
            sink.push_code_point(character);
            continue;
        }
        // Otherwise, the escaped character.
        escape_a_character(sink, character);
    }
}

fn is_ascii_digit_code_point(code_point: u32) -> bool {
    (u32::from(b'0')..=u32::from(b'9')).contains(&code_point)
}

/// https://www.w3.org/TR/cssom-1/#serialize-a-string
pub fn serialize_a_string(sink: &mut TextSink, string: &StringUnits) {
    sink.push_ascii("\"");
    let mut emit = |character: u32| {
        // If the character is NULL (U+0000), then the REPLACEMENT CHARACTER (U+FFFD).
        if character == 0 {
            sink.push_code_point(0xFFFD);
            return;
        }
        // If the character is in the range [\1-\1f] (U+0001 to U+001F) or is U+007F,
        // the character escaped as code point.
        if (0x0001..=0x001F).contains(&character) || character == 0x007F {
            escape_a_character_as_code_point(sink, character);
            return;
        }
        // If the character is '"' (U+0022) or "\" (U+005C), the escaped character.
        if character == 0x0022 || character == 0x005C {
            escape_a_character(sink, character);
            return;
        }
        // Otherwise, the character itself.
        sink.push_code_point(character);
    };
    match string {
        StringUnits::Ascii(bytes) => bytes.iter().for_each(|&byte| emit(u32::from(byte))),
        StringUnits::Utf16(units) => for_each_code_point_utf16(units, emit),
    }
    sink.push_ascii("\"");
}

/// Serializes a sink's accumulated contents with the serialize-a-string rules.
pub fn serialize_a_string_sink(sink: &mut TextSink, contents: &TextSink) {
    if contents.is_ascii {
        serialize_a_string(sink, &StringUnits::Ascii(&contents.ascii));
    } else {
        serialize_a_string(sink, &StringUnits::Utf16(&contents.utf16));
    }
}

/// Transfers a native `AK::Utf16String` ownership reference without copying.
pub fn sink_into_raw(sink: TextSink) -> usize {
    let string = if sink.is_ascii {
        // SAFETY: The ASCII representation is valid UTF-8.
        let text = unsafe { str::from_utf8_unchecked(&sink.ascii) };
        ak::Utf16String::from_utf8(text)
    } else {
        ak::Utf16String::from_utf16(&sink.utf16)
    };
    string.into_raw()
}
