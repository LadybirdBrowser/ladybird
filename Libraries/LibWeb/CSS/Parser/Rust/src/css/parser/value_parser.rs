/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::css::counter_style::normalized_counter_style_name;
use crate::css::css_enums::{
    background_box, display_inside, display_outside, keyword, keyword_from_ascii_case_insensitive,
    keyword_to_background_box, keyword_to_cross_origin_modifier_value, keyword_to_cursor_predefined,
    keyword_to_display_inside, keyword_to_display_outside, keyword_to_referrer_policy_modifier_value,
    keyword_to_symbols_type, keyword_to_text_box_trim, keyword_to_text_decoration_line,
    keyword_to_text_underline_position_horizontal, keyword_to_text_underline_position_vertical, repetition,
    symbols_type, text_underline_position_horizontal, text_underline_position_vertical,
};
use crate::css::css_pixels::CssPixels;
use crate::css::css_string::{CssString, CssStringList};
use crate::css::css_tokenizer::{
    CssNumberType, ParserSource, ParserToken, ParserTokenKind, SourceReplacements, TokenizerInput, tokenize_for_parser,
    tokenize_preprocessed_for_parser, trim_component_value_boundary_whitespace,
};
use crate::css::display::FfiDisplay;
use crate::css::ffi_support::{FfiUtf16View, ascii_lowercase};
use crate::css::math_functions::math_function_from_name;
use crate::css::parser::arbitrary_substitution::{
    SubstitutionFunctionsPresence, collect_arbitrary_substitution_function_presence,
    contains_arbitrary_substitution_function, declaration_value_is_valid,
};
use crate::css::parser::calc_parser::{CalcParseError, parse_a_calc_function_node};
use crate::css::parser::color_parser::{is_color_function_name, parse_color_value};
use crate::css::parser::component_value::{
    ComponentKind, ComponentValue, consume_a_counted_list_of_component_values, consume_a_list_of_component_values,
};
use crate::css::parser::fonts_parser::parse_font_property;
use crate::css::parser::gap_decorations_parser::{parse_gap_decorations_longhand, parse_gap_decorations_shorthand};
use crate::css::parser::grid_parser::parse_grid_property;
use crate::css::parser::images_gradients_parser::{is_image_function_name, parse_image_property, parse_image_value};
use crate::css::parser::positions_shapes_parser::{
    is_position_shape_function_name, parse_anchor_fit_property, parse_geometry_property, parse_position_property,
};
use crate::css::parser::token_stream::TokenStream;
use crate::css::parser::transforms_effects_parser::{
    is_transform_effect_function_name, parse_transform_effect_property,
};
use crate::css::property_metadata::{
    FIRST_SHORTHAND_PROPERTY_ID, LAST_LONGHAND_PROPERTY_ID, longhands_for_shorthand, property_accepted_keywords,
    property_accepted_value_types, property_accepts_only_keywords, property_custom_ident_blacklist,
    property_has_coordinating_list_multiplicity, property_has_hashless_hex_color_quirk,
    property_has_unitless_length_quirk, property_id, property_id_from_name, property_initial_value,
    property_is_positional_value_list_shorthand, property_is_shorthand, property_maximum_value_count,
    property_numeric_ranges, property_percentages_resolve_to, property_resolve_legacy_value_alias,
};
use crate::css::style_compute::{LENGTH_UNIT_NAMES, px_length_unit};
use crate::css::style_value::{
    BackgroundSizePayload, BorderImageSlicePayload, CalculatedPayload, ColorSchemePayload, ContentPayload,
    CounterDefinitionsPayload, CounterPayload, CounterStylePayload, CursorPayload, FunctionPayload, RatioPayload,
    ScrollbarColorPayload, ShadowPayload, ShorthandPayload, StyleValueBox, UrlPayload,
};
use crate::css::style_value::{
    RetainedByteList, RetainedCounterDefinition, RetainedCounterDefinitionList, RetainedNumericRangeList,
    RetainedPropertyIdList, RetainedRequestUrlModifier, RetainedRequestUrlModifierList, RetainedString,
    RetainedStyleValueData, RetainedStyleValueDataList, StyleValueData, shared_style_value,
};
use crate::css::style_value_arc::StyleValueArc;
use crate::css::value_codes::*;
use std::ffi::c_void;

pub use crate::css::dimension_units::*;

pub(crate) fn is_dimension_unit(unit: &[u16]) -> bool {
    LENGTH_UNIT_NAMES
        .iter()
        .chain(ANGLE_UNIT_NAMES.iter())
        .chain(FLEX_UNIT_NAMES.iter())
        .chain(FREQUENCY_UNIT_NAMES.iter())
        .chain(RESOLUTION_UNIT_NAMES.iter())
        .chain(TIME_UNIT_NAMES.iter())
        .any(|known_unit| equals_ascii_case_insensitive(unit, known_unit.as_bytes()))
}

// NB: Keep these in the order of the C++ ValueType enum.

const PORTED_TEXT_VALUE_TYPES: [u8; 4] = [
    VALUE_TYPE_CUSTOM_IDENT,
    VALUE_TYPE_DASHED_IDENT,
    VALUE_TYPE_STRING,
    VALUE_TYPE_URL,
];

const PORTED_NUMERIC_VALUE_TYPES: [u8; 11] = [
    VALUE_TYPE_ANGLE,
    VALUE_TYPE_FLEX,
    VALUE_TYPE_FREQUENCY,
    VALUE_TYPE_INTEGER,
    VALUE_TYPE_LENGTH,
    VALUE_TYPE_NUMBER,
    VALUE_TYPE_OPACITY_VALUE,
    VALUE_TYPE_PERCENTAGE,
    VALUE_TYPE_RATIO,
    VALUE_TYPE_RESOLUTION,
    VALUE_TYPE_TIME,
];

/// The C++ value-parsing contexts which affect grammar decisions.
#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum FfiValueParsingContextKind {
    Property,
    Function,
    Descriptor,
    Special,
}

/// One entry in the C++ Parser's value-context stack.
#[derive(Clone, Copy)]
#[repr(C)]
pub struct FfiValueParsingContext<'a> {
    pub kind: FfiValueParsingContextKind,
    /// PropertyID, SpecialContext, or AtRuleID, depending on `kind`.
    pub value: u16,
    /// DescriptorID when `kind` is Descriptor.
    pub secondary_value: u16,
    /// Function name, or the original property name when parsing a declaration.
    pub name: FfiUtf16View<'a>,
}

impl FfiValueParsingContext<'_> {
    pub(super) fn name_equals_ignore_ascii_case(&self, expected: &[u8]) -> bool {
        match self.name.units() {
            Some(TokenizerInput::Latin1(name)) => name.eq_ignore_ascii_case(expected),
            Some(TokenizerInput::Utf16(name)) => equals_ascii_case_insensitive(name, expected),
            None => false,
        }
    }
}

/// The counter a parse numbers its `random()` functions with, which C++ lends as a `size_t*`.
#[repr(transparent)]
#[derive(Default)]
pub struct RandomFunctionIndex(std::cell::Cell<usize>);

impl RandomFunctionIndex {
    pub fn new(index: usize) -> Self {
        Self(std::cell::Cell::new(index))
    }

    pub fn get(&self) -> usize {
        self.0.get()
    }

    pub fn set(&self, index: usize) {
        self.0.set(index);
    }
}

/// Parser state required by CSS value parsing, borrowing what it names for `'a`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct ParseContext<'a> {
    pub in_quirks_mode: bool,
    pub is_svg_presentation_attribute: bool,
    pub is_substituted_value: bool,
    pub contains_attr_tainted_values: bool,
    pub is_ua_style_sheet: bool,
    pub value_contexts: ak::Span<'a, FfiValueParsingContext<'a>>,
    pub declared_namespaces: Option<&'a crate::css::rule::NativeNamespaceContext>,
    pub document_url: ak::Span<'a, u8>,
    pub document_base_url: ak::Span<'a, u8>,
    /// The viewport of the document that a calculated descriptor resolves its lengths in.
    pub viewport_size: Option<&'a crate::css::media_features::FfiViewportSize>,
    pub random_function_index: Option<&'a RandomFunctionIndex>,
}

impl ParseContext<'_> {
    pub(super) fn is_parsing_property_named(&self, name: &[u8]) -> bool {
        self.value_contexts.as_slice().last().is_some_and(|declaration| {
            declaration.kind == FfiValueParsingContextKind::Property && declaration.name_equals_ignore_ascii_case(name)
        })
    }
}

/// An empty context: no value contexts, namespaces or URLs, outside quirks mode.
impl Default for ParseContext<'_> {
    fn default() -> Self {
        Self {
            in_quirks_mode: false,
            is_svg_presentation_attribute: false,
            is_substituted_value: false,
            contains_attr_tainted_values: false,
            is_ua_style_sheet: false,
            value_contexts: ak::Span::default(),
            declared_namespaces: None,
            document_url: ak::Span::default(),
            document_base_url: ak::Span::default(),
            viewport_size: None,
            random_function_index: None,
        }
    }
}

pub enum ParseOutcome {
    Parsed(StyleValueArc),
    Invalid,
    NotHandled,
}

fn single_non_whitespace_value(values: &[ComponentValue]) -> Option<&ComponentValue> {
    let mut values = values.iter().filter(|value| !value.is_whitespace());
    let value = values.next()?;
    values.next().is_none().then_some(value)
}

/// Whether `values` has more components than one, one of which is a CSS-wide keyword, which a shorthand whose components
/// never take one as an identifier rejects.
/// https://drafts.csswg.org/css-cascade-5/#defaulting-keywords
fn combines_css_wide_keyword(values: &[ComponentValue]) -> bool {
    values.iter().filter(|value| !value.is_whitespace()).count() > 1
        && values.iter().any(|value| {
            value
                .ident()
                .and_then(keyword_from_ascii_case_insensitive)
                .is_some_and(is_css_wide_keyword)
        })
}

fn is_css_wide_keyword_value(value: &StyleValueData) -> bool {
    matches!(value, StyleValueData::Keyword { keyword } if is_css_wide_keyword(*keyword))
}

fn property_uses_special_keyword_parser(property: u16) -> bool {
    // NB: These properties have extra single-keyword grammar constraints or specialized value types.
    matches!(
        property,
        property_id::ALIGN_CONTENT
            | property_id::ALIGN_ITEMS
            | property_id::ALIGN_SELF
            | property_id::ANCHOR_NAME
            | property_id::ANCHOR_SCOPE
            | property_id::ASPECT_RATIO
            | property_id::BACKDROP_FILTER
            | property_id::BACKGROUND_POSITION_X
            | property_id::BACKGROUND_POSITION_Y
            | property_id::BACKGROUND_REPEAT
            | property_id::BACKGROUND_SIZE
            | property_id::BORDER_BOTTOM_LEFT_RADIUS
            | property_id::BORDER_BOTTOM_RIGHT_RADIUS
            | property_id::BORDER_END_END_RADIUS
            | property_id::BORDER_END_START_RADIUS
            | property_id::BORDER_IMAGE_SLICE
            | property_id::MASK_BORDER_SLICE
            | property_id::BORDER_START_END_RADIUS
            | property_id::BORDER_START_START_RADIUS
            | property_id::BORDER_TOP_LEFT_RADIUS
            | property_id::BORDER_TOP_RIGHT_RADIUS
            | property_id::BOX_SHADOW
            | property_id::COLOR_SCHEME
            | property_id::CONTAIN
            | property_id::CONTAINER_NAME
            | property_id::CONTAINER_TYPE
            | property_id::CONTENT
            | property_id::COUNTER_INCREMENT
            | property_id::COUNTER_RESET
            | property_id::COUNTER_SET
            | property_id::CURSOR
            | property_id::DISPLAY
            | property_id::FILTER
            | property_id::FLEX
            | property_id::FONT_FAMILY
            | property_id::FONT_FEATURE_SETTINGS
            | property_id::FONT_LANGUAGE_OVERRIDE
            | property_id::FONT_VARIATION_SETTINGS
            | property_id::GRID
            | property_id::GRID_AREA
            | property_id::GRID_AUTO_COLUMNS
            | property_id::GRID_AUTO_ROWS
            | property_id::GRID_COLUMN
            | property_id::GRID_COLUMN_END
            | property_id::GRID_COLUMN_START
            | property_id::GRID_ROW
            | property_id::GRID_ROW_END
            | property_id::GRID_ROW_START
            | property_id::GRID_TEMPLATE
            | property_id::GRID_TEMPLATE_AREAS
            | property_id::GRID_TEMPLATE_COLUMNS
            | property_id::GRID_TEMPLATE_ROWS
            | property_id::JUSTIFY_CONTENT
            | property_id::JUSTIFY_ITEMS
            | property_id::JUSTIFY_SELF
            | property_id::MASK_REPEAT
            | property_id::MASK_SIZE
            | property_id::MATH_DEPTH
            | property_id::OVERFLOW
            | property_id::OVERFLOW_CLIP_MARGIN_BLOCK_END
            | property_id::OVERFLOW_CLIP_MARGIN_BLOCK_START
            | property_id::OVERFLOW_CLIP_MARGIN_BOTTOM
            | property_id::OVERFLOW_CLIP_MARGIN_INLINE_END
            | property_id::OVERFLOW_CLIP_MARGIN_INLINE_START
            | property_id::OVERFLOW_CLIP_MARGIN_LEFT
            | property_id::OVERFLOW_CLIP_MARGIN_RIGHT
            | property_id::OVERFLOW_CLIP_MARGIN_TOP
            | property_id::PAINT_ORDER
            | property_id::POSITION
            | property_id::POSITION_ANCHOR
            | property_id::POSITION_AREA
            | property_id::POSITION_TRY_FALLBACKS
            | property_id::POSITION_VISIBILITY
            | property_id::QUOTES
            | property_id::ROTATE
            | property_id::SCALE
            | property_id::TEXT_BOX_EDGE
            | property_id::TEXT_DECORATION_LINE
            | property_id::TEXT_EMPHASIS_POSITION
            | property_id::TEXT_EMPHASIS_STYLE
            | property_id::TEXT_INDENT
            | property_id::TEXT_SHADOW
            | property_id::TEXT_UNDERLINE_POSITION
            | property_id::TOUCH_ACTION
            | property_id::TRANSFORM
            | property_id::TRANSFORM_ORIGIN
            | property_id::TRANSITION_PROPERTY
            | property_id::TRANSLATE
            | property_id::VIEW_TRANSITION_CLASS
            | property_id::TEXT_AUTOSPACE
            | property_id::WHITE_SPACE
            | property_id::WHITE_SPACE_TRIM
            | property_id::WILL_CHANGE
    )
}

#[derive(Clone, Copy)]
pub(crate) struct NumericRange {
    min: f64,
    max: f64,
}

impl NumericRange {
    pub const fn new(min: f64, max: f64) -> Self {
        Self { min, max }
    }

    pub const INFINITE: Self = Self {
        min: f32::MIN as f64,
        max: f32::MAX as f64,
    };
    pub(crate) const NON_NEGATIVE: Self = Self {
        min: 0.0,
        max: f32::MAX as f64,
    };

    fn contains(self, value: f64) -> bool {
        (self.min..=self.max).contains(&value)
    }
}

fn accepted_range(property: u16, value_type: u8) -> NumericRange {
    property_numeric_ranges(property)
        .iter()
        .find(|range| range.value_type == value_type)
        .map(|range| NumericRange {
            min: range.min,
            max: range.max,
        })
        .expect("numeric property value types must have an accepted range")
}

fn clamp_to_single_precision_range(value: f64) -> f64 {
    value.clamp(f32::MIN as f64, f32::MAX as f64)
}

pub(crate) fn round_to_nearest_integer(value: f64) -> i32 {
    if value.is_nan() {
        return 0;
    }
    (value + 0.5).floor().clamp(i32::MIN as f64, i32::MAX as f64) as i32
}

pub fn equals_ascii_case_insensitive(value: &[u16], expected: &[u8]) -> bool {
    value.len() == expected.len()
        && value
            .iter()
            .zip(expected)
            .all(|(&left, &right)| u8::try_from(left).is_ok_and(|left| left.eq_ignore_ascii_case(&right)))
}

pub fn is_css_wide_keyword(keyword: u16) -> bool {
    matches!(
        keyword,
        keyword::INHERIT
            | keyword::INITIAL
            | keyword::UNSET
            | keyword::REVERT
            | keyword::REVERT_LAYER
            | keyword::REVERT_RULE
    )
}

fn is_valid_custom_ident_matching<F>(matches: F, blacklist: &[&str]) -> bool
where
    F: Fn(&[u8]) -> bool,
{
    if [
        b"inherit".as_slice(),
        b"initial",
        b"unset",
        b"revert",
        b"revert-layer",
        b"revert-rule",
    ]
    .iter()
    .any(|keyword| matches(keyword))
        || matches(b"default")
    {
        return false;
    }
    !blacklist.iter().any(|blocked| matches(blocked.as_bytes()))
}

pub fn is_valid_custom_ident(identifier: &[u16], blacklist: &[&str]) -> bool {
    is_valid_custom_ident_matching(
        |expected| equals_ascii_case_insensitive(identifier, expected),
        blacklist,
    )
}

pub(crate) fn string_style_value(string: &[u16]) -> StyleValueData {
    StyleValueData::String {
        string: CssString::from_utf16(string),
        serialize_without_quotes: false,
    }
}

pub(crate) fn parse_string_value(_context: &ParseContext, value: &ComponentValue) -> Option<StyleValueData> {
    value.string().map(string_style_value)
}

pub(crate) fn parse_custom_ident_value(
    _context: &ParseContext,
    value: &ComponentValue,
    blacklist: &[&str],
) -> Option<StyleValueData> {
    let identifier = value.ident()?;
    if !is_valid_custom_ident(identifier, blacklist) {
        return None;
    }
    Some(StyleValueData::CustomIdent {
        custom_ident: CssString::from_utf16(identifier),
    })
}

fn parse_dashed_ident_value(_context: &ParseContext, value: &ComponentValue) -> Option<StyleValueData> {
    let identifier = value.ident()?;
    if !identifier.starts_with(&[u16::from(b'-'), u16::from(b'-')]) || !is_valid_custom_ident(identifier, &[]) {
        return None;
    }
    Some(StyleValueData::CustomIdent {
        custom_ident: CssString::from_utf16(identifier),
    })
}

fn single_modifier_argument(values: &[ComponentValue]) -> Option<&ComponentValue> {
    single_non_whitespace_value(values)
}

pub(crate) fn parse_url_value(context: &ParseContext, value: &ComponentValue) -> Option<StyleValueData> {
    // https://drafts.csswg.org/css-values-5/#attr-security
    // Using an attr-tainted value as or in a <url> makes a declaration invalid at computed-value time.
    if context.contains_attr_tainted_values {
        return None;
    }
    let (url, url_type, modifiers) = match &value.kind {
        ComponentKind::Token(ParserTokenKind::Url(url)) => (url.as_ref(), 0, Vec::new()),
        ComponentKind::Function { name, values }
            if equals_ascii_case_insensitive(name, b"url") || equals_ascii_case_insensitive(name, b"src") =>
        {
            let url_type = u8::from(equals_ascii_case_insensitive(name, b"src"));
            let mut values = values.iter().filter(|value| !value.is_whitespace());
            let url = values.next()?.string()?;
            let mut modifiers = Vec::new();
            let mut seen_modifier_types = 0u8;
            for modifier in values {
                let (name, arguments) = modifier.function()?;
                let (modifier_type, modifier) = if equals_ascii_case_insensitive(name, b"cross-origin") {
                    let keyword = keyword_from_ascii_case_insensitive(single_modifier_argument(arguments)?.ident()?)?;
                    let value = keyword_to_cross_origin_modifier_value(keyword)?;
                    (0, RetainedRequestUrlModifier::from_enum(0, value))
                } else if equals_ascii_case_insensitive(name, b"integrity") {
                    let string = single_modifier_argument(arguments)?.string()?;
                    (
                        1,
                        RetainedRequestUrlModifier::from_string(1, CssString::from_utf16(string)),
                    )
                } else if equals_ascii_case_insensitive(name, b"referrer-policy") {
                    let keyword = keyword_from_ascii_case_insensitive(single_modifier_argument(arguments)?.ident()?)?;
                    let value = keyword_to_referrer_policy_modifier_value(keyword)?;
                    (2, RetainedRequestUrlModifier::from_enum(2, value))
                } else {
                    return None;
                };
                let modifier_bit = 1 << modifier_type;
                if seen_modifier_types & modifier_bit != 0 {
                    return None;
                }
                seen_modifier_types |= modifier_bit;
                modifiers.push(modifier);
            }
            modifiers.sort_by_key(RetainedRequestUrlModifier::modifier_type);
            (url, url_type, modifiers)
        }
        _ => return None,
    };
    Some(StyleValueData::Url(StyleValueBox::new(UrlPayload {
        url: RetainedString::from_utf16(url)?,
        url_type,
        modifiers: RetainedRequestUrlModifierList::from_vec(modifiers),
    })))
}

/// `collapsible` is whether a list of equal values separated by spaces means the same as one of them alone, and is
/// serialized as that.
pub fn value_list(values: Vec<StyleValueData>, separator: u8, collapsible: bool) -> StyleValueData {
    StyleValueData::ValueList {
        values: RetainedStyleValueDataList::from_retained_values(
            values.into_iter().map(RetainedStyleValueData::from_owned).collect(),
        ),
        separator,
        collapsible,
    }
}

fn unit_index(unit: &[u16], names: &[&str]) -> Option<u8> {
    names
        .iter()
        .position(|name| equals_ascii_case_insensitive(unit, name.as_bytes()))
        .and_then(|index| u8::try_from(index).ok())
}

fn number_token(value: &ComponentValue) -> Option<(f64, CssNumberType)> {
    let ComponentKind::Token(ParserTokenKind::Number { value, number_type }) = &value.kind else {
        return None;
    };
    Some((clamp_to_single_precision_range(*value), *number_type))
}

pub(crate) fn parse_integer_value(value: &ComponentValue, accepted_range: NumericRange) -> Option<StyleValueData> {
    let (value, number_type) = number_token(value)?;
    if number_type == CssNumberType::Number {
        return None;
    }
    let value = round_to_nearest_integer(value);
    accepted_range
        .contains(f64::from(value))
        .then_some(StyleValueData::Integer { value })
}

pub(crate) fn parse_number_value(value: &ComponentValue, accepted_range: NumericRange) -> Option<StyleValueData> {
    let (value, _) = number_token(value)?;
    accepted_range
        .contains(value)
        .then_some(StyleValueData::Number { value })
}

pub(crate) fn parse_percentage_value(value: &ComponentValue, accepted_range: NumericRange) -> Option<StyleValueData> {
    let ComponentKind::Token(ParserTokenKind::Percentage { value, .. }) = &value.kind else {
        return None;
    };
    let value = clamp_to_single_precision_range(*value);
    accepted_range
        .contains(value)
        .then_some(StyleValueData::Percentage { value })
}

pub(crate) fn parse_number_percentage_value(
    value: &ComponentValue,
    accepted_number_range: NumericRange,
    accepted_percentage_range: NumericRange,
) -> Option<StyleValueData> {
    parse_number_value(value, accepted_number_range)
        .or_else(|| parse_percentage_value(value, accepted_percentage_range))
}

fn parse_dimension_value(
    value: &ComponentValue,
    value_type: u8,
    accepted_range: NumericRange,
) -> Option<StyleValueData> {
    let ComponentKind::Token(ParserTokenKind::Dimension { value, unit, .. }) = &value.kind else {
        return None;
    };
    let value = clamp_to_single_precision_range(*value);
    let parse_unit = |names: &[&str], ratios: &[f64]| {
        let unit = unit_index(unit, names)?;
        accepted_range
            .contains(value * ratios[usize::from(unit)])
            .then_some(unit)
    };
    match value_type {
        VALUE_TYPE_ANGLE => parse_unit(&ANGLE_UNIT_NAMES, &ANGLE_UNIT_CANONICAL_RATIOS)
            .map(|unit| StyleValueData::Angle { value, unit }),
        VALUE_TYPE_FLEX => {
            parse_unit(&FLEX_UNIT_NAMES, &FLEX_UNIT_CANONICAL_RATIOS).map(|unit| StyleValueData::Flex { value, unit })
        }
        VALUE_TYPE_FREQUENCY => parse_unit(&FREQUENCY_UNIT_NAMES, &FREQUENCY_UNIT_CANONICAL_RATIOS)
            .map(|unit| StyleValueData::Frequency { value, unit }),
        VALUE_TYPE_LENGTH => {
            let unit = unit_index(unit, &LENGTH_UNIT_NAMES)?;
            accepted_range
                .contains(value)
                .then_some(StyleValueData::Length { value, unit })
        }
        VALUE_TYPE_RESOLUTION if value >= 0.0 => parse_unit(&RESOLUTION_UNIT_NAMES, &RESOLUTION_UNIT_CANONICAL_RATIOS)
            .map(|unit| StyleValueData::Resolution { value, unit }),
        VALUE_TYPE_TIME => {
            parse_unit(&TIME_UNIT_NAMES, &TIME_UNIT_CANONICAL_RATIOS).map(|unit| StyleValueData::Time { value, unit })
        }
        _ => None,
    }
}

pub(crate) fn parse_angle_value(
    context: &ParseContext,
    value: &ComponentValue,
    accepted_range: NumericRange,
) -> Option<StyleValueData> {
    parse_dimension_value(value, VALUE_TYPE_ANGLE, accepted_range).or_else(|| {
        context
            .is_svg_presentation_attribute
            .then(|| {
                let (value, _) = number_token(value)?;
                accepted_range.contains(value).then_some(StyleValueData::Angle {
                    value,
                    unit: unit_index(&['d' as u16, 'e' as u16, 'g' as u16], &ANGLE_UNIT_NAMES)?,
                })
            })
            .flatten()
    })
}

pub(crate) fn parse_angle_from_stream(
    context: &ParseContext,
    property: u16,
    tokens: &mut TokenStream<'_>,
    accepted_range: NumericRange,
) -> Option<StyleValueData> {
    tokens.discard_whitespace();
    let value = tokens.next_token();
    let parsed = if let Some((name, values)) = value.function()
        && math_function_from_name(name).is_some()
    {
        parse_calculated_numeric_value_with_ranges(
            context,
            property,
            VALUE_TYPE_ANGLE,
            None,
            accepted_range,
            name,
            values,
        )
    } else {
        parse_angle_value(context, value, accepted_range)
    }?;
    tokens.discard_a_token();
    Some(parsed)
}

pub(crate) fn parse_angle_percentage_from_stream(
    context: &ParseContext,
    property: u16,
    tokens: &mut TokenStream<'_>,
    accepted_angle_range: NumericRange,
    accepted_percentage_range: NumericRange,
) -> Option<StyleValueData> {
    tokens.discard_whitespace();
    let value = tokens.next_token();
    let parsed = if let Some((name, values)) = value.function()
        && math_function_from_name(name).is_some()
    {
        parse_calculated_numeric_value_with_ranges(
            context,
            property,
            VALUE_TYPE_ANGLE,
            Some(VALUE_TYPE_ANGLE),
            accepted_angle_range,
            name,
            values,
        )
        .or_else(|| {
            parse_calculated_numeric_value_with_ranges(
                context,
                property,
                VALUE_TYPE_PERCENTAGE,
                None,
                accepted_percentage_range,
                name,
                values,
            )
        })
    } else {
        parse_angle_percentage_value(context, value, accepted_angle_range, accepted_percentage_range)
    }?;
    tokens.discard_a_token();
    Some(parsed)
}

fn parse_angle_percentage_value(
    context: &ParseContext,
    value: &ComponentValue,
    accepted_angle_range: NumericRange,
    accepted_percentage_range: NumericRange,
) -> Option<StyleValueData> {
    parse_angle_value(context, value, accepted_angle_range)
        .or_else(|| parse_percentage_value(value, accepted_percentage_range))
}

pub(crate) fn parse_flex_value(value: &ComponentValue, accepted_range: NumericRange) -> Option<StyleValueData> {
    parse_dimension_value(value, VALUE_TYPE_FLEX, accepted_range)
}

fn parse_frequency_value(value: &ComponentValue, accepted_range: NumericRange) -> Option<StyleValueData> {
    parse_dimension_value(value, VALUE_TYPE_FREQUENCY, accepted_range)
}

fn parse_frequency_percentage_value(
    value: &ComponentValue,
    accepted_frequency_range: NumericRange,
    accepted_percentage_range: NumericRange,
) -> Option<StyleValueData> {
    parse_frequency_value(value, accepted_frequency_range)
        .or_else(|| parse_percentage_value(value, accepted_percentage_range))
}

// INTEROP: In -webkit-perspective and the perspective() function of -webkit-transform,
// Chromium, Firefox and WebKit interpret non-negative numbers as pixel lengths.
pub(super) fn parse_legacy_perspective_length(
    context: &ParseContext,
    value: &ComponentValue,
) -> Option<StyleValueData> {
    let (value, _) = number_token(value)?;
    if value < 0.0 {
        return None;
    }
    let declaration = context.value_contexts.as_slice().last()?;
    if declaration.kind != FfiValueParsingContextKind::Property {
        return None;
    }
    let alias: &[u8] = match declaration.value {
        property_id::PERSPECTIVE => b"-webkit-perspective",
        property_id::TRANSFORM => b"-webkit-transform",
        _ => return None,
    };
    declaration
        .name_equals_ignore_ascii_case(alias)
        .then_some(StyleValueData::Length {
            value,
            unit: px_length_unit(),
        })
}

pub(crate) fn parse_length_value(
    context: &ParseContext,
    property: u16,
    value: &ComponentValue,
    accepted_range: NumericRange,
) -> Option<StyleValueData> {
    parse_dimension_value(value, VALUE_TYPE_LENGTH, accepted_range).or_else(|| {
        if property == property_id::PERSPECTIVE
            && let Some(length) = parse_legacy_perspective_length(context, value)
        {
            return Some(length);
        }
        let (value, _) = number_token(value)?;
        let allows_unitless = value == 0.0
            || context.is_svg_presentation_attribute
            || context_allows_quirk(context, property, property_has_unitless_length_quirk);
        if !allows_unitless {
            return None;
        }
        // NB: An SVG presentation attribute's unitless number is a length in user units, which a transform can scale up
        //     a lot, as objectBoundingBox units do, so it keeps its precision.
        let value = if value == 0.0 || context.is_svg_presentation_attribute {
            value
        } else {
            CssPixels::nearest_value_for(value).to_double()
        };
        accepted_range.contains(value).then_some(StyleValueData::Length {
            value,
            unit: px_length_unit(),
        })
    })
}

pub(crate) fn parse_length_percentage_value(
    context: &ParseContext,
    property: u16,
    value: &ComponentValue,
    accepted_length_range: NumericRange,
    accepted_percentage_range: NumericRange,
) -> Option<StyleValueData> {
    parse_length_value(context, property, value, accepted_length_range)
        .or_else(|| parse_percentage_value(value, accepted_percentage_range))
}

pub(crate) fn parse_length_from_stream(
    context: &ParseContext,
    property: u16,
    tokens: &mut TokenStream<'_>,
    accepted_range: NumericRange,
) -> Option<StyleValueData> {
    tokens.discard_whitespace();
    let value = tokens.next_token();
    let parsed = if let Some((name, values)) = value.function()
        && math_function_from_name(name).is_some()
    {
        parse_calculated_numeric_value_with_ranges(
            context,
            property,
            VALUE_TYPE_LENGTH,
            None,
            accepted_range,
            name,
            values,
        )
    } else {
        parse_length_value(context, property, value, accepted_range)
    }?;
    tokens.discard_a_token();
    Some(parsed)
}

pub(crate) fn parse_length_percentage_from_stream(
    context: &ParseContext,
    property: u16,
    tokens: &mut TokenStream<'_>,
    accepted_length_range: NumericRange,
    accepted_percentage_range: NumericRange,
) -> Option<StyleValueData> {
    tokens.discard_whitespace();
    let value = tokens.next_token();
    let parsed = if let Some((name, values)) = value.function()
        && math_function_from_name(name).is_some()
    {
        parse_calculated_numeric_value_with_ranges(
            context,
            property,
            VALUE_TYPE_LENGTH,
            Some(VALUE_TYPE_LENGTH),
            accepted_length_range,
            name,
            values,
        )
        .or_else(|| {
            parse_calculated_numeric_value_with_ranges(
                context,
                property,
                VALUE_TYPE_PERCENTAGE,
                None,
                accepted_percentage_range,
                name,
                values,
            )
        })
    } else {
        parse_length_percentage_value(
            context,
            property,
            value,
            accepted_length_range,
            accepted_percentage_range,
        )
    }?;
    tokens.discard_a_token();
    Some(parsed)
}

pub(crate) fn parse_number_from_stream(
    context: &ParseContext,
    property: u16,
    tokens: &mut TokenStream<'_>,
    accepted_range: NumericRange,
) -> Option<StyleValueData> {
    tokens.discard_whitespace();
    let value = tokens.next_token();
    let parsed = if let Some(value) = parse_tree_counting_value(context, value, 0) {
        Some(value)
    } else if let Some((name, values)) = value.function()
        && math_function_from_name(name).is_some()
    {
        parse_calculated_numeric_value_with_ranges(
            context,
            property,
            VALUE_TYPE_NUMBER,
            None,
            accepted_range,
            name,
            values,
        )
    } else {
        parse_number_value(value, accepted_range)
    }?;
    tokens.discard_a_token();
    Some(parsed)
}

pub(crate) fn parse_integer_from_stream(
    context: &ParseContext,
    property: u16,
    tokens: &mut TokenStream<'_>,
    accepted_range: NumericRange,
) -> Option<StyleValueData> {
    tokens.discard_whitespace();
    let value = tokens.next_token();
    let parsed = if let Some(value) = parse_tree_counting_value(context, value, 1) {
        Some(value)
    } else if let Some((name, values)) = value.function()
        && math_function_from_name(name).is_some()
    {
        parse_calculated_numeric_value_with_ranges(
            context,
            property,
            VALUE_TYPE_INTEGER,
            None,
            accepted_range,
            name,
            values,
        )
    } else {
        parse_integer_value(value, accepted_range)
    }?;
    tokens.discard_a_token();
    Some(parsed)
}

pub(crate) fn parse_resolution_value(value: &ComponentValue, accepted_range: NumericRange) -> Option<StyleValueData> {
    parse_dimension_value(value, VALUE_TYPE_RESOLUTION, accepted_range)
}

pub(crate) fn parse_resolution_from_stream(
    context: &ParseContext,
    property: u16,
    tokens: &mut TokenStream<'_>,
    accepted_range: NumericRange,
) -> Option<StyleValueData> {
    tokens.discard_whitespace();
    let value = tokens.next_token();
    let parsed = if let Some((name, values)) = value.function()
        && math_function_from_name(name).is_some()
    {
        parse_calculated_numeric_value_with_ranges(
            context,
            property,
            VALUE_TYPE_RESOLUTION,
            None,
            accepted_range,
            name,
            values,
        )
    } else {
        parse_resolution_value(value, accepted_range)
    }?;
    tokens.discard_a_token();
    Some(parsed)
}

fn parse_time_value(value: &ComponentValue, accepted_range: NumericRange) -> Option<StyleValueData> {
    parse_dimension_value(value, VALUE_TYPE_TIME, accepted_range)
}

fn parse_time_percentage_value(
    value: &ComponentValue,
    accepted_time_range: NumericRange,
    accepted_percentage_range: NumericRange,
) -> Option<StyleValueData> {
    parse_time_value(value, accepted_time_range).or_else(|| parse_percentage_value(value, accepted_percentage_range))
}

fn parse_ratio_value(values: &[&ComponentValue]) -> Option<StyleValueData> {
    let numerator = parse_number_value(values.first()?, NumericRange::NON_NEGATIVE)?;
    let denominator = match values {
        [_] => StyleValueData::Number { value: 1.0 },
        [_, slash, denominator] if slash.is_delim(b'/') => parse_number_value(denominator, NumericRange::NON_NEGATIVE)?,
        _ => return None,
    };
    Some(StyleValueData::Ratio(StyleValueBox::new(RatioPayload {
        numerator: RetainedStyleValueData::from_owned(numerator),
        denominator: RetainedStyleValueData::from_owned(denominator),
    })))
}

pub(crate) fn parse_ratio_value_with_context(
    context: &ParseContext,
    property: u16,
    values: &[&ComponentValue],
) -> Option<StyleValueData> {
    let parse_component = |value: &ComponentValue| {
        // NB: A query parses its feature values as no property, and resolves a tree-counting function itself.
        if property == crate::css::property_metadata::property_id::CUSTOM
            && let Some(tree_counting) = parse_tree_counting_value(context, value, 0)
        {
            return Some(tree_counting);
        }
        if let Some((name, arguments)) = value.function()
            && math_function_from_name(name).is_some()
        {
            parse_calculated_numeric_value_with_ranges(
                context,
                property,
                VALUE_TYPE_NUMBER,
                None,
                NumericRange::NON_NEGATIVE,
                name,
                arguments,
            )
        } else {
            parse_number_value(value, NumericRange::NON_NEGATIVE)
        }
    };
    let numerator = parse_component(values.first()?)?;
    let denominator = match values {
        [_] => StyleValueData::Number { value: 1.0 },
        [_, slash, denominator] if slash.is_delim(b'/') => parse_component(denominator)?,
        _ => return None,
    };
    Some(StyleValueData::Ratio(StyleValueBox::new(RatioPayload {
        numerator: RetainedStyleValueData::from_owned(numerator),
        denominator: RetainedStyleValueData::from_owned(denominator),
    })))
}

fn parse_opacity_value(value: &ComponentValue) -> Option<StyleValueData> {
    let value = parse_number_percentage_value(value, NumericRange::INFINITE, NumericRange::INFINITE)?;
    Some(StyleValueData::OpacityValue {
        value: RetainedStyleValueData::from_owned(value),
    })
}

pub(crate) fn is_arbitrary_substitution_function(name: &[u16]) -> bool {
    (name.len() >= 2 && name[0] == u16::from(b'-') && name[1] == u16::from(b'-'))
        || ["attr", "env", "ident", "if", "inherit", "random-item", "var"]
            .iter()
            .any(|function| equals_ascii_case_insensitive(name, function.as_bytes()))
}

fn contains_unported_function(values: &[ComponentValue]) -> bool {
    values.iter().any(|value| match &value.kind {
        ComponentKind::Function { name, values } => {
            if is_arbitrary_substitution_function(name) {
                true
            } else if math_function_from_name(name).is_some()
                || equals_ascii_case_insensitive(name, b"sibling-count")
                || equals_ascii_case_insensitive(name, b"sibling-index")
                || is_color_function_name(name)
                || is_position_shape_function_name(name)
                || is_transform_effect_function_name(name)
                || is_image_function_name(name)
            {
                contains_unported_function(values)
            } else {
                // NB: Numeric grammars can accept functions such as anchor-size(). Until this
                //     parser handles a function itself, it cannot authoritatively reject the
                //     enclosing value.
                true
            }
        }
        ComponentKind::SimpleBlock { values, .. } => contains_unported_function(values),
        ComponentKind::Token(_) => false,
    })
}

fn property_uses_numeric_parser(property: u16) -> bool {
    property_accepted_value_types(property)
        .iter()
        .any(|value_type| PORTED_NUMERIC_VALUE_TYPES.contains(value_type))
}

fn property_numeric_grammar_is_fully_ported(property: u16) -> bool {
    let accepted_types = property_accepted_value_types(property);
    !accepted_types.is_empty()
        && accepted_types
            .iter()
            .all(|value_type| PORTED_NUMERIC_VALUE_TYPES.contains(value_type))
}

fn property_leaf_grammar_is_fully_ported(property: u16) -> bool {
    let accepted_types = property_accepted_value_types(property);
    !accepted_types.is_empty()
        && accepted_types.iter().all(|value_type| {
            PORTED_NUMERIC_VALUE_TYPES.contains(value_type) || PORTED_TEXT_VALUE_TYPES.contains(value_type)
        })
}

fn parse_single_numeric_value_type(
    context: &ParseContext,
    property: u16,
    value_type: u8,
    value: &ComponentValue,
) -> Option<StyleValueData> {
    if matches!(value_type, VALUE_TYPE_NUMBER | VALUE_TYPE_INTEGER)
        && let Some(value) = parse_tree_counting_value(context, value, u8::from(value_type == VALUE_TYPE_INTEGER))
    {
        return Some(value);
    }
    if let Some((name, values)) = value.function()
        && math_function_from_name(name).is_some()
    {
        return parse_calculated_numeric_value(context, property, value_type, name, values);
    }
    match value_type {
        VALUE_TYPE_OPACITY_VALUE => parse_opacity_value(value),
        VALUE_TYPE_INTEGER => parse_integer_value(value, accepted_range(property, VALUE_TYPE_INTEGER)),
        VALUE_TYPE_NUMBER => parse_number_value(value, accepted_range(property, VALUE_TYPE_NUMBER)),
        VALUE_TYPE_ANGLE => {
            if property_percentages_resolve_to(property) == Some(VALUE_TYPE_ANGLE) {
                parse_angle_percentage_value(
                    context,
                    value,
                    accepted_range(property, VALUE_TYPE_ANGLE),
                    accepted_range(property, VALUE_TYPE_PERCENTAGE),
                )
            } else {
                parse_angle_value(context, value, accepted_range(property, VALUE_TYPE_ANGLE))
            }
        }
        VALUE_TYPE_FLEX => parse_flex_value(value, accepted_range(property, VALUE_TYPE_FLEX)),
        VALUE_TYPE_FREQUENCY => {
            if property_percentages_resolve_to(property) == Some(VALUE_TYPE_FREQUENCY) {
                parse_frequency_percentage_value(
                    value,
                    accepted_range(property, VALUE_TYPE_FREQUENCY),
                    accepted_range(property, VALUE_TYPE_PERCENTAGE),
                )
            } else {
                parse_frequency_value(value, accepted_range(property, VALUE_TYPE_FREQUENCY))
            }
        }
        VALUE_TYPE_LENGTH => {
            if property_percentages_resolve_to(property) == Some(VALUE_TYPE_LENGTH) {
                parse_length_percentage_value(
                    context,
                    property,
                    value,
                    accepted_range(property, VALUE_TYPE_LENGTH),
                    accepted_range(property, VALUE_TYPE_PERCENTAGE),
                )
            } else {
                parse_length_value(context, property, value, accepted_range(property, VALUE_TYPE_LENGTH))
            }
        }
        VALUE_TYPE_RESOLUTION => parse_resolution_value(value, accepted_range(property, VALUE_TYPE_RESOLUTION)),
        VALUE_TYPE_TIME => {
            if property_percentages_resolve_to(property) == Some(VALUE_TYPE_TIME) {
                parse_time_percentage_value(
                    value,
                    accepted_range(property, VALUE_TYPE_TIME),
                    accepted_range(property, VALUE_TYPE_PERCENTAGE),
                )
            } else {
                parse_time_value(value, accepted_range(property, VALUE_TYPE_TIME))
            }
        }
        VALUE_TYPE_PERCENTAGE => parse_percentage_value(value, accepted_range(property, VALUE_TYPE_PERCENTAGE)),
        _ => None,
    }
}

pub(crate) fn parse_syntax_numeric_value(
    context: &ParseContext,
    syntax_type: crate::css::parser::syntax::SyntaxType,
    value: &ComponentValue,
) -> Option<StyleValueData> {
    use crate::css::parser::syntax::SyntaxType;

    let value_type = match syntax_type {
        SyntaxType::Angle => VALUE_TYPE_ANGLE,
        SyntaxType::Frequency => VALUE_TYPE_FREQUENCY,
        SyntaxType::Integer => VALUE_TYPE_INTEGER,
        SyntaxType::Length | SyntaxType::LengthPercentage => VALUE_TYPE_LENGTH,
        SyntaxType::Number => VALUE_TYPE_NUMBER,
        SyntaxType::Percentage => VALUE_TYPE_PERCENTAGE,
        SyntaxType::Resolution => VALUE_TYPE_RESOLUTION,
        SyntaxType::Time => VALUE_TYPE_TIME,
        _ => return None,
    };
    if matches!(syntax_type, SyntaxType::Integer | SyntaxType::Number)
        && let Some(value) = parse_tree_counting_value(context, value, u8::from(syntax_type == SyntaxType::Integer))
    {
        return Some(value);
    }
    if let Some((name, values)) = value.function()
        && math_function_from_name(name).is_some()
    {
        return parse_calculated_numeric_value_with_ranges(
            context,
            property_id::CUSTOM,
            value_type,
            (syntax_type == SyntaxType::LengthPercentage).then_some(VALUE_TYPE_LENGTH),
            NumericRange::INFINITE,
            name,
            values,
        );
    }
    match syntax_type {
        SyntaxType::Angle => parse_angle_value(context, value, NumericRange::INFINITE),
        SyntaxType::Frequency => parse_frequency_value(value, NumericRange::INFINITE),
        SyntaxType::Integer => parse_integer_value(value, NumericRange::INFINITE),
        SyntaxType::Length => parse_length_value(context, property_id::CUSTOM, value, NumericRange::INFINITE),
        SyntaxType::LengthPercentage => parse_length_percentage_value(
            context,
            property_id::CUSTOM,
            value,
            NumericRange::INFINITE,
            NumericRange::INFINITE,
        ),
        SyntaxType::Number => parse_number_value(value, NumericRange::INFINITE),
        SyntaxType::Percentage => parse_percentage_value(value, NumericRange::INFINITE),
        SyntaxType::Resolution => parse_resolution_value(value, NumericRange::INFINITE),
        SyntaxType::Time => parse_time_value(value, NumericRange::INFINITE),
        _ => None,
    }
}

pub(crate) fn parse_tree_counting_value(
    context: &ParseContext,
    value: &ComponentValue,
    computed_type: u8,
) -> Option<StyleValueData> {
    let (name, values) = value.function()?;
    if !values.iter().all(ComponentValue::is_whitespace) || !context_allows_tree_counting_functions(context) {
        return None;
    }
    let function = if equals_ascii_case_insensitive(name, b"sibling-count") {
        0
    } else if equals_ascii_case_insensitive(name, b"sibling-index") {
        1
    } else {
        return None;
    };
    Some(StyleValueData::TreeCountingFunction {
        function,
        computed_type,
    })
}

pub(crate) fn context_allows_tree_counting_functions(context: &ParseContext) -> bool {
    let contexts = context.value_contexts.as_slice();
    !contexts.iter().any(|value_context| {
        value_context.kind == FfiValueParsingContextKind::Descriptor
            || (value_context.kind == FfiValueParsingContextKind::Special && matches!(value_context.value, 0..=2))
    })
}

fn substitution_function_context_names(context: &ParseContext) -> Option<Vec<Vec<u16>>> {
    let contexts = context.value_contexts.as_slice();
    if contexts.is_empty() {
        return None;
    }
    let names = contexts
        .iter()
        .filter(|value_context| value_context.kind == FfiValueParsingContextKind::Function)
        .map(|function_context| function_context.name.to_utf16())
        .collect::<Option<Vec<_>>>()?;
    (!names.is_empty()).then_some(names)
}

fn parse_calculated_numeric_value(
    context: &ParseContext,
    property: u16,
    value_type: u8,
    name: &[u16],
    values: &[ComponentValue],
) -> Option<StyleValueData> {
    let property_percentages_resolve_as = property_percentages_resolve_to(property);
    let percentages_resolve_as = (property_percentages_resolve_as == Some(value_type)).then_some(value_type);
    let range = if value_type == VALUE_TYPE_OPACITY_VALUE {
        NumericRange::INFINITE
    } else {
        accepted_range(property, value_type)
    };
    parse_calculated_numeric_value_with_ranges(
        context,
        property,
        value_type,
        percentages_resolve_as,
        range,
        name,
        values,
    )
}

pub(crate) fn parse_calculated_numeric_value_with_ranges(
    context: &ParseContext,
    property: u16,
    value_type: u8,
    percentages_resolve_as: Option<u8>,
    range: NumericRange,
    name: &[u16],
    values: &[ComponentValue],
) -> Option<StyleValueData> {
    parse_calculated_numeric_value_allowing_size_keyword(
        context,
        property,
        value_type,
        percentages_resolve_as,
        range,
        name,
        values,
        false,
    )
}

/// Parses a math function like parse_calculated_numeric_value_with_ranges(), where `allow_size_keyword` lets the
/// calculation read the size keyword of a calc-size() calculation.
#[allow(clippy::too_many_arguments)]
pub(crate) fn parse_calculated_numeric_value_allowing_size_keyword(
    context: &ParseContext,
    property: u16,
    value_type: u8,
    percentages_resolve_as: Option<u8>,
    range: NumericRange,
    name: &[u16],
    values: &[ComponentValue],
    allow_size_keyword: bool,
) -> Option<StyleValueData> {
    if equals_ascii_case_insensitive(name, b"calc")
        && let Some(tree_value) = single_non_whitespace_value(values)
        && let Some((tree_name, tree_arguments)) = tree_value.function()
        && tree_arguments.iter().all(ComponentValue::is_whitespace)
        && context_allows_tree_counting_functions(context)
    {
        let function = if equals_ascii_case_insensitive(tree_name, b"sibling-count") {
            0
        } else if equals_ascii_case_insensitive(tree_name, b"sibling-index") {
            1
        } else {
            u8::MAX
        };
        if function != u8::MAX && matches!(value_type, VALUE_TYPE_NUMBER | VALUE_TYPE_INTEGER) {
            return Some(StyleValueData::TreeCountingFunction {
                function,
                computed_type: u8::from(value_type == VALUE_TYPE_INTEGER),
            });
        }
    }
    parse_typed_calculation(
        name,
        values,
        value_type,
        range,
        crate::css::parser::calc_parser::CalcParserContext {
            percentages_resolve_as,
            // AD-HOC: A ratio of two percentages can still resolve to a number.
            // INTEROP: Chromium and Firefox disallow percentages anywhere in z-index calculations.
            allow_percentages: percentages_resolve_as.is_some()
                || matches!(
                    value_type,
                    VALUE_TYPE_NUMBER | VALUE_TYPE_PERCENTAGE | VALUE_TYPE_OPACITY_VALUE
                )
                || (value_type == VALUE_TYPE_INTEGER && property != property_id::Z_INDEX),
            property,
            random_function_index: context.random_function_index,
            allowed_color_channels: 0,
            allow_size_keyword,
            allow_random_functions: context_allows_random_functions(context),
            parse_context: Some(context),
        },
    )
}

pub(crate) fn parse_typed_calculation(
    name: &[u16],
    values: &[ComponentValue],
    value_type: u8,
    range: NumericRange,
    context: crate::css::parser::calc_parser::CalcParserContext<'_>,
) -> Option<StyleValueData> {
    let percentages_resolve_as = context.percentages_resolve_as;
    let root = match parse_a_calc_function_node(name, values, context) {
        Ok(root) => root,
        Err(CalcParseError::Invalid | CalcParseError::NotHandled) => return None,
    };
    let (_, numeric_type) = crate::css::calc::simplify_parsed_calculation(root.clone(), percentages_resolve_as)?;
    let resolve_as = crate::css::calc::resolve_as_for_value_type(percentages_resolve_as);
    let opacity_resolved_type = if value_type == VALUE_TYPE_OPACITY_VALUE {
        if numeric_type.matches_number(resolve_as) {
            Some(VALUE_TYPE_NUMBER)
        } else if numeric_type.matches_percentage() {
            Some(VALUE_TYPE_PERCENTAGE)
        } else {
            None
        }
    } else {
        None
    };
    let matches = match value_type {
        VALUE_TYPE_OPACITY_VALUE => opacity_resolved_type.is_some(),
        VALUE_TYPE_INTEGER | VALUE_TYPE_NUMBER => numeric_type.matches_number(resolve_as),
        VALUE_TYPE_ANGLE => {
            numeric_type.matches_dimension(1, resolve_as)
                || (percentages_resolve_as == Some(VALUE_TYPE_ANGLE) && numeric_type.matches_percentage())
        }
        VALUE_TYPE_FLEX => numeric_type.matches_dimension(5, resolve_as),
        VALUE_TYPE_FREQUENCY => {
            numeric_type.matches_dimension(3, resolve_as)
                || (percentages_resolve_as == Some(VALUE_TYPE_FREQUENCY) && numeric_type.matches_percentage())
        }
        VALUE_TYPE_LENGTH => {
            numeric_type.matches_dimension(0, resolve_as)
                || (percentages_resolve_as == Some(VALUE_TYPE_LENGTH) && numeric_type.matches_percentage())
        }
        VALUE_TYPE_RESOLUTION => numeric_type.matches_dimension(4, resolve_as),
        VALUE_TYPE_TIME => {
            numeric_type.matches_dimension(2, resolve_as)
                || (percentages_resolve_as == Some(VALUE_TYPE_TIME) && numeric_type.matches_percentage())
        }
        VALUE_TYPE_PERCENTAGE => numeric_type.matches_percentage(),
        _ => false,
    };
    if !matches {
        return None;
    }
    let (range_value_type, range) = opacity_resolved_type
        .map(|value_type| (value_type, NumericRange::INFINITE))
        .unwrap_or((value_type, range));
    let calculated = StyleValueData::Calculated(StyleValueBox::new(CalculatedPayload {
        rust_calculation: crate::css::calc::CalcNodeHandle::from_arc(root),
        resolve_as_is_number: percentages_resolve_as == Some(VALUE_TYPE_NUMBER),
        resolve_as_base: resolve_as
            .and_then(|resolve_as| match resolve_as {
                crate::css::calc::ResolveAs::Base(base) => Some(base),
                crate::css::calc::ResolveAs::Number => None,
            })
            .unwrap_or(0),
        resolved_type: crate::css::calc::FfiNumericType::from_calc(Some(numeric_type)),
        has_percentages_resolve_as: percentages_resolve_as.is_some(),
        percentages_resolve_as: percentages_resolve_as.unwrap_or(0),
        resolve_numbers_as_integers: value_type == VALUE_TYPE_INTEGER,
        accepted_ranges: RetainedNumericRangeList::from_single_numeric_range(range_value_type, range.min, range.max),
    }));
    if value_type == VALUE_TYPE_OPACITY_VALUE {
        Some(StyleValueData::OpacityValue {
            value: RetainedStyleValueData::from_owned(calculated),
        })
    } else {
        Some(calculated)
    }
}

fn parse_single_text_value_type(
    context: &ParseContext,
    property: u16,
    value_type: u8,
    value: &ComponentValue,
) -> Option<StyleValueData> {
    match value_type {
        VALUE_TYPE_CUSTOM_IDENT => parse_custom_ident_value(context, value, property_custom_ident_blacklist(property)),
        VALUE_TYPE_DASHED_IDENT => parse_dashed_ident_value(context, value),
        // https://drafts.csswg.org/css-animations-1/#keyframes
        // The <string> additionally excludes the empty string (but allows the string "none" and other excluded
        // keywords). When serialized, the value is serialized as an <ident> unless it's a disallowed keyword,
        // in which case it's serialized as a <string>.
        VALUE_TYPE_STRING if property == property_id::ANIMATION_NAME => {
            let name = value.string()?;
            if name.is_empty() {
                return None;
            }
            if is_valid_custom_ident(name, property_custom_ident_blacklist(property)) {
                Some(StyleValueData::CustomIdent {
                    custom_ident: CssString::from_utf16(name),
                })
            } else {
                Some(string_style_value(name))
            }
        }
        VALUE_TYPE_STRING => parse_string_value(context, value),
        // NB: C++ tries <image> before <url>. A non-fragment url() accepted as
        //     an image captures the stylesheet base URL in ImageStyleValue.
        VALUE_TYPE_URL if !property_accepted_value_types(property).contains(&VALUE_TYPE_IMAGE) => {
            parse_url_value(context, value)
        }
        _ => None,
    }
}

fn parse_property_keyword_data(property: u16, value: &ComponentValue) -> Option<StyleValueData> {
    let keyword = keyword_from_ascii_case_insensitive(value.ident()?)?;
    property_accepted_keywords(property)
        .binary_search(&keyword)
        .is_ok()
        .then(|| StyleValueData::Keyword {
            keyword: property_resolve_legacy_value_alias(property, keyword),
        })
}

fn parse_single_property_leaf(context: &ParseContext, property: u16, value: &ComponentValue) -> Option<StyleValueData> {
    if let Some(keyword) = parse_property_keyword_data(property, value) {
        return Some(keyword);
    }

    let accepted_types = property_accepted_value_types(property);
    if accepted_types.contains(&VALUE_TYPE_CUSTOM_IDENT)
        && let Some(parsed) = parse_single_text_value_type(context, property, VALUE_TYPE_CUSTOM_IDENT, value)
    {
        return Some(parsed);
    }
    for value_type in [VALUE_TYPE_DASHED_IDENT, VALUE_TYPE_STRING, VALUE_TYPE_URL] {
        if accepted_types.contains(&value_type)
            && let Some(parsed) = parse_single_text_value_type(context, property, value_type, value)
        {
            return Some(parsed);
        }
    }
    for value_type in [
        VALUE_TYPE_OPACITY_VALUE,
        VALUE_TYPE_INTEGER,
        VALUE_TYPE_NUMBER,
        VALUE_TYPE_ANGLE,
        VALUE_TYPE_FLEX,
        VALUE_TYPE_FREQUENCY,
        VALUE_TYPE_LENGTH,
        VALUE_TYPE_RESOLUTION,
        VALUE_TYPE_TIME,
        VALUE_TYPE_PERCENTAGE,
    ] {
        if accepted_types.contains(&value_type)
            && let Some(parsed) = parse_single_numeric_value_type(context, property, value_type, value)
        {
            return Some(parsed);
        }
    }
    None
}

fn parse_specific_keyword(value: &ComponentValue, accepted: &[u16]) -> Option<StyleValueData> {
    let keyword = keyword_from_ascii_case_insensitive(value.ident()?)?;
    accepted
        .contains(&keyword)
        .then_some(StyleValueData::Keyword { keyword })
}

fn keyword_sequence(values: &[ComponentValue]) -> Option<Vec<u16>> {
    keywords_of(values).collect()
}

fn keywords_of(values: &[ComponentValue]) -> impl Iterator<Item = Option<u16>> {
    values
        .iter()
        .filter(|value| !value.is_whitespace())
        .map(|value| keyword_from_ascii_case_insensitive(value.ident()?))
}

fn keyword_value_list(keywords: Vec<u16>) -> StyleValueData {
    value_list(
        keywords
            .into_iter()
            .map(|keyword| StyleValueData::Keyword { keyword })
            .collect(),
        0,
        true,
    )
}

fn parse_keyword_combination_property(property: u16, values: &[ComponentValue]) -> ParseOutcome {
    let Some(mut keywords) = keyword_sequence(values) else {
        return ParseOutcome::Invalid;
    };
    if keywords.is_empty() {
        return ParseOutcome::Invalid;
    }

    let parsed = match property {
        property_id::CONTAIN => {
            if keywords.len() == 1 && matches!(keywords[0], keyword::NONE | keyword::STRICT | keyword::CONTENT) {
                StyleValueData::Keyword { keyword: keywords[0] }
            } else {
                let order = [
                    keyword::SIZE,
                    keyword::INLINE_SIZE,
                    keyword::LAYOUT,
                    keyword::STYLE,
                    keyword::PAINT,
                ];
                let size_count = keywords
                    .iter()
                    .filter(|&&value| matches!(value, keyword::SIZE | keyword::INLINE_SIZE))
                    .count();
                if size_count > 1 || keywords.iter().any(|value| !order.contains(value)) {
                    return ParseOutcome::Invalid;
                }
                let original_length = keywords.len();
                keywords.sort_by_key(|value| order.iter().position(|candidate| candidate == value));
                keywords.dedup();
                if keywords.len() != original_length {
                    return ParseOutcome::Invalid;
                }
                keyword_value_list(keywords)
            }
        }
        property_id::CONTAINER_TYPE => {
            if keywords == [keyword::NORMAL] {
                StyleValueData::Keyword {
                    keyword: keyword::NORMAL,
                }
            } else {
                let order = [keyword::SIZE, keyword::INLINE_SIZE, keyword::SCROLL_STATE];
                let size_count = keywords
                    .iter()
                    .filter(|&&value| matches!(value, keyword::SIZE | keyword::INLINE_SIZE))
                    .count();
                if size_count > 1 || keywords.iter().any(|value| !order.contains(value)) {
                    return ParseOutcome::Invalid;
                }
                let original_length = keywords.len();
                keywords.sort_by_key(|value| order.iter().position(|candidate| candidate == value));
                keywords.dedup();
                if keywords.len() != original_length {
                    return ParseOutcome::Invalid;
                }
                keyword_value_list(keywords)
            }
        }
        property_id::POSITION_VISIBILITY => {
            if keywords == [keyword::ALWAYS] {
                StyleValueData::Keyword {
                    keyword: keyword::ALWAYS,
                }
            } else {
                let order = [keyword::ANCHORS_VALID, keyword::ANCHORS_VISIBLE, keyword::NO_OVERFLOW];
                if keywords.iter().any(|value| !order.contains(value)) {
                    return ParseOutcome::Invalid;
                }
                let original_length = keywords.len();
                keywords.sort_by_key(|value| order.iter().position(|candidate| candidate == value));
                keywords.dedup();
                if keywords.len() != original_length {
                    return ParseOutcome::Invalid;
                }
                keyword_value_list(keywords)
            }
        }
        property_id::TOUCH_ACTION => {
            if keywords.len() == 1 && matches!(keywords[0], keyword::AUTO | keyword::NONE | keyword::MANIPULATION) {
                StyleValueData::Keyword { keyword: keywords[0] }
            } else {
                let horizontal = [keyword::PAN_X, keyword::PAN_LEFT, keyword::PAN_RIGHT];
                let vertical = [keyword::PAN_Y, keyword::PAN_UP, keyword::PAN_DOWN];
                let horizontal_count = keywords.iter().filter(|value| horizontal.contains(value)).count();
                let vertical_count = keywords.iter().filter(|value| vertical.contains(value)).count();
                let pinch_count = keywords.iter().filter(|&&value| value == keyword::PINCH_ZOOM).count();
                if horizontal_count > 1
                    || vertical_count > 1
                    || pinch_count > 1
                    || keywords.iter().any(|value| {
                        !horizontal.contains(value) && !vertical.contains(value) && *value != keyword::PINCH_ZOOM
                    })
                {
                    return ParseOutcome::Invalid;
                }
                keywords.sort_by_key(|value| {
                    if horizontal.contains(value) {
                        0
                    } else if vertical.contains(value) {
                        1
                    } else {
                        2
                    }
                });
                keyword_value_list(keywords)
            }
        }
        // https://drafts.csswg.org/css-text-4/#text-autospace-property
        // normal | <autospace> | auto
        // <autospace> = no-autospace | [ ideograph-alpha || ideograph-numeric || punctuation ] || [ insert | replace ]
        property_id::TEXT_AUTOSPACE => {
            if keywords.len() == 1 && matches!(keywords[0], keyword::NORMAL | keyword::AUTO | keyword::NO_AUTOSPACE) {
                StyleValueData::Keyword { keyword: keywords[0] }
            } else {
                let order = [
                    keyword::IDEOGRAPH_ALPHA,
                    keyword::IDEOGRAPH_NUMERIC,
                    keyword::PUNCTUATION,
                    keyword::INSERT,
                    keyword::REPLACE,
                ];
                let is_mode = |value: &u16| matches!(*value, keyword::INSERT | keyword::REPLACE);
                // NB: The spacing classes form one operand of the outer ||, so a mode can only come before or after
                //     all of them.
                let mode_splits_classes = keywords.len() > 2 && keywords[1..keywords.len() - 1].iter().any(is_mode);
                if keywords.iter().any(|value| !order.contains(value))
                    || keywords.iter().filter(|value| is_mode(value)).count() > 1
                    || mode_splits_classes
                {
                    return ParseOutcome::Invalid;
                }
                let original_length = keywords.len();
                keywords.sort_by_key(|value| order.iter().position(|candidate| candidate == value));
                keywords.dedup();
                if keywords.len() != original_length {
                    return ParseOutcome::Invalid;
                }
                if keywords.len() == 1 {
                    StyleValueData::Keyword { keyword: keywords[0] }
                } else {
                    keyword_value_list(keywords)
                }
            }
        }
        property_id::WHITE_SPACE_TRIM => {
            if keywords == [keyword::NONE] {
                StyleValueData::Keyword { keyword: keyword::NONE }
            } else {
                let order = [keyword::DISCARD_BEFORE, keyword::DISCARD_AFTER, keyword::DISCARD_INNER];
                if keywords.iter().any(|value| !order.contains(value)) {
                    return ParseOutcome::Invalid;
                }
                let original_length = keywords.len();
                keywords.sort_by_key(|value| order.iter().position(|candidate| candidate == value));
                keywords.dedup();
                if keywords.len() != original_length {
                    return ParseOutcome::Invalid;
                }
                keyword_value_list(keywords)
            }
        }
        property_id::TEXT_DECORATION_LINE => {
            if keywords == [keyword::NONE] {
                StyleValueData::Keyword { keyword: keyword::NONE }
            } else {
                if keywords
                    .iter()
                    .any(|&value| value == keyword::NONE || keyword_to_text_decoration_line(value).is_none())
                    || (keywords.len() > 1
                        && keywords
                            .iter()
                            .any(|&value| matches!(value, keyword::SPELLING_ERROR | keyword::GRAMMAR_ERROR)))
                {
                    return ParseOutcome::Invalid;
                }
                let original_length = keywords.len();
                keywords.sort_by_key(|&value| keyword_to_text_decoration_line(value));
                keywords.dedup();
                if keywords.len() != original_length {
                    return ParseOutcome::Invalid;
                }
                keyword_value_list(keywords)
            }
        }
        _ => return ParseOutcome::NotHandled,
    };
    ParseOutcome::Parsed(shared_style_value(parsed))
}

fn parse_paint_order_property(values: &[ComponentValue]) -> ParseOutcome {
    let Some(keywords) = keyword_sequence(values) else {
        return ParseOutcome::Invalid;
    };
    if keywords == [keyword::NORMAL] {
        return ParseOutcome::Parsed(shared_style_value(StyleValueData::Keyword {
            keyword: keyword::NORMAL,
        }));
    }
    if keywords.is_empty()
        || keywords.len() > 3
        || keywords
            .iter()
            .any(|value| !matches!(*value, keyword::FILL | keyword::STROKE | keyword::MARKERS))
        || {
            let mut unique = keywords.clone();
            unique.sort_unstable();
            unique.dedup();
            unique.len() != keywords.len()
        }
    {
        return ParseOutcome::Invalid;
    }
    let first = keywords[0];
    if keywords.len() == 1
        || keywords[1]
            == if first == keyword::FILL {
                keyword::STROKE
            } else {
                keyword::FILL
            }
    {
        return ParseOutcome::Parsed(shared_style_value(StyleValueData::Keyword { keyword: first }));
    }
    ParseOutcome::Parsed(shared_style_value(keyword_value_list(keywords[..2].to_vec())))
}

fn parse_scrollbar_gutter_property(values: &[ComponentValue]) -> ParseOutcome {
    let Some(keywords) = keyword_sequence(values) else {
        return ParseOutcome::Invalid;
    };
    let value = match keywords.as_slice() {
        [keyword::AUTO] => 0,
        [keyword::STABLE] => 1,
        [keyword::STABLE, keyword::BOTH_EDGES] | [keyword::BOTH_EDGES, keyword::STABLE] => 2,
        _ => return ParseOutcome::Invalid,
    };
    ParseOutcome::Parsed(shared_style_value(StyleValueData::ScrollbarGutter { value }))
}

// https://drafts.csswg.org/css-scroll-snap-1/#scroll-snap-type
fn parse_scroll_snap_type_property(values: &[ComponentValue]) -> ParseOutcome {
    // none | [ x | y | block | inline | both ] [ mandatory | proximity ]?
    let Some(keywords) = keyword_sequence(values) else {
        return ParseOutcome::Invalid;
    };
    let (axis, strictness) = match keywords.as_slice() {
        [keyword::NONE] => {
            return ParseOutcome::Parsed(shared_style_value(StyleValueData::Keyword { keyword: keyword::NONE }));
        }
        [axis] => (*axis, None),
        [axis, strictness] => (*axis, Some(*strictness)),
        _ => return ParseOutcome::Invalid,
    };
    if !matches!(
        axis,
        keyword::X | keyword::Y | keyword::BLOCK | keyword::INLINE | keyword::BOTH
    ) {
        return ParseOutcome::Invalid;
    }
    match strictness {
        // Proximity is the default strictness, so the single-keyword form is the shortest serialization of such values.
        None | Some(keyword::PROXIMITY) => {
            ParseOutcome::Parsed(shared_style_value(StyleValueData::Keyword { keyword: axis }))
        }
        Some(keyword::MANDATORY) => {
            ParseOutcome::Parsed(shared_style_value(keyword_value_list(vec![axis, keyword::MANDATORY])))
        }
        Some(_) => ParseOutcome::Invalid,
    }
}

// https://drafts.csswg.org/css-sizing-4/#propdef-contain-intrinsic-size
fn parse_contain_intrinsic_size_shorthand(
    context: &ParseContext,
    property: u16,
    values: &[ComponentValue],
) -> ParseOutcome {
    if property != property_id::CONTAIN_INTRINSIC_SIZE {
        return ParseOutcome::NotHandled;
    }
    // [ auto? [ none | <length [0,∞]> ] ]{1,2}. A position can span two tokens, so the generic positional splitter
    // can't be used: it parses each component value on its own, and a leading auto is invalid alone.
    let non_whitespace = values.iter().filter(|value| !value.is_whitespace()).collect::<Vec<_>>();
    let mut positions: Vec<&[&ComponentValue]> = Vec::new();
    let mut index = 0;
    while index < non_whitespace.len() {
        let leads_with_auto = parse_specific_keyword(non_whitespace[index], &[keyword::AUTO]).is_some();
        let span = if leads_with_auto { 2 } else { 1 };
        if index + span > non_whitespace.len() || positions.len() == 2 {
            return ParseOutcome::Invalid;
        }
        positions.push(&non_whitespace[index..index + span]);
        index += span;
    }
    if positions.is_empty() {
        return ParseOutcome::Invalid;
    }

    let longhands = longhands_for_shorthand(property);
    let mut parsed = Vec::with_capacity(positions.len());
    for position in &positions {
        let owned = position.iter().map(|value| (*value).clone()).collect::<Vec<_>>();
        match parse_contain_intrinsic_size_property(context, longhands[0], &owned) {
            ParseOutcome::Parsed(value) => parsed.push((*value).clone()),
            ParseOutcome::Invalid | ParseOutcome::NotHandled => return ParseOutcome::Invalid,
        }
    }
    let expanded = match parsed.as_slice() {
        [only] => vec![only.clone(), only.clone()],
        [width, height] => vec![width.clone(), height.clone()],
        _ => return ParseOutcome::Invalid,
    };
    ParseOutcome::Parsed(shared_style_value(StyleValueData::Shorthand(StyleValueBox::new(
        ShorthandPayload {
            shorthand_property: property,
            sub_properties: RetainedPropertyIdList::from_vec(longhands.to_vec()),
            values: RetainedStyleValueDataList::from_retained_values(
                expanded.into_iter().map(RetainedStyleValueData::from_owned).collect(),
            ),
        },
    ))))
}

// https://drafts.csswg.org/css-sizing-4/#intrinsic-size-override
fn parse_contain_intrinsic_size_property(
    context: &ParseContext,
    property: u16,
    values: &[ComponentValue],
) -> ParseOutcome {
    // auto? [ none | <length [0,∞]> ]
    let non_whitespace = values.iter().filter(|value| !value.is_whitespace()).collect::<Vec<_>>();
    // Unlike aspect-ratio, the leading keyword only leads here.
    let leading_keyword = non_whitespace
        .first()
        .and_then(|value| parse_specific_keyword(value, &[keyword::AUTO]));
    let has_auto = leading_keyword.is_some();
    let remainder = if has_auto {
        &non_whitespace[1..]
    } else {
        non_whitespace.as_slice()
    };
    let [size_value] = remainder else {
        return ParseOutcome::Invalid;
    };
    let size = if parse_specific_keyword(size_value, &[keyword::NONE]).is_some() {
        StyleValueData::Keyword { keyword: keyword::NONE }
    } else if let Some((name, arguments)) = size_value.function()
        && math_function_from_name(name).is_some()
    {
        // The grammar is a plain <length>, not <length-percentage>, so a calc() with percentages stays invalid.
        let Some(length) = parse_calculated_numeric_value_with_ranges(
            context,
            property,
            VALUE_TYPE_LENGTH,
            None,
            NumericRange::NON_NEGATIVE,
            name,
            arguments,
        ) else {
            return ParseOutcome::Invalid;
        };
        length
    } else if let Some(length) = parse_length_value(context, property, size_value, NumericRange::NON_NEGATIVE) {
        length
    } else {
        return ParseOutcome::Invalid;
    };
    if !has_auto {
        return ParseOutcome::Parsed(shared_style_value(size));
    }
    let Some(StyleValueData::Keyword { keyword: leading }) = leading_keyword else {
        return ParseOutcome::Invalid;
    };
    ParseOutcome::Parsed(shared_style_value(value_list(
        vec![StyleValueData::Keyword { keyword: leading }, size],
        0,
        true,
    )))
}

fn parse_aspect_ratio_property(context: &ParseContext, property: u16, values: &[ComponentValue]) -> ParseOutcome {
    let non_whitespace = values.iter().filter(|value| !value.is_whitespace()).collect::<Vec<_>>();
    let auto_at_start = non_whitespace
        .first()
        .is_some_and(|value| parse_specific_keyword(value, &[keyword::AUTO]).is_some());
    let auto_at_end = non_whitespace
        .last()
        .is_some_and(|value| parse_specific_keyword(value, &[keyword::AUTO]).is_some());
    let ratio_values = if auto_at_start {
        &non_whitespace[1..]
    } else if auto_at_end {
        &non_whitespace[..non_whitespace.len() - 1]
    } else {
        non_whitespace.as_slice()
    };
    let ratio = (!ratio_values.is_empty())
        .then(|| parse_ratio_value_with_context(context, property, ratio_values))
        .flatten();
    match (auto_at_start || auto_at_end, ratio) {
        (true, Some(ratio)) => ParseOutcome::Parsed(shared_style_value(value_list(
            vec![StyleValueData::Keyword { keyword: keyword::AUTO }, ratio],
            0,
            true,
        ))),
        (true, None) if non_whitespace.len() == 1 => {
            ParseOutcome::Parsed(shared_style_value(StyleValueData::Keyword { keyword: keyword::AUTO }))
        }
        (false, Some(ratio)) => ParseOutcome::Parsed(shared_style_value(ratio)),
        _ => ParseOutcome::Invalid,
    }
}

fn parse_math_depth_property(context: &ParseContext, property: u16, values: &[ComponentValue]) -> ParseOutcome {
    let Some(value) = single_non_whitespace_value(values) else {
        return ParseOutcome::Invalid;
    };
    if let Some(keyword) = parse_specific_keyword(value, &[keyword::AUTO_ADD]) {
        return ParseOutcome::Parsed(shared_style_value(keyword));
    }
    if let Some(integer) = parse_single_numeric_value_type(context, property, VALUE_TYPE_INTEGER, value) {
        return ParseOutcome::Parsed(shared_style_value(integer));
    }
    let Some((name, arguments)) = value.function() else {
        return ParseOutcome::Invalid;
    };
    if !equals_ascii_case_insensitive(name, b"add") {
        return ParseOutcome::Invalid;
    }
    let mut stream = TokenStream::new(arguments);
    let Some(integer) = parse_integer_from_stream(context, property, &mut stream, NumericRange::INFINITE) else {
        return ParseOutcome::Invalid;
    };
    stream.discard_whitespace();
    if stream.has_next_token() {
        return ParseOutcome::Invalid;
    }
    let name = CssString::from_utf16(&"add".encode_utf16().collect::<Vec<_>>());
    ParseOutcome::Parsed(shared_style_value(StyleValueData::Function(StyleValueBox::new(
        FunctionPayload {
            name,
            value: RetainedStyleValueData::from_owned(integer),
        },
    ))))
}

fn parse_scrollbar_color_property(context: &ParseContext, property: u16, values: &[ComponentValue]) -> ParseOutcome {
    if single_non_whitespace_value(values)
        .is_some_and(|value| parse_specific_keyword(value, &[keyword::AUTO]).is_some())
    {
        return ParseOutcome::Parsed(shared_style_value(StyleValueData::Keyword { keyword: keyword::AUTO }));
    }
    let mut stream = TokenStream::new(values);
    stream.discard_whitespace();
    let Some(thumb_color) = parse_color_value(context, property, &mut stream, false) else {
        return ParseOutcome::Invalid;
    };
    stream.discard_whitespace();
    let Some(track_color) = parse_color_value(context, property, &mut stream, false) else {
        return ParseOutcome::Invalid;
    };
    stream.discard_whitespace();
    if stream.has_next_token() {
        return ParseOutcome::Invalid;
    }
    ParseOutcome::Parsed(shared_style_value(StyleValueData::ScrollbarColor(StyleValueBox::new(
        ScrollbarColorPayload {
            thumb_color: RetainedStyleValueData::from_owned(thumb_color),
            track_color: RetainedStyleValueData::from_owned(track_color),
        },
    ))))
}

fn parse_stroke_dasharray_property(context: &ParseContext, property: u16, values: &[ComponentValue]) -> ParseOutcome {
    if single_non_whitespace_value(values)
        .is_some_and(|value| parse_specific_keyword(value, &[keyword::NONE]).is_some())
    {
        return ParseOutcome::Parsed(shared_style_value(StyleValueData::Keyword { keyword: keyword::NONE }));
    }
    let mut stream = TokenStream::new(values);
    let mut dashes = Vec::new();
    loop {
        stream.discard_whitespace();
        let parsed =
            parse_number_from_stream(context, property, &mut stream, NumericRange::NON_NEGATIVE).or_else(|| {
                parse_length_percentage_from_stream(
                    context,
                    property,
                    &mut stream,
                    NumericRange::NON_NEGATIVE,
                    NumericRange::NON_NEGATIVE,
                )
            });
        let Some(parsed) = parsed else {
            return ParseOutcome::Invalid;
        };
        dashes.push(parsed);
        stream.discard_whitespace();
        if !stream.has_next_token() {
            break;
        }
        if stream.next_token().is_comma() {
            stream.discard_a_token();
        }
    }
    ParseOutcome::Parsed(shared_style_value(value_list(dashes, 1, true)))
}

fn parse_text_indent_property(context: &ParseContext, property: u16, values: &[ComponentValue]) -> ParseOutcome {
    let mut stream = TokenStream::new(values);
    let mut length_percentage = None;
    let mut hanging = false;
    let mut each_line = false;
    while stream.has_next_token() {
        stream.discard_whitespace();
        if length_percentage.is_none()
            && let Some(parsed) = parse_length_percentage_from_stream(
                context,
                property,
                &mut stream,
                NumericRange::INFINITE,
                NumericRange::INFINITE,
            )
        {
            length_percentage = Some(parsed);
            continue;
        }
        let Some(keyword) = keyword_from_ascii_case_insensitive(stream.next_token().ident().unwrap_or_default()) else {
            return ParseOutcome::Invalid;
        };
        stream.discard_a_token();
        match keyword {
            keyword::HANGING if !hanging => hanging = true,
            keyword::EACH_LINE if !each_line => each_line = true,
            _ => return ParseOutcome::Invalid,
        }
    }
    let Some(length_percentage) = length_percentage else {
        return ParseOutcome::Invalid;
    };
    ParseOutcome::Parsed(shared_style_value(StyleValueData::TextIndent {
        length_percentage: RetainedStyleValueData::from_owned(length_percentage),
        hanging,
        each_line,
    }))
}

// https://drafts.csswg.org/css-text-decor-4/#text-emphasis-position-property
// [ over | under ] && [ right | left ]?
fn parse_text_emphasis_position_property(values: &[ComponentValue]) -> ParseOutcome {
    let Some(keywords) = keyword_sequence(values) else {
        return ParseOutcome::Invalid;
    };
    let mut horizontal = None;
    let mut vertical = None;
    for keyword in keywords {
        match keyword {
            keyword::OVER | keyword::UNDER if horizontal.is_none() => horizontal = Some(keyword),
            keyword::LEFT | keyword::RIGHT if vertical.is_none() => vertical = Some(keyword),
            _ => return ParseOutcome::Invalid,
        }
    }
    let Some(horizontal) = horizontal else {
        return ParseOutcome::Invalid;
    };
    // If [ right | left ] is omitted, it defaults to right.
    let horizontal = StyleValueData::Keyword { keyword: horizontal };
    let position = match vertical {
        Some(vertical) => value_list(
            vec![horizontal, StyleValueData::Keyword { keyword: vertical }],
            0,
            false,
        ),
        None => horizontal,
    };
    ParseOutcome::Parsed(shared_style_value(position))
}

// https://drafts.csswg.org/css-text-decor-4/#text-emphasis-style-property
// none | [ [ filled | open ] || [ dot | circle | double-circle | triangle | sesame ] ] | <string>
fn parse_text_emphasis_style_property(values: &[ComponentValue]) -> ParseOutcome {
    if let [value] = owned_non_whitespace(values).as_slice()
        && let Some(string) = value.string()
    {
        return ParseOutcome::Parsed(shared_style_value(string_style_value(string)));
    }
    let Some(keywords) = keyword_sequence(values) else {
        return ParseOutcome::Invalid;
    };
    if let [keyword::NONE] = keywords[..] {
        return ParseOutcome::Parsed(shared_style_value(StyleValueData::Keyword { keyword: keyword::NONE }));
    }
    let mut fill = None;
    let mut shape = None;
    for keyword in keywords {
        match keyword {
            keyword::FILLED | keyword::OPEN if fill.is_none() => fill = Some(keyword),
            keyword::DOT | keyword::CIRCLE | keyword::DOUBLE_CIRCLE | keyword::TRIANGLE | keyword::SESAME
                if shape.is_none() =>
            {
                shape = Some(keyword);
            }
            _ => return ParseOutcome::Invalid,
        }
    }
    // If a shape keyword is specified but neither filled nor open is specified, filled is assumed.
    let style = match (fill, shape) {
        (None | Some(keyword::FILLED), Some(shape)) => StyleValueData::Keyword { keyword: shape },
        (Some(fill), Some(shape)) => keyword_value_list(vec![fill, shape]),
        (Some(fill), None) => StyleValueData::Keyword { keyword: fill },
        (None, None) => return ParseOutcome::Invalid,
    };
    ParseOutcome::Parsed(shared_style_value(style))
}

/// The computed text-emphasis-style `open <shape>`.
pub fn open_text_emphasis_style(shape: StyleValueData) -> crate::css::style_value_arc::StyleValueArc {
    shared_style_value(value_list(
        vec![StyleValueData::Keyword { keyword: keyword::OPEN }, shape],
        0,
        false,
    ))
}

// https://drafts.csswg.org/css-inline-3/#typedef-text-edge
// [ text | ideographic | ideographic-ink ] | [ text | ideographic | ideographic-ink | cap | ex ] [ text | ideographic | ideographic-ink | alphabetic ]
pub fn text_edges_from_keywords(keywords: &[u16]) -> Option<(u16, u16)> {
    let is_over_edge = |keyword| {
        matches!(
            keyword,
            keyword::TEXT | keyword::IDEOGRAPHIC | keyword::IDEOGRAPHIC_INK | keyword::CAP | keyword::EX
        )
    };
    let is_under_edge = |keyword| {
        matches!(
            keyword,
            keyword::TEXT | keyword::IDEOGRAPHIC | keyword::IDEOGRAPHIC_INK | keyword::ALPHABETIC
        )
    };
    match *keywords {
        // If only one value is specified, both edges are assigned that same keyword if possible; else text is
        // assumed as the missing value.
        [edge] if is_over_edge(edge) && is_under_edge(edge) => Some((edge, edge)),
        [over] if is_over_edge(over) => Some((over, keyword::TEXT)),
        [under] if is_under_edge(under) => Some((keyword::TEXT, under)),
        [over, under] if is_over_edge(over) && is_under_edge(under) => Some((over, under)),
        _ => None,
    }
}

/// The shortest <text-edge> that sets both of these edges.
fn text_edge_value(over: u16, under: u16) -> StyleValueData {
    if let Some(&edge) = [over, under]
        .iter()
        .find(|&&edge| text_edges_from_keywords(&[edge]) == Some((over, under)))
    {
        return StyleValueData::Keyword { keyword: edge };
    }
    keyword_value_list(vec![over, under])
}

// https://drafts.csswg.org/css-inline-3/#text-box-edge
// auto | <text-edge>
fn parse_text_box_edge_property(values: &[ComponentValue]) -> ParseOutcome {
    let Some(keywords) = keyword_sequence(values) else {
        return ParseOutcome::Invalid;
    };
    if keywords == [keyword::AUTO] {
        return ParseOutcome::Parsed(shared_style_value(StyleValueData::Keyword { keyword: keyword::AUTO }));
    }
    match text_edges_from_keywords(&keywords) {
        Some((over, under)) => ParseOutcome::Parsed(shared_style_value(text_edge_value(over, under))),
        None => ParseOutcome::Invalid,
    }
}

// https://drafts.csswg.org/css-inline-3/#text-box-shorthand
// normal | <'text-box-trim'> || <'text-box-edge'>
fn parse_text_box_shorthand(values: &[ComponentValue]) -> ParseOutcome {
    let Some(keywords) = keyword_sequence(values) else {
        return ParseOutcome::Invalid;
    };
    // If the single keyword normal is specified, it sets text-box-trim to none and text-box-edge to auto.
    let (trim, edge) = if keywords == [keyword::NORMAL] {
        (keyword::NONE, StyleValueData::Keyword { keyword: keyword::AUTO })
    } else {
        let is_trim = |keyword: &u16| keyword_to_text_box_trim(*keyword).is_some();
        let (trim, edge_keywords) = match keywords.iter().position(is_trim) {
            Some(0) => (Some(keywords[0]), &keywords[1..]),
            Some(index) if index == keywords.len() - 1 => (Some(keywords[index]), &keywords[..index]),
            Some(_) => return ParseOutcome::Invalid,
            None => (None, &keywords[..]),
        };
        let edge = match edge_keywords {
            [] | [keyword::AUTO] => StyleValueData::Keyword { keyword: keyword::AUTO },
            _ => match text_edges_from_keywords(edge_keywords) {
                Some((over, under)) => text_edge_value(over, under),
                None => return ParseOutcome::Invalid,
            },
        };
        // Otherwise, omitting the text-box-trim value sets it to trim-both (not the initial value), while omitting
        // the text-box-edge value sets it to auto (the initial value).
        (trim.unwrap_or(keyword::TRIM_BOTH), edge)
    };
    ParseOutcome::Parsed(shared_style_value(shorthand_value(
        property_id::TEXT_BOX,
        vec![property_id::TEXT_BOX_TRIM, property_id::TEXT_BOX_EDGE],
        vec![StyleValueData::Keyword { keyword: trim }, edge],
    )))
}

fn parse_text_underline_position_property(values: &[ComponentValue]) -> ParseOutcome {
    let Some(keywords) = keyword_sequence(values) else {
        return ParseOutcome::Invalid;
    };
    if keywords == [keyword::AUTO] {
        return ParseOutcome::Parsed(shared_style_value(StyleValueData::TextUnderlinePosition {
            horizontal: text_underline_position_horizontal::AUTO,
            vertical: text_underline_position_vertical::AUTO,
        }));
    }
    let mut horizontal = None;
    let mut vertical = None;
    for keyword in keywords {
        if let Some(value) = keyword_to_text_underline_position_horizontal(keyword) {
            if value == text_underline_position_horizontal::AUTO || horizontal.replace(value).is_some() {
                return ParseOutcome::Invalid;
            }
        } else if let Some(value) = keyword_to_text_underline_position_vertical(keyword) {
            if value == text_underline_position_vertical::AUTO || vertical.replace(value).is_some() {
                return ParseOutcome::Invalid;
            }
        } else {
            return ParseOutcome::Invalid;
        }
    }
    ParseOutcome::Parsed(shared_style_value(StyleValueData::TextUnderlinePosition {
        horizontal: horizontal.unwrap_or(text_underline_position_horizontal::AUTO),
        vertical: vertical.unwrap_or(text_underline_position_vertical::AUTO),
    }))
}

fn parse_overflow_clip_margin_property(
    context: &ParseContext,
    property: u16,
    values: &[ComponentValue],
) -> ParseOutcome {
    let mut stream = TokenStream::new(values);
    let mut visual_box = None;
    let mut length = None;
    for _ in 0..2 {
        stream.discard_whitespace();
        if !stream.has_next_token() {
            break;
        }
        if visual_box.is_none()
            && let Some(keyword) = stream
                .next_token()
                .ident()
                .and_then(keyword_from_ascii_case_insensitive)
            && let Some(box_value) = keyword_to_background_box(keyword)
            && matches!(
                box_value,
                background_box::CONTENT_BOX | background_box::PADDING_BOX | background_box::BORDER_BOX
            )
        {
            visual_box = Some(box_value);
            stream.discard_a_token();
            continue;
        }
        if length.is_none()
            && let Some(parsed) = parse_length_from_stream(context, property, &mut stream, NumericRange::NON_NEGATIVE)
        {
            length = Some(parsed);
            continue;
        }
        return ParseOutcome::Invalid;
    }
    stream.discard_whitespace();
    if stream.has_next_token() || (visual_box.is_none() && length.is_none()) {
        return ParseOutcome::Invalid;
    }
    ParseOutcome::Parsed(shared_style_value(StyleValueData::OverflowClipMargin {
        has_visual_box: visual_box.is_some(),
        visual_box: visual_box.unwrap_or(0),
        offset: RetainedStyleValueData::from_owned(length.unwrap_or(StyleValueData::Length {
            value: 0.0,
            unit: px_length_unit(),
        })),
    }))
}

fn parse_grid_auto_flow_property(values: &[ComponentValue]) -> ParseOutcome {
    let mut row = true;
    let mut has_axis = false;
    let mut dense = false;
    for value in values.iter().filter(|value| !value.is_whitespace()) {
        let Some(identifier) = value.ident() else {
            return ParseOutcome::Invalid;
        };
        if equals_ascii_case_insensitive(identifier, b"row") && !has_axis {
            has_axis = true;
        } else if equals_ascii_case_insensitive(identifier, b"column") && !has_axis {
            has_axis = true;
            row = false;
        } else if equals_ascii_case_insensitive(identifier, b"dense") && !dense {
            dense = true;
        } else {
            return ParseOutcome::Invalid;
        }
    }
    if !has_axis && !dense {
        return ParseOutcome::Invalid;
    }
    ParseOutcome::Parsed(shared_style_value(StyleValueData::GridAutoFlow { row, dense }))
}

// https://drafts.csswg.org/css-align-3/#propdef-align-items
// Value: normal | stretch | <baseline-position> | <overflow-position>? <self-position>
fn parse_alignment_property(property: u16, values: &[ComponentValue]) -> ParseOutcome {
    let Some(keywords) = values
        .iter()
        .filter(|value| !value.is_whitespace())
        .map(|value| value.ident().and_then(keyword_from_ascii_case_insensitive))
        .collect::<Option<Vec<_>>>()
    else {
        return ParseOutcome::Invalid;
    };
    let accepted = property_accepted_keywords(property);
    let is_justify = matches!(
        property,
        property_id::JUSTIFY_CONTENT | property_id::JUSTIFY_ITEMS | property_id::JUSTIFY_SELF
    );
    let is_position = |keyword: u16| {
        matches!(
            keyword,
            keyword::START | keyword::END | keyword::CENTER | keyword::FLEX_START | keyword::FLEX_END
        ) || (matches!(
            property,
            property_id::ALIGN_ITEMS | property_id::ALIGN_SELF | property_id::JUSTIFY_ITEMS | property_id::JUSTIFY_SELF
        ) && matches!(keyword, keyword::SELF_START | keyword::SELF_END))
            || (is_justify && matches!(keyword, keyword::LEFT | keyword::RIGHT))
            || (matches!(property, property_id::ALIGN_SELF | property_id::JUSTIFY_SELF) && keyword == keyword::NORMAL)
    };
    let valid = match keywords.as_slice() {
        [keyword] => !matches!(*keyword, keyword::SAFE | keyword::UNSAFE) && accepted.binary_search(keyword).is_ok(),
        [keyword::FIRST | keyword::LAST, keyword::BASELINE] => accepted.binary_search(&keyword::BASELINE).is_ok(),
        [keyword::SAFE | keyword::UNSAFE, position] => is_position(*position),
        [keyword::LEGACY, keyword::LEFT | keyword::RIGHT | keyword::CENTER]
        | [keyword::LEFT | keyword::RIGHT | keyword::CENTER, keyword::LEGACY] => property == property_id::JUSTIFY_ITEMS,
        _ => false,
    };
    if !valid {
        return ParseOutcome::Invalid;
    }
    let value = match keywords.as_slice() {
        [keyword] | [keyword::FIRST, keyword @ keyword::BASELINE] => StyleValueData::Keyword { keyword: *keyword },
        [keyword::LEFT | keyword::RIGHT | keyword::CENTER, keyword::LEGACY] => value_list(
            vec![
                StyleValueData::Keyword {
                    keyword: keyword::LEGACY,
                },
                StyleValueData::Keyword { keyword: keywords[0] },
            ],
            0,
            false,
        ),
        _ => value_list(
            keywords
                .iter()
                .map(|&keyword| StyleValueData::Keyword { keyword })
                .collect(),
            0,
            false,
        ),
    };
    ParseOutcome::Parsed(shared_style_value(value))
}

fn parse_paint_property(context: &ParseContext, property: u16, values: &[ComponentValue]) -> ParseOutcome {
    if single_non_whitespace_value(values)
        .and_then(ComponentValue::ident)
        .and_then(keyword_from_ascii_case_insensitive)
        .is_some_and(|keyword| keyword == keyword::NONE)
    {
        let keyword =
            keyword_from_ascii_case_insensitive(single_non_whitespace_value(values).unwrap().ident().unwrap()).unwrap();
        return ParseOutcome::Parsed(shared_style_value(StyleValueData::Keyword { keyword }));
    }
    let mut stream = TokenStream::new(values);
    if let Some(color) = parse_color_value(context, property, &mut stream, false) {
        stream.discard_whitespace();
        if !stream.has_next_token() {
            return ParseOutcome::Parsed(shared_style_value(color));
        }
    }

    let mut stream = TokenStream::new(values);
    stream.discard_whitespace();
    let Some(url) = parse_url_value(context, stream.next_token()) else {
        return ParseOutcome::Invalid;
    };
    stream.discard_a_token();
    stream.discard_whitespace();
    let fallback = if !stream.has_next_token() {
        None
    } else if stream
        .next_token()
        .ident()
        .and_then(keyword_from_ascii_case_insensitive)
        .is_some_and(|keyword| keyword == keyword::NONE)
    {
        stream.discard_a_token();
        Some(StyleValueData::Keyword { keyword: keyword::NONE })
    } else {
        parse_color_value(context, property, &mut stream, false)
    };
    stream.discard_whitespace();
    if stream.has_next_token() {
        return ParseOutcome::Invalid;
    }
    let parsed = vec![url, fallback.unwrap_or(StyleValueData::EmptyOptional)];
    ParseOutcome::Parsed(shared_style_value(value_list(parsed, 0, true)))
}

fn parse_repeat_item(values: &[ComponentValue]) -> Option<StyleValueData> {
    let identifiers = values
        .iter()
        .filter(|value| !value.is_whitespace())
        .map(ComponentValue::ident)
        .collect::<Option<Vec<_>>>()?;
    let repetition = |identifier: &[u16]| {
        repetition::NAMES
            .iter()
            .position(|name| equals_ascii_case_insensitive(identifier, name.as_bytes()))
            .and_then(|value| u8::try_from(value).ok())
    };
    match identifiers.as_slice() {
        [value] if equals_ascii_case_insensitive(value, b"repeat-x") => Some(StyleValueData::RepeatStyle {
            repeat_x: repetition::REPEAT,
            repeat_y: repetition::NO_REPEAT,
        }),
        [value] if equals_ascii_case_insensitive(value, b"repeat-y") => Some(StyleValueData::RepeatStyle {
            repeat_x: repetition::NO_REPEAT,
            repeat_y: repetition::REPEAT,
        }),
        [x] => {
            let x = repetition(x)?;
            Some(StyleValueData::RepeatStyle {
                repeat_x: x,
                repeat_y: x,
            })
        }
        [x, y] => Some(StyleValueData::RepeatStyle {
            repeat_x: repetition(x)?,
            repeat_y: repetition(y)?,
        }),
        _ => None,
    }
}

fn parse_repeat_property(values: &[ComponentValue]) -> ParseOutcome {
    let parsed = values
        .split(ComponentValue::is_comma)
        .map(parse_repeat_item)
        .collect::<Option<Vec<_>>>();
    let Some(parsed) = parsed else {
        return ParseOutcome::Invalid;
    };
    ParseOutcome::Parsed(shared_style_value(value_list(parsed, 1, true)))
}

fn parse_background_size_item(
    context: &ParseContext,
    property: u16,
    values: &[ComponentValue],
    repeat_width: bool,
) -> Option<StyleValueData> {
    let non_whitespace = values.iter().filter(|value| !value.is_whitespace()).collect::<Vec<_>>();
    if non_whitespace.len() == 1
        && let Some(keyword) = non_whitespace[0].ident().and_then(keyword_from_ascii_case_insensitive)
        && matches!(keyword, keyword::COVER | keyword::CONTAIN)
    {
        return Some(StyleValueData::Keyword { keyword });
    }
    if non_whitespace.is_empty() || non_whitespace.len() > 2 {
        return None;
    }
    let parse_size = |value: &ComponentValue| {
        parse_specific_keyword(value, &[keyword::AUTO]).or_else(|| {
            if let Some((name, arguments)) = value.function()
                && math_function_from_name(name).is_some()
            {
                parse_calculated_numeric_value_with_ranges(
                    context,
                    property,
                    VALUE_TYPE_LENGTH,
                    Some(VALUE_TYPE_LENGTH),
                    NumericRange::NON_NEGATIVE,
                    name,
                    arguments,
                )
            } else {
                parse_length_percentage_value(
                    context,
                    property,
                    value,
                    NumericRange::NON_NEGATIVE,
                    NumericRange::NON_NEGATIVE,
                )
            }
        })
    };
    let size_x = parse_size(non_whitespace[0])?;
    let size_y = if non_whitespace.len() == 2 {
        parse_size(non_whitespace[1])?
    } else if repeat_width {
        size_x.clone()
    } else {
        StyleValueData::Keyword { keyword: keyword::AUTO }
    };
    Some(StyleValueData::BackgroundSize(StyleValueBox::new(
        BackgroundSizePayload {
            size_x: RetainedStyleValueData::from_owned(size_x),
            size_y: RetainedStyleValueData::from_owned(size_y),
        },
    )))
}

fn parse_background_size_property(context: &ParseContext, property: u16, values: &[ComponentValue]) -> ParseOutcome {
    // INTEROP: Chromium and WebKit repeat a single -webkit-background-size as the height.
    //          Like Chromium, do this only at the end of the declaration, not before a comma.
    let webkit_background_size = context.is_parsing_property_named(b"-webkit-background-size");
    let mut items = values.split(ComponentValue::is_comma).peekable();
    let mut parsed = Vec::new();
    while let Some(item) = items.next() {
        let repeat_width = webkit_background_size && items.peek().is_none();
        let Some(size) = parse_background_size_item(context, property, item, repeat_width) else {
            return ParseOutcome::Invalid;
        };
        parsed.push(size);
    }
    ParseOutcome::Parsed(shared_style_value(value_list(parsed, 1, true)))
}

fn parse_border_image_slice_property(context: &ParseContext, property: u16, values: &[ComponentValue]) -> ParseOutcome {
    let mut slices = Vec::new();
    let mut fill = false;
    let significant = values.iter().filter(|value| !value.is_whitespace()).collect::<Vec<_>>();
    for (index, value) in significant.iter().enumerate() {
        if value
            .ident()
            .is_some_and(|identifier| equals_ascii_case_insensitive(identifier, b"fill"))
        {
            if fill || (index != 0 && index + 1 != significant.len()) {
                return ParseOutcome::Invalid;
            }
            fill = true;
            continue;
        }
        if slices.len() == 4 {
            return ParseOutcome::Invalid;
        }
        let parsed = if let Some((name, arguments)) = value.function()
            && math_function_from_name(name).is_some()
        {
            parse_calculated_numeric_value_with_ranges(
                context,
                property,
                VALUE_TYPE_NUMBER,
                None,
                NumericRange::NON_NEGATIVE,
                name,
                arguments,
            )
            .or_else(|| {
                parse_calculated_numeric_value_with_ranges(
                    context,
                    property,
                    VALUE_TYPE_PERCENTAGE,
                    None,
                    NumericRange::NON_NEGATIVE,
                    name,
                    arguments,
                )
            })
        } else {
            parse_number_percentage_value(value, NumericRange::NON_NEGATIVE, NumericRange::NON_NEGATIVE)
        };
        let Some(parsed) = parsed else {
            return ParseOutcome::Invalid;
        };
        slices.push(parsed);
    }
    let (top, right, bottom, left) = match slices.as_slice() {
        [all] => (all, all, all, all),
        [vertical, horizontal] => (vertical, horizontal, vertical, horizontal),
        [top, horizontal, bottom] => (top, horizontal, bottom, horizontal),
        [top, right, bottom, left] => (top, right, bottom, left),
        _ => return ParseOutcome::Invalid,
    };
    ParseOutcome::Parsed(shared_style_value(StyleValueData::BorderImageSlice(
        StyleValueBox::new(BorderImageSlicePayload {
            top: RetainedStyleValueData::from_owned(top.clone()),
            right: RetainedStyleValueData::from_owned(right.clone()),
            bottom: RetainedStyleValueData::from_owned(bottom.clone()),
            left: RetainedStyleValueData::from_owned(left.clone()),
            fill,
        }),
    )))
}

fn parse_shadow_item(
    context: &ParseContext,
    property: u16,
    values: &[ComponentValue],
    is_text_shadow: bool,
) -> Option<StyleValueData> {
    let mut stream = TokenStream::new(values);
    stream.discard_whitespace();
    let mut color = None;
    let mut offset_x = None;
    let mut offset_y = None;
    let mut blur_radius = None;
    let mut spread_distance = None;
    let mut inset = false;

    while stream.has_next_token() {
        if let Some(parsed_color) = parse_color_value(context, property, &mut stream, false) {
            if color.is_some() {
                return None;
            }
            color = Some(parsed_color);
            stream.discard_whitespace();
            continue;
        }

        if !is_text_shadow
            && !inset
            && stream
                .next_token()
                .ident()
                .is_some_and(|identifier| equals_ascii_case_insensitive(identifier, b"inset"))
        {
            inset = true;
            stream.discard_a_token();
            stream.discard_whitespace();
            continue;
        }

        if offset_x.is_none() {
            let parsed_offset_x = parse_length_from_stream(context, property, &mut stream, NumericRange::INFINITE)?;
            stream.discard_whitespace();
            if !stream.has_next_token() {
                return None;
            }
            let parsed_offset_y = parse_length_from_stream(context, property, &mut stream, NumericRange::INFINITE)?;
            offset_x = Some(parsed_offset_x);
            offset_y = Some(parsed_offset_y);
            stream.discard_whitespace();

            if stream.has_next_token()
                && let Some(parsed_blur_radius) =
                    parse_length_from_stream(context, property, &mut stream, NumericRange::NON_NEGATIVE)
            {
                blur_radius = Some(parsed_blur_radius);
                stream.discard_whitespace();
                if !is_text_shadow
                    && stream.has_next_token()
                    && let Some(parsed_spread_distance) =
                        parse_length_from_stream(context, property, &mut stream, NumericRange::INFINITE)
                {
                    spread_distance = Some(parsed_spread_distance);
                    stream.discard_whitespace();
                }
            }
            continue;
        }

        return None;
    }

    Some(StyleValueData::Shadow(StyleValueBox::new(ShadowPayload {
        shadow_type: u8::from(is_text_shadow),
        color: color.map_or_else(RetainedStyleValueData::none, RetainedStyleValueData::from_owned),
        offset_x: RetainedStyleValueData::from_owned(offset_x?),
        offset_y: RetainedStyleValueData::from_owned(offset_y?),
        blur_radius: blur_radius.map_or_else(RetainedStyleValueData::none, RetainedStyleValueData::from_owned),
        spread_distance: spread_distance.map_or_else(RetainedStyleValueData::none, RetainedStyleValueData::from_owned),
        placement: u8::from(inset),
    })))
}

fn parse_shadow_property(context: &ParseContext, property: u16, values: &[ComponentValue]) -> ParseOutcome {
    if single_non_whitespace_value(values)
        .and_then(ComponentValue::ident)
        .is_some_and(|identifier| equals_ascii_case_insensitive(identifier, b"none"))
    {
        return ParseOutcome::Parsed(shared_style_value(StyleValueData::Keyword { keyword: keyword::NONE }));
    }
    let is_text_shadow = property == property_id::TEXT_SHADOW;
    let parsed = values
        .split(ComponentValue::is_comma)
        .map(|item| parse_shadow_item(context, property, item, is_text_shadow))
        .collect::<Option<Vec<_>>>();
    parsed.map_or(ParseOutcome::Invalid, |parsed| {
        ParseOutcome::Parsed(shared_style_value(value_list(parsed, 1, true)))
    })
}

fn parse_position_area_keywords(keywords: &[u16]) -> Option<StyleValueData> {
    let x = [
        keyword::LEFT,
        keyword::CENTER,
        keyword::RIGHT,
        keyword::SPAN_LEFT,
        keyword::SPAN_RIGHT,
        keyword::X_START,
        keyword::X_END,
        keyword::SPAN_X_START,
        keyword::SPAN_X_END,
        keyword::SELF_X_START,
        keyword::SELF_X_END,
        keyword::SPAN_SELF_X_START,
        keyword::SPAN_SELF_X_END,
        keyword::SPAN_ALL,
    ];
    let y = [
        keyword::TOP,
        keyword::CENTER,
        keyword::BOTTOM,
        keyword::SPAN_TOP,
        keyword::SPAN_BOTTOM,
        keyword::Y_START,
        keyword::Y_END,
        keyword::SPAN_Y_START,
        keyword::SPAN_Y_END,
        keyword::SELF_Y_START,
        keyword::SELF_Y_END,
        keyword::SPAN_SELF_Y_START,
        keyword::SPAN_SELF_Y_END,
        keyword::SPAN_ALL,
    ];
    let block = [
        keyword::BLOCK_START,
        keyword::CENTER,
        keyword::BLOCK_END,
        keyword::SPAN_BLOCK_START,
        keyword::SPAN_BLOCK_END,
        keyword::SPAN_ALL,
    ];
    let inline = [
        keyword::INLINE_START,
        keyword::CENTER,
        keyword::INLINE_END,
        keyword::SPAN_INLINE_START,
        keyword::SPAN_INLINE_END,
        keyword::SPAN_ALL,
    ];
    let self_block = [
        keyword::SELF_BLOCK_START,
        keyword::CENTER,
        keyword::SELF_BLOCK_END,
        keyword::SPAN_SELF_BLOCK_START,
        keyword::SPAN_SELF_BLOCK_END,
        keyword::SPAN_ALL,
    ];
    let self_inline = [
        keyword::SELF_INLINE_START,
        keyword::CENTER,
        keyword::SELF_INLINE_END,
        keyword::SPAN_SELF_INLINE_START,
        keyword::SPAN_SELF_INLINE_END,
        keyword::SPAN_ALL,
    ];
    let start_end = [
        keyword::START,
        keyword::CENTER,
        keyword::END,
        keyword::SPAN_START,
        keyword::SPAN_END,
        keyword::SPAN_ALL,
    ];
    let self_start_end = [
        keyword::SELF_START,
        keyword::CENTER,
        keyword::SELF_END,
        keyword::SPAN_SELF_START,
        keyword::SPAN_SELF_END,
        keyword::SPAN_ALL,
    ];
    let categories = [
        (&x[..], &y[..]),
        (&block[..], &inline[..]),
        (&self_block[..], &self_inline[..]),
    ];
    let ambiguous = [
        keyword::CENTER,
        keyword::SPAN_ALL,
        keyword::START,
        keyword::END,
        keyword::SELF_START,
        keyword::SELF_END,
        keyword::SPAN_START,
        keyword::SPAN_END,
        keyword::SPAN_SELF_START,
        keyword::SPAN_SELF_END,
    ];

    if let [keyword] = keywords {
        let accepted = categories
            .iter()
            .any(|(first, second)| first.contains(keyword) || second.contains(keyword))
            || start_end.contains(keyword)
            || self_start_end.contains(keyword);
        return accepted.then_some(StyleValueData::Keyword { keyword: *keyword });
    }
    let [first, second] = keywords else {
        return None;
    };
    let canonical = categories
        .iter()
        .find_map(|(first_axis, second_axis)| {
            if first_axis.contains(first) && second_axis.contains(second) {
                Some((*first, *second))
            } else if second_axis.contains(first) && first_axis.contains(second) {
                Some((*second, *first))
            } else {
                None
            }
        })
        .or_else(|| {
            (start_end.contains(first) && start_end.contains(second)
                || self_start_end.contains(first) && self_start_end.contains(second))
            .then_some((*first, *second))
        })?;
    if !ambiguous.contains(&canonical.0) && canonical.1 == keyword::SPAN_ALL {
        return Some(StyleValueData::Keyword { keyword: canonical.0 });
    }
    if !ambiguous.contains(&canonical.1) && canonical.0 == keyword::SPAN_ALL {
        return Some(StyleValueData::Keyword { keyword: canonical.1 });
    }
    Some(keyword_value_list(vec![canonical.0, canonical.1]))
}

fn parse_position_area_property(values: &[ComponentValue]) -> ParseOutcome {
    let Some(keywords) = keyword_sequence(values) else {
        return ParseOutcome::Invalid;
    };
    if keywords == [keyword::NONE] {
        return ParseOutcome::Parsed(shared_style_value(StyleValueData::Keyword { keyword: keyword::NONE }));
    }
    parse_position_area_keywords(&keywords).map_or(ParseOutcome::Invalid, |value| {
        ParseOutcome::Parsed(shared_style_value(value))
    })
}

fn parse_position_try_fallbacks_property(context: &ParseContext, values: &[ComponentValue]) -> ParseOutcome {
    if keyword_sequence(values).is_some_and(|keywords| keywords == [keyword::NONE]) {
        return ParseOutcome::Parsed(shared_style_value(StyleValueData::Keyword { keyword: keyword::NONE }));
    }
    let parsed = values
        .split(ComponentValue::is_comma)
        .map(|item| {
            if let Some(keywords) = keyword_sequence(item)
                && let Some(position_area) = parse_position_area_keywords(&keywords)
            {
                return Some(position_area);
            }
            let mut dashed_ident = None;
            let mut tactics = Vec::new();
            let mut has_tactic_before_ident = false;
            let mut has_tactic_after_ident = false;
            for value in item.iter().filter(|value| !value.is_whitespace()) {
                if let Some(keyword) = value.ident().and_then(keyword_from_ascii_case_insensitive)
                    && matches!(
                        keyword,
                        keyword::FLIP_BLOCK
                            | keyword::FLIP_INLINE
                            | keyword::FLIP_START
                            | keyword::FLIP_X
                            | keyword::FLIP_Y
                    )
                {
                    if dashed_ident.is_some() {
                        has_tactic_after_ident = true;
                    } else {
                        has_tactic_before_ident = true;
                    }
                    if has_tactic_before_ident && has_tactic_after_ident {
                        return None;
                    }
                    if tactics.iter().any(|existing| {
                        matches!(existing, StyleValueData::Keyword { keyword: existing } if *existing == keyword)
                    }) {
                        return None;
                    }
                    tactics.push(StyleValueData::Keyword { keyword });
                } else if dashed_ident.is_none() {
                    dashed_ident = Some(parse_dashed_ident_value(context, value)?);
                } else {
                    return None;
                }
            }
            let mut parts = Vec::new();
            if let Some(dashed_ident) = dashed_ident {
                parts.push(dashed_ident);
            }
            if !tactics.is_empty() {
                parts.push(value_list(tactics, 0, true));
            }
            (!parts.is_empty()).then(|| value_list(parts, 0, true))
        })
        .collect::<Option<Vec<_>>>();
    parsed.map_or(ParseOutcome::Invalid, |parsed| {
        ParseOutcome::Parsed(shared_style_value(value_list(parsed, 1, true)))
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TransformOriginAxis {
    None,
    X,
    Y,
}

struct TransformOriginOffset {
    axis: TransformOriginAxis,
    value: StyleValueData,
    is_numeric: bool,
}

fn parse_transform_origin_offset(
    context: &ParseContext,
    property: u16,
    value: &ComponentValue,
) -> Option<TransformOriginOffset> {
    if let Some(keyword) = value.ident().and_then(keyword_from_ascii_case_insensitive) {
        let axis = match keyword {
            keyword::LEFT | keyword::RIGHT => TransformOriginAxis::X,
            keyword::TOP | keyword::BOTTOM => TransformOriginAxis::Y,
            keyword::CENTER => TransformOriginAxis::None,
            _ => return None,
        };
        return Some(TransformOriginOffset {
            axis,
            value: StyleValueData::Keyword { keyword },
            is_numeric: false,
        });
    }
    let mut tokens = TokenStream::new(std::slice::from_ref(value));
    let value = parse_length_percentage_from_stream(
        context,
        property,
        &mut tokens,
        NumericRange::INFINITE,
        NumericRange::INFINITE,
    )?;
    Some(TransformOriginOffset {
        axis: TransformOriginAxis::None,
        value,
        is_numeric: true,
    })
}

fn parse_transform_origin_property(context: &ParseContext, property: u16, values: &[ComponentValue]) -> ParseOutcome {
    let significant = values.iter().filter(|value| !value.is_whitespace()).collect::<Vec<_>>();
    if significant.is_empty() || significant.len() > 3 {
        return ParseOutcome::Invalid;
    }
    let Some(first) = parse_transform_origin_offset(context, property, significant[0]) else {
        return ParseOutcome::Invalid;
    };
    let zero = || StyleValueData::Length {
        value: 0.0,
        unit: px_length_unit(),
    };
    if significant.len() == 1 {
        let (x, y) = if first.axis == TransformOriginAxis::Y {
            (
                StyleValueData::Keyword {
                    keyword: keyword::CENTER,
                },
                first.value,
            )
        } else {
            (
                first.value,
                StyleValueData::Keyword {
                    keyword: keyword::CENTER,
                },
            )
        };
        return ParseOutcome::Parsed(shared_style_value(value_list(vec![x, y, zero()], 0, false)));
    }
    let Some(second) = parse_transform_origin_offset(context, property, significant[1]) else {
        return ParseOutcome::Invalid;
    };
    if (first.is_numeric && second.axis == TransformOriginAxis::X)
        || (second.is_numeric && first.axis == TransformOriginAxis::Y)
        || (first.axis == TransformOriginAxis::X && second.axis == TransformOriginAxis::X)
        || (first.axis == TransformOriginAxis::Y && second.axis == TransformOriginAxis::Y)
    {
        return ParseOutcome::Invalid;
    }
    let z = if significant.len() == 3 {
        let value = significant[2];
        let parsed = if let Some((name, arguments)) = value.function()
            && math_function_from_name(name).is_some()
        {
            parse_calculated_numeric_value_with_ranges(
                context,
                property,
                VALUE_TYPE_LENGTH,
                None,
                NumericRange::INFINITE,
                name,
                arguments,
            )
        } else {
            parse_length_value(context, property, value, NumericRange::INFINITE)
        };
        let Some(parsed) = parsed else {
            return ParseOutcome::Invalid;
        };
        parsed
    } else {
        zero()
    };
    let (x, y) = match (first.axis, second.axis) {
        (TransformOriginAxis::X, _) => (first.value, second.value),
        (TransformOriginAxis::Y, _) => (second.value, first.value),
        (TransformOriginAxis::None, TransformOriginAxis::X) => (second.value, first.value),
        _ => (first.value, second.value),
    };
    ParseOutcome::Parsed(shared_style_value(value_list(vec![x, y, z], 0, false)))
}

fn parse_comma_separated_dashed_ident_list(
    context: &ParseContext,
    values: &[ComponentValue],
) -> Option<StyleValueData> {
    let values = values
        .split(ComponentValue::is_comma)
        .map(|item| parse_dashed_ident_value(context, single_non_whitespace_value(item)?))
        .collect::<Option<Vec<_>>>()?;
    Some(value_list(values, 1, true))
}

fn parse_custom_ident_list(
    context: &ParseContext,
    values: &[ComponentValue],
    blacklist: &[&str],
) -> Option<StyleValueData> {
    let names = values
        .iter()
        .filter(|value| !value.is_whitespace())
        .map(|value| parse_custom_ident_value(context, value, blacklist))
        .collect::<Option<Vec<_>>>()?;
    match names.as_slice() {
        [] => None,
        [_] => names.into_iter().next(),
        _ => Some(value_list(names, 0, false)),
    }
}

// https://drafts.csswg.org/css-transitions-1/#transition-property-property
fn parse_transition_property_name(value: &ComponentValue) -> Option<StyleValueData> {
    let name = value.ident()?;
    if !is_valid_custom_ident(name, &["none"]) {
        return None;
    }

    // INTEROP: Chromium and Firefox lowercase recognized property names, including aliases and "all".
    //          Preserve the case of custom property names and unknown identifiers.
    let lowercase;
    let name = if name.iter().any(|&unit| ascii_lowercase(unit) != unit)
        && property_id_from_name(name).is_some_and(|id| id != property_id::CUSTOM)
    {
        lowercase = name
            .iter()
            .copied()
            .map(ascii_lowercase)
            .collect::<smallvec::SmallVec<[u16; 32]>>();
        lowercase.as_slice()
    } else {
        name
    };
    Some(StyleValueData::CustomIdent {
        custom_ident: CssString::from_utf16(name),
    })
}

fn parse_special_text_property(context: &ParseContext, property: u16, values: &[ComponentValue]) -> ParseOutcome {
    if !matches!(
        property,
        property_id::ANCHOR_NAME
            | property_id::ANCHOR_SCOPE
            | property_id::CONTAINER_NAME
            | property_id::FONT_LANGUAGE_OVERRIDE
            | property_id::POSITION_ANCHOR
            | property_id::TIMELINE_SCOPE
            | property_id::TRANSITION_PROPERTY
            | property_id::VIEW_TRANSITION_CLASS
            | property_id::WILL_CHANGE
    ) {
        return ParseOutcome::NotHandled;
    }
    if contains_unported_function(values) {
        return ParseOutcome::NotHandled;
    }

    let single_value = single_non_whitespace_value(values);
    let parsed = match property {
        property_id::ANCHOR_NAME => single_value
            .and_then(|value| parse_specific_keyword(value, &[keyword::NONE]))
            .or_else(|| parse_comma_separated_dashed_ident_list(context, values)),
        property_id::ANCHOR_SCOPE | property_id::TIMELINE_SCOPE => single_value
            .and_then(|value| parse_specific_keyword(value, &[keyword::NONE, keyword::ALL]))
            .or_else(|| parse_comma_separated_dashed_ident_list(context, values)),
        property_id::POSITION_ANCHOR => single_value.and_then(|value| {
            parse_specific_keyword(value, &[keyword::NORMAL, keyword::NONE, keyword::AUTO])
                .or_else(|| parse_dashed_ident_value(context, value))
        }),
        property_id::CONTAINER_NAME => single_value
            .and_then(|value| parse_specific_keyword(value, &[keyword::NONE]))
            .or_else(|| parse_custom_ident_list(context, values, &["none", "and", "not", "or"])),
        // https://drafts.csswg.org/css-view-transitions-2/#view-transition-class-prop
        // none | <custom-ident>+
        // none is an invalid <custom-ident> for view-transition-class, even when combined with another <custom-ident>.
        property_id::VIEW_TRANSITION_CLASS => single_value
            .and_then(|value| parse_specific_keyword(value, &[keyword::NONE]))
            .or_else(|| parse_custom_ident_list(context, values, &["none"])),
        property_id::FONT_LANGUAGE_OVERRIDE => single_value.and_then(|value| {
            if let Some(normal) = parse_specific_keyword(value, &[keyword::NORMAL]) {
                return Some(normal);
            }
            let string = value.string()?;
            if string.is_empty() || string.len() > 4 || !string.iter().all(|&code_unit| code_unit <= 0x7f) {
                return None;
            }
            let trimmed_length = string
                .iter()
                .rposition(|code_unit| !matches!(*code_unit, 0x09..=0x0d | 0x20))
                .map(|index| index + 1)?;
            Some(string_style_value(&string[..trimmed_length]))
        }),
        property_id::TRANSITION_PROPERTY => {
            if let Some(none) = single_value.and_then(|value| parse_specific_keyword(value, &[keyword::NONE])) {
                Some(value_list(vec![none], 1, true))
            } else {
                (|| {
                    let properties = values
                        .split(ComponentValue::is_comma)
                        .map(|item| parse_transition_property_name(single_non_whitespace_value(item)?))
                        .collect::<Option<Vec<_>>>()?;
                    Some(value_list(properties, 1, true))
                })()
            }
        }
        property_id::WILL_CHANGE => {
            if let Some(auto) = single_value.and_then(|value| parse_specific_keyword(value, &[keyword::AUTO])) {
                Some(auto)
            } else {
                (|| {
                    let features = values
                        .split(ComponentValue::is_comma)
                        .map(|item| {
                            let value = single_non_whitespace_value(item)?;
                            parse_specific_keyword(value, &[keyword::SCROLL_POSITION, keyword::CONTENTS]).or_else(
                                || {
                                    parse_custom_ident_value(
                                        context,
                                        value,
                                        &["all", "auto", "contents", "none", "scroll-position", "will-change"],
                                    )
                                },
                            )
                        })
                        .collect::<Option<Vec<_>>>()?;
                    Some(value_list(features, 1, true))
                })()
            }
        }
        _ => unreachable!(),
    };
    parsed.map_or(ParseOutcome::Invalid, |parsed| {
        ParseOutcome::Parsed(shared_style_value(parsed))
    })
}

fn parse_color_scheme_property(_context: &ParseContext, values: &[ComponentValue]) -> ParseOutcome {
    let non_whitespace = values.iter().filter(|value| !value.is_whitespace()).collect::<Vec<_>>();
    if non_whitespace.len() == 1
        && non_whitespace[0]
            .ident()
            .is_some_and(|ident| equals_ascii_case_insensitive(ident, b"normal"))
    {
        return ParseOutcome::Parsed(shared_style_value(StyleValueData::ColorScheme(StyleValueBox::new(
            ColorSchemePayload {
                schemes: CssStringList::from_strings(Vec::new()),
                scheme_codes: RetainedByteList::from_vec(Vec::new()),
                only: false,
            },
        ))));
    }

    let mut only = false;
    let mut schemes = Vec::new();
    let mut scheme_codes = Vec::new();
    for (index, value) in non_whitespace.iter().enumerate() {
        let Some(identifier) = value.ident() else {
            return ParseOutcome::Invalid;
        };
        if equals_ascii_case_insensitive(identifier, b"only") {
            if only || (index != 0 && index + 1 != non_whitespace.len()) {
                return ParseOutcome::Invalid;
            }
            only = true;
            continue;
        }
        if !is_valid_custom_ident(identifier, &["normal"]) {
            return ParseOutcome::Invalid;
        }
        let scheme = CssString::from_utf16(identifier);
        schemes.push(scheme);
        scheme_codes.push(if equals_ascii_case_insensitive(identifier, b"dark") {
            1
        } else if equals_ascii_case_insensitive(identifier, b"light") {
            2
        } else {
            0
        });
    }
    if schemes.is_empty() {
        return ParseOutcome::Invalid;
    }
    ParseOutcome::Parsed(shared_style_value(StyleValueData::ColorScheme(StyleValueBox::new(
        ColorSchemePayload {
            schemes: CssStringList::from_strings(schemes),
            scheme_codes: RetainedByteList::from_vec(scheme_codes),
            only,
        },
    ))))
}

fn parse_quotes_property(_context: &ParseContext, values: &[ComponentValue]) -> ParseOutcome {
    if let Some(value) = single_non_whitespace_value(values)
        && let Some(keyword) = parse_specific_keyword(value, &[keyword::AUTO, keyword::NONE])
    {
        return ParseOutcome::Parsed(shared_style_value(keyword));
    }
    let strings = values
        .iter()
        .filter(|value| !value.is_whitespace())
        .map(|value| value.string().map(string_style_value))
        .collect::<Option<Vec<_>>>();
    let Some(strings) = strings else {
        return ParseOutcome::Invalid;
    };
    if strings.len() % 2 != 0 {
        return ParseOutcome::Invalid;
    }
    ParseOutcome::Parsed(shared_style_value(value_list(strings, 0, false)))
}

fn parse_counter_definitions_property(
    context: &ParseContext,
    property: u16,
    values: &[ComponentValue],
) -> ParseOutcome {
    if let Some(value) = single_non_whitespace_value(values)
        && let Some(none) = parse_specific_keyword(value, &[keyword::NONE])
    {
        return ParseOutcome::Parsed(shared_style_value(none));
    }

    let allow_reversed = property == property_id::COUNTER_RESET;
    let default_value = i32::from(property == property_id::COUNTER_INCREMENT);
    let mut tokens = TokenStream::new(values);
    let mut definitions = Vec::new();
    tokens.discard_whitespace();
    while tokens.has_next_token() {
        let (name, is_reversed) = if let Some(identifier) = tokens.next_token().ident() {
            if !is_valid_custom_ident(identifier, &["none"]) {
                return ParseOutcome::Invalid;
            }
            let name = CssString::from_utf16(identifier);
            tokens.discard_a_token();
            (name, false)
        } else if allow_reversed {
            let Some((name, arguments)) = tokens.next_token().function() else {
                return ParseOutcome::Invalid;
            };
            if !equals_ascii_case_insensitive(name, b"reversed") {
                return ParseOutcome::Invalid;
            }
            let Some(identifier) = single_non_whitespace_value(arguments).and_then(ComponentValue::ident) else {
                return ParseOutcome::Invalid;
            };
            if !is_valid_custom_ident(identifier, &["none"]) {
                return ParseOutcome::Invalid;
            }
            let name = CssString::from_utf16(identifier);
            tokens.discard_a_token();
            (name, true)
        } else {
            return ParseOutcome::Invalid;
        };
        tokens.discard_whitespace();
        let value = if tokens.has_next_token() {
            let mut candidate = tokens.clone();
            parse_integer_from_stream(context, property, &mut candidate, NumericRange::INFINITE).map(|value| {
                tokens = candidate;
                RetainedStyleValueData::from_owned(value)
            })
        } else {
            None
        };
        let value = value.unwrap_or_else(|| {
            if is_reversed {
                RetainedStyleValueData::none()
            } else {
                RetainedStyleValueData::from_owned(StyleValueData::Integer { value: default_value })
            }
        });
        definitions.push(RetainedCounterDefinition::new(name, is_reversed, value));
        tokens.discard_whitespace();
    }
    if definitions.is_empty() {
        return ParseOutcome::Invalid;
    }
    ParseOutcome::Parsed(shared_style_value(StyleValueData::CounterDefinitions(
        StyleValueBox::new(CounterDefinitionsPayload {
            counter_definitions: RetainedCounterDefinitionList::from_vec(definitions),
        }),
    )))
}

fn parse_counter_style(_context: &ParseContext, value: &ComponentValue) -> Option<StyleValueData> {
    if let Some(identifier) = value.ident() {
        if !is_valid_custom_ident(identifier, &["none"]) {
            return None;
        }
        return Some(StyleValueData::CounterStyle(StyleValueBox::new(CounterStylePayload {
            is_symbols: false,
            name: normalized_counter_style_name(identifier),
            symbols_type: symbols_type::SYMBOLIC,
            symbols: CssStringList::from_strings(Vec::new()),
        })));
    }

    let (name, arguments) = value.function()?;
    if !equals_ascii_case_insensitive(name, b"symbols") {
        return None;
    }
    let mut tokens = TokenStream::new(arguments);
    tokens.discard_whitespace();
    let mut symbol_type = symbols_type::SYMBOLIC;
    if let Some(keyword) = tokens
        .next_token()
        .ident()
        .and_then(keyword_from_ascii_case_insensitive)
        .and_then(keyword_to_symbols_type)
    {
        symbol_type = keyword;
        tokens.discard_a_token();
    }
    tokens.discard_whitespace();
    let mut symbols = Vec::new();
    while let Some(string) = tokens.next_token().string() {
        symbols.push(CssString::from_utf16(string));
        tokens.discard_a_token();
        tokens.discard_whitespace();
    }
    if tokens.has_next_token()
        || symbols.is_empty()
        || (matches!(symbol_type, symbols_type::ALPHABETIC | symbols_type::NUMERIC) && symbols.len() < 2)
    {
        return None;
    }
    Some(StyleValueData::CounterStyle(StyleValueBox::new(CounterStylePayload {
        is_symbols: true,
        name: CssString::none(),
        symbols_type: symbol_type,
        symbols: CssStringList::from_strings(symbols),
    })))
}

fn parse_list_style_type_property(context: &ParseContext, values: &[ComponentValue]) -> ParseOutcome {
    let parsed = single_non_whitespace_value(values).and_then(|value| {
        parse_specific_keyword(value, &[keyword::NONE])
            .or_else(|| value.string().map(string_style_value))
            .or_else(|| parse_counter_style(context, value))
    });
    parsed.map_or(ParseOutcome::Invalid, |parsed| {
        ParseOutcome::Parsed(shared_style_value(parsed))
    })
}

fn parse_counter_function(context: &ParseContext, value: &ComponentValue) -> Option<StyleValueData> {
    let (name, arguments) = value.function()?;
    let function = if equals_ascii_case_insensitive(name, b"counter") {
        0
    } else if equals_ascii_case_insensitive(name, b"counters") {
        1
    } else {
        return None;
    };
    let parts = arguments.split(ComponentValue::is_comma).collect::<Vec<_>>();
    if parts.len() < function + 1 || parts.len() > function + 2 {
        return None;
    }
    let counter_name = single_non_whitespace_value(parts[0])?.ident()?;
    // INTEROP: All major browsers allow "none" as the counter name in counter() and counters().
    if !is_valid_custom_ident(counter_name, &[]) {
        return None;
    }
    let join_string = if function == 1 {
        CssString::from_utf16(single_non_whitespace_value(parts[1])?.string()?)
    } else {
        CssString::from_utf16(&[])
    };
    let style_index = function + 1;
    let counter_style = if parts.len() > style_index {
        parse_counter_style(context, single_non_whitespace_value(parts[style_index])?)?
    } else {
        StyleValueData::CounterStyle(StyleValueBox::new(CounterStylePayload {
            is_symbols: false,
            name: CssString::from_utf16(&"decimal".encode_utf16().collect::<Vec<_>>()),
            symbols_type: symbols_type::SYMBOLIC,
            symbols: CssStringList::from_strings(Vec::new()),
        }))
    };
    Some(StyleValueData::Counter(StyleValueBox::new(CounterPayload {
        function: function as u8,
        counter_name: CssString::from_utf16(counter_name),
        counter_style: RetainedStyleValueData::from_owned(counter_style),
        join_string,
    })))
}

fn parse_content_property(context: &ParseContext, values: &[ComponentValue]) -> ParseOutcome {
    if let Some(value) = single_non_whitespace_value(values)
        && let Some(keyword) = parse_specific_keyword(value, &[keyword::NONE, keyword::NORMAL])
    {
        return ParseOutcome::Parsed(shared_style_value(keyword));
    }
    let mut tokens = TokenStream::new(values);
    let mut content = Vec::new();
    let mut alt_text = Vec::new();
    let mut in_alt_text = false;
    tokens.discard_whitespace();
    while tokens.has_next_token() {
        if tokens.next_token().is_delim(b'/') {
            if in_alt_text || content.is_empty() {
                return ParseOutcome::Invalid;
            }
            in_alt_text = true;
            tokens.discard_a_token();
            tokens.discard_whitespace();
            continue;
        }
        let value = tokens.next_token();
        let parsed = value
            .string()
            .map(string_style_value)
            .or_else(|| parse_counter_function(context, value))
            .or_else(|| {
                let identifier = value.ident()?;
                let keyword = keyword_from_ascii_case_insensitive(identifier)?;
                property_accepted_keywords(property_id::CONTENT)
                    .binary_search(&keyword)
                    .is_ok()
                    .then_some(StyleValueData::Keyword { keyword })
            });
        let parsed = if let Some(parsed) = parsed {
            tokens.discard_a_token();
            parsed
        } else if !in_alt_text {
            let mut candidate = tokens.clone();
            let Some(image) = parse_image_value(context, property_id::CONTENT, &mut candidate, true) else {
                return ParseOutcome::Invalid;
            };
            tokens = candidate;
            image
        } else {
            return ParseOutcome::Invalid;
        };
        if matches!(
            parsed,
            StyleValueData::Keyword {
                keyword: keyword::NONE | keyword::NORMAL
            }
        ) {
            return ParseOutcome::Invalid;
        }
        if in_alt_text && !matches!(parsed, StyleValueData::String { .. } | StyleValueData::Counter { .. }) {
            return ParseOutcome::Invalid;
        }
        if in_alt_text {
            alt_text.push(parsed);
        } else {
            content.push(parsed);
        }
        tokens.discard_whitespace();
    }
    if content.is_empty() || (in_alt_text && alt_text.is_empty()) {
        return ParseOutcome::Invalid;
    }
    ParseOutcome::Parsed(shared_style_value(StyleValueData::Content(StyleValueBox::new(
        ContentPayload {
            content: RetainedStyleValueData::from_owned(value_list(content, 0, false)),
            alt_text: if alt_text.is_empty() {
                RetainedStyleValueData::none()
            } else {
                RetainedStyleValueData::from_owned(value_list(alt_text, 0, false))
            },
        },
    ))))
}

fn parse_cursor_property(context: &ParseContext, values: &[ComponentValue]) -> ParseOutcome {
    let parts = values.split(ComponentValue::is_comma).collect::<Vec<_>>();
    if parts.is_empty() {
        return ParseOutcome::Invalid;
    }
    let mut cursors = Vec::new();
    for (index, part) in parts.iter().enumerate() {
        let mut tokens = TokenStream::new(part);
        tokens.discard_whitespace();
        if index + 1 == parts.len() {
            let Some(keyword) = tokens
                .next_token()
                .ident()
                .and_then(keyword_from_ascii_case_insensitive)
                .filter(|keyword| keyword_to_cursor_predefined(*keyword).is_some())
            else {
                return ParseOutcome::Invalid;
            };
            tokens.discard_a_token();
            tokens.discard_whitespace();
            if tokens.has_next_token() {
                return ParseOutcome::Invalid;
            }
            cursors.push(StyleValueData::Keyword { keyword });
            continue;
        }
        let Some(image) = parse_image_value(context, property_id::CURSOR, &mut tokens, true) else {
            return ParseOutcome::Invalid;
        };
        tokens.discard_whitespace();
        let (x, y) = if tokens.has_next_token() {
            let Some(x) = parse_number_from_stream(context, property_id::CURSOR, &mut tokens, NumericRange::INFINITE)
            else {
                return ParseOutcome::Invalid;
            };
            let Some(y) = parse_number_from_stream(context, property_id::CURSOR, &mut tokens, NumericRange::INFINITE)
            else {
                return ParseOutcome::Invalid;
            };
            (
                RetainedStyleValueData::from_owned(x),
                RetainedStyleValueData::from_owned(y),
            )
        } else {
            (RetainedStyleValueData::none(), RetainedStyleValueData::none())
        };
        tokens.discard_whitespace();
        if tokens.has_next_token() {
            return ParseOutcome::Invalid;
        }
        cursors.push(StyleValueData::Cursor(StyleValueBox::new(CursorPayload {
            image: RetainedStyleValueData::from_owned(image),
            x,
            y,
        })));
    }
    ParseOutcome::Parsed(shared_style_value(match cursors.as_slice() {
        [_] => cursors.remove(0),
        _ => value_list(cursors, 1, true),
    }))
}

fn parse_view_timeline_inset_from_stream(
    context: &ParseContext,
    property: u16,
    tokens: &mut TokenStream<'_>,
) -> Option<StyleValueData> {
    let mut inset_values = Vec::new();
    while inset_values.len() < 2 {
        tokens.discard_whitespace();
        if let Some(auto) = parse_specific_keyword(tokens.next_token(), &[keyword::AUTO]) {
            tokens.discard_a_token();
            inset_values.push(auto);
            continue;
        }
        let mut candidate = tokens.clone();
        let Some(inset) = parse_length_percentage_from_stream(
            context,
            property,
            &mut candidate,
            NumericRange::INFINITE,
            NumericRange::INFINITE,
        ) else {
            break;
        };
        *tokens = candidate;
        inset_values.push(inset);
    }
    if inset_values.len() == 1 {
        inset_values.push(inset_values[0].clone());
    }
    (!inset_values.is_empty()).then(|| value_list(inset_values, 0, true))
}

fn retained_function(name: &[u8], arguments: Vec<RetainedStyleValueData>) -> StyleValueData {
    StyleValueData::Function(StyleValueBox::new(FunctionPayload {
        name: CssString::from_utf16(&name.iter().map(|byte| u16::from(*byte)).collect::<Vec<_>>()),
        value: RetainedStyleValueData::from_owned(StyleValueData::Tuple {
            values: RetainedStyleValueDataList::from_retained_values(arguments),
        }),
    }))
}

fn parse_scroll_function(_context: &ParseContext, value: &ComponentValue) -> Option<StyleValueData> {
    let (name, arguments) = value.function()?;
    if !equals_ascii_case_insensitive(name, b"scroll") {
        return None;
    }
    let mut scroller = None;
    let mut axis = None;
    let mut has_scroller = false;
    let mut has_axis = false;
    for value in arguments.iter().filter(|value| !value.is_whitespace()) {
        let parsed = parse_property_keyword_data(property_id::ANIMATION_TIMELINE, value).or_else(|| {
            value
                .ident()
                .and_then(keyword_from_ascii_case_insensitive)
                .map(|keyword| StyleValueData::Keyword { keyword })
        })?;
        let StyleValueData::Keyword { keyword } = parsed else {
            return None;
        };
        if matches!(keyword, keyword::ROOT | keyword::NEAREST | keyword::SELF) {
            if has_scroller {
                return None;
            }
            has_scroller = true;
            scroller = (keyword != keyword::NEAREST).then_some(StyleValueData::Keyword { keyword });
        } else if matches!(keyword, keyword::BLOCK | keyword::INLINE | keyword::X | keyword::Y) {
            if has_axis {
                return None;
            }
            has_axis = true;
            axis = (keyword != keyword::BLOCK).then_some(StyleValueData::Keyword { keyword });
        } else {
            return None;
        }
    }
    Some(retained_function(
        b"scroll",
        vec![
            scroller.map_or_else(RetainedStyleValueData::none, RetainedStyleValueData::from_owned),
            axis.map_or_else(RetainedStyleValueData::none, RetainedStyleValueData::from_owned),
        ],
    ))
}

fn parse_view_function(context: &ParseContext, property: u16, value: &ComponentValue) -> Option<StyleValueData> {
    let (name, arguments) = value.function()?;
    if !equals_ascii_case_insensitive(name, b"view") {
        return None;
    }
    let mut tokens = TokenStream::new(arguments);
    let mut axis = None;
    let mut inset = None;
    let mut has_axis = false;
    let mut has_inset = false;
    while {
        tokens.discard_whitespace();
        tokens.has_next_token()
    } {
        let mut candidate = tokens.clone();
        if let Some(parsed_inset) = parse_view_timeline_inset_from_stream(context, property, &mut candidate) {
            if has_inset {
                return None;
            }
            has_inset = true;
            tokens = candidate;
            let is_default = matches!(
                &parsed_inset,
                StyleValueData::ValueList { values, .. }
                    if values.as_slice().iter().all(|value| matches!(value.data(), StyleValueData::Keyword { keyword: keyword::AUTO }))
            );
            inset = (!is_default).then_some(parsed_inset);
            continue;
        }
        let keyword = tokens
            .next_token()
            .ident()
            .and_then(keyword_from_ascii_case_insensitive)?;
        if !matches!(keyword, keyword::BLOCK | keyword::INLINE | keyword::X | keyword::Y) || has_axis {
            return None;
        }
        has_axis = true;
        tokens.discard_a_token();
        axis = (keyword != keyword::BLOCK).then_some(StyleValueData::Keyword { keyword });
    }
    Some(retained_function(
        b"view",
        vec![
            axis.map_or_else(RetainedStyleValueData::none, RetainedStyleValueData::from_owned),
            inset.map_or_else(RetainedStyleValueData::none, RetainedStyleValueData::from_owned),
        ],
    ))
}

fn parse_animation_timeline_property(context: &ParseContext, values: &[ComponentValue]) -> ParseOutcome {
    let timelines = values
        .split(ComponentValue::is_comma)
        .map(|item| {
            let value = single_non_whitespace_value(item)?;
            parse_specific_keyword(value, &[keyword::AUTO, keyword::NONE])
                .or_else(|| parse_dashed_ident_value(context, value))
                .or_else(|| parse_scroll_function(context, value))
                .or_else(|| parse_view_function(context, property_id::ANIMATION_TIMELINE, value))
        })
        .collect::<Option<Vec<_>>>();
    timelines.map_or(ParseOutcome::Invalid, |timelines| {
        ParseOutcome::Parsed(shared_style_value(value_list(timelines, 1, true)))
    })
}

fn parse_view_timeline_inset_property(
    context: &ParseContext,
    property: u16,
    values: &[ComponentValue],
) -> ParseOutcome {
    let insets = values
        .split(ComponentValue::is_comma)
        .map(|item| {
            let mut tokens = TokenStream::new(item);
            let parsed = parse_view_timeline_inset_from_stream(context, property, &mut tokens)?;
            tokens.discard_whitespace();
            (!tokens.has_next_token()).then_some(parsed)
        })
        .collect::<Option<Vec<_>>>();
    insets.map_or(ParseOutcome::Invalid, |insets| {
        ParseOutcome::Parsed(shared_style_value(value_list(insets, 1, true)))
    })
}

// https://drafts.csswg.org/scroll-animations-1/#typedef-timeline-range-name
fn parse_timeline_range_name(value: &ComponentValue) -> Option<u16> {
    let keyword = keyword_from_ascii_case_insensitive(value.ident()?)?;
    matches!(
        keyword,
        keyword::COVER
            | keyword::CONTAIN
            | keyword::ENTRY
            | keyword::EXIT
            | keyword::ENTRY_CROSSING
            | keyword::EXIT_CROSSING
            | keyword::SCROLL
    )
    .then_some(keyword)
}

/// One edge of an animation attachment range: `normal | <length-percentage> | <timeline-range-name>
/// <length-percentage>?`, consumed from `tokens`. A range name's offset is left out when it is the default for the
/// edge: 0% for a start, 100% for an end.
fn parse_animation_range_edge(
    context: &ParseContext,
    property: u16,
    tokens: &mut TokenStream<'_>,
    default_offset: f64,
) -> Option<StyleValueData> {
    tokens.discard_whitespace();
    if !tokens.has_next_token() {
        return None;
    }
    if let Some(normal) = parse_specific_keyword(tokens.next_token(), &[keyword::NORMAL]) {
        tokens.discard_a_token();
        return Some(normal);
    }
    let Some(name) = parse_timeline_range_name(tokens.next_token()) else {
        return parse_length_percentage_from_stream(
            context,
            property,
            tokens,
            NumericRange::INFINITE,
            NumericRange::INFINITE,
        );
    };
    tokens.discard_a_token();
    let mut after_name = tokens.clone();
    let offset = parse_length_percentage_from_stream(
        context,
        property,
        &mut after_name,
        NumericRange::INFINITE,
        NumericRange::INFINITE,
    );
    let name = StyleValueData::Keyword { keyword: name };
    let Some(offset) = offset else {
        return Some(name);
    };
    *tokens = after_name;
    if matches!(offset, StyleValueData::Percentage { value } if value == default_offset) {
        return Some(name);
    }
    Some(value_list(vec![name, offset], 0, false))
}

// https://drafts.csswg.org/scroll-animations-1/#animation-range-start
// https://drafts.csswg.org/scroll-animations-1/#animation-range-end
fn parse_animation_range_longhand(context: &ParseContext, property: u16, values: &[ComponentValue]) -> ParseOutcome {
    let default_offset = if property == property_id::ANIMATION_RANGE_START {
        0.0
    } else {
        100.0
    };
    let edges = values
        .split(ComponentValue::is_comma)
        .map(|item| {
            let mut tokens = TokenStream::new(item);
            let edge = parse_animation_range_edge(context, property, &mut tokens, default_offset)?;
            tokens.discard_whitespace();
            (!tokens.has_next_token()).then_some(edge)
        })
        .collect::<Option<Vec<_>>>();
    edges.map_or(ParseOutcome::Invalid, |edges| {
        ParseOutcome::Parsed(shared_style_value(value_list(edges, 1, true)))
    })
}

// https://drafts.csswg.org/scroll-animations-1/#animation-range
// [ <'animation-range-start'> <'animation-range-end'>? ]#
// If <'animation-range-end'> is omitted and <'animation-range-start'> includes a <timeline-range-name> component, then
// animation-range-end is set to that same <timeline-range-name> and 100%. Otherwise, any omitted longhand is set to
// its initial value.
fn parse_animation_range_shorthand(context: &ParseContext, values: &[ComponentValue]) -> ParseOutcome {
    let mut starts = Vec::new();
    let mut ends = Vec::new();
    for item in values.split(ComponentValue::is_comma) {
        let mut tokens = TokenStream::new(item);
        let Some(start) = parse_animation_range_edge(context, property_id::ANIMATION_RANGE_START, &mut tokens, 0.0)
        else {
            return ParseOutcome::Invalid;
        };
        tokens.discard_whitespace();
        let end = if tokens.has_next_token() {
            let Some(end) = parse_animation_range_edge(context, property_id::ANIMATION_RANGE_END, &mut tokens, 100.0)
            else {
                return ParseOutcome::Invalid;
            };
            tokens.discard_whitespace();
            if tokens.has_next_token() {
                return ParseOutcome::Invalid;
            }
            end
        } else {
            match animation_range_edge_name(&start) {
                Some(name) => StyleValueData::Keyword { keyword: name },
                None => StyleValueData::Keyword {
                    keyword: keyword::NORMAL,
                },
            }
        };
        starts.push(start);
        ends.push(end);
    }
    ParseOutcome::Parsed(shared_style_value(shorthand_value(
        property_id::ANIMATION_RANGE,
        vec![property_id::ANIMATION_RANGE_START, property_id::ANIMATION_RANGE_END],
        vec![value_list(starts, 1, true), value_list(ends, 1, true)],
    )))
}

/// The <timeline-range-name> of an animation range edge, if it has one.
pub(crate) fn animation_range_edge_name(edge: &StyleValueData) -> Option<u16> {
    match edge {
        StyleValueData::Keyword { keyword } if *keyword != keyword::NORMAL => Some(*keyword),
        StyleValueData::ValueList { values, .. } => match values.as_slice().first()?.data() {
            StyleValueData::Keyword { keyword } => Some(*keyword),
            _ => None,
        },
        _ => None,
    }
}

fn parse_long_tail_property(context: &ParseContext, property: u16, values: &[ComponentValue]) -> ParseOutcome {
    match property {
        property_id::ANIMATION_TIMELINE => parse_animation_timeline_property(context, values),
        property_id::ANIMATION_RANGE_START | property_id::ANIMATION_RANGE_END => {
            parse_animation_range_longhand(context, property, values)
        }
        property_id::COLOR_SCHEME => parse_color_scheme_property(context, values),
        property_id::CONTENT => parse_content_property(context, values),
        property_id::CURSOR => parse_cursor_property(context, values),
        property_id::LIST_STYLE_TYPE => parse_list_style_type_property(context, values),
        property_id::QUOTES => parse_quotes_property(context, values),
        property_id::VIEW_TIMELINE_INSET => parse_view_timeline_inset_property(context, property, values),
        property_id::COUNTER_INCREMENT | property_id::COUNTER_RESET | property_id::COUNTER_SET => {
            if values.iter().any(|value| {
                value
                    .function()
                    .is_some_and(|(name, _)| math_function_from_name(name).is_some())
            }) && contains_unported_function(values)
                && !contains_tree_counting_function(values)
            {
                return ParseOutcome::NotHandled;
            }
            parse_counter_definitions_property(context, property, values)
        }
        _ => ParseOutcome::NotHandled,
    }
}

pub(crate) fn contains_tree_counting_function(values: &[ComponentValue]) -> bool {
    values.iter().any(|value| match &value.kind {
        ComponentKind::Function { name, values } => {
            equals_ascii_case_insensitive(name, b"sibling-count")
                || equals_ascii_case_insensitive(name, b"sibling-index")
                || contains_tree_counting_function(values)
        }
        ComponentKind::SimpleBlock { values, .. } => contains_tree_counting_function(values),
        ComponentKind::Token(_) => false,
    })
}

fn accepts_legacy_box_names(context: &ParseContext, property: u16) -> bool {
    match property {
        property_id::BACKGROUND_ORIGIN => context.is_parsing_property_named(b"-webkit-background-origin"),
        property_id::MASK_ORIGIN => {
            context.is_parsing_property_named(b"-webkit-mask-origin")
                || context.is_parsing_property_named(b"-webkit-mask")
        }
        property_id::MASK_CLIP => {
            context.is_parsing_property_named(b"-webkit-mask-clip")
                || context.is_parsing_property_named(b"-webkit-mask")
        }
        _ => false,
    }
}

fn parse_coordinating_value_list(context: &ParseContext, property: u16, values: &[ComponentValue]) -> ParseOutcome {
    if !(FIRST_SHORTHAND_PROPERTY_ID..=LAST_LONGHAND_PROPERTY_ID).contains(&property)
        || property_is_shorthand(property)
        || !property_has_coordinating_list_multiplicity(property)
        || property_uses_special_keyword_parser(property)
    {
        return ParseOutcome::NotHandled;
    }
    if contains_unported_function(values) {
        return ParseOutcome::NotHandled;
    }

    let legacy_boxes = accepts_legacy_box_names(context, property);
    let fully_ported = property_leaf_grammar_is_fully_ported(property);
    let mut parsed_values = Vec::new();
    for item in values.split(ComponentValue::is_comma) {
        let mut item_values = item.iter().filter(|value| !value.is_whitespace());
        let Some(value) = item_values.next() else {
            return if fully_ported {
                ParseOutcome::Invalid
            } else {
                ParseOutcome::NotHandled
            };
        };
        if item_values.next().is_some() {
            // NB: Operator expressions without an explicit calc() wrapper require the calculation
            //     parser path.
            return ParseOutcome::NotHandled;
        }
        // INTEROP: Chromium and WebKit accept short box names and a text clip on the
        //          prefixed properties. Keep the standard grammar available through the
        //          aliases too, as in Firefox.
        if legacy_boxes
            && let Some(name) = value.ident().and_then(keyword_from_ascii_case_insensitive)
            && (matches!(name, keyword::BORDER | keyword::PADDING | keyword::CONTENT)
                || (property == property_id::MASK_CLIP && name == keyword::TEXT))
        {
            parsed_values.push(StyleValueData::Keyword { keyword: name });
            continue;
        }
        let Some(parsed) = parse_single_property_leaf(context, property, value) else {
            return if fully_ported {
                ParseOutcome::Invalid
            } else {
                ParseOutcome::NotHandled
            };
        };
        parsed_values.push(parsed);
    }
    ParseOutcome::Parsed(shared_style_value(value_list(parsed_values, 1, true)))
}

fn parse_generic_text_property(context: &ParseContext, property: u16, values: &[ComponentValue]) -> ParseOutcome {
    if !(FIRST_SHORTHAND_PROPERTY_ID..=LAST_LONGHAND_PROPERTY_ID).contains(&property)
        || property_is_shorthand(property)
        || property_has_coordinating_list_multiplicity(property)
        || property_uses_special_keyword_parser(property)
        || !property_accepted_value_types(property)
            .iter()
            .any(|value_type| PORTED_TEXT_VALUE_TYPES.contains(value_type))
    {
        return ParseOutcome::NotHandled;
    }
    if contains_unported_function(values) {
        return ParseOutcome::NotHandled;
    }

    let Some(value) = single_non_whitespace_value(values) else {
        return ParseOutcome::NotHandled;
    };
    if let Some(parsed) = parse_single_property_leaf(context, property, value) {
        return ParseOutcome::Parsed(shared_style_value(parsed));
    }
    if property_leaf_grammar_is_fully_ported(property) {
        return ParseOutcome::Invalid;
    }
    ParseOutcome::NotHandled
}

fn parse_generic_space_separated_value_list(
    context: &ParseContext,
    property: u16,
    values: &[ComponentValue],
) -> ParseOutcome {
    let maximum_value_count = property_maximum_value_count(property);
    if property_is_shorthand(property)
        || property_has_coordinating_list_multiplicity(property)
        || property_uses_special_keyword_parser(property)
        || maximum_value_count == 1
    {
        return ParseOutcome::NotHandled;
    }
    if contains_unported_function(values) {
        return ParseOutcome::NotHandled;
    }

    let parsed_values = values
        .iter()
        .filter(|value| !value.is_whitespace())
        .map(|value| parse_single_property_leaf(context, property, value))
        .collect::<Option<Vec<_>>>();
    let Some(parsed_values) = parsed_values else {
        return if property_leaf_grammar_is_fully_ported(property) {
            ParseOutcome::Invalid
        } else {
            ParseOutcome::NotHandled
        };
    };
    if parsed_values.is_empty() || parsed_values.len() > maximum_value_count {
        return ParseOutcome::Invalid;
    }
    match parsed_values.as_slice() {
        [_] => ParseOutcome::Parsed(shared_style_value(parsed_values.into_iter().next().unwrap())),
        _ => ParseOutcome::Parsed(shared_style_value(value_list(parsed_values, 0, true))),
    }
}

fn parse_generic_numeric_property(context: &ParseContext, property: u16, values: &[ComponentValue]) -> ParseOutcome {
    if !(FIRST_SHORTHAND_PROPERTY_ID..=LAST_LONGHAND_PROPERTY_ID).contains(&property)
        || property_is_shorthand(property)
        || property_has_coordinating_list_multiplicity(property)
        || property_uses_special_keyword_parser(property)
        || !property_uses_numeric_parser(property)
    {
        return ParseOutcome::NotHandled;
    }
    if contains_unported_function(values) && !contains_tree_counting_function(values) {
        return ParseOutcome::NotHandled;
    }

    let non_whitespace_values = values
        .iter()
        .filter(|value| !value.is_whitespace())
        .collect::<smallvec::SmallVec<[_; 4]>>();
    let accepted_types = property_accepted_value_types(property);
    let single_value = (non_whitespace_values.len() == 1).then(|| non_whitespace_values[0]);
    let mut parsed = accepted_types
        .contains(&VALUE_TYPE_RATIO)
        .then(|| parse_ratio_value(&non_whitespace_values))
        .flatten();
    if let Some(value) = single_value {
        // NB: Keep this in the same order as parse_css_value_for_properties() in
        //     PropertyParsing.cpp. Each accepted grammar is attempted even when
        //     an earlier one accepted by the property does not match this token.
        for value_type in [
            VALUE_TYPE_OPACITY_VALUE,
            VALUE_TYPE_INTEGER,
            VALUE_TYPE_NUMBER,
            VALUE_TYPE_ANGLE,
            VALUE_TYPE_FLEX,
            VALUE_TYPE_FREQUENCY,
            VALUE_TYPE_LENGTH,
            VALUE_TYPE_RESOLUTION,
            VALUE_TYPE_TIME,
            VALUE_TYPE_PERCENTAGE,
        ] {
            if parsed.is_none() && accepted_types.contains(&value_type) {
                parsed = parse_single_numeric_value_type(context, property, value_type, value);
            }
        }
    }

    if let Some(parsed) = parsed {
        return ParseOutcome::Parsed(shared_style_value(parsed));
    }
    if property_numeric_grammar_is_fully_ported(property) && single_value.is_some() {
        return ParseOutcome::Invalid;
    }
    ParseOutcome::NotHandled
}

fn parse_generic_property_keyword(
    property: u16,
    values: &[ComponentValue],
    parsed_keyword: Option<u16>,
) -> ParseOutcome {
    if !(FIRST_SHORTHAND_PROPERTY_ID..=LAST_LONGHAND_PROPERTY_ID).contains(&property)
        || property_is_shorthand(property)
        || property_has_coordinating_list_multiplicity(property)
        || property_uses_special_keyword_parser(property)
    {
        return ParseOutcome::NotHandled;
    }

    if let Some(parsed_keyword) = parsed_keyword
        && property_accepted_keywords(property)
            .binary_search(&parsed_keyword)
            .is_ok()
    {
        let keyword = property_resolve_legacy_value_alias(property, parsed_keyword);
        return ParseOutcome::Parsed(shared_style_value(StyleValueData::Keyword { keyword }));
    }
    if property_accepts_only_keywords(property)
        && single_non_whitespace_value(values)
            .and_then(ComponentValue::ident)
            .is_some()
    {
        return ParseOutcome::Invalid;
    }
    ParseOutcome::NotHandled
}

fn parse_display_keyword(values: &[ComponentValue], single_keyword: Option<u16>) -> ParseOutcome {
    let display = if let Some(keyword) = single_keyword {
        let Some(display) = FfiDisplay::from_single_keyword(keyword) else {
            return ParseOutcome::Invalid;
        };
        display
    } else {
        let mut outside = None;
        let mut inside = None;
        let mut list_item = false;
        for keyword in keywords_of(values) {
            let Some(keyword) = keyword else {
                return ParseOutcome::Invalid;
            };
            if keyword == keyword::LIST_ITEM {
                if list_item {
                    return ParseOutcome::Invalid;
                }
                list_item = true;
            } else if let Some(value) = keyword_to_display_inside(keyword) {
                if value == display_inside::_WEBKIT_BOX || inside.replace(value).is_some() {
                    return ParseOutcome::Invalid;
                }
            } else if let Some(value) = keyword_to_display_outside(keyword) {
                if outside.replace(value).is_some() {
                    return ParseOutcome::Invalid;
                }
            } else {
                return ParseOutcome::Invalid;
            }
        }
        if list_item && inside.is_some_and(|inside| !matches!(inside, display_inside::FLOW | display_inside::FLOW_ROOT))
        {
            return ParseOutcome::Invalid;
        }
        FfiDisplay::outside_and_inside(
            outside.unwrap_or(display_outside::BLOCK),
            inside.unwrap_or(display_inside::FLOW),
            list_item,
        )
    };
    ParseOutcome::Parsed(shared_style_value(StyleValueData::Display { raw: display.encoded() }))
}

fn context_allows_quirk(context: &ParseContext, property: u16, has_quirk: impl Fn(u16) -> bool) -> bool {
    context.in_quirks_mode
        && has_quirk(property)
        && context
            .value_contexts
            .as_slice()
            .iter()
            .all(|value_context| match value_context.kind {
                FfiValueParsingContextKind::Property => has_quirk(value_context.value),
                // INTEROP: The margin properties keep their quirk inside @page.
                FfiValueParsingContextKind::Descriptor => true,
                FfiValueParsingContextKind::Function | FfiValueParsingContextKind::Special => false,
            })
}

pub(crate) fn context_allows_random_functions(context: &ParseContext) -> bool {
    let value_contexts = context.value_contexts.as_slice();

    if value_contexts.first().is_some_and(|value_context| {
        value_context.kind == FfiValueParsingContextKind::Special && matches!(value_context.value, 0 | 3)
    }) {
        return false;
    }

    value_contexts
        .iter()
        .any(|value_context| value_context.kind == FfiValueParsingContextKind::Property)
}

fn parse_color_property(context: &ParseContext, property: u16, values: &[ComponentValue]) -> ParseOutcome {
    if context.is_ua_style_sheet && property == property_id::COLOR {
        let mut tokens = values.iter().filter(|value| !value.is_whitespace());
        if let Some(value) = tokens.next()
            && tokens.next().is_none()
            && let Some(value) = parse_specific_keyword(value, &[keyword::_LIBWEB_QUIRK_INHERIT])
        {
            return ParseOutcome::Parsed(shared_style_value(value));
        }
    }
    if !(FIRST_SHORTHAND_PROPERTY_ID..=LAST_LONGHAND_PROPERTY_ID).contains(&property)
        || property_is_shorthand(property)
        || !property_accepted_value_types(property).contains(&VALUE_TYPE_COLOR)
    {
        return ParseOutcome::NotHandled;
    }
    let mut stream = TokenStream::new(values);
    let Some(color) = parse_color_value(
        context,
        property,
        &mut stream,
        context_allows_quirk(context, property, property_has_hashless_hex_color_quirk),
    ) else {
        return ParseOutcome::NotHandled;
    };
    stream.discard_whitespace();
    if stream.has_next_token() {
        return ParseOutcome::NotHandled;
    }
    ParseOutcome::Parsed(shared_style_value(color))
}

fn parse_positional_value_list_shorthand(
    context: &ParseContext,
    property: u16,
    values: &[ComponentValue],
) -> ParseOutcome {
    if !property_is_positional_value_list_shorthand(property) {
        return ParseOutcome::NotHandled;
    }

    let longhands = longhands_for_shorthand(property);
    let Some(&representative_longhand) = longhands.first() else {
        return ParseOutcome::Invalid;
    };
    let parsed = values
        .iter()
        .filter(|value| !value.is_whitespace())
        .map(
            |value| match parse_css_value(context, representative_longhand, std::slice::from_ref(value)) {
                ParseOutcome::Parsed(value) => Some((*value).clone()),
                ParseOutcome::Invalid | ParseOutcome::NotHandled => None,
            },
        )
        .collect::<Option<Vec<_>>>();
    let Some(parsed) = parsed.filter(|parsed| !parsed.is_empty() && parsed.len() <= longhands.len()) else {
        return ParseOutcome::Invalid;
    };
    // https://drafts.csswg.org/css-cascade-5/#defaulting-keywords
    // NB: A CSS-wide keyword is valid only as the entire value of a declaration.
    if parsed.len() > 1 && parsed.iter().any(is_css_wide_keyword_value) {
        return ParseOutcome::Invalid;
    }

    let expanded = match longhands.len() {
        2 => match parsed.as_slice() {
            [first] => vec![first.clone(), first.clone()],
            [first, second] => vec![first.clone(), second.clone()],
            _ => return ParseOutcome::Invalid,
        },
        4 => match parsed.as_slice() {
            [first] => vec![first.clone(), first.clone(), first.clone(), first.clone()],
            [first, second] => vec![first.clone(), second.clone(), first.clone(), second.clone()],
            [first, second, third] => vec![first.clone(), second.clone(), third.clone(), second.clone()],
            [first, second, third, fourth] => {
                vec![first.clone(), second.clone(), third.clone(), fourth.clone()]
            }
            _ => return ParseOutcome::Invalid,
        },
        _ => return ParseOutcome::Invalid,
    };
    ParseOutcome::Parsed(shared_style_value(StyleValueData::Shorthand(StyleValueBox::new(
        ShorthandPayload {
            shorthand_property: property,
            sub_properties: RetainedPropertyIdList::from_vec(longhands.to_vec()),
            values: RetainedStyleValueDataList::from_retained_values(
                expanded.into_iter().map(RetainedStyleValueData::from_owned).collect(),
            ),
        },
    ))))
}

/// A longhand's initial value from Properties.json, parsed as a value of that property outside any
/// document.
pub(crate) fn parse_initial_value(property: u16) -> Option<StyleValueArc> {
    let property_context = FfiValueParsingContext {
        kind: FfiValueParsingContextKind::Property,
        value: property,
        secondary_value: 0,
        name: FfiUtf16View::default(),
    };
    let context = ParseContext {
        in_quirks_mode: false,
        is_svg_presentation_attribute: false,
        is_substituted_value: false,
        contains_attr_tainted_values: false,
        is_ua_style_sheet: false,
        value_contexts: ak::Span::new(std::slice::from_ref(&property_context)),
        declared_namespaces: None,
        document_url: ak::Span::default(),
        document_base_url: ak::Span::default(),
        viewport_size: None,
        random_function_index: None,
    };
    let values = component_values_from_source(property_initial_value(property).as_bytes()).ok()?;
    let presence = SubstitutionFunctionsPresence::default();
    match parse_css_value_after_substitution_scan(&context, property, &values, &[], presence) {
        // A keyword is the shared value of that keyword, which C++ keyword values hold too.
        ParseOutcome::Parsed(value) => match *value {
            StyleValueData::Keyword { keyword } => Some(shared_style_value(StyleValueData::Keyword { keyword })),
            _ => Some(value),
        },
        ParseOutcome::Invalid | ParseOutcome::NotHandled => None,
    }
}

/// The component values of `values` that are not whitespace, in inline memory where they are few.
fn owned_non_whitespace(values: &[ComponentValue]) -> smallvec::SmallVec<[ComponentValue; 8]> {
    values.iter().filter(|value| !value.is_whitespace()).cloned().collect()
}

pub(crate) fn parse_initial_longhand(_: &ParseContext, property: u16) -> Option<StyleValueData> {
    initial_longhand_value(property).map(|value| (*value).clone())
}

/// The initial value of the longhand `property`, which is parsed once for each thread, as shorthands that leave a
/// longhand out ask for it each time. It is parsed outside any document, as every context then shares it.
fn initial_longhand_value(property: u16) -> Option<StyleValueArc> {
    thread_local! {
        static INITIAL_VALUES: std::cell::RefCell<std::collections::HashMap<u16, Option<StyleValueArc>>> =
            std::cell::RefCell::new(std::collections::HashMap::new());
    }
    if let Some(value) = INITIAL_VALUES.with(|cache| cache.borrow().get(&property).cloned()) {
        return value;
    }
    let initial = property_initial_value(property);
    let context = ParseContext::default();
    let value = consume_a_list_of_component_values(tokenize_for_parser(initial.as_bytes()))
        .ok()
        .and_then(|values| match parse_css_value(&context, property, &values) {
            ParseOutcome::Parsed(value) => Some(value),
            ParseOutcome::Invalid | ParseOutcome::NotHandled => None,
        });
    INITIAL_VALUES.with(|cache| cache.borrow_mut().insert(property, value.clone()));
    value
}

pub(crate) fn shorthand_value(property: u16, sub_properties: Vec<u16>, values: Vec<StyleValueData>) -> StyleValueData {
    retained_shorthand_value(
        property,
        sub_properties,
        values.into_iter().map(RetainedStyleValueData::from_owned).collect(),
    )
}

fn retained_shorthand_value(
    property: u16,
    sub_properties: Vec<u16>,
    values: Vec<RetainedStyleValueData>,
) -> StyleValueData {
    StyleValueData::Shorthand(StyleValueBox::new(ShorthandPayload {
        shorthand_property: property,
        sub_properties: RetainedPropertyIdList::from_vec(sub_properties),
        values: RetainedStyleValueDataList::from_retained_values(values),
    }))
}

fn shorthand_with_initial_longhands(context: &ParseContext, property: u16) -> Option<StyleValueData> {
    let longhands = longhands_for_shorthand(property);
    let values = longhands
        .iter()
        .map(|&longhand| parse_initial_longhand(context, longhand))
        .collect::<Option<Vec<_>>>()?;
    Some(shorthand_value(property, longhands.to_vec(), values))
}

fn parse_component_for_property(
    context: &ParseContext,
    property: u16,
    value: &ComponentValue,
) -> Option<StyleValueData> {
    parse_slice_for_property(context, property, std::slice::from_ref(value))
}

fn parse_slice_for_property(
    context: &ParseContext,
    property: u16,
    values: &[ComponentValue],
) -> Option<StyleValueData> {
    let mut non_whitespace = values.iter().filter(|value| !value.is_whitespace());
    if non_whitespace.next().is_some_and(|value| {
        value
            .ident()
            .and_then(keyword_from_ascii_case_insensitive)
            .is_some_and(is_css_wide_keyword)
    }) && non_whitespace.next().is_none()
    {
        return None;
    }
    match parse_css_value(context, property, values) {
        ParseOutcome::Parsed(value) => {
            if property_has_coordinating_list_multiplicity(property)
                && let StyleValueData::ValueList { values, .. } = &*value
            {
                return values.as_slice().first()?.optional_data().cloned();
            }
            Some((*value).clone())
        }
        ParseOutcome::Invalid | ParseOutcome::NotHandled => None,
    }
}

fn parse_unordered_shorthand(context: &ParseContext, property: u16, values: &[ComponentValue]) -> ParseOutcome {
    if !matches!(
        property,
        property_id::BORDER_BLOCK_END
            | property_id::BORDER_BLOCK_START
            | property_id::BORDER_BOTTOM
            | property_id::BORDER_INLINE_END
            | property_id::BORDER_INLINE_START
            | property_id::BORDER_LEFT
            | property_id::BORDER_RIGHT
            | property_id::BORDER_TOP
            | property_id::FLEX_FLOW
            | property_id::OUTLINE
            | property_id::TEXT_WRAP
            | property_id::_WEBKIT_TEXT_STROKE
    ) {
        return ParseOutcome::NotHandled;
    }

    let longhands = longhands_for_shorthand(property);
    let mut parsed = vec![None; longhands.len()];
    let mut parsed_order = Vec::with_capacity(longhands.len());
    let mut parsed_any = false;
    for value in values.iter().filter(|value| !value.is_whitespace()) {
        if value
            .ident()
            .and_then(keyword_from_ascii_case_insensitive)
            .is_some_and(is_css_wide_keyword)
        {
            return ParseOutcome::Invalid;
        }
        let mut matched = false;
        for (index, &longhand) in longhands.iter().enumerate() {
            if parsed[index].is_some() {
                continue;
            }
            if let ParseOutcome::Parsed(value) = parse_css_value(context, longhand, std::slice::from_ref(value)) {
                parsed[index] = Some((*value).clone());
                parsed_order.push(index);
                matched = true;
                parsed_any = true;
                break;
            }
        }
        if !matched {
            return ParseOutcome::Invalid;
        }
    }
    if !parsed_any {
        return ParseOutcome::Invalid;
    }

    let Some(parsed) = parsed
        .into_iter()
        .zip(longhands)
        .map(|(value, &longhand)| value.or_else(|| parse_initial_longhand(context, longhand)))
        .collect::<Option<Vec<_>>>()
    else {
        return ParseOutcome::Invalid;
    };
    let order = if matches!(property, property_id::FLEX_FLOW | property_id::_WEBKIT_TEXT_STROKE) {
        (0..longhands.len()).collect()
    } else {
        for index in 0..longhands.len() {
            if !parsed_order.contains(&index) {
                parsed_order.push(index);
            }
        }
        parsed_order
    };
    ParseOutcome::Parsed(shared_style_value(StyleValueData::Shorthand(StyleValueBox::new(
        ShorthandPayload {
            shorthand_property: property,
            sub_properties: RetainedPropertyIdList::from_vec(order.iter().map(|&index| longhands[index]).collect()),
            values: RetainedStyleValueDataList::from_retained_values(
                order
                    .into_iter()
                    .map(|index| RetainedStyleValueData::from_owned(parsed[index].clone()))
                    .collect(),
            ),
        },
    ))))
}

// https://drafts.csswg.org/css-overflow-4/#line-clamp
// Value: none | [<integer [1,∞]> || <'block-ellipsis'>] -webkit-legacy?
// https://drafts.csswg.org/css-overflow-4/#webkit-line-clamp
// Value: none | <integer [1,∞]>
fn parse_line_clamp_shorthand(context: &ParseContext, property: u16, values: &[ComponentValue]) -> ParseOutcome {
    if !matches!(property, property_id::_WEBKIT_LINE_CLAMP | property_id::LINE_CLAMP) {
        return ParseOutcome::NotHandled;
    }
    if combines_css_wide_keyword(values) {
        return ParseOutcome::Invalid;
    }

    let mut values = values.iter().filter(|value| !value.is_whitespace()).collect::<Vec<_>>();
    if values.is_empty() {
        return ParseOutcome::Invalid;
    }

    let is_keyword = |value: &ComponentValue, expected| {
        value
            .ident()
            .and_then(keyword_from_ascii_case_insensitive)
            .is_some_and(|keyword| keyword == expected)
    };
    let initial = |longhand| parse_initial_longhand(context, longhand);

    if values.len() == 1 && is_keyword(values[0], keyword::NONE) {
        // INTEROP: Chromium and Web Platform Tests map the legacy `none` value to the same
        //          longhands as `line-clamp: none`, despite CSS Overflow 4 currently saying
        //          that `-webkit-line-clamp` unconditionally sets `block-ellipsis` to `auto`.
        return ParseOutcome::Parsed(shared_style_value(shorthand_value(
            property,
            longhands_for_shorthand(property).to_vec(),
            vec![
                initial(property_id::MAX_LINES).unwrap(),
                initial(property_id::BLOCK_ELLIPSIS).unwrap(),
                initial(property_id::CONTINUE).unwrap(),
            ],
        )));
    }

    if property == property_id::_WEBKIT_LINE_CLAMP {
        if values.len() != 1 {
            return ParseOutcome::Invalid;
        }
        let ParseOutcome::Parsed(max_lines) =
            parse_css_value(context, property_id::MAX_LINES, std::slice::from_ref(values[0]))
        else {
            return ParseOutcome::Invalid;
        };
        if matches!(&*max_lines, StyleValueData::Keyword { keyword: code } if *code == keyword::NONE) {
            return ParseOutcome::Invalid;
        }
        return ParseOutcome::Parsed(shared_style_value(shorthand_value(
            property,
            longhands_for_shorthand(property).to_vec(),
            vec![
                (*max_lines).clone(),
                StyleValueData::Keyword { keyword: keyword::AUTO },
                StyleValueData::Keyword {
                    keyword: keyword::_WEBKIT_LEGACY,
                },
            ],
        )));
    }

    let use_webkit_legacy = values
        .last()
        .is_some_and(|value| is_keyword(value, keyword::_WEBKIT_LEGACY));
    if use_webkit_legacy {
        values.pop();
    }
    if values.is_empty() {
        return ParseOutcome::Invalid;
    }

    let mut max_lines = None;
    let mut block_ellipsis = None;
    for value in values {
        if max_lines.is_none()
            && let ParseOutcome::Parsed(parsed) =
                parse_css_value(context, property_id::MAX_LINES, std::slice::from_ref(value))
            && !matches!(&*parsed, StyleValueData::Keyword { keyword: code } if *code == keyword::NONE)
        {
            max_lines = Some((*parsed).clone());
            continue;
        }
        if block_ellipsis.is_none()
            && let ParseOutcome::Parsed(parsed) =
                parse_css_value(context, property_id::BLOCK_ELLIPSIS, std::slice::from_ref(value))
        {
            block_ellipsis = Some((*parsed).clone());
            continue;
        }
        return ParseOutcome::Invalid;
    }

    ParseOutcome::Parsed(shared_style_value(shorthand_value(
        property,
        longhands_for_shorthand(property).to_vec(),
        vec![
            max_lines.unwrap_or_else(|| initial(property_id::MAX_LINES).unwrap()),
            block_ellipsis.unwrap_or(StyleValueData::Keyword { keyword: keyword::AUTO }),
            StyleValueData::Keyword {
                keyword: if use_webkit_legacy {
                    keyword::_WEBKIT_LEGACY
                } else {
                    keyword::COLLAPSE
                },
            },
        ],
    )))
}

fn parse_border_shorthand(context: &ParseContext, property: u16, values: &[ComponentValue]) -> ParseOutcome {
    let (width_property, style_property, color_property) = match property {
        property_id::BORDER => (
            property_id::BORDER_WIDTH,
            property_id::BORDER_STYLE,
            property_id::BORDER_COLOR,
        ),
        property_id::BORDER_BLOCK => (
            property_id::BORDER_BLOCK_WIDTH,
            property_id::BORDER_BLOCK_STYLE,
            property_id::BORDER_BLOCK_COLOR,
        ),
        property_id::BORDER_INLINE => (
            property_id::BORDER_INLINE_WIDTH,
            property_id::BORDER_INLINE_STYLE,
            property_id::BORDER_INLINE_COLOR,
        ),
        _ => return ParseOutcome::NotHandled,
    };
    let candidates = [width_property, color_property, style_property];
    let mut parsed = [None, None, None];
    let mut parsed_any = false;
    for value in values.iter().filter(|value| !value.is_whitespace()) {
        let mut matched = false;
        for (index, &candidate) in candidates.iter().enumerate() {
            if parsed[index].is_none()
                && let Some(component) = parse_component_for_property(context, candidate, value)
            {
                parsed[index] = Some(component);
                parsed_any = true;
                matched = true;
                break;
            }
        }
        if !matched {
            return ParseOutcome::Invalid;
        }
    }
    if !parsed_any {
        return ParseOutcome::Invalid;
    }
    let [width, color, style] = parsed;
    let Some(width) = width.or_else(|| shorthand_with_initial_longhands(context, width_property)) else {
        return ParseOutcome::Invalid;
    };
    let Some(style) = style.or_else(|| shorthand_with_initial_longhands(context, style_property)) else {
        return ParseOutcome::Invalid;
    };
    let Some(color) = color.or_else(|| shorthand_with_initial_longhands(context, color_property)) else {
        return ParseOutcome::Invalid;
    };
    let mut sub_properties = vec![width_property, style_property, color_property];
    let mut parsed = vec![width, style, color];
    if property == property_id::BORDER {
        sub_properties.push(property_id::BORDER_IMAGE);
        let Some(border_image) = shorthand_with_initial_longhands(context, property_id::BORDER_IMAGE) else {
            return ParseOutcome::Invalid;
        };
        parsed.push(border_image);
    }
    ParseOutcome::Parsed(shared_style_value(shorthand_value(property, sub_properties, parsed)))
}

fn parse_flex_shorthand(context: &ParseContext, values: &[ComponentValue]) -> ParseOutcome {
    let values = values.iter().filter(|value| !value.is_whitespace()).collect::<Vec<_>>();
    if values.is_empty()
        || values.iter().any(|value| {
            value
                .ident()
                .and_then(keyword_from_ascii_case_insensitive)
                .is_some_and(is_css_wide_keyword)
        })
    {
        return ParseOutcome::Invalid;
    }
    let number = |value| StyleValueData::Number { value };
    let percentage = |value| StyleValueData::Percentage { value };
    let auto = || StyleValueData::Keyword { keyword: keyword::AUTO };
    let parsed = if let [value] = values.as_slice() {
        if let Some(grow) = parse_component_for_property(context, property_id::FLEX_GROW, value) {
            vec![grow, number(1.0), percentage(0.0)]
        } else if let Some(basis) = parse_component_for_property(context, property_id::FLEX_BASIS, value) {
            vec![number(1.0), number(1.0), basis]
        } else if value
            .ident()
            .is_some_and(|ident| equals_ascii_case_insensitive(ident, b"none"))
        {
            vec![number(0.0), number(0.0), auto()]
        } else {
            return ParseOutcome::Invalid;
        }
    } else {
        let mut index = 0;
        let mut grow = None;
        let mut shrink = None;
        let mut basis = None;
        while index < values.len() {
            if grow.is_none()
                && let Some(value) = parse_component_for_property(context, property_id::FLEX_GROW, values[index])
            {
                grow = Some(value);
                index += 1;
                if index < values.len() {
                    shrink = parse_component_for_property(context, property_id::FLEX_SHRINK, values[index]);
                    if shrink.is_some() {
                        index += 1;
                    }
                }
                continue;
            }
            if basis.is_none()
                && let Some(value) = parse_component_for_property(context, property_id::FLEX_BASIS, values[index])
            {
                basis = Some(value);
                index += 1;
                continue;
            }
            return ParseOutcome::Invalid;
        }
        vec![
            grow.or_else(|| parse_initial_longhand(context, property_id::FLEX_GROW))
                .unwrap_or_else(|| number(0.0)),
            shrink
                .or_else(|| parse_initial_longhand(context, property_id::FLEX_SHRINK))
                .unwrap_or_else(|| number(1.0)),
            basis.unwrap_or_else(|| percentage(0.0)),
        ]
    };
    ParseOutcome::Parsed(shared_style_value(shorthand_value(
        property_id::FLEX,
        longhands_for_shorthand(property_id::FLEX).to_vec(),
        parsed,
    )))
}

// https://drafts.csswg.org/css-break-3/#page-break-properties
fn parse_page_break_legacy_shorthand(property: u16, values: &[ComponentValue]) -> ParseOutcome {
    let values = values.iter().filter(|value| !value.is_whitespace()).collect::<Vec<_>>();
    let [value] = values.as_slice() else {
        return ParseOutcome::Invalid;
    };
    let Some(ident) = value.ident() else {
        return ParseOutcome::Invalid;
    };
    let longhand = match property {
        property_id::PAGE_BREAK_BEFORE => property_id::BREAK_BEFORE,
        property_id::PAGE_BREAK_AFTER => property_id::BREAK_AFTER,
        property_id::PAGE_BREAK_INSIDE => property_id::BREAK_INSIDE,
        _ => return ParseOutcome::NotHandled,
    };
    let accepts_page_side_keywords = longhand != property_id::BREAK_INSIDE;
    let keyword = if equals_ascii_case_insensitive(ident, b"auto") {
        keyword::AUTO
    } else if equals_ascii_case_insensitive(ident, b"avoid") {
        keyword::AVOID
    } else if accepts_page_side_keywords && equals_ascii_case_insensitive(ident, b"always") {
        keyword::PAGE
    } else if accepts_page_side_keywords && equals_ascii_case_insensitive(ident, b"left") {
        keyword::LEFT
    } else if accepts_page_side_keywords && equals_ascii_case_insensitive(ident, b"right") {
        keyword::RIGHT
    } else {
        return ParseOutcome::Invalid;
    };
    ParseOutcome::Parsed(shared_style_value(shorthand_value(
        property,
        vec![longhand],
        vec![StyleValueData::Keyword { keyword }],
    )))
}

fn parse_columns_shorthand(context: &ParseContext, values: &[ComponentValue]) -> ParseOutcome {
    let values = values.iter().filter(|value| !value.is_whitespace()).collect::<Vec<_>>();
    let slash = values.iter().position(|value| value.is_delim(b'/'));
    let (columns, height) = if let Some(slash) = slash {
        if slash == 0 || slash > 2 || values.len() != slash + 2 {
            return ParseOutcome::Invalid;
        }
        (&values[..slash], Some(values[slash + 1]))
    } else {
        if values.is_empty() || values.len() > 2 {
            return ParseOutcome::Invalid;
        }
        (values.as_slice(), None)
    };
    let mut count = None;
    let mut width = None;
    let mut auto_count = 0;
    for value in columns {
        if value
            .ident()
            .is_some_and(|ident| equals_ascii_case_insensitive(ident, b"auto"))
        {
            auto_count += 1;
        } else {
            if count.is_none()
                && let Some(parsed_count) = parse_component_for_property(context, property_id::COLUMN_COUNT, value)
            {
                count = Some(parsed_count);
                continue;
            }
            if width.is_none()
                && let Some(parsed_width) = parse_component_for_property(context, property_id::COLUMN_WIDTH, value)
            {
                width = Some(parsed_width);
                continue;
            }
            return ParseOutcome::Invalid;
        }
    }
    if auto_count > 2 {
        return ParseOutcome::Invalid;
    }
    let auto = || StyleValueData::Keyword { keyword: keyword::AUTO };
    if auto_count > 0 {
        count.get_or_insert_with(auto);
        width.get_or_insert_with(auto);
    }
    let Some(count) = count.or_else(|| parse_initial_longhand(context, property_id::COLUMN_COUNT)) else {
        return ParseOutcome::Invalid;
    };
    let Some(width) = width.or_else(|| parse_initial_longhand(context, property_id::COLUMN_WIDTH)) else {
        return ParseOutcome::Invalid;
    };
    let height = match height {
        Some(value) => parse_component_for_property(context, property_id::COLUMN_HEIGHT, value),
        None => parse_initial_longhand(context, property_id::COLUMN_HEIGHT),
    };
    let Some(height) = height else {
        return ParseOutcome::Invalid;
    };
    ParseOutcome::Parsed(shared_style_value(shorthand_value(
        property_id::COLUMNS,
        vec![
            property_id::COLUMN_COUNT,
            property_id::COLUMN_WIDTH,
            property_id::COLUMN_HEIGHT,
        ],
        vec![count, width, height],
    )))
}

fn parse_container_shorthand(context: &ParseContext, values: &[ComponentValue]) -> ParseOutcome {
    if combines_css_wide_keyword(values) {
        return ParseOutcome::Invalid;
    }
    let slash = values.iter().position(|value| value.is_delim(b'/'));
    let (name_values, type_values) = match slash {
        Some(slash) => (&values[..slash], Some(&values[slash + 1..])),
        None => (values, None),
    };
    if name_values.iter().all(ComponentValue::is_whitespace)
        || type_values.is_some_and(|values| values.iter().all(ComponentValue::is_whitespace))
        || values.iter().filter(|value| value.is_delim(b'/')).count() > 1
    {
        return ParseOutcome::Invalid;
    }
    let ParseOutcome::Parsed(name) = parse_css_value(context, property_id::CONTAINER_NAME, name_values) else {
        return ParseOutcome::Invalid;
    };
    let container_type = match type_values {
        Some(values) => match parse_css_value(context, property_id::CONTAINER_TYPE, values) {
            ParseOutcome::Parsed(value) => (*value).clone(),
            ParseOutcome::Invalid | ParseOutcome::NotHandled => return ParseOutcome::Invalid,
        },
        None => match parse_initial_longhand(context, property_id::CONTAINER_TYPE) {
            Some(value) => value,
            None => return ParseOutcome::Invalid,
        },
    };
    ParseOutcome::Parsed(shared_style_value(shorthand_value(
        property_id::CONTAINER,
        longhands_for_shorthand(property_id::CONTAINER).to_vec(),
        vec![(*name).clone(), container_type],
    )))
}

// https://drafts.csswg.org/css-anchor-position-1/#position-try-prop
// <'position-try-order'>? <'position-try-fallbacks'>
fn parse_position_try_shorthand(context: &ParseContext, values: &[ComponentValue]) -> ParseOutcome {
    if combines_css_wide_keyword(values) {
        return ParseOutcome::Invalid;
    }
    let first = values.iter().position(|value| !value.is_whitespace());
    let order_and_fallbacks = first.and_then(|first| {
        let ParseOutcome::Parsed(order) =
            parse_css_value(context, property_id::POSITION_TRY_ORDER, &values[first..=first])
        else {
            return None;
        };
        Some(((*order).clone(), &values[first + 1..]))
    });
    // If <'position-try-order'> is omitted, it's set to the property's initial value.
    let (order, fallback_values) = match order_and_fallbacks {
        Some(parsed) => parsed,
        None => match parse_initial_longhand(context, property_id::POSITION_TRY_ORDER) {
            Some(order) => (order, values),
            None => return ParseOutcome::Invalid,
        },
    };
    let ParseOutcome::Parsed(fallbacks) =
        parse_css_value(context, property_id::POSITION_TRY_FALLBACKS, fallback_values)
    else {
        return ParseOutcome::Invalid;
    };
    ParseOutcome::Parsed(shared_style_value(shorthand_value(
        property_id::POSITION_TRY,
        longhands_for_shorthand(property_id::POSITION_TRY).to_vec(),
        vec![order, (*fallbacks).clone()],
    )))
}

fn parse_place_shorthand(context: &ParseContext, property: u16, values: &[ComponentValue]) -> ParseOutcome {
    let (align, justify) = match property {
        property_id::PLACE_CONTENT => (property_id::ALIGN_CONTENT, property_id::JUSTIFY_CONTENT),
        property_id::PLACE_ITEMS => (property_id::ALIGN_ITEMS, property_id::JUSTIFY_ITEMS),
        property_id::PLACE_SELF => (property_id::ALIGN_SELF, property_id::JUSTIFY_SELF),
        _ => return ParseOutcome::NotHandled,
    };
    if combines_css_wide_keyword(values) {
        return ParseOutcome::Invalid;
    }
    if let (ParseOutcome::Parsed(align_value), ParseOutcome::Parsed(justify_value)) = (
        parse_css_value(context, align, values),
        parse_css_value(context, justify, values),
    ) {
        return ParseOutcome::Parsed(shared_style_value(shorthand_value(
            property,
            vec![align, justify],
            vec![(*align_value).clone(), (*justify_value).clone()],
        )));
    }
    if property == property_id::PLACE_CONTENT
        && let ParseOutcome::Parsed(align_value) = parse_css_value(context, align, values)
    {
        return ParseOutcome::Parsed(shared_style_value(shorthand_value(
            property,
            vec![align, justify],
            vec![
                (*align_value).clone(),
                StyleValueData::Keyword {
                    keyword: keyword::START,
                },
            ],
        )));
    }
    let non_whitespace = owned_non_whitespace(values);
    for split in (1..non_whitespace.len()).rev() {
        let (align_values, justify_values) = non_whitespace.split_at(split);
        let (ParseOutcome::Parsed(align_value), ParseOutcome::Parsed(justify_value)) = (
            parse_css_value(context, align, align_values),
            parse_css_value(context, justify, justify_values),
        ) else {
            continue;
        };
        return ParseOutcome::Parsed(shared_style_value(shorthand_value(
            property,
            vec![align, justify],
            vec![(*align_value).clone(), (*justify_value).clone()],
        )));
    }
    ParseOutcome::Invalid
}

fn parse_list_style_shorthand(context: &ParseContext, values: &[ComponentValue]) -> ParseOutcome {
    let longhands = [
        property_id::LIST_STYLE_POSITION,
        property_id::LIST_STYLE_IMAGE,
        property_id::LIST_STYLE_TYPE,
    ];
    let mut parsed = [None, None, None];
    let mut none_count = 0;
    for value in values.iter().filter(|value| !value.is_whitespace()) {
        if value
            .ident()
            .is_some_and(|ident| equals_ascii_case_insensitive(ident, b"none"))
        {
            none_count += 1;
            continue;
        }
        let mut matched = false;
        for (index, &longhand) in longhands.iter().enumerate() {
            if parsed[index].is_none()
                && let Some(component) = parse_component_for_property(context, longhand, value)
            {
                parsed[index] = Some(component);
                matched = true;
                break;
            }
        }
        if !matched {
            return ParseOutcome::Invalid;
        }
    }
    if none_count > 2 || (none_count == 2 && (parsed[1].is_some() || parsed[2].is_some())) {
        return ParseOutcome::Invalid;
    }
    if none_count > 0 {
        if parsed[1].is_some() && parsed[2].is_some() {
            return ParseOutcome::Invalid;
        }
        let none = || StyleValueData::Keyword { keyword: keyword::NONE };
        parsed[1].get_or_insert_with(none);
        parsed[2].get_or_insert_with(none);
    }
    let Some(parsed) = parsed
        .into_iter()
        .zip(longhands)
        .map(|(value, longhand)| value.or_else(|| parse_initial_longhand(context, longhand)))
        .collect::<Option<Vec<_>>>()
    else {
        return ParseOutcome::Invalid;
    };
    ParseOutcome::Parsed(shared_style_value(shorthand_value(
        property_id::LIST_STYLE,
        longhands.to_vec(),
        parsed,
    )))
}

fn parse_white_space_shorthand(context: &ParseContext, values: &[ComponentValue]) -> ParseOutcome {
    let components = values.iter().filter(|value| !value.is_whitespace()).collect::<Vec<_>>();
    let keyword_value = |keyword| StyleValueData::Keyword { keyword };
    if let [value] = components.as_slice()
        && let Some(keyword) = value.ident().and_then(keyword_from_ascii_case_insensitive)
    {
        let aliases = match keyword {
            keyword::NORMAL => Some((keyword::COLLAPSE, keyword::WRAP)),
            keyword::PRE => Some((keyword::PRESERVE, keyword::NOWRAP)),
            keyword::PRE_WRAP => Some((keyword::PRESERVE, keyword::WRAP)),
            keyword::PRE_LINE => Some((keyword::PRESERVE_BREAKS, keyword::WRAP)),
            _ => None,
        };
        if let Some((collapse, wrap)) = aliases {
            return ParseOutcome::Parsed(shared_style_value(shorthand_value(
                property_id::WHITE_SPACE,
                longhands_for_shorthand(property_id::WHITE_SPACE).to_vec(),
                vec![
                    keyword_value(collapse),
                    keyword_value(wrap),
                    keyword_value(keyword::NONE),
                ],
            )));
        }
    }

    let longhands = [
        property_id::WHITE_SPACE_COLLAPSE,
        property_id::TEXT_WRAP_MODE,
        property_id::WHITE_SPACE_TRIM,
    ];
    let mut parsed = [None, None, None];
    let mut index = 0;
    while index < components.len() {
        if parsed[0].is_none()
            && let Some(value) = parse_component_for_property(context, longhands[0], components[index])
        {
            parsed[0] = Some(value);
            index += 1;
            continue;
        }
        if parsed[1].is_none()
            && let Some(value) = parse_component_for_property(context, longhands[1], components[index])
        {
            parsed[1] = Some(value);
            index += 1;
            continue;
        }
        if parsed[2].is_none() {
            let start = index;
            while index < components.len()
                && components[index]
                    .ident()
                    .and_then(keyword_from_ascii_case_insensitive)
                    .is_some_and(|keyword| property_accepted_keywords(longhands[2]).binary_search(&keyword).is_ok())
            {
                index += 1;
            }
            let trim_values = components[start..index]
                .iter()
                .map(|value| (*value).clone())
                .collect::<Vec<_>>();
            match parse_css_value(context, longhands[2], &trim_values) {
                ParseOutcome::Parsed(value) => {
                    parsed[2] = Some((*value).clone());
                    continue;
                }
                ParseOutcome::Invalid | ParseOutcome::NotHandled => {}
            }
        }
        return ParseOutcome::Invalid;
    }
    if components.is_empty() {
        return ParseOutcome::Invalid;
    }
    let Some(parsed) = parsed
        .into_iter()
        .zip(longhands)
        .map(|(value, longhand)| value.or_else(|| parse_initial_longhand(context, longhand)))
        .collect::<Option<Vec<_>>>()
    else {
        return ParseOutcome::Invalid;
    };
    ParseOutcome::Parsed(shared_style_value(shorthand_value(
        property_id::WHITE_SPACE,
        longhands.to_vec(),
        parsed,
    )))
}

fn parse_common_value_shorthand(context: &ParseContext, property: u16, values: &[ComponentValue]) -> ParseOutcome {
    if !matches!(
        property,
        property_id::OVERFLOW_CLIP_MARGIN
            | property_id::OVERFLOW_CLIP_MARGIN_BLOCK
            | property_id::OVERFLOW_CLIP_MARGIN_INLINE
            | property_id::MARKER
    ) {
        return ParseOutcome::NotHandled;
    }
    let Some(&longhand) = longhands_for_shorthand(property).first() else {
        return ParseOutcome::Invalid;
    };
    let ParseOutcome::Parsed(value) = parse_css_value(context, longhand, values) else {
        return ParseOutcome::Invalid;
    };
    let longhands = longhands_for_shorthand(property);
    ParseOutcome::Parsed(shared_style_value(shorthand_value(
        property,
        longhands.to_vec(),
        vec![(*value).clone(); longhands.len()],
    )))
}

fn assign_shorthand_components(
    context: &ParseContext,
    components: &[ComponentValue],
    properties: &[u16],
    required_last_property: Option<u16>,
    parsed: &mut [Option<StyleValueData>],
) -> bool {
    if components.is_empty() {
        return required_last_property.is_none();
    }
    for (property_index, &property) in properties.iter().enumerate() {
        if parsed[property_index].is_some() {
            continue;
        }
        let ends = match required_last_property {
            Some(last) if last == property => components.len()..=components.len(),
            Some(_) => 1..=components.len() - 1,
            None => 1..=components.len(),
        };
        for end in ends.rev() {
            let Some(value) = parse_slice_for_property(context, property, &components[..end]) else {
                continue;
            };
            parsed[property_index] = Some(value);
            if end == components.len()
                || assign_shorthand_components(context, &components[end..], properties, required_last_property, parsed)
            {
                return true;
            }
            parsed[property_index] = None;
        }
    }
    false
}

fn parse_text_decoration_shorthand(context: &ParseContext, values: &[ComponentValue]) -> ParseOutcome {
    let components = owned_non_whitespace(values);
    if components.is_empty() {
        return ParseOutcome::Invalid;
    }
    let parse_order = [
        property_id::TEXT_DECORATION_COLOR,
        property_id::TEXT_DECORATION_LINE,
        property_id::TEXT_DECORATION_STYLE,
        property_id::TEXT_DECORATION_THICKNESS,
    ];
    let mut parsed = [None, None, None, None];
    if !assign_shorthand_components(context, &components, &parse_order, None, &mut parsed) {
        return ParseOutcome::Invalid;
    }
    let output_order = [
        property_id::TEXT_DECORATION_LINE,
        property_id::TEXT_DECORATION_THICKNESS,
        property_id::TEXT_DECORATION_STYLE,
        property_id::TEXT_DECORATION_COLOR,
    ];
    let Some(output) = output_order
        .iter()
        .map(|&property| {
            let index = parse_order.iter().position(|candidate| *candidate == property)?;
            parsed[index]
                .clone()
                .or_else(|| parse_initial_longhand(context, property))
        })
        .collect::<Option<Vec<_>>>()
    else {
        return ParseOutcome::Invalid;
    };
    ParseOutcome::Parsed(shared_style_value(shorthand_value(
        property_id::TEXT_DECORATION,
        output_order.to_vec(),
        output,
    )))
}

// https://drafts.csswg.org/css-text-decor-4/#text-emphasis-property
// <'text-emphasis-style'> || <'text-emphasis-color'>
fn parse_text_emphasis_shorthand(context: &ParseContext, values: &[ComponentValue]) -> ParseOutcome {
    if combines_css_wide_keyword(values) {
        return ParseOutcome::Invalid;
    }
    let components = owned_non_whitespace(values);
    // The color is a single component at either end. Whatever is left is the style.
    let color_at = |index: usize| match parse_css_value(
        context,
        property_id::TEXT_EMPHASIS_COLOR,
        std::slice::from_ref(&components[index]),
    ) {
        ParseOutcome::Parsed(color) => Some((*color).clone()),
        _ => None,
    };
    let Some(last) = components.len().checked_sub(1) else {
        return ParseOutcome::Invalid;
    };
    let (style, color) = if let Some(color) = color_at(last) {
        (&components[..last], Some(color))
    } else if let Some(color) = color_at(0) {
        (&components[1..], Some(color))
    } else {
        (&components[..], None)
    };
    let style = if style.is_empty() {
        parse_initial_longhand(context, property_id::TEXT_EMPHASIS_STYLE)
    } else {
        match parse_text_emphasis_style_property(style) {
            ParseOutcome::Parsed(style) => Some((*style).clone()),
            _ => None,
        }
    };
    let color = color.or_else(|| parse_initial_longhand(context, property_id::TEXT_EMPHASIS_COLOR));
    let (Some(style), Some(color)) = (style, color) else {
        return ParseOutcome::Invalid;
    };
    ParseOutcome::Parsed(shared_style_value(shorthand_value(
        property_id::TEXT_EMPHASIS,
        vec![property_id::TEXT_EMPHASIS_STYLE, property_id::TEXT_EMPHASIS_COLOR],
        vec![style, color],
    )))
}

/// The longhands of a shorthand with the grammar of border-image: border-image, mask-border and
/// -webkit-mask-box-image.
struct NinePieceImageShorthand {
    shorthand: u16,
    source: u16,
    slice: u16,
    width: u16,
    outset: u16,
    repeat: u16,
    mode: Option<u16>,
    // NB: -webkit-mask-box-image always fills the middle of its mask, whether its slice says fill or not.
    slice_always_fills: bool,
}

impl NinePieceImageShorthand {
    fn for_property(property: u16) -> Option<Self> {
        let (source, slice, width, outset, repeat, mode) = match property {
            property_id::BORDER_IMAGE => (
                property_id::BORDER_IMAGE_SOURCE,
                property_id::BORDER_IMAGE_SLICE,
                property_id::BORDER_IMAGE_WIDTH,
                property_id::BORDER_IMAGE_OUTSET,
                property_id::BORDER_IMAGE_REPEAT,
                None,
            ),
            property_id::MASK_BORDER | property_id::_WEBKIT_MASK_BOX_IMAGE => (
                property_id::MASK_BORDER_SOURCE,
                property_id::MASK_BORDER_SLICE,
                property_id::MASK_BORDER_WIDTH,
                property_id::MASK_BORDER_OUTSET,
                property_id::MASK_BORDER_REPEAT,
                (property == property_id::MASK_BORDER).then_some(property_id::MASK_BORDER_MODE),
            ),
            _ => return None,
        };
        Some(Self {
            shorthand: property,
            source,
            slice,
            width,
            outset,
            repeat,
            mode,
            slice_always_fills: property == property_id::_WEBKIT_MASK_BOX_IMAGE,
        })
    }
}

// Indices into the parsed components of a nine-piece image shorthand.
const NINE_PIECE_SOURCE: usize = 0;
const NINE_PIECE_SLICE: usize = 1;
const NINE_PIECE_WIDTH: usize = 2;
const NINE_PIECE_OUTSET: usize = 3;
const NINE_PIECE_REPEAT: usize = 4;
const NINE_PIECE_MODE: usize = 5;

/// Whether the outer components of a nine-piece image shorthand may include its slice.
#[derive(Clone, Copy, PartialEq, Eq)]
enum OuterSlice {
    Allowed,
    NotAllowed,
}

fn assign_nine_piece_image_outer_components(
    context: &ParseContext,
    shorthand: &NinePieceImageShorthand,
    components: &[ComponentValue],
    outer_slice: OuterSlice,
    parsed: &mut [Option<StyleValueData>; 6],
) -> bool {
    let mut slots = vec![
        (shorthand.source, NINE_PIECE_SOURCE),
        (shorthand.repeat, NINE_PIECE_REPEAT),
    ];
    if outer_slice == OuterSlice::Allowed {
        slots.push((shorthand.slice, NINE_PIECE_SLICE));
    }
    if let Some(mode) = shorthand.mode {
        slots.push((mode, NINE_PIECE_MODE));
    }
    let properties = slots.iter().map(|&(property, _)| property).collect::<Vec<_>>();
    let mut outer = slots
        .iter()
        .map(|&(_, index)| parsed[index].clone())
        .collect::<Vec<_>>();
    if !assign_shorthand_components(context, components, &properties, None, &mut outer) {
        return false;
    }
    for (&(_, index), value) in slots.iter().zip(outer) {
        parsed[index] = value;
    }
    true
}

fn slice_with_fill(slice: StyleValueData) -> StyleValueData {
    match slice {
        StyleValueData::BorderImageSlice(mut payload) => {
            payload.fill = true;
            StyleValueData::BorderImageSlice(payload)
        }
        all_sides => StyleValueData::BorderImageSlice(StyleValueBox::new(BorderImageSlicePayload {
            top: RetainedStyleValueData::from_owned(all_sides.clone()),
            right: RetainedStyleValueData::from_owned(all_sides.clone()),
            bottom: RetainedStyleValueData::from_owned(all_sides.clone()),
            left: RetainedStyleValueData::from_owned(all_sides),
            fill: true,
        })),
    }
}

// https://drafts.csswg.org/css-backgrounds-3/#propdef-border-image
// https://drafts.csswg.org/css-masking-1/#propdef-mask-border
fn parse_nine_piece_image_shorthand(
    context: &ParseContext,
    shorthand: &NinePieceImageShorthand,
    values: &[ComponentValue],
) -> ParseOutcome {
    let mut sections = Vec::new();
    let mut current = Vec::new();
    for value in values.iter().filter(|value| !value.is_whitespace()) {
        if value.is_delim(b'/') {
            sections.push(current);
            current = Vec::new();
        } else {
            current.push(value.clone());
        }
    }
    sections.push(current);
    if sections.is_empty() || sections.len() > 3 || sections[0].is_empty() {
        return ParseOutcome::Invalid;
    }

    let mut base = [None, None, None, None, None, None];
    if sections.len() == 1 {
        if !assign_nine_piece_image_outer_components(context, shorthand, &sections[0], OuterSlice::Allowed, &mut base) {
            return ParseOutcome::Invalid;
        }
    } else {
        // NB: The slice comes right before the width and outset that follow it after a slash, so it ends the first
        //     section, after the other components.
        let Some(parsed) = (0..sections[0].len()).find_map(|slice_start| {
            let slice = parse_slice_for_property(context, shorthand.slice, &sections[0][slice_start..])?;
            let mut parsed = [None, None, None, None, None, None];
            if !assign_nine_piece_image_outer_components(
                context,
                shorthand,
                &sections[0][..slice_start],
                OuterSlice::NotAllowed,
                &mut parsed,
            ) {
                return None;
            }
            parsed[NINE_PIECE_SLICE] = Some(slice);
            Some(parsed)
        }) else {
            return ParseOutcome::Invalid;
        };
        base = parsed;
    }
    let width_ends: Vec<usize> = if sections.len() == 1 {
        vec![0]
    } else if sections.len() == 2 {
        (1..=sections[1].len()).rev().collect()
    } else {
        vec![sections[1].len()]
    };
    for width_end in width_ends {
        let mut parsed = base.clone();
        if width_end > 0 {
            let Some(width) = parse_slice_for_property(context, shorthand.width, &sections[1][..width_end]) else {
                continue;
            };
            parsed[NINE_PIECE_WIDTH] = Some(width);
        }
        if sections.len() > 1
            && !assign_nine_piece_image_outer_components(
                context,
                shorthand,
                &sections[1][width_end..],
                OuterSlice::Allowed,
                &mut parsed,
            )
        {
            continue;
        }
        let outset_ends: Vec<usize> = if sections.len() == 3 {
            (1..=sections[2].len()).rev().collect()
        } else {
            vec![0]
        };
        for outset_end in outset_ends {
            let mut candidate = parsed.clone();
            if outset_end > 0 {
                let Some(outset) = parse_slice_for_property(context, shorthand.outset, &sections[2][..outset_end])
                else {
                    continue;
                };
                candidate[NINE_PIECE_OUTSET] = Some(outset);
            }
            if sections.len() == 3
                && !assign_nine_piece_image_outer_components(
                    context,
                    shorthand,
                    &sections[2][outset_end..],
                    OuterSlice::Allowed,
                    &mut candidate,
                )
            {
                continue;
            }
            if shorthand.slice_always_fills {
                // NB: Without a slice, -webkit-mask-box-image slices by 0 and fills the middle.
                let Some(slice) = candidate[NINE_PIECE_SLICE]
                    .take()
                    .or_else(|| parse_initial_longhand(context, shorthand.slice))
                else {
                    return ParseOutcome::Invalid;
                };
                candidate[NINE_PIECE_SLICE] = Some(slice_with_fill(slice));
            }
            let longhands = longhands_for_shorthand(shorthand.shorthand);
            let order = [
                (shorthand.source, NINE_PIECE_SOURCE),
                (shorthand.slice, NINE_PIECE_SLICE),
                (shorthand.width, NINE_PIECE_WIDTH),
                (shorthand.outset, NINE_PIECE_OUTSET),
                (shorthand.repeat, NINE_PIECE_REPEAT),
                (shorthand.mode.unwrap_or(u16::MAX), NINE_PIECE_MODE),
            ];
            let Some(output) = longhands
                .iter()
                .map(|&longhand| {
                    let (_, index) = order.iter().find(|(property, _)| *property == longhand)?;
                    candidate[*index]
                        .take()
                        .or_else(|| parse_initial_longhand(context, longhand))
                })
                .collect::<Option<Vec<_>>>()
            else {
                return ParseOutcome::Invalid;
            };
            return ParseOutcome::Parsed(shared_style_value(shorthand_value(
                shorthand.shorthand,
                longhands.to_vec(),
                output,
            )));
        }
    }
    ParseOutcome::Invalid
}

// https://drafts.csswg.org/css-fonts-4/#font-synthesis
fn parse_font_synthesis_shorthand(values: &[ComponentValue]) -> ParseOutcome {
    // https://drafts.csswg.org/css-fonts-4/#font-synthesis
    let Some(keywords) = values
        .iter()
        .filter(|value| !value.is_whitespace())
        .map(|value| value.ident())
        .collect::<Option<Vec<_>>>()
    else {
        return ParseOutcome::Invalid;
    };
    if keywords.is_empty() || keywords.len() > 4 {
        return ParseOutcome::Invalid;
    }
    let mut enabled = [false; 4];
    if keywords.len() != 1 || !equals_ascii_case_insensitive(keywords[0], b"none") {
        for ident in keywords {
            let index = if equals_ascii_case_insensitive(ident, b"position") {
                3
            } else {
                match keyword_from_ascii_case_insensitive(ident) {
                    Some(keyword::WEIGHT) => 0,
                    Some(keyword::STYLE) => 1,
                    Some(keyword::SMALL_CAPS) => 2,
                    _ => return ParseOutcome::Invalid,
                }
            };
            if enabled[index] {
                return ParseOutcome::Invalid;
            }
            enabled[index] = true;
        }
    }
    let properties = longhands_for_shorthand(property_id::FONT_SYNTHESIS);
    let values = properties
        .iter()
        .map(|property| {
            let index = match *property {
                property_id::FONT_SYNTHESIS_WEIGHT => 0,
                property_id::FONT_SYNTHESIS_STYLE => 1,
                property_id::FONT_SYNTHESIS_SMALL_CAPS => 2,
                property_id::FONT_SYNTHESIS_POSITION => 3,
                _ => unreachable!(),
            };
            StyleValueData::Keyword {
                keyword: if enabled[index] { keyword::AUTO } else { keyword::NONE },
            }
        })
        .collect();
    ParseOutcome::Parsed(shared_style_value(shorthand_value(
        property_id::FONT_SYNTHESIS,
        properties.to_vec(),
        values,
    )))
}

fn parse_font_variant_shorthand(context: &ParseContext, values: &[ComponentValue]) -> ParseOutcome {
    let components = owned_non_whitespace(values);
    if components.is_empty() {
        return ParseOutcome::Invalid;
    }
    if components.len() > 1
        && components.iter().any(|value| {
            value.ident().is_some_and(|ident| {
                equals_ascii_case_insensitive(ident, b"normal") || equals_ascii_case_insensitive(ident, b"none")
            })
        })
    {
        return ParseOutcome::Invalid;
    }
    let parse_order = [
        property_id::FONT_VARIANT_LIGATURES,
        property_id::FONT_VARIANT_ALTERNATES,
        property_id::FONT_VARIANT_NUMERIC,
        property_id::FONT_VARIANT_EAST_ASIAN,
        property_id::FONT_VARIANT_CAPS,
        property_id::FONT_VARIANT_EMOJI,
        property_id::FONT_VARIANT_POSITION,
    ];
    let mut parsed: [Option<StyleValueData>; 7] = Default::default();
    let single_keyword = components.len() == 1
        && components[0].ident().is_some_and(|ident| {
            equals_ascii_case_insensitive(ident, b"normal") || equals_ascii_case_insensitive(ident, b"none")
        });
    if single_keyword {
        if components[0]
            .ident()
            .is_some_and(|ident| equals_ascii_case_insensitive(ident, b"none"))
        {
            parsed[0] = Some(StyleValueData::Keyword { keyword: keyword::NONE });
        }
    } else if !assign_shorthand_components(context, &components, &parse_order, None, &mut parsed) {
        return ParseOutcome::Invalid;
    }
    let output_order = longhands_for_shorthand(property_id::FONT_VARIANT);
    let Some(output) = output_order
        .iter()
        .map(|&property| {
            let index = parse_order.iter().position(|candidate| *candidate == property)?;
            parsed[index]
                .clone()
                .or_else(|| parse_initial_longhand(context, property))
        })
        .collect::<Option<Vec<_>>>()
    else {
        return ParseOutcome::Invalid;
    };
    ParseOutcome::Parsed(shared_style_value(shorthand_value(
        property_id::FONT_VARIANT,
        output_order.to_vec(),
        output,
    )))
}

/// The family and size a system font keyword stands for: the font the platform draws that part of its UI with.
/// https://drafts.csswg.org/css-fonts-4/#system-font-family-name-value
fn system_font_for_keyword(ident: &[u16]) -> Option<(&'static [u8], &'static [u8])> {
    // AD-HOC: The sizes are the ones macOS draws its controls, menus, dialogs, small labels, and status bars with
    // (13px, 13px, 13px, 13px, 11px, 10px), on every platform, and the family is always the platform's UI font.
    const SYSTEM_FONTS: [(&[u8], &[u8]); 6] = [
        (b"caption", b"13px"),
        (b"icon", b"13px"),
        (b"menu", b"13px"),
        (b"message-box", b"13px"),
        (b"small-caption", b"11px"),
        (b"status-bar", b"10px"),
    ];
    SYSTEM_FONTS
        .iter()
        .find(|(keyword, _)| equals_ascii_case_insensitive(ident, keyword))
        .map(|&(_, size)| (b"system-ui" as &[u8], size))
}

fn parse_font_shorthand(context: &ParseContext, values: &[ComponentValue]) -> ParseOutcome {
    let components = owned_non_whitespace(values);
    // A system font keyword on its own sets every longhand: the keyword's family and size, and the initial value of
    // the rest.
    if let [component] = components.as_slice()
        && let Some(ident) = component.ident()
        && let Some((family, size)) = system_font_for_keyword(ident)
    {
        let parse = |property: u16, source: &[u8]| {
            let values = consume_a_list_of_component_values(tokenize_for_parser(source)).ok()?;
            parse_slice_for_property(context, property, &values)
        };
        let (Some(font_family), Some(font_size)) = (
            parse(property_id::FONT_FAMILY, family),
            parse(property_id::FONT_SIZE, size),
        ) else {
            return ParseOutcome::Invalid;
        };
        // font-variant is a shorthand of its own, so its "normal" comes from its own parser.
        let font_variant = consume_a_list_of_component_values(tokenize_for_parser(b"normal"))
            .ok()
            .and_then(|values| match parse_font_variant_shorthand(context, &values) {
                ParseOutcome::Parsed(value) => Some((*value).clone()),
                _ => None,
            });
        let longhands = longhands_for_shorthand(property_id::FONT);
        let Some(output) = longhands
            .iter()
            .map(|&longhand| match longhand {
                property_id::FONT_FAMILY => Some(font_family.clone()),
                property_id::FONT_SIZE => Some(font_size.clone()),
                property_id::FONT_VARIANT => font_variant.clone(),
                _ => parse_initial_longhand(context, longhand),
            })
            .collect::<Option<Vec<_>>>()
        else {
            return ParseOutcome::Invalid;
        };
        return ParseOutcome::Parsed(shared_style_value(shorthand_value(
            property_id::FONT,
            longhands.to_vec(),
            output,
        )));
    }
    let mut font_style = None;
    let mut font_variant = None;
    let mut font_weight = None;
    let mut font_width = None;
    // https://quirks.spec.whatwg.org/#the-unitless-length-quirk
    // The font-size longhand accepts quirky lengths, but the font shorthand does not.
    let size_context = ParseContext {
        in_quirks_mode: false,
        ..*context
    };
    let mut normal_count = 0;
    let mut index = 0;
    while index < components.len() {
        let component = &components[index];
        if component
            .ident()
            .is_some_and(|ident| equals_ascii_case_insensitive(ident, b"normal"))
        {
            normal_count += 1;
            index += 1;
            continue;
        }
        if font_variant.is_none()
            && component
                .ident()
                .is_some_and(|ident| equals_ascii_case_insensitive(ident, b"small-caps"))
        {
            let ParseOutcome::Parsed(value) = parse_font_variant_shorthand(context, std::slice::from_ref(component))
            else {
                return ParseOutcome::Invalid;
            };
            font_variant = Some((*value).clone());
            index += 1;
            continue;
        }
        if font_width.is_none()
            && let Some(value) = parse_component_for_property(context, property_id::FONT_WIDTH, component)
            && matches!(value, StyleValueData::Keyword { .. })
        {
            font_width = Some(value);
            index += 1;
            continue;
        }
        if let Some(font_size) = parse_component_for_property(&size_context, property_id::FONT_SIZE, component) {
            index += 1;
            let line_height = if components.get(index).is_some_and(|value| value.is_delim(b'/')) {
                index += 1;
                let Some(component) = components.get(index) else {
                    return ParseOutcome::Invalid;
                };
                let Some(value) = parse_component_for_property(context, property_id::LINE_HEIGHT, component) else {
                    return ParseOutcome::Invalid;
                };
                index += 1;
                Some(value)
            } else {
                None
            };
            if index >= components.len() {
                return ParseOutcome::Invalid;
            }
            let Some(font_family) = parse_slice_for_property(context, property_id::FONT_FAMILY, &components[index..])
            else {
                return ParseOutcome::Invalid;
            };
            let unset_count = usize::from(font_style.is_none())
                + usize::from(font_weight.is_none())
                + usize::from(font_variant.is_none())
                + usize::from(font_width.is_none());
            if normal_count > unset_count {
                return ParseOutcome::Invalid;
            }
            let font_variant = match font_variant {
                Some(value) => Some(value),
                None => {
                    let values = consume_a_list_of_component_values(tokenize_for_parser(b"normal")).ok();
                    match values
                        .as_deref()
                        .map(|values| parse_font_variant_shorthand(context, values))
                    {
                        Some(ParseOutcome::Parsed(value)) => Some((*value).clone()),
                        _ => return ParseOutcome::Invalid,
                    }
                }
            };
            let longhands = longhands_for_shorthand(property_id::FONT);
            let explicit = [
                Some(font_family),
                Some(font_size),
                font_width,
                font_style,
                font_variant,
                font_weight,
                line_height,
            ];
            let Some(output) = longhands
                .iter()
                .enumerate()
                .map(|(index, &longhand)| {
                    explicit
                        .get(index)
                        .cloned()
                        .flatten()
                        .or_else(|| parse_initial_longhand(context, longhand))
                })
                .collect::<Option<Vec<_>>>()
            else {
                return ParseOutcome::Invalid;
            };
            return ParseOutcome::Parsed(shared_style_value(shorthand_value(
                property_id::FONT,
                longhands.to_vec(),
                output,
            )));
        }
        if font_style.is_none() {
            let mut parsed_style = None;
            for end in (index + 1..=components.len()).rev() {
                if let Some(value) = parse_slice_for_property(context, property_id::FONT_STYLE, &components[index..end])
                {
                    parsed_style = Some((value, end));
                    break;
                }
            }
            if let Some((value, end)) = parsed_style {
                font_style = Some(value);
                index = end;
                continue;
            }
        }
        if font_weight.is_none()
            && let Some(value) = parse_component_for_property(context, property_id::FONT_WEIGHT, component)
        {
            font_weight = Some(value);
            index += 1;
            continue;
        }
        return ParseOutcome::Invalid;
    }
    ParseOutcome::Invalid
}

fn comma_separated_layers(values: &[ComponentValue]) -> Option<Vec<Vec<ComponentValue>>> {
    if values
        .iter()
        .rev()
        .find(|value| !value.is_whitespace())
        .is_some_and(|value| value.is_comma())
    {
        return None;
    }
    let mut layers = Vec::new();
    let mut layer = Vec::new();
    for value in values {
        if value.is_comma() {
            if !layer.iter().any(|value: &ComponentValue| !value.is_whitespace()) {
                return None;
            }
            layers.push(layer);
            layer = Vec::new();
        } else if !value.is_whitespace() {
            layer.push(value.clone());
        }
    }
    if !layer.is_empty() {
        layers.push(layer);
    }
    (!layers.is_empty()).then_some(layers)
}

fn single_coordinating_value(value: StyleValueData) -> Option<StyleValueData> {
    match value {
        StyleValueData::ValueList { values, .. } => values.as_slice().first()?.optional_data().cloned(),
        value => Some(value),
    }
}

fn parse_layer_with_optional_size<const N: usize>(
    context: &ParseContext,
    layer: &[ComponentValue],
    properties: &[u16; N],
    position_index: usize,
    size_property: u16,
) -> Option<([Option<StyleValueData>; N], Option<StyleValueData>)> {
    let slash = layer.iter().position(|value| value.is_delim(b'/'));
    if layer.iter().filter(|value| value.is_delim(b'/')).count() > 1 {
        return None;
    }
    let before_slash = slash.map_or(layer, |index| &layer[..index]);
    let mut parsed: [Option<StyleValueData>; N] = std::array::from_fn(|_| None);
    // NB: The size must follow the position directly, even when other components are present.
    let required_last_property = slash.map(|_| properties[position_index]);
    if !assign_shorthand_components(context, before_slash, properties, required_last_property, &mut parsed) {
        return None;
    }
    let Some(slash) = slash else {
        return Some((parsed, None));
    };
    if slash + 1 == layer.len() {
        return None;
    }
    let after_slash = &layer[slash + 1..];
    for end in (1..=after_slash.len()).rev() {
        let Some(size) = parse_slice_for_property(context, size_property, &after_slash[..end]) else {
            continue;
        };
        let mut candidate = parsed.clone();
        if assign_shorthand_components(context, &after_slash[end..], properties, None, &mut candidate) {
            return Some((candidate, Some(size)));
        }
    }
    None
}

fn parse_background_shorthand(context: &ParseContext, values: &[ComponentValue]) -> ParseOutcome {
    let Some(layers) = comma_separated_layers(values) else {
        return ParseOutcome::Invalid;
    };
    let properties = [
        property_id::BACKGROUND_ATTACHMENT,
        property_id::BACKGROUND_ORIGIN,
        property_id::BACKGROUND_COLOR,
        property_id::BACKGROUND_IMAGE,
        property_id::BACKGROUND_CLIP,
        property_id::BACKGROUND_POSITION,
        property_id::BACKGROUND_REPEAT,
    ];
    // NB: A single layer that omits a longhand takes the longhand's shared initial list, so the items
    //     of omitted longhands are only made when there are several layers.
    let single_layer = layers.len() == 1;
    let item_or_initial = |item: Option<StyleValueData>, property: u16| match item {
        Some(item) => Some(Some(item)),
        None if single_layer => Some(None),
        None => coordinating_initial_item(context, property).map(Some),
    };
    let mut images = Vec::new();
    let mut position_xs = Vec::new();
    let mut position_ys = Vec::new();
    let mut sizes = Vec::new();
    let mut repeats = Vec::new();
    let mut attachments = Vec::new();
    let mut origins = Vec::new();
    let mut clips = Vec::new();
    let mut color = None;
    for (layer_index, layer) in layers.iter().enumerate() {
        let Some((mut parsed, size)) =
            parse_layer_with_optional_size(context, layer, &properties, 5, property_id::BACKGROUND_SIZE)
        else {
            return ParseOutcome::Invalid;
        };
        if parsed.iter().all(Option::is_none) && size.is_none()
            || parsed[2].is_some() && layer_index + 1 != layers.len()
        {
            return ParseOutcome::Invalid;
        }
        if let Some(layer_color) = parsed[2].take()
            && color.replace(layer_color).is_some()
        {
            return ParseOutcome::Invalid;
        }
        let (position_x, position_y) = if let Some(position) = parsed[5].take() {
            let StyleValueData::Shorthand(shorthand_payload) = position else {
                return ParseOutcome::Invalid;
            };
            let ShorthandPayload { values, .. } = &*shorthand_payload;
            let [x, y] = values.as_slice() else {
                return ParseOutcome::Invalid;
            };
            let Some(x) = x.optional_data().cloned().and_then(single_coordinating_value) else {
                return ParseOutcome::Invalid;
            };
            let Some(y) = y.optional_data().cloned().and_then(single_coordinating_value) else {
                return ParseOutcome::Invalid;
            };
            (Some(x), Some(y))
        } else {
            let Some(x) = item_or_initial(None, property_id::BACKGROUND_POSITION_X) else {
                return ParseOutcome::Invalid;
            };
            let Some(y) = item_or_initial(None, property_id::BACKGROUND_POSITION_Y) else {
                return ParseOutcome::Invalid;
            };
            (x, y)
        };
        let Some(image) = item_or_initial(parsed[3].take(), property_id::BACKGROUND_IMAGE) else {
            return ParseOutcome::Invalid;
        };
        let Some(size) = item_or_initial(size, property_id::BACKGROUND_SIZE) else {
            return ParseOutcome::Invalid;
        };
        let Some(repeat) = item_or_initial(parsed[6].take(), property_id::BACKGROUND_REPEAT) else {
            return ParseOutcome::Invalid;
        };
        let Some(attachment) = item_or_initial(parsed[0].take(), property_id::BACKGROUND_ATTACHMENT) else {
            return ParseOutcome::Invalid;
        };
        let (origin, clip) = match (parsed[1].take(), parsed[4].take()) {
            (Some(origin), clip) => {
                let clip = clip.unwrap_or_else(|| origin.clone());
                (Some(origin), Some(clip))
            }
            // https://drafts.csswg.org/css-backgrounds-4/#typedef-bg-layer
            // However, if a value is set that is only valid in background-clip, then it sets background-clip
            // to that value and background-origin to border-box.
            (None, Some(clip)) => (
                Some(StyleValueData::Keyword {
                    keyword: keyword::BORDER_BOX,
                }),
                Some(clip),
            ),
            (None, None) => {
                let Some(origin) = item_or_initial(None, property_id::BACKGROUND_ORIGIN) else {
                    return ParseOutcome::Invalid;
                };
                let Some(clip) = item_or_initial(None, property_id::BACKGROUND_CLIP) else {
                    return ParseOutcome::Invalid;
                };
                (origin, clip)
            }
        };
        images.push(image);
        position_xs.push(position_x);
        position_ys.push(position_y);
        sizes.push(size);
        repeats.push(repeat);
        attachments.push(attachment);
        origins.push(origin);
        clips.push(clip);
    }
    let Some(color) = color.or_else(|| parse_initial_longhand(context, property_id::BACKGROUND_COLOR)) else {
        return ParseOutcome::Invalid;
    };
    let list = |property: u16, items: Vec<Option<StyleValueData>>| match items.as_slice() {
        [None] => shared_single_layer_initial_list(property),
        _ => Some(RetainedStyleValueData::from_owned(value_list(
            items
                .into_iter()
                .map(|item| item.expect("a layer of several holds every item"))
                .collect(),
            1,
            true,
        ))),
    };
    let lists = [
        list(property_id::BACKGROUND_IMAGE, images),
        list(property_id::BACKGROUND_POSITION_X, position_xs),
        list(property_id::BACKGROUND_POSITION_Y, position_ys),
        list(property_id::BACKGROUND_SIZE, sizes),
        list(property_id::BACKGROUND_REPEAT, repeats),
        list(property_id::BACKGROUND_ATTACHMENT, attachments),
        list(property_id::BACKGROUND_ORIGIN, origins),
        list(property_id::BACKGROUND_CLIP, clips),
    ];
    let [
        Some(image),
        Some(position_x),
        Some(position_y),
        Some(size),
        Some(repeat),
        Some(attachment),
        Some(origin),
        Some(clip),
    ] = lists
    else {
        return ParseOutcome::Invalid;
    };
    let position = retained_shorthand_value(
        property_id::BACKGROUND_POSITION,
        vec![property_id::BACKGROUND_POSITION_X, property_id::BACKGROUND_POSITION_Y],
        vec![position_x, position_y],
    );
    let output_order = [
        property_id::BACKGROUND_COLOR,
        property_id::BACKGROUND_IMAGE,
        property_id::BACKGROUND_POSITION,
        property_id::BACKGROUND_SIZE,
        property_id::BACKGROUND_REPEAT,
        property_id::BACKGROUND_ATTACHMENT,
        property_id::BACKGROUND_ORIGIN,
        property_id::BACKGROUND_CLIP,
    ];
    ParseOutcome::Parsed(shared_style_value(retained_shorthand_value(
        property_id::BACKGROUND,
        output_order.to_vec(),
        vec![
            RetainedStyleValueData::from_owned(color),
            image,
            RetainedStyleValueData::from_owned(position),
            size,
            repeat,
            attachment,
            origin,
            clip,
        ],
    )))
}

/// The one-item list of a background layer longhand's initial value, which every single-layer
/// `background` that omits the longhand shares instead of parsing and allocating its own.
fn shared_single_layer_initial_list(property: u16) -> Option<RetainedStyleValueData> {
    const PROPERTIES: [u16; 8] = [
        property_id::BACKGROUND_IMAGE,
        property_id::BACKGROUND_POSITION_X,
        property_id::BACKGROUND_POSITION_Y,
        property_id::BACKGROUND_SIZE,
        property_id::BACKGROUND_REPEAT,
        property_id::BACKGROUND_ATTACHMENT,
        property_id::BACKGROUND_ORIGIN,
        property_id::BACKGROUND_CLIP,
    ];
    static LISTS: [std::sync::OnceLock<Option<RetainedStyleValueData>>; PROPERTIES.len()] =
        [const { std::sync::OnceLock::new() }; PROPERTIES.len()];
    let index = PROPERTIES
        .iter()
        .position(|&candidate| candidate == property)
        .expect("a background layer longhand has a shared initial list");
    // NB: An initial value parses the same in every context, so the list is parsed in the empty one.
    LISTS[index]
        .get_or_init(|| {
            let list = RetainedStyleValueData::from_owned(value_list(
                vec![coordinating_initial_item(&ParseContext::default(), property)?],
                1,
                true,
            ));
            // NB: The longhand's initial value where it is this list, so that the element declaring the
            //     list holds the very value its seed does.
            let initial = crate::css::style_compute::initial_value_handle(property);
            Some(match *initial == list {
                true => initial.clone(),
                false => list,
            })
        })
        .clone()
}

fn parse_mask_shorthand(context: &ParseContext, values: &[ComponentValue]) -> ParseOutcome {
    let Some(layers) = comma_separated_layers(values) else {
        return ParseOutcome::Invalid;
    };
    let properties = [
        property_id::MASK_IMAGE,
        property_id::MASK_POSITION,
        property_id::MASK_REPEAT,
        property_id::MASK_ORIGIN,
        property_id::MASK_CLIP,
        property_id::MASK_COMPOSITE,
        property_id::MASK_MODE,
    ];
    let mut coordinated: [Vec<StyleValueData>; 8] = std::array::from_fn(|_| Vec::new());
    for layer in &layers {
        let Some((mut parsed, size)) =
            parse_layer_with_optional_size(context, layer, &properties, 1, property_id::MASK_SIZE)
        else {
            return ParseOutcome::Invalid;
        };
        if parsed.iter().all(Option::is_none) && size.is_none() {
            return ParseOutcome::Invalid;
        }
        let (origin, clip) = match (parsed[3].take(), parsed[4].take()) {
            (Some(origin), Some(clip)) => (origin, clip),
            (Some(origin), None) => (origin.clone(), origin),
            (None, Some(clip)) => {
                let Some(origin) = coordinating_initial_item(context, property_id::MASK_ORIGIN) else {
                    return ParseOutcome::Invalid;
                };
                (origin, clip)
            }
            (None, None) => {
                let Some(origin) = coordinating_initial_item(context, property_id::MASK_ORIGIN) else {
                    return ParseOutcome::Invalid;
                };
                (origin.clone(), origin)
            }
        };
        let values = [
            parsed[0]
                .take()
                .or_else(|| coordinating_initial_item(context, property_id::MASK_IMAGE)),
            parsed[1]
                .take()
                .or_else(|| coordinating_initial_item(context, property_id::MASK_POSITION)),
            size.or_else(|| coordinating_initial_item(context, property_id::MASK_SIZE)),
            parsed[2]
                .take()
                .or_else(|| coordinating_initial_item(context, property_id::MASK_REPEAT)),
            Some(origin),
            Some(clip),
            parsed[5]
                .take()
                .or_else(|| coordinating_initial_item(context, property_id::MASK_COMPOSITE)),
            parsed[6]
                .take()
                .or_else(|| coordinating_initial_item(context, property_id::MASK_MODE)),
        ];
        for (index, value) in values.into_iter().enumerate() {
            let Some(value) = value else {
                return ParseOutcome::Invalid;
            };
            coordinated[index].push(value);
        }
    }
    let output_order = [
        property_id::MASK_IMAGE,
        property_id::MASK_POSITION,
        property_id::MASK_SIZE,
        property_id::MASK_REPEAT,
        property_id::MASK_ORIGIN,
        property_id::MASK_CLIP,
        property_id::MASK_COMPOSITE,
        property_id::MASK_MODE,
    ];
    let multiple = layers.len() > 1;
    let mut output: Vec<StyleValueData> = coordinated
        .into_iter()
        .map(|mut values| {
            if multiple {
                value_list(values, 1, true)
            } else {
                values.remove(0)
            }
        })
        .collect();
    // https://drafts.csswg.org/css-masking-1/#the-mask
    // The mask shorthand also resets mask-border to its initial value.
    let Some(mask_border) = shorthand_with_initial_longhands(context, property_id::MASK_BORDER) else {
        return ParseOutcome::Invalid;
    };
    let mut sub_properties = output_order.to_vec();
    sub_properties.push(property_id::MASK_BORDER);
    output.push(mask_border);
    ParseOutcome::Parsed(shared_style_value(shorthand_value(
        property_id::MASK,
        sub_properties,
        output,
    )))
}

fn coordinating_initial_item(_: &ParseContext, property: u16) -> Option<StyleValueData> {
    let initial = initial_longhand_value(property)?;
    match &*initial {
        StyleValueData::ValueList { values, .. } => values.as_slice().first()?.optional_data().cloned(),
        value => Some(value.clone()),
    }
}

fn parse_timeline_shorthand(context: &ParseContext, property: u16, values: &[ComponentValue]) -> ParseOutcome {
    let (name_property, axis_property, inset_property) = match property {
        property_id::SCROLL_TIMELINE => (
            property_id::SCROLL_TIMELINE_NAME,
            property_id::SCROLL_TIMELINE_AXIS,
            None,
        ),
        property_id::VIEW_TIMELINE => (
            property_id::VIEW_TIMELINE_NAME,
            property_id::VIEW_TIMELINE_AXIS,
            Some(property_id::VIEW_TIMELINE_INSET),
        ),
        _ => return ParseOutcome::NotHandled,
    };
    let mut names = Vec::new();
    let mut axes = Vec::new();
    let mut insets = Vec::new();
    for layer in values.split(ComponentValue::is_comma) {
        let components = owned_non_whitespace(layer);
        let Some(name) = components
            .first()
            .and_then(|value| parse_component_for_property(context, name_property, value))
        else {
            return ParseOutcome::Invalid;
        };
        names.push(name);
        if let Some(inset_property) = inset_property {
            let properties = [axis_property, inset_property];
            let mut parsed = [None, None];
            if !assign_shorthand_components(context, &components[1..], &properties, None, &mut parsed) {
                return ParseOutcome::Invalid;
            }
            let Some(axis) = parsed[0]
                .take()
                .or_else(|| coordinating_initial_item(context, axis_property))
            else {
                return ParseOutcome::Invalid;
            };
            let Some(inset) = parsed[1]
                .take()
                .or_else(|| coordinating_initial_item(context, inset_property))
            else {
                return ParseOutcome::Invalid;
            };
            axes.push(axis);
            insets.push(inset);
        } else {
            if components.len() > 2 {
                return ParseOutcome::Invalid;
            }
            let axis = if let Some(value) = components.get(1) {
                parse_component_for_property(context, axis_property, value)
            } else {
                coordinating_initial_item(context, axis_property)
            };
            let Some(axis) = axis else {
                return ParseOutcome::Invalid;
            };
            axes.push(axis);
        }
    }
    if names.is_empty() {
        return ParseOutcome::Invalid;
    }
    let mut sub_properties = vec![name_property, axis_property];
    let mut output = vec![value_list(names, 1, true), value_list(axes, 1, true)];
    if let Some(inset_property) = inset_property {
        sub_properties.push(inset_property);
        output.push(value_list(insets, 1, true));
    }
    ParseOutcome::Parsed(shared_style_value(shorthand_value(property, sub_properties, output)))
}

fn parse_animation_transition_shorthand(
    context: &ParseContext,
    property: u16,
    values: &[ComponentValue],
) -> ParseOutcome {
    let (parsed_longhands, reset_only) = match property {
        property_id::ANIMATION => (
            &[
                property_id::ANIMATION_DURATION,
                property_id::ANIMATION_TIMING_FUNCTION,
                property_id::ANIMATION_DELAY,
                property_id::ANIMATION_ITERATION_COUNT,
                property_id::ANIMATION_DIRECTION,
                property_id::ANIMATION_FILL_MODE,
                property_id::ANIMATION_PLAY_STATE,
                property_id::ANIMATION_NAME,
            ][..],
            &[
                property_id::ANIMATION_TIMELINE,
                property_id::ANIMATION_RANGE_START,
                property_id::ANIMATION_RANGE_END,
            ][..],
        ),
        property_id::TRANSITION => (
            &[
                property_id::TRANSITION_PROPERTY,
                property_id::TRANSITION_DURATION,
                property_id::TRANSITION_TIMING_FUNCTION,
                property_id::TRANSITION_DELAY,
                property_id::TRANSITION_BEHAVIOR,
            ][..],
            &[][..],
        ),
        _ => return ParseOutcome::NotHandled,
    };
    // https://drafts.csswg.org/css-values-4/#custom-idents
    // When parsing positionally-ambiguous keywords in a property value, a <custom-ident> production can only claim the
    // keyword if no other unfulfilled production can claim it.
    // NB: So the longhand whose value is a <custom-ident> is tried last: "transition: ease" sets the timing function,
    //     rather than naming a property "ease".
    let custom_ident_index = if property == property_id::ANIMATION {
        parsed_longhands.len() - 1
    } else {
        0
    };
    let parse_order = (0..parsed_longhands.len())
        .filter(|&index| index != custom_ident_index)
        .chain([custom_ident_index]);
    let layers = values.split(ComponentValue::is_comma).collect::<Vec<_>>();
    let mut coordinated = vec![Vec::with_capacity(layers.len()); parsed_longhands.len()];
    for layer in &layers {
        let mut parsed = vec![None; parsed_longhands.len()];
        for component in layer.iter().filter(|value| !value.is_whitespace()) {
            let Some((index, value)) = parse_order
                .clone()
                .filter(|&index| parsed[index].is_none())
                .find_map(|index| {
                    parse_component_for_property(context, parsed_longhands[index], component)
                        .map(|value| (index, value))
                })
            else {
                return ParseOutcome::Invalid;
            };
            parsed[index] = Some(value);
        }
        if parsed.iter().all(Option::is_none) {
            return ParseOutcome::Invalid;
        }
        for (index, &longhand) in parsed_longhands.iter().enumerate() {
            let Some(value) = parsed[index]
                .take()
                .or_else(|| coordinating_initial_item(context, longhand))
            else {
                return ParseOutcome::Invalid;
            };
            coordinated[index].push(value);
        }
    }
    if property == property_id::TRANSITION
        && layers.len() > 1
        && coordinated[0]
            .iter()
            .any(|value| matches!(value, StyleValueData::Keyword { keyword: keyword::NONE }))
    {
        return ParseOutcome::Invalid;
    }
    let mut sub_properties = parsed_longhands.to_vec();
    let mut output = coordinated
        .into_iter()
        .map(|values| RetainedStyleValueData::from_owned(value_list(values, 1, true)))
        .collect::<Vec<_>>();
    for &reset_only in reset_only {
        sub_properties.push(reset_only);
        let Some(initial) = initial_longhand_value(reset_only) else {
            return ParseOutcome::Invalid;
        };
        output.push(RetainedStyleValueData::from_arc(initial));
    }
    ParseOutcome::Parsed(shared_style_value(retained_shorthand_value(
        property,
        sub_properties,
        output,
    )))
}

pub fn unresolved_value_from_string(
    unresolved_source: &[u16],
    presence: SubstitutionFunctionsPresence,
) -> StyleValueData {
    let values = consume_a_counted_list_of_component_values(tokenize_for_parser(unresolved_source)).unwrap_or_default();
    unresolved_value(unresolved_source, &values, presence)
}

// INTEROP: Firefox and WebKit close unfinished string and URL tokens so appending another
//          declaration doesn't change their contents. Chromium and WebKit replace an escaped
//          EOF with U+FFFD, except in strings where the escape is ignored.
fn recover_unfinished_token(source: &[u16], values: &[ComponentValue]) -> Option<Vec<u16>> {
    let last = *source.last()?;
    let mut value = values.last()?;
    while let ComponentKind::Function { values, .. } | ComponentKind::SimpleBlock { values, .. } = &value.kind {
        if value.closing_source_length != 0 {
            return None;
        }
        value = values.last()?;
    }

    let backslash = u16::from(b'\\');
    let closing = match &value.kind {
        ComponentKind::Token(ParserTokenKind::String(_)) => Some(value.original_source_text.iter().next()?),
        ComponentKind::Token(ParserTokenKind::Url(_)) => Some(u16::from(b')')),
        ComponentKind::Token(ParserTokenKind::Delim(_)) => return None,
        _ if last == backslash => None,
        _ => return None,
    };
    if closing == Some(last) && value.original_source_text.len() > 1 {
        return None;
    }

    let escaped_eof = last == backslash
        && !source
            .iter()
            .rev()
            .take_while(|&&unit| unit == backslash)
            .count()
            .is_multiple_of(2);
    if !escaped_eof && closing.is_none() {
        return None;
    }
    let mut text = source.to_vec();
    if escaped_eof {
        text.pop();
        if !matches!(value.kind, ComponentKind::Token(ParserTokenKind::String(_))) {
            text.push(char::REPLACEMENT_CHARACTER as u16);
        }
    }
    text.extend(closing);
    Some(text)
}

/// An unresolved value of `values`, whose source text `unresolved_source` is, and which it tokenizes again when its
/// components are read.
pub(crate) fn unresolved_value(
    unresolved_source: &[u16],
    values: &[ComponentValue],
    presence: SubstitutionFunctionsPresence,
) -> StyleValueData {
    let source_text = trim_component_value_boundary_whitespace(unresolved_source);
    let recovered = recover_unfinished_token(source_text, values);
    let source_text = recovered.as_deref().unwrap_or(source_text);
    StyleValueData::Unresolved(crate::css::style_value::UnresolvedBox::new(
        TokenizerInput::Utf16(source_text),
        values,
        presence,
        false,
        RetainedStyleValueData::none(),
    ))
}

pub(crate) fn unresolved_value_from_component_values(
    values: Vec<ComponentValue>,
    presence: SubstitutionFunctionsPresence,
) -> StyleValueData {
    let source = crate::css::serialize::serialize_component_values_to_utf16(
        &values,
        crate::css::parser::component_value::ComponentSerializationMode::Retokenize,
    );
    unresolved_value(&source, &values, presence)
}

pub fn parse_css_value_with_source(
    context: &ParseContext,
    property_id: u16,
    values: &[ComponentValue],
    unresolved_source: &[u16],
) -> ParseOutcome {
    if values
        .iter()
        .any(|value| matches!(value.kind, ComponentKind::Token(ParserTokenKind::Semicolon)))
    {
        return ParseOutcome::Invalid;
    }

    let mut substitution_presence = SubstitutionFunctionsPresence::default();
    if collect_arbitrary_substitution_function_presence(values, &mut substitution_presence).is_err() {
        return ParseOutcome::Invalid;
    }
    parse_css_value_after_substitution_scan(context, property_id, values, unresolved_source, substitution_presence)
}

fn parse_css_value_after_substitution_scan(
    context: &ParseContext,
    property_id: u16,
    values: &[ComponentValue],
    unresolved_source: &[u16],
    substitution_presence: SubstitutionFunctionsPresence,
) -> ParseOutcome {
    // Every property accepts CSS-wide keywords. Keep the lookup for the property's own grammar.
    let mut single_keyword = single_non_whitespace_value(values)
        .and_then(ComponentValue::ident)
        .and_then(keyword_from_ascii_case_insensitive);
    if let Some(keyword) = single_keyword
        && is_css_wide_keyword(keyword)
    {
        return ParseOutcome::Parsed(shared_style_value(StyleValueData::Keyword { keyword }));
    }
    if property_id == property_id::CUSTOM || substitution_presence.has_any() {
        let declaration_values = values
            .iter()
            .position(|value| !value.is_whitespace())
            .map_or(&values[values.len()..], |position| &values[position..]);
        if !declaration_values.is_empty() && !declaration_value_is_valid(declaration_values) {
            return ParseOutcome::Invalid;
        }
        // NB: A declaration's own text tokenizes to its values. A substituted value's text is the serialization of what
        //     it substituted to, which tokenizes back to it where its comments only keep tokens apart. Values without
        //     text are written as that serialization.
        let serialization;
        let mut unresolved = if context.is_substituted_value || unresolved_source.is_empty() {
            serialization = crate::css::serialize::serialize_component_values_to_utf16(
                values,
                crate::css::parser::component_value::ComponentSerializationMode::Retokenize,
            );
            unresolved_value(&serialization, values, substitution_presence)
        } else {
            serialization = Vec::new();
            unresolved_value(unresolved_source, values, substitution_presence)
        };
        if let StyleValueData::Unresolved(unresolved_payload) = &mut unresolved {
            unresolved_payload.payload_mut().contains_attr_tainted_values = context.contains_attr_tainted_values;
            if property_id == property_id::CUSTOM && context.is_substituted_value {
                let first_non_whitespace = serialization
                    .iter()
                    .position(|unit| !matches!(*unit, 0x09 | 0x0a | 0x0c | 0x0d | 0x20))
                    .unwrap_or(serialization.len());
                *unresolved_payload =
                    unresolved_payload.with_source_text(TokenizerInput::Utf16(&serialization[first_non_whitespace..]));
            }
        }
        return ParseOutcome::Parsed(shared_style_value(unresolved));
    }
    let wrapped_values;
    let values = if let Some(function_names) = substitution_function_context_names(context) {
        single_keyword = None;
        let mut nested_values = values.to_vec();
        for function_name in function_names.into_iter().rev() {
            nested_values = vec![ComponentValue {
                kind: ComponentKind::Function {
                    name: function_name.into_boxed_slice().into(),
                    values: nested_values.into_boxed_slice().into(),
                },
                original_source_text: crate::css::css_tokenizer::ParserSource::empty(),
                opening_source_length: 0,
                closing_source_length: 0,
                start_position: Default::default(),
                end_position: Default::default(),
            }];
        }
        wrapped_values = nested_values;
        &wrapped_values
    } else {
        values
    };
    if values.iter().all(ComponentValue::is_whitespace) {
        return ParseOutcome::Invalid;
    }
    if property_is_shorthand(property_id) {
        let outcome = parse_grid_property(context, property_id, values);
        if !matches!(outcome, ParseOutcome::NotHandled) {
            return outcome;
        }
        let outcome = parse_geometry_property(context, property_id, values);
        if !matches!(outcome, ParseOutcome::NotHandled) {
            return outcome;
        }
        let outcome = parse_anchor_fit_property(context, property_id, values);
        if !matches!(outcome, ParseOutcome::NotHandled) {
            return outcome;
        }
        let outcome = parse_position_property(context, property_id, values);
        if !matches!(outcome, ParseOutcome::NotHandled) {
            return outcome;
        }
        let outcome = parse_contain_intrinsic_size_shorthand(context, property_id, values);
        if !matches!(outcome, ParseOutcome::NotHandled) {
            return outcome;
        }
        let outcome = parse_positional_value_list_shorthand(context, property_id, values);
        if !matches!(outcome, ParseOutcome::NotHandled) {
            return outcome;
        }
        let outcome = parse_gap_decorations_shorthand(context, property_id, values);
        if !matches!(outcome, ParseOutcome::NotHandled) {
            return outcome;
        }
        let outcome = parse_line_clamp_shorthand(context, property_id, values);
        if !matches!(outcome, ParseOutcome::NotHandled) {
            return outcome;
        }
        let outcome = parse_unordered_shorthand(context, property_id, values);
        if !matches!(outcome, ParseOutcome::NotHandled) {
            return outcome;
        }
        let outcome = parse_border_shorthand(context, property_id, values);
        if !matches!(outcome, ParseOutcome::NotHandled) {
            return outcome;
        }
        if property_id == property_id::FLEX {
            return parse_flex_shorthand(context, values);
        }
        if property_id == property_id::COLUMNS {
            return parse_columns_shorthand(context, values);
        }
        if matches!(
            property_id,
            property_id::PAGE_BREAK_BEFORE | property_id::PAGE_BREAK_AFTER | property_id::PAGE_BREAK_INSIDE
        ) {
            return parse_page_break_legacy_shorthand(property_id, values);
        }
        if property_id == property_id::CONTAINER {
            return parse_container_shorthand(context, values);
        }
        if property_id == property_id::POSITION_TRY {
            return parse_position_try_shorthand(context, values);
        }
        let outcome = parse_place_shorthand(context, property_id, values);
        if !matches!(outcome, ParseOutcome::NotHandled) {
            return outcome;
        }
        if property_id == property_id::LIST_STYLE {
            return parse_list_style_shorthand(context, values);
        }
        if property_id == property_id::WHITE_SPACE {
            return parse_white_space_shorthand(context, values);
        }
        let outcome = parse_common_value_shorthand(context, property_id, values);
        if !matches!(outcome, ParseOutcome::NotHandled) {
            return outcome;
        }
        if property_id == property_id::TEXT_DECORATION {
            return parse_text_decoration_shorthand(context, values);
        }
        if property_id == property_id::TEXT_EMPHASIS {
            return parse_text_emphasis_shorthand(context, values);
        }
        if let Some(shorthand) = NinePieceImageShorthand::for_property(property_id) {
            return parse_nine_piece_image_shorthand(context, &shorthand, values);
        }
        if property_id == property_id::FONT_SYNTHESIS {
            return parse_font_synthesis_shorthand(values);
        }
        if property_id == property_id::TEXT_BOX {
            return parse_text_box_shorthand(values);
        }
        if property_id == property_id::FONT_VARIANT {
            return parse_font_variant_shorthand(context, values);
        }
        if property_id == property_id::FONT {
            return parse_font_shorthand(context, values);
        }
        if property_id == property_id::BACKGROUND {
            return parse_background_shorthand(context, values);
        }
        if property_id == property_id::MASK {
            return parse_mask_shorthand(context, values);
        }
        let outcome = parse_timeline_shorthand(context, property_id, values);
        if !matches!(outcome, ParseOutcome::NotHandled) {
            return outcome;
        }
        if property_id == property_id::ANIMATION_RANGE {
            return parse_animation_range_shorthand(context, values);
        }
        let outcome = parse_animation_transition_shorthand(context, property_id, values);
        if !matches!(outcome, ParseOutcome::NotHandled) {
            return outcome;
        }
        if property_id == property_id::ALL {
            return ParseOutcome::Invalid;
        }
        return ParseOutcome::NotHandled;
    }
    // These longhands take only keywords. Use the keyword already found
    // above before trying the parsers that cover groups of properties.
    if property_id == property_id::DISPLAY {
        return parse_display_keyword(values, single_keyword);
    }
    if property_id == property_id::POSITION {
        let Some(keyword) = single_keyword else {
            return ParseOutcome::Invalid;
        };
        return if property_accepted_keywords(property_id).binary_search(&keyword).is_ok() {
            ParseOutcome::Parsed(shared_style_value(StyleValueData::Keyword { keyword }))
        } else {
            ParseOutcome::Invalid
        };
    }
    let font_outcome = parse_font_property(context, property_id, values);
    if !matches!(font_outcome, ParseOutcome::NotHandled) {
        return font_outcome;
    }
    let grid_outcome = parse_grid_property(context, property_id, values);
    if !matches!(grid_outcome, ParseOutcome::NotHandled) {
        return grid_outcome;
    }
    let gap_decorations_outcome = parse_gap_decorations_longhand(context, property_id, values);
    if !matches!(gap_decorations_outcome, ParseOutcome::NotHandled) {
        return gap_decorations_outcome;
    }
    let long_tail_outcome = parse_long_tail_property(context, property_id, values);
    if !matches!(long_tail_outcome, ParseOutcome::NotHandled) {
        return long_tail_outcome;
    }
    if matches!(
        property_id,
        property_id::CONTAIN
            | property_id::CONTAINER_TYPE
            | property_id::POSITION_VISIBILITY
            | property_id::TEXT_AUTOSPACE
            | property_id::TEXT_DECORATION_LINE
            | property_id::TOUCH_ACTION
            | property_id::WHITE_SPACE_TRIM
    ) {
        return parse_keyword_combination_property(property_id, values);
    }
    if property_id == property_id::PAINT_ORDER {
        return parse_paint_order_property(values);
    }
    if property_id == property_id::SCROLLBAR_GUTTER {
        return parse_scrollbar_gutter_property(values);
    }
    if property_id == property_id::SCROLL_SNAP_TYPE {
        return parse_scroll_snap_type_property(values);
    }
    if matches!(
        property_id,
        property_id::CONTAIN_INTRINSIC_WIDTH
            | property_id::CONTAIN_INTRINSIC_HEIGHT
            | property_id::CONTAIN_INTRINSIC_BLOCK_SIZE
            | property_id::CONTAIN_INTRINSIC_INLINE_SIZE
    ) {
        return parse_contain_intrinsic_size_property(context, property_id, values);
    }
    if property_id == property_id::ASPECT_RATIO {
        return parse_aspect_ratio_property(context, property_id, values);
    }
    if property_id == property_id::MATH_DEPTH {
        return parse_math_depth_property(context, property_id, values);
    }
    if property_id == property_id::SCROLLBAR_COLOR {
        return parse_scrollbar_color_property(context, property_id, values);
    }
    if property_id == property_id::STROKE_DASHARRAY {
        return parse_stroke_dasharray_property(context, property_id, values);
    }
    if property_id == property_id::TEXT_INDENT {
        return parse_text_indent_property(context, property_id, values);
    }
    if property_id == property_id::TEXT_EMPHASIS_POSITION {
        return parse_text_emphasis_position_property(values);
    }
    if property_id == property_id::TEXT_EMPHASIS_STYLE {
        return parse_text_emphasis_style_property(values);
    }
    if property_id == property_id::TEXT_UNDERLINE_POSITION {
        return parse_text_underline_position_property(values);
    }
    if property_id == property_id::TEXT_BOX_EDGE {
        return parse_text_box_edge_property(values);
    }
    if matches!(
        property_id,
        property_id::OVERFLOW_CLIP_MARGIN_BLOCK_END
            | property_id::OVERFLOW_CLIP_MARGIN_BLOCK_START
            | property_id::OVERFLOW_CLIP_MARGIN_BOTTOM
            | property_id::OVERFLOW_CLIP_MARGIN_INLINE_END
            | property_id::OVERFLOW_CLIP_MARGIN_INLINE_START
            | property_id::OVERFLOW_CLIP_MARGIN_LEFT
            | property_id::OVERFLOW_CLIP_MARGIN_RIGHT
            | property_id::OVERFLOW_CLIP_MARGIN_TOP
    ) {
        return parse_overflow_clip_margin_property(context, property_id, values);
    }
    if property_id == property_id::GRID_AUTO_FLOW {
        return parse_grid_auto_flow_property(values);
    }
    if matches!(
        property_id,
        property_id::ALIGN_CONTENT
            | property_id::ALIGN_ITEMS
            | property_id::ALIGN_SELF
            | property_id::JUSTIFY_CONTENT
            | property_id::JUSTIFY_ITEMS
            | property_id::JUSTIFY_SELF
    ) {
        return parse_alignment_property(property_id, values);
    }
    if matches!(property_id, property_id::FILL | property_id::STROKE) {
        return parse_paint_property(context, property_id, values);
    }
    if matches!(property_id, property_id::BACKGROUND_REPEAT | property_id::MASK_REPEAT) {
        return parse_repeat_property(values);
    }
    if matches!(property_id, property_id::BACKGROUND_SIZE | property_id::MASK_SIZE) {
        return parse_background_size_property(context, property_id, values);
    }
    if matches!(
        property_id,
        property_id::BORDER_IMAGE_SLICE | property_id::MASK_BORDER_SLICE
    ) {
        return parse_border_image_slice_property(context, property_id, values);
    }
    if matches!(property_id, property_id::BOX_SHADOW | property_id::TEXT_SHADOW) {
        return parse_shadow_property(context, property_id, values);
    }
    if property_id == property_id::POSITION_AREA {
        return parse_position_area_property(values);
    }
    if property_id == property_id::POSITION_TRY_FALLBACKS {
        return parse_position_try_fallbacks_property(context, values);
    }
    if property_id == property_id::TRANSFORM_ORIGIN {
        return parse_transform_origin_property(context, property_id, values);
    }
    if contains_tree_counting_function(values) {
        let tree_counting_outcome = parse_generic_numeric_property(context, property_id, values);
        if !matches!(tree_counting_outcome, ParseOutcome::NotHandled) {
            return tree_counting_outcome;
        }
    }
    if !(FIRST_SHORTHAND_PROPERTY_ID..=LAST_LONGHAND_PROPERTY_ID).contains(&property_id) {
        return ParseOutcome::NotHandled;
    }
    let transform_effect_outcome = parse_transform_effect_property(context, property_id, values);
    if !matches!(transform_effect_outcome, ParseOutcome::NotHandled) {
        return transform_effect_outcome;
    }
    let image_outcome = parse_image_property(context, property_id, values);
    if !matches!(image_outcome, ParseOutcome::NotHandled) {
        return image_outcome;
    }
    let position_outcome = parse_position_property(context, property_id, values);
    if !matches!(position_outcome, ParseOutcome::NotHandled) {
        return position_outcome;
    }
    let geometry_outcome = parse_geometry_property(context, property_id, values);
    if !matches!(geometry_outcome, ParseOutcome::NotHandled) {
        return geometry_outcome;
    }
    let anchor_fit_outcome = parse_anchor_fit_property(context, property_id, values);
    if !matches!(anchor_fit_outcome, ParseOutcome::NotHandled) {
        return anchor_fit_outcome;
    }
    let color_outcome = parse_color_property(context, property_id, values);
    if !matches!(color_outcome, ParseOutcome::NotHandled) {
        return color_outcome;
    }
    let special_text_outcome = parse_special_text_property(context, property_id, values);
    if !matches!(special_text_outcome, ParseOutcome::NotHandled) {
        return special_text_outcome;
    }
    let coordinating_list_outcome = parse_coordinating_value_list(context, property_id, values);
    if !matches!(coordinating_list_outcome, ParseOutcome::NotHandled) {
        return coordinating_list_outcome;
    }
    let space_separated_list_outcome = parse_generic_space_separated_value_list(context, property_id, values);
    if !matches!(space_separated_list_outcome, ParseOutcome::NotHandled) {
        return space_separated_list_outcome;
    }
    let keyword_outcome = parse_generic_property_keyword(property_id, values, single_keyword);
    if !matches!(keyword_outcome, ParseOutcome::NotHandled) {
        return keyword_outcome;
    }
    let text_outcome = parse_generic_text_property(context, property_id, values);
    if !matches!(text_outcome, ParseOutcome::NotHandled) {
        return text_outcome;
    }
    match parse_generic_numeric_property(context, property_id, values) {
        ParseOutcome::NotHandled => ParseOutcome::Invalid,
        outcome => outcome,
    }
}

pub(crate) fn parse_css_value_with_utf16_source(
    context: &ParseContext,
    property_id: u16,
    values: &[ComponentValue],
    source: &[u16],
) -> ParseOutcome {
    if values
        .iter()
        .any(|value| matches!(value.kind, ComponentKind::Token(ParserTokenKind::Semicolon)))
    {
        return ParseOutcome::Invalid;
    }
    let mut substitution_presence = SubstitutionFunctionsPresence::default();
    if collect_arbitrary_substitution_function_presence(values, &mut substitution_presence).is_err() {
        return ParseOutcome::Invalid;
    }
    parse_css_value_after_substitution_scan(context, property_id, values, source, substitution_presence)
}

/// Parse a property value using the grammars which have been ported to Rust.
pub fn parse_css_value(context: &ParseContext, property_id: u16, values: &[ComponentValue]) -> ParseOutcome {
    if values
        .iter()
        .any(|value| matches!(value.kind, ComponentKind::Token(ParserTokenKind::Semicolon)))
    {
        return ParseOutcome::Invalid;
    }
    let mut substitution_presence = SubstitutionFunctionsPresence::default();
    if collect_arbitrary_substitution_function_presence(values, &mut substitution_presence).is_err() {
        return ParseOutcome::Invalid;
    }
    // NB: Only an unresolved value reads the source text, thus a value that cannot be one does not make it.
    if property_id != property_id::CUSTOM && !substitution_presence.has_any() {
        return parse_css_value_after_substitution_scan(context, property_id, values, &[], substitution_presence);
    }
    let source = values
        .iter()
        .flat_map(|value| value.original_source_text.iter())
        .collect::<Vec<_>>();
    parse_css_value_after_substitution_scan(context, property_id, values, &source, substitution_presence)
}

pub use libweb_css_syntax::component_value::component_values_from_source;

/// The result category returned through the value-parser FFI.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FfiParseStatus {
    Parsed,
    Invalid,
    NotHandled,
}

#[derive(Clone, Copy)]
pub(crate) enum FontDescriptorKind {
    FamilyName,
    SourceList,
    UnicodeRangeList,
}

// INTEROP: As in Chromium and WebKit, keep the text between the first and last
//          non-whitespace tokens so setProperty() discards boundary comments only.
fn declaration_value_source(tokens: &[ParserToken], replacements: &SourceReplacements) -> Vec<u16> {
    let mut significant = tokens
        .iter()
        .filter(|token| !matches!(token.kind, ParserTokenKind::Whitespace));
    let Some(first) = significant.next() else {
        return Vec::new();
    };
    let last = significant.next_back().unwrap_or(first);
    let Some(ParserSource::Shared { storage, mut range }) = ParserSource::covering(&first.source, &last.source) else {
        unreachable!("tokens from one input share their source");
    };

    let source = storage.as_input();
    // NB: Preserve the newline required to serialize a U+005C delimiter.
    if matches!(last.kind, ParserTokenKind::Delim(0x5c)) && range.end < source.len() {
        range.end += 1;
    }
    replacements.original_text(source, range.clone()).unwrap_or_else(|| {
        let mut text = Vec::with_capacity(range.len());
        source.slice(range).append_to(&mut text);
        text
    })
}

/// Parses `source` as a value of the property `property_id`.
pub fn parse_css_value_from_source(
    context: &ParseContext,
    property_id: u16,
    source: TokenizerInput<'_>,
) -> ParseOutcome {
    if property_id != property_id::CUSTOM {
        let Ok(values) = component_values_from_source(source) else {
            return ParseOutcome::NotHandled;
        };
        if !contains_arbitrary_substitution_function(&values) {
            return parse_css_value_after_substitution_scan(context, property_id, &values, &[], Default::default());
        }
    }

    // NB: Only custom properties and values with substitutions keep their text.
    let Some((values, text)) = declaration_value_with_source(source) else {
        return ParseOutcome::NotHandled;
    };
    parse_css_value_with_utf16_source(context, property_id, &values, &text)
}

/// The component values and the original source from the first through the last non-whitespace token.
pub(super) fn declaration_value_with_source(source: TokenizerInput<'_>) -> Option<(Vec<ComponentValue>, Vec<u16>)> {
    let mut replacements = SourceReplacements::default();
    let source = replacements.preprocess(source);
    let tokens = tokenize_preprocessed_for_parser(&source);
    let text = declaration_value_source(&tokens, &replacements);
    Some((consume_a_list_of_component_values(tokens).ok()?, text))
}

/// Parses an attribute value as a value of the property `property_id`, as C++'s parse_css_value() does with the parsing
/// params of a document, which is in quirks mode or not, for an SVG presentation attribute or not.
pub fn parse_attribute_as_css_value(
    in_quirks_mode: bool,
    is_svg_presentation_attribute: bool,
    property_id: u16,
    source: &[u16],
) -> Option<StyleValueArc> {
    parse_standalone_property_value(
        in_quirks_mode,
        is_svg_presentation_attribute,
        property_id,
        FfiUtf16View::default(),
        TokenizerInput::Utf16(source),
    )
}

/// A single property outside any rule. Relative URLs stay relative here. The
/// declaration's resource context resolves them when computing its style.
pub(crate) fn parse_standalone_property_value(
    in_quirks_mode: bool,
    is_svg_presentation_attribute: bool,
    property_id: u16,
    property_name: FfiUtf16View<'_>,
    source: TokenizerInput<'_>,
) -> Option<StyleValueArc> {
    if source.is_empty() {
        return None;
    }
    let value_contexts = [FfiValueParsingContext {
        kind: FfiValueParsingContextKind::Property,
        value: property_id,
        secondary_value: 0,
        name: property_name,
    }];
    let random_function_index = RandomFunctionIndex::new(0);
    let context = ParseContext {
        in_quirks_mode,
        is_svg_presentation_attribute,
        value_contexts: ak::Span::new(&value_contexts),
        random_function_index: Some(&random_function_index),
        ..ParseContext::default()
    };
    match parse_css_value_from_source(&context, property_id, source) {
        ParseOutcome::Parsed(value) => Some(value),
        ParseOutcome::Invalid | ParseOutcome::NotHandled => None,
    }
}

/// Parses an attribute value as one value of the primitive CSS value type `value_type`, in a document that is in quirks
/// mode or not.
pub fn parse_attribute_as_css_type(in_quirks_mode: bool, value_type: u8, source: &[u16]) -> Option<StyleValueArc> {
    if source.is_empty() {
        return None;
    }
    let random_function_index = RandomFunctionIndex::new(0);
    let context = ParseContext {
        in_quirks_mode,
        random_function_index: Some(&random_function_index),
        ..ParseContext::default()
    };
    // NB: This is the range of a single precision float.
    parse_entire_css_primitive_from_source(
        &context,
        value_type,
        TokenizerInput::Utf16(source),
        f64::from(f32::MIN),
        f64::from(f32::MAX),
    )
}

/// Parses an attribute value as one value of the first of the primitive CSS value types `value_types` that it is a value
/// of, as an SVG presentation attribute is parsed.
pub fn parse_svg_presentation_attribute_as_css_type(value_types: &[u8], source: &[u16]) -> Option<StyleValueArc> {
    if source.is_empty() {
        return None;
    }
    let values = component_values_from_source(TokenizerInput::Utf16(source)).ok()?;
    value_types.iter().find_map(|&value_type| {
        let random_function_index = RandomFunctionIndex::new(0);
        let context = ParseContext {
            is_svg_presentation_attribute: true,
            random_function_index: Some(&random_function_index),
            ..ParseContext::default()
        };
        // NB: This is the range of a single precision float.
        parse_entire_css_primitive_values(&context, value_type, &values, f64::from(f32::MIN), f64::from(f32::MAX))
    })
}

/// Tries the Rust value parser and returns a strong StyleValueData reference
/// on success. A null return is disambiguated by `out_status`.
///
/// # Safety
/// The pointers `context` holds must remain readable for their accompanying lengths during this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_parse_css_value(
    context: Option<&ParseContext>,
    property_id: u16,
    source: FfiUtf16View,
    out_status: Option<&mut FfiParseStatus>,
) -> *const c_void {
    let Some(out_status) = out_status else {
        return std::ptr::null();
    };
    let (Some(context), Some(source)) = (context, source.units()) else {
        *out_status = FfiParseStatus::NotHandled;
        return std::ptr::null();
    };
    let (status, value) = match parse_css_value_from_source(context, property_id, source) {
        ParseOutcome::Parsed(value) => (FfiParseStatus::Parsed, StyleValueArc::into_raw(value).cast()),
        ParseOutcome::Invalid => (FfiParseStatus::Invalid, std::ptr::null()),
        ParseOutcome::NotHandled => (FfiParseStatus::NotHandled, std::ptr::null()),
    };
    *out_status = status;
    value
}

/// A pixel length or a percentage of a margin of an IntersectionObserver, as its [[rootMargin]] and [[scrollMargin]]
/// slots hold them.
#[derive(Clone, Copy, Default)]
#[repr(C)]
pub struct IntersectionObserverMargin {
    pub value: f64,
    pub is_percentage: bool,
}

// https://w3c.github.io/IntersectionObserver/#parse-a-margin
pub fn parse_an_intersection_observer_margin(
    margin_string: &ak::Utf16String,
) -> Option<[IntersectionObserverMargin; 4]> {
    // 1. Parse a list of component values marginString, storing the result as tokens.
    let tokens = component_values_from_source(margin_string.as_units()).ok()?;

    // 2. Remove all whitespace tokens from tokens.
    let tokens = tokens.iter().filter(|token| !token.is_whitespace()).collect::<Vec<_>>();

    // 3. If the length of tokens is greater than 4, return failure.
    if tokens.len() > 4 {
        return None;
    }

    // 4. If there are zero elements in tokens, set tokens to ["0px"].
    // 5. Replace each token in tokens:
    let mut margins = tokens
        .into_iter()
        .map(|token| match &token.kind {
            // If token is an absolute length dimension token, replace it with a an equivalent pixel length.
            ComponentKind::Token(ParserTokenKind::Dimension { value, unit, .. }) => {
                let unit = unit_index(unit, &LENGTH_UNIT_NAMES)?;
                let px = crate::css::style_compute::absolute_length_to_px(*value, unit)?;
                // NB: A length in another unit is rounded to CSS pixels, as CSS::Length::absolute_length_to_px() does.
                let value = if unit == px_length_unit() {
                    px
                } else {
                    CssPixels::nearest_value_for(px).to_double()
                };
                Some(IntersectionObserverMargin {
                    value,
                    is_percentage: false,
                })
            }
            // If token is a <percentage> token, replace it with an equivalent percentage.
            ComponentKind::Token(ParserTokenKind::Percentage { value, .. }) => Some(IntersectionObserverMargin {
                value: *value,
                is_percentage: true,
            }),
            // Otherwise, return failure.
            _ => None,
        })
        .collect::<Option<Vec<_>>>()?;
    if margins.is_empty() {
        margins.push(IntersectionObserverMargin::default());
    }

    // 6. If there is one element in tokens, append three duplicates of that element to tokens. Otherwise, if there are
    //    two elements are tokens, append a duplicate of each element to tokens. Otherwise, if there are three elements
    //    in tokens, append a duplicate of the second element to tokens.
    // 7. Return tokens.
    Some(match margins[..] {
        [all] => [all; 4],
        [vertical, horizontal] => [vertical, horizontal, vertical, horizontal],
        [top, horizontal, bottom] => [top, horizontal, bottom, horizontal],
        [top, right, bottom, left] => [top, right, bottom, left],
        _ => unreachable!("a margin has one to four elements"),
    })
}

/// The margins serialized space-separated, where pixel lengths serialize as the numeric value followed by "px", and
/// percentages serialize as the numeric value followed by "%".
pub fn serialize_intersection_observer_margins(margins: &[IntersectionObserverMargin; 4]) -> ak::Utf16String {
    let mut sink = crate::css::serialize::TextSink::new();
    for (index, margin) in margins.iter().enumerate() {
        if index != 0 {
            sink.push_ascii(" ");
        }
        crate::css::serialize::serialize_a_number(
            &mut sink,
            margin.value,
            crate::css::serialize::SerializationMode::Normal,
        );
        sink.push_ascii(if margin.is_percentage { "%" } else { "px" });
    }
    sink.into_utf16_string()
}

fn parse_css_primitive_values(
    context: &ParseContext,
    value_type: u8,
    values: &[ComponentValue],
    range_min: f64,
    range_max: f64,
) -> Option<(StyleValueData, usize)> {
    let mut stream = TokenStream::new(values);
    let range = NumericRange::new(range_min, range_max);
    let property = context
        .value_contexts
        .as_slice()
        .iter()
        .find(|value_context| {
            value_context.kind == FfiValueParsingContextKind::Property && value_context.value != property_id::CUSTOM
        })
        .map_or(property_id::WIDTH, |value_context| value_context.value);
    let parsed = match value_type {
        VALUE_TYPE_ANGLE => parse_angle_from_stream(context, property, &mut stream, range),
        VALUE_TYPE_INTEGER => parse_integer_from_stream(context, property, &mut stream, range),
        VALUE_TYPE_LENGTH => parse_length_from_stream(context, property, &mut stream, range),
        VALUE_TYPE_LENGTH_PERCENTAGE => {
            parse_length_percentage_from_stream(context, property, &mut stream, range, range)
        }
        VALUE_TYPE_NUMBER => parse_number_from_stream(context, property, &mut stream, range),
        VALUE_TYPE_PERCENTAGE => {
            stream.discard_whitespace();
            let value = stream.next_token();
            let parsed = if let Some((name, arguments)) = value.function()
                && math_function_from_name(name).is_some()
            {
                parse_calculated_numeric_value_with_ranges(
                    context,
                    property,
                    VALUE_TYPE_PERCENTAGE,
                    None,
                    range,
                    name,
                    arguments,
                )
            } else {
                parse_percentage_value(value, range)
            }?;
            stream.discard_a_token();
            Some(parsed)
        }
        VALUE_TYPE_RESOLUTION => parse_resolution_from_stream(context, property, &mut stream, range),
        VALUE_TYPE_COLOR => crate::css::parser::color_parser::parse_color_value(context, property, &mut stream, false),
        VALUE_TYPE_STRING => {
            stream.discard_whitespace();
            let parsed = parse_string_value(context, stream.next_token())?;
            stream.discard_a_token();
            Some(parsed)
        }
        VALUE_TYPE_URL => {
            stream.discard_whitespace();
            let parsed = parse_url_value(context, stream.next_token())?;
            stream.discard_a_token();
            Some(parsed)
        }
        VALUE_TYPE_RATIO => {
            stream.discard_whitespace();
            let first = stream.consume_a_token();
            stream.discard_whitespace();
            let parsed = if stream.next_token().is_delim(b'/') {
                let slash = stream.consume_a_token();
                stream.discard_whitespace();
                let second = stream.consume_a_token();
                parse_ratio_value_with_context(context, property, &[first, slash, second])
            } else {
                parse_ratio_value_with_context(context, property, &[first])
            }?;
            Some(parsed)
        }
        VALUE_TYPE_FLEX | VALUE_TYPE_FREQUENCY | VALUE_TYPE_TIME => {
            stream.discard_whitespace();
            let value = stream.next_token();
            let parsed = if let Some((name, arguments)) = value.function()
                && math_function_from_name(name).is_some()
            {
                parse_calculated_numeric_value_with_ranges(context, property, value_type, None, range, name, arguments)
            } else {
                match value_type {
                    VALUE_TYPE_FLEX => parse_flex_value(value, range),
                    VALUE_TYPE_FREQUENCY => parse_frequency_value(value, range),
                    VALUE_TYPE_TIME => parse_time_value(value, range),
                    _ => unreachable!(),
                }
            }?;
            stream.discard_a_token();
            Some(parsed)
        }
        _ => None,
    }?;
    Some((parsed, stream.current_index()))
}

/// Parses all of `source`, but for whitespace around it, as one value of the primitive CSS value type `value_type`.
pub fn parse_entire_css_primitive_from_source(
    context: &ParseContext,
    value_type: u8,
    source: TokenizerInput<'_>,
    range_min: f64,
    range_max: f64,
) -> Option<StyleValueArc> {
    let values = component_values_from_source(source).ok()?;
    parse_entire_css_primitive_values(context, value_type, &values, range_min, range_max)
}

/// Parses all of `values`, but for whitespace around it, as one value of the primitive CSS value type `value_type`.
fn parse_entire_css_primitive_values(
    context: &ParseContext,
    value_type: u8,
    values: &[ComponentValue],
    range_min: f64,
    range_max: f64,
) -> Option<StyleValueArc> {
    let (parsed, consumed) = parse_css_primitive_values(context, value_type, values, range_min, range_max)?;
    values[consumed..]
        .iter()
        .all(ComponentValue::is_whitespace)
        .then(|| StyleValueArc::new(parsed))
}

pub fn is_valid_animation_name(source: TokenizerInput<'_>) -> bool {
    is_valid_custom_ident_matching(
        |expected| {
            source.len() == expected.len()
                && expected.iter().enumerate().all(|(index, &expected)| {
                    u8::try_from(source.code_unit_at(index))
                        .is_ok_and(|code_unit| code_unit.eq_ignore_ascii_case(&expected))
                })
        },
        &["none"],
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::property_metadata::{FIRST_LONGHAND_PROPERTY_ID, property_initial_value, property_name};

    fn utf16(source: &str) -> Vec<u16> {
        source.encode_utf16().collect()
    }

    fn retained_utf16(source: TokenizerInput<'_>) -> Vec<u16> {
        let mut units = Vec::with_capacity(source.len());
        source.append_to(&mut units);
        units
    }

    fn context() -> ParseContext<'static> {
        ParseContext::default()
    }

    fn parse(property: u16, source: &str) -> ParseOutcome {
        let source = utf16(source);
        let values = consume_a_list_of_component_values(tokenize_for_parser(&source)).unwrap();
        parse_css_value(&context(), property, &values)
    }

    fn parse_with_context(context: &ParseContext, property: u16, source: &str) -> ParseOutcome {
        let source = utf16(source);
        let values = consume_a_list_of_component_values(tokenize_for_parser(&source)).unwrap();
        parse_css_value(context, property, &values)
    }

    #[test]
    fn quirk_inherit_is_only_a_ua_color_value() {
        let mut ua = context();
        ua.is_ua_style_sheet = true;
        assert_eq!(
            parsed_keyword(parse_with_context(&ua, property_id::COLOR, " -LIBWEB-QUIRK-INHERIT ")),
            keyword::_LIBWEB_QUIRK_INHERIT
        );
        for property in [
            property_id::COLOR,
            property_id::BACKGROUND_COLOR,
            property_id::BORDER_TOP_COLOR,
        ] {
            assert!(matches!(
                parse(property, "-libweb-quirk-inherit"),
                ParseOutcome::Invalid
            ));
        }
        for (property, value) in [
            (property_id::COLOR, "-libweb-quirk-inherit red"),
            (property_id::BACKGROUND_COLOR, "-libweb-quirk-inherit"),
            (property_id::BORDER_COLOR, "-libweb-quirk-inherit"),
        ] {
            assert!(matches!(
                parse_with_context(&ua, property, value),
                ParseOutcome::Invalid
            ));
        }
    }

    #[test]
    fn parses_a_serialized_substituted_value() {
        let mut parse_context = context();
        parse_context.is_substituted_value = true;
        assert!(matches!(
            parse_with_context(&parse_context, property_id::COLOR, "rgb(1 2 3)"),
            ParseOutcome::Parsed(_)
        ));
        assert!(matches!(
            parse_with_context(&parse_context, property_id::COLOR, "rgb(1 2 3) trailing"),
            ParseOutcome::Invalid
        ));
    }

    fn component(source: &str) -> ComponentValue {
        let source = utf16(source);
        let mut values = consume_a_list_of_component_values(tokenize_for_parser(&source)).unwrap();
        assert_eq!(values.len(), 1);
        values.remove(0)
    }

    fn parsed_keyword(outcome: ParseOutcome) -> u16 {
        let ParseOutcome::Parsed(value) = outcome else {
            panic!("value should parse");
        };
        let StyleValueData::Keyword { keyword } = &*value else {
            panic!("value should be a keyword");
        };
        *keyword
    }

    #[test]
    fn unknown_properties_fall_back_to_cpp() {
        let values = consume_a_list_of_component_values(tokenize_for_parser(b"0.5")).unwrap();
        assert!(matches!(
            parse_css_value(&context(), property_id::ALL, &values),
            ParseOutcome::Invalid
        ));
        assert!(matches!(
            parse_css_value(&context(), u16::MAX, &values),
            ParseOutcome::NotHandled
        ));
    }

    #[test]
    fn parses_positional_shorthands() {
        for (property, source, expected_values) in [
            (property_id::PADDING, "1px 2px 3px", 4),
            (property_id::GAP, "normal 2%", 2),
            (property_id::OVERFLOW, "hidden auto", 2),
            (property_id::BORDER_COLOR, "red green", 4),
            (property_id::MARGIN_INLINE, "auto 1px", 2),
        ] {
            let ParseOutcome::Parsed(value) = parse(property, source) else {
                panic!("shorthand should parse: {source}");
            };
            let StyleValueData::Shorthand(shorthand_payload) = &*value else {
                panic!("value should be a shorthand: {source}");
            };
            let ShorthandPayload {
                shorthand_property,
                sub_properties,
                values,
            } = &**shorthand_payload;
            assert_eq!(*shorthand_property, property);
            assert_eq!(sub_properties.as_slice(), longhands_for_shorthand(property));
            assert_eq!(values.as_slice().len(), expected_values);
        }
    }

    #[test]
    fn parses_unordered_shorthands_and_fills_initial_values() {
        for (property, source) in [
            (property_id::BORDER_TOP, "thick dotted red"),
            (property_id::BORDER_INLINE_START, "blue"),
            (property_id::FLEX_FLOW, "wrap column"),
            (property_id::OUTLINE, "2px red"),
            (property_id::COLUMN_RULE, "1px solid red"),
            (property_id::COLUMN_RULE, "dotted"),
        ] {
            let ParseOutcome::Parsed(value) = parse(property, source) else {
                panic!("shorthand should parse: {source}");
            };
            let StyleValueData::Shorthand(shorthand_payload) = &*value else {
                panic!("value should be a shorthand: {source}");
            };
            let ShorthandPayload {
                sub_properties, values, ..
            } = &**shorthand_payload;
            if property == property_id::FLEX_FLOW {
                assert_eq!(sub_properties.as_slice(), longhands_for_shorthand(property));
            }
            assert_eq!(values.as_slice().len(), longhands_for_shorthand(property).len());
        }
        for (property, source) in [
            (property_id::BORDER_TOP, "red blue"),
            (property_id::FLEX_FLOW, "wrap nowrap"),
            (property_id::OUTLINE, "initial solid"),
            (property_id::COLUMN_RULE, "solid dashed"),
            (property_id::COLUMN_RULE, "inherit solid"),
        ] {
            assert!(matches!(parse(property, source), ParseOutcome::Invalid), "{source}");
        }
    }

    #[test]
    fn parses_line_clamp_shorthands() {
        for source in [
            "none",
            "1",
            "auto",
            "\"continued\"",
            "2 no-ellipsis",
            "auto 3",
            "4 -webkit-legacy",
            "\"continued\" 5 -webkit-legacy",
        ] {
            assert!(
                matches!(parse(property_id::LINE_CLAMP, source), ParseOutcome::Parsed(_)),
                "{source}"
            );
        }
        for source in [
            "",
            "0",
            "-1",
            "none 1",
            "1 none",
            "1 auto no-ellipsis",
            "-webkit-legacy",
        ] {
            assert!(
                matches!(parse(property_id::LINE_CLAMP, source), ParseOutcome::Invalid),
                "{source}"
            );
        }
        for source in ["none", "1", "6"] {
            assert!(
                matches!(parse(property_id::_WEBKIT_LINE_CLAMP, source), ParseOutcome::Parsed(_)),
                "{source}"
            );
        }
        for source in ["auto", "0", "-1", "1 no-ellipsis", "1 -webkit-legacy"] {
            assert!(
                matches!(parse(property_id::_WEBKIT_LINE_CLAMP, source), ParseOutcome::Invalid),
                "{source}"
            );
        }
    }

    #[test]
    fn parses_composite_border_flex_and_columns_shorthands() {
        for (property, source, expected_properties) in [
            (property_id::BORDER, "solid red", 4),
            (property_id::BORDER_BLOCK, "2px dashed", 3),
            (property_id::FLEX, "2 3 10%", 3),
            (property_id::FLEX, "none", 3),
            (property_id::COLUMNS, "20em 3 / 40em", 3),
            (property_id::COLUMNS, "auto", 3),
            (property_id::PAGE_BREAK_BEFORE, "always", 1),
            (property_id::PAGE_BREAK_AFTER, "left", 1),
            (property_id::PAGE_BREAK_INSIDE, "avoid", 1),
        ] {
            let ParseOutcome::Parsed(value) = parse(property, source) else {
                panic!("shorthand should parse: {source}");
            };
            let StyleValueData::Shorthand(shorthand_payload) = &*value else {
                panic!("value should be a shorthand: {source}");
            };
            let ShorthandPayload {
                sub_properties, values, ..
            } = &**shorthand_payload;
            assert_eq!(sub_properties.as_slice().len(), expected_properties);
            assert_eq!(values.as_slice().len(), expected_properties);
        }
        for (property, source) in [
            (property_id::BORDER, "solid dashed"),
            (property_id::FLEX, "none 1"),
            (property_id::COLUMNS, "/ auto"),
            (property_id::COLUMNS, "1 / bogus"),
            (property_id::COLUMNS, "10px 20px"),
            (property_id::PAGE_BREAK_BEFORE, "page"),
            (property_id::PAGE_BREAK_BEFORE, "column"),
            (property_id::PAGE_BREAK_INSIDE, "always"),
            (property_id::PAGE_BREAK_BEFORE, "auto auto"),
            (property_id::COLUMNS, "initial initial"),
        ] {
            assert!(matches!(parse(property, source), ParseOutcome::Invalid), "{source}");
        }
    }

    #[test]
    fn parses_grouping_shorthands() {
        for (property, source) in [
            (property_id::CONTAINER, "main / inline-size"),
            (property_id::PLACE_CONTENT, "space-between center"),
            (property_id::PLACE_ITEMS, "center"),
            (property_id::PLACE_SELF, "start end"),
            (property_id::LIST_STYLE, "inside square"),
            (property_id::LIST_STYLE, "none none"),
            (property_id::TEXT_WRAP, "balance"),
            (property_id::WHITE_SPACE, "pre-wrap"),
            (property_id::WHITE_SPACE, "preserve nowrap discard-after"),
            (property_id::WHITE_SPACE, "discard-inner preserve"),
        ] {
            assert!(matches!(parse(property, source), ParseOutcome::Parsed(_)), "{source}");
        }
        for (property, source) in [
            (property_id::CONTAINER, "main /"),
            (property_id::PLACE_ITEMS, "normal normal normal"),
            (property_id::LIST_STYLE, "none none none"),
            (property_id::WHITE_SPACE, "wrap nowrap"),
        ] {
            assert!(matches!(parse(property, source), ParseOutcome::Invalid), "{source}");
        }
    }

    #[test]
    fn parses_decoration_clip_and_timeline_shorthands() {
        for (property, source) in [
            (property_id::OVERFLOW_CLIP_MARGIN, "content-box 2px"),
            (property_id::TEXT_DECORATION, "underline overline wavy red 2px"),
            (property_id::SCROLL_TIMELINE, "--main inline, none"),
            (property_id::VIEW_TIMELINE, "--main 10% 20% inline, none"),
        ] {
            assert!(matches!(parse(property, source), ParseOutcome::Parsed(_)), "{source}");
        }
        for (property, source) in [
            (property_id::OVERFLOW_CLIP_MARGIN, "1px 2px"),
            (property_id::TEXT_DECORATION, "solid dashed"),
            (property_id::SCROLL_TIMELINE, "--main inline block"),
            (property_id::VIEW_TIMELINE, "--main, "),
        ] {
            assert!(matches!(parse(property, source), ParseOutcome::Invalid), "{source}");
        }
    }

    #[test]
    fn parses_border_image_shorthand() {
        for source in [
            "none",
            "url(border.png) 30 fill / 10px / 2 round",
            "10% / / 1 repeat",
            "stretch 20%",
            "round fill 10 / 2",
            "10 / 2 round",
        ] {
            let ParseOutcome::Parsed(value) = parse(property_id::BORDER_IMAGE, source) else {
                panic!("shorthand should parse: {source}");
            };
            let StyleValueData::Shorthand(shorthand_payload) = &*value else {
                panic!("value should be a shorthand: {source}");
            };
            let ShorthandPayload { values, .. } = &**shorthand_payload;
            assert_eq!(values.as_slice().len(), 5);
        }
        for source in [
            "10 /",
            "10 / /",
            "10 / 2 /",
            "round round round",
            "10 round / 2",
            "10 / 2 round / 3",
        ] {
            assert!(
                matches!(parse(property_id::BORDER_IMAGE, source), ParseOutcome::Invalid),
                "{source}"
            );
        }
        for source in ["luminance 10 / 2", "10 / 2 luminance"] {
            assert!(
                matches!(parse(property_id::MASK_BORDER, source), ParseOutcome::Parsed(_)),
                "{source}"
            );
        }
        assert!(matches!(
            parse(property_id::MASK_BORDER, "10 luminance / 2"),
            ParseOutcome::Invalid
        ));
        assert!(matches!(
            parse(property_id::BORDER_IMAGE, "1 / none / 1px"),
            ParseOutcome::Invalid
        ));
    }

    #[test]
    fn parses_font_shorthands() {
        for (property, source, expected_values) in [
            (property_id::FONT_VARIANT, "normal", 7),
            (property_id::FONT_VARIANT, "none", 7),
            (property_id::FONT_VARIANT, "small-caps oldstyle-nums ruby emoji", 7),
            (property_id::FONT, "16px serif", 13),
            (
                property_id::FONT,
                "italic small-caps 700 condensed 12px/1.5 'Example', serif",
                13,
            ),
            (property_id::FONT, "normal normal 10pt sans-serif", 13),
            (property_id::FONT, "oblique 45deg 24px Arial", 13),
            (property_id::FONT, "16px initial simple", 13),
        ] {
            let ParseOutcome::Parsed(value) = parse(property, source) else {
                panic!("shorthand should parse: {source}");
            };
            let StyleValueData::Shorthand(shorthand_payload) = &*value else {
                panic!("value should be a shorthand: {source}");
            };
            let ShorthandPayload { values, .. } = &**shorthand_payload;
            assert_eq!(values.as_slice().len(), expected_values);
        }
        for (property, source) in [
            (property_id::FONT_VARIANT, "small-caps all-small-caps"),
            (property_id::FONT_VARIANT, "normal small-caps"),
            (property_id::FONT, "italic 16px"),
            (property_id::FONT, "16px initial"),
            (property_id::FONT, "normal normal normal normal normal 16px serif"),
        ] {
            assert!(matches!(parse(property, source), ParseOutcome::Invalid), "{source}");
        }
    }

    #[test]
    fn parses_background_and_mask_shorthands() {
        for (property, source, expected_values) in [
            (property_id::BACKGROUND, "red", 8),
            (
                property_id::BACKGROUND,
                "url(a.png) left top / cover no-repeat fixed padding-box content-box",
                8,
            ),
            (
                property_id::BACKGROUND,
                "none, linear-gradient(red, blue) center / 20px 30px",
                8,
            ),
            (property_id::MASK, "none", 9),
            (
                property_id::MASK,
                "url(mask.png) center / contain no-repeat border-box no-clip add luminance",
                9,
            ),
            (property_id::MASK, "none, linear-gradient(black, transparent)", 9),
        ] {
            let ParseOutcome::Parsed(value) = parse(property, source) else {
                panic!("shorthand should parse: {source}");
            };
            let StyleValueData::Shorthand(shorthand_payload) = &*value else {
                panic!("value should be a shorthand: {source}");
            };
            let ShorthandPayload { values, .. } = &**shorthand_payload;
            assert_eq!(values.as_slice().len(), expected_values);
        }
        for (property, source) in [
            (property_id::BACKGROUND, "red, none"),
            (property_id::BACKGROUND, "center /"),
            (property_id::MASK, "center /"),
            (property_id::MASK, "none,"),
        ] {
            assert!(matches!(parse(property, source), ParseOutcome::Invalid), "{source}");
        }
    }

    #[test]
    fn parses_animation_and_transition_shorthands() {
        for (property, source) in [
            (
                property_id::ANIMATION,
                "slide 2s ease-in 1s infinite alternate both paused",
            ),
            (property_id::ANIMATION, "none, fade 200ms"),
            (property_id::TRANSITION, "opacity 1s ease 200ms allow-discrete"),
            (property_id::TRANSITION, "color 1s, opacity 2s linear"),
        ] {
            assert!(matches!(parse(property, source), ParseOutcome::Parsed(_)), "{source}");
        }
        for (property, source) in [
            (property_id::ANIMATION, "1s 2s 3s"),
            (property_id::TRANSITION, "none 1s, opacity 2s"),
            (property_id::TRANSITION, "opacity ease linear"),
        ] {
            assert!(matches!(parse(property, source), ParseOutcome::Invalid), "{source}");
        }
    }

    #[test]
    fn parses_keywords_accepted_by_generic_properties() {
        assert_eq!(parsed_keyword(parse(property_id::APPEARANCE, "none")), keyword::NONE);
        assert_eq!(parsed_keyword(parse(property_id::WIDTH, "auto")), keyword::AUTO);
        assert_eq!(parsed_keyword(parse(property_id::OVERFLOW_X, "overlay")), keyword::AUTO);
    }

    #[test]
    fn rejects_unknown_identifiers_for_keyword_only_properties() {
        assert!(matches!(parse(property_id::APPEARANCE, "bogus"), ParseOutcome::Invalid));
    }

    #[test]
    fn parses_mixed_and_special_grammars() {
        assert!(matches!(
            parse(property_id::ALIGN_ITEMS, "normal"),
            ParseOutcome::Parsed(_)
        ));
        assert!(matches!(
            parse(property_id::FONT_FAMILY, "\"Ladybird Sans\""),
            ParseOutcome::Parsed(_)
        ));
    }

    #[test]
    fn parses_color_properties() {
        for (property, source) in [
            (property_id::COLOR, "red"),
            (property_id::BACKGROUND_COLOR, "rgb(1 2 3 / 50%)"),
            (property_id::BORDER_TOP_COLOR, "color(display-p3 1 0 0)"),
            (property_id::TEXT_DECORATION_COLOR, "color-mix(in oklch, red, blue)"),
        ] {
            assert!(matches!(parse(property, source), ParseOutcome::Parsed(_)), "{source}");
        }

        let mut quirks_context = context();
        quirks_context.in_quirks_mode = true;
        assert!(matches!(
            parse_with_context(&quirks_context, property_id::BACKGROUND_COLOR, "123"),
            ParseOutcome::Parsed(_)
        ));
        assert!(matches!(
            parse(property_id::BACKGROUND_COLOR, "123"),
            ParseOutcome::Invalid
        ));
    }

    #[test]
    fn parses_counter_quote_and_color_scheme_values() {
        for (property, source) in [
            (property_id::COUNTER_INCREMENT, "chapter 2 section"),
            (property_id::COUNTER_RESET, "reversed(chapter) 5 section"),
            (property_id::COUNTER_SET, "none"),
            (property_id::LIST_STYLE_TYPE, "upper-roman"),
            (property_id::LIST_STYLE_TYPE, "symbols(cyclic \"a\" \"b\")"),
            (property_id::QUOTES, "\"«\" \"»\" \"‹\" \"›\""),
            (property_id::COLOR_SCHEME, "only light dark custom"),
        ] {
            assert!(matches!(parse(property, source), ParseOutcome::Parsed(_)), "{source}");
        }

        assert!(matches!(
            parse(property_id::QUOTES, "\"unpaired\""),
            ParseOutcome::Invalid
        ));
        assert!(matches!(
            parse(property_id::COLOR_SCHEME, "light only dark"),
            ParseOutcome::Invalid
        ));
        assert!(matches!(
            parse(property_id::COUNTER_INCREMENT, "chapter calc(sibling-count())"),
            ParseOutcome::Parsed(_)
        ));
        assert!(matches!(
            parse(property_id::COLOR_SCHEME, "var(--scheme)"),
            ParseOutcome::Parsed(value) if matches!(&*value, StyleValueData::Unresolved(unresolved) if unresolved.presence().var)
        ));
    }

    #[test]
    fn parses_content_counters_and_cursors() {
        for (property, source) in [
            (
                property_id::CONTENT,
                "\"Chapter \" counter(chapter) / \"Chapter number\"",
            ),
            (property_id::CONTENT, "open-quote url(marker.svg) close-quote"),
            (property_id::CONTENT, "counters(section, \".\", upper-roman)"),
            (property_id::CONTENT, "\"\" \"\" \"\""),
            (property_id::CURSOR, "url(cursor.svg) 4 5, pointer"),
            (property_id::CURSOR, "crosshair"),
        ] {
            assert!(matches!(parse(property, source), ParseOutcome::Parsed(_)), "{source}");
        }

        assert!(matches!(
            parse(property_id::CONTENT, "normal \"suffix\""),
            ParseOutcome::Invalid
        ));
        assert!(matches!(
            parse(property_id::CURSOR, "url(cursor.svg), unknown-cursor"),
            ParseOutcome::Invalid
        ));
    }

    #[test]
    fn parses_timeline_functions_and_insets() {
        for (property, source) in [
            (
                property_id::ANIMATION_TIMELINE,
                "scroll(), view(inline 1px auto), --named",
            ),
            (property_id::ANIMATION_TIMELINE, "scroll(root x), view(auto auto)"),
            (property_id::VIEW_TIMELINE_INSET, "1px, auto 2%, calc(1px + 1%)"),
        ] {
            assert!(matches!(parse(property, source), ParseOutcome::Parsed(_)), "{source}");
        }
        for (property, source) in [
            (property_id::ANIMATION_TIMELINE, "scroll(root self)"),
            (property_id::ANIMATION_TIMELINE, "scroll(nearest root)"),
            (property_id::ANIMATION_TIMELINE, "view(inline block)"),
            (property_id::ANIMATION_TIMELINE, "view(auto auto 1px)"),
            (property_id::VIEW_TIMELINE_INSET, "auto auto auto"),
        ] {
            assert!(matches!(parse(property, source), ParseOutcome::Invalid), "{source}");
        }
    }

    #[test]
    fn parses_string_and_identifier_leaves() {
        assert!(matches!(
            &*match parse(property_id::LIST_STYLE_TYPE, "\"stars\"") {
                ParseOutcome::Parsed(value) => value,
                _ => panic!("string should parse"),
            },
            StyleValueData::String { .. }
        ));
        assert!(matches!(
            &*match parse(property_id::VIEW_TRANSITION_NAME, "card") {
                ParseOutcome::Parsed(value) => value,
                _ => panic!("custom-ident should parse"),
            },
            StyleValueData::CustomIdent { .. }
        ));
        assert!(matches!(
            parse(property_id::VIEW_TRANSITION_NAME, "auto"),
            ParseOutcome::Invalid
        ));
        assert!(!is_valid_custom_ident(
            &"inherit".encode_utf16().collect::<Vec<_>>(),
            &[]
        ));
        assert!(!is_valid_custom_ident(
            &"DeFaUlT".encode_utf16().collect::<Vec<_>>(),
            &[]
        ));
    }

    #[test]
    fn parses_comma_separated_leaf_lists() {
        for (property, source) in [
            (property_id::ANIMATION_NAME, "fade, \"123fade\""),
            (property_id::SCROLL_TIMELINE_NAME, "--main, none"),
            (property_id::ANIMATION_DIRECTION, "normal, reverse"),
        ] {
            let ParseOutcome::Parsed(value) = parse(property, source) else {
                panic!("coordinating list should parse: {source}");
            };
            let StyleValueData::ValueList { values, separator, .. } = &*value else {
                panic!("coordinating values should use a list");
            };
            assert_eq!(values.as_slice().len(), 2);
            assert_eq!(*separator, 1);
        }
        assert!(matches!(
            parse(property_id::ANIMATION_NAME, "fade,"),
            ParseOutcome::Invalid
        ));
        assert!(matches!(
            parse(property_id::SCROLL_TIMELINE_NAME, "ordinary-name"),
            ParseOutcome::Invalid
        ));
        assert!(matches!(
            parse(property_id::TRANSITION_DURATION, "10s + 20s"),
            ParseOutcome::Invalid
        ));
    }

    #[test]
    fn parses_url_tokens_functions_and_modifiers() {
        let ParseOutcome::Parsed(value) = parse(property_id::CLIP_PATH, "url(images/mask.svg#shape)") else {
            panic!("URL token should parse");
        };
        assert!(
            matches!(&*value, StyleValueData::Url(url) if url.url_type == 0 && url.url.ascii_bytes() == b"images/mask.svg#shape")
        );

        let value = component(
            "src(\"font.woff2\" referrer-policy(no-referrer) integrity(\"sha256-value\") cross-origin(anonymous))",
        );
        let StyleValueData::Url(url_payload) = parse_url_value(&context(), &value).expect("src() should parse") else {
            panic!("src() should produce a URL");
        };
        let UrlPayload {
            url,
            url_type,
            modifiers,
        } = &*url_payload;
        assert_eq!(url.ascii_bytes(), b"font.woff2");
        assert_eq!(*url_type, 1);
        assert_eq!(
            modifiers
                .as_slice()
                .iter()
                .map(RetainedRequestUrlModifier::modifier_type)
                .collect::<Vec<_>>(),
            [0, 1, 2]
        );

        let duplicate = component("url(\"a\" integrity(\"one\") integrity(\"two\"))");
        assert!(parse_url_value(&context(), &duplicate).is_none());
        assert!(matches!(
            parse(property_id::MASK_IMAGE, "url(mask.png)"),
            ParseOutcome::Parsed(_)
        ));
    }

    #[test]
    fn parses_special_identifier_lists() {
        for (property, source, expected_length, expected_separator) in [
            (property_id::ANCHOR_NAME, "--main, --fallback", 2, 1),
            (property_id::ANCHOR_SCOPE, "--main", 1, 1),
            (property_id::TIMELINE_SCOPE, "--scroll, --view", 2, 1),
            (property_id::CONTAINER_NAME, "card inline-card", 2, 0),
            (property_id::TRANSITION_PROPERTY, "opacity, transform", 2, 1),
            (property_id::WILL_CHANGE, "scroll-position, opacity", 2, 1),
        ] {
            let ParseOutcome::Parsed(value) = parse(property, source) else {
                panic!("identifier list should parse: {source}");
            };
            let StyleValueData::ValueList { values, separator, .. } = &*value else {
                panic!("multiple identifiers should produce a list: {source}");
            };
            assert_eq!(values.as_slice().len(), expected_length);
            assert_eq!(*separator, expected_separator);
        }

        assert!(matches!(
            parse(property_id::ANCHOR_SCOPE, "all"),
            ParseOutcome::Parsed(_)
        ));
        assert!(matches!(
            parse(property_id::POSITION_ANCHOR, "--main"),
            ParseOutcome::Parsed(_)
        ));
        assert!(matches!(
            parse(property_id::CONTAINER_NAME, "single"),
            ParseOutcome::Parsed(_)
        ));
        assert!(matches!(
            parse(property_id::WILL_CHANGE, "auto"),
            ParseOutcome::Parsed(_)
        ));

        for (property, source) in [
            (property_id::ANCHOR_NAME, "ordinary"),
            (property_id::CONTAINER_NAME, "card and"),
            (property_id::TRANSITION_PROPERTY, "opacity,"),
            (property_id::WILL_CHANGE, "all"),
        ] {
            assert!(matches!(parse(property, source), ParseOutcome::Invalid), "{source}");
        }
        assert!(matches!(
            parse(property_id::ANCHOR_NAME, "var(--anchor)"),
            ParseOutcome::Parsed(value) if matches!(&*value, StyleValueData::Unresolved(unresolved) if unresolved.presence().var)
        ));
    }

    #[test]
    fn parses_special_keyword_combinations() {
        for (property, source) in [
            (property_id::CONTAIN, "paint inline-size layout"),
            (property_id::CONTAINER_TYPE, "scroll-state size"),
            (property_id::POSITION_VISIBILITY, "no-overflow anchors-valid"),
            (property_id::TEXT_DECORATION_LINE, "overline underline"),
            (property_id::TOUCH_ACTION, "pinch-zoom pan-y pan-left"),
            (property_id::WHITE_SPACE_TRIM, "discard-inner discard-before"),
            (property_id::PAINT_ORDER, "markers stroke fill"),
            (property_id::SCROLLBAR_GUTTER, "both-edges stable"),
        ] {
            assert!(matches!(parse(property, source), ParseOutcome::Parsed(_)), "{source}");
        }
        for (property, source) in [
            (property_id::CONTAIN, "size inline-size"),
            (property_id::CONTAINER_TYPE, "normal size"),
            (property_id::POSITION_VISIBILITY, "anchors-valid anchors-valid"),
            (property_id::TEXT_DECORATION_LINE, "spelling-error underline"),
            (property_id::TOUCH_ACTION, "pan-left pan-right"),
            (property_id::WHITE_SPACE_TRIM, "none discard-inner"),
            (property_id::PAINT_ORDER, "fill fill"),
            (property_id::SCROLLBAR_GUTTER, "both-edges"),
        ] {
            assert!(matches!(parse(property, source), ParseOutcome::Invalid), "{source}");
        }
    }

    #[test]
    fn parses_special_numeric_longhands() {
        for (property, source) in [
            (property_id::ASPECT_RATIO, "auto 16 / 9"),
            (property_id::MATH_DEPTH, "add(2)"),
            (property_id::SCROLLBAR_COLOR, "red blue"),
            (property_id::STROKE_DASHARRAY, "1 2px, 3%"),
            (property_id::TEXT_INDENT, "hanging 2em each-line"),
            (property_id::TEXT_UNDERLINE_POSITION, "under right"),
            (property_id::OVERFLOW_CLIP_MARGIN_TOP, "content-box 2px"),
        ] {
            assert!(matches!(parse(property, source), ParseOutcome::Parsed(_)), "{source}");
        }
        let random_function_index = RandomFunctionIndex::default();
        let mut random_context = context();
        let value_context = FfiValueParsingContext {
            kind: FfiValueParsingContextKind::Property,
            value: property_id::MATH_DEPTH,
            secondary_value: 0,
            name: FfiUtf16View::default(),
        };
        random_context.value_contexts = ak::Span::new(std::slice::from_ref(&value_context));
        random_context.random_function_index = Some(&random_function_index);
        assert!(matches!(
            parse_with_context(
                &random_context,
                property_id::MATH_DEPTH,
                "random(fixed calc(2 / 4), 0, 10)"
            ),
            ParseOutcome::Parsed(_)
        ));
        for (property, source) in [
            (property_id::ASPECT_RATIO, "auto auto"),
            (property_id::MATH_DEPTH, "add(1 2)"),
            (property_id::SCROLLBAR_COLOR, "red"),
            (property_id::STROKE_DASHARRAY, "-1"),
            (property_id::TEXT_INDENT, "hanging"),
            (property_id::TEXT_UNDERLINE_POSITION, "left right"),
            (property_id::OVERFLOW_CLIP_MARGIN_TOP, "margin-box"),
        ] {
            assert!(matches!(parse(property, source), ParseOutcome::Invalid), "{source}");
        }
    }

    #[test]
    fn parses_alignment_grid_and_paint_longhands() {
        for (property, source) in [
            (property_id::ALIGN_ITEMS, "normal"),
            (property_id::ALIGN_SELF, "auto"),
            (property_id::JUSTIFY_ITEMS, "legacy"),
            (property_id::JUSTIFY_ITEMS, "right legacy"),
            (property_id::ALIGN_ITEMS, "last baseline"),
            (property_id::ALIGN_SELF, "safe normal"),
            (property_id::JUSTIFY_SELF, "unsafe normal"),
            (property_id::ALIGN_CONTENT, "last baseline"),
            (property_id::JUSTIFY_CONTENT, "safe flex-end"),
            (property_id::JUSTIFY_SELF, "baseline"),
            (property_id::GRID_AUTO_FLOW, "dense column"),
            (property_id::POSITION, "sticky"),
            (property_id::FILL, "red"),
            (property_id::STROKE, "url(#paint) none"),
        ] {
            assert!(matches!(parse(property, source), ParseOutcome::Parsed(_)), "{source}");
        }
        for (property, source) in [
            (property_id::ALIGN_ITEMS, "safe"),
            (property_id::ALIGN_ITEMS, "legacy right"),
            (property_id::ALIGN_ITEMS, "safe normal"),
            (property_id::JUSTIFY_CONTENT, "baseline"),
            (property_id::GRID_AUTO_FLOW, "row column"),
            (property_id::POSITION, "bogus"),
            (property_id::FILL, "url(#paint) red blue"),
            (property_id::POSITION_TRY_FALLBACKS, "flip-inline --bar flip-block"),
            (property_id::BORDER_IMAGE_SLICE, "1% fill 2%"),
        ] {
            assert!(matches!(parse(property, source), ParseOutcome::Invalid), "{source}");
        }

        let ParseOutcome::Parsed(value) = parse(property_id::FILL, "url(#paint)") else {
            panic!("URL paint should parse");
        };
        let StyleValueData::ValueList { values, .. } = value.as_ref() else {
            panic!("URL paint should be a value list");
        };
        assert_eq!(values.as_slice().len(), 2);
        assert!(matches!(values.as_slice()[1].data(), StyleValueData::EmptyOptional));
    }

    #[test]
    fn parses_font_language_override_strings() {
        for source in ["normal", "\"ENG\"", "\"ENG \""] {
            assert!(matches!(
                parse(property_id::FONT_LANGUAGE_OVERRIDE, source),
                ParseOutcome::Parsed(_)
            ));
        }
        for source in ["\"\"", "\"     \"", "\"abcde\"", "\"é\""] {
            assert!(matches!(
                parse(property_id::FONT_LANGUAGE_OVERRIDE, source),
                ParseOutcome::Invalid
            ));
        }
    }

    #[test]
    fn parses_single_keyword_display_values() {
        let ParseOutcome::Parsed(value) = parse(property_id::DISPLAY, "none") else {
            panic!("display keyword should parse");
        };
        assert!(matches!(&*value, StyleValueData::Display { raw } if *raw == FfiDisplay::none().encoded()));
        assert!(matches!(parse(property_id::DISPLAY, "bogus"), ParseOutcome::Invalid));
        assert!(matches!(
            parse(property_id::DISPLAY, "inline flow"),
            ParseOutcome::Parsed(_)
        ));
    }

    #[test]
    fn keeps_only_keywords_that_are_the_whole_property_value() {
        for text in [r" I\6E line ", " /*a*/INLINE", "inline /*b*/ flow"] {
            let ParseOutcome::Parsed(value) = parse(property_id::DISPLAY, text) else {
                panic!("expected inline for {text}");
            };
            assert!(matches!(&*value, StyleValueData::Display { raw } if *raw == FfiDisplay::inline().encoded()));
        }
        for text in [
            "block block",
            "none flow",
            "flow-root none",
            "inline bogus",
            "inline var",
            "inline 1",
            "sibling-index()",
        ] {
            assert!(matches!(parse(property_id::DISPLAY, text), ParseOutcome::Invalid));
        }
        assert_eq!(
            parsed_keyword(parse(property_id::POSITION, " /*a*/ fIxEd ")),
            keyword::FIXED
        );
        assert!(matches!(
            parse(property_id::POSITION, "sticky fixed"),
            ParseOutcome::Invalid
        ));
        assert_eq!(
            parsed_keyword(parse(property_id::DISPLAY, " reVert-Layer ")),
            keyword::REVERT_LAYER
        );
    }

    #[test]
    fn parses_numeric_property_leaves() {
        assert!(matches!(
            &*match parse(property_id::Z_INDEX, "42") {
                ParseOutcome::Parsed(value) => value,
                _ => panic!("integer should parse"),
            },
            StyleValueData::Integer { value: 42 }
        ));
        assert!(matches!(parse(property_id::Z_INDEX, "42.0"), ParseOutcome::Invalid));

        assert!(matches!(
            &*match parse(property_id::FONT_WEIGHT, "450") {
                ParseOutcome::Parsed(value) => value,
                _ => panic!("number should parse"),
            },
            StyleValueData::Number { value } if *value == 450.0
        ));
        assert!(matches!(
            &*match parse(property_id::WIDTH, "12PX") {
                ParseOutcome::Parsed(value) => value,
                _ => panic!("length should parse"),
            },
            StyleValueData::Length { value, unit } if *value == 12.0 && *unit == px_length_unit()
        ));
        assert!(matches!(
            &*match parse(property_id::WIDTH, "25%") {
                ParseOutcome::Parsed(value) => value,
                _ => panic!("percentage should parse"),
            },
            StyleValueData::Percentage { value } if *value == 25.0
        ));
        assert!(matches!(parse(property_id::WIDTH, "-1px"), ParseOutcome::Invalid));
    }

    #[test]
    fn tries_every_numeric_type_accepted_by_a_property() {
        assert!(matches!(
            &*match parse(property_id::STROKE_DASHOFFSET, "0px") {
                ParseOutcome::Parsed(value) => value,
                _ => panic!("stroke-dashoffset length should parse"),
            },
            StyleValueData::Length { value: 0.0, .. }
        ));
        assert!(matches!(
            &*match parse(property_id::STROKE_WIDTH, "1") {
                ParseOutcome::Parsed(value) => value,
                _ => panic!("stroke-width number should parse"),
            },
            StyleValueData::Number { value: 1.0 }
        ));
        assert!(matches!(parse(property_id::OPACITY, "0.5"), ParseOutcome::Parsed(_)));
        assert!(matches!(parse(property_id::Z_INDEX, "3"), ParseOutcome::Parsed(_)));
        assert!(matches!(
            &*match parse(property_id::LINE_HEIGHT, "1.2") {
                ParseOutcome::Parsed(value) => value,
                _ => panic!("line-height number should parse"),
            },
            StyleValueData::Number { value: 1.2 }
        ));
    }

    #[test]
    fn parses_background_repeat_size_and_border_slices() {
        for (property, source) in [
            (property_id::BACKGROUND_REPEAT, "repeat-x, space round"),
            (property_id::MASK_REPEAT, "no-repeat repeat"),
            (property_id::BACKGROUND_SIZE, "cover, 10px auto"),
            (property_id::MASK_SIZE, "25%"),
            (property_id::BORDER_IMAGE_SLICE, "fill 10% 20 30% 40"),
        ] {
            assert!(matches!(parse(property, source), ParseOutcome::Parsed(_)), "{source}");
        }
        for (property, source) in [
            (property_id::BACKGROUND_REPEAT, "repeat-x round"),
            (property_id::MASK_SIZE, "cover auto"),
            (property_id::BORDER_IMAGE_SLICE, "fill fill 10"),
        ] {
            assert!(matches!(parse(property, source), ParseOutcome::Invalid), "{source}");
        }
    }

    #[test]
    fn parses_shadow_longhands() {
        for (property, source) in [
            (property_id::BOX_SHADOW, "none"),
            (property_id::BOX_SHADOW, "inset red 1px 2px 3px -4px, 0 0 blue"),
            (property_id::TEXT_SHADOW, "1px 2px, rgb(1 2 3) 0 0 4px"),
        ] {
            assert!(matches!(parse(property, source), ParseOutcome::Parsed(_)), "{source}");
        }
        for (property, source) in [
            (property_id::BOX_SHADOW, "1px"),
            (property_id::BOX_SHADOW, "1px 2px -3px"),
            (property_id::TEXT_SHADOW, "inset 1px 2px"),
            (property_id::TEXT_SHADOW, "1px 2px 3px 4px"),
        ] {
            assert!(matches!(parse(property, source), ParseOutcome::Invalid), "{source}");
        }
    }

    #[test]
    fn parses_remaining_special_position_longhands() {
        for (property, source) in [
            (property_id::D, "none"),
            (property_id::D, "path('M 0 0 L 1 1')"),
            (property_id::POSITION_AREA, "left span-all"),
            (property_id::POSITION_AREA, "bottom right"),
            (
                property_id::POSITION_TRY_FALLBACKS,
                "--wide flip-block flip-inline, top",
            ),
            (property_id::TRANSFORM_ORIGIN, "top"),
            (property_id::TRANSFORM_ORIGIN, "right 25% calc(1px + 2px)"),
        ] {
            assert!(matches!(parse(property, source), ParseOutcome::Parsed(_)), "{source}");
        }
        for (property, source) in [
            (property_id::D, "circle()"),
            (property_id::POSITION_AREA, "left right"),
            (property_id::POSITION_TRY_FALLBACKS, "--wide --narrow"),
            (property_id::TRANSFORM_ORIGIN, "10px left"),
            (property_id::TRANSFORM_ORIGIN, "left right"),
            (property_id::TRANSFORM_ORIGIN, "left top 10%"),
        ] {
            assert!(matches!(parse(property, source), ParseOutcome::Invalid), "{source}");
        }
    }

    #[test]
    fn every_longhand_initial_value_is_parsed_authoritatively() {
        for property in FIRST_LONGHAND_PROPERTY_ID..=LAST_LONGHAND_PROPERTY_ID {
            let initial_value = property_initial_value(property);
            assert!(
                matches!(parse(property, initial_value), ParseOutcome::Parsed(_)),
                "Rust parser did not handle the C++ initial value for {}: {initial_value}",
                property_name(property)
            );
        }
    }

    #[test]
    fn parses_space_separated_generic_property_values() {
        let ParseOutcome::Parsed(value) = parse(property_id::BORDER_SPACING, "1px 2px") else {
            panic!("border-spacing should parse");
        };
        assert!(
            matches!(&*value, StyleValueData::ValueList { values, separator: 0, .. } if values.as_slice().len() == 2)
        );
        assert!(matches!(
            parse(property_id::BORDER_SPACING, "1px 2px 3px"),
            ParseOutcome::Invalid
        ));
    }

    #[test]
    fn wraps_opacity_values() {
        for (source, is_percentage) in [("0.25", false), ("25%", true)] {
            let ParseOutcome::Parsed(value) = parse(property_id::OPACITY, source) else {
                panic!("opacity should parse");
            };
            let StyleValueData::OpacityValue { value } = &*value else {
                panic!("opacity should use its specialized wrapper");
            };
            assert_eq!(matches!(value.data(), StyleValueData::Percentage { .. }), is_percentage);
        }
    }

    #[test]
    fn mirrors_unitless_length_contexts() {
        assert!(matches!(parse(property_id::MARGIN_TOP, "12"), ParseOutcome::Invalid));

        let mut quirks_context = context();
        quirks_context.in_quirks_mode = true;
        let ParseOutcome::Parsed(value) = parse_with_context(&quirks_context, property_id::MARGIN_TOP, "12.1") else {
            panic!("quirky length should parse");
        };
        assert!(matches!(
            &*value,
            StyleValueData::Length { value, unit }
                if *value == CssPixels::nearest_value_for(12.1).to_double() && *unit == px_length_unit()
        ));

        let mut svg_context = context();
        svg_context.is_svg_presentation_attribute = true;
        assert!(
            parse_length_value(
                &svg_context,
                property_id::WIDTH,
                &component("3"),
                NumericRange::INFINITE,
            )
            .is_some()
        );
        assert!(parse_angle_value(&svg_context, &component("3"), NumericRange::INFINITE).is_some());
        assert!(parse_angle_value(&context(), &component("0"), NumericRange::INFINITE).is_none());
    }

    #[test]
    fn parses_dimension_units_and_checks_canonical_ranges() {
        let exact = |value| NumericRange { min: value, max: value };
        assert!(parse_angle_value(&context(), &component("0.5turn"), exact(180.0)).is_some());
        assert!(parse_flex_value(&component("2fr"), exact(2.0)).is_some());
        assert!(parse_frequency_value(&component("0.5kHz"), exact(500.0)).is_some());
        assert!(parse_time_value(&component("1000ms"), exact(1.0)).is_some());
        assert!(parse_resolution_value(&component("96dpi"), NumericRange { min: 0.99, max: 1.01 },).is_some());
        assert!(parse_resolution_value(&component("-1dppx"), NumericRange::INFINITE).is_none());
    }

    #[test]
    fn parses_ratio_leaves() {
        let values = consume_a_list_of_component_values(tokenize_for_parser(b"16 / 9"))
            .unwrap()
            .into_iter()
            .filter(|value| !value.is_whitespace())
            .collect::<Vec<_>>();
        let references = values.iter().collect::<Vec<_>>();
        let StyleValueData::Ratio(ratio_payload) = parse_ratio_value(&references).unwrap() else {
            panic!("ratio should use its specialized wrapper");
        };
        let RatioPayload { numerator, denominator } = &*ratio_payload;
        assert!(matches!(numerator.data(), StyleValueData::Number { value } if *value == 16.0));
        assert!(matches!(denominator.data(), StyleValueData::Number { value } if *value == 9.0));
        assert!(parse_ratio_value(&[&component("-1")]).is_none());
    }

    #[test]
    fn parses_calculations_and_random() {
        for source in ["calc(1 / 2)", "progress(1, 0, 2)"] {
            let ParseOutcome::Parsed(value) = parse(property_id::OPACITY, source) else {
                panic!("math function should parse: {source}");
            };
            assert!(matches!(&*value, StyleValueData::OpacityValue { .. }));
        }
        let random_function_index = RandomFunctionIndex::default();
        let mut random_context = context();
        let property_context = FfiValueParsingContext {
            kind: FfiValueParsingContextKind::Property,
            value: property_id::OPACITY,
            secondary_value: 0,
            name: FfiUtf16View::default(),
        };
        random_context.value_contexts = ak::Span::new(std::slice::from_ref(&property_context));
        random_context.random_function_index = Some(&random_function_index);
        let ParseOutcome::Parsed(value) = parse_with_context(&random_context, property_id::OPACITY, "random(0, 1)")
        else {
            panic!("random should parse with property parser state");
        };
        assert!(matches!(&*value, StyleValueData::OpacityValue { .. }));
        assert_eq!(random_function_index.get(), 1);

        assert!(matches!(
            parse_with_context(&random_context, property_id::OPACITY, "random(0, random(0, 1))"),
            ParseOutcome::Parsed(_)
        ));
        assert_eq!(random_function_index.get(), 3);
    }

    #[test]
    fn parses_non_math_functions_inside_calculations() {
        for (property, source) in [
            (property_id::TOP, "calc(anchor(top) + 1px)"),
            (property_id::OPACITY, "calc(sibling-count() / 10)"),
            (
                property_id::ANIMATION_ITERATION_COUNT,
                "calc(sibling-index() + sign(1em - 1px))",
            ),
            (property_id::FILTER, "brightness(sibling-count())"),
            (property_id::GRID_ROW_START, "span sibling-count()"),
            (property_id::FONT_VARIATION_SETTINGS, "\"wght\" sibling-index()"),
            (property_id::FONT_STYLE, "oblique calc(5deg * sibling-index())"),
            (property_id::TRANSFORM, "matrix(sibling-index(), 2, 3, 4, 5, 6)"),
            (
                property_id::TRANSITION_TIMING_FUNCTION,
                "steps(sibling-index(), jump-none)",
            ),
            (
                property_id::ANIMATION_TIMING_FUNCTION,
                "cubic-bezier(0, sibling-index(), 1, sign(2em - 20px))",
            ),
        ] {
            assert!(matches!(parse(property, source), ParseOutcome::Parsed(_)), "{source}");
        }
        assert!(matches!(
            parse(property_id::WIDTH, "calc(anchor-size(width) + 1px)"),
            ParseOutcome::Parsed(_)
        ));
    }

    #[test]
    fn rejects_random_in_canvas_colors() {
        let random_function_index = RandomFunctionIndex::default();
        let value_contexts = [
            FfiValueParsingContext {
                kind: FfiValueParsingContextKind::Special,
                value: 0,
                secondary_value: 0,
                name: FfiUtf16View::default(),
            },
            FfiValueParsingContext {
                kind: FfiValueParsingContextKind::Property,
                value: property_id::COLOR,
                secondary_value: 0,
                name: FfiUtf16View::default(),
            },
        ];
        let mut canvas_context = context();
        canvas_context.value_contexts = ak::Span::new(&value_contexts);
        canvas_context.random_function_index = Some(&random_function_index);

        assert!(matches!(
            parse_with_context(
                &canvas_context,
                property_id::COLOR,
                "rgb(random(30, 10) random(60, 10) random(90, 10))"
            ),
            ParseOutcome::Invalid
        ));
        assert_eq!(random_function_index.get(), 0);
    }

    #[test]
    fn parses_substitution_functions_as_unresolved_values() {
        for (property, source, expected_attr, expected_var) in [
            (property_id::OPACITY, "var(--opacity)", false, true),
            (
                property_id::FONT_SIZE,
                "attr(data-size type(<percentage>))",
                true,
                false,
            ),
            (property_id::BACKGROUND_IMAGE, "image(attr(data-foo))", true, false),
        ] {
            let ParseOutcome::Parsed(value) = parse(property, source) else {
                panic!("substitution function should parse: {source}");
            };
            let StyleValueData::Unresolved(unresolved_payload) = &*value else {
                panic!("substitution function should produce an unresolved value: {source}");
            };
            let unresolved_payload: &crate::css::style_value::UnresolvedPayload = unresolved_payload;
            let source_text = unresolved_payload.source_text();
            let presence_attr = &unresolved_payload.presence().attr;
            let presence_var = &unresolved_payload.presence().var;
            assert_eq!(retained_utf16(source_text), utf16(source));
            assert_eq!(*presence_attr, expected_attr);
            assert_eq!(*presence_var, expected_var);
        }
        assert!(matches!(
            parse(property_id::Z_INDEX, "sibling-index()"),
            ParseOutcome::Parsed(_)
        ));
        assert!(matches!(
            parse(property_id::FILTER, "blur(random(10px, 20px))"),
            ParseOutcome::Invalid
        ));
        for source in ["var()", "attr()", "env()", "inherit()", "if()", "--mix(, value)"] {
            assert!(matches!(parse(property_id::WIDTH, source), ParseOutcome::Invalid));
        }

        let source = utf16("  attr(    foo    )  ");
        let values = consume_a_list_of_component_values(tokenize_for_parser(&source)).unwrap();
        let ParseOutcome::Parsed(value) =
            parse_css_value_with_utf16_source(&context(), property_id::CONTENT, &values, &source)
        else {
            panic!("attr() should parse");
        };
        let StyleValueData::Unresolved(unresolved_payload) = &*value else {
            panic!("attr() should remain unresolved");
        };
        let unresolved_payload: &crate::css::style_value::UnresolvedPayload = unresolved_payload;
        let source_text = unresolved_payload.source_text();
        assert_eq!(retained_utf16(source_text), utf16("attr(    foo    )"));
    }

    #[test]
    fn parses_custom_properties_as_unresolved_values() {
        let source = utf16(" 10\\70 x ");
        let values = consume_a_list_of_component_values(tokenize_for_parser(&source)).unwrap();
        let ParseOutcome::Parsed(value) =
            parse_css_value_with_source(&context(), property_id::CUSTOM, &values, &source)
        else {
            panic!("custom property should parse");
        };
        let StyleValueData::Unresolved(unresolved_payload) = &*value else {
            panic!("custom property should produce an unresolved value");
        };
        let source_text = unresolved_payload.source_text();
        assert_eq!(retained_utf16(source_text), utf16("10\\70 x"));
        // NB: The value's source text is its declaration's, without the whitespace around it.
        assert!(crate::css::style_value::components_equal(
            &unresolved_payload.components(),
            crate::css::parser::component_value::trim_whitespace(&values)
        ));

        let source = utf16("a/* comment */");
        let values = consume_a_list_of_component_values(tokenize_for_parser(&source)).unwrap();
        let ParseOutcome::Parsed(value) =
            parse_css_value_with_source(&context(), property_id::CUSTOM, &values, &source)
        else {
            panic!("custom property should parse");
        };
        let StyleValueData::Unresolved(unresolved_payload) = &*value else {
            panic!("custom property should produce an unresolved value");
        };
        assert!(crate::css::style_value::components_equal(
            &unresolved_payload.components(),
            &values
        ));
        assert!(matches!(
            parse(property_id::CUSTOM, "inherit"),
            ParseOutcome::Parsed(value) if matches!(&*value, StyleValueData::Keyword { keyword: keyword::INHERIT })
        ));
        assert!(matches!(
            parse(property_id::CUSTOM, "value; trailing"),
            ParseOutcome::Invalid
        ));
    }

    #[test]
    fn restores_substitution_function_wrappers_from_context() {
        assert!(matches!(
            parse(property_id::TRANSFORM, "translateX(calc(-100px * -1))"),
            ParseOutcome::Parsed(_)
        ));
        for (property, function_names, source) in [
            (property_id::COLOR, vec![b"rgb".as_slice()], "1, 2, 3"),
            (
                property_id::TRANSFORM,
                vec![b"translateX".as_slice(), b"calc".as_slice()],
                "-100px * -1",
            ),
        ] {
            let mut function_contexts = vec![FfiValueParsingContext {
                kind: FfiValueParsingContextKind::Property,
                value: property,
                secondary_value: 0,
                name: FfiUtf16View::default(),
            }];
            function_contexts.extend(function_names.iter().map(|function_name| FfiValueParsingContext {
                kind: FfiValueParsingContextKind::Function,
                value: 0,
                secondary_value: 0,
                name: FfiUtf16View::from_latin1(function_name),
            }));
            let mut parse_context = context();
            parse_context.value_contexts = ak::Span::new(&function_contexts);
            assert!(
                matches!(
                    parse_with_context(&parse_context, property, source),
                    ParseOutcome::Parsed(_)
                ),
                "failed to restore {function_names:?} around {source}"
            );
        }
    }

    #[test]
    fn parses_css_wide_keywords_as_whole_values() {
        for (source, expected_keyword) in [
            ("initial", keyword::INITIAL),
            (" InHeRiT ", keyword::INHERIT),
            ("unset", keyword::UNSET),
            ("revert", keyword::REVERT),
            ("revert-layer", keyword::REVERT_LAYER),
            ("revert-rule", keyword::REVERT_RULE),
        ] {
            let values = consume_a_list_of_component_values(tokenize_for_parser(source.as_bytes())).unwrap();
            let ParseOutcome::Parsed(value) = parse_css_value(&context(), property_id::WIDTH, &values) else {
                panic!("CSS-wide keyword should parse");
            };
            assert!(matches!(&*value, StyleValueData::Keyword { keyword } if *keyword == expected_keyword));
        }
    }

    #[test]
    fn does_not_parse_css_wide_keywords_as_partial_values() {
        let values = consume_a_list_of_component_values(tokenize_for_parser(b"inherit extra")).unwrap();
        assert!(matches!(
            parse_css_value(&context(), property_id::ALL, &values),
            ParseOutcome::Invalid
        ));
    }
}
