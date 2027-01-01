/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::css::style_value::{ConicGradientPayload, LinearGradientPayload, RadialGradientPayload};
use crate::painting::record::trace::Observer;
use ak::math;

use crate::css::color_resolution::{ColorResolutionInput, to_color, to_unclamped_srgb};
use crate::css::computed_value_views::ComputedValuesView;
use crate::css::css_pixels::{CssPixelPoint, CssPixelRect, CssPixelSize};
use crate::css::style_value::{RetainedColorStop, RetainedStyleValueData, StyleValueData};
use crate::painting::display_list::commands::{Blend, UnclampedColor};
use crate::painting::display_list::device_pixels::DevicePixelConverter;
use crate::painting::display_list::recorder::{
    ColorStops, ConicGradientData, DisplayListRecorder, LinearGradientData, RadialGradientData,
};
use crate::painting::force_dark::ForceDarkRole;
use crate::painting::record::PaintRecorder;
use crate::painting::visual_context::basic_shapes::{position_resolved, resolve_circle_size, resolve_ellipse_size};
use libgfx_rust::{
    Color, FloatRect, GradientInterpolationMethod, GradientInterpolationType, HueInterpolationMethod, PolarColorSpace,
    RectangularColorSpace, enclosing_int_rect,
};

#[derive(Clone, Copy, Debug, PartialEq)]
struct GradientStop {
    color: Color,
    /// The color before it was clamped to the sRGB gamut.
    unclamped_color: UnclampedColor,
    position: f32,
    transition_hint: Option<f32>,
}

struct ResolvedColorStopData {
    list: Vec<GradientStop>,
    repeat_length: Option<f32>,
    repeating: bool,
}

pub(crate) enum ResolvedGradientPaint {
    Linear(LinearGradientData),
    Conic {
        data: ConicGradientData,
        position: CssPixelPoint,
    },
    Radial {
        data: RadialGradientData,
        center: CssPixelPoint,
        size: CssPixelSize,
    },
}

#[allow(clippy::excessive_precision, clippy::approx_constant)]
fn ak_log2_f32(x: f32) -> f32 {
    if x == 0.0 {
        return f32::NEG_INFINITY;
    }
    if x <= 0.0 || x.is_nan() {
        return f32::NAN;
    }

    let bits = x.to_bits();
    let exponent = (((bits >> 23) & 0xff) as i32 - 127) as f32;
    let mantissa = bits & 0x007f_ffff;
    if mantissa == 0 {
        return exponent;
    }

    let mut m = f32::from_bits((bits & 0x8000_0000) | (127 << 23) | mantissa);
    let sqrt_2 = 1.414213562373095048801688724209698079_f64 as f32;
    let mut inverted = false;
    if m > sqrt_2 {
        inverted = true;
        m = 2.0 / m;
    }
    let s = (m - 1.0) / (m + 1.0);
    let s2 = s * s;
    let high_approx = s2
        * (0.6666666666666735130_f64 as f32
            + s2 * (0.3999999999940941908_f64 as f32
                + s2 * (0.2857142874366239149_f64 as f32
                    + s2 * (0.2222219843214978396_f64 as f32
                        + s2 * (0.1818357216161805012_f64 as f32
                            + s2 * (0.1531383769920937332_f64 as f32 + s2 * 0.1479819860511658591_f64 as f32))))));
    let log2_e = 1.442695040888963407359924681001892137_f64 as f32;
    let mut log2_mantissa = log2_e * (2.0 * s + s * high_approx);
    if inverted {
        log2_mantissa = 1.0 - log2_mantissa;
    }
    exponent + log2_mantissa
}

fn ak_pow_f32(x: f32, y: f32) -> f32 {
    if y.is_nan() {
        return y;
    }
    if y == 0.0 {
        return 1.0;
    }
    if x == 0.0 {
        return 0.0;
    }
    if y == 1.0 {
        return x;
    }
    let y_as_int = y as i32;
    if y == y_as_int as f32 {
        let mut result = x;
        let mut i = 0;
        while (i as f32) < y.abs() - 1.0 {
            result *= x;
            i += 1;
        }
        if y < 0.0 {
            result = (1.0f64 / result as f64) as f32;
        }
        return result;
    }
    math::exp2((y * ak_log2_f32(x)) as f64) as f32
}

fn ak_log_f32(x: f32) -> f32 {
    math::log(x as f64) as f32
}

fn color_stop_step(previous_stop: &GradientStop, next_stop: &GradientStop, position: f32) -> f32 {
    if position < previous_stop.position {
        return 0.0;
    }
    if position > next_stop.position {
        return 1.0;
    }
    let stop_length = next_stop.position - previous_stop.position;
    if stop_length <= 0.0 {
        return 1.0;
    }
    let p = (position - previous_stop.position) / stop_length;
    let Some(transition_hint) = next_stop.transition_hint else {
        return p;
    };
    if transition_hint >= 1.0 {
        return 0.0;
    }
    if transition_hint <= 0.0 {
        return 1.0;
    }
    ak_pow_f32(p, ak_log_f32(0.5) / ak_log_f32(transition_hint))
}

fn unclamped(color: Color) -> UnclampedColor {
    UnclampedColor {
        red: f32::from(color.red()) / 255.0,
        green: f32::from(color.green()) / 255.0,
        blue: f32::from(color.blue()) / 255.0,
        alpha: f32::from(color.alpha()) / 255.0,
    }
}

/// As [`Color::mixed_with`].
fn mixed_unclamped_colors(from: UnclampedColor, to: UnclampedColor, weight: f32) -> UnclampedColor {
    // NB: The difference of two components can be out of the range of an f32.
    let mix = |from: f32, to: f32| (f64::from(from) + (f64::from(to) - f64::from(from)) * f64::from(weight)) as f32;
    let alpha = mix(from.alpha, to.alpha);
    let mix_premultiplied = |from_component: f32, to_component: f32| {
        if alpha == 0.0 {
            return 0.0;
        }
        mix(from_component * from.alpha, to_component * to.alpha) / alpha
    };
    UnclampedColor {
        red: mix_premultiplied(from.red, to.red),
        green: mix_premultiplied(from.green, to.green),
        blue: mix_premultiplied(from.blue, to.blue),
        alpha,
    }
}

fn is_outside_srgb_gamut(color: &UnclampedColor) -> bool {
    // NB: The conversion of a color at the edge of the gamut can land just outside of it.
    const TOLERANCE: f32 = 0.5 / 255.0;
    [color.red, color.green, color.blue]
        .iter()
        .any(|component| !(-TOLERANCE..=1.0 + TOLERANCE).contains(component))
}

fn replace_transition_hints_with_normal_color_stops(color_stop_list: &[GradientStop]) -> Vec<GradientStop> {
    let mut stops_with_replaced_transition_hints = Vec::new();

    let first_color_stop = &color_stop_list[0];
    // First color stop in the list should never have transition hint value
    assert!(first_color_stop.transition_hint.is_none());
    stops_with_replaced_transition_hints.push(GradientStop {
        color: first_color_stop.color,
        unclamped_color: first_color_stop.unclamped_color,
        position: first_color_stop.position,
        transition_hint: None,
    });

    // This loop replaces transition hints with five regular points, calculated using the
    // formula defined in the spec. After rendering using linear interpolation, this will
    // produce a result close enough to that obtained if the color of each point were calculated
    // using the non-linear formula from the spec.
    for i in 1..color_stop_list.len() {
        let color_stop = &color_stop_list[i];
        let Some(transition_hint) = color_stop.transition_hint else {
            stops_with_replaced_transition_hints.push(GradientStop {
                color: color_stop.color,
                unclamped_color: color_stop.unclamped_color,
                position: color_stop.position,
                transition_hint: None,
            });
            continue;
        };

        let previous_color_stop = &color_stop_list[i - 1];
        let next_color_stop = &color_stop_list[i];

        let distance_between_stops = next_color_stop.position - previous_color_stop.position;

        let transition_hint_relative_sampling_positions = [
            transition_hint * 0.33,
            transition_hint * 0.66,
            transition_hint,
            transition_hint + (1.0 - transition_hint) * 0.33,
            transition_hint + (1.0 - transition_hint) * 0.66,
        ];

        for transition_hint_relative_sampling_position in transition_hint_relative_sampling_positions {
            let position =
                previous_color_stop.position + transition_hint_relative_sampling_position * distance_between_stops;
            let value = color_stop_step(previous_color_stop, next_color_stop, position);
            let color = previous_color_stop.color.mixed_with(next_color_stop.color, value);
            stops_with_replaced_transition_hints.push(GradientStop {
                color,
                unclamped_color: mixed_unclamped_colors(
                    previous_color_stop.unclamped_color,
                    next_color_stop.unclamped_color,
                    value,
                ),
                position,
                transition_hint: None,
            });
        }

        stops_with_replaced_transition_hints.push(GradientStop {
            color: color_stop.color,
            unclamped_color: color_stop.unclamped_color,
            position: color_stop.position,
            transition_hint: None,
        });
    }

    stops_with_replaced_transition_hints
}

fn has_degenerate_repeat_length(resolved_color_stops: &ResolvedColorStopData) -> bool {
    resolved_color_stops
        .repeat_length
        .is_some_and(|repeat_length| !repeat_length.is_finite() || repeat_length <= 0.0)
}

fn normalize_degenerate_repeating_gradient(resolved_color_stops: &mut ResolvedColorStopData) {
    // INTEROP: The spec asks for the average color of the gradient, but other engines use the color of the last stop,
    //          and web platform tests expect it.
    //          https://drafts.csswg.org/css-images-3/#repeating-gradients
    let last_stop = *resolved_color_stops.list.last().expect("a gradient has a stop");
    resolved_color_stops.list = vec![
        GradientStop {
            position: 0.0,
            transition_hint: None,
            ..last_stop
        },
        GradientStop {
            position: 1.0,
            transition_hint: None,
            ..last_stop
        },
    ];
    resolved_color_stops.repeat_length = None;
    resolved_color_stops.repeating = false;
}

fn stop_range(resolved_color_stops: &ResolvedColorStopData) -> (f32, f32) {
    if let Some(length) = resolved_color_stops.repeat_length {
        return (resolved_color_stops.list[0].position, length);
    }
    let first = resolved_color_stops.list[0].position.min(0.0);
    let last = resolved_color_stops
        .list
        .last()
        .expect("a gradient has a stop")
        .position
        .max(1.0);
    (first, last - first)
}

fn normalized_color_stops(resolved_color_stops: &ResolvedColorStopData) -> (ColorStops, f32, f32) {
    let (first_stop_position, repeat_length) = stop_range(resolved_color_stops);
    let color_stops = to_color_stops(&resolved_color_stops.list, resolved_color_stops.repeating, |position| {
        (position - first_stop_position) / repeat_length
    });
    (color_stops, first_stop_position, repeat_length)
}

fn to_color_stops(
    color_stop_list: &[GradientStop],
    repeating: bool,
    mut to_position: impl FnMut(f32) -> f32,
) -> ColorStops {
    let is_wide_gamut = color_stop_list
        .iter()
        .any(|color_stop| is_outside_srgb_gamut(&color_stop.unclamped_color));
    let mut colors = Vec::with_capacity(color_stop_list.len());
    let mut unclamped_colors = Vec::new();
    let mut positions = Vec::with_capacity(color_stop_list.len());
    for color_stop in color_stop_list {
        let position = to_position(color_stop.position);
        if colors.last() == Some(&color_stop.color)
            && positions.last() == Some(&position)
            && (!is_wide_gamut || unclamped_colors.last() == Some(&color_stop.unclamped_color))
        {
            continue;
        }
        colors.push(color_stop.color);
        if is_wide_gamut {
            unclamped_colors.push(color_stop.unclamped_color);
        }
        positions.push(position);
    }
    ColorStops {
        colors,
        unclamped_colors,
        positions,
        repeating,
    }
}

/// The color a gradient has at `position`, between its stops `previous` and `next`, interpolated in the gradient's
/// interpolation space, from the same colors the painter interpolates.
fn color_between_stops(
    previous: &GradientStop,
    next: &GradientStop,
    position: f32,
    interpolation: &GradientInterpolation<'_>,
) -> (Color, UnclampedColor) {
    let distance = next.position - previous.position;
    let progress = if distance > 0.0 {
        ((position - previous.position) / distance).clamp(0.0, 1.0)
    } else {
        1.0
    };
    // NB: The painter interpolates the clamped colors where no stop is outside of the sRGB gamut.
    let is_wide_gamut =
        is_outside_srgb_gamut(&previous.unclamped_color) || is_outside_srgb_gamut(&next.unclamped_color);
    let color_of = |stop: &GradientStop| match is_wide_gamut {
        true => stop.unclamped_color,
        false => unclamped(stop.color),
    };
    let resolved = |color: UnclampedColor, percentage: f32| crate::css::color_interpolation::MixItem {
        color: crate::css::color_interpolation::ResolvedColor {
            color_type: crate::css::color_conversion::SRGB,
            components: [color.red, color.green, color.blue, color.alpha],
            missing: [false; 4],
            has_native_components: false,
        },
        percentage: f64::from(percentage * 100.0),
    };
    crate::css::color_interpolation::mix_colors(
        vec![
            resolved(color_of(previous), 1.0 - progress),
            resolved(color_of(next), progress),
        ],
        &interpolation.method,
        1.0,
    )
    .and_then(|mixed| resolve_stop_color(&mixed, interpolation.color_input))
    .unwrap_or_else(|| {
        (
            previous.color.mixed_with(next.color, progress),
            mixed_unclamped_colors(previous.unclamped_color, next.unclamped_color, progress),
        )
    })
}

/// The color of a stop, and the same color not clamped to the sRGB gamut.
fn resolve_stop_color(
    value: &StyleValueData,
    color_input: &ColorResolutionInput<'_>,
) -> Option<(Color, UnclampedColor)> {
    let rgba = to_color(value, color_input)?;
    let color = Color::from_rgba(rgba.r, rgba.g, rgba.b, rgba.a);
    let unclamped_color = to_unclamped_srgb(value, color_input).map_or_else(
        || unclamped(color),
        |[red, green, blue, alpha]| UnclampedColor {
            red,
            green,
            blue,
            alpha,
        },
    );
    Some((color, unclamped_color))
}

/// How a gradient interpolates between its stops, for computing a color between two of them.
struct GradientInterpolation<'a> {
    method: StyleValueData,
    color_input: &'a ColorResolutionInput<'a>,
}

impl<'a> GradientInterpolation<'a> {
    fn new(
        color_interpolation_method: &RetainedStyleValueData,
        color_syntax: u8,
        color_input: &'a ColorResolutionInput<'a>,
    ) -> Self {
        use crate::css::css_enums::rectangular_color_space;
        // NB: An omitted method is the one gradient_interpolation_method() gives the painter: sRGB for a gradient
        //     written with legacy colors only, and Oklab otherwise.
        let method =
            color_interpolation_method
                .optional_data()
                .cloned()
                .unwrap_or(StyleValueData::ColorInterpolationMethod {
                    is_polar: false,
                    color_space: if color_syntax == 0 {
                        rectangular_color_space::SRGB
                    } else {
                        rectangular_color_space::OKLAB
                    },
                    hue_interpolation_method: 0,
                });
        Self { method, color_input }
    }
}

/// Drops the stops of a non-repeating gradient that are below 0, putting a stop at 0 in their place, with the color the
/// gradient has there. A radial gradient paints nothing inside its center, but the painter would move such stops onto
/// it, colors and all.
fn clip_stops_below_zero(stops: Vec<GradientStop>, interpolation: &GradientInterpolation<'_>) -> Vec<GradientStop> {
    let edge_stop = |(color, unclamped_color): (Color, UnclampedColor), position: f32| GradientStop {
        color,
        unclamped_color,
        position,
        transition_hint: None,
    };
    let mut stops = stops;
    if stops.first().is_some_and(|stop| stop.position < 0.0) {
        stops = match stops.iter().position(|stop| stop.position >= 0.0) {
            Some(first_in_range) => {
                let edge = color_between_stops(&stops[first_in_range - 1], &stops[first_in_range], 0.0, interpolation);
                std::iter::once(edge_stop(edge, 0.0))
                    .chain(stops[first_in_range..].iter().copied())
                    .collect()
            }
            None => vec![GradientStop {
                position: 0.0,
                transition_hint: None,
                ..*stops.last().expect("a gradient has a stop")
            }],
        };
    }
    stops
}

fn resolve_color_stop_positions(
    color_stop_list: &[RetainedColorStop],
    color_input: &ColorResolutionInput<'_>,
    mut resolve_position_to_float: impl FnMut(&StyleValueData) -> f32,
    repeating: bool,
) -> ResolvedColorStopData {
    assert!(!color_stop_list.is_empty());

    let color_stop_length = |stop: &RetainedColorStop| if stop.second_position_value().is_some() { 2 } else { 1 };

    let mut resolved_color_stops: Vec<GradientStop> = Vec::new();
    for stop in color_stop_list {
        let (color, unclamped_color) = resolve_stop_color(stop.color_value(), color_input)
            .expect("a computed gradient stop color resolves in Rust");
        let resolved_stop = GradientStop {
            color,
            unclamped_color,
            position: f32::NAN,
            transition_hint: None,
        };
        for _ in 0..color_stop_length(stop) {
            resolved_color_stops.push(resolved_stop);
        }
    }

    // https://drafts.csswg.org/css-images-3/#color-stop-fixup
    // 1. If the first color stop does not have a position, set its position to 0%.
    if color_stop_list[0].position_value().is_none() {
        resolved_color_stops[0].position = 0.0;
    }
    //    If the last color stop does not have a position, set its position to 100%
    let last_stop = &color_stop_list[color_stop_list.len() - 1];
    if last_stop.second_position_value().is_none() && last_stop.position_value().is_none() {
        resolved_color_stops
            .last_mut()
            .expect("a non-empty stop list resolves to a non-empty list")
            .position = 1.0;
    }

    // 2. If a color stop or transition hint has a position that is less than the
    //    specified position of any color stop or transition hint before it in the list,
    //    set its position to be equal to the largest specified position of any color stop
    //    or transition hint before it.
    let mut max_previous_color_stop_or_hint = f32::NEG_INFINITY;
    let mut resolve_stop_position = |position: &StyleValueData| -> f32 {
        let resolved = resolve_position_to_float(position);
        let value = if resolved < max_previous_color_stop_or_hint {
            max_previous_color_stop_or_hint
        } else {
            resolved
        };
        max_previous_color_stop_or_hint = value;
        value
    };
    let mut resolved_index = 0;
    for stop in color_stop_list {
        if let Some(transition_hint) = stop.transition_hint_value() {
            resolved_color_stops[resolved_index].transition_hint = Some(resolve_stop_position(transition_hint));
        }
        if let Some(position) = stop.position_value() {
            resolved_color_stops[resolved_index].position = resolve_stop_position(position);
        }
        if let Some(second_position) = stop.second_position_value() {
            resolved_index += 1;
            resolved_color_stops[resolved_index].position = resolve_stop_position(second_position);
        }
        resolved_index += 1;
    }

    // 3. If any color stop still does not have a position, then, for each run of adjacent color stops
    //    without positions, set their positions so that they are evenly spaced between the preceding
    //    and following color stops with positions.
    // Note: Though not mentioned anywhere in the specification transition hints are counted as "color stops with positions".
    let color_stop_has_position =
        |color_stop: &GradientStop| color_stop.transition_hint.is_some() || color_stop.position.is_finite();
    let mut i = 1;
    while i < resolved_color_stops.len() - 1 {
        if !resolved_color_stops[i].position.is_finite() {
            let run_start = i - 1;
            let start_position = resolved_color_stops[i]
                .transition_hint
                .unwrap_or(resolved_color_stops[run_start].position);
            i += 1;
            while i < resolved_color_stops.len() - 1 && !color_stop_has_position(&resolved_color_stops[i]) {
                i += 1;
            }
            let run_end = i;
            let end_position = resolved_color_stops[run_end]
                .transition_hint
                .unwrap_or(resolved_color_stops[run_end].position);
            let spacing = (end_position - start_position) / (run_end - run_start) as f32;
            #[allow(clippy::needless_range_loop)]
            for j in (run_start + 1)..run_end {
                resolved_color_stops[j].position = start_position + (j - run_start) as f32 * spacing;
            }
        }
        i += 1;
    }

    // Determine the location of the transition hint as a percentage of the distance between the two color stops,
    // denoted as a number between 0 and 1, where 0 indicates the hint is placed right on the first color stop,
    // and 1 indicates the hint is placed right on the second color stop.
    for i in 1..resolved_color_stops.len() {
        let previous_position = resolved_color_stops[i - 1].position;
        let color_stop = &mut resolved_color_stops[i];
        if let Some(transition_hint) = color_stop.transition_hint {
            let stop_length = color_stop.position - previous_position;
            color_stop.transition_hint = Some(if stop_length > 0.0 {
                (transition_hint - previous_position) / stop_length
            } else {
                0.0
            });
        }
    }

    let repeat_length = repeating
        .then(|| resolved_color_stops[resolved_color_stops.len() - 1].position - resolved_color_stops[0].position);

    let mut resolved_color_stops = ResolvedColorStopData {
        list: resolved_color_stops,
        repeat_length,
        repeating,
    };
    if has_degenerate_repeat_length(&resolved_color_stops) {
        normalize_degenerate_repeating_gradient(&mut resolved_color_stops);
    }
    resolved_color_stops.list = replace_transition_hints_with_normal_color_stops(&resolved_color_stops.list);
    resolved_color_stops
}

fn stop_length_px(position: &StyleValueData, percentage_basis_px: f64) -> f64 {
    match position {
        StyleValueData::Length { value, unit } => {
            let ratio = crate::css::style_compute::LENGTH_UNIT_CANONICAL_PX_RATIOS[*unit as usize];
            assert!(ratio.is_finite(), "a computed gradient stop length is absolute");
            ratio * value
        }
        StyleValueData::Percentage { value } => value * 0.01 * percentage_basis_px,
        StyleValueData::Calculated { .. } => {
            crate::css::calc::resolve_calculated_length_without_context(position, percentage_basis_px)
                .expect("a computed gradient stop length resolves without context")
        }
        _ => unreachable!("a gradient stop position is a length, a percentage or a calculation"),
    }
}

fn angle_to_degrees(value: &StyleValueData) -> f64 {
    match value {
        StyleValueData::Angle { value, unit } => crate::css::calc::ANGLE_UNIT_CANONICAL_RATIOS[*unit as usize] * value,
        StyleValueData::Calculated { .. } => crate::css::calc::resolve_calculated_angle_without_context(value)
            .expect("a computed gradient angle resolves without context"),
        _ => unreachable!("a computed gradient angle is an angle or a calculation"),
    }
}

const ONE_TURN_DEGREES: f64 = 360.0;

fn stop_angle_fraction_of_turn(position: &StyleValueData) -> f32 {
    let degrees = match position {
        StyleValueData::Angle { value, unit } => crate::css::calc::ANGLE_UNIT_CANONICAL_RATIOS[*unit as usize] * value,
        StyleValueData::Percentage { value } => value * 0.01 * ONE_TURN_DEGREES,
        StyleValueData::Calculated { .. } => {
            crate::css::calc::resolve_calculated_angle_with_percentage_basis_without_context(position, ONE_TURN_DEGREES)
                .expect("a computed conic gradient stop angle resolves without context")
        }
        _ => unreachable!("a conic gradient stop position is an angle, a percentage or a calculation"),
    };
    (degrees / ONE_TURN_DEGREES) as f32
}

fn to_gfx_rectangular_color_space(color_space: u8) -> RectangularColorSpace {
    use crate::css::css_enums::rectangular_color_space;
    match color_space {
        rectangular_color_space::SRGB => RectangularColorSpace::Srgb,
        rectangular_color_space::SRGB_LINEAR => RectangularColorSpace::SrgbLinear,
        rectangular_color_space::DISPLAY_P3 => RectangularColorSpace::DisplayP3,
        rectangular_color_space::DISPLAY_P3_LINEAR => RectangularColorSpace::DisplayP3Linear,
        rectangular_color_space::A98_RGB => RectangularColorSpace::A98Rgb,
        rectangular_color_space::PROPHOTO_RGB => RectangularColorSpace::ProphotoRgb,
        rectangular_color_space::REC2020 => RectangularColorSpace::Rec2020,
        rectangular_color_space::LAB => RectangularColorSpace::Lab,
        rectangular_color_space::OKLAB => RectangularColorSpace::Oklab,
        rectangular_color_space::XYZ => RectangularColorSpace::Xyz,
        rectangular_color_space::XYZ_D50 => RectangularColorSpace::XyzD50,
        rectangular_color_space::XYZ_D65 => RectangularColorSpace::XyzD65,
        _ => unreachable!("a computed rectangular color space holds an unknown keyword"),
    }
}

fn to_gfx_polar_color_space(color_space: u8) -> PolarColorSpace {
    use crate::css::css_enums::polar_color_space;
    match color_space {
        polar_color_space::HSL => PolarColorSpace::Hsl,
        polar_color_space::HWB => PolarColorSpace::Hwb,
        polar_color_space::LCH => PolarColorSpace::Lch,
        polar_color_space::OKLCH => PolarColorSpace::Oklch,
        _ => unreachable!("a computed polar color space holds an unknown keyword"),
    }
}

fn to_gfx_hue_interpolation_method(hue_interpolation_method: u8) -> HueInterpolationMethod {
    use crate::css::css_enums::hue_interpolation_method;
    match hue_interpolation_method {
        hue_interpolation_method::SHORTER => HueInterpolationMethod::Shorter,
        hue_interpolation_method::LONGER => HueInterpolationMethod::Longer,
        hue_interpolation_method::INCREASING => HueInterpolationMethod::Increasing,
        hue_interpolation_method::DECREASING => HueInterpolationMethod::Decreasing,
        _ => unreachable!("a computed hue interpolation method holds an unknown keyword"),
    }
}

fn gradient_interpolation_method(
    color_interpolation_method: &RetainedStyleValueData,
    color_syntax: u8,
) -> GradientInterpolationMethod {
    match color_interpolation_method.optional_data() {
        Some(StyleValueData::ColorInterpolationMethod {
            is_polar: true,
            color_space,
            hue_interpolation_method,
        }) => GradientInterpolationMethod {
            interpolation_type: GradientInterpolationType::Polar,
            polar_color_space: to_gfx_polar_color_space(*color_space),
            hue_interpolation_method: to_gfx_hue_interpolation_method(*hue_interpolation_method),
            ..GradientInterpolationMethod::default()
        },
        Some(StyleValueData::ColorInterpolationMethod {
            is_polar: false,
            color_space,
            ..
        }) => GradientInterpolationMethod {
            interpolation_type: GradientInterpolationType::Rectangular,
            rectangular_color_space: to_gfx_rectangular_color_space(*color_space),
            ..GradientInterpolationMethod::default()
        },
        Some(_) => unreachable!("a gradient's interpolation method is a color interpolation method value"),
        None => GradientInterpolationMethod {
            interpolation_type: GradientInterpolationType::Rectangular,
            rectangular_color_space: if color_syntax == 0 {
                RectangularColorSpace::Srgb
            } else {
                RectangularColorSpace::Oklab
            },
            ..GradientInterpolationMethod::default()
        },
    }
}

#[derive(Clone, Copy)]
#[repr(u8)]
enum SideOrCorner {
    Top,
    Bottom,
    Left,
    Right,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

impl SideOrCorner {
    fn from_computed_value(value: u8) -> Self {
        match value {
            value if value == Self::Top as u8 => Self::Top,
            value if value == Self::Bottom as u8 => Self::Bottom,
            value if value == Self::Left as u8 => Self::Left,
            value if value == Self::Right as u8 => Self::Right,
            value if value == Self::TopLeft as u8 => Self::TopLeft,
            value if value == Self::TopRight as u8 => Self::TopRight,
            value if value == Self::BottomLeft as u8 => Self::BottomLeft,
            value if value == Self::BottomRight as u8 => Self::BottomRight,
            _ => unreachable!("a computed side-or-corner holds an unknown value"),
        }
    }
}

fn linear_gradient_angle_degrees(
    direction_value: Option<&StyleValueData>,
    side_or_corner: u8,
    gradient_type: u8,
    gradient_size: CssPixelSize,
) -> f32 {
    const GRADIENT_TYPE_WEBKIT: u8 = 1;
    if let Some(direction) = direction_value {
        let angle = angle_to_degrees(direction);
        // Note: With -webkit-linear-gradient, 0deg points to the right instead of top,
        // and the direction is reversed (counter-clockwise instead of clockwise)
        if gradient_type == GRADIENT_TYPE_WEBKIT {
            (90.0 - angle) as f32
        } else {
            angle as f32
        }
    } else {
        let corner_angle_degrees = || {
            math::atan2(gradient_size.height.to_double(), gradient_size.width.to_double()) * 180.0
                / std::f64::consts::PI
        };
        let angle = match SideOrCorner::from_computed_value(side_or_corner) {
            SideOrCorner::Top => 0.0,
            SideOrCorner::Bottom => 180.0,
            SideOrCorner::Left => 270.0,
            SideOrCorner::Right => 90.0,
            SideOrCorner::TopLeft => -corner_angle_degrees(),
            SideOrCorner::TopRight => corner_angle_degrees(),
            SideOrCorner::BottomLeft => corner_angle_degrees() + 180.0,
            SideOrCorner::BottomRight => -(corner_angle_degrees() + 180.0),
        };
        // Note: For unknowable reasons the angles are opposite on the -webkit- version
        if gradient_type == GRADIENT_TYPE_WEBKIT {
            (angle + 180.0) as f32
        } else {
            angle as f32
        }
    }
}

fn calculate_gradient_length(gradient_size: CssPixelSize, gradient_angle: f32) -> f32 {
    let real_angle = 90.0 - gradient_angle;
    let radians = real_angle * std::f32::consts::PI / 180.0;
    let sin_angle = math::sin(radians as f64) as f32;
    let cos_angle = math::cos(radians as f64) as f32;
    (gradient_size.height.to_float() * sin_angle).abs() + (gradient_size.width.to_float() * cos_angle).abs()
}

#[allow(clippy::too_many_arguments)]
fn resolve_linear_gradient_paint(
    color_stop_list: &[RetainedColorStop],
    direction_value: Option<&StyleValueData>,
    side_or_corner: u8,
    gradient_type: u8,
    repeating: bool,
    color_interpolation_method: &RetainedStyleValueData,
    color_syntax: u8,
    gradient_size: CssPixelSize,
    color_input: &ColorResolutionInput<'_>,
) -> LinearGradientData {
    let gradient_angle = linear_gradient_angle_degrees(direction_value, side_or_corner, gradient_type, gradient_size);
    let gradient_length_px = calculate_gradient_length(gradient_size, gradient_angle);

    let resolved_color_stops = resolve_color_stop_positions(
        color_stop_list,
        color_input,
        |position| (stop_length_px(position, gradient_length_px as f64) / gradient_length_px as f64) as f32,
        repeating,
    );
    let (color_stops, first_stop_position, repeat_length) = normalized_color_stops(&resolved_color_stops);
    LinearGradientData {
        gradient_angle,
        color_stops,
        first_stop_position,
        repeat_length,
        interpolation_method: gradient_interpolation_method(color_interpolation_method, color_syntax),
    }
}

#[allow(clippy::too_many_arguments)]
fn resolve_conic_gradient_paint(
    color_stop_list: &[RetainedColorStop],
    from_angle: &RetainedStyleValueData,
    position: &RetainedStyleValueData,
    repeating: bool,
    color_interpolation_method: &RetainedStyleValueData,
    color_syntax: u8,
    gradient_box: CssPixelRect,
    color_input: &ColorResolutionInput<'_>,
) -> (ConicGradientData, CssPixelPoint) {
    let resolved_color_stops =
        resolve_color_stop_positions(color_stop_list, color_input, stop_angle_fraction_of_turn, repeating);
    let (color_stops, first_stop_position, repeat_length) = normalized_color_stops(&resolved_color_stops);
    let start_angle = match from_angle.optional_data() {
        Some(from_angle) => angle_to_degrees(from_angle) as f32,
        None => 0.0,
    };
    let data = ConicGradientData {
        start_angle,
        color_stops,
        first_stop_position,
        repeat_length,
        interpolation_method: gradient_interpolation_method(color_interpolation_method, color_syntax),
    };
    (data, position_resolved(position.optional_data(), gradient_box))
}

#[allow(clippy::too_many_arguments)]
fn resolve_radial_gradient_paint(
    color_stop_list: &[RetainedColorStop],
    ending_shape: u8,
    size: &RetainedStyleValueData,
    position: &RetainedStyleValueData,
    repeating: bool,
    color_interpolation_method: &RetainedStyleValueData,
    color_syntax: u8,
    gradient_box: CssPixelRect,
    color_input: &ColorResolutionInput<'_>,
) -> (RadialGradientData, CssPixelPoint, CssPixelSize) {
    const ENDING_SHAPE_CIRCLE: u8 = 0;
    let center = position_resolved(position.optional_data(), gradient_box);
    let gradient_size = if ending_shape == ENDING_SHAPE_CIRCLE {
        let radius = resolve_circle_size(size.data(), center, gradient_box);
        CssPixelSize::new(radius, radius)
    } else {
        resolve_ellipse_size(size.data(), center, gradient_box)
    };

    // Start center, goes right to ending point, where the gradient line intersects the ending shape
    let mut resolved_color_stops = resolve_color_stop_positions(
        color_stop_list,
        color_input,
        |position| {
            (stop_length_px(position, gradient_size.width.to_double()) / gradient_size.width.to_float() as f64) as f32
        },
        repeating,
    );
    if !resolved_color_stops.repeating {
        let interpolation = GradientInterpolation::new(color_interpolation_method, color_syntax, color_input);
        resolved_color_stops.list = clip_stops_below_zero(resolved_color_stops.list, &interpolation);
    }
    let (color_stops, first_stop_position, repeat_length) = normalized_color_stops(&resolved_color_stops);
    // Shift by whole periods so the inner radius is nonnegative without changing the color at the center.
    let start = first_stop_position.rem_euclid(repeat_length);
    let data = RadialGradientData {
        color_stops,
        start_radius: start,
        end_radius: start + repeat_length,
        interpolation_method: gradient_interpolation_method(color_interpolation_method, color_syntax),
    };
    (data, center, gradient_size)
}

pub(crate) fn gradient_paint_value<'a>(
    image: &crate::painting::record::paint::background_resolution::LayerImageSource<'a>,
) -> Option<&'a StyleValueData> {
    let value = match image.value {
        StyleValueData::ImageSet { .. } => image.selected_image_value?,
        direct => direct,
    };
    value.is_generated_image().then_some(value)
}

pub(crate) fn resolve_gradient_paint(
    style: ComputedValuesView<'_>,
    gradient_value: &StyleValueData,
    tile_size: CssPixelSize,
) -> ResolvedGradientPaint {
    resolve_gradient_paint_with_input(gradient_value, tile_size, &crate::css::computed_color::for_style(style))
}

pub(crate) fn resolve_gradient_paint_with_input(
    gradient_value: &StyleValueData,
    tile_size: CssPixelSize,
    color_input: &ColorResolutionInput<'_>,
) -> ResolvedGradientPaint {
    let gradient_box = CssPixelRect::from_location_and_size(CssPixelPoint::default(), tile_size);
    match gradient_value {
        StyleValueData::LinearGradient(linear_gradient_payload) => {
            let LinearGradientPayload {
                has_direction_value,
                direction_value,
                side_or_corner,
                color_stop_list,
                gradient_type,
                repeating,
                color_interpolation_method,
                color_syntax,
            } = &**linear_gradient_payload;
            ResolvedGradientPaint::Linear(resolve_linear_gradient_paint(
                color_stop_list.as_slice(),
                has_direction_value.then(|| direction_value.data()),
                *side_or_corner,
                *gradient_type,
                *repeating,
                color_interpolation_method,
                *color_syntax,
                tile_size,
                color_input,
            ))
        }
        StyleValueData::ConicGradient(conic_gradient_payload) => {
            let ConicGradientPayload {
                from_angle,
                position,
                color_stop_list,
                repeating,
                color_interpolation_method,
                color_syntax,
            } = &**conic_gradient_payload;
            let (data, resolved_position) = resolve_conic_gradient_paint(
                color_stop_list.as_slice(),
                from_angle,
                position,
                *repeating,
                color_interpolation_method,
                *color_syntax,
                gradient_box,
                color_input,
            );
            ResolvedGradientPaint::Conic {
                data,
                position: resolved_position,
            }
        }
        StyleValueData::RadialGradient(radial_gradient_payload) => {
            let RadialGradientPayload {
                ending_shape,
                size,
                position,
                color_stop_list,
                repeating,
                color_interpolation_method,
                color_syntax,
                ..
            } = &**radial_gradient_payload;
            let (data, center, gradient_size) = resolve_radial_gradient_paint(
                color_stop_list.as_slice(),
                *ending_shape,
                size,
                position,
                *repeating,
                color_interpolation_method,
                *color_syntax,
                gradient_box,
                color_input,
            );
            ResolvedGradientPaint::Radial {
                data,
                center,
                size: gradient_size,
            }
        }
        // NB: An image() of a color is a gradient that has the color all over.
        StyleValueData::ColorImage { color } => {
            let color = to_color(color.data(), color_input).expect("a computed image() color resolves in Rust");
            let color = Color::from_rgba(color.r, color.g, color.b, color.a);
            ResolvedGradientPaint::Linear(LinearGradientData {
                gradient_angle: 0.0,
                color_stops: ColorStops {
                    colors: vec![color, color],
                    unclamped_colors: Vec::new(),
                    positions: vec![0.0, 1.0],
                    repeating: false,
                },
                first_stop_position: 0.0,
                repeat_length: 1.0,
                interpolation_method: GradientInterpolationMethod::default(),
            })
        }
        _ => unreachable!("resolve_gradient_paint takes a gradient style value"),
    }
}

pub(crate) fn record_gradient_fill<O: Observer>(
    recorder: &mut PaintRecorder<'_, O>,
    paint: &ResolvedGradientPaint,
    dest_rect: FloatRect,
    blend: Blend,
) {
    let converter = recorder.converter;
    record_resolved_gradient_fill(
        &mut recorder.recorder,
        converter,
        paint,
        dest_rect,
        blend,
        ForceDarkRole::Background,
    );
}

pub(crate) fn record_resolved_gradient_fill(
    recorder: &mut DisplayListRecorder,
    converter: DevicePixelConverter,
    paint: &ResolvedGradientPaint,
    dest_rect: FloatRect,
    blend: Blend,
    force_dark_role: ForceDarkRole,
) {
    match paint {
        ResolvedGradientPaint::Linear(data) => {
            recorder.fill_rect_with_linear_gradient(dest_rect, data, blend, force_dark_role);
        }
        ResolvedGradientPaint::Radial { data, center, size } => {
            let center = converter.float_device_point(*center);
            let size = converter.float_device_size(*size);
            recorder.fill_rect_with_radial_gradient(
                enclosing_int_rect(dest_rect),
                data,
                center,
                size,
                blend,
                force_dark_role,
            );
        }
        ResolvedGradientPaint::Conic { data, position } => {
            let position = converter.float_device_point(*position);
            recorder.fill_rect_with_conic_gradient(
                enclosing_int_rect(dest_rect),
                data,
                position,
                blend,
                force_dark_role,
            );
        }
    }
}
