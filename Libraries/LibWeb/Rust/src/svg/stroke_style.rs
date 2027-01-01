/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::css::computed_value_views::ComputedValuesView;
use crate::css::computed_value_views::LengthPercentageRef;
use crate::css::css_pixels::{CssPixels, FfiCssPixelSize};
use libgfx_rust::path::{Path, StrokeStyle};
use libgfx_rust::{AffineTransform, CapStyle, FloatPoint, JoinStyle};

/// The properties that shape the stroke of an SVG shape, in its user units.
pub(crate) struct SvgStrokeStyle {
    pub(crate) cap_style: CapStyle,
    pub(crate) join_style: JoinStyle,
    pub(crate) miter_limit: f32,
    pub(crate) width: f32,
    pub(crate) dash_array: Vec<f32>,
    pub(crate) dash_offset: f32,
    pub(crate) non_scaling_stroke: bool,
}

/// The space that a stroke is outlined in.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum StrokeSpace {
    /// The user space, where the lengths of the stroke are `length_scale` times what they are in its style.
    User { length_scale: f32 },
    /// The host coordinate space, which the transform maps the user space to.
    Host(AffineTransform),
}

impl StrokeSpace {
    pub(crate) const USER: Self = Self::User { length_scale: 1.0 };

    /// The space of a stroke with the non-scaling-stroke vector effect, where `user_to_host` maps the user space to
    /// the space of the outermost svg element, whose zoom is `zoom`.
    /// https://svgwg.org/svg2-draft/painting.html#PaintingVectorEffects
    pub(crate) fn of_non_scaling_stroke(user_to_host: AffineTransform, zoom: f32) -> Self {
        let [a, b, c, d] = [user_to_host.a(), user_to_host.b(), user_to_host.c(), user_to_host.d()].map(|v| v / zoom);
        let host = AffineTransform::new(a, b, c, d, 0.0, 0.0);
        if host.inverse().is_none() {
            return Self::USER;
        }
        // OPTIMIZATION: A transform that scales alike in all directions leaves a stroke's shape as it is, so there it's
        //               enough to scale its lengths.
        let (x_scale, y_scale) = (host.x_scale(), host.y_scale());
        let tolerance = x_scale * y_scale * 0.0001;
        if (x_scale * x_scale - y_scale * y_scale).abs() <= tolerance && (a * c + b * d).abs() <= tolerance {
            return Self::User {
                length_scale: 1.0 / (x_scale * y_scale).sqrt(),
            };
        }
        Self::Host(host)
    }

    /// The most that a length of the stroke measures in user space, relative to what it is in its style.
    pub(crate) fn greatest_length_scale(self) -> f32 {
        match self {
            Self::User { length_scale } => length_scale,
            Self::Host(host) => host.inverse().map_or(1.0, |inverse| {
                inverse.values[..4]
                    .iter()
                    .map(|value| value * value)
                    .sum::<f32>()
                    .sqrt()
            }),
        }
    }

    /// The outline of the stroke of `path`, which is in user space, as is the outline.
    pub(crate) fn outline(self, path: &Path, style: &StrokeStyle) -> Path {
        match self {
            Self::User { length_scale: 1.0 } => path.stroke_to_fill(style),
            Self::User { length_scale } => path.stroke_to_fill(&scale_stroke_lengths(style, length_scale)),
            Self::Host(host) => {
                let outline = path.copy_transformed(host.values).stroke_to_fill(style);
                outline.copy_transformed(host.inverse().unwrap_or_default().values)
            }
        }
    }

    /// Whether the stroke of `path` contains the point (`x`, `y`), which are both in user space.
    pub(crate) fn stroke_contains(self, path: &Path, style: &StrokeStyle, x: f32, y: f32) -> bool {
        match self {
            Self::User { length_scale: 1.0 } => path.stroke_contains(style, x, y),
            Self::User { length_scale } => path.stroke_contains(&scale_stroke_lengths(style, length_scale), x, y),
            Self::Host(host) => {
                let point = host.map_point(FloatPoint { x, y });
                path.copy_transformed(host.values)
                    .stroke_contains(style, point.x, point.y)
            }
        }
    }
}

fn scale_stroke_lengths(style: &StrokeStyle, scale: f32) -> StrokeStyle {
    StrokeStyle {
        thickness: style.thickness * scale,
        dash_array: style.dash_array.iter().map(|dash| dash * scale).collect(),
        dash_offset: style.dash_offset * scale,
        ..style.clone()
    }
}

/// The normalized diagonal of an SVG viewport of size `viewport`, which percentages of lengths that are neither
/// horizontal nor vertical, such as a stroke's width, resolve against.
/// https://svgwg.org/svg2-draft/coords.html#Units
pub(crate) fn percentage_basis(viewport: FfiCssPixelSize) -> CssPixels {
    if viewport.width == viewport.height {
        return viewport.width;
    }
    let sum_of_squares = viewport.width * viewport.width + viewport.height * viewport.height;
    CssPixels::nearest_value_for_f32(
        sum_of_squares
            .div_as_fraction(CssPixels::from_integer(2))
            .to_float()
            .sqrt(),
    )
}

/// The stroke properties of an SVG shape, with percentages resolved against the given basis.
pub(crate) fn svg_stroke_style_for_percentage_basis(
    style: &ComputedValuesView<'_>,
    basis: CssPixels,
) -> SvgStrokeStyle {
    use crate::css::css_enums::{stroke_linecap, stroke_linejoin, vector_effect};
    let svg = style.inherited_svg();
    let resolve = |handle: &crate::css::style_value::RetainedStyleValueData, default: f32| {
        LengthPercentageRef::of(handle).map_or(default, |value| value.to_px_without_rounding(basis) as f32)
    };

    let mut dash_array: Vec<f32> = svg
        .stroke_dasharray
        .as_slice()
        .iter()
        .map(|dash| {
            if dash.is_number {
                dash.number as f32
            } else {
                resolve(&dash.value, 0.0)
            }
        })
        .collect();
    if dash_array.len() % 2 == 1 {
        dash_array.extend_from_within(..);
    }
    if dash_array.iter().any(|value| *value < 0.0) || dash_array.iter().all(|value| *value == 0.0) {
        dash_array.clear();
    }

    SvgStrokeStyle {
        cap_style: match svg.stroke_linecap {
            stroke_linecap::ROUND => CapStyle::Round,
            stroke_linecap::SQUARE => CapStyle::Square,
            _ => CapStyle::Butt,
        },
        join_style: match svg.stroke_linejoin {
            stroke_linejoin::ROUND => JoinStyle::Round,
            stroke_linejoin::BEVEL => JoinStyle::Bevel,
            _ => JoinStyle::Miter,
        },
        miter_limit: svg.stroke_miterlimit,
        width: resolve(&svg.stroke_width, 1.0),
        dash_array,
        dash_offset: resolve(&svg.stroke_dashoffset, 0.0),
        non_scaling_stroke: style.svg_reset().vector_effect == vector_effect::NON_SCALING_STROKE,
    }
}
