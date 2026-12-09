/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::parser::{Input, Parser};
use crate::css::ffi_support::FfiUtf16View;
use core::ffi::c_void;
use libgfx_rust::{AffineTransform, multiply_affine};

#[derive(Clone, Copy, Debug, PartialEq)]
struct NumberPercentage {
    value: f32,
    is_percentage: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Transform {
    kind: u8,
    values: [f32; 6],
}

pub const TRANSFORM_TRANSLATE: u8 = 0;
pub const TRANSFORM_SCALE: u8 = 1;
pub const TRANSFORM_ROTATE: u8 = 2;
pub const TRANSFORM_SKEW_X: u8 = 3;
pub const TRANSFORM_SKEW_Y: u8 = 4;
pub const TRANSFORM_MATRIX: u8 = 5;

fn parse_integer(input: Input<'_>) -> Option<i32> {
    let mut parser = Parser::new(input);
    parser.parse_whitespace();
    let integer = parser.parse_integer().ok()?;
    parser.parse_whitespace();
    parser.done().then_some(integer)
}

fn parse_number_percentage(input: Input<'_>) -> Option<NumberPercentage> {
    let mut parser = Parser::new(input);
    parser.parse_whitespace();
    let value = parser.parse_number().ok()?;
    let is_percentage = parser.current_ascii() == Some(b'%');
    if is_percentage {
        parser.consume();
    }
    parser.parse_whitespace();
    parser.done().then_some(NumberPercentage { value, is_percentage })
}

// https://svgwg.org/svg2-draft/types.html#syntax
fn parse_number(input: Input<'_>) -> Option<f32> {
    let mut parser = Parser::new(input);
    parser.parse_whitespace();
    let value = parser.parse_css_number().ok()?;
    parser.parse_whitespace();
    parser.done().then_some(value)
}

// https://drafts.fxtf.org/filter-effects/#typedef-number-optional-number
// <number-optional-number> = <number> <number>?
fn parse_number_optional_number(input: Input<'_>) -> Option<(f32, Option<f32>)> {
    let mut parser = Parser::new(input);
    parser.parse_whitespace();
    let first = parser.parse_css_number().ok()?;
    parser.parse_whitespace();
    if parser.done() {
        return Some((first, None));
    }
    parser.parse_optional_comma_whitespace();
    let second = parser.parse_css_number().ok()?;
    parser.parse_whitespace();
    parser.done().then_some((first, Some(second)))
}

fn parse_points(input: Input<'_>) -> Vec<[f32; 2]> {
    let mut parser = Parser::new(input);
    parser.parse_whitespace();
    let mut points = Vec::new();
    while !parser.done() {
        let Ok(x) = parser.parse_number() else {
            return Vec::new();
        };
        parser.parse_optional_comma_whitespace();

        // https://svgwg.org/svg2-draft/shapes.html#PolylineElementPointsAttribute
        // In such error cases the user agent will drop the last, odd coordinate and otherwise render the shape.
        if parser.done() {
            break;
        }

        let Ok(y) = parser.parse_number() else {
            return Vec::new();
        };
        points.push([x, y]);
        parser.parse_optional_comma_whitespace();
    }
    points
}

fn token(parser: &mut Parser<'_>) -> Vec<u16> {
    let mut token = Vec::new();
    while !parser.done() && !parser.current().is_some_and(is_whitespace) {
        token.push(parser.consume());
    }
    token
}

fn ascii_token_equals(token: &[u16], expected: &[u8]) -> bool {
    token.len() == expected.len()
        && token
            .iter()
            .zip(expected)
            .all(|(unit, expected)| *unit == u16::from(*expected))
}

// https://svgwg.org/svg2-draft/coords.html#PreserveAspectRatioAttribute
fn parse_preserve_aspect_ratio(input: Input<'_>) -> Option<(u8, u8)> {
    let mut parser = Parser::new(input);
    parser.parse_whitespace();
    let align = token(&mut parser);
    if align.is_empty() {
        return None;
    }
    parser.parse_whitespace();
    let meet_or_slice = token(&mut parser);

    let align = [
        b"none".as_slice(),
        b"xMinYMin",
        b"xMidYMin",
        b"xMaxYMin",
        b"xMinYMid",
        b"xMidYMid",
        b"xMaxYMid",
        b"xMinYMax",
        b"xMidYMax",
        b"xMaxYMax",
    ]
    .iter()
    .position(|expected| ascii_token_equals(&align, expected))? as u8;
    let meet_or_slice = if meet_or_slice.is_empty() || ascii_token_equals(&meet_or_slice, b"meet") {
        0
    } else if ascii_token_equals(&meet_or_slice, b"slice") {
        1
    } else {
        return None;
    };
    Some((align, meet_or_slice))
}

fn parse_units(input: Input<'_>) -> Option<u8> {
    let mut parser = Parser::new(input);
    parser.parse_whitespace();
    let units = token(&mut parser);
    if ascii_token_equals(&units, b"objectBoundingBox") {
        Some(0)
    } else if ascii_token_equals(&units, b"userSpaceOnUse") {
        Some(1)
    } else {
        None
    }
}

fn parse_spread_method(input: Input<'_>) -> Option<u8> {
    let mut parser = Parser::new(input);
    parser.parse_whitespace();
    let method = token(&mut parser);
    if ascii_token_equals(&method, b"pad") {
        Some(0)
    } else if ascii_token_equals(&method, b"repeat") {
        Some(1)
    } else if ascii_token_equals(&method, b"reflect") {
        Some(2)
    } else {
        None
    }
}

// https://drafts.fxtf.org/filter-effects-1/#element-attrdef-fecomponenttransfer-tablevalues
fn parse_table_values(input: Input<'_>) -> Vec<f32> {
    let mut parser = Parser::new(input);
    let mut values = Vec::new();
    while !parser.done() {
        parser.parse_whitespace();
        let Ok(value) = parser.parse_number() else {
            return Vec::new();
        };
        values.push(value);
        parser.parse_whitespace();
        if parser.current_ascii() == Some(b',') {
            parser.consume();
        }
    }
    values
}

/// The number after a comma-wsp, if one follows. A comma no number follows is an error.
fn parse_optional_comma_whitespace_number(parser: &mut Parser<'_>) -> Result<Option<f32>, ()> {
    parser.parse_whitespace();
    if parser.current_ascii() == Some(b',') {
        parser.consume();
        parser.parse_whitespace();
        return parser.parse_number().map(Some);
    }
    Ok(parser.parse_number().ok())
}

fn parse_transform(input: Input<'_>) -> Option<Vec<Transform>> {
    let mut parser = Parser::new(input);
    let mut transforms = Vec::new();
    parser.parse_whitespace();
    while !parser.done() {
        let (kind, defaults, parameter_count) = if parser.consume_specific(b"translate") {
            (TRANSFORM_TRANSLATE, [0.0; 6], 2)
        } else if parser.consume_specific(b"scale") {
            (TRANSFORM_SCALE, [0.0; 6], 2)
        } else if parser.consume_specific(b"rotate") {
            (TRANSFORM_ROTATE, [0.0; 6], 3)
        } else if parser.consume_specific(b"skewX") {
            (TRANSFORM_SKEW_X, [0.0; 6], 1)
        } else if parser.consume_specific(b"skewY") {
            (TRANSFORM_SKEW_Y, [0.0; 6], 1)
        } else if parser.consume_specific(b"matrix") {
            (TRANSFORM_MATRIX, [0.0; 6], 6)
        } else {
            return None;
        };

        parser.parse_whitespace();
        if parser.current_ascii() != Some(b'(') {
            return None;
        }
        parser.consume();
        parser.parse_whitespace();

        let mut values = defaults;
        values[0] = parser.parse_number().ok()?;
        match kind {
            // translate: "translate" wsp* "(" wsp* number ( comma-wsp number )? wsp* ")"
            TRANSFORM_TRANSLATE => {
                values[1] = parse_optional_comma_whitespace_number(&mut parser).ok()?.unwrap_or(0.0);
            }
            // scale: "scale" wsp* "(" wsp* number ( comma-wsp number )? wsp* ")"
            TRANSFORM_SCALE => {
                values[1] = parse_optional_comma_whitespace_number(&mut parser)
                    .ok()?
                    .unwrap_or(values[0]);
            }
            // rotate: "rotate" wsp* "(" wsp* number ( comma-wsp number comma-wsp number )? wsp* ")"
            TRANSFORM_ROTATE => {
                if let Some(center_x) = parse_optional_comma_whitespace_number(&mut parser).ok()? {
                    values[1] = center_x;
                    parser.parse_optional_comma_whitespace();
                    values[2] = parser.parse_number().ok()?;
                }
            }
            TRANSFORM_SKEW_X | TRANSFORM_SKEW_Y => {}
            TRANSFORM_MATRIX => {
                for value in values.iter_mut().take(parameter_count).skip(1) {
                    parser.parse_optional_comma_whitespace();
                    *value = parser.parse_number().ok()?;
                }
            }
            _ => unreachable!(),
        }

        parser.parse_whitespace();
        if parser.current_ascii() != Some(b')') {
            return None;
        }
        parser.consume();
        transforms.push(Transform { kind, values });
        parser.parse_whitespace();
        if parser.current_ascii() == Some(b',') {
            parser.consume();
        }
        parser.parse_whitespace();
    }
    Some(transforms)
}

fn parse_view_box(input: Input<'_>) -> Option<[f64; 4]> {
    let mut parser = Parser::new(input);
    parser.parse_whitespace();
    let mut values = [0.0; 4];
    values[0] = f64::from(parser.parse_number().ok()?);
    for value in values.iter_mut().skip(1) {
        if !parser.matches_comma_whitespace() {
            return None;
        }
        parser.parse_optional_comma_whitespace();
        *value = f64::from(parser.parse_number().ok()?);
    }
    parser.parse_whitespace();
    parser.done().then_some(values)
}

fn is_digits(value: &str) -> bool {
    !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit())
}

// https://svgwg.org/specs/animations/#ClockValueSyntax
// Timecount ::= DIGIT+
// Fraction ::= DIGIT+
// NB: This parses a Timecount ("." Fraction)?, which also matches a Seconds ("." Fraction)?.
fn parse_digits_with_optional_fraction(value: &str) -> Option<f64> {
    let (integer, fraction) = value.split_once('.').unwrap_or((value, "0"));
    if !is_digits(integer) || !is_digits(fraction) {
        return None;
    }
    value.parse().ok()
}

// https://svgwg.org/specs/animations/#ClockValueSyntax
// Minutes ::= 2DIGIT; range from 00 to 59
// Seconds ::= 2DIGIT; range from 00 to 59
fn parse_minutes_or_seconds(value: &str) -> Option<f64> {
    if value.len() != 2 || !is_digits(value) {
        return None;
    }
    let value = value.parse().ok()?;
    (value < 60.0).then_some(value)
}

// https://svgwg.org/specs/animations/#ClockValueSyntax
// Seconds ("." Fraction)?
fn parse_seconds_with_optional_fraction(value: &str) -> Option<f64> {
    let (seconds, _) = value.split_once('.').unwrap_or((value, ""));
    parse_minutes_or_seconds(seconds)?;
    parse_digits_with_optional_fraction(value)
}

// https://svgwg.org/specs/animations/#ClockValueSyntax
fn parse_clock_value_in_milliseconds(input: Input<'_>) -> Option<f64> {
    // No embedded white space is allowed in clock values, although leading and trailing white space characters will
    // be ignored.
    let mut parser = Parser::new(input);
    parser.parse_whitespace();
    let clock_value = String::from_utf16(&token(&mut parser)).ok()?;
    parser.parse_whitespace();
    if !parser.done() {
        return None;
    }

    let fields = clock_value.split(':').collect::<Vec<_>>();
    let seconds = match fields.as_slice() {
        // Full-clock-val ::= Hours ":" Minutes ":" Seconds ("." Fraction)?
        // Hours ::= DIGIT+; any positive number
        [hours, minutes, seconds] => {
            if !is_digits(hours) {
                return None;
            }
            hours.parse::<f64>().ok()? * 3600.0
                + parse_minutes_or_seconds(minutes)? * 60.0
                + parse_seconds_with_optional_fraction(seconds)?
        }
        // Partial-clock-val ::= Minutes ":" Seconds ("." Fraction)?
        [minutes, seconds] => {
            parse_minutes_or_seconds(minutes)? * 60.0 + parse_seconds_with_optional_fraction(seconds)?
        }
        // Timecount-val ::= Timecount ("." Fraction)? (Metric)?
        // Metric ::= "h" | "min" | "s" | "ms"
        // For Timecount values, the default metric suffix is "s" (for seconds).
        [timecount] => {
            let (timecount, milliseconds_per_unit) =
                [("h", 3_600_000.0), ("min", 60_000.0), ("ms", 1.0), ("s", 1000.0)]
                    .into_iter()
                    .find_map(|(metric, milliseconds_per_unit)| {
                        timecount
                            .strip_suffix(metric)
                            .map(|timecount| (timecount, milliseconds_per_unit))
                    })
                    .unwrap_or((timecount, 1000.0));
            return Some(parse_digits_with_optional_fraction(timecount)? * milliseconds_per_unit);
        }
        _ => return None,
    };
    Some(seconds * 1000.0)
}

fn is_whitespace(unit: u16) -> bool {
    matches!(unit, 0x09 | 0x0a | 0x0c | 0x0d | 0x20)
}

/// The matrix [a b c d e f] that a transform list gives.
#[derive(Clone, Copy)]
#[repr(C)]
pub struct FfiSvgTransformMatrix {
    pub a: f32,
    pub b: f32,
    pub c: f32,
    pub d: f32,
    pub e: f32,
    pub f: f32,
}

/// The matrix that the transform functions `transforms` multiply to.
/// https://svgwg.org/svg2-draft/coords.html#TransformProperty
fn transform_matrix(transforms: Vec<Transform>) -> AffineTransform {
    // NB: This rounds as AK::to_radians() does, which multiplies by pi before dividing by 180.
    let to_radians = |degrees: f32| degrees * core::f32::consts::PI / 180.0;
    transforms
        .into_iter()
        .fold(AffineTransform::identity(), |transform, Transform { kind, values }| {
            let [a, b, c, ..] = values;
            let next = match kind {
                TRANSFORM_TRANSLATE => AffineTransform::new(1.0, 0.0, 0.0, 1.0, a, b),
                TRANSFORM_SCALE => AffineTransform::new(a, 0.0, 0.0, b, 0.0, 0.0),
                TRANSFORM_ROTATE => {
                    let (sin, cos) = ak::math::sincos(to_radians(a));
                    let rotation = AffineTransform::new(cos, sin, -sin, cos, 0.0, 0.0);
                    let around_center = multiply_affine(AffineTransform::new(1.0, 0.0, 0.0, 1.0, b, c), rotation);
                    multiply_affine(around_center, AffineTransform::new(1.0, 0.0, 0.0, 1.0, -b, -c))
                }
                TRANSFORM_SKEW_X => AffineTransform::new(1.0, 0.0, ak::math::tan(to_radians(a)), 1.0, 0.0, 0.0),
                TRANSFORM_SKEW_Y => AffineTransform::new(1.0, ak::math::tan(to_radians(a)), 0.0, 1.0, 0.0, 0.0),
                TRANSFORM_MATRIX => AffineTransform { values },
                _ => unreachable!("the parser makes transforms of the known kinds"),
            };
            multiply_affine(transform, next)
        })
}

/// The matrix that the transform list of a ‘transform’ value gives, as SVG parses it.
pub(crate) fn parse_svg_transform_matrix(input: ak::Utf16StringUnits<'_>) -> Option<AffineTransform> {
    parse_transform(units_input(input)).map(transform_matrix)
}

fn with_input<T>(input: FfiUtf16View<'_>, parse: impl FnOnce(Input<'_>) -> T) -> Option<T> {
    Some(parse(super::path_parser::svg_input(input)?))
}

/// The value of an <integer>, as SVG parses it.
pub fn parse_svg_integer(input: &[u16]) -> Option<i32> {
    parse_integer(Input::Utf16(input))
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_parse_svg_number(input: FfiUtf16View<'_>, value: &mut f32) -> bool {
    let Some(parsed_value) = with_input(input, parse_number).flatten() else {
        return false;
    };
    *value = parsed_value;
    true
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_parse_svg_number_percentage(
    input: FfiUtf16View<'_>,
    value: &mut f32,
    is_percentage: &mut bool,
) -> bool {
    let Some(parsed_value) = with_input(input, parse_number_percentage).flatten() else {
        return false;
    };
    *value = parsed_value.value;
    *is_percentage = parsed_value.is_percentage;
    true
}

/// Writes the matrix that the transform list of a ‘transform’ value gives into `matrix`, and returns whether the value
/// is a valid transform list.
#[unsafe(no_mangle)]
pub extern "C" fn rust_parse_svg_transform_matrix(input: FfiUtf16View<'_>, matrix: &mut FfiSvgTransformMatrix) -> bool {
    let Some(transform) = with_input(input, parse_transform).flatten().map(transform_matrix) else {
        return false;
    };
    let [a, b, c, d, e, f] = transform.values;
    *matrix = FfiSvgTransformMatrix { a, b, c, d, e, f };
    true
}

fn units_input(input: ak::Utf16StringUnits<'_>) -> Input<'_> {
    match input {
        ak::Utf16StringUnits::Ascii(units) | ak::Utf16StringUnits::Latin1(units) => Input::Latin1(units),
        ak::Utf16StringUnits::Utf16(units) => Input::Utf16(units),
    }
}

/// The indices of the alignment and of the meet-or-slice keywords of a ‘preserveAspectRatio’ value, as SVG parses it.
pub fn parse_svg_preserve_aspect_ratio(input: ak::Utf16StringUnits<'_>) -> Option<(u8, u8)> {
    parse_preserve_aspect_ratio(units_input(input))
}

/// Whether a units value like ‘gradientUnits’ is objectBoundingBox (0) or userSpaceOnUse (1), as SVG parses it.
pub fn parse_svg_units(input: ak::Utf16StringUnits<'_>) -> Option<u8> {
    parse_units(units_input(input))
}

/// Whether a ‘spreadMethod’ value is pad (0), repeat (1) or reflect (2), as SVG parses it.
pub fn parse_svg_spread_method(input: ak::Utf16StringUnits<'_>) -> Option<u8> {
    parse_spread_method(units_input(input))
}

/// The minimum x, minimum y, width and height of a ‘viewBox’ value, as SVG parses it.
pub fn parse_svg_view_box(input: ak::Utf16StringUnits<'_>) -> Option<[f64; 4]> {
    parse_view_box(units_input(input))
}

/// The value of a <number>, as SVG parses it.
pub fn parse_svg_number(input: ak::Utf16StringUnits<'_>) -> Option<f32> {
    parse_number(units_input(input))
}

/// The first number of a <number-optional-number> and its second number, if it has one, as SVG parses them.
pub fn parse_svg_number_optional_number(input: ak::Utf16StringUnits<'_>) -> Option<(f32, Option<f32>)> {
    parse_number_optional_number(units_input(input))
}

/// The value of a <number> or <percentage>, and whether it is a percentage, as SVG parses it.
pub fn parse_svg_number_percentage(input: ak::Utf16StringUnits<'_>) -> Option<(f32, bool)> {
    parse_number_percentage(units_input(input)).map(|value| (value.value, value.is_percentage))
}

/// The points of a ‘points’ value, as SVG parses it.
pub fn parse_svg_points(input: ak::Utf16StringUnits<'_>) -> Vec<[f32; 2]> {
    parse_points(units_input(input))
}

/// The numbers of a list of numbers like ‘tableValues’, as SVG parses it.
pub fn parse_svg_table_values(input: ak::Utf16StringUnits<'_>) -> Vec<f32> {
    parse_table_values(units_input(input))
}

/// The transform functions of a ‘transform’ value, each as one of the TRANSFORM_* kinds and its arguments, as SVG parses
/// it.
pub fn parse_svg_transform(input: ak::Utf16StringUnits<'_>) -> Option<Vec<(u8, [f32; 6])>> {
    parse_transform(units_input(input)).map(|transforms| {
        transforms
            .into_iter()
            .map(|transform| (transform.kind, transform.values))
            .collect()
    })
}

/// # Safety
/// `context` must be valid for `set_values`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_parse_svg_table_values(
    input: FfiUtf16View<'_>,
    context: *mut c_void,
    set_values: unsafe extern "C" fn(*mut c_void, *const f32, usize),
) {
    let values = with_input(input, parse_table_values).unwrap_or_default();
    unsafe { set_values(context, values.as_ptr(), values.len()) };
}

fn trim_ascii_whitespace(mut units: &[u16]) -> &[u16] {
    while let [first, rest @ ..] = units
        && is_whitespace(*first)
    {
        units = rest;
    }
    while let [rest @ .., last] = units
        && is_whitespace(*last)
    {
        units = rest;
    }
    units
}

/// The view box that an SVG view specification gives, if `fragment` is one: the fragment is no view specification at
/// all when it doesn't follow the grammar, names an attribute more than once, or holds an attribute value that doesn't
/// parse.
/// https://svgwg.org/svg2-draft/linking.html#SVGFragmentIdentifiersDefinitions
fn parse_view_specification(fragment: &[u16]) -> Option<Option<[f64; 4]>> {
    // "SVGViewSpec ::= 'svgView(' SVGViewAttributes ')'"
    let prefix = b"svgView(";
    if fragment.len() <= prefix.len()
        || !ascii_token_equals(&fragment[..prefix.len()], prefix)
        || fragment.last() != Some(&u16::from(b')'))
    {
        return None;
    }
    // "Spaces are allowed in fragment specifications."
    let attributes = trim_ascii_whitespace(&fragment[prefix.len()..fragment.len() - 1]);
    if attributes.is_empty() {
        return None;
    }

    // "SVGViewAttributes ::= SVGViewAttribute | SVGViewAttribute ';' SVGViewAttributes"
    // "SVGViewAttribute ::= viewBoxSpec | preserveAspectRatioSpec | transformSpec | zoomAndPanSpec"
    let mut view_box = None;
    let mut seen = [false; 4];
    for attribute in attributes.split(|unit| *unit == u16::from(b';')) {
        let attribute = trim_ascii_whitespace(attribute);
        let open_paren = attribute.iter().position(|unit| *unit == u16::from(b'('))?;
        if open_paren == 0 || attribute.last() != Some(&u16::from(b')')) {
            return None;
        }
        let name = trim_ascii_whitespace(&attribute[..open_paren]);
        let value = &attribute[open_paren + 1..attribute.len() - 1];
        let (index, value_parses) = if ascii_token_equals(name, b"viewBox") {
            view_box = parse_view_box(Input::Utf16(value));
            (0, view_box.is_some())
        } else if ascii_token_equals(name, b"preserveAspectRatio") {
            (1, parse_preserve_aspect_ratio(Input::Utf16(value)).is_some())
        } else if ascii_token_equals(name, b"transform") {
            (2, parse_transform(Input::Utf16(value)).is_some())
        } else if ascii_token_equals(name, b"zoomAndPan") {
            let keyword = trim_ascii_whitespace(value);
            (
                3,
                ascii_token_equals(keyword, b"disable") || ascii_token_equals(keyword, b"magnify"),
            )
        } else {
            return None;
        };
        if seen[index] || !value_parses {
            return None;
        }
        seen[index] = true;
    }
    Some(view_box)
}

/// Whether `fragment` is an SVG view specification, and the view box it gives, if it gives one.
#[unsafe(no_mangle)]
pub extern "C" fn rust_parse_svg_view_specification(
    fragment: FfiUtf16View<'_>,
    has_view_box: &mut bool,
    min_x: &mut f64,
    min_y: &mut f64,
    width: &mut f64,
    height: &mut f64,
) -> bool {
    let fragment: Vec<u16> = match fragment.units() {
        Some(crate::css::css_tokenizer::TokenizerInput::Latin1(units)) => {
            units.iter().copied().map(u16::from).collect()
        }
        Some(crate::css::css_tokenizer::TokenizerInput::Utf16(units)) => units.to_vec(),
        None => Vec::new(),
    };
    let Some(parsed_view_box) = parse_view_specification(&fragment) else {
        return false;
    };
    *has_view_box = parsed_view_box.is_some();
    [*min_x, *min_y, *width, *height] = parsed_view_box.unwrap_or_default();
    true
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_parse_svg_clock_value_in_milliseconds(input: FfiUtf16View<'_>, value: &mut f64) -> bool {
    let Some(parsed_value) = with_input(input, parse_clock_value_in_milliseconds).flatten() else {
        return false;
    };
    *value = parsed_value;
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(source: &str) -> Input<'_> {
        Input::Latin1(source.as_bytes())
    }

    #[test]
    fn parses_scalars() {
        assert_eq!(parse_integer(input(" -2147483648 ")), Some(i32::MIN));
        assert_eq!(parse_integer(input("2147483648")), None);
        assert_eq!(
            parse_number_percentage(input(" 12.5% ")),
            Some(NumberPercentage {
                value: 12.5,
                is_percentage: true
            })
        );
        assert_eq!(parse_number_percentage(input("12px")), None);
        assert_eq!(parse_number(input(" +5 ")), Some(5.0));
        assert_eq!(parse_number(input(".5")), Some(0.5));
        assert_eq!(parse_number(input("5.")), None);
        assert_eq!(parse_number(input("--3")), None);
        assert_eq!(parse_number(input("3 4")), None);
        assert_eq!(parse_number(input("")), None);
        assert_eq!(parse_number_optional_number(input(" 3 ")), Some((3.0, None)));
        assert_eq!(parse_number_optional_number(input("3, 4")), Some((3.0, Some(4.0))));
        assert_eq!(parse_number_optional_number(input("3 abc")), None);
        assert_eq!(parse_number_optional_number(input("3,")), None);
    }

    #[test]
    fn parses_points_and_table_values() {
        assert_eq!(parse_points(input(" 1,2 3 4")), vec![[1.0, 2.0], [3.0, 4.0]]);
        assert_eq!(parse_points(input("1")), Vec::<[f32; 2]>::new());

        assert_eq!(parse_table_values(input("")), Vec::<f32>::new());
        assert_eq!(parse_table_values(input(" \t")), Vec::<f32>::new());
        assert_eq!(parse_table_values(input("1, 2 3")), vec![1.0, 2.0, 3.0]);
        assert_eq!(parse_table_values(input(" 1 ")), vec![1.0]);
        assert_eq!(parse_table_values(input("1,")), vec![1.0]);
        assert_eq!(parse_table_values(input("1, ")), Vec::<f32>::new());
        assert_eq!(parse_table_values(input(".5, 1e2")), vec![0.5, 100.0]);
        assert_eq!(parse_table_values(input("1,,2")), Vec::<f32>::new());
        assert_eq!(parse_table_values(input("-1, +2")), vec![-1.0, 2.0]);
    }

    #[test]
    fn parses_keyword_attributes() {
        assert_eq!(parse_preserve_aspect_ratio(input(" xMidYMid slice")), Some((5, 1)));
        assert_eq!(parse_preserve_aspect_ratio(input("none")), Some((0, 0)));
        assert_eq!(parse_units(input(" userSpaceOnUse ignored")), Some(1));
        assert_eq!(parse_spread_method(input("reflect")), Some(2));
    }

    #[test]
    fn parses_transforms() {
        let transforms = parse_transform(input(
            "translate(1) scale(2, 3) rotate(4 5 6) skewX(7) skewY(8) matrix(1 2 3 4 5 6)",
        ))
        .unwrap();
        assert_eq!(transforms.len(), 6);
        assert_eq!(transforms[0].values[..2], [1.0, 0.0]);
        assert_eq!(transforms[1].values[..2], [2.0, 3.0]);
        assert_eq!(transforms[2].values[..3], [4.0, 5.0, 6.0]);
        assert_eq!(transforms[5].values, [1.0, 2.0, 3.0, 4.0, 5.0, 6.0]);
        assert_eq!(parse_transform(input("translate()")), None);
        assert_eq!(parse_transform(input("rotate(90 20)")), None);
        assert_eq!(parse_transform(input("rotate(90,)")), None);
        assert_eq!(parse_transform(input("rotate(90, 20,)")), None);
        assert_eq!(parse_transform(input("translate(1,)")), None);
        assert_eq!(
            parse_transform(input("rotate(90 )")).unwrap()[0].values[..3],
            [90.0, 0.0, 0.0]
        );
        assert_eq!(
            parse_transform(input("translate(1-2)")).unwrap()[0].values[..2],
            [1.0, -2.0]
        );
    }

    #[test]
    fn parses_clock_values() {
        let milliseconds = |source| parse_clock_value_in_milliseconds(input(source));
        assert_eq!(milliseconds("02:30:03"), Some(9_003_000.0));
        assert_eq!(milliseconds("50:00:10.25"), Some(180_010_250.0));
        assert_eq!(milliseconds("02:33"), Some(153_000.0));
        assert_eq!(milliseconds("00:10.5"), Some(10_500.0));
        assert_eq!(milliseconds("3.2h"), Some(11_520_000.0));
        assert_eq!(milliseconds("45min"), Some(2_700_000.0));
        assert_eq!(milliseconds("30s"), Some(30_000.0));
        assert_eq!(milliseconds("5ms"), Some(5.0));
        assert_eq!(milliseconds("12.467"), Some(12_467.0));
        assert_eq!(milliseconds("00.5s"), Some(500.0));
        assert_eq!(milliseconds("00:00.005"), Some(5.0));
        assert_eq!(milliseconds(" 2s\t"), Some(2000.0));

        assert_eq!(milliseconds(""), None);
        assert_eq!(milliseconds("2 s"), None);
        assert_eq!(milliseconds(".5s"), None);
        assert_eq!(milliseconds("1."), None);
        assert_eq!(milliseconds("-1s"), None);
        assert_eq!(milliseconds("1sec"), None);
        assert_eq!(milliseconds("indefinite"), None);
        assert_eq!(milliseconds("2:30"), None);
        assert_eq!(milliseconds("00:60"), None);
        assert_eq!(milliseconds("1:60:00"), None);
        assert_eq!(milliseconds("00:00:005"), None);
    }

    #[test]
    fn parses_view_box() {
        assert_eq!(parse_view_box(input(" 1, 2 3 4 ")), Some([1.0, 2.0, 3.0, 4.0]));
        assert_eq!(parse_view_box(input("1 2 3")), None);
    }

    #[test]
    fn parses_utf16_without_converting_the_input() {
        let source = " 1,2 3,4".encode_utf16().collect::<Vec<_>>();
        assert_eq!(parse_points(Input::Utf16(&source)), vec![[1.0, 2.0], [3.0, 4.0]]);
    }
}
