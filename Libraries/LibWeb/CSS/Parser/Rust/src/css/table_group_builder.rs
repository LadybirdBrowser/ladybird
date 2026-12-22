/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::css::style_value::StyleValueData;

/// The style groups' indices, which `computed_value_types` exports to the host: the C++
/// StyleGroupIndex numbering, which the host static-asserts these against.
pub mod group_index {
    pub const INHERITED_LIST_TABLE: usize = crate::css::computed_value_types::STYLE_GROUP_INDEX_INHERITED_LIST_TABLE;
    pub const INHERITED_UI: usize = crate::css::computed_value_types::STYLE_GROUP_INDEX_INHERITED_UI;
    pub const INHERITED_SVG: usize = crate::css::computed_value_types::STYLE_GROUP_INDEX_INHERITED_SVG;
    pub const INHERITED_TEXT: usize = crate::css::computed_value_types::STYLE_GROUP_INDEX_INHERITED_TEXT;
    pub const FONT: usize = crate::css::computed_value_types::STYLE_GROUP_INDEX_FONT;
    pub const ANIMATION: usize = 5;
    pub const SVG_RESET: usize = crate::css::computed_value_types::STYLE_GROUP_INDEX_SVG_RESET;
    pub const GRID: usize = crate::css::computed_value_types::STYLE_GROUP_INDEX_GRID;
    pub const ANCHOR: usize = crate::css::computed_value_types::STYLE_GROUP_INDEX_ANCHOR;
    pub const EFFECTS: usize = crate::css::computed_value_types::STYLE_GROUP_INDEX_EFFECTS;
    pub const MASK: usize = crate::css::computed_value_types::STYLE_GROUP_INDEX_MASK;
    pub const TEXT_RESET: usize = crate::css::computed_value_types::STYLE_GROUP_INDEX_TEXT_RESET;
    pub const CONTENT: usize = crate::css::computed_value_types::STYLE_GROUP_INDEX_CONTENT;
    pub const TRANSFORM: usize = crate::css::computed_value_types::STYLE_GROUP_INDEX_TRANSFORM;
    pub const BACKGROUND: usize = crate::css::computed_value_types::STYLE_GROUP_INDEX_BACKGROUND;
    pub const BORDER: usize = crate::css::computed_value_types::STYLE_GROUP_INDEX_BORDER;
    pub const ALIGNMENT: usize = crate::css::computed_value_types::STYLE_GROUP_INDEX_ALIGNMENT;
    pub const MISC_LAYOUT: usize = crate::css::computed_value_types::STYLE_GROUP_INDEX_MISC_LAYOUT;
    pub const MISC_INTERACTION: usize = crate::css::computed_value_types::STYLE_GROUP_INDEX_MISC_INTERACTION;
    pub const SIZING: usize = crate::css::computed_value_types::STYLE_GROUP_INDEX_SIZING;
    pub const SURROUND: usize = crate::css::computed_value_types::STYLE_GROUP_INDEX_SURROUND;
    pub const BOX: usize = crate::css::computed_value_types::STYLE_GROUP_INDEX_BOX;
    pub const COUNT: usize = 22;
}

/// The C++ TransformFunctionParameterType codes the generated parameter
/// table uses.
pub const TRANSFORM_PARAMETER_ANGLE: u8 = 0;
pub const TRANSFORM_PARAMETER_LENGTH: u8 = 1;
pub const TRANSFORM_PARAMETER_LENGTH_NONE: u8 = 2;
pub const TRANSFORM_PARAMETER_LENGTH_PERCENTAGE: u8 = 3;
pub const TRANSFORM_PARAMETER_NUMBER: u8 = 4;
pub const TRANSFORM_PARAMETER_NUMBER_PERCENTAGE: u8 = 5;

pub fn angle_unit_index(name: &str) -> usize {
    crate::css::calc::ANGLE_UNIT_NAMES
        .iter()
        .position(|unit| *unit == name)
        .expect("the angle unit table names every unit")
}

/// Convert to radians using the ratio between the two units.
pub(crate) fn angle_value_to_radians(value: f64, unit: u8) -> f64 {
    let rad = angle_unit_index("rad");
    if unit as usize == rad {
        return value;
    }
    (crate::css::calc::ANGLE_UNIT_CANONICAL_RATIOS[unit as usize] / crate::css::calc::ANGLE_UNIT_CANONICAL_RATIOS[rad])
        * value
}

/// An angle in radians, with the C++ conversion order: calc resolves to canonical degrees first.
/// None for a value that is not an angle or a calculation that resolves without context.
pub fn angle_radians(data: &StyleValueData) -> Option<f64> {
    match data {
        StyleValueData::Angle { value, unit } => Some(angle_value_to_radians(*value, *unit)),
        StyleValueData::Calculated { .. } => {
            let degrees = crate::css::calc::resolve_calculated_angle_without_context(data)?;
            Some(angle_value_to_radians(degrees, angle_unit_index("deg") as u8))
        }
        _ => None,
    }
}

/// An angle-typed transform argument in radians.
pub fn transform_angle_radians(data: &StyleValueData) -> f64 {
    if let StyleValueData::Angle { value, unit } = data {
        let period = match crate::css::calc::ANGLE_UNIT_NAMES[*unit as usize] {
            "deg" => 360.0,
            "grad" => 400.0,
            "rad" => std::f64::consts::TAU,
            "turn" => 1.0,
            _ => unreachable!("the angle unit table names every unit"),
        };
        // NB: Reduce literal angles before unit conversion, which can round away their periodic equivalence.
        return angle_value_to_radians(value % period, *unit);
    }
    let degrees = angle_degrees(data)
        .expect("a computed transform angle is an angle or a calculation that resolves without context");
    // NB: Calculated angles resolve in canonical degrees.
    (degrees % 360.0).to_radians()
}

/// An angle in degrees. None for a value that is not an angle or a calculation that resolves
/// without context.
pub fn angle_degrees(data: &StyleValueData) -> Option<f64> {
    match data {
        StyleValueData::Angle { value, unit } => {
            Some(crate::css::calc::ANGLE_UNIT_CANONICAL_RATIOS[*unit as usize] * value)
        }
        StyleValueData::Calculated { .. } => crate::css::calc::resolve_calculated_angle_without_context(data),
        _ => None,
    }
}
