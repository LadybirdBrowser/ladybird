/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Where the interpolation is not linear in the drawn form, the curve between two stops gets more knots until mixing them meets `KNOT_TOLERANCE`.

use crate::color_space;
use crate::draw::Color;
use crate::geometry::invert_affine;
use crate::instance::LocalOrigin;
use crate::path::{AffineTransform, Point};
use ak::math::hypot;

/// A radius, a distance between centers or a difference of angles at or below this is zero.
const NEARLY_ZERO: f64 = 1.0 / 32768.0;

/// The largest difference between a mixed knot color and the exact color, in the range 0 to 1 of a channel.
const KNOT_TOLERANCE: f64 = 0.25 / 255.0;

const MAX_SUBDIVISION_DEPTH: u32 = 12;

/// A gradient with more knots draws nothing.
const MAX_KNOTS: usize = 1 << 18;

/// The texels before the knot positions, see gradient.wgsl.
pub(crate) const HEADER_TEXELS: usize = 3;

const MIN_RAMP_TEXELS: usize = 16;

const MAX_RAMP_TEXELS: usize = 256;

const RAMP_TOLERANCE: f64 = 1.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ColorStop {
    pub position: f32,
    pub color: Color,
}

impl ColorStop {
    pub const fn new(position: f32, color: Color) -> Self {
        Self { position, color }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum GradientShape {
    Linear {
        start: Point,
        end: Point,
    },
    Radial {
        center: Point,
        radius: f32,
    },
    /// A point gets the largest position where the circle goes through it with a nonnegative radius, or no color if none does.
    TwoPointConical {
        start_center: Point,
        start_radius: f32,
        end_center: Point,
        end_radius: f32,
    },
    /// The angle of a point around the center is in degrees from 0 to 360, from the positive x axis toward the positive y axis.
    Conic {
        center: Point,
        start_angle: f32,
        end_angle: f32,
    },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Spread {
    #[default]
    Pad,
    Repeat,
    Reflect,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum InterpolationColorSpace {
    #[default]
    Srgb,
    SrgbLinear,
    DisplayP3,
    A98Rgb,
    ProphotoRgb,
    Rec2020,
    Lab,
    Oklab,
    Lch,
    Oklch,
    Hsl,
    Hwb,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HueInterpolation {
    #[default]
    Shorter,
    Longer,
    Increasing,
    Decreasing,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Interpolation {
    pub color_space: InterpolationColorSpace,
    pub hue: HueInterpolation,
    /// If true, the colors are mixed with their alpha multiplied in. A hue is never multiplied.
    pub premultiplied: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct GradientDescription<'a> {
    pub shape: GradientShape,
    /// Maps gradient space to the local space of a shape or target pixels for `Draw::FillCoverage`. If it is not invertible, nothing is drawn.
    pub transform: AffineTransform,
    pub spread: Spread,
    /// Between two stops at the same position, the color changes at once. With no stops, nothing is drawn.
    pub stops: &'a [ColorStop],
    pub interpolation: Interpolation,
    /// If true, the stop colors are linear-light sRGB values, so each interpolated color is encoded with the sRGB
    /// transfer function before it is drawn.
    pub linear_light: bool,
    pub dither: bool,
}

pub struct Gradient {
    prepared: Prepared,
    /// The map from gradient space to field space, which `with_transform()` composes again, and the map from the space
    /// of the draws to field space, whose rows the texels hold in f32. None where the gradient draws nothing or one
    /// color.
    maps: Option<(Affine, Affine)>,
}

pub(crate) enum Prepared {
    Nothing,
    Solid([f32; 4]),
    /// The texels that the shaders read: a header, the knot positions and colors, and an optional ramp.
    Texels(Vec<[f32; 4]>),
}

impl Gradient {
    pub fn new(description: &GradientDescription<'_>) -> Self {
        match prepare(description) {
            Some((prepared, maps)) => Self { prepared, maps },
            None => Self {
                prepared: Prepared::Nothing,
                maps: None,
            },
        }
    }

    /// The pattern of a dither starts at the pixel `dither_origin` of the target instead of (0, 0).
    pub fn with_transform(&self, transform: AffineTransform, dither_origin: [i32; 2]) -> Self {
        let nothing = Self {
            prepared: Prepared::Nothing,
            maps: None,
        };
        let (Prepared::Texels(texels), Some((field_map, _))) = (&self.prepared, self.maps) else {
            return match self.prepared {
                Prepared::Solid(color) => Self {
                    prepared: Prepared::Solid(color),
                    maps: None,
                },
                _ => nothing,
            };
        };
        let Some(local_to_gradient) = invert_affine(&transform) else {
            return nothing;
        };
        let map = compose(&field_map, &local_to_gradient);
        if !map.iter().flatten().all(|value| value.is_finite()) {
            return nothing;
        }
        let mut texels = texels.clone();
        let rows = packed_rows(map, texels[0][3] as u32);
        for (row, values) in texels.iter_mut().zip(rows) {
            row[..3].copy_from_slice(&values);
        }
        // See gradient.wgsl. No field uses the last parameter.
        let [x, y] = dither_origin.map(|value| (8 - value.rem_euclid(8)) % 8);
        texels[2][3] = (x + 8 * y) as f32;
        Self {
            prepared: Prepared::Texels(texels),
            maps: Some((field_map, map)),
        }
    }

    pub fn knot_count(&self) -> usize {
        match &self.prepared {
            Prepared::Texels(texels) => texels[1][3] as usize,
            Prepared::Nothing | Prepared::Solid(_) => 0,
        }
    }

    pub fn data_texels(&self) -> usize {
        match &self.prepared {
            Prepared::Texels(texels) => texels.len(),
            Prepared::Nothing | Prepared::Solid(_) => 0,
        }
    }

    pub(crate) fn prepared(&self) -> &Prepared {
        &self.prepared
    }

    /// The first two rows of the texels of the gradient for draws in the local space at `origin`, which take the place
    /// of those of the texels. None where the texels have them already, or where the gradient has no texels.
    pub(crate) fn rows_from(&self, origin: LocalOrigin) -> Option<[[f32; 3]; 2]> {
        let (_, map) = self.maps?;
        let Prepared::Texels(texels) = &self.prepared else {
            return None;
        };
        (origin != LocalOrigin::ZERO).then(|| packed_rows(origin.rows(map), texels[0][3] as u32))
    }
}

impl std::fmt::Debug for Gradient {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut debug = formatter.debug_struct("Gradient");
        match &self.prepared {
            Prepared::Nothing => debug.field("draws", &"nothing"),
            Prepared::Solid(color) => debug.field("solid", color),
            Prepared::Texels(texels) => debug.field("knots", &self.knot_count()).field("texels", &texels.len()),
        }
        .finish()
    }
}

/// The kinds of fields, as gradient.wgsl numbers them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Linear = 0,
    Radial = 1,
    /// The start circle is at (0, 0) and the end circle at (1, 0), with the radii in the parameters.
    Conical = 2,
    Conic = 3,
}

type Affine = [[f64; 3]; 2];

struct Field {
    kind: Kind,
    map: Affine,
    params: [f64; 4],
}

enum Geometry {
    Field(Field),
    /// A shape that is too thin to keep its gradient, but keeps an edge: the first color inside, the last outside.
    Edge(Field),
    LastColor,
    Average,
}

struct Stop {
    position: f32,
    /// Not premultiplied, from 0 to 1.
    color: [f64; 4],
}

fn prepare(description: &GradientDescription<'_>) -> Option<(Prepared, Option<(Affine, Affine)>)> {
    let mut stops = normalized_stops(description.stops);
    let ramp = Ramp::new(description.interpolation, description.linear_light);
    let (first, last) = (stops.first()?, stops.last()?);
    if stops.len() == 1 {
        return Some((Prepared::Solid(ramp.solid(first.color)), None));
    }
    let local_to_gradient = invert_affine(&description.transform)?;
    let field = match geometry(description.shape, description.spread)? {
        Geometry::Field(field) => field,
        Geometry::Edge(field) => {
            let (first, last) = (first.color, last.color);
            stops = vec![
                Stop {
                    position: 0.0,
                    color: first,
                },
                Stop {
                    position: 1.0,
                    color: first,
                },
                Stop {
                    position: 1.0,
                    color: last,
                },
            ];
            field
        }
        Geometry::LastColor => return Some((Prepared::Solid(ramp.solid(last.color)), None)),
        Geometry::Average => return Some((Prepared::Solid(ramp.solid(average_color(&stops))), None)),
    };
    let map = compose(&field.map, &local_to_gradient);
    if !map.iter().flatten().all(|value| value.is_finite()) {
        return None;
    }
    let knots = ramp.knots(&stops)?;
    // Unpremultiplied sRGB colors without a dither are mixed, then rounded to 8 bits and premultiplied as the colors of
    // solid fills are.
    let eight_bit = !ramp.premultiplied && ramp.is_linear() && !description.dither;
    let samples = ramp_texels(&knots, !ramp.premultiplied);
    let flags = field.kind as u32
        | (description.spread as u32) << 2
        | u32::from(!ramp.premultiplied) << 4
        | u32::from(description.dither) << 5
        | u32::from(eight_bit) << 6
        | samples
            .as_ref()
            .map_or(0, |samples| RAMP | (samples.len() as u32) << RAMP_SHIFT);
    let ramp_length = samples.as_ref().map_or(0, Vec::len);
    let mut texels = Vec::with_capacity(HEADER_TEXELS + knots.len().div_ceil(4) + knots.len() + ramp_length);
    let [[a, b, c], [d, e, f]] = packed_rows(map, flags);
    texels.push([a, b, c, flags as f32]);
    texels.push([d, e, f, knots.len() as f32]);
    texels.push(field.params.map(|value| value as f32));
    for chunk in knots.chunks(4) {
        let last = chunk[chunk.len() - 1].position;
        texels.push(std::array::from_fn(|i| chunk.get(i).map_or(last, |knot| knot.position)));
    }
    texels.extend(knots.iter().map(|knot| knot.color));
    texels.extend(samples.into_iter().flatten());
    Some((Prepared::Texels(texels), Some((field.map, map))))
}

/// Packs the offset of a diagonal repeating linear gradient in its unused second row.
fn packed_rows(map: Affine, flags: u32) -> [[f32; 3]; 2] {
    let mut rows = map.map(|row| row.map(|value| value as f32));
    if flags & 15 == (Spread::Repeat as u32) << 2 {
        let [a, b, _] = rows[0];
        let offset = (map[0][2] / map[0][0]) as f32;
        rows[1] = if a.is_finite() && a != 0.0 && a.abs() == b.abs() && offset.is_finite() {
            [offset, 0.0, 1.0]
        } else {
            [0.0; 3]
        };
    }
    rows
}

/// The flag of a gradient whose knots have a ramp after their colors, see gradient.wgsl, and where the flags hold the
/// number of its texels.
const RAMP: u32 = 128;
const RAMP_SHIFT: u32 = 8;

/// Of several knots at one position, the last one is at or before it.
fn knot_color(knots: &[Knot], t: f64) -> [f64; 4] {
    let low = knots.partition_point(|knot| f64::from(knot.position) <= t);
    let color = |knot: &Knot| knot.color.map(f64::from);
    if low == 0 {
        return color(&knots[0]);
    }
    if low == knots.len() {
        return color(&knots[low - 1]);
    }
    let (start, end) = (&knots[low - 1], &knots[low]);
    let fraction = (t - f64::from(start.position)) / (f64::from(end.position) - f64::from(start.position));
    let (from, to) = (color(start), color(end));
    std::array::from_fn(|i| from[i] + (to[i] - from[i]) * fraction)
}

/// The ramp has the fewest texels that keep its error at every knot within `RAMP_TOLERANCE`. None if no ramp within the size limit does.
fn ramp_texels(knots: &[Knot], unpremultiplied: bool) -> Option<Vec<[f32; 4]>> {
    let premultiplied = |color: [f64; 4]| {
        if unpremultiplied {
            [color[0] * color[3], color[1] * color[3], color[2] * color[3], color[3]]
        } else {
            color
        }
    };
    let mut length = MIN_RAMP_TEXELS;
    while length <= MAX_RAMP_TEXELS {
        let step = 1.0 / (length - 1) as f64;
        let samples: Vec<[f64; 4]> = (0..length)
            .map(|index| knot_color(knots, index as f64 * step))
            .collect();
        let within = knots.iter().all(|knot| {
            let t = f64::from(knot.position).clamp(0.0, 1.0);
            let x = t / step;
            let index = (x.floor() as usize).min(length - 2);
            let fraction = x - index as f64;
            let (from, to) = (samples[index], samples[index + 1]);
            let mixed: [f64; 4] = std::array::from_fn(|i| from[i] + (to[i] - from[i]) * fraction);
            let (exact, mixed) = (premultiplied(knot.color.map(f64::from)), premultiplied(mixed));
            (0..4).all(|i| (exact[i] - mixed[i]).abs() * 255.0 <= RAMP_TOLERANCE)
        });
        if within {
            return Some(samples.iter().map(|color| color.map(|value| value as f32)).collect());
        }
        length *= 2;
    }
    None
}

/// Positions become no smaller than the one before (or 0) and no larger than 1. NaN takes the position before.
fn normalized_stops(stops: &[ColorStop]) -> Vec<Stop> {
    let mut previous = 0.0f32;
    stops
        .iter()
        .map(|stop| {
            let position = if stop.position.is_nan() {
                previous
            } else {
                stop.position.clamp(previous, 1.0)
            };
            previous = position;
            let channel = |value: u8| f64::from(value) / 255.0;
            let color = stop.color;
            Stop {
                position,
                color: [
                    channel(color.red),
                    channel(color.green),
                    channel(color.blue),
                    channel(color.alpha),
                ],
            }
        })
        .collect()
}

/// The mean color over positions 0 to 1, where the first and the last color go on to the ends. Not premultiplied.
fn average_color(stops: &[Stop]) -> [f64; 4] {
    let mut sum = [0.0; 4];
    let mut add = |color: [f64; 4], weight: f64| {
        for (total, channel) in sum.iter_mut().zip(color) {
            *total += channel * weight;
        }
    };
    let (first, last) = (&stops[0], &stops[stops.len() - 1]);
    add(first.color, f64::from(first.position));
    for pair in stops.windows(2) {
        let length = f64::from(pair[1].position - pair[0].position);
        add(pair[0].color, length / 2.0);
        add(pair[1].color, length / 2.0);
    }
    add(last.color, 1.0 - f64::from(last.position));
    sum
}

fn geometry(shape: GradientShape, spread: Spread) -> Option<Geometry> {
    // A gradient that is squashed to nothing has, in the limit, the last color where it pads, and the average color where it repeats.
    let degenerate = || {
        if spread == Spread::Pad {
            Geometry::LastColor
        } else {
            Geometry::Average
        }
    };
    match shape {
        GradientShape::Linear { start, end } => {
            let (start, end) = (to_f64(start)?, to_f64(end)?);
            let direction = [end[0] - start[0], end[1] - start[1]];
            let length = hypot(direction[0], direction[1]);
            if !length.is_finite() {
                return None;
            }
            if length <= NEARLY_ZERO {
                return Some(degenerate());
            }
            Some(Geometry::Field(Field {
                kind: Kind::Linear,
                map: to_unit_segment(start, direction),
                params: [0.0; 4],
            }))
        }
        GradientShape::Radial { center, radius } => {
            let (center, radius) = (to_f64(center)?, f64::from(radius));
            if !(radius >= 0.0 && radius.is_finite()) {
                return None;
            }
            if radius <= NEARLY_ZERO {
                return Some(degenerate());
            }
            Some(Geometry::Field(radial(center, radius, 1.0, 0.0)))
        }
        GradientShape::TwoPointConical {
            start_center,
            start_radius,
            end_center,
            end_radius,
        } => {
            let (start, end) = (to_f64(start_center)?, to_f64(end_center)?);
            let (start_radius, end_radius) = (f64::from(start_radius), f64::from(end_radius));
            if !(start_radius >= 0.0 && end_radius >= 0.0 && start_radius.is_finite() && end_radius.is_finite()) {
                return None;
            }
            let direction = [end[0] - start[0], end[1] - start[1]];
            let distance = hypot(direction[0], direction[1]);
            if !distance.is_finite() {
                return None;
            }
            let growth = end_radius - start_radius;
            if distance <= NEARLY_ZERO {
                if growth.abs() <= NEARLY_ZERO {
                    if spread == Spread::Pad && end_radius > NEARLY_ZERO {
                        return Some(Geometry::Edge(radial(start, end_radius, 1.0, 0.0)));
                    }
                    return Some(degenerate());
                }
                if start_radius <= NEARLY_ZERO {
                    return Some(Geometry::Field(radial(start, end_radius, 1.0, 0.0)));
                }
                let field = radial(start, growth.abs(), growth.signum(), -start_radius / growth);
                return Some(Geometry::Field(field));
            }
            // In units of the distance between the centers.
            let start_radius = start_radius / distance;
            let growth = growth / distance;
            Some(Geometry::Field(Field {
                kind: Kind::Conical,
                map: to_unit_segment(start, direction),
                params: [start_radius, growth, 1.0 - growth * growth, 0.0],
            }))
        }
        GradientShape::Conic {
            center,
            start_angle,
            end_angle,
        } => {
            let center = to_f64(center)?;
            let (start_angle, end_angle) = (f64::from(start_angle), f64::from(end_angle));
            if !(start_angle.is_finite() && end_angle.is_finite()) || start_angle > end_angle {
                return None;
            }
            let translation = [[1.0, 0.0, -center[0]], [0.0, 1.0, -center[1]]];
            if end_angle - start_angle <= NEARLY_ZERO {
                if spread == Spread::Pad && end_angle > NEARLY_ZERO {
                    return Some(Geometry::Edge(Field {
                        kind: Kind::Conic,
                        map: translation,
                        params: [0.0, 360.0 / end_angle, 0.0, 0.0],
                    }));
                }
                return Some(degenerate());
            }
            Some(Geometry::Field(Field {
                kind: Kind::Conic,
                map: translation,
                params: [-start_angle / 360.0, 360.0 / (end_angle - start_angle), 0.0, 0.0],
            }))
        }
    }
}

fn to_f64(point: Point) -> Option<[f64; 2]> {
    (point.x.is_finite() && point.y.is_finite()).then_some([f64::from(point.x), f64::from(point.y)])
}

fn to_unit_segment(start: [f64; 2], direction: [f64; 2]) -> Affine {
    let [dx, dy] = direction;
    let length_squared = dx * dx + dy * dy;
    let rows = [[dx, dy], [-dy, dx]];
    rows.map(|[a, b]| {
        let (a, b) = (a / length_squared, b / length_squared);
        [a, b, -(a * start[0] + b * start[1])]
    })
}

fn radial(center: [f64; 2], unit: f64, scale: f64, bias: f64) -> Field {
    Field {
        kind: Kind::Radial,
        map: [
            [1.0 / unit, 0.0, -center[0] / unit],
            [0.0, 1.0 / unit, -center[1] / unit],
        ],
        params: [scale, bias, 0.0, 0.0],
    }
}

fn compose(second: &Affine, first: &Affine) -> Affine {
    second.map(|row| {
        [
            row[0] * first[0][0] + row[1] * first[1][0],
            row[0] * first[0][1] + row[1] * first[1][1],
            row[0] * first[0][2] + row[1] * first[1][2] + row[2],
        ]
    })
}

struct Knot {
    position: f32,
    color: [f32; 4],
}

struct Interval {
    from: [f64; 4],
    to: [f64; 4],
}

struct Ramp {
    space: InterpolationColorSpace,
    hue_method: HueInterpolation,
    hue_index: Option<usize>,
    premultiplied: bool,
    linear_light: bool,
}

impl Ramp {
    fn new(interpolation: Interpolation, linear_light: bool) -> Self {
        Self {
            space: interpolation.color_space,
            hue_method: interpolation.hue,
            hue_index: color_space::hue_index(interpolation.color_space),
            premultiplied: interpolation.premultiplied,
            linear_light,
        }
    }

    /// The shader premultiplies a straight knot color after mixing it.
    fn is_linear(&self) -> bool {
        self.space == InterpolationColorSpace::Srgb && !self.linear_light
    }

    fn knots(&self, stops: &[Stop]) -> Option<Vec<Knot>> {
        let mut knots = Vec::with_capacity(stops.len());
        for (index, pair) in stops.windows(2).enumerate() {
            let interval = self.interval(&pair[0], &pair[1]);
            if index == 0 {
                knots.push(self.knot(&interval, 0.0, pair[0].position, 0.0));
            }
            let (from, to) = (pair[0].position, pair[1].position);
            if from < to && !self.is_linear() {
                let start = self.color(&interval, 0.0);
                let end = self.color(&interval, 1.0);
                let mut part = Part {
                    ramp: self,
                    interval: &interval,
                    from,
                    to,
                    knots: &mut knots,
                };
                part.subdivide((0.0, start), (1.0, end), 0);
            } else {
                knots.push(self.knot(&interval, 1.0, from, to));
            }
            if knots.len() > MAX_KNOTS {
                return None;
            }
        }
        // Of three or more knots at one position, only the first and the last are ever mixed.
        let mut kept: Vec<Knot> = Vec::with_capacity(knots.len());
        for knot in knots {
            let length = kept.len();
            if length >= 2 && kept[length - 1].position == knot.position && kept[length - 2].position == knot.position {
                kept[length - 1] = knot;
            } else {
                kept.push(knot);
            }
        }
        Some(kept)
    }

    fn knot(&self, interval: &Interval, u: f64, from: f32, to: f32) -> Knot {
        Knot {
            position: position_between(from, to, u),
            color: self.color(interval, u).map(|value| value as f32),
        }
    }

    fn interval(&self, from: &Stop, to: &Stop) -> Interval {
        let convert = |stop: &Stop| {
            let [red, green, blue, _] = stop.color;
            color_space::from_srgb(self.space, [red, green, blue])
        };
        let (mut start, mut end) = (convert(from), convert(to));
        if let Some(hue) = self.hue_index {
            // A powerless hue takes the hue of the other end, so that a gray mixes with a color in that color's hue.
            let start_powerless = color_space::hue_is_powerless(self.space, start);
            let end_powerless = color_space::hue_is_powerless(self.space, end);
            if start_powerless && !end_powerless {
                start[hue] = end[hue];
            } else if end_powerless && !start_powerless {
                end[hue] = start[hue];
            }
            fix_hues(&mut start[hue], &mut end[hue], self.hue_method);
        }
        Interval {
            from: self.premultiply([start[0], start[1], start[2], from.color[3]]),
            to: self.premultiply([end[0], end[1], end[2], to.color[3]]),
        }
    }

    fn premultiply(&self, color: [f64; 4]) -> [f64; 4] {
        if !self.premultiplied {
            return color;
        }
        let alpha = color[3];
        std::array::from_fn(|i| {
            if i == 3 || Some(i) == self.hue_index {
                color[i]
            } else {
                color[i] * alpha
            }
        })
    }

    fn color(&self, interval: &Interval, u: f64) -> [f64; 4] {
        let mixed: [f64; 4] = std::array::from_fn(|i| interval.from[i] + (interval.to[i] - interval.from[i]) * u);
        let alpha = mixed[3];
        let mut components = [mixed[0], mixed[1], mixed[2]];
        if self.premultiplied {
            for (i, component) in components.iter_mut().enumerate() {
                if Some(i) != self.hue_index {
                    *component = if alpha > 0.0 { *component / alpha } else { 0.0 };
                }
            }
        }
        let rgb = color_space::to_srgb(self.space, components);
        self.output(rgb, alpha)
    }

    fn encoded(&self, channel: f64) -> f64 {
        let channel = if self.linear_light {
            color_space::linear_to_srgb(channel)
        } else {
            channel
        };
        channel.clamp(0.0, 1.0)
    }

    fn output(&self, rgb: [f64; 3], alpha: f64) -> [f64; 4] {
        let scale = if self.premultiplied { alpha } else { 1.0 };
        let [red, green, blue] = rgb.map(|channel| self.encoded(channel) * scale);
        [red, green, blue, alpha]
    }

    /// A color that the gradient has everywhere, premultiplied and then rounded to 8 bits per channel. For a color of
    /// 8-bit channels, this is the premultiplied color of a solid fill.
    fn solid(&self, color: [f64; 4]) -> [f32; 4] {
        let alpha = color[3].clamp(0.0, 1.0);
        let level = |value: f64| ((value * 255.0).round() / 255.0) as f32;
        let [red, green, blue] = [color[0], color[1], color[2]].map(|channel| level(self.encoded(channel) * alpha));
        [red, green, blue, level(alpha)]
    }
}

struct Part<'a> {
    ramp: &'a Ramp,
    interval: &'a Interval,
    from: f32,
    to: f32,
    knots: &'a mut Vec<Knot>,
}

impl Part<'_> {
    /// Adds the knots after `start` up to and with `end`. Each pair is (u, color). A part is split in half while the
    /// chord between its ends is too far from the curve at a quarter, the middle or three quarters of it.
    fn subdivide(&mut self, start: (f64, [f64; 4]), end: (f64, [f64; 4]), depth: u32) {
        let (u0, c0) = start;
        let (u1, c1) = end;
        let at = |fraction: f64| self.ramp.color(self.interval, u0 + (u1 - u0) * fraction);
        let middle = at(0.5);
        let error = [(0.25, at(0.25)), (0.5, middle), (0.75, at(0.75))]
            .iter()
            .flat_map(|(fraction, exact)| (0..4).map(move |i| (exact[i] - (c0[i] + (c1[i] - c0[i]) * fraction)).abs()))
            .fold(0.0, f64::max);
        if error > KNOT_TOLERANCE && depth < MAX_SUBDIVISION_DEPTH && self.knots.len() <= MAX_KNOTS {
            let middle = ((u0 + u1) / 2.0, middle);
            self.subdivide(start, middle, depth + 1);
            self.subdivide(middle, end, depth + 1);
            return;
        }
        self.knots.push(Knot {
            position: position_between(self.from, self.to, u1),
            color: c1.map(|value| value as f32),
        });
    }
}

fn position_between(from: f32, to: f32, u: f64) -> f32 {
    (f64::from(from) + (f64::from(to) - f64::from(from)) * u) as f32
}

fn fix_hues(start: &mut f64, end: &mut f64, method: HueInterpolation) {
    let delta = *end - *start;
    match method {
        HueInterpolation::Shorter => {
            if delta > 180.0 {
                *start += 360.0;
            } else if delta < -180.0 {
                *end += 360.0;
            }
        }
        HueInterpolation::Longer => {
            if 0.0 < delta && delta < 180.0 {
                *start += 360.0;
            } else if -180.0 < delta && delta <= 0.0 {
                *end += 360.0;
            }
        }
        HueInterpolation::Increasing => {
            if delta < 0.0 {
                *end += 360.0;
            }
        }
        HueInterpolation::Decreasing => {
            if delta > 0.0 {
                *start += 360.0;
            }
        }
    }
}
