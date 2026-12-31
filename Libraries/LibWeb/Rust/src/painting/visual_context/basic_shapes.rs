/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::css::computed_value_views::LengthPercentageRef;
use crate::css::css_enums::keyword;
use crate::css::css_pixels::CssPixels;
use crate::css::css_pixels::{CssPixelPoint, CssPixelRect, CssPixelSize};
use crate::css::style_value::{BasicShapeData, RetainedStyleValueData, StyleValueData};
use crate::css::style_value::{BorderRadiusRectPayload, PositionPayload, RadialSizePayload};
use crate::layout::node_data::NodeSlotId;
use crate::painting::border_radii::{BorderRadii, normalize_border_radii_data};
use crate::painting::paint_read::PaintRead;
use crate::painting::space::{PageRect, Space};
use crate::painting::{paintable_geometry, style_queries};
use libgfx_rust::path::Path;
use libgfx_rust::{AffineTransform, FloatPoint, FloatSize, WindingRule};

pub(crate) mod basic_shape_kind {
    pub const INSET: u8 = 0;
    pub const CIRCLE: u8 = 3;
    pub const ELLIPSE: u8 = 4;
    pub const POLYGON: u8 = 5;
    pub const PATH: u8 = 6;
    pub const SHAPE: u8 = 7;
}

mod radial_extent {
    pub const CLOSEST_CORNER: u8 = 0;
    pub const CLOSEST_SIDE: u8 = 1;
    pub const FARTHEST_CORNER: u8 = 2;
    pub const FARTHEST_SIDE: u8 = 3;
}

fn to_px_or_zero(value: &RetainedStyleValueData, reference: CssPixels) -> CssPixels {
    match value.data() {
        StyleValueData::Keyword { .. } => CssPixels::from_raw(0),
        other => LengthPercentageRef::over(other).to_px(reference),
    }
}

fn abs_css_pixels(value: CssPixels) -> CssPixels {
    CssPixels::from_raw(value.raw_value().abs())
}

fn square_distance_between(a: CssPixelPoint, b: CssPixelPoint) -> CssPixels {
    let delta_x = abs_css_pixels(a.x - b.x);
    let delta_y = abs_css_pixels(a.y - b.y);
    delta_x * delta_x + delta_y * delta_y
}

fn sqrt_css_pixels(value: CssPixels) -> CssPixels {
    CssPixels::nearest_value_for_f32(value.to_float().sqrt())
}

fn side_shape(center: CssPixelPoint, reference_box: CssPixelRect, take_min: bool) -> CssPixelSize {
    let pick = |a: CssPixels, b: CssPixels| if take_min { a.min(b) } else { a.max(b) };
    let x_dist = pick(
        abs_css_pixels(reference_box.x - center.x),
        abs_css_pixels(reference_box.x + reference_box.width - center.x),
    );
    let y_dist = pick(
        abs_css_pixels(reference_box.y - center.y),
        abs_css_pixels(reference_box.y + reference_box.height - center.y),
    );
    CssPixelSize::new(x_dist, y_dist)
}

fn corner_distance(
    center: CssPixelPoint,
    reference_box: CssPixelRect,
    take_farthest: bool,
) -> (CssPixels, CssPixelPoint) {
    let corners = [
        reference_box.location(),
        CssPixelPoint::new(reference_box.x + reference_box.width, reference_box.y),
        CssPixelPoint::new(
            reference_box.x + reference_box.width,
            reference_box.y + reference_box.height,
        ),
        CssPixelPoint::new(reference_box.x, reference_box.y + reference_box.height),
    ];
    let mut corner = corners[0];
    let mut distance_squared = square_distance_between(corners[0], center);
    for candidate in &corners[1..] {
        let candidate_squared = square_distance_between(*candidate, center);
        let wins = if take_farthest {
            candidate_squared > distance_squared
        } else {
            candidate_squared < distance_squared
        };
        if wins {
            corner = *candidate;
            distance_squared = candidate_squared;
        }
    }
    (sqrt_css_pixels(distance_squared), corner)
}

struct RadialSizeComponent<'a> {
    is_extent: bool,
    extent: u8,
    value: &'a RetainedStyleValueData,
}

fn radial_size_components(radius: &StyleValueData) -> Vec<RadialSizeComponent<'_>> {
    let StyleValueData::RadialSize(radial_size_payload) = radius else {
        unreachable!("computed basic-shape radius is a radial size value");
    };
    let RadialSizePayload {
        component_count,
        is_extent_0,
        extent_0,
        value_0,
        is_extent_1,
        extent_1,
        value_1,
    } = &**radial_size_payload;
    let mut components = vec![RadialSizeComponent {
        is_extent: *is_extent_0,
        extent: *extent_0,
        value: value_0,
    }];
    if *component_count == 2 {
        components.push(RadialSizeComponent {
            is_extent: *is_extent_1,
            extent: *extent_1,
            value: value_1,
        });
    }
    components
}

/// The radius of a circle gradient, where a zero radius becomes an arbitrarily small one.
/// https://drafts.csswg.org/css-images-3/#degenerate-radials
pub(crate) fn resolve_circle_size(
    radius: &StyleValueData,
    center: CssPixelPoint,
    reference_box: CssPixelRect,
) -> CssPixels {
    let resolved_size = resolve_circle_radius(radius, center, reference_box);
    if resolved_size == CssPixels::from_raw(0) {
        return CssPixels::from_raw(1);
    }
    resolved_size
}

/// The radius of a circle() shape or circle gradient, which can be zero.
fn resolve_circle_radius(radius: &StyleValueData, center: CssPixelPoint, reference_box: CssPixelRect) -> CssPixels {
    let components = radial_size_components(radius);
    assert!(components.len() == 1);
    let component = &components[0];
    if component.is_extent {
        match component.extent {
            radial_extent::CLOSEST_SIDE => {
                let side_distances = side_shape(center, reference_box, true);
                side_distances.width.min(side_distances.height)
            }
            radial_extent::FARTHEST_SIDE => {
                let side_distances = side_shape(center, reference_box, false);
                side_distances.width.max(side_distances.height)
            }
            radial_extent::CLOSEST_CORNER => corner_distance(center, reference_box, false).0,
            radial_extent::FARTHEST_CORNER => corner_distance(center, reference_box, true).0,
            _ => unreachable!("computed radial size holds an unknown extent"),
        }
    } else {
        let radius_ref =
            ((reference_box.width.to_float() as f64).powi(2) + (reference_box.height.to_float() as f64).powi(2)).sqrt()
                / (std::f32::consts::SQRT_2 as f64);
        CssPixels::nearest_value_for_f32(
            LengthPercentageRef::over(component.value.data())
                .to_px(CssPixels::nearest_value_for(radius_ref))
                .to_float()
                .max(0.0),
        )
    }
}

fn ellipse_corner_shape(center: CssPixelPoint, reference_box: CssPixelRect, take_farthest: bool) -> CssPixelSize {
    let (_, corner) = corner_distance(center, reference_box, take_farthest);
    let shape = side_shape(center, reference_box, !take_farthest);
    let width = shape.width;
    let height = shape.height;

    if height == CssPixels::from_raw(0) {
        return CssPixelSize::new(CssPixels::from_raw(i32::MAX), CssPixels::from_raw(1));
    }
    if width == CssPixels::from_raw(0) {
        return CssPixelSize::new(CssPixels::from_raw(1), CssPixels::from_raw(i32::MAX));
    }

    let aspect_ratio = crate::css::css_pixels::CssPixelFraction::ratio_of(width, height);
    let p_x = corner.x - center.x;
    let p_y = corner.y - center.y;
    let radius_a = sqrt_css_pixels((p_y * p_y).mul_by_fraction(aspect_ratio).mul_by_fraction(aspect_ratio) + p_x * p_x);
    let radius_b = radius_a.div_by_fraction(aspect_ratio);
    CssPixelSize::new(radius_a, radius_b)
}

/// The radii of an ellipse gradient, where a zero radius becomes an arbitrarily small one and the other an arbitrarily
/// large one.
/// https://drafts.csswg.org/css-images-3/#degenerate-radials
pub(crate) fn resolve_ellipse_size(
    radius: &StyleValueData,
    center: CssPixelPoint,
    reference_box: CssPixelRect,
) -> CssPixelSize {
    let resolved_size = resolve_ellipse_radii(radius, center, reference_box);
    let zero = CssPixels::from_raw(0);
    let arbitrary_small_number = CssPixels::from_raw(1);
    let arbitrary_large_number = CssPixels::from_raw(i32::MAX);
    if resolved_size.width <= zero {
        return CssPixelSize::new(arbitrary_small_number, arbitrary_large_number);
    }
    if resolved_size.height <= zero {
        return CssPixelSize::new(arbitrary_large_number, arbitrary_small_number);
    }
    resolved_size
}

/// The radii of an ellipse() shape or ellipse gradient, either of which can be zero.
fn resolve_ellipse_radii(radius: &StyleValueData, center: CssPixelPoint, reference_box: CssPixelRect) -> CssPixelSize {
    let components = radial_size_components(radius);
    assert!(components.len() == 1 || components.len() == 2);
    let resolve_component = |component: &RadialSizeComponent<'_>, reference_size: CssPixels| -> CssPixelSize {
        if component.is_extent {
            match component.extent {
                radial_extent::CLOSEST_SIDE => side_shape(center, reference_box, true),
                radial_extent::FARTHEST_SIDE => side_shape(center, reference_box, false),
                // INTEROP: The spec doesn't define how a corner gives the radius of a single axis. In other engines,
                //          the radius is the distance to the corner.
                radial_extent::CLOSEST_CORNER | radial_extent::FARTHEST_CORNER if components.len() == 2 => {
                    let take_farthest = component.extent == radial_extent::FARTHEST_CORNER;
                    let (distance, _) = corner_distance(center, reference_box, take_farthest);
                    CssPixelSize::new(distance, distance)
                }
                radial_extent::CLOSEST_CORNER => ellipse_corner_shape(center, reference_box, false),
                radial_extent::FARTHEST_CORNER => ellipse_corner_shape(center, reference_box, true),
                _ => unreachable!("computed radial size holds an unknown extent"),
            }
        } else {
            let value = LengthPercentageRef::over(component.value.data()).to_px(reference_size);
            CssPixelSize::new(value, value)
        }
    };
    let zero = CssPixels::from_raw(0);
    CssPixelSize::new(
        resolve_component(&components[0], reference_box.width).width.max(zero),
        resolve_component(components.last().unwrap(), reference_box.height)
            .height
            .max(zero),
    )
}

pub(crate) fn position_resolved(position: Option<&StyleValueData>, rect: CssPixelRect) -> CssPixelPoint {
    let Some(StyleValueData::Position(position_payload)) = position else {
        return CssPixelPoint::new(
            rect.x + LengthPercentageRef::over(&StyleValueData::Percentage { value: 50.0 }).to_px(rect.width),
            rect.y + LengthPercentageRef::over(&StyleValueData::Percentage { value: 50.0 }).to_px(rect.height),
        );
    };
    let PositionPayload { edge_x, edge_y } = &**position_payload;
    let offset_px = |edge: &RetainedStyleValueData, reference: CssPixels| -> CssPixels {
        let StyleValueData::Edge { offset, .. } = edge.data() else {
            unreachable!("computed position component is an edge value");
        };
        LengthPercentageRef::over(offset.data()).to_px(reference)
    };
    CssPixelPoint::new(
        rect.x + offset_px(edge_x, rect.width),
        rect.y + offset_px(edge_y, rect.height),
    )
}

fn path_from_resolved_rect(top: f32, right: f32, bottom: f32, left: f32) -> Path {
    let mut builder = Path::new();
    builder.move_to(FloatPoint { x: left, y: top });
    builder.line_to(FloatPoint { x: right, y: top });
    builder.line_to(FloatPoint { x: right, y: bottom });
    builder.line_to(FloatPoint { x: left, y: bottom });
    builder.close();
    builder
}

fn inset_to_path(
    top: &RetainedStyleValueData,
    right: &RetainedStyleValueData,
    bottom: &RetainedStyleValueData,
    left: &RetainedStyleValueData,
    border_radius: &RetainedStyleValueData,
    reference_box: CssPixelRect,
) -> Path {
    let mut resolved_top = to_px_or_zero(top, reference_box.height).to_float();
    let mut resolved_right = to_px_or_zero(right, reference_box.width).to_float();
    let mut resolved_bottom = to_px_or_zero(bottom, reference_box.height).to_float();
    let mut resolved_left = to_px_or_zero(left, reference_box.width).to_float();

    if resolved_top + resolved_bottom > reference_box.height.to_float()
        || resolved_left + resolved_right > reference_box.width.to_float()
    {
        // NB: Only a pair that adds up to more than its dimension lowers the factor, which a pair with a negative inset
        //     might otherwise turn negative.
        let factor_of = |sum: f32, size: f32| if sum > size { size / sum } else { 1.0 };
        let f = factor_of(resolved_top + resolved_bottom, reference_box.height.to_float()).min(factor_of(
            resolved_left + resolved_right,
            reference_box.width.to_float(),
        ));
        resolved_top *= f;
        resolved_right *= f;
        resolved_bottom *= f;
        resolved_left *= f;
    }

    let left_edge = resolved_left;
    let top_edge = resolved_top;
    let right_edge = reference_box.width.to_float() - resolved_right;
    let bottom_edge = reference_box.height.to_float() - resolved_bottom;

    let inset_rect = CssPixelRect::new(
        CssPixels::nearest_value_for_f32(left_edge),
        CssPixels::nearest_value_for_f32(top_edge),
        CssPixels::nearest_value_for_f32(right_edge - left_edge),
        CssPixels::nearest_value_for_f32(bottom_edge - top_edge),
    );

    let StyleValueData::BorderRadiusRect(border_radius_rect_payload) = border_radius.data() else {
        unreachable!("computed inset border-radius is a border-radius rect");
    };
    let BorderRadiusRectPayload {
        top_left,
        top_right,
        bottom_right,
        bottom_left,
    } = &**border_radius_rect_payload;
    let radii = normalize_border_radii_data(
        inset_rect,
        reference_box,
        [
            super::node_values::border_radius_pair_of_value(top_left.data()),
            super::node_values::border_radius_pair_of_value(top_right.data()),
            super::node_values::border_radius_pair_of_value(bottom_right.data()),
            super::node_values::border_radius_pair_of_value(bottom_left.data()),
        ],
    );

    rounded_rect_path(top_edge, right_edge, bottom_edge, left_edge, radii)
}

pub(crate) fn rounded_rect_path(
    top_edge: f32,
    right_edge: f32,
    bottom_edge: f32,
    left_edge: f32,
    mut radii: BorderRadii,
) -> Path {
    // https://drafts.csswg.org/css-backgrounds-3/#corner-shaping
    // If either length is zero, the corner is square, not rounded.
    for corner in radii.values.as_chunks_mut::<2>().0 {
        if corner[0] <= CssPixels::default() || corner[1] <= CssPixels::default() {
            corner.fill(CssPixels::default());
        }
    }
    if !radii.has_any_radius() {
        return path_from_resolved_rect(top_edge, right_edge, bottom_edge, left_edge);
    }

    let radii = radii.values.map(CssPixels::to_float);
    let radius = |index| FloatSize {
        width: radii[index],
        height: radii[index + 1],
    };
    Path::rounded_rect(
        f64::from(left_edge),
        f64::from(top_edge),
        f64::from(right_edge),
        f64::from(bottom_edge),
        [radius(0), radius(2), radius(4), radius(6)],
    )
}

fn circle_to_path(
    radius: &RetainedStyleValueData,
    position: &RetainedStyleValueData,
    reference_box: CssPixelRect,
) -> Path {
    ellipse_at_position(position, reference_box, |center, reference_box| {
        let radius = resolve_circle_radius(radius.data(), center, reference_box);
        CssPixelSize::new(radius, radius)
    })
}

fn ellipse_to_path(
    radius: &RetainedStyleValueData,
    position: &RetainedStyleValueData,
    reference_box: CssPixelRect,
) -> Path {
    ellipse_at_position(position, reference_box, |center, reference_box| {
        resolve_ellipse_radii(radius.data(), center, reference_box)
    })
}

/// The ellipse with its center at `position` in `reference_box`, whose origin the path is relative to, and the radii
/// that `resolve_radii` gives for that center.
fn ellipse_at_position(
    position: &RetainedStyleValueData,
    reference_box: CssPixelRect,
    resolve_radii: impl FnOnce(CssPixelPoint, CssPixelRect) -> CssPixelSize,
) -> Path {
    let translated_reference_box = CssPixelRect::new(
        CssPixels::from_raw(0),
        CssPixels::from_raw(0),
        reference_box.width,
        reference_box.height,
    );
    let center = position_resolved(position.optional_data(), translated_reference_box);
    let size = resolve_radii(center, translated_reference_box);
    Path::ellipse(
        FloatPoint {
            x: center.x.to_float(),
            y: center.y.to_float(),
        },
        FloatSize {
            width: size.width.to_float(),
            height: size.height.to_float(),
        },
    )
}

fn polygon_to_path(
    radius: &RetainedStyleValueData,
    points: &crate::css::style_value::RetainedShapePointList,
    reference_box: CssPixelRect,
) -> Path {
    let vertices = points
        .as_slice()
        .iter()
        .map(|point| {
            let [x, y] = point.values();
            FloatPoint {
                x: LengthPercentageRef::over(x.data())
                    .to_px(reference_box.width)
                    .to_float(),
                y: LengthPercentageRef::over(y.data())
                    .to_px(reference_box.height)
                    .to_float(),
            }
        })
        .collect::<Vec<_>>();
    let requested_radius = match radius.optional_data() {
        Some(radius) => LengthPercentageRef::over(radius)
            .to_px(CssPixels::from_raw(0))
            .to_float(),
        None => 0.0,
    };
    Path::polygon(&vertices, requested_radius)
}

/// One coordinate of a shape() point: a length-percentage, or a position edge holding one.
fn shape_coordinate(value: &RetainedStyleValueData, basis: CssPixels) -> f32 {
    let value = match value.data() {
        StyleValueData::Edge { offset, .. } => offset.data(),
        value => value,
    };
    LengthPercentageRef::over(value).to_px(basis).to_float()
}

// https://drafts.csswg.org/css-shapes-1/#shape-function
// The commands used by shape() are dynamically turned into path segments when it is used for rendering.
pub(crate) fn shape_to_path(
    points: &[crate::css::style_value::RetainedShapePoint],
    commands: &[crate::css::style_value::ShapeCommand],
    reference_box: CssPixelRect,
) -> Path {
    use crate::css::style_value::{ShapeCommandKind, ShapeControlPointAnchor};
    let (width, height) = (reference_box.width, reference_box.height);
    let resolve = |point: &crate::css::style_value::RetainedShapePoint| {
        let [x, y] = point.values();
        (shape_coordinate(x, width), shape_coordinate(y, height))
    };
    let mut path = Path::new();
    let mut points = points.iter();
    let mut current = (0.0f32, 0.0f32);
    let mut subpath_start = current;
    // The second control point of the previous command, if it was a curve, for smooth commands to reflect.
    let mut previous_control_point: Option<(f32, f32)> = None;
    for command in commands {
        let mut control_point = None;
        let start = current;
        let end_point = |offset: (f32, f32)| {
            if command.relative {
                (start.0 + offset.0, start.1 + offset.1)
            } else {
                offset
            }
        };
        match command.kind {
            ShapeCommandKind::From | ShapeCommandKind::Move => {
                current = end_point(resolve(points.next().unwrap()));
                subpath_start = current;
                path.move_to(FloatPoint {
                    x: current.0,
                    y: current.1,
                });
            }
            ShapeCommandKind::Line => {
                current = end_point(resolve(points.next().unwrap()));
                path.line_to(FloatPoint {
                    x: current.0,
                    y: current.1,
                });
            }
            ShapeCommandKind::HorizontalLine => {
                let (x, _) = resolve(points.next().unwrap());
                current = if command.relative {
                    (start.0 + x, start.1)
                } else {
                    (x, start.1)
                };
                path.line_to(FloatPoint {
                    x: current.0,
                    y: current.1,
                });
            }
            ShapeCommandKind::VerticalLine => {
                let (_, y) = resolve(points.next().unwrap());
                current = if command.relative {
                    (start.0, start.1 + y)
                } else {
                    (start.0, y)
                };
                path.line_to(FloatPoint {
                    x: current.0,
                    y: current.1,
                });
            }
            ShapeCommandKind::Curve | ShapeCommandKind::Smooth => {
                let end = end_point(resolve(points.next().unwrap()));
                let mut control_points = Vec::with_capacity(2);
                for anchor in &command.control_points[..usize::from(command.control_point_count)] {
                    let offset = resolve(points.next().unwrap());
                    control_points.push(match anchor {
                        ShapeControlPointAnchor::Start => (start.0 + offset.0, start.1 + offset.1),
                        ShapeControlPointAnchor::End => (end.0 + offset.0, end.1 + offset.1),
                        ShapeControlPointAnchor::Origin => offset,
                    });
                }
                if command.kind == ShapeCommandKind::Smooth {
                    // A smooth command's first control point is the reflection of the previous curve's second
                    // control point around the starting point, or the starting point itself.
                    let reflected = previous_control_point.map_or(start, |previous| {
                        (2.0 * start.0 - previous.0, 2.0 * start.1 - previous.1)
                    });
                    control_points.insert(0, reflected);
                }
                match control_points[..] {
                    [only] => path.quadratic_bezier_curve_to(
                        FloatPoint { x: only.0, y: only.1 },
                        FloatPoint { x: end.0, y: end.1 },
                    ),
                    [first, second] => path.cubic_bezier_curve_to(
                        FloatPoint { x: first.0, y: first.1 },
                        FloatPoint {
                            x: second.0,
                            y: second.1,
                        },
                        FloatPoint { x: end.0, y: end.1 },
                    ),
                    _ => unreachable!("a curve has one or two control points"),
                }
                control_point = control_points.last().copied();
                current = end;
            }
            ShapeCommandKind::Arc => {
                let end = end_point(resolve(points.next().unwrap()));
                let radii = points.next().unwrap();
                let (radius_x, radius_y) = if command.arc_has_one_radius {
                    // A single radius resolves percentages against the direction-agnostic size of the reference
                    // box.
                    let [radius, _] = radii.values();
                    let agnostic_size = CssPixels::nearest_value_for(
                        (width.to_double().powi(2) + height.to_double().powi(2)).sqrt() / std::f64::consts::SQRT_2,
                    );
                    let radius = shape_coordinate(radius, agnostic_size);
                    (radius, radius)
                } else {
                    resolve(radii)
                };
                let rotation_degrees =
                    crate::css::table_group_builder::angle_degrees(points.next().unwrap().values()[0].data())
                        .unwrap_or(0.0);
                path.elliptical_arc_to(
                    FloatPoint { x: end.0, y: end.1 },
                    FloatSize {
                        width: radius_x.abs(),
                        height: radius_y.abs(),
                    },
                    rotation_degrees.to_radians() as f32,
                    command.arc_large,
                    command.arc_clockwise,
                );
                current = end;
            }
            ShapeCommandKind::Close => {
                path.close();
                current = subpath_start;
            }
        }
        previous_control_point = control_point;
    }
    path
}

/// The device-space path of a computed basic shape whose reference box is `reference_box`, and its fill rule. The
/// coordinates of a path() are not lengths that style has zoomed already, so they are scaled by `zoom`.
pub(crate) fn basic_shape_device_path(
    shape: &BasicShapeData,
    reference_box: CssPixelRect,
    zoom: f32,
    pixel_ratio: f64,
) -> (Path, WindingRule) {
    let BasicShapeData {
        kind,
        v0,
        v1,
        v2,
        v3,
        v4,
        fill_rule,
        points,
        path,
        commands,
    } = shape;
    let local_reference_box = CssPixelRect::new(
        CssPixels::from_raw(0),
        CssPixels::from_raw(0),
        reference_box.width,
        reference_box.height,
    );
    let shape_path = match *kind {
        basic_shape_kind::INSET => inset_to_path(v0, v1, v2, v3, v4, local_reference_box),
        basic_shape_kind::CIRCLE => circle_to_path(v0, v1, local_reference_box),
        basic_shape_kind::ELLIPSE => ellipse_to_path(v0, v1, local_reference_box),
        basic_shape_kind::POLYGON => polygon_to_path(v0, points, local_reference_box),
        basic_shape_kind::PATH => zoomed_path(path.to_gfx_path(), zoom),
        basic_shape_kind::SHAPE => shape_to_path(points.as_slice(), commands.as_slice(), local_reference_box),
        _ => unreachable!("a computed basic shape holds a lowered kind"),
    };
    let resolved_fill_rule = match *kind {
        basic_shape_kind::POLYGON | basic_shape_kind::PATH | basic_shape_kind::SHAPE => {
            WindingRule::from_raw(i32::from(*fill_rule))
        }
        _ => WindingRule::Nonzero,
    };
    (
        device_path_from_local_path(shape_path, reference_box, pixel_ratio),
        resolved_fill_rule,
    )
}

pub(crate) fn zoomed_path(mut path: Path, zoom: f32) -> Path {
    if zoom != 1.0 {
        path.transform(AffineTransform::new(zoom, 0.0, 0.0, zoom, 0.0, 0.0));
    }
    path
}

/// The device-space path of a path whose coordinates are relative to the origin of `reference_box`.
fn device_path_from_local_path(mut path: Path, reference_box: CssPixelRect, pixel_ratio: f64) -> Path {
    path.transform(AffineTransform::new(
        1.0,
        0.0,
        0.0,
        1.0,
        reference_box.x.to_float(),
        reference_box.y.to_float(),
    ));
    let scale = pixel_ratio as f32;
    path.transform(AffineTransform::new(scale, 0.0, 0.0, scale, 0.0, 0.0));
    path
}

// https://drafts.fxtf.org/css-masking-1/#typedef-geometry-box
// For elements with associated CSS layout box, the used value for fill-box is content-box and for stroke-box and
// view-box is border-box.
// FIXME: For SVG elements without associated CSS layout box, the used value for content-box and padding-box is
//        fill-box and for border-box and margin-box is stroke-box.
// https://drafts.csswg.org/css-masking-1/#the-clip-path
// For SVG elements without associated CSS layout box, the used value for content-box and padding-box is fill-box and
// for border-box and margin-box is stroke-box.
/// The reference box `geometry_box` names for an SVG element laid out by SVG, or `None` for any other box.
fn svg_element_reference_box(layout_arena: &impl PaintRead, slot: NodeSlotId, geometry_box: u16) -> Option<PageRect> {
    use crate::css::css_enums::transform_box;
    if !layout_arena
        .node_kind_if_live(slot)
        .is_some_and(crate::painting::node_painting::is_svg)
    {
        return None;
    }
    let svg_geometry = paintable_geometry::committed_svg_geometry(layout_arena, slot)?;
    let svg_box = match geometry_box {
        keyword::CONTENT_BOX | keyword::PADDING_BOX | keyword::FILL_BOX => transform_box::FILL_BOX,
        keyword::VIEW_BOX => transform_box::VIEW_BOX,
        _ => transform_box::STROKE_BOX,
    };
    // NB: The content box of an SVG element's box is its stroke bounding box, so that maps the element's user units
    //     into the coordinates it is laid out in.
    let content_box = paintable_geometry::page_rect(layout_arena, slot).on_page();
    let stroke_bounding_box =
        crate::layout::svg_formatting_context::css_pixel_rect_of(svg_geometry.stroke_bounding_box);
    Some(PageRect::new(svg_geometry.transform_reference_box(svg_box).translated(
        content_box.x - stroke_bounding_box.x,
        content_box.y - stroke_bounding_box.y,
    )))
}

fn used_geometry_box(geometry_box: u16) -> u16 {
    match geometry_box {
        keyword::FILL_BOX => keyword::CONTENT_BOX,
        keyword::STROKE_BOX | keyword::VIEW_BOX => keyword::BORDER_BOX,
        other => other,
    }
}

// https://drafts.csswg.org/css-shapes-1/#valdef-shape-box-margin-box
// The corner radii of this shape are determined by the corresponding border-radius and margin values. If the ratio of
// border-radius/margin is 1 or more, or margin is negative or zero, then the margin box corner radius is
// max(border-radius + margin, 0). The margin box's corners are outset-adjusted given the element's border box,
// border-radius, and the margin.
pub(crate) fn margin_box_border_radii(
    border_box: CssPixelSize,
    radii: BorderRadii,
    [top, right, bottom, left]: [CssPixels; 4],
) -> BorderRadii {
    // https://drafts.csswg.org/css-borders-4/#adjusted-radius-dimension
    // To compute the adjusted radius dimension given numbers coverage, radius, and outset:
    let adjusted_radius_dimension = |coverage: f32, radius: f32, outset: f32| {
        // NB: This is the margin box rule for a margin that is negative or zero.
        if outset <= 0.0 {
            return (radius + outset).max(0.0);
        }
        // 1. If radius is greater than outset, or if coverage is greater than 1, then return radius + outset.
        if radius > outset || coverage > 1.0 {
            return radius + outset;
        }
        // 2. Let ratio be radius / outset.
        let ratio = radius / outset;
        // 3. Return radius + outset * (1 - (1 - ratio)^3 * (1 - coverage^3)).
        radius + outset * (1.0 - (1.0 - ratio).powi(3) * (1.0 - coverage.powi(3)))
    };
    // https://drafts.csswg.org/css-borders-4/#outset-adjusted-border-radius
    // To compute the outset-adjusted border radius given the 2-dimensional size's edge, radius, and outset:
    let (edge_width, edge_height) = (border_box.width.to_float(), border_box.height.to_float());
    let outset_adjusted_border_radius =
        |radius_width: CssPixels, radius_height: CssPixels, outset_width: CssPixels, outset_height: CssPixels| {
            let (radius_width, radius_height) = (radius_width.to_float(), radius_height.to_float());
            // 1. Let coverage be 2 * min(radius's width / edge's width, radius's height / edge's height).
            let coverage = 2.0 * (radius_width / edge_width).min(radius_height / edge_height);
            // NB: An empty border box has no corner to cover.
            let coverage = if coverage.is_nan() { 0.0 } else { coverage };
            // 2. Let adjustedRadiusWidth be the adjusted radius dimension given coverage, radius's width, and outset's
            //    width.
            let adjusted_radius_width = adjusted_radius_dimension(coverage, radius_width, outset_width.to_float());
            // 3. Let adjustedRadiusHeight be the adjusted radius dimension given coverage, radius's height, and outset's
            //    height.
            let adjusted_radius_height = adjusted_radius_dimension(coverage, radius_height, outset_height.to_float());
            // 4. Return (adjustedRadiusWidth, adjustedRadiusHeight).
            [
                CssPixels::nearest_value_for_f32(adjusted_radius_width),
                CssPixels::nearest_value_for_f32(adjusted_radius_height),
            ]
        };
    let [tl_h, tl_v, tr_h, tr_v, br_h, br_v, bl_h, bl_v] = radii.values;
    let [tl_h, tl_v] = outset_adjusted_border_radius(tl_h, tl_v, left, top);
    let [tr_h, tr_v] = outset_adjusted_border_radius(tr_h, tr_v, right, top);
    let [br_h, br_v] = outset_adjusted_border_radius(br_h, br_v, right, bottom);
    let [bl_h, bl_v] = outset_adjusted_border_radius(bl_h, bl_v, left, bottom);
    BorderRadii {
        values: [tl_h, tl_v, tr_h, tr_v, br_h, br_v, bl_h, bl_v],
    }
}

// https://github.com/w3c/csswg-drafts/issues/6383
// AD-HOC: The CSSWG resolved that clip-path follows box-decoration-break like backgrounds. Engines don't implement
// that rule, so use the first fragment for both slice and clone.
fn first_inline_border_box(arena: &impl PaintRead, slot: NodeSlotId) -> Option<PageRect> {
    if !crate::painting::node_painting::is_fragmented_inline(arena, slot) {
        return None;
    }
    let root = arena.inline_pieces_root(slot)?;
    let side = arena.committed_side_data(root);
    let piece = side
        .inline_box_piece_indices(slot)
        .iter()
        .map(|&index| &side.inline_box_pieces()[index as usize])
        .find(|piece| !piece.is_geometry_only_placeholder)?;
    let origin = paintable_geometry::page_line_root_position(arena, root, piece.line_index as usize);
    Some(origin.place(piece.border_box_rect.into()))
}

// https://drafts.fxtf.org/css-masking-1/#the-clip-path
// If specified by itself, uses the edges of the specified box, including any corner shaping (e.g. defined by
// border-radius), as clipping path.
fn geometry_box_path(
    layout_arena: &impl PaintRead,
    slot: NodeSlotId,
    style: crate::css::computed_value_views::ComputedValuesView<'_>,
    geometry_box: u16,
    reference_box: CssPixelRect,
    inline_border_box: Option<PageRect>,
) -> Path {
    let border = [
        style.border_top_width(),
        style.border_right_width(),
        style.border_bottom_width(),
        style.border_left_width(),
    ];
    let radii = match inline_border_box {
        Some(rect) => super::node_values::piece_border_radii_data(
            style,
            rect.width(),
            rect.height(),
            crate::painting::record::paint::border::ALL_PIECE_EDGES,
        ),
        None => super::node_values::border_radii_data(style, layout_arena, slot),
    };
    let radii = match geometry_box {
        keyword::PADDING_BOX => radii.shrunken(border[0], border[1], border[2], border[3]),
        keyword::CONTENT_BOX => {
            let padding = paintable_geometry::committed_padding(layout_arena, slot);
            radii.shrunken(
                border[0] + padding.top,
                border[1] + padding.right,
                border[2] + padding.bottom,
                border[3] + padding.left,
            )
        }
        keyword::MARGIN_BOX => {
            let border_box =
                inline_border_box.unwrap_or_else(|| paintable_geometry::page_border_box_rect(layout_arena, slot));
            margin_box_border_radii(
                border_box.size(),
                radii,
                crate::painting::border_shape::margin_box_outsets(layout_arena, slot, style),
            )
        }
        _ => radii,
    };
    rounded_rect_path(
        0.0,
        reference_box.width.to_float(),
        reference_box.height.to_float(),
        0.0,
        radii,
    )
}

/// The basic shape or the lone SVG shape that the box in `slot` is clipped to, in `space`.
pub(crate) fn compute_basic_shape_clip_path_data(
    layout_arena: &impl PaintRead,
    slot: NodeSlotId,
    space: Space,
    pixel_ratio: f64,
) -> Option<(Path, libgfx_rust::IntRect, WindingRule)> {
    let node = slot;
    let style = layout_arena.node_style_if_live(node)?;
    let clip_path = style_queries::handle_value(&style.mask().clip_path)?;
    if let StyleValueData::Url { .. } = clip_path {
        let (path, winding_rule) = crate::painting::svg_masking::css_box_clip_path_of_lone_shape(layout_arena, slot)?;
        let border_box = paintable_geometry::page_border_box_rect(layout_arena, slot).in_space(space);
        let device_path = device_path_from_local_path(path, border_box, pixel_ratio);
        let device_bounding_rect =
            libgfx_rust::enclosing_int_rect(libgfx_rust::FloatRect::from_array(device_path.bounding_box()));
        return Some((device_path, device_bounding_rect, winding_rule));
    }
    // [ <basic-shape> || <geometry-box> ], as a lone shape, a lone box, or a shape followed by its box.
    let (shape, geometry_box) = match clip_path {
        StyleValueData::BasicShape { shape } => (Some(&**shape), None),
        StyleValueData::Keyword { keyword } if *keyword != keyword::NONE => (None, Some(*keyword)),
        StyleValueData::ValueList { values, .. } => match values.as_slice() {
            [shape, geometry_box] => match geometry_box.data() {
                StyleValueData::Keyword { keyword } => (Some(shape.data().basic_shape()?), Some(*keyword)),
                _ => return None,
            },
            _ => return None,
        },
        _ => return None,
    };
    // If no reference box is specified, the border-box will be used as reference box.
    let specified_geometry_box = geometry_box.unwrap_or(keyword::BORDER_BOX);
    let geometry_box = used_geometry_box(specified_geometry_box);
    let inline_border_box = first_inline_border_box(layout_arena, slot);
    let svg_reference_box = svg_element_reference_box(layout_arena, slot, specified_geometry_box);
    // NB: Zoom applies to an SVG element through the transform of the outermost svg element.
    let zoom = if crate::painting::style_queries::closest_css_box(layout_arena, slot) != slot {
        1.0
    } else {
        style.effective_zoom()
    };
    let masking_area = svg_reference_box
        .unwrap_or_else(|| {
            crate::painting::border_shape::reference_box(layout_arena, slot, style, geometry_box, inline_border_box)
        })
        .in_space(space);
    let (device_path, resolved_fill_rule) = match shape {
        Some(shape) => basic_shape_device_path(shape, masking_area, zoom, pixel_ratio),
        None => (
            device_path_from_local_path(
                geometry_box_path(layout_arena, slot, style, geometry_box, masking_area, inline_border_box),
                masking_area,
                pixel_ratio,
            ),
            WindingRule::Nonzero,
        ),
    };
    // NB: The shape can extend outside its reference box. Hit testing must use bounds that enclose the actual path.
    let device_bounding_rect =
        libgfx_rust::enclosing_int_rect(libgfx_rust::FloatRect::from_array(device_path.bounding_box()));
    Some((device_path, device_bounding_rect, resolved_fill_rule))
}
