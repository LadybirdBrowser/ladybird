/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Cached gradient knots have no placement transform. CSS gradients use box-relative shapes, premultiply and dither.
//! Path paint styles interpolate straight colors and omit dithering.

use crate::surfaces::gpu_composition::counters;
use crate::surfaces::gpu_painter::LeafFallback;
use crate::surfaces::image_textures::SampledImage;
use crate::surfaces::native_clips::affine_of;
use crate::surfaces::shape_draws::{PatternPaint, ShapeContext, ShapePaint, Shapes, blend_mode_of_operator, fill_rect};
use compositor_renderer::{
    AffineTransform, Color as GpuColor, ColorStop, Filter, Gradient, GradientDescription, GradientShape,
    HueInterpolation, Interpolation, InterpolationColorSpace, Point, Spread, Texture,
};
use libcompositing_rust::display_list::commands::{
    Canvas2DPaint, Canvas2DPaintKind, DisplayListDataSpan, DisplayListGradientColorStops,
    DisplayListGradientSpreadMethod, DisplayListPaintStyle, DisplayListPaintStyleType, OptionalColor,
    PaintConicGradient, PaintLinearGradient, PaintRadialGradient,
};
use libgfx_rust::{
    Color, FloatMatrix4x4, FloatRect, GradientInterpolationMethod, GradientInterpolationType, HueInterpolationMethod,
    IntRect, InterpolationColorSpace as SvgColorSpace, PolarColorSpace, RectangularColorSpace,
};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

const CACHE_BUDGET_BYTES: usize = 4 << 20;

/// The size of a texel of the data of a gradient, see gradient.wgsl of the renderer.
const TEXEL_BYTES: usize = 16;

/// An affine map (a, b, c, d, e, f): x' = a * x + c * y + e, y' = b * x + d * y + f.
type Affine = [f64; 6];

fn concat(second: Affine, first: Affine) -> Affine {
    let [a, b, c, d, e, f] = second;
    let [a1, b1, c1, d1, e1, f1] = first;
    [
        a * a1 + c * b1,
        b * a1 + d * b1,
        a * c1 + c * d1,
        b * c1 + d * d1,
        a * e1 + c * f1 + e,
        b * e1 + d * f1 + f,
    ]
}

fn translation(x: f64, y: f64) -> Affine {
    [1.0, 0.0, 0.0, 1.0, x, y]
}

/// The angle is in degrees. A sine or cosine with magnitude below 1/4096 counts as 0.
fn rotation(degrees: f32, x: f32, y: f32) -> Affine {
    let (sin, cos) = ak::math::sincos(degrees * (std::f32::consts::PI / 180.0));
    let snap = |value: f32| if value.abs() <= 1.0 / 4096.0 { 0.0 } else { value };
    let (sin, cos) = (snap(sin), snap(cos));
    [
        f64::from(cos),
        f64::from(sin),
        f64::from(-sin),
        f64::from(cos),
        f64::from(sin * y + (1.0 - cos) * x),
        f64::from(-sin * x + (1.0 - cos) * y),
    ]
}

pub enum Fill {
    Color(Color),
    Gradient(GradientFill),
    Pattern(PatternFill),
}

/// The raster of the tile of a pattern, and where its texels lie in the local space of a command.
pub struct PatternFill {
    texture: Texture,
    to_local: Affine,
    opacity: f32,
    repeat_x: bool,
    repeat_y: bool,
    filter: Filter,
}

/// A gradient that the cache made with the identity transform, and where it lies in the local space of a command.
pub struct GradientFill {
    gradient: Rc<Gradient>,
    to_local: Affine,
    opacity: f32,
}

impl Fill {
    pub fn opacity(&self) -> f32 {
        match self {
            Self::Color(_) => 1.0,
            Self::Gradient(gradient) => gradient.opacity,
            Self::Pattern(pattern) => pattern.opacity,
        }
    }

    pub fn draws_nothing(&self, blend_mode: compositor_renderer::BlendMode) -> bool {
        let source_over = blend_mode == compositor_renderer::BlendMode::SourceOver;
        match self {
            Self::Color(color) => color.alpha() == 0 && source_over,
            Self::Gradient(gradient) => (gradient.opacity.is_nan() || gradient.opacity <= 0.0) && source_over,
            Self::Pattern(pattern) => (pattern.opacity.is_nan() || pattern.opacity <= 0.0) && source_over,
        }
    }

    /// The same fill for a draw whose local space `local_to_command` maps to the space of the command. None where that
    /// map cannot be inverted.
    pub fn in_local_space(&self, local_to_command: libgfx_rust::AffineTransform) -> Option<Self> {
        let inverse = || {
            let [a, b, c, d, e, f] = local_to_command.values.map(f64::from);
            let determinant = a * d - b * c;
            let inverse = [
                d / determinant,
                -b / determinant,
                -c / determinant,
                a / determinant,
                (c * f - d * e) / determinant,
                (b * e - a * f) / determinant,
            ];
            (determinant != 0.0 && inverse.iter().all(|value| value.is_finite())).then_some(inverse)
        };
        Some(match self {
            Self::Color(color) => Self::Color(*color),
            Self::Gradient(fill) => Self::Gradient(GradientFill {
                gradient: fill.gradient.clone(),
                to_local: concat(inverse()?, fill.to_local),
                opacity: fill.opacity,
            }),
            Self::Pattern(fill) => Self::Pattern(PatternFill {
                texture: fill.texture.clone(),
                to_local: concat(inverse()?, fill.to_local),
                opacity: fill.opacity,
                repeat_x: fill.repeat_x,
                repeat_y: fill.repeat_y,
                filter: fill.filter,
            }),
        })
    }

    /// Dither starts at `dither_origin` in target pixels. A gradient takes no perspective.
    pub(super) fn paint(
        &self,
        gradients: &mut GradientCache,
        dither_origin: [i32; 2],
        matrix: Option<&FloatMatrix4x4>,
    ) -> Result<ShapePaint, LeafFallback> {
        let fill = match self {
            Self::Color(color) => return Ok(ShapePaint::Color(GpuColor::from_argb(color.0))),
            Self::Gradient(fill) => fill,
            Self::Pattern(pattern) => {
                let to_draw = match matrix {
                    None => pattern.to_local,
                    Some(matrix) => {
                        let m = affine_of(matrix).ok_or(LeafFallback::FlatPlane)?;
                        concat([m.a, m.b, m.c, m.d, m.e, m.f].map(f64::from), pattern.to_local)
                    }
                };
                let [a, b, c, d, e, f] = to_draw.map(|value| value as f32);
                return Ok(ShapePaint::Pattern(Rc::new(PatternPaint {
                    texture: pattern.texture.clone(),
                    transform: AffineTransform { a, b, c, d, e, f },
                    repeat_x: pattern.repeat_x,
                    repeat_y: pattern.repeat_y,
                    filter: pattern.filter,
                })));
            }
        };
        let to_draw = match matrix {
            None => fill.to_local,
            Some(matrix) => {
                let m = affine_of(matrix).ok_or(LeafFallback::FlatPlane)?;
                let to_pixels = [m.a, m.b, m.c, m.d, m.e, m.f].map(f64::from);
                concat(to_pixels, fill.to_local)
            }
        };
        Ok(ShapePaint::Gradient(gradients.place(
            &fill.gradient,
            to_draw,
            dither_origin,
        )))
    }
}

counters! {
#[derive(Clone, Copy, Debug)]
pub struct GradientCounters {
    pub hits: u64,
    pub misses: u64,
    pub evictions: u64,
    pub made_bytes: u64,
    pub making: Duration,
    pub placements: u64,
    pub placed_bytes: u64,
}
}

struct Entry {
    gradient: Rc<Gradient>,
    last_use: u64,
    bytes: usize,
}

#[derive(Default)]
pub struct GradientCache {
    entries: HashMap<Vec<u8>, Entry>,
    bytes: usize,
    uses: u64,
    pub counters: GradientCounters,
}

impl GradientCache {
    fn gradient(&mut self, spec: &Spec) -> Rc<Gradient> {
        let key = spec.key();
        self.uses += 1;
        if let Some(entry) = self.entries.get_mut(&key) {
            entry.last_use = self.uses;
            self.counters.hits += 1;
            return entry.gradient.clone();
        }
        self.counters.misses += 1;
        let start = Instant::now();
        let gradient = Rc::new(Gradient::new(&GradientDescription {
            shape: spec.shape,
            transform: AffineTransform::IDENTITY,
            spread: spec.spread,
            stops: &spec.stops,
            interpolation: spec.interpolation,
            linear_light: spec.linear_light,
            dither: spec.dither,
        }));
        self.counters.making += start.elapsed();
        let bytes = gradient.data_texels() * TEXEL_BYTES + key.len();
        self.counters.made_bytes += bytes as u64;
        self.bytes += bytes;
        self.entries.insert(
            key,
            Entry {
                gradient: gradient.clone(),
                last_use: self.uses,
                bytes,
            },
        );
        if self.bytes > CACHE_BUDGET_BYTES {
            self.evict();
        }
        gradient
    }

    fn place(&mut self, gradient: &Gradient, transform: Affine, dither_origin: [i32; 2]) -> Rc<Gradient> {
        let [a, b, c, d, e, f] = transform.map(|value| value as f32);
        let placed = gradient.with_transform(AffineTransform { a, b, c, d, e, f }, dither_origin);
        self.counters.placements += 1;
        self.counters.placed_bytes += (placed.data_texels() * TEXEL_BYTES) as u64;
        Rc::new(placed)
    }

    fn evict(&mut self) {
        let mut by_use: Vec<(u64, usize)> = self
            .entries
            .values()
            .map(|entry| (entry.last_use, entry.bytes))
            .collect();
        by_use.sort_unstable();
        let mut freed = 0;
        let mut oldest_kept = 0;
        for (last_use, bytes) in by_use {
            if self.bytes - freed <= CACHE_BUDGET_BYTES / 4 * 3 {
                oldest_kept = last_use;
                break;
            }
            freed += bytes;
            oldest_kept = last_use + 1;
        }
        let before = self.entries.len();
        self.entries.retain(|_, entry| entry.last_use >= oldest_kept);
        self.counters.evictions += (before - self.entries.len()) as u64;
        self.bytes = self.entries.values().map(|entry| entry.bytes).sum();
    }

    pub fn usage(&self) -> (usize, usize) {
        (self.entries.len(), self.bytes)
    }

    pub fn take_counters(&mut self) -> GradientCounters {
        std::mem::take(&mut self.counters)
    }
}

struct Spec {
    shape: GradientShape,
    spread: Spread,
    stops: Vec<ColorStop>,
    interpolation: Interpolation,
    linear_light: bool,
    dither: bool,
}

impl Spec {
    fn key(&self) -> Vec<u8> {
        let mut key = Vec::with_capacity(48 + self.stops.len() * 8);
        let floats = |key: &mut Vec<u8>, values: &[f32]| {
            for value in values {
                key.extend_from_slice(&value.to_bits().to_le_bytes());
            }
        };
        match self.shape {
            GradientShape::Linear { start, end } => {
                key.push(0);
                floats(&mut key, &[start.x, start.y, end.x, end.y]);
            }
            GradientShape::Radial { center, radius } => {
                key.push(1);
                floats(&mut key, &[center.x, center.y, radius]);
            }
            GradientShape::TwoPointConical {
                start_center,
                start_radius,
                end_center,
                end_radius,
            } => {
                key.push(2);
                floats(
                    &mut key,
                    &[
                        start_center.x,
                        start_center.y,
                        start_radius,
                        end_center.x,
                        end_center.y,
                        end_radius,
                    ],
                );
            }
            GradientShape::Conic {
                center,
                start_angle,
                end_angle,
            } => {
                key.push(3);
                floats(&mut key, &[center.x, center.y, start_angle, end_angle]);
            }
        }
        let interpolation = self.interpolation;
        key.extend_from_slice(&[
            self.spread as u8,
            interpolation.color_space as u8,
            interpolation.hue as u8,
            u8::from(interpolation.premultiplied),
            u8::from(self.linear_light),
            u8::from(self.dither),
        ]);
        for stop in &self.stops {
            floats(&mut key, &[stop.position]);
            let color = stop.color;
            key.extend_from_slice(&[color.red, color.green, color.blue, color.alpha]);
        }
        key
    }
}

/// The stops of a command: as many colors as positions, at least one.
fn stops_of(payload: &[u8], stops: DisplayListGradientColorStops) -> Result<Vec<ColorStop>, LeafFallback> {
    let span = |span: DisplayListDataSpan| {
        let start = span.offset as usize;
        payload
            .get(start..start + span.size as usize)
            .ok_or(LeafFallback::InvalidCommand)
    };
    let colors = span(stops.colors)?.as_chunks::<4>().0;
    let positions = span(stops.positions)?.as_chunks::<4>().0;
    if colors.is_empty() || colors.len() != positions.len() {
        return Err(LeafFallback::InvalidCommand);
    }
    Ok(colors
        .iter()
        .zip(positions)
        .map(|(color, position)| {
            ColorStop::new(
                f32::from_ne_bytes(*position),
                GpuColor::from_argb(u32::from_ne_bytes(*color)),
            )
        })
        .collect())
}

fn css_interpolation(method: GradientInterpolationMethod) -> Interpolation {
    use InterpolationColorSpace as Space;
    let (color_space, hue) = match method.interpolation_type {
        GradientInterpolationType::Rectangular => {
            let space = match method.rectangular_color_space {
                RectangularColorSpace::Srgb => Space::Srgb,
                RectangularColorSpace::SrgbLinear => Space::SrgbLinear,
                RectangularColorSpace::DisplayP3 => Space::DisplayP3,
                RectangularColorSpace::A98Rgb => Space::A98Rgb,
                RectangularColorSpace::ProphotoRgb => Space::ProphotoRgb,
                RectangularColorSpace::Rec2020 => Space::Rec2020,
                RectangularColorSpace::Lab => Space::Lab,
                RectangularColorSpace::Oklab
                | RectangularColorSpace::DisplayP3Linear
                | RectangularColorSpace::Xyz
                | RectangularColorSpace::XyzD50
                | RectangularColorSpace::XyzD65 => Space::Oklab,
            };
            (space, HueInterpolation::Shorter)
        }
        GradientInterpolationType::Polar => {
            let space = match method.polar_color_space {
                PolarColorSpace::Hsl => Space::Hsl,
                PolarColorSpace::Hwb => Space::Hwb,
                PolarColorSpace::Lch => Space::Lch,
                PolarColorSpace::Oklch => Space::Oklch,
            };
            let hue = match method.hue_interpolation_method {
                HueInterpolationMethod::Shorter => HueInterpolation::Shorter,
                HueInterpolationMethod::Longer => HueInterpolation::Longer,
                HueInterpolationMethod::Increasing => HueInterpolation::Increasing,
                HueInterpolationMethod::Decreasing => HueInterpolation::Decreasing,
            };
            (space, hue)
        }
    };
    Interpolation {
        color_space,
        hue,
        premultiplied: true,
    }
}

/// The fill of a CSS gradient whose shape is relative to the corner of the rect, under `to_rect`, which maps that
/// space to the space of the rect at the corner.
fn css_fill(
    gradients: &mut GradientCache,
    shape: GradientShape,
    spread: Spread,
    stops: Vec<ColorStop>,
    interpolation: Interpolation,
    to_local: Affine,
) -> Fill {
    // An opaque gradient of one color is that color. A flat fill preserves its exact levels where dithering could round them.
    let first = stops[0].color;
    if first.alpha == 255 && stops.iter().all(|stop| stop.color == first) {
        return Fill::Color(Color::from_rgba(first.red, first.green, first.blue, first.alpha));
    }
    let gradient = gradients.gradient(&Spec {
        shape,
        spread,
        stops,
        interpolation,
        linear_light: false,
        dither: true,
    });
    Fill::Gradient(GradientFill {
        gradient,
        to_local,
        opacity: 1.0,
    })
}

fn css_spread(stops: DisplayListGradientColorStops) -> Spread {
    if stops.repeating { Spread::Repeat } else { Spread::Pad }
}

/// A gradient with a backdrop blends with that opaque color inside its rect, and the result goes over the target.
fn fill_over_backdrop(
    context: &mut ShapeContext<'_>,
    rect: IntRect,
    fill: &Fill,
    blend_mode: compositor_renderer::BlendMode,
    backdrop: OptionalColor,
    antialias: bool,
    out: &mut Shapes,
) -> Result<(), LeafFallback> {
    let rect = to_float_rect(rect);
    if backdrop.has_value {
        let source_over = compositor_renderer::BlendMode::SourceOver;
        fill_rect(context, rect, &Fill::Color(backdrop.value), source_over, antialias, out)?;
    }
    fill_rect(context, rect, fill, blend_mode, antialias, out)
}

pub(super) fn linear(
    context: &mut ShapeContext<'_>,
    command: &PaintLinearGradient,
    payload: &[u8],
    out: &mut Shapes,
) -> Result<(), LeafFallback> {
    let rect = command.gradient_rect;
    if rect.width <= 0 || rect.height <= 0 {
        return Ok(());
    }
    let stops = stops_of(payload, command.color_stops)?;
    let interpolation = css_interpolation(command.interpolation_method);
    let (width, height) = (rect.width as f32, rect.height as f32);
    // A direction error at a hard stop can split a row or column between two colors.
    let axis = match command.gradient_angle.rem_euclid(360.0) {
        0.0 => Some((0.0, 1.0)),
        90.0 => Some((1.0, 0.0)),
        180.0 => Some((0.0, -1.0)),
        270.0 => Some((-1.0, 0.0)),
        _ => None,
    };
    let (sin, cos) = axis
        .filter(|_| stops.windows(2).any(|pair| pair[0].position == pair[1].position))
        .unwrap_or_else(|| ak::math::sincos(command.gradient_angle.to_radians()));
    let length = (width * sin).abs() + (height * cos).abs();
    let (dx, dy) = (sin * length, -cos * length);
    let first = command.first_stop_position - 0.5;
    let start = Point::new(width / 2.0 + dx * first, height / 2.0 + dy * first);
    let end = Point::new(
        start.x + dx * command.repeat_length,
        start.y + dy * command.repeat_length,
    );
    let shape = GradientShape::Linear { start, end };
    let to_local = translation(f64::from(rect.x), f64::from(rect.y));
    let fill = css_fill(
        context.gradients,
        shape,
        css_spread(command.color_stops),
        stops,
        interpolation,
        to_local,
    );
    let blend_mode = blend_mode_of_operator(command.compositing_and_blending_operator);
    fill_over_backdrop(
        context,
        rect,
        &fill,
        blend_mode,
        command.isolated_backdrop_color,
        false,
        out,
    )
}

fn degenerate_fill(stops: &[ColorStop], spread: Spread) -> Fill {
    let last = stops[stops.len() - 1].color;
    if spread == Spread::Pad || stops.len() == 1 {
        return Fill::Color(Color::from_rgba(last.red, last.green, last.blue, last.alpha));
    }
    // Integrate the premultiplied colors across one period, including the end colors.
    let mut sum = [0.0f64; 4];
    let mut add = |color: GpuColor, weight: f64| {
        let alpha = f64::from(color.alpha) / 255.0;
        for (total, channel) in sum.iter_mut().zip([color.red, color.green, color.blue, 255]) {
            *total += f64::from(channel) * alpha * weight;
        }
    };
    let mut position = 0.0;
    let mut color = stops[0].color;
    for stop in stops {
        let next = if stop.position.is_nan() {
            position
        } else {
            f64::from(stop.position).clamp(position, 1.0)
        };
        let weight = (next - position) / 2.0;
        add(color, weight);
        add(stop.color, weight);
        position = next;
        color = stop.color;
    }
    add(last, 1.0 - position);
    let alpha = sum[3];
    let channel = |value: f64| (value * 255.0 / alpha).round() as u8;
    Fill::Color(Color::from_rgba(
        channel(sum[0]),
        channel(sum[1]),
        channel(sum[2]),
        alpha.round() as u8,
    ))
}

pub(super) fn radial(
    context: &mut ShapeContext<'_>,
    command: &PaintRadialGradient,
    payload: &[u8],
    out: &mut Shapes,
) -> Result<(), LeafFallback> {
    let rect = command.rect;
    if rect.width <= 0 || rect.height <= 0 {
        return Ok(());
    }
    let stops = stops_of(payload, command.color_stops)?;
    let spread = css_spread(command.color_stops);
    let blend_mode = blend_mode_of_operator(command.compositing_and_blending_operator);
    if command.size.width <= 0 || command.size.height <= 0 {
        let fill = degenerate_fill(&stops, spread);
        return fill_over_backdrop(
            context,
            rect,
            &fill,
            blend_mode,
            command.isolated_backdrop_color,
            true,
            out,
        );
    }
    let interpolation = css_interpolation(command.interpolation_method);
    // The ellipse is a circle with the height as its radius, stretched along x by the width over the height.
    let (width, height) = (command.size.width as f32, command.size.height as f32);
    let center = translation(
        f64::from(command.center.x + rect.x),
        f64::from(command.center.y + rect.y),
    );
    let stretch = [f64::from(width) / f64::from(height), 0.0, 0.0, 1.0, 0.0, 0.0];
    let shape = GradientShape::Radial {
        center: Point::new(0.0, 0.0),
        radius: height,
    };
    let to_local = concat(center, stretch);
    let fill = css_fill(context.gradients, shape, spread, stops, interpolation, to_local);
    fill_over_backdrop(
        context,
        rect,
        &fill,
        blend_mode,
        command.isolated_backdrop_color,
        true,
        out,
    )
}

pub(super) fn conic(
    context: &mut ShapeContext<'_>,
    command: &PaintConicGradient,
    payload: &[u8],
    out: &mut Shapes,
) -> Result<(), LeafFallback> {
    let rect = command.rect;
    if rect.width <= 0 || rect.height <= 0 {
        return Ok(());
    }
    let stops = stops_of(payload, command.color_stops)?;
    let blend_mode = blend_mode_of_operator(command.compositing_and_blending_operator);
    let start_angle = command.first_stop_position * 360.0;
    let end_angle = (command.first_stop_position + command.repeat_length) * 360.0;
    if !(start_angle.is_finite() && end_angle.is_finite() && end_angle > start_angle && command.start_angle.is_finite())
    {
        let fill = degenerate_fill(&stops, Spread::Repeat);
        return fill_over_backdrop(
            context,
            rect,
            &fill,
            blend_mode,
            command.isolated_backdrop_color,
            true,
            out,
        );
    }
    let interpolation = css_interpolation(command.interpolation_method);
    let center = (
        (command.position.x + rect.x) as f32,
        (command.position.y + rect.y) as f32,
    );
    let shape = GradientShape::Conic {
        center: Point::new(command.position.x as f32, command.position.y as f32),
        start_angle,
        end_angle,
    };
    let to_local = concat(
        rotation(-90.0 + command.start_angle, center.0, center.1),
        translation(f64::from(rect.x), f64::from(rect.y)),
    );
    let fill = css_fill(context.gradients, shape, Spread::Repeat, stops, interpolation, to_local);
    fill_over_backdrop(
        context,
        rect,
        &fill,
        blend_mode,
        command.isolated_backdrop_color,
        true,
        out,
    )
}

/// The fill of a path whose paint style is a gradient, in the space of the bounds of the path.
pub(super) fn fill_of_paint_style(
    gradients: &mut GradientCache,
    style: &DisplayListPaintStyle,
    bounds: FloatRect,
    opacity: f32,
    payload: &[u8],
) -> Result<Fill, LeafFallback> {
    let shape = match style.paint_style_type {
        DisplayListPaintStyleType::LinearGradient => GradientShape::Linear {
            start: Point::new(style.linear_gradient_start_point.x, style.linear_gradient_start_point.y),
            end: Point::new(style.linear_gradient_end_point.x, style.linear_gradient_end_point.y),
        },
        DisplayListPaintStyleType::RadialGradient => GradientShape::TwoPointConical {
            start_center: Point::new(
                style.radial_gradient_start_center.x,
                style.radial_gradient_start_center.y,
            ),
            start_radius: style.radial_gradient_start_radius,
            end_center: Point::new(style.radial_gradient_end_center.x, style.radial_gradient_end_center.y),
            end_radius: style.radial_gradient_end_radius,
        },
        DisplayListPaintStyleType::Pattern | DisplayListPaintStyleType::None => {
            return Err(LeafFallback::InvalidCommand);
        }
    };
    let gradient_style = &style.gradient;
    // A gradient without stops paints nothing, as SVG says.
    if gradient_style.color_stops.colors.size == 0 && gradient_style.color_stops.positions.size == 0 {
        return Ok(Fill::Color(Color(0)));
    }
    let spread = match gradient_style.spread_method {
        DisplayListGradientSpreadMethod::Pad => Spread::Pad,
        DisplayListGradientSpreadMethod::Repeat => Spread::Repeat,
        DisplayListGradientSpreadMethod::Reflect => Spread::Reflect,
    };
    let stops = stops_of(payload, gradient_style.color_stops)?;
    let gradient = gradients.gradient(&Spec {
        shape,
        spread,
        stops,
        interpolation: Interpolation {
            color_space: InterpolationColorSpace::Srgb,
            hue: HueInterpolation::Shorter,
            premultiplied: false,
        },
        linear_light: gradient_style.color_space == SvgColorSpace::LinearRGB,
        dither: false,
    });
    let mut to_local = translation(f64::from(bounds.x), f64::from(bounds.y));
    if let Some(transform) = gradient_style.gradient_transform.get() {
        to_local = concat(to_local, transform.values.map(f64::from));
    }
    if opacity.is_nan() {
        return Err(LeafFallback::InvalidCommand);
    }
    let opacity = opacity.clamp(0.0, 1.0);
    Ok(Fill::Gradient(GradientFill {
        gradient,
        to_local,
        opacity,
    }))
}

/// The fill of a pattern: the raster of the tile maps onto the rect of the tile, under
/// the transform of the pattern, and repeats. `raster` is the raster of the tile that the GPU painted, which the replay
/// made just before the command.
pub(super) fn fill_of_pattern(
    style: &DisplayListPaintStyle,
    opacity: f32,
    raster: Option<&Texture>,
    missing_raster: &mut bool,
) -> Result<Fill, LeafFallback> {
    let tile = style.pattern_tile_rect;
    let scale = style.pattern_content_scale;
    let (width, height) = ((tile.width * scale.width).ceil(), (tile.height * scale.height).ceil());
    if opacity.is_nan() {
        return Err(LeafFallback::InvalidCommand);
    }
    // A pattern without a pixel paints nothing, as SVG says of a pattern without width or height.
    if !(width >= 1.0 && height >= 1.0) {
        return Ok(Fill::Color(Color(0)));
    }
    let Some(raster) = raster else {
        *missing_raster = true;
        return Ok(Fill::Color(Color(0)));
    };
    let texels_to_tile = [
        f64::from(tile.width / raster.width() as f32),
        0.0,
        0.0,
        f64::from(tile.height / raster.height() as f32),
        f64::from(tile.x),
        f64::from(tile.y),
    ];
    let to_local = match style.pattern_transform.get() {
        Some(transform) => concat(transform.values.map(f64::from), texels_to_tile),
        None => texels_to_tile,
    };
    if !to_local.iter().all(|value| value.is_finite()) {
        return Err(LeafFallback::InvalidCommand);
    }
    Ok(Fill::Pattern(PatternFill {
        texture: raster.clone(),
        to_local,
        opacity: opacity.clamp(0.0, 1.0),
        repeat_x: true,
        repeat_y: true,
        filter: Filter::Bilinear,
    }))
}

/// Canvas gradients interpolate straight sRGB, repeat their end colors and omit dithering. Paint opacity carries global alpha.
pub(super) fn canvas_fill(
    gradients: &mut GradientCache,
    paint: &Canvas2DPaint,
    payload: &[u8],
    global_alpha: f32,
    pattern: Option<&SampledImage>,
) -> Result<Fill, LeafFallback> {
    if global_alpha.is_nan() {
        return Err(LeafFallback::InvalidCommand);
    }
    let opacity = global_alpha.clamp(0.0, 1.0);
    let transparent = Fill::Color(Color(0));
    let point = |point: libgfx_rust::FloatPoint| Point::new(point.x, point.y);
    let (shape, to_local) = match paint.kind {
        Canvas2DPaintKind::Color => return Err(LeafFallback::InvalidCommand),
        Canvas2DPaintKind::Pattern => {
            let Some(image) = pattern else {
                let alpha = (opacity * 255.0).round() as u32;
                return Ok(Fill::Color(Color(alpha << 24)));
            };
            let to_local = paint
                .pattern_transform
                .get()
                .map_or(IDENTITY, |transform| transform.values.map(f64::from));
            if !to_local.iter().all(|value| value.is_finite()) {
                return Err(LeafFallback::InvalidCommand);
            }
            use libcompositing_rust::display_list::commands::Canvas2DPatternRepetition as Repetition;
            let repetition = paint.pattern_repetition;
            let [x, y] = image.texels_per_pixel.map(f64::from);
            let [a, b, c, d, tx, ty] = to_local;
            return Ok(Fill::Pattern(PatternFill {
                texture: image.texture.clone(),
                to_local: [a / x, b / x, c / y, d / y, tx, ty],
                opacity,
                repeat_x: matches!(repetition, Repetition::Repeat | Repetition::RepeatX),
                repeat_y: matches!(repetition, Repetition::Repeat | Repetition::RepeatY),
                filter: if paint.pattern_smoothing_disabled {
                    Filter::Nearest
                } else {
                    Filter::Bilinear
                },
            }));
        }
        Canvas2DPaintKind::LinearGradient => {
            if paint.start_point == paint.end_point {
                return Ok(transparent);
            }
            let shape = GradientShape::Linear {
                start: point(paint.start_point),
                end: point(paint.end_point),
            };
            (shape, IDENTITY)
        }
        Canvas2DPaintKind::RadialGradient => {
            if paint.start_point == paint.end_point && paint.start_radius == paint.end_radius {
                return Ok(transparent);
            }
            let shape = GradientShape::TwoPointConical {
                start_center: point(paint.start_point),
                start_radius: paint.start_radius,
                end_center: point(paint.end_point),
                end_radius: paint.end_radius,
            };
            (shape, IDENTITY)
        }
        Canvas2DPaintKind::ConicGradient => {
            let center = paint.start_point;
            let shape = GradientShape::Conic {
                center: point(center),
                start_angle: 0.0,
                end_angle: 360.0,
            };
            let degrees = paint.start_angle * (180.0 / std::f32::consts::PI);
            (shape, rotation(degrees, center.x, center.y))
        }
    };
    if paint.color_stops.colors.size == 0 {
        return Ok(transparent);
    }
    let stops = stops_of(payload, paint.color_stops)?;
    let gradient = gradients.gradient(&Spec {
        shape,
        spread: Spread::Pad,
        stops,
        interpolation: Interpolation {
            color_space: InterpolationColorSpace::Srgb,
            hue: HueInterpolation::Shorter,
            premultiplied: false,
        },
        linear_light: false,
        dither: false,
    });
    Ok(Fill::Gradient(GradientFill {
        gradient,
        to_local,
        opacity,
    }))
}

/// The fill of an image draw of `source` of the texture into `destination` with the opacity, as a pattern without
/// repeat. None where a side of the source has no length.
pub(super) fn image_fill(texture: &Texture, source: FloatRect, destination: FloatRect, opacity: f32) -> Option<Fill> {
    if !(source.width > 0.0 && source.height > 0.0) {
        return None;
    }
    let scale_x = f64::from(destination.width) / f64::from(source.width);
    let scale_y = f64::from(destination.height) / f64::from(source.height);
    let to_local = [
        scale_x,
        0.0,
        0.0,
        scale_y,
        f64::from(destination.x) - f64::from(source.x) * scale_x,
        f64::from(destination.y) - f64::from(source.y) * scale_y,
    ];
    to_local.iter().all(|value| value.is_finite()).then(|| {
        Fill::Pattern(PatternFill {
            texture: texture.clone(),
            to_local,
            opacity,
            repeat_x: false,
            repeat_y: false,
            filter: Filter::Bilinear,
        })
    })
}

const IDENTITY: Affine = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];

fn to_float_rect(rect: IntRect) -> FloatRect {
    FloatRect {
        x: rect.x as f32,
        y: rect.y as f32,
        width: rect.width as f32,
        height: rect.height as f32,
    }
}
