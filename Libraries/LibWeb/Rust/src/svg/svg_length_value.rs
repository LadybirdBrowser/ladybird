/*
 * Copyright (c) 2022, Tim Flynn <trflynn89@serenityos.org>
 * Copyright (c) 2025, Jelle Raaijmakers <jelle@ladybird.org>
 * Copyright (c) 2026, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::cell::Cell;

pub use crate::css::absolutize::FfiElementFacts;
use crate::css::absolutize::{AbsolutizationContext, Absolutized, absolutize, absolutize_with_element_facts};
use crate::css::calc::resolve_calculated_number_without_context;
use crate::css::parser::value_parser::parse_svg_presentation_attribute_as_css_type;
use crate::css::serialize::{SerializationMode, TextSink, serialize_style_value};
pub use crate::css::style_compute::{FfiLengthResolutionContext, length_unit_is_container_relative};
use crate::css::style_compute::{absolute_length_to_px, absolutize_length, value_is_computationally_independent};
use crate::css::style_value::{RetainedStyleValueData, StyleValueData};
use crate::css::table_group_builder::length_px_unrounded;
use crate::css::typed_om::{DimensionType, dimension_for_unit, serialize_a_number_with_six_fraction_digits};
use crate::css::value_codes::{VALUE_TYPE_LENGTH_PERCENTAGE, VALUE_TYPE_NUMBER};

pub type CssLengthValue = RetainedStyleValueData;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum LengthKind {
    Number,
    Length,
    Percentage,
}

#[derive(Clone, Copy, PartialEq)]
pub struct LengthValue {
    pub kind: LengthKind,
    pub unit: u8,
    pub value: f64,
}

impl LengthValue {
    pub fn new(kind: LengthKind, unit: u8, value: f64) -> Self {
        Self { kind, unit, value }
    }

    pub fn percentage(value: f64) -> Self {
        Self::new(LengthKind::Percentage, length_unit("px"), value)
    }

    pub fn number(value: f64) -> Self {
        Self::new(LengthKind::Number, 0, value)
    }

    pub fn from_style_value(value: &CssLengthValue) -> Option<Self> {
        match *value.data() {
            StyleValueData::Number { value } => Some(Self::number(value)),
            StyleValueData::Percentage { value } => Some(Self::percentage(value)),
            StyleValueData::Length { value, unit } => Some(Self::new(LengthKind::Length, unit, value)),
            _ => None,
        }
    }

    pub fn to_style_value(self) -> CssLengthValue {
        let Self { kind, unit, value } = self;
        RetainedStyleValueData::from_owned(match kind {
            LengthKind::Number => StyleValueData::Number { value },
            LengthKind::Length => StyleValueData::Length { value, unit },
            LengthKind::Percentage => StyleValueData::Percentage { value },
        })
    }

    pub fn unit_name(self) -> &'static str {
        DimensionType::Length.unit_name(self.unit)
    }

    pub fn serialize(self) -> ak::Utf16String {
        let mut string = String::new();
        // NB: The reflected attribute is parsed back into the length, so it keeps the precision of six fraction
        //     digits.
        serialize_a_number_with_six_fraction_digits(&mut string, self.value);
        match self.kind {
            LengthKind::Number => {}
            LengthKind::Length => string.push_str(self.unit_name()),
            LengthKind::Percentage => string.push('%'),
        }
        ak::Utf16String::from_utf8(&string)
    }
}

pub fn length_unit(name: &str) -> u8 {
    let Some((DimensionType::Length, unit)) = dimension_for_unit(name) else {
        unreachable!("{name} is a length unit");
    };
    unit
}

pub fn parse_css_length_value(value: &[u16]) -> Option<CssLengthValue> {
    // https://svgwg.org/svg2-draft/types.html#presentation-attribute-css-value
    // When a presentation attribute defined using the CSS Value Definition Syntax is parsed, this is done as follows:
    // Replace all instances of <length-percentage> in grammar with [<length-percentage> | <number>].
    // FIXME: This is implemented by the parser for <length> but is incomplete as it only supports literal numbers and
    //        immediately converts them to the equivalent length value in pixels (we should support all <number> values,
    //        including math and tree-counting functions) so we implement this again here until that is fixed.

    // FIXME: Respect attribute specific range restrictions (e.g. <circle>/r must be non-negative)

    parse_svg_presentation_attribute_as_css_type(VALUE_TYPE_NUMBER, value)
        .or_else(|| parse_svg_presentation_attribute_as_css_type(VALUE_TYPE_LENGTH_PERCENTAGE, value))
        .map(RetainedStyleValueData::from_arc)
}

pub fn serialize_for_reparse(value: &CssLengthValue) -> ak::Utf16String {
    let mut sink = TextSink::new();
    serialize_style_value(&mut sink, value.data(), SerializationMode::NormalForReparse);
    sink.into_utf16_string()
}

pub fn resolve_without_element(value: &CssLengthValue, percentage_basis: f64) -> Option<f64> {
    // NB: Font-relative and container-relative lengths are not computationally independent; viewport relative lengths
    //     are but we still can't resolve them without an element.
    if value_is_computationally_independent(value.data()) != Some(true) {
        return None;
    }

    // NB: We pass a bogus context and check if absolutization depends on viewport metrics.
    let length = FfiLengthResolutionContext::default();
    let context = AbsolutizationContext {
        length: &length,
        scheme: None,
        resolved_viewport_relative_length: Cell::new(false),
        tree_counting: None,
        random_base_values: &[],
        document_base_url: &[],
        style_sheet_resource_context: None,
        current_color: None,
    };
    let absolutized = absolutize(value.data(), &context);
    if context.resolved_viewport_relative_length.get() {
        return None;
    }

    absolutized_value_to_px(value, absolutized, percentage_basis)
}

/// # Safety
///
/// - The resolved viewport-relative length flag of the length context must be null, or point at a bool that nothing
///   else reads or writes during the call.
/// - The callbacks of the element facts must be callable with their callback context, and their document host and read
///   must be null, or live.
pub unsafe fn resolve_for_element(
    value: &CssLengthValue,
    percentage_basis: f64,
    length: &FfiLengthResolutionContext,
    element_facts: &FfiElementFacts,
) -> Option<f64> {
    let absolutized = absolutize_with_element_facts(value.data(), length, None, &[], Some(element_facts));
    absolutized_value_to_px(value, absolutized, percentage_basis)
}

fn absolutized_value_to_px(
    value: &CssLengthValue,
    absolutized: Option<Absolutized>,
    percentage_basis: f64,
) -> Option<f64> {
    let absolutized = match &absolutized {
        Some(Absolutized::Changed(absolutized)) => absolutized.data(),
        Some(Absolutized::Unchanged) | None => value.data(),
    };

    // AD-HOC: We handle literal numbers in step two but tree counting functions (which absolutize to numbers) and
    //         calculated values that resolve to numbers haven't been handled yet.
    if let StyleValueData::Number { value } = absolutized {
        return Some(*value);
    }
    resolve_calculated_number_without_context(absolutized)
        .or_else(|| length_px_unrounded(absolutized, Some(percentage_basis)))
}

pub fn px_per_absolute_length_unit(unit: u8) -> Option<f64> {
    absolute_length_to_px(1.0, unit)
}

pub fn px_per_length_unit(unit: u8, length: &FfiLengthResolutionContext) -> Option<f64> {
    let length = FfiLengthResolutionContext {
        resolved_viewport_relative_length: std::ptr::null_mut(),
        ..*length
    };
    let absolutized = absolutize_length(1.0, usize::from(unit), &length);
    absolutized.handled.then_some(absolutized.px)
}
