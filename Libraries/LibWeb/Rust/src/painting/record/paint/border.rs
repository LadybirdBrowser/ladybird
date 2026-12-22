/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::painting::corner_shape::{CornerShapes, Insets, append_border_contour_path};
use crate::painting::paint_read::PaintRead;
use crate::painting::record::trace::Observer;

use crate::css::computed_value_views::ComputedValuesView;
use crate::css::css_enums::line_style;
use crate::css::css_pixels::{CssPixelRect, CssPixels};
use crate::layout::node_data::NodeSlotId;
use crate::painting::display_list::builder::PendingInlineClip;
use crate::painting::display_list::device_pixels::DevicePixelConverter;
use crate::painting::display_list::recorder::{
    DisplayListRecorder, FillPathParams, PaintStyleOrColor, StrokePathParams,
};
use crate::painting::force_dark::ForceDarkRole;
use crate::painting::paintable_data::{
    FfiPixelBox, PIECE_EDGE_BOTTOM, PIECE_EDGE_LEFT, PIECE_EDGE_RIGHT, PIECE_EDGE_TOP,
};
use crate::painting::record::{BasePaintFacts, PaintRecorder};
use libgfx_rust::path::Path;
use libgfx_rust::{
    CapStyle, Color, CornerRadii, CornerRadius, FloatPoint, FloatSize, IntPoint, IntRect, JoinStyle, LineStyle,
    ShouldAntiAlias, WindingRule,
};

pub use crate::painting::paintable_data::BorderEdge;

const NATIVE_APPEARANCE_BORDER_WIDTH_PX: i64 = 1;

pub(crate) const ALL_PIECE_EDGES: u8 = PIECE_EDGE_TOP | PIECE_EDGE_RIGHT | PIECE_EDGE_BOTTOM | PIECE_EDGE_LEFT;

pub(crate) fn border_side(
    converter: &DevicePixelConverter,
    present: bool,
    color: u32,
    line_style: u8,
    width: CssPixels,
) -> BorderDataDevicePixels {
    if !present {
        return BorderDataDevicePixels {
            color: Color::TRANSPARENT,
            line_style: line_style::NONE,
            width: 0,
        };
    }
    BorderDataDevicePixels {
        color: Color(color),
        line_style,
        width: converter.border_width_device_pixels(width),
    }
}

pub(crate) fn style_borders_data(
    style: ComputedValuesView<'_>,
    border: FfiPixelBox,
    present_edges: u8,
    converter: &DevicePixelConverter,
) -> BordersDataDevicePixels {
    let zero = CssPixels::from_raw(0);
    BordersDataDevicePixels {
        force_dark_role: ForceDarkRole::Border,
        top: border_side(
            converter,
            border.top != zero && present_edges & PIECE_EDGE_TOP != 0,
            style.border_top_color(),
            style.border_top_style(),
            style.border_top_width(),
        ),
        right: border_side(
            converter,
            border.right != zero && present_edges & PIECE_EDGE_RIGHT != 0,
            style.border_right_color(),
            style.border_right_style(),
            style.border_right_width(),
        ),
        bottom: border_side(
            converter,
            border.bottom != zero && present_edges & PIECE_EDGE_BOTTOM != 0,
            style.border_bottom_color(),
            style.border_bottom_style(),
            style.border_bottom_width(),
        ),
        left: border_side(
            converter,
            border.left != zero && present_edges & PIECE_EDGE_LEFT != 0,
            style.border_left_color(),
            style.border_left_style(),
            style.border_left_width(),
        ),
    }
}

pub(crate) fn present_css_border_widths(
    style: ComputedValuesView<'_>,
    border: FfiPixelBox,
    present_edges: u8,
) -> [CssPixels; 4] {
    let zero = CssPixels::from_raw(0);
    let width = |committed: CssPixels, edge: u8, css_width: CssPixels| {
        if committed != zero && present_edges & edge != 0 {
            css_width
        } else {
            zero
        }
    };
    [
        width(border.top, PIECE_EDGE_TOP, style.border_top_width()),
        width(border.right, PIECE_EDGE_RIGHT, style.border_right_width()),
        width(border.bottom, PIECE_EDGE_BOTTOM, style.border_bottom_width()),
        width(border.left, PIECE_EDGE_LEFT, style.border_left_width()),
    ]
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BorderDataDevicePixels {
    pub color: Color,
    pub line_style: u8,
    pub width: i32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BordersDataDevicePixels {
    pub top: BorderDataDevicePixels,
    pub right: BorderDataDevicePixels,
    pub bottom: BorderDataDevicePixels,
    pub left: BorderDataDevicePixels,
    /// How force-dark treats the edges: borders take the glare pass, a user agent focus ring keeps its color.
    pub force_dark_role: ForceDarkRole,
}

impl BordersDataDevicePixels {
    pub fn for_edge(&self, edge: BorderEdge) -> &BorderDataDevicePixels {
        match edge {
            BorderEdge::Top => &self.top,
            BorderEdge::Right => &self.right,
            BorderEdge::Bottom => &self.bottom,
            BorderEdge::Left => &self.left,
        }
    }

    pub fn for_edge_mut(&mut self, edge: BorderEdge) -> &mut BorderDataDevicePixels {
        match edge {
            BorderEdge::Top => &mut self.top,
            BorderEdge::Right => &mut self.right,
            BorderEdge::Bottom => &mut self.bottom,
            BorderEdge::Left => &mut self.left,
        }
    }

    pub fn all_are_equal(&self) -> bool {
        self.top == self.right && self.top == self.bottom && self.top == self.left
    }
}

const DARK_LIGHT_ABSOLUTE_VALUE_DIFFERENCE: f64 = 1.0 / 3.0;

fn light_color_for_inset_and_outset(color: Color) -> Color {
    let (hue, saturation, value) = color.to_hsv();
    if value >= DARK_LIGHT_ABSOLUTE_VALUE_DIFFERENCE {
        return color;
    }
    Color::from_hsv(hue, saturation, value + DARK_LIGHT_ABSOLUTE_VALUE_DIFFERENCE).with_alpha(color.alpha())
}

fn dark_color_for_inset_and_outset(color: Color) -> Color {
    let (hue, saturation, value) = color.to_hsv();
    if value < DARK_LIGHT_ABSOLUTE_VALUE_DIFFERENCE {
        return color;
    }
    Color::from_hsv(hue, saturation, value - DARK_LIGHT_ABSOLUTE_VALUE_DIFFERENCE).with_alpha(color.alpha())
}

pub fn border_color(edge: BorderEdge, borders_data: &BordersDataDevicePixels) -> Color {
    let border_data = borders_data.for_edge(edge);
    if border_data.line_style == line_style::INSET {
        if edge == BorderEdge::Left || edge == BorderEdge::Top {
            return dark_color_for_inset_and_outset(border_data.color);
        }
        return light_color_for_inset_and_outset(border_data.color);
    }
    if border_data.line_style == line_style::OUTSET {
        if edge == BorderEdge::Left || edge == BorderEdge::Top {
            return light_color_for_inset_and_outset(border_data.color);
        }
        return dark_color_for_inset_and_outset(border_data.color);
    }
    border_data.color
}

// https://drafts.csswg.org/css-backgrounds-3/#corner-transitions
// Returns the offset from the center of a corner's ellipse to the point where the two borders meeting at that corner
// are split. Both components are positive; the caller applies the signs pointing towards its own corner. The spec
// leaves the point itself undefined, requiring only that it move continuously and monotonically with the ratio of the
// two border widths, so this takes where the curve is crossed by the line running from the corner of the border box to
// the corner of the padding box. That degenerates to the whole corner going to whichever border still has a width when
// the other reaches zero, which is the behavior the spec calls out separately.
fn compute_midpoint(
    horizontal_radius: f32,
    vertical_radius: f32,
    horizontal_border_width: f32,
    vertical_border_width: f32,
) -> FloatPoint {
    // Without a curve in one of the two directions there is no arc to divide between the borders.
    if horizontal_radius == 0.0 || vertical_radius == 0.0 {
        return FloatPoint {
            x: horizontal_radius,
            y: vertical_radius,
        };
    }
    if horizontal_border_width == 0.0 && vertical_border_width == 0.0 {
        return FloatPoint::default();
    }
    // Substituting that line into the ellipse leaves a quadratic in how far along it the crossing lies, of which the
    // smaller root is the crossing nearest the corner.
    let a = vertical_border_width * vertical_border_width / (horizontal_radius * horizontal_radius)
        + horizontal_border_width * horizontal_border_width / (vertical_radius * vertical_radius);
    let b = vertical_border_width / horizontal_radius + horizontal_border_width / vertical_radius;
    let distance = (b
        - (2.0 * vertical_border_width * horizontal_border_width / (horizontal_radius * vertical_radius)).sqrt())
        / a;
    FloatPoint {
        x: horizontal_radius - distance * vertical_border_width,
        y: vertical_radius - distance * horizontal_border_width,
    }
}

// https://drafts.csswg.org/css-backgrounds-3/#border-style
// There is no control over the spacing of the dots and dashes, nor over the length of the dashes. Implementations are
// encouraged to choose a spacing that makes the corners symmetrical.
// NB: The proportions themselves are ours: a dot spans the border width and is followed by a gap of the same size,
//     while a dash spans twice the border width and is followed by a gap of that same doubled size.
fn pattern_period(width: f32, dotted: bool) -> f32 {
    (if dotted { 2.0 } else { 4.0 }) * width
}

// AD-HOC: Other browsers abandon the pattern and draw a solid line along a side with no room for more than a single
//         period, which is what keeps a border-only CSS triangle from breaking up into stray marks. They disagree on
//         a side of exactly one period: Chrome draws it solid, Firefox draws the pattern. We follow Chrome, because
//         that also settles the dotted case, where a side of exactly one period is what a CSS triangle comes out as
//         and where Firefox draws nothing at all.
fn is_long_enough_for_pattern(length: f32, width: f32, dotted: bool) -> bool {
    length > pattern_period(width, dotted)
}

// The pattern is stretched to fit the path a whole number of times, and offset so that it leaves the ends of an open
// path, and the seam of a closed one, in a gap.
pub(super) fn stroke_patterned_path(
    painter: &mut DisplayListRecorder,
    path: &Path,
    style: LineStyle,
    width: f32,
    color: Color,
    force_dark_role: ForceDarkRole,
    path_is_closed: bool,
) {
    let length = path.length();
    let dotted = style == LineStyle::Dotted;
    let periods = (length / pattern_period(width, dotted)).round().max(1.0);
    let interval = if dotted {
        length / periods
    } else {
        length / (2.0 * periods)
    };
    painter.stroke_path(StrokePathParams {
        force_dark_role,
        cap_style: if dotted { CapStyle::Round } else { CapStyle::Butt },
        join_style: JoinStyle::Miter,
        miter_limit: 4.0,
        dash_array: if dotted {
            vec![0.0, interval]
        } else {
            vec![interval, interval]
        },
        dash_offset: if path_is_closed && !dotted {
            interval * 1.5
        } else {
            interval / 2.0
        },
        path,
        opacity: 1.0,
        paint_style_or_color: PaintStyleOrColor::Color(color),
        thickness: width,
        should_anti_alias: ShouldAntiAlias::Yes,
    });
}

// Each corner arc is described by the center of its ellipse, the radii the centerline follows, and the direction
// from that center towards the corner.
#[derive(Clone, Copy)]
struct Corner {
    center: FloatPoint,
    radii: FloatSize,
    direction: FloatPoint,
}

// Dashes and dots run along the middle of the border, so instead of filling the exact region covered by the edge -
// which is what the solid border painting below does - they are stroked along a centerline path: the half of the
// corner arc leading into the edge, the straight run, and the half of the corner arc leading out of it.
fn patterned_border_centerline(geometry: EdgeGeometry, borders_data: &BordersDataDevicePixels) -> Path {
    let EdgeGeometry {
        edge,
        rect,
        radius,
        opposite_radius,
    } = geometry;
    let width = borders_data.for_edge(edge).width as f32;
    let half_width = width / 2.0;

    let (joined_border_width, opposite_joined_border_width) = match edge {
        BorderEdge::Top => (borders_data.left.width as f32, borders_data.right.width as f32),
        BorderEdge::Right => (borders_data.top.width as f32, borders_data.bottom.width as f32),
        BorderEdge::Bottom => (borders_data.right.width as f32, borders_data.left.width as f32),
        BorderEdge::Left => (borders_data.bottom.width as f32, borders_data.top.width as f32),
    };

    let is_horizontal_edge = matches!(edge, BorderEdge::Top | BorderEdge::Bottom);

    let centerline_radii = |corner: CornerRadius, joined_width: f32| -> FloatSize {
        let horizontal_inset = if is_horizontal_edge {
            joined_width / 2.0
        } else {
            half_width
        };
        let vertical_inset = if is_horizontal_edge {
            half_width
        } else {
            joined_width / 2.0
        };
        FloatSize {
            width: (corner.horizontal_radius as f32 - horizontal_inset).max(0.0),
            height: (corner.vertical_radius as f32 - vertical_inset).max(0.0),
        }
    };

    let left = rect.x as f32;
    let top = rect.y as f32;
    let right = rect.right() as f32;
    let bottom = rect.bottom() as f32;

    let horizontal_radius = radius.horizontal_radius as f32;
    let vertical_radius = radius.vertical_radius as f32;
    let opposite_horizontal_radius = opposite_radius.horizontal_radius as f32;
    let opposite_vertical_radius = opposite_radius.vertical_radius as f32;

    let point = |x: f32, y: f32| FloatPoint { x, y };
    let (start, end, straight_start, straight_end) = match edge {
        BorderEdge::Top => (
            Corner {
                center: point(left, top + vertical_radius),
                radii: centerline_radii(radius, joined_border_width),
                direction: point(-1.0, -1.0),
            },
            Corner {
                center: point(right, top + opposite_vertical_radius),
                radii: centerline_radii(opposite_radius, opposite_joined_border_width),
                direction: point(1.0, -1.0),
            },
            point(left, top + half_width),
            point(right, top + half_width),
        ),
        BorderEdge::Right => (
            Corner {
                center: point(right - horizontal_radius, top),
                radii: centerline_radii(radius, joined_border_width),
                direction: point(1.0, -1.0),
            },
            Corner {
                center: point(right - opposite_horizontal_radius, bottom),
                radii: centerline_radii(opposite_radius, opposite_joined_border_width),
                direction: point(1.0, 1.0),
            },
            point(right - half_width, top),
            point(right - half_width, bottom),
        ),
        BorderEdge::Bottom => (
            Corner {
                center: point(right, bottom - vertical_radius),
                radii: centerline_radii(radius, joined_border_width),
                direction: point(1.0, 1.0),
            },
            Corner {
                center: point(left, bottom - opposite_vertical_radius),
                radii: centerline_radii(opposite_radius, opposite_joined_border_width),
                direction: point(-1.0, 1.0),
            },
            point(right, bottom - half_width),
            point(left, bottom - half_width),
        ),
        BorderEdge::Left => (
            Corner {
                center: point(left + horizontal_radius, bottom),
                radii: centerline_radii(radius, joined_border_width),
                direction: point(-1.0, 1.0),
            },
            Corner {
                center: point(left + opposite_horizontal_radius, top),
                radii: centerline_radii(opposite_radius, opposite_joined_border_width),
                direction: point(-1.0, -1.0),
            },
            point(left + half_width, bottom),
            point(left + half_width, top),
        ),
    };

    let split_point = |corner: &Corner, joined_width: f32| -> FloatPoint {
        let midpoint = compute_midpoint(
            corner.radii.width,
            corner.radii.height,
            if is_horizontal_edge { width } else { joined_width },
            if is_horizontal_edge { joined_width } else { width },
        );
        FloatPoint {
            x: corner.center.x + corner.direction.x * midpoint.x,
            y: corner.center.y + corner.direction.y * midpoint.y,
        }
    };
    // A corner whose centerline radii have collapsed leaves the dashes meeting at a sharp angle instead of curving.
    let has_arc = |corner: &Corner| corner.radii.width > 0.0 && corner.radii.height > 0.0;

    let mut centerline = Path::new();
    if has_arc(&start) {
        let split = split_point(&start, joined_border_width);
        centerline.move_to(split);
        centerline.elliptical_arc_to(straight_start, start.radii, 0.0, false, true);
    } else {
        centerline.move_to(straight_start);
    }
    centerline.line_to(straight_end);
    if has_arc(&end) {
        let split = split_point(&end, opposite_joined_border_width);
        centerline.elliptical_arc_to(split, end.radii, 0.0, false, true);
    }
    centerline
}

#[derive(Clone, Copy)]
struct Frame {
    along: FloatPoint,
    into: FloatPoint,
    start_outer: IntPoint,
    start_inner: IntPoint,
    end_inner: IntPoint,
    end_outer: IntPoint,
    joined_edge: BorderEdge,
    opposite_joined_edge: BorderEdge,
}

fn top_left(rect: IntRect) -> IntPoint {
    IntPoint { x: rect.x, y: rect.y }
}
fn top_right(rect: IntRect) -> IntPoint {
    IntPoint {
        x: rect.right(),
        y: rect.y,
    }
}
fn bottom_left(rect: IntRect) -> IntPoint {
    IntPoint {
        x: rect.x,
        y: rect.bottom(),
    }
}
fn bottom_right(rect: IntRect) -> IntPoint {
    IntPoint {
        x: rect.right(),
        y: rect.bottom(),
    }
}

#[allow(clippy::too_many_arguments)]
fn edge_frame(edge: BorderEdge, rect: IntRect) -> Frame {
    let point = |x: f32, y: f32| FloatPoint { x, y };
    match edge {
        BorderEdge::Top => Frame {
            along: point(1.0, 0.0),
            into: point(0.0, 1.0),
            start_outer: top_left(rect),
            start_inner: bottom_left(rect),
            end_inner: bottom_right(rect),
            end_outer: top_right(rect),
            joined_edge: BorderEdge::Left,
            opposite_joined_edge: BorderEdge::Right,
        },
        BorderEdge::Right => Frame {
            along: point(0.0, 1.0),
            into: point(-1.0, 0.0),
            start_outer: top_right(rect),
            start_inner: top_left(rect),
            end_inner: bottom_left(rect),
            end_outer: bottom_right(rect),
            joined_edge: BorderEdge::Top,
            opposite_joined_edge: BorderEdge::Bottom,
        },
        BorderEdge::Bottom => Frame {
            along: point(-1.0, 0.0),
            into: point(0.0, -1.0),
            start_outer: bottom_right(rect),
            start_inner: top_right(rect),
            end_inner: top_left(rect),
            end_outer: bottom_left(rect),
            joined_edge: BorderEdge::Right,
            opposite_joined_edge: BorderEdge::Left,
        },
        BorderEdge::Left => Frame {
            along: point(0.0, -1.0),
            into: point(1.0, 0.0),
            start_outer: bottom_left(rect),
            start_inner: bottom_right(rect),
            end_inner: top_right(rect),
            end_outer: top_left(rect),
            joined_edge: BorderEdge::Bottom,
            opposite_joined_edge: BorderEdge::Top,
        },
    }
}

pub(crate) struct SolidEdgeRegion {
    //   0 /-------------\ 7
    //    / /-----------\ \
    //   /-/ 3         4 \-\
    //  1  2             5  6
    // For each border edge, need to compute 8 points at most, then paint them as closed path. 8 points are the most
    // complicated case; it happens when the joined border width is not 0 and the border radius is larger than the
    // border width on both sides. If the border radius is smaller than the border width, then the inner corner of the
    // border corner is a right angle.
    points: [FloatPoint; 8],
    radius: CornerRadius,
    opposite_radius: CornerRadius,
    joined_corner_has_inner_corner: bool,
    opposite_joined_corner_has_inner_corner: bool,
    joined_inner_corner_offset: FloatSize,
    opposite_joined_inner_corner_offset: FloatSize,
    // An edge only gives up part of a corner where it meets a neighbour that has width, or where it follows a curve
    // into one. Without either it covers exactly its own rect.
    pub shares_a_corner: bool,
}

impl SolidEdgeRegion {
    pub(crate) fn compute(geometry: EdgeGeometry, borders_data: &BordersDataDevicePixels) -> Self {
        let EdgeGeometry {
            edge,
            rect,
            radius,
            opposite_radius,
        } = geometry;
        let frame = edge_frame(edge, rect);
        let is_horizontal_edge = matches!(edge, BorderEdge::Top | BorderEdge::Bottom);
        let point = |x: f32, y: f32| FloatPoint { x, y };
        let width_into = borders_data.for_edge(edge).width as f32;
        let joined_border_width = borders_data.for_edge(frame.joined_edge).width;
        let opposite_joined_border_width = borders_data.for_edge(frame.opposite_joined_edge).width;

        let radius_along = |corner: CornerRadius| -> f32 {
            (if is_horizontal_edge {
                corner.horizontal_radius
            } else {
                corner.vertical_radius
            }) as f32
        };
        let radius_into = |corner: CornerRadius| -> f32 {
            (if is_horizontal_edge {
                corner.vertical_radius
            } else {
                corner.horizontal_radius
            }) as f32
        };

        // compute_midpoint() works in page axes, so both its arguments and its result pass through the frame.
        let midpoint = |along: f32, into: f32, width_along: f32| -> FloatPoint {
            let point = if is_horizontal_edge {
                compute_midpoint(along, into, width_into, width_along)
            } else {
                compute_midpoint(into, along, width_along, width_into)
            };
            if is_horizontal_edge {
                point
            } else {
                FloatPoint { x: point.y, y: point.x }
            }
        };

        let point_at = |corner: IntPoint, offset: FloatPoint| -> FloatPoint {
            FloatPoint {
                x: corner.x as f32 + (frame.along.x * offset.x + frame.into.x * offset.y),
                y: corner.y as f32 + (frame.along.y * offset.x + frame.into.y * offset.y),
            }
        };

        let joined_width = joined_border_width as f32;
        let opposite_joined_width = opposite_joined_border_width as f32;

        let joined_corner_has_inner_corner = width_into < radius_into(radius) && joined_width < radius_along(radius);
        let opposite_joined_corner_has_inner_corner =
            width_into < radius_into(opposite_radius) && opposite_joined_width < radius_along(opposite_radius);

        let shares_a_corner = joined_width > 0.0
            || opposite_joined_width > 0.0
            || radius.horizontal_radius > 0
            || radius.vertical_radius > 0
            || opposite_radius.horizontal_radius > 0
            || opposite_radius.vertical_radius > 0;

        let joined_corner_endpoint = midpoint(radius_along(radius), radius_into(radius), joined_width);
        let opposite_joined_corner_endpoint = midpoint(
            radius_along(opposite_radius),
            radius_into(opposite_radius),
            opposite_joined_width,
        );

        let mut points = [FloatPoint::default(); 8];
        let mut next_point = 0;
        let mut push = |point: FloatPoint| {
            points[next_point] = point;
            next_point += 1;
        };
        push(point_at(frame.start_outer, FloatPoint::default()));
        push(point_at(
            frame.start_outer,
            point(
                -joined_corner_endpoint.x,
                radius_into(radius) - joined_corner_endpoint.y,
            ),
        ));

        if joined_corner_has_inner_corner {
            let inner = midpoint(
                radius_along(radius) - joined_width,
                radius_into(radius) - width_into,
                joined_width,
            );
            push(point_at(
                frame.start_inner,
                point(-inner.x, radius_into(radius) - width_into - inner.y),
            ));
            push(point_at(frame.start_inner, FloatPoint::default()));
        } else {
            push(point_at(
                frame.start_inner,
                point(joined_width - radius_along(radius), 0.0),
            ));
        }

        if opposite_joined_corner_has_inner_corner {
            let inner = midpoint(
                radius_along(opposite_radius) - opposite_joined_width,
                radius_into(opposite_radius) - width_into,
                opposite_joined_width,
            );
            push(point_at(frame.end_inner, FloatPoint::default()));
            push(point_at(
                frame.end_inner,
                point(inner.x, radius_into(opposite_radius) - width_into - inner.y),
            ));
        } else {
            push(point_at(
                frame.end_inner,
                point(radius_along(opposite_radius) - opposite_joined_width, 0.0),
            ));
        }

        push(point_at(
            frame.end_outer,
            point(
                opposite_joined_corner_endpoint.x,
                radius_into(opposite_radius) - opposite_joined_corner_endpoint.y,
            ),
        ));
        push(point_at(frame.end_outer, FloatPoint::default()));

        let inner_corner_offset = |width_along: f32| -> FloatSize {
            if is_horizontal_edge {
                FloatSize {
                    width: width_along,
                    height: width_into,
                }
            } else {
                FloatSize {
                    width: width_into,
                    height: width_along,
                }
            }
        };

        Self {
            points,
            radius,
            opposite_radius,
            joined_corner_has_inner_corner,
            opposite_joined_corner_has_inner_corner,
            joined_inner_corner_offset: inner_corner_offset(joined_width),
            opposite_joined_inner_corner_offset: inner_corner_offset(opposite_joined_width),
            shares_a_corner,
        }
    }

    pub(crate) fn append_to(&self, target: &mut Path) {
        let points = &self.points;
        let radius = self.radius;
        let opposite_radius = self.opposite_radius;
        let mut current = 0;
        target.move_to(points[current]);
        current += 1;
        target.elliptical_arc_to(
            points[current],
            FloatSize {
                width: radius.horizontal_radius as f32,
                height: radius.vertical_radius as f32,
            },
            0.0,
            false,
            false,
        );
        current += 1;
        target.line_to(points[current]);
        current += 1;
        if self.joined_corner_has_inner_corner {
            target.elliptical_arc_to(
                points[current],
                FloatSize {
                    width: radius.horizontal_radius as f32 - self.joined_inner_corner_offset.width,
                    height: radius.vertical_radius as f32 - self.joined_inner_corner_offset.height,
                },
                0.0,
                false,
                true,
            );
            current += 1;
        }
        target.line_to(points[current]);
        current += 1;
        if self.opposite_joined_corner_has_inner_corner {
            target.elliptical_arc_to(
                points[current],
                FloatSize {
                    width: opposite_radius.horizontal_radius as f32 - self.opposite_joined_inner_corner_offset.width,
                    height: opposite_radius.vertical_radius as f32 - self.opposite_joined_inner_corner_offset.height,
                },
                0.0,
                false,
                true,
            );
            current += 1;
        }
        target.line_to(points[current]);
        current += 1;
        target.elliptical_arc_to(
            points[current],
            FloatSize {
                width: opposite_radius.horizontal_radius as f32,
                height: opposite_radius.vertical_radius as f32,
            },
            0.0,
            false,
            false,
        );
    }

    pub(crate) fn path(&self) -> Path {
        let mut builder = Path::new();
        self.append_to(&mut builder);
        builder
    }
}

pub(crate) fn paint_border(
    painter: &mut DisplayListRecorder,
    geometry: EdgeGeometry,
    borders_data: &BordersDataDevicePixels,
    path: &mut Path,
    last: bool,
) {
    let EdgeGeometry {
        edge,
        rect,
        radius,
        opposite_radius,
    } = geometry;
    let border_data = *borders_data.for_edge(edge);
    if border_data.width <= 0 {
        return;
    }
    let color = border_color(edge, borders_data);
    let border_style = border_data.line_style;

    // Edges sharing a color are collected into one path and only filled once the color changes, the next edge has no
    // width, or the last edge is reached.
    let flush_queued_edges = |painter: &mut DisplayListRecorder, path: &mut Path| {
        if path.is_empty() {
            return;
        }
        let queued_edges = std::mem::take(path);
        painter.fill_path(FillPathParams {
            force_dark_role: borders_data.force_dark_role,
            path: &queued_edges,
            opacity: 1.0,
            paint_style_or_color: PaintStyleOrColor::Color(color),
            winding_rule: WindingRule::EvenOdd,
            should_anti_alias: ShouldAntiAlias::Yes,
        });
    };

    let is_horizontal_edge = matches!(edge, BorderEdge::Top | BorderEdge::Bottom);
    let frame = edge_frame(edge, rect);

    let paint_double_border = |painter: &mut DisplayListRecorder,
                               path: &mut Path,
                               proportional_line_thickness: f32,
                               outer_style: u8,
                               inner_style: u8| {
        // Each half is painted as a border of its own, deriving its own color from the style it is given.
        flush_queued_edges(painter, path);

        let mut modified_borders_data = *borders_data;
        let scaled = |width: i32| -> i32 { split_line_width(width, proportional_line_thickness) };
        modified_borders_data.top.width = scaled(modified_borders_data.top.width);
        modified_borders_data.right.width = scaled(modified_borders_data.right.width);
        modified_borders_data.bottom.width = scaled(modified_borders_data.bottom.width);
        modified_borders_data.left.width = scaled(modified_borders_data.left.width);

        let mut modified_rect = rect;

        // Outer border, scaled back towards the outer edge of the rect
        if is_horizontal_edge {
            modified_rect.height = scaled(rect.height);
        } else {
            modified_rect.width = scaled(rect.width);
        }
        if edge == BorderEdge::Right {
            modified_rect.x += rect.right() - modified_rect.right();
        } else if edge == BorderEdge::Bottom {
            modified_rect.y += rect.bottom() - modified_rect.bottom();
        }
        modified_borders_data.for_edge_mut(edge).line_style = outer_style;
        paint_border(
            painter,
            EdgeGeometry {
                rect: modified_rect,
                ..geometry
            },
            &modified_borders_data,
            path,
            true,
        );

        // Inner border, with each radius pulled in by the inset of the border that spans it, and
        // reaching back to where the original inner edge was.
        let inset_of = |inset_edge: BorderEdge| -> i32 {
            borders_data.for_edge(inset_edge).width - modified_borders_data.for_edge(inset_edge).width
        };

        let mut modified_radius = radius;
        let mut modified_opposite_radius = opposite_radius;
        let (outer_along_start, outer_along_end) = if is_horizontal_edge {
            (
                modified_radius.horizontal_radius,
                modified_opposite_radius.horizontal_radius,
            )
        } else {
            (
                modified_radius.vertical_radius,
                modified_opposite_radius.vertical_radius,
            )
        };
        {
            let (along_start, into_start) = if is_horizontal_edge {
                (
                    &mut modified_radius.horizontal_radius,
                    &mut modified_radius.vertical_radius,
                )
            } else {
                (
                    &mut modified_radius.vertical_radius,
                    &mut modified_radius.horizontal_radius,
                )
            };
            *along_start = (*along_start - inset_of(frame.joined_edge)).max(0);
            *into_start = (*into_start - inset_of(edge)).max(0);
        }
        {
            let (along_end, into_end) = if is_horizontal_edge {
                (
                    &mut modified_opposite_radius.horizontal_radius,
                    &mut modified_opposite_radius.vertical_radius,
                )
            } else {
                (
                    &mut modified_opposite_radius.vertical_radius,
                    &mut modified_opposite_radius.horizontal_radius,
                )
            };
            *along_end = (*along_end - inset_of(frame.opposite_joined_edge)).max(0);
            *into_end = (*into_end - inset_of(edge)).max(0);
        }

        match edge {
            BorderEdge::Top => modified_rect.y += rect.bottom() - modified_rect.bottom(),
            BorderEdge::Right => modified_rect.x = rect.x,
            BorderEdge::Bottom => modified_rect.y = rect.y,
            BorderEdge::Left => modified_rect.x += rect.right() - modified_rect.right(),
        }

        // The straight run of an edge starts where its corner curve ends, so the inner border only
        // begins further along than the outer one where its curve has been reduced past the inset
        // that moved it inwards.
        let start_shrink = (inset_of(frame.joined_edge) - outer_along_start).max(0);
        let end_shrink = (inset_of(frame.opposite_joined_edge) - outer_along_end).max(0);
        if is_horizontal_edge {
            let rightwards = frame.along.x > 0.0;
            let (right_shrink, left_shrink) = if rightwards {
                (end_shrink, start_shrink)
            } else {
                (start_shrink, end_shrink)
            };
            modified_rect.x += left_shrink;
            modified_rect.width -= left_shrink + right_shrink;
        } else {
            let downwards = frame.along.y > 0.0;
            let (top_shrink, bottom_shrink) = if downwards {
                (start_shrink, end_shrink)
            } else {
                (end_shrink, start_shrink)
            };
            modified_rect.y += top_shrink;
            modified_rect.height -= top_shrink + bottom_shrink;
        }

        modified_borders_data.for_edge_mut(edge).line_style = inner_style;
        paint_border(
            painter,
            EdgeGeometry {
                rect: modified_rect,
                radius: modified_radius,
                opposite_radius: modified_opposite_radius,
                ..geometry
            },
            &modified_borders_data,
            path,
            true,
        );
    };

    // The only difference between Inset/Outset and Solid is the color, and we already handled that above.
    let gfx_line_style = match border_style {
        line_style::NONE | line_style::HIDDEN => return,
        line_style::DOTTED => LineStyle::Dotted,
        line_style::DASHED => LineStyle::Dashed,
        line_style::SOLID | line_style::INSET | line_style::OUTSET => LineStyle::Solid,
        line_style::DOUBLE => {
            // Treat this as two solid borders, each 1/3 of the width.
            paint_double_border(painter, path, 1.0 / 3.0, line_style::SOLID, line_style::SOLID);
            return;
        }
        line_style::GROOVE | line_style::RIDGE => {
            // Two half-width borders
            let (outer, inner) = if border_style == line_style::GROOVE {
                (line_style::INSET, line_style::OUTSET)
            } else {
                (line_style::OUTSET, line_style::INSET)
            };
            paint_double_border(painter, path, 0.5, outer, inner);
            return;
        }
        _ => LineStyle::Solid,
    };

    let width_into = border_data.width as f32;
    let region = SolidEdgeRegion::compute(geometry, borders_data);

    // Fails for an edge too short to hold the pattern, which is painted solid instead.
    if gfx_line_style != LineStyle::Solid {
        let centerline = patterned_border_centerline(geometry, borders_data);
        if is_long_enough_for_pattern(centerline.length(), width_into, gfx_line_style == LineStyle::Dotted) {
            flush_queued_edges(painter, path);
            // The stroke is as wide as the border, so at a shared corner it would spill across the
            // split into its neighbour. A clip to the region a solid edge would have filled cuts
            // it back there.
            if region.shares_a_corner {
                let solid_edge_region_clip = PendingInlineClip::intersecting_path(&region.path(), WindingRule::EvenOdd);
                painter.record_with_inline_clips(&[solid_edge_region_clip], |painter| {
                    stroke_patterned_path(
                        painter,
                        &centerline,
                        gfx_line_style,
                        width_into,
                        color,
                        borders_data.force_dark_role,
                        false,
                    );
                });
            } else {
                stroke_patterned_path(
                    painter,
                    &centerline,
                    gfx_line_style,
                    width_into,
                    color,
                    borders_data.force_dark_role,
                    false,
                );
            }
            return;
        }
    }

    region.append_to(path);

    // If the joined border has a width and the same color, combine them to draw together.
    if last
        || borders_data.for_edge(frame.opposite_joined_edge).width <= 0
        || color != border_color(frame.opposite_joined_edge, borders_data)
    {
        flush_queued_edges(painter, path);
    }
}

// The width of one line of a double, groove or ridge edge, which splits its width in the given proportion.
// AD-HOC: We clamp the individual lines to 1px thick if they're less so that they don't disappear entirely.
//         This matches other browsers and is allowable per the spec, where the thickness is implementation-defined.
// FIXME: Converting to floats and back is awkward, can we somehow do all this processing using CSSPixels?
pub(super) fn split_line_width(width: i32, proportional_line_thickness: f32) -> i32 {
    (width as f32 * proportional_line_thickness).max(1.0) as i32
}

// When every present edge resolves to the same color and to a solid line, or every one to a double line, nothing has
// to be attributed to one edge or another: the border is the ring between the border box and the padding box, which
// the player fills in a single draw instead of rasterizing four edge regions as a path.
#[derive(Clone, Copy)]
struct UniformSolidBorder {
    color: Color,
    double: bool,
}

fn uniform_solid_border(borders_data: &BordersDataDevicePixels) -> Option<UniformSolidBorder> {
    let mut uniform: Option<UniformSolidBorder> = None;
    for edge in BorderEdge::ALL {
        let border_data = borders_data.for_edge(edge);
        if border_data.width <= 0 {
            continue;
        }
        let double = match border_data.line_style {
            line_style::SOLID | line_style::INSET | line_style::OUTSET => false,
            line_style::DOUBLE => true,
            _ => return None,
        };
        let edge_uniform = UniformSolidBorder {
            color: border_color(edge, borders_data),
            double,
        };
        if uniform.is_some_and(|uniform| uniform.color != edge_uniform.color || uniform.double != edge_uniform.double) {
            return None;
        }
        uniform = Some(edge_uniform);
    }
    uniform
}

fn paint_uniform_solid_border(
    painter: &mut DisplayListRecorder,
    border_rect: IntRect,
    corner_radii: CornerRadii,
    borders_data: &BordersDataDevicePixels,
    uniform: UniformSolidBorder,
) {
    let widths = [
        borders_data.top.width,
        borders_data.right.width,
        borders_data.bottom.width,
        borders_data.left.width,
    ];
    if !uniform.double {
        painter.fill_rounded_rect_ring(
            border_rect,
            corner_radii,
            widths,
            uniform.color,
            borders_data.force_dark_role,
        );
        return;
    }

    // Two lines of a third of the width each, as paint_border splits a double edge. The inner ring is pulled in
    // by the gap between the lines, which also takes that much off each radius, and its inner outline is the
    // padding box either way. An absent edge stays absent rather than being clamped up to a 1px line.
    let line_widths = widths.map(|width| {
        if width > 0 {
            split_line_width(width, 1.0 / 3.0)
        } else {
            0
        }
    });
    painter.fill_rounded_rect_ring(
        border_rect,
        corner_radii,
        line_widths,
        uniform.color,
        borders_data.force_dark_role,
    );
    let [top_inset, right_inset, bottom_inset, left_inset]: [i32; 4] =
        std::array::from_fn(|edge| widths[edge] - line_widths[edge]);
    let inner_corner = |corner: CornerRadius, horizontal_inset: i32, vertical_inset: i32| CornerRadius {
        horizontal_radius: (corner.horizontal_radius - horizontal_inset).max(0),
        vertical_radius: (corner.vertical_radius - vertical_inset).max(0),
    };
    let inner_corner_radii = CornerRadii {
        top_left: inner_corner(corner_radii.top_left, left_inset, top_inset),
        top_right: inner_corner(corner_radii.top_right, right_inset, top_inset),
        bottom_right: inner_corner(corner_radii.bottom_right, right_inset, bottom_inset),
        bottom_left: inner_corner(corner_radii.bottom_left, left_inset, bottom_inset),
    };
    painter.fill_rounded_rect_ring(
        border_rect.shrunken(top_inset, right_inset, bottom_inset, left_inset),
        inner_corner_radii,
        line_widths,
        uniform.color,
        borders_data.force_dark_role,
    );
}

// When every edge shares a width, color and style there is nothing to attribute to one edge or the other, so the whole
// border is stroked as a single closed centerline. Splitting it per edge instead would cut each corner dash in two, and
// two separately flattened and antialiased strokes never join cleanly.
fn paint_uniform_patterned_border(
    painter: &mut DisplayListRecorder,
    border_rect: IntRect,
    corner_radii: CornerRadii,
    borders_data: &BordersDataDevicePixels,
) {
    let width = borders_data.top.width as f32;
    let half_width = width / 2.0;

    let left = border_rect.x as f32 + half_width;
    let top = border_rect.y as f32 + half_width;
    let right = border_rect.right() as f32 - half_width;
    let bottom = border_rect.bottom() as f32 - half_width;

    let centerline_radii = |corner: CornerRadius| -> FloatSize {
        let radii = FloatSize {
            width: (corner.horizontal_radius as f32 - half_width).max(0.0),
            height: (corner.vertical_radius as f32 - half_width).max(0.0),
        };
        if radii.width <= 0.0 || radii.height <= 0.0 {
            return FloatSize {
                width: 0.0,
                height: 0.0,
            };
        }
        radii
    };
    let mut top_left = centerline_radii(corner_radii.top_left);
    let mut top_right = centerline_radii(corner_radii.top_right);
    let mut bottom_right = centerline_radii(corner_radii.bottom_right);
    let mut bottom_left = centerline_radii(corner_radii.bottom_left);

    // https://drafts.csswg.org/css-backgrounds-3/#overlapping-curves
    // Corner curves must not overlap: When the sum of any two adjacent border radii exceeds the size of the border
    // box, UAs must proportionally reduce the used values of all border radii until none of them overlap.
    // AD-HOC: The reduction has to run again for the centerline, because a radius narrower than half the border
    //         collapses to nothing there instead of shrinking along with the rest, which lets two curves that do fit
    //         the border box overlap.

    // The algorithm for reducing radii is as follows:
    // Let f = min(Li/Si), where i ∈ {top, right, bottom, left}, Si is the sum of the two corresponding radii of the
    // corners on side i, and Ltop = Lbottom = the width of the box, and Lleft = Lright = the height of the box.
    let mut f = 1.0f32;
    let mut ratio_for_side = |sum_of_radii: f32, side_length: f32| {
        if sum_of_radii > side_length {
            f = f.min(side_length / sum_of_radii);
        }
    };
    ratio_for_side(top_left.width + top_right.width, right - left);
    ratio_for_side(bottom_left.width + bottom_right.width, right - left);
    ratio_for_side(top_right.height + bottom_right.height, bottom - top);
    ratio_for_side(top_left.height + bottom_left.height, bottom - top);
    // If f < 1, then all corner radii are reduced by multiplying them by f.
    if f < 1.0 {
        for corner in [&mut top_left, &mut top_right, &mut bottom_right, &mut bottom_left] {
            corner.width *= f;
            corner.height *= f;
        }
    }

    let is_empty = |size: FloatSize| size.width <= 0.0 || size.height <= 0.0;

    // Starting halfway along the top edge puts the seam on an axis of symmetry.
    let start_x = ((left + right) / 2.0).clamp(left + top_left.width, right - top_right.width);

    let mut centerline = Path::new();
    centerline.move_to(FloatPoint { x: start_x, y: top });
    centerline.line_to(FloatPoint {
        x: right - top_right.width,
        y: top,
    });
    if !is_empty(top_right) {
        centerline.elliptical_arc_to(
            FloatPoint {
                x: right,
                y: top + top_right.height,
            },
            top_right,
            0.0,
            false,
            true,
        );
    }
    centerline.line_to(FloatPoint {
        x: right,
        y: bottom - bottom_right.height,
    });
    if !is_empty(bottom_right) {
        centerline.elliptical_arc_to(
            FloatPoint {
                x: right - bottom_right.width,
                y: bottom,
            },
            bottom_right,
            0.0,
            false,
            true,
        );
    }
    centerline.line_to(FloatPoint {
        x: left + bottom_left.width,
        y: bottom,
    });
    if !is_empty(bottom_left) {
        centerline.elliptical_arc_to(
            FloatPoint {
                x: left,
                y: bottom - bottom_left.height,
            },
            bottom_left,
            0.0,
            false,
            true,
        );
    }
    centerline.line_to(FloatPoint {
        x: left,
        y: top + top_left.height,
    });
    if !is_empty(top_left) {
        centerline.elliptical_arc_to(
            FloatPoint {
                x: left + top_left.width,
                y: top,
            },
            top_left,
            0.0,
            false,
            true,
        );
    }
    centerline.line_to(FloatPoint { x: start_x, y: top });
    centerline.close();

    let style = if borders_data.top.line_style == line_style::DOTTED {
        LineStyle::Dotted
    } else {
        LineStyle::Dashed
    };
    stroke_patterned_path(
        painter,
        &centerline,
        style,
        width,
        borders_data.top.color,
        borders_data.force_dark_role,
        true,
    );
}

#[derive(Clone, Copy)]
pub(crate) struct EdgeGeometry {
    pub edge: BorderEdge,
    pub rect: IntRect,
    pub radius: CornerRadius,
    pub opposite_radius: CornerRadius,
}

fn has_no_border(borders_data: &BordersDataDevicePixels) -> bool {
    borders_data.top.width <= 0
        && borders_data.right.width <= 0
        && borders_data.left.width <= 0
        && borders_data.bottom.width <= 0
}

// When every edge shares a width, color and style there is nothing to attribute to one edge or the other, so the
// whole border is stroked as a single closed centerline, unless a side is too short for the pattern and has to fall
// back to a solid line through the per-edge painting.
fn paints_uniform_patterned_border(border_rect: IntRect, borders_data: &BordersDataDevicePixels) -> bool {
    let style = borders_data.top.line_style;
    if !(style == line_style::DASHED || style == line_style::DOTTED) || !borders_data.all_are_equal() {
        return false;
    }
    let width = borders_data.top.width as f32;
    let dotted = style == line_style::DOTTED;
    is_long_enough_for_pattern(border_rect.width as f32, width, dotted)
        && is_long_enough_for_pattern(border_rect.height as f32, width, dotted)
}

pub fn paint_all_borders(
    painter: &mut DisplayListRecorder,
    border_rect: IntRect,
    corner_radii: CornerRadii,
    borders_data: &BordersDataDevicePixels,
) {
    if has_no_border(borders_data) {
        return;
    }

    if paints_uniform_patterned_border(border_rect, borders_data) {
        paint_uniform_patterned_border(painter, border_rect, corner_radii, borders_data);
        return;
    }

    if let Some(uniform) = uniform_solid_border(borders_data) {
        paint_uniform_solid_border(painter, border_rect, corner_radii, borders_data, uniform);
        return;
    }

    let geometries = edge_geometries(border_rect, corner_radii, borders_data);

    // Find the first border that has a different color than the previous one, then start painting
    // from that border.
    let edges = BorderEdge::ALL;
    let mut start_index = 0;
    for i in 0..edges.len() {
        if border_color(edges[i], borders_data) != border_color(edges[(i + 1) % edges.len()], borders_data) {
            start_index = (i + 1) % edges.len();
            break;
        }
    }

    let mut path = Path::new();
    for i in 0..edges.len() {
        let last = i == edges.len() - 1;
        let geometry = geometries[(start_index + i) % edges.len()];
        paint_border(painter, geometry, borders_data, &mut path, last);
    }
}

pub(crate) fn edge_geometries(
    border_rect: IntRect,
    corner_radii: CornerRadii,
    borders_data: &BordersDataDevicePixels,
) -> [EdgeGeometry; 4] {
    let mut top_left = corner_radii.top_left;
    let mut top_right = corner_radii.top_right;
    let mut bottom_right = corner_radii.bottom_right;
    let mut bottom_left = corner_radii.bottom_left;
    let zero = CornerRadius {
        horizontal_radius: 0,
        vertical_radius: 0,
    };

    // Disable border radii if the corresponding borders don't exist:
    if borders_data.bottom.width <= 0 && borders_data.left.width <= 0 {
        bottom_left = zero;
    }
    if borders_data.bottom.width <= 0 && borders_data.right.width <= 0 {
        bottom_right = zero;
    }
    if borders_data.top.width <= 0 && borders_data.left.width <= 0 {
        top_left = zero;
    }
    if borders_data.top.width <= 0 && borders_data.right.width <= 0 {
        top_right = zero;
    }

    let top_border_rect = IntRect::new(
        border_rect.x + top_left.horizontal_radius,
        border_rect.y,
        border_rect.width - top_left.horizontal_radius - top_right.horizontal_radius,
        borders_data.top.width,
    );
    let right_border_rect = IntRect::new(
        border_rect.x + (border_rect.width - borders_data.right.width),
        border_rect.y + top_right.vertical_radius,
        borders_data.right.width,
        border_rect.height - top_right.vertical_radius - bottom_right.vertical_radius,
    );
    let bottom_border_rect = IntRect::new(
        border_rect.x + bottom_left.horizontal_radius,
        border_rect.y + (border_rect.height - borders_data.bottom.width),
        border_rect.width - bottom_left.horizontal_radius - bottom_right.horizontal_radius,
        borders_data.bottom.width,
    );
    let left_border_rect = IntRect::new(
        border_rect.x,
        border_rect.y + top_left.vertical_radius,
        borders_data.left.width,
        border_rect.height - top_left.vertical_radius - bottom_left.vertical_radius,
    );

    [
        EdgeGeometry {
            edge: BorderEdge::Top,
            rect: top_border_rect,
            radius: top_left,
            opposite_radius: top_right,
        },
        EdgeGeometry {
            edge: BorderEdge::Right,
            rect: right_border_rect,
            radius: top_right,
            opposite_radius: bottom_right,
        },
        EdgeGeometry {
            edge: BorderEdge::Bottom,
            rect: bottom_border_rect,
            radius: bottom_right,
            opposite_radius: bottom_left,
        },
        EdgeGeometry {
            edge: BorderEdge::Left,
            rect: left_border_rect,
            radius: bottom_left,
            opposite_radius: top_left,
        },
    ]
}

pub(crate) fn paint_box_borders_from_style<O: Observer>(
    recorder: &mut PaintRecorder<'_, O>,
    paintable: NodeSlotId,
    facts: &BasePaintFacts,
) {
    let border = crate::painting::paintable_geometry::committed_border(recorder.source, paintable);
    let border_box_rect = crate::painting::paintable_geometry::absolute_border_box_rect(recorder.source, paintable);
    let border_radii = recorder.border_radii(paintable);
    paint_borders_from_style(
        recorder,
        paintable,
        facts,
        border,
        border_box_rect,
        border_radii,
        ALL_PIECE_EDGES,
    );
}

pub(crate) fn paint_borders_from_style<O: Observer>(
    recorder: &mut PaintRecorder<'_, O>,
    paintable: NodeSlotId,
    facts: &BasePaintFacts,
    border: FfiPixelBox,
    border_box_rect: CssPixelRect,
    border_radii: crate::painting::border_radii::BorderRadii,
    present_edges: u8,
) {
    let converter = recorder.converter;
    let Some(style) = recorder.source.node_style_if_live(paintable) else {
        return;
    };
    let mut borders_data = style_borders_data(style, border, ALL_PIECE_EDGES, &converter);
    let mut css_border_widths = present_css_border_widths(style, border, ALL_PIECE_EDGES);
    // NB: The native appearance of a devolvable widget draws a thin solid line along the outer edge of whatever border
    //     its style gives it, which is the inset or outset border it shows once devolved.
    if crate::painting::visual_context::node_values::has_native_appearance(style, recorder.source, paintable) {
        let native_width = CssPixels::from_integer(NATIVE_APPEARANCE_BORDER_WIDTH_PX);
        for (side, css_width) in [
            &mut borders_data.top,
            &mut borders_data.right,
            &mut borders_data.bottom,
            &mut borders_data.left,
        ]
        .into_iter()
        .zip(css_border_widths.iter_mut())
        {
            if side.width == 0 {
                continue;
            }
            side.width = converter.enclosing_device_pixels(native_width);
            side.line_style = line_style::SOLID;
            *css_width = native_width;
        }
    }
    paint_box_borders(
        recorder,
        paintable,
        facts,
        border_box_rect,
        css_border_widths,
        present_edges,
        &borders_data,
        border_radii,
    );
}

#[expect(clippy::too_many_arguments)]
pub(crate) fn paint_box_borders<O: Observer>(
    recorder: &mut PaintRecorder<'_, O>,
    paintable: NodeSlotId,
    facts: &BasePaintFacts,
    border_box_rect: CssPixelRect,
    css_border_widths: [CssPixels; 4],
    present_edges: u8,
    borders_data: &BordersDataDevicePixels,
    border_radii: crate::painting::border_radii::BorderRadii,
) {
    if facts.paints_border_image
        && crate::painting::record::paint::border_image::paint_border_image(
            recorder,
            paintable,
            css_border_widths,
            present_edges,
            border_box_rect,
        )
    {
        return;
    }
    let converter = recorder.converter;
    if let Some(border_shape) = crate::painting::border_shape::BorderShape::of(
        recorder.source,
        paintable,
        borders_data,
        converter.device_pixels_per_css_pixel(),
    ) {
        paint_border_shape(&mut recorder.recorder, &border_shape, borders_data.force_dark_role);
        return;
    }
    let device_border_rect = converter.rounded_device_rect(border_box_rect);
    let corner_radii = border_radii.as_corners(&converter);
    if let Some(style) = recorder.source.node_style_if_live(paintable) {
        let shapes = CornerShapes::of(style);
        if shapes.needs_contour(corner_radii) {
            paint_shaped_borders(
                &mut recorder.recorder,
                device_border_rect,
                corner_radii,
                shapes,
                borders_data,
            );
            return;
        }
    }
    paint_all_borders(&mut recorder.recorder, device_border_rect, corner_radii, borders_data);
}

// https://drafts.csswg.org/css-borders-4/#border-shape-syntax
// FIXME: Draw the border's line style along the shape. Every style is drawn solid for now.
fn paint_border_shape(
    painter: &mut DisplayListRecorder,
    border_shape: &crate::painting::border_shape::BorderShape,
    force_dark_role: ForceDarkRole,
) {
    use crate::painting::border_shape::BorderShape;
    match border_shape {
        // Single shape: the border is rendered as a stroke along the shape's path, with the stroke width determined by
        // the relevant side's computed border width.
        BorderShape::Stroke {
            path,
            width,
            color: Some(color),
            ..
        } => painter.stroke_path(StrokePathParams {
            force_dark_role,
            cap_style: CapStyle::Butt,
            join_style: JoinStyle::Miter,
            // INTEROP: Corners of the shape stay sharp however acute they are, as in other engines.
            miter_limit: 1000.0,
            dash_array: Vec::new(),
            dash_offset: 0.0,
            path,
            opacity: 1.0,
            paint_style_or_color: PaintStyleOrColor::Color(*color),
            thickness: *width,
            should_anti_alias: ShouldAntiAlias::Yes,
        }),
        // Two shapes: the border is rendered as the area between the two paths.
        BorderShape::Fill { color: Some(color), .. } => {
            let Some(area) = border_shape.fill_area() else {
                return;
            };
            painter.fill_path(FillPathParams {
                force_dark_role,
                path: &area,
                opacity: 1.0,
                paint_style_or_color: PaintStyleOrColor::Color(*color),
                winding_rule: WindingRule::EvenOdd,
                should_anti_alias: ShouldAntiAlias::Yes,
            });
        }
        _ => {}
    }
}

// https://drafts.csswg.org/css-borders-4/#corner-shape-rendering
// An element's border is rendered in the area between its outer contour and its inner contour.
// FIXME: Draw the dashed, dotted, double, groove, ridge, inset and outset styles along the contour. Every
//        style is drawn solid for now.
fn paint_shaped_borders(
    painter: &mut DisplayListRecorder,
    border_rect: IntRect,
    corner_radii: CornerRadii,
    shapes: CornerShapes,
    borders_data: &BordersDataDevicePixels,
) {
    if has_no_border(borders_data) {
        return;
    }
    let border_rect = border_rect.to_float();
    let widths = border_insets(borders_data);
    let mut ring = Path::new();
    append_border_contour_path(&mut ring, border_rect, corner_radii, shapes, Insets::default());
    append_border_contour_path(&mut ring, border_rect, corner_radii, shapes, widths);
    fill_shaped_ring(painter, border_rect, borders_data, &ring, WindingRule::EvenOdd);
}

fn border_insets(borders_data: &BordersDataDevicePixels) -> Insets {
    Insets {
        top: f64::from(borders_data.top.width.max(0)),
        right: f64::from(borders_data.right.width.max(0)),
        bottom: f64::from(borders_data.bottom.width.max(0)),
        left: f64::from(borders_data.left.width.max(0)),
    }
}

pub(super) fn fill_shaped_ring(
    painter: &mut DisplayListRecorder,
    border_rect: libgfx_rust::FloatRect,
    borders_data: &BordersDataDevicePixels,
    ring: &Path,
    winding_rule: WindingRule,
) {
    let fill_ring = |painter: &mut DisplayListRecorder, color: Color| {
        painter.fill_path(FillPathParams {
            force_dark_role: borders_data.force_dark_role,
            path: ring,
            opacity: 1.0,
            paint_style_or_color: PaintStyleOrColor::Color(color),
            winding_rule,
            should_anti_alias: ShouldAntiAlias::Yes,
        });
    };

    let colors =
        BorderEdge::ALL.map(|edge| (borders_data.for_edge(edge).width > 0).then(|| border_color(edge, borders_data)));
    let present_colors = colors.iter().flatten().copied().collect::<Vec<_>>();
    if present_colors.windows(2).all(|pair| pair[0] == pair[1]) {
        fill_ring(painter, present_colors[0]);
        return;
    }

    // Each edge owns the part of the ring between the miter lines that run from the outer corners of the border box
    // in the direction of the adjacent border widths, up to the center lines of the box, as rounded and square
    // corners split their edges.
    let (left, top) = (f64::from(border_rect.x), f64::from(border_rect.y));
    let (right, bottom) = (left + f64::from(border_rect.width), top + f64::from(border_rect.height));
    let (center_x, center_y) = ((left + right) / 2.0, (top + bottom) / 2.0);
    let miter = |corner: (f64, f64), horizontal_width: f64, vertical_width: f64| {
        let toward = ((center_x - corner.0).signum(), (center_y - corner.1).signum());
        let (mut x, mut y) = (horizontal_width * toward.0, vertical_width * toward.1);
        if x == 0.0 && y == 0.0 {
            (x, y) = toward;
        }
        let distance_to = |delta: f64, step: f64| {
            if step == 0.0 {
                f64::INFINITY
            } else {
                (delta / step).abs()
            }
        };
        let scale = distance_to(center_x - corner.0, x).min(distance_to(center_y - corner.1, y));
        (corner.0 + x * scale, corner.1 + y * scale)
    };
    let widths = border_insets(borders_data);
    let top_left = miter((left, top), widths.left, widths.top);
    let top_right = miter((right, top), widths.right, widths.top);
    let bottom_right = miter((right, bottom), widths.right, widths.bottom);
    let bottom_left = miter((left, bottom), widths.left, widths.bottom);
    let wedges = [
        [(left, top), (right, top), top_right, top_left],
        [(right, top), (right, bottom), bottom_right, top_right],
        [(right, bottom), (left, bottom), bottom_left, bottom_right],
        [(left, bottom), (left, top), top_left, bottom_left],
    ];
    for (color, wedge) in colors.into_iter().zip(wedges) {
        let Some(color) = color else {
            continue;
        };
        let mut wedge_path = Path::new();
        wedge_path.move_to(FloatPoint {
            x: wedge[0].0 as f32,
            y: wedge[0].1 as f32,
        });
        for &(x, y) in &wedge[1..] {
            wedge_path.line_to(FloatPoint {
                x: x as f32,
                y: y as f32,
            });
        }
        wedge_path.close();
        painter.record_with_inline_clips(
            &[PendingInlineClip::intersecting_path(&wedge_path, WindingRule::Nonzero)],
            |painter| fill_ring(painter, color),
        );
    }
}
