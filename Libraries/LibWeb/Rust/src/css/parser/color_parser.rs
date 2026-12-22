/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! CSS color value parsing, mirroring ValueParsing.cpp's color parsers.

use crate::css::calc::{FfiNumericType, simplify_parsed_calculation};
use crate::css::color_conversion;
use crate::css::color_resolution::system_color_for_keyword;
use crate::css::css_enums::{
    channel_keyword, hue_interpolation_method, keyword, keyword_from_ascii_case_insensitive,
    keyword_to_channel_keyword, keyword_to_hue_interpolation_method, keyword_to_polar_color_space,
    keyword_to_rectangular_color_space, rectangular_color_space,
};
use crate::css::css_string::CssString;
use crate::css::css_tokenizer::{CssNumberType, ParserTokenKind, TokenizerInput};
use crate::css::named_colors::named_color_from_name;
use crate::css::parser::calc_parser::{CalcParseError, CalcParserContext, parse_a_calc_function_node};
use crate::css::parser::component_value::{ComponentKind, ComponentValue};
use crate::css::parser::token_stream::TokenStream;
use crate::css::style_value::{
    CalculatedPayload, ColorFunctionPayload, ColorMixPayload, LightDarkPayload, StyleValueBox,
};
use crate::css::style_value::{
    ColorBase, RetainedNumericRangeList, RetainedStyleValueData, RetainedStyleValueDataList, StyleValueData,
};

use super::value_parser::{ParseContext, context_allows_random_functions, equals_ascii_case_insensitive};
use crate::css::value_codes::*;

#[derive(Clone, Copy, PartialEq, Eq)]
enum NumericKind {
    Angle,
    Number,
    Percentage,
}

struct ParsedNumeric {
    value: StyleValueData,
    kind: NumericKind,
}

fn color_base(color_type: Option<u8>, syntax: u8) -> ColorBase {
    ColorBase {
        has_color_type: color_type.is_some(),
        color_type: color_type.unwrap_or(0),
        color_syntax: syntax,
    }
}

fn retained(value: StyleValueData) -> RetainedStyleValueData {
    // NB: Shared, so the channels of colors written with whole numbers allocate nothing of their own.
    RetainedStyleValueData::from_arc(crate::css::style_value::shared_style_value(value))
}

fn retained_optional(value: Option<StyleValueData>) -> RetainedStyleValueData {
    value.map_or_else(RetainedStyleValueData::none, retained)
}

fn make_color_function(
    color_type: u8,
    channels: [StyleValueData; 3],
    alpha: Option<StyleValueData>,
    syntax: u8,
    name: Option<CssString>,
    origin_color: Option<StyleValueData>,
) -> StyleValueData {
    let [channel_0, channel_1, channel_2] = channels;
    StyleValueData::ColorFunction(StyleValueBox::new(ColorFunctionPayload {
        color_base: color_base(Some(color_type), syntax),
        channel_0: retained(channel_0),
        channel_1: retained(channel_1),
        channel_2: retained(channel_2),
        alpha: retained_optional(alpha),
        has_name: name.is_some(),
        name: name.unwrap_or_else(CssString::none),
        origin_color: retained_optional(origin_color),
    }))
}

pub(crate) fn make_legacy_color(rgba: [u8; 4], name: Option<&[u16]>) -> StyleValueData {
    make_color_function(
        color_conversion::RGB,
        [
            StyleValueData::Number {
                value: f64::from(rgba[0]),
            },
            StyleValueData::Number {
                value: f64::from(rgba[1]),
            },
            StyleValueData::Number {
                value: f64::from(rgba[2]),
            },
        ],
        Some(StyleValueData::Number {
            value: f64::from(rgba[3]) / 255.0,
        }),
        COLOR_SYNTAX_LEGACY,
        name.map(CssString::from_utf16),
        None,
    )
}

fn hex_nibble(value: u16) -> Option<u8> {
    match value {
        value if value == u16::from(b'0') || (u16::from(b'1')..=u16::from(b'9')).contains(&value) => {
            Some(u8::try_from(value - u16::from(b'0')).ok()?)
        }
        value if (u16::from(b'a')..=u16::from(b'f')).contains(&value) => {
            Some(10 + u8::try_from(value - u16::from(b'a')).ok()?)
        }
        value if (u16::from(b'A')..=u16::from(b'F')).contains(&value) => {
            Some(10 + u8::try_from(value - u16::from(b'A')).ok()?)
        }
        _ => None,
    }
}

fn parse_hex_color(value: &[u16]) -> Option<[u8; 4]> {
    let pair = |high, low| Some(hex_nibble(high)? << 4 | hex_nibble(low)?);
    match value {
        [r, g, b] => Some([hex_nibble(*r)? * 17, hex_nibble(*g)? * 17, hex_nibble(*b)? * 17, 255]),
        [r, g, b, a] => Some([
            hex_nibble(*r)? * 17,
            hex_nibble(*g)? * 17,
            hex_nibble(*b)? * 17,
            hex_nibble(*a)? * 17,
        ]),
        [r0, r1, g0, g1, b0, b1] => Some([pair(*r0, *r1)?, pair(*g0, *g1)?, pair(*b0, *b1)?, 255]),
        [r0, r1, g0, g1, b0, b1, a0, a1] => Some([pair(*r0, *r1)?, pair(*g0, *g1)?, pair(*b0, *b1)?, pair(*a0, *a1)?]),
        _ => None,
    }
}

fn trim_css_whitespace(mut input: TokenizerInput<'_>) -> TokenizerInput<'_> {
    let is_whitespace = |code_unit| matches!(code_unit, b' ' | b'\n' | b'\t' | b'\x0c' | b'\r');
    let mut start = 0;
    while start < input.len() && u8::try_from(input.code_unit_at(start)).is_ok_and(is_whitespace) {
        start += 1;
    }
    let mut end = input.len();
    while end > start && u8::try_from(input.code_unit_at(end - 1)).is_ok_and(is_whitespace) {
        end -= 1;
    }
    input = input.slice(start..end);
    input
}

fn input_equals_ascii_case_insensitive(input: TokenizerInput<'_>, expected: &[u8]) -> bool {
    input.len() == expected.len()
        && (0..input.len()).zip(expected).all(|(index, &right)| {
            u8::try_from(input.code_unit_at(index)).is_ok_and(|left| left.eq_ignore_ascii_case(&right))
        })
}

fn parse_fast_number(input: TokenizerInput<'_>) -> Option<f64> {
    // NB: FastColorParsing.cpp used AK::parse_number<double>() after validating the
    // CSS number syntax. Keep short numbers on the stack and let longer inputs use
    // the full parser rather than allocating in this fast path.
    const MAX_FAST_NUMBER_LENGTH: usize = 64;
    if input.is_empty() || input.len() > MAX_FAST_NUMBER_LENGTH {
        return None;
    }
    let is_ascii_digit = |code_unit| (u16::from(b'0')..=u16::from(b'9')).contains(&code_unit);

    let mut offset = 0;
    let mut is_negative = false;
    if matches!(input.code_unit_at(offset), code_unit if code_unit == u16::from(b'+') || code_unit == u16::from(b'-')) {
        is_negative = input.code_unit_at(offset) == u16::from(b'-');
        offset += 1;
        if offset == input.len() {
            return None;
        }
    }

    let digits_start = offset;
    let mut has_digits = false;
    while offset < input.len() && is_ascii_digit(input.code_unit_at(offset)) {
        has_digits = true;
        offset += 1;
    }
    if offset == input.len() && offset - digits_start <= 9 {
        let mut integer = 0_u32;
        for index in digits_start..offset {
            integer = integer * 10 + u32::from(input.code_unit_at(index) - u16::from(b'0'));
        }
        let integer = f64::from(integer);
        return Some(if is_negative { -integer } else { integer });
    }

    if offset < input.len() && input.code_unit_at(offset) == u16::from(b'.') {
        offset += 1;
        if offset == input.len() || !is_ascii_digit(input.code_unit_at(offset)) {
            return None;
        }
        while offset < input.len() && is_ascii_digit(input.code_unit_at(offset)) {
            offset += 1;
        }
    } else if !has_digits {
        return None;
    }

    if offset < input.len()
        && u8::try_from(input.code_unit_at(offset)).is_ok_and(|code_unit| code_unit.eq_ignore_ascii_case(&b'e'))
    {
        offset += 1;
        if offset < input.len()
            && matches!(input.code_unit_at(offset), code_unit if code_unit == u16::from(b'+') || code_unit == u16::from(b'-'))
        {
            offset += 1;
        }
        if offset == input.len() || !is_ascii_digit(input.code_unit_at(offset)) {
            return None;
        }
        while offset < input.len() && is_ascii_digit(input.code_unit_at(offset)) {
            offset += 1;
        }
    }
    if offset != input.len() {
        return None;
    }

    let mut bytes = [0; MAX_FAST_NUMBER_LENGTH];
    for (index, byte) in bytes.iter_mut().enumerate().take(input.len()) {
        *byte = u8::try_from(input.code_unit_at(index)).ok()?;
    }
    let number = std::str::from_utf8(&bytes[..input.len()]).ok()?.parse::<f64>().ok()?;
    number.is_finite().then_some(number)
}

fn parse_fast_legacy_rgb_component(input: TokenizerInput<'_>) -> Option<(f64, bool)> {
    let mut input = trim_css_whitespace(input);
    if input.is_empty() {
        return None;
    }
    let is_percentage = input.code_unit_at(input.len() - 1) == u16::from(b'%');
    if is_percentage {
        input = input.slice(0..input.len() - 1);
    }
    Some((parse_fast_number(input)?, is_percentage))
}

fn fast_color_byte(value: f64, is_percentage: bool) -> u8 {
    let value = if is_percentage { value * 255.0 / 100.0 } else { value };
    value.clamp(0.0, 255.0).round() as u8
}

fn parse_fast_legacy_rgb_color(input: TokenizerInput<'_>) -> Option<[u8; 4]> {
    let function_name_length = if input.len() >= 4 && input_equals_ascii_case_insensitive(input.slice(0..4), b"rgb(") {
        4
    } else if input.len() >= 5 && input_equals_ascii_case_insensitive(input.slice(0..5), b"rgba(") {
        5
    } else {
        return None;
    };
    if input.code_unit_at(input.len() - 1) != u16::from(b')') {
        return None;
    }

    let mut component_ranges = [(0, 0); 4];
    let mut component_count = 0;
    let mut component_start = function_name_length;
    for index in function_name_length..input.len() - 1 {
        if input.code_unit_at(index) != u16::from(b',') {
            continue;
        }
        if component_count == component_ranges.len() {
            return None;
        }
        component_ranges[component_count] = (component_start, index);
        component_count += 1;
        component_start = index + 1;
    }
    if component_count == component_ranges.len() {
        return None;
    }
    component_ranges[component_count] = (component_start, input.len() - 1);
    component_count += 1;
    if !matches!(component_count, 3 | 4) {
        return None;
    }

    let mut components = [(0.0, false); 4];
    for index in 0..component_count {
        let (start, end) = component_ranges[index];
        components[index] = parse_fast_legacy_rgb_component(input.slice(start..end))?;
    }
    if components[0].1 != components[1].1 || components[0].1 != components[2].1 {
        return None;
    }

    let alpha = if component_count == 4 {
        let (value, is_percentage) = components[3];
        let value = if is_percentage { value / 100.0 } else { value };
        (value * 255.0).clamp(0.0, 255.0).round() as u8
    } else {
        255
    };
    Some([
        fast_color_byte(components[0].0, components[0].1),
        fast_color_byte(components[1].0, components[1].1),
        fast_color_byte(components[2].0, components[2].1),
        alpha,
    ])
}

pub(crate) fn parse_simple_color(input: TokenizerInput<'_>) -> Option<[u8; 4]> {
    let input = trim_css_whitespace(input);
    if input.is_empty() {
        return None;
    }
    if input.code_unit_at(0) == u16::from(b'#') {
        let digits = input.slice(1..input.len());
        let mut utf16_digits = [0; 8];
        if digits.len() > utf16_digits.len() {
            return None;
        }
        for (index, digit) in utf16_digits.iter_mut().enumerate().take(digits.len()) {
            *digit = digits.code_unit_at(index);
        }
        return parse_hex_color(&utf16_digits[..digits.len()]);
    }
    if input_equals_ascii_case_insensitive(input, b"transparent") {
        return Some([0, 0, 0, 0]);
    }
    if let Some(color) = parse_fast_legacy_rgb_color(input) {
        return Some(color);
    }
    named_color_from_name(input)
}

fn quirky_hex_digits(component: &ComponentValue) -> Option<Vec<u16>> {
    match &component.kind {
        ComponentKind::Token(ParserTokenKind::Ident(identifier)) => Some(identifier.to_vec()),
        ComponentKind::Token(
            ParserTokenKind::Number { value, number_type }
            | ParserTokenKind::Dimension {
                value,
                number_type,
                unit: _,
            },
        ) if *number_type != CssNumberType::Number && *value >= 0.0 && *value <= i64::MAX as f64 => {
            let mut serialization = format!("{}", *value as i64).encode_utf16().collect::<Vec<_>>();
            if let ComponentKind::Token(ParserTokenKind::Dimension { unit, .. }) = &component.kind {
                serialization.extend_from_slice(unit);
            }
            while serialization.len() < 6 {
                serialization.insert(0, u16::from(b'0'));
            }
            Some(serialization)
        }
        _ => None,
    }
}

fn allowed_channels(channels: &[u8]) -> u64 {
    channels
        .iter()
        .chain([channel_keyword::ALPHA].iter())
        .fold(0, |bits, channel| bits | (1 << channel))
}

fn parse_calculated_numeric(
    context: &ParseContext,
    property: u16,
    value: &ComponentValue,
    allowed_color_channels: u64,
    accepted: &[NumericKind],
    accepted_range: (f64, f64),
) -> Option<ParsedNumeric> {
    let (name, values) = value.function()?;
    let root = match parse_a_calc_function_node(
        name,
        values,
        CalcParserContext {
            percentages_resolve_as: None,
            allow_percentages: accepted.contains(&NumericKind::Percentage),
            property,
            random_function_index: context.random_function_index,
            allowed_color_channels,
            allow_size_keyword: false,
            allow_random_functions: context_allows_random_functions(context),
            parse_context: Some(context),
        },
    ) {
        Ok(root) => root,
        Err(CalcParseError::Invalid | CalcParseError::NotHandled) => return None,
    };
    let (root, numeric_type) = simplify_parsed_calculation(root, None)?;
    let kind = accepted.iter().copied().find(|kind| match kind {
        NumericKind::Angle => numeric_type.matches_dimension(1, None),
        NumericKind::Number => numeric_type.matches_number(None),
        NumericKind::Percentage => numeric_type.matches_percentage(),
    })?;
    let value_type = match kind {
        NumericKind::Angle => VALUE_TYPE_ANGLE,
        NumericKind::Number => VALUE_TYPE_NUMBER,
        NumericKind::Percentage => VALUE_TYPE_PERCENTAGE,
    };
    Some(ParsedNumeric {
        value: StyleValueData::Calculated(StyleValueBox::new(CalculatedPayload {
            rust_calculation: crate::css::calc::CalcNodeHandle::from_arc(root),
            resolve_as_is_number: false,
            resolve_as_base: 0,
            resolved_type: FfiNumericType::from_calc(Some(numeric_type)),
            has_percentages_resolve_as: false,
            percentages_resolve_as: 0,
            resolve_numbers_as_integers: false,
            accepted_ranges: RetainedNumericRangeList::from_single_numeric_range(
                value_type,
                accepted_range.0,
                accepted_range.1,
            ),
        })),
        kind,
    })
}

fn parse_numeric(
    context: &ParseContext,
    property: u16,
    stream: &mut TokenStream<'_>,
    allowed_color_channels: u64,
    accepted: &[NumericKind],
    allow_none: bool,
) -> Option<ParsedNumeric> {
    stream.discard_whitespace();
    let value = stream.next_token();
    if let Some(identifier) = value.ident() {
        if allow_none && equals_ascii_case_insensitive(identifier, b"none") {
            let keyword = keyword_from_ascii_case_insensitive(identifier)?;
            stream.discard_a_token();
            return Some(ParsedNumeric {
                value: StyleValueData::Keyword { keyword },
                kind: NumericKind::Number,
            });
        }
        if let Some(keyword) = keyword_from_ascii_case_insensitive(identifier)
            && let Some(channel) = keyword_to_channel_keyword(keyword)
            && allowed_color_channels & (1 << channel) != 0
        {
            stream.discard_a_token();
            return Some(ParsedNumeric {
                value: StyleValueData::Keyword { keyword },
                kind: NumericKind::Number,
            });
        }
    }
    if accepted.contains(&NumericKind::Number)
        && let Some(value) = super::value_parser::parse_tree_counting_value(context, value, 0)
    {
        stream.discard_a_token();
        return Some(ParsedNumeric {
            value,
            kind: NumericKind::Number,
        });
    }
    let parsed = match &value.kind {
        ComponentKind::Token(ParserTokenKind::Number { value, .. }) if accepted.contains(&NumericKind::Number) => {
            Some(ParsedNumeric {
                value: StyleValueData::Number {
                    value: value.clamp(f32::MIN as f64, f32::MAX as f64),
                },
                kind: NumericKind::Number,
            })
        }
        ComponentKind::Token(ParserTokenKind::Percentage { value, .. })
            if accepted.contains(&NumericKind::Percentage) =>
        {
            Some(ParsedNumeric {
                value: StyleValueData::Percentage {
                    value: value.clamp(f32::MIN as f64, f32::MAX as f64),
                },
                kind: NumericKind::Percentage,
            })
        }
        ComponentKind::Token(ParserTokenKind::Dimension { value, unit, .. })
            if accepted.contains(&NumericKind::Angle) =>
        {
            let unit = ["deg", "grad", "rad", "turn"]
                .iter()
                .position(|name| equals_ascii_case_insensitive(unit, name.as_bytes()))?;
            Some(ParsedNumeric {
                value: StyleValueData::Angle {
                    value: value.clamp(f32::MIN as f64, f32::MAX as f64),
                    unit: u8::try_from(unit).ok()?,
                },
                kind: NumericKind::Angle,
            })
        }
        ComponentKind::Function { .. } => parse_calculated_numeric(
            context,
            property,
            value,
            allowed_color_channels,
            accepted,
            (f32::MIN as f64, f32::MAX as f64),
        ),
        _ => None,
    }?;
    stream.discard_a_token();
    Some(parsed)
}

fn parse_number_percentage_none(
    context: &ParseContext,
    property: u16,
    stream: &mut TokenStream<'_>,
    allowed_color_channels: u64,
) -> Option<ParsedNumeric> {
    parse_numeric(
        context,
        property,
        stream,
        allowed_color_channels,
        &[NumericKind::Number, NumericKind::Percentage],
        true,
    )
}

fn parse_hue_none(
    context: &ParseContext,
    property: u16,
    stream: &mut TokenStream<'_>,
    allowed_color_channels: u64,
) -> Option<ParsedNumeric> {
    parse_numeric(
        context,
        property,
        stream,
        allowed_color_channels,
        &[NumericKind::Angle, NumericKind::Number],
        true,
    )
}

fn parse_alpha(
    context: &ParseContext,
    property: u16,
    stream: &mut TokenStream<'_>,
    allowed_color_channels: u64,
) -> Option<StyleValueData> {
    stream.discard_whitespace();
    if !stream.next_token().is_delim(b'/') {
        return None;
    }
    stream.discard_a_token();
    Some(parse_number_percentage_none(context, property, stream, allowed_color_channels)?.value)
}

fn parse_relative_origin(
    context: &ParseContext,
    property: u16,
    stream: &mut TokenStream<'_>,
    allow_quirky_color: bool,
) -> Result<Option<StyleValueData>, ()> {
    stream.discard_whitespace();
    if !stream
        .next_token()
        .ident()
        .is_some_and(|identifier| equals_ascii_case_insensitive(identifier, b"from"))
    {
        return Ok(None);
    }
    stream.discard_a_token();
    stream.discard_whitespace();
    parse_color_value(context, property, stream, allow_quirky_color)
        .map(Some)
        .ok_or(())
}

fn parse_rgb_or_hsl(
    context: &ParseContext,
    property: u16,
    name: &[u16],
    values: &[ComponentValue],
) -> Option<StyleValueData> {
    let is_rgb = equals_ascii_case_insensitive(name, b"rgb") || equals_ascii_case_insensitive(name, b"rgba");
    let is_hsl = equals_ascii_case_insensitive(name, b"hsl") || equals_ascii_case_insensitive(name, b"hsla");
    if !is_rgb && !is_hsl {
        return None;
    }
    let mut stream = TokenStream::new(values);
    let origin_color = parse_relative_origin(context, property, &mut stream, false).ok()?;
    let channels = if is_rgb {
        [channel_keyword::R, channel_keyword::G, channel_keyword::B]
    } else {
        [channel_keyword::H, channel_keyword::S, channel_keyword::L]
    };
    let allowed = origin_color.as_ref().map_or(0, |_| allowed_channels(&channels));
    let first = if is_rgb {
        parse_number_percentage_none(context, property, &mut stream, allowed)?
    } else {
        parse_hue_none(context, property, &mut stream, allowed)?
    };
    stream.discard_whitespace();
    let legacy = origin_color.is_none() && stream.next_token().is_comma();
    let (second, third, alpha) = if legacy {
        if matches!(first.value, StyleValueData::Keyword { .. }) {
            return None;
        }
        stream.discard_a_token();
        let second = parse_numeric(
            context,
            property,
            &mut stream,
            0,
            if is_rgb {
                &[NumericKind::Number, NumericKind::Percentage]
            } else {
                &[NumericKind::Percentage]
            },
            false,
        )?;
        stream.discard_whitespace();
        if !stream.next_token().is_comma() {
            return None;
        }
        stream.discard_a_token();
        let third = parse_numeric(
            context,
            property,
            &mut stream,
            0,
            if is_rgb {
                &[NumericKind::Number, NumericKind::Percentage]
            } else {
                &[NumericKind::Percentage]
            },
            false,
        )?;
        if is_rgb && (first.kind != second.kind || first.kind != third.kind) {
            return None;
        }
        stream.discard_whitespace();
        let alpha = if stream.has_next_token() {
            if !stream.next_token().is_comma() {
                return None;
            }
            stream.discard_a_token();
            Some(
                parse_numeric(
                    context,
                    property,
                    &mut stream,
                    0,
                    &[NumericKind::Number, NumericKind::Percentage],
                    false,
                )?
                .value,
            )
        } else {
            None
        };
        (second.value, third.value, alpha)
    } else {
        let second = parse_number_percentage_none(context, property, &mut stream, allowed)?.value;
        let third = parse_number_percentage_none(context, property, &mut stream, allowed)?.value;
        stream.discard_whitespace();
        let alpha = if stream.has_next_token() {
            Some(parse_alpha(context, property, &mut stream, allowed)?)
        } else {
            None
        };
        (second, third, alpha)
    };
    stream.discard_whitespace();
    if stream.has_next_token() {
        return None;
    }
    Some(make_color_function(
        if is_rgb {
            color_conversion::RGB
        } else {
            color_conversion::HSL
        },
        [first.value, second, third],
        alpha,
        if legacy {
            COLOR_SYNTAX_LEGACY
        } else {
            COLOR_SYNTAX_MODERN
        },
        None,
        origin_color,
    ))
}

fn parse_modern_function(
    context: &ParseContext,
    property: u16,
    name: &[u16],
    values: &[ComponentValue],
    allow_quirky_color: bool,
) -> Option<StyleValueData> {
    let (color_type, hue_channel, channels) = if equals_ascii_case_insensitive(name, b"hwb") {
        (
            color_conversion::HWB,
            true,
            [channel_keyword::H, channel_keyword::W, channel_keyword::B],
        )
    } else if equals_ascii_case_insensitive(name, b"lab") {
        (
            color_conversion::LAB,
            false,
            [channel_keyword::L, channel_keyword::A, channel_keyword::B],
        )
    } else if equals_ascii_case_insensitive(name, b"oklab") {
        (
            color_conversion::OKLAB,
            false,
            [channel_keyword::L, channel_keyword::A, channel_keyword::B],
        )
    } else if equals_ascii_case_insensitive(name, b"lch") {
        (
            color_conversion::LCH,
            true,
            [channel_keyword::L, channel_keyword::C, channel_keyword::H],
        )
    } else if equals_ascii_case_insensitive(name, b"oklch") {
        (
            color_conversion::OKLCH,
            true,
            [channel_keyword::L, channel_keyword::C, channel_keyword::H],
        )
    } else {
        return None;
    };
    let mut stream = TokenStream::new(values);
    let origin_color = parse_relative_origin(context, property, &mut stream, allow_quirky_color).ok()?;
    let allowed = origin_color.as_ref().map_or(0, |_| allowed_channels(&channels));
    let first = if hue_channel && color_type == color_conversion::HWB {
        parse_hue_none(context, property, &mut stream, allowed)?.value
    } else {
        parse_number_percentage_none(context, property, &mut stream, allowed)?.value
    };
    let second = parse_number_percentage_none(context, property, &mut stream, allowed)?.value;
    let third = if hue_channel && color_type != color_conversion::HWB {
        parse_hue_none(context, property, &mut stream, allowed)?.value
    } else {
        parse_number_percentage_none(context, property, &mut stream, allowed)?.value
    };
    stream.discard_whitespace();
    let alpha = if stream.has_next_token() {
        Some(parse_alpha(context, property, &mut stream, allowed)?)
    } else {
        None
    };
    stream.discard_whitespace();
    if stream.has_next_token() {
        return None;
    }
    Some(make_color_function(
        color_type,
        [first, second, third],
        alpha,
        COLOR_SYNTAX_MODERN,
        None,
        origin_color,
    ))
}

fn color_function_type(name: &[u16]) -> Option<(u8, [u8; 3])> {
    let rgb = [channel_keyword::R, channel_keyword::G, channel_keyword::B];
    let xyz = [channel_keyword::X, channel_keyword::Y, channel_keyword::Z];
    if equals_ascii_case_insensitive(name, b"srgb") {
        Some((color_conversion::SRGB, rgb))
    } else if equals_ascii_case_insensitive(name, b"srgb-linear") {
        Some((color_conversion::SRGB_LINEAR, rgb))
    } else if equals_ascii_case_insensitive(name, b"display-p3") {
        Some((color_conversion::DISPLAY_P3, rgb))
    } else if equals_ascii_case_insensitive(name, b"display-p3-linear") {
        Some((color_conversion::DISPLAY_P3_LINEAR, rgb))
    } else if equals_ascii_case_insensitive(name, b"a98-rgb") {
        Some((color_conversion::A98_RGB, rgb))
    } else if equals_ascii_case_insensitive(name, b"prophoto-rgb") {
        Some((color_conversion::PROPHOTO_RGB, rgb))
    } else if equals_ascii_case_insensitive(name, b"rec2020") {
        Some((color_conversion::REC2020, rgb))
    } else if equals_ascii_case_insensitive(name, b"xyz-d50") {
        Some((color_conversion::XYZ_D50, xyz))
    } else if equals_ascii_case_insensitive(name, b"xyz") || equals_ascii_case_insensitive(name, b"xyz-d65") {
        Some((color_conversion::XYZ_D65, xyz))
    } else {
        None
    }
}

fn parse_color_function(context: &ParseContext, property: u16, values: &[ComponentValue]) -> Option<StyleValueData> {
    let mut stream = TokenStream::new(values);
    let origin_color = parse_relative_origin(context, property, &mut stream, false).ok()?;
    stream.discard_whitespace();
    let space_name = stream.next_token().ident()?;
    let (color_type, channels) = color_function_type(space_name)?;
    stream.discard_a_token();
    let allowed = origin_color.as_ref().map_or(0, |_| allowed_channels(&channels));
    let channel_0 = parse_number_percentage_none(context, property, &mut stream, allowed)?.value;
    let channel_1 = parse_number_percentage_none(context, property, &mut stream, allowed)?.value;
    let channel_2 = parse_number_percentage_none(context, property, &mut stream, allowed)?.value;
    stream.discard_whitespace();
    let alpha = if stream.has_next_token() {
        Some(parse_alpha(context, property, &mut stream, allowed)?)
    } else {
        None
    };
    stream.discard_whitespace();
    if stream.has_next_token() {
        return None;
    }
    Some(make_color_function(
        color_type,
        [channel_0, channel_1, channel_2],
        alpha,
        COLOR_SYNTAX_MODERN,
        None,
        origin_color,
    ))
}

// https://drafts.csswg.org/css-color-5/#relative-alpha
fn parse_alpha_function(context: &ParseContext, property: u16, values: &[ComponentValue]) -> Option<StyleValueData> {
    // alpha() = alpha(from <color> / [<alpha-value> | none])
    let mut stream = TokenStream::new(values);
    let origin_color = parse_relative_origin(context, property, &mut stream, false).ok()??;
    let alpha = parse_alpha(context, property, &mut stream, allowed_channels(&[]))?;
    stream.discard_whitespace();
    if stream.has_next_token() {
        return None;
    }
    // NB: alpha() keeps the color components of its origin color, so its own channels are unused.
    let unused_channel = || StyleValueData::Number { value: 0.0 };
    Some(make_color_function(
        color_conversion::ALPHA,
        [unused_channel(), unused_channel(), unused_channel()],
        Some(alpha),
        COLOR_SYNTAX_MODERN,
        None,
        Some(origin_color),
    ))
}

/// Parses a <color-interpolation-method>, and leaves the stream where it was if there is none, including where an `in`
/// is not followed by a valid color space and hue interpolation method.
pub(crate) fn parse_color_interpolation_method(stream: &mut TokenStream<'_>) -> Option<StyleValueData> {
    let start = stream.current_index();
    let method = parse_color_interpolation_method_after_whitespace(stream);
    if method.is_none() {
        stream.position = start;
    }
    method
}

fn parse_color_interpolation_method_after_whitespace(stream: &mut TokenStream<'_>) -> Option<StyleValueData> {
    stream.discard_whitespace();
    if !stream
        .next_token()
        .ident()
        .is_some_and(|identifier| equals_ascii_case_insensitive(identifier, b"in"))
    {
        return None;
    }
    stream.discard_a_token();
    stream.discard_whitespace();
    let identifier = stream.next_token().ident()?;
    let keyword = keyword_from_ascii_case_insensitive(identifier)?;
    stream.discard_a_token();
    if let Some(mut color_space) = keyword_to_rectangular_color_space(keyword) {
        if color_space == rectangular_color_space::XYZ {
            color_space = rectangular_color_space::XYZ_D65;
        }
        return Some(StyleValueData::ColorInterpolationMethod {
            is_polar: false,
            color_space,
            hue_interpolation_method: 0,
        });
    }
    let color_space = keyword_to_polar_color_space(keyword)?;
    stream.discard_whitespace();
    let mut method = hue_interpolation_method::SHORTER;
    // NB: Anything other than a hue interpolation method is left for what follows, as a gradient's shape or size.
    if let Some(identifier) = stream.next_token().ident()
        && let Some(hue_method) =
            keyword_from_ascii_case_insensitive(identifier).and_then(keyword_to_hue_interpolation_method)
    {
        method = hue_method;
        stream.discard_a_token();
        stream.discard_whitespace();
        if !stream
            .next_token()
            .ident()
            .is_some_and(|identifier| equals_ascii_case_insensitive(identifier, b"hue"))
        {
            return None;
        }
        stream.discard_a_token();
    }
    Some(StyleValueData::ColorInterpolationMethod {
        is_polar: true,
        color_space,
        hue_interpolation_method: method,
    })
}

struct MixComponent {
    color: StyleValueData,
    percentage: Option<StyleValueData>,
}

fn parse_mix_percentage(context: &ParseContext, property: u16, stream: &mut TokenStream<'_>) -> Option<StyleValueData> {
    let start = stream.current_index();
    let mut parsed = parse_numeric(context, property, stream, 0, &[NumericKind::Percentage], false)?;
    match &mut parsed.value {
        StyleValueData::Percentage { value } if !(0.0..=100.0).contains(value) => {
            stream.position = start;
            return None;
        }
        StyleValueData::Calculated(calculated_payload) => {
            let CalculatedPayload { accepted_ranges, .. } = &mut **calculated_payload;
            *accepted_ranges = RetainedNumericRangeList::from_single_numeric_range(VALUE_TYPE_PERCENTAGE, 0.0, 100.0);
        }
        _ => {}
    }
    Some(parsed.value)
}

fn parse_mix_component(context: &ParseContext, property: u16, stream: &mut TokenStream<'_>) -> Option<MixComponent> {
    stream.discard_whitespace();
    let mut percentage = parse_mix_percentage(context, property, stream);
    stream.discard_whitespace();
    let color = parse_color_value(context, property, stream, false)?;
    stream.discard_whitespace();
    if percentage.is_none() {
        percentage = parse_mix_percentage(context, property, stream);
        stream.discard_whitespace();
    }
    Some(MixComponent { color, percentage })
}

// https://drafts.csswg.org/css-color-5/#color-mix
fn parse_color_mix(context: &ParseContext, property: u16, values: &[ComponentValue]) -> Option<StyleValueData> {
    // color-mix() = color-mix( <color-interpolation-method>? , [ <color> && <percentage [0,100]>? ]#)
    let mut stream = TokenStream::new(values);
    let method = parse_color_interpolation_method(&mut stream);
    if method.is_some() {
        stream.discard_whitespace();
        if !stream.next_token().is_comma() {
            return None;
        }
        stream.discard_a_token();
    }
    let mut colors = Vec::new();
    let mut percentages = Vec::new();
    loop {
        let component = parse_mix_component(context, property, &mut stream)?;
        colors.push(retained(component.color));
        percentages.push(retained_optional(component.percentage));
        if !stream.has_next_token() {
            break;
        }
        if !stream.next_token().is_comma() {
            return None;
        }
        stream.discard_a_token();
    }
    Some(StyleValueData::ColorMix(StyleValueBox::new(ColorMixPayload {
        color_base: color_base(None, COLOR_SYNTAX_MODERN),
        color_interpolation_method: retained_optional(method),
        colors: RetainedStyleValueDataList::from_retained_values(colors),
        percentages: RetainedStyleValueDataList::from_retained_values(percentages),
    })))
}

fn parse_light_dark_or_contrast(
    context: &ParseContext,
    property: u16,
    name: &[u16],
    values: &[ComponentValue],
    allow_quirky_color: bool,
) -> Option<StyleValueData> {
    let mut stream = TokenStream::new(values);
    let first = parse_color_value(context, property, &mut stream, allow_quirky_color)?;
    stream.discard_whitespace();
    if equals_ascii_case_insensitive(name, b"contrast-color") {
        if stream.has_next_token() {
            return None;
        }
        return Some(StyleValueData::ContrastColor {
            color_base: color_base(None, COLOR_SYNTAX_MODERN),
            color: retained(first),
        });
    }
    if !equals_ascii_case_insensitive(name, b"light-dark") || !stream.next_token().is_comma() {
        return None;
    }
    stream.discard_a_token();
    let second = parse_color_value(context, property, &mut stream, allow_quirky_color)?;
    stream.discard_whitespace();
    if stream.has_next_token() {
        return None;
    }
    Some(StyleValueData::LightDark(StyleValueBox::new(LightDarkPayload {
        color_base: color_base(None, COLOR_SYNTAX_MODERN),
        light: retained(first),
        dark: retained(second),
    })))
}

fn parse_color_function_component(
    context: &ParseContext,
    property: u16,
    name: &[u16],
    values: &[ComponentValue],
    allow_quirky_color: bool,
) -> Option<StyleValueData> {
    if equals_ascii_case_insensitive(name, b"color") {
        parse_color_function(context, property, values)
    } else if equals_ascii_case_insensitive(name, b"alpha") {
        parse_alpha_function(context, property, values)
    } else if equals_ascii_case_insensitive(name, b"color-mix") {
        parse_color_mix(context, property, values)
    } else if equals_ascii_case_insensitive(name, b"rgb")
        || equals_ascii_case_insensitive(name, b"rgba")
        || equals_ascii_case_insensitive(name, b"hsl")
        || equals_ascii_case_insensitive(name, b"hsla")
    {
        parse_rgb_or_hsl(context, property, name, values)
    } else if equals_ascii_case_insensitive(name, b"hwb")
        || equals_ascii_case_insensitive(name, b"lab")
        || equals_ascii_case_insensitive(name, b"lch")
        || equals_ascii_case_insensitive(name, b"oklab")
        || equals_ascii_case_insensitive(name, b"oklch")
    {
        parse_modern_function(context, property, name, values, allow_quirky_color)
    } else if equals_ascii_case_insensitive(name, b"light-dark")
        || equals_ascii_case_insensitive(name, b"contrast-color")
    {
        parse_light_dark_or_contrast(context, property, name, values, allow_quirky_color)
    } else {
        None
    }
}

pub(crate) fn is_color_function_name(name: &[u16]) -> bool {
    [
        "alpha",
        "color",
        "color-mix",
        "contrast-color",
        "hsl",
        "hsla",
        "hwb",
        "lab",
        "lch",
        "light-dark",
        "oklab",
        "oklch",
        "rgb",
        "rgba",
    ]
    .iter()
    .any(|expected| equals_ascii_case_insensitive(name, expected.as_bytes()))
}

pub(crate) fn parse_color_value(
    context: &ParseContext,
    property: u16,
    stream: &mut TokenStream<'_>,
    allow_quirky_color: bool,
) -> Option<StyleValueData> {
    stream.discard_whitespace();
    let value = stream.next_token();
    if let Some(identifier) = value.ident() {
        if let Some(keyword) = keyword_from_ascii_case_insensitive(identifier)
            && (keyword == keyword::CURRENTCOLOR
                || system_color_for_keyword(keyword, false).is_some()
                || system_color_for_keyword(keyword, true).is_some())
        {
            stream.discard_a_token();
            return Some(StyleValueData::Keyword { keyword });
        }
        if equals_ascii_case_insensitive(identifier, b"transparent") {
            let name = Some(identifier);
            let color = make_legacy_color([0, 0, 0, 0], name);
            stream.discard_a_token();
            return Some(color);
        }
        if let Some(rgba) = named_color_from_name(identifier.into()) {
            let name = Some(identifier);
            let color = make_legacy_color(rgba, name);
            stream.discard_a_token();
            return Some(color);
        }
    }
    if let ComponentKind::Function { name, values } = &value.kind
        && let Some(color) = parse_color_function_component(context, property, name, values, allow_quirky_color)
    {
        stream.discard_a_token();
        return Some(color);
    }
    if let ComponentKind::Token(ParserTokenKind::Hash { value, .. }) = &value.kind {
        let color = make_legacy_color(parse_hex_color(value)?, None);
        stream.discard_a_token();
        return Some(color);
    }
    if allow_quirky_color {
        let digits = quirky_hex_digits(value)?;
        if !matches!(digits.len(), 3 | 6) {
            return None;
        }
        let color = make_legacy_color(parse_hex_color(&digits)?, None);
        stream.discard_a_token();
        return Some(color);
    }
    None
}

pub(crate) fn color_syntax(value: &StyleValueData) -> u8 {
    value
        .color_base()
        .map_or(COLOR_SYNTAX_LEGACY, |color_base| color_base.color_syntax)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::css_tokenizer::tokenize_for_parser;
    use crate::css::parser::component_value::consume_a_list_of_component_values;

    fn context() -> ParseContext<'static> {
        ParseContext::default()
    }

    fn parse(source: &str) -> Option<StyleValueData> {
        let values = consume_a_list_of_component_values(tokenize_for_parser(source.as_bytes())).unwrap();
        let mut stream = TokenStream::new(&values);
        let color = parse_color_value(&context(), 1, &mut stream, false)?;
        stream.discard_whitespace();
        (!stream.has_next_token()).then_some(color)
    }

    #[test]
    fn parses_color_literals_and_keywords() {
        for source in [
            "red",
            "transparent",
            "currentcolor",
            "#123",
            "#1234",
            "#112233",
            "#11223344",
        ] {
            assert!(parse(source).is_some(), "{source}");
        }
        for source in ["unknown", "#12", "#xyz"] {
            assert!(parse(source).is_none(), "{source}");
        }
    }

    #[test]
    fn parses_color_functions() {
        for source in [
            "rgb(1 2 3 / 50%)",
            "rgb(1, 2, 3, .5)",
            "hsl(120 100% 50%)",
            "hwb(120 0% 0%)",
            "lab(50% 0 0)",
            "lch(50% 20 30deg)",
            "oklab(0.5 0 0)",
            "oklch(0.5 0.2 30)",
            "color(display-p3 1 0 0)",
            "color(display-p3-linear 1 0 0)",
            "color-mix(in srgb, red 20%, blue)",
            "light-dark(white, black)",
            "contrast-color(white)",
        ] {
            assert!(parse(source).is_some(), "{source}");
        }
    }

    #[test]
    fn parses_relative_colors_and_channel_calculations() {
        for source in [
            "rgb(from red r g b / alpha)",
            "hsl(from red calc(h + 10) s l)",
            "lab(from red l calc(a * 2) b)",
            "color(from red srgb r g b)",
            "alpha(from red / 0.5)",
            "alpha(from currentcolor / calc(alpha * 0.5))",
        ] {
            assert!(parse(source).is_some(), "{source}");
        }
        assert!(parse("rgb(calc(r + 1) 0 0)").is_none());
    }

    #[test]
    fn rejects_malformed_color_functions() {
        for source in [
            "rgb(1 2)",
            "rgb(1, 2%, 3)",
            "hsl(0, 1, 2%)",
            "color(unknown 1 2 3)",
            "light-dark(red)",
            "contrast-color(red, blue)",
            "alpha(red / 0.5)",
            "alpha(from red)",
            "alpha(from red / r)",
        ] {
            assert!(parse(source).is_none(), "{source}");
        }
    }

    fn assert_simple_color(source: &str, expected: Option<[u8; 4]>) {
        assert_eq!(
            parse_simple_color(source.as_bytes().into()),
            expected,
            "ASCII {source:?}"
        );
        let utf16 = source.encode_utf16().collect::<Vec<_>>();
        assert_eq!(
            parse_simple_color(utf16.as_slice().into()),
            expected,
            "UTF-16 {source:?}"
        );
    }

    #[test]
    fn parses_simple_canvas_colors() {
        for (source, expected) in [
            (" #aBcD ", [0xaa, 0xbb, 0xcc, 0xdd]),
            ("transparent", [0, 0, 0, 0]),
            ("ReD", [255, 0, 0, 255]),
            ("rgb(1,2,3)", [1, 2, 3, 255]),
            ("RGBA(1,2,3,.5)", [1, 2, 3, 128]),
            ("rgb(1e2,+2.5,.5)", [100, 3, 1, 255]),
            ("rgb(-1,300,127.5)", [0, 255, 128, 255]),
            ("rgba(100%, 0%, 50%, 50%)", [255, 0, 128, 128]),
            ("rgba(1,2,3)", [1, 2, 3, 255]),
            ("rgb(1,2,3,150%)", [1, 2, 3, 255]),
            ("\x0cred\r", [255, 0, 0, 255]),
            ("rgb(1,\x0c2\r,3)", [1, 2, 3, 255]),
        ] {
            assert_simple_color(source, Some(expected));
        }
    }

    #[test]
    fn defers_non_simple_or_malformed_canvas_colors() {
        for source in [
            "",
            "currentcolor",
            "rgb(1 2 3)",
            "rgb(1,2%,3)",
            "rgb(1.,2,3)",
            "rgb(1.e2,2,3)",
            "rgba(1,2,3,1.)",
            "rgba(1,2,3,1.e2)",
            "rgb(1e999,2,3)",
            "rgb(1,2,3) trailing",
            "\x0bred",
            "red\x0b",
            "rgb(1,\x0b2,3)",
        ] {
            assert_simple_color(source, None);
        }
    }
}
