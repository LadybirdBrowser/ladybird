/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The float area of floats with a shape-outside, which the line boxes beside them wrap around.
// https://drafts.csswg.org/css-shapes-1/#shapes-from-box-values

use crate::css::computed_value_views::LengthPercentageRef;
use crate::css::css_enums::keyword;
use crate::css::css_pixels::{CssPixelRect, CssPixels};
use crate::css::style_value::StyleValueData;
use crate::layout::geometry::{Frame, Sides};
use crate::layout::style_values::StyleValues;
use crate::layout::used_values::RootInputCells;
use crate::painting::border_radii::{BorderRadii, normalize_border_radii_data};
use crate::painting::style_queries;
use crate::painting::visual_context::{basic_shapes, node_values};
use libgfx_rust::path::Path;

/// The float area of a float, as polylines through its edges in the frame of the flow the float is in, relative to
/// the frame origin of the float's margin box, and the shape-margin around them.
#[derive(Debug, PartialEq)]
pub(crate) struct FloatShape {
    contours: Vec<Vec<(f32, f32)>>,
    margin: f32,
    /// Whether the float area is made of whole pixels, as for a shape that other engines rasterize.
    in_whole_pixels: bool,
    /// The block extent of the shape with the shape-margin around it.
    block_start: f32,
    block_end: f32,
    /// The size of the float's margin box, which clips the float area.
    // https://drafts.csswg.org/css-shapes-1/#relation-to-box-model-and-float-behavior
    inline_size: f32,
    block_size: f32,
}

impl FloatShape {
    /// Whether the float area may take up space beside a line that starts at `offset`, relative to the float's margin
    /// box, or at any offset after it.
    pub(crate) fn reaches_block_offset(&self, offset: f32) -> bool {
        offset < self.block_end_in_margin_box()
    }

    /// Where the float area ends within the float's margin box, at the end of a row of pixels for one made of whole
    /// pixels.
    fn block_end_in_margin_box(&self) -> f32 {
        let block_end = if self.in_whole_pixels {
            self.block_end.ceil()
        } else {
            self.block_end
        };
        block_end.min(self.block_size)
    }

    /// The first block offset after `offset`, relative to the float's margin box, at which the float area may take up
    /// less space beside a line that starts there. Beside an edge that slopes, that is the next pixel. Elsewhere, it is
    /// as many whole pixels down as keep the line from passing where an edge starts to slope or ends.
    pub(crate) fn next_narrowing_offset_after(&self, offset: f32) -> f32 {
        let margin = self.margin;
        let mut distance = (self.block_end_in_margin_box() - offset).ceil();
        let mut note = |start: f32, end: f32| {
            if start <= offset && offset < end {
                distance = distance.min(1.0);
            } else if start > offset {
                distance = distance.min((start - offset).floor());
            }
        };
        for contour in &self.contours {
            for pair in contour.windows(2) {
                let ((x0, y0), (x1, y1)) = (pair[0], pair[1]);
                let (top, bottom) = (y0.min(y1), y0.max(y1));
                if x0 != x1 {
                    note(top - margin, bottom + margin);
                } else {
                    // NB: Along a vertical edge, the float area changes only around the edge's ends.
                    note(top - margin, top + margin);
                    note(bottom - margin, bottom + margin);
                }
            }
        }
        offset + distance.max(1.0)
    }

    /// The inline extent that the float area takes up beside a line between the two block offsets, relative to the
    /// float's margin box, or None where the line does not reach the float area.
    pub(crate) fn excluded_interval(&self, line_start: f32, line_end: f32) -> Option<(f32, f32)> {
        // NB: A float area made of whole pixels takes up the rows of pixels that the line reaches into.
        let (line_start, line_end) = if self.in_whole_pixels && line_end > line_start {
            (line_start.floor(), line_end.ceil())
        } else {
            (line_start, line_end)
        };
        // NB: The margin box clips the float area, so only the part of the line beside it counts.
        let (line_start, line_end) = if line_end > line_start {
            (line_start.max(0.0), line_end.min(self.block_size))
        } else {
            (line_start, line_end)
        };
        // NB: A line that only touches the float area does not wrap around it. A line without block size wraps
        //     around the float area at its block offset.
        let overlaps = if line_end <= line_start {
            line_start >= self.block_start
                && line_start < self.block_end
                && line_start >= 0.0
                && line_start < self.block_size
        } else {
            line_start < self.block_end && line_end > self.block_start
        };
        if !overlaps {
            return None;
        }
        let margin = self.margin;
        let inline_size = self.inline_size;
        let (reach_start, reach_end) = (line_start - margin, line_end.max(line_start) + margin);
        let mut low = f32::INFINITY;
        let mut high = f32::NEG_INFINITY;
        let include = |contour_low: &mut f32, contour_high: &mut f32, x: f32, y: f32| {
            // https://drafts.csswg.org/css-shapes-1/#shape-margin-property
            // The shape-margin adds the points within its distance of the shape to the float area.
            let distance = if y < line_start {
                line_start - y
            } else if y > line_end {
                y - line_end
            } else {
                0.0
            };
            // NB: A point that only touches the margin around it does not reach the line.
            if distance > margin || (margin > 0.0 && distance == margin) {
                return;
            }
            let reach = (margin * margin - distance * distance).max(0.0).sqrt();
            *contour_low = contour_low.min(x - reach);
            *contour_high = contour_high.max(x + reach);
        };
        for contour in &self.contours {
            let (mut contour_low, mut contour_high) = (f32::INFINITY, f32::NEG_INFINITY);
            let mut include = |x: f32, y: f32| include(&mut contour_low, &mut contour_high, x, y);
            for pair in contour.windows(2) {
                let ((x0, y0), (x1, y1)) = (pair[0], pair[1]);
                // NB: Without a shape-margin, the edges next to a horizontal edge reach as far as it does.
                if y0 == y1 {
                    if margin > 0.0 {
                        include(x0, y0);
                        include(x1, y1);
                    }
                    continue;
                }
                let (top, bottom) = (y0.min(y1), y0.max(y1));
                if bottom < reach_start || top > reach_end {
                    continue;
                }
                // NB: An edge that only touches a line with a block size does not reach it.
                if margin == 0.0
                    && line_end > line_start
                    && ((bottom == line_start && top <= line_start) || (top == line_end && bottom >= line_end))
                {
                    continue;
                }
                let slope = (x1 - x0) / (y1 - y0);
                let x_at = |y: f32| x0 + slope * (y - y0);
                let clipped_top = top.max(reach_start);
                let clipped_bottom = bottom.min(reach_end);
                include(x_at(clipped_top), clipped_top);
                include(x_at(clipped_bottom), clipped_bottom);
                // NB: Where the edge crosses the line, it is as close to the line as it gets.
                for y in [line_start, line_end] {
                    if y > clipped_top && y < clipped_bottom {
                        include(x_at(y), y);
                    }
                }
                // NB: Beyond the line, the margin around the edge reaches furthest where its distance from the line
                //     grows as fast as the edge moves along the line, which is where the edge's normal points at the
                //     nearest edge of the line.
                if margin > 0.0 {
                    let offset = slope * margin / (1.0 + slope * slope).sqrt();
                    for (edge, beyond) in [(line_start, -1.0f32), (line_end, 1.0f32)] {
                        for y in [edge + offset, edge - offset] {
                            if (y - edge) * beyond > 0.0 && y > clipped_top && y < clipped_bottom {
                                include(x_at(y), y);
                            }
                        }
                    }
                }
            }
            // NB: Only the part of the float area within the margin box counts.
            if contour_low <= contour_high && contour_high >= 0.0 && contour_low <= inline_size {
                low = low.min(contour_low.max(0.0));
                high = high.max(contour_high.min(inline_size));
            }
        }
        if self.in_whole_pixels {
            (low, high) = (low.floor(), high.ceil());
        }
        (low <= high).then_some((low, high))
    }
}

/// The shape-outside of a float in a flow whose frame is `frame`, given the float's cells in that frame and the inline
/// size of its containing block, which percentages of its shape-margin resolve against.
pub(crate) fn float_shape(
    style: &StyleValues<'_>,
    cells: &RootInputCells,
    frame: Frame,
    percentage_basis: CssPixels,
) -> Option<FloatShape> {
    let misc = style.misc_layout();
    let shape_outside = style_queries::handle_value(&misc.shape_outside)?;
    let (shape, shape_box) = match shape_outside {
        StyleValueData::BasicShape { shape } => (Some(shape.as_ref()), keyword::MARGIN_BOX),
        StyleValueData::Keyword { keyword } => match *keyword {
            keyword::MARGIN_BOX | keyword::BORDER_BOX | keyword::PADDING_BOX | keyword::CONTENT_BOX => (None, *keyword),
            _ => return None,
        },
        StyleValueData::ValueList { values, .. } => match values.as_slice() {
            [shape, shape_box] => match shape_box.data() {
                StyleValueData::Keyword { keyword } => (Some(shape.data().basic_shape()?), *keyword),
                _ => return None,
            },
            _ => return None,
        },
        // FIXME: Shapes from images.
        _ => return None,
    };

    let in_physical = |top, right, bottom, left| {
        Sides {
            top,
            right,
            bottom,
            left,
        }
        .in_frame(frame, Frame::PHYSICAL)
    };
    let margin = in_physical(
        cells.margin_top,
        cells.margin_right,
        cells.margin_bottom,
        cells.margin_left,
    );
    let border = in_physical(
        cells.border_top,
        cells.border_right,
        cells.border_bottom,
        cells.border_left,
    );
    let padding = in_physical(
        cells.padding_top,
        cells.padding_right,
        cells.padding_bottom,
        cells.padding_left,
    );
    let content_size = frame.size_to_physical(cells.content_inline_size, cells.content_block_size);
    let border_box = CssPixelRect::new(
        margin.left,
        margin.top,
        content_size.width + border.left + border.right + padding.left + padding.right,
        content_size.height + border.top + border.bottom + padding.top + padding.bottom,
    );
    let margin_box_size = crate::layout::FfiCssPixelSize {
        width: border_box.width + margin.left + margin.right,
        height: border_box.height + margin.top + margin.bottom,
    };
    let inset = |rect: CssPixelRect, sides: Sides| {
        CssPixelRect::new(
            rect.x + sides.left,
            rect.y + sides.top,
            (rect.width - sides.left - sides.right).max(CssPixels::default()),
            (rect.height - sides.top - sides.bottom).max(CssPixels::default()),
        )
    };
    let padding_box = inset(border_box, border);
    let content_box = inset(padding_box, padding);
    let margin_box = CssPixelRect::new(
        CssPixels::default(),
        CssPixels::default(),
        margin_box_size.width,
        margin_box_size.height,
    );
    let reference_box = match shape_box {
        keyword::BORDER_BOX => border_box,
        keyword::PADDING_BOX => padding_box,
        keyword::CONTENT_BOX => content_box,
        _ => margin_box,
    };

    // NB: Other engines rasterize the shapes whose edges are not made of straight lines and ellipses, so these float
    //     areas cover the whole pixels they reach into.
    let in_whole_pixels = shape.is_some_and(|shape| match shape.kind {
        basic_shapes::basic_shape_kind::PATH | basic_shapes::basic_shape_kind::SHAPE => true,
        basic_shapes::basic_shape_kind::POLYGON => shape
            .v0
            .optional_data()
            .is_some_and(|radius| LengthPercentageRef::over(radius).to_px(CssPixels::default()) > CssPixels::default()),
        _ => false,
    });
    let path = match shape {
        Some(shape) => basic_shapes::basic_shape_device_path(shape, reference_box, 1.0).0,
        None => {
            // https://drafts.csswg.org/css-shapes-1/#shapes-from-box-values
            // The shape is the box, with the corners its border-radius gives it.
            let radii = border_radii(style, border_box);
            let radii = match shape_box {
                keyword::PADDING_BOX => radii.shrunken(border.top, border.right, border.bottom, border.left),
                keyword::CONTENT_BOX => radii.shrunken(
                    border.top + padding.top,
                    border.right + padding.right,
                    border.bottom + padding.bottom,
                    border.left + padding.left,
                ),
                keyword::MARGIN_BOX => basic_shapes::margin_box_border_radii(
                    border_box,
                    radii,
                    [margin.top, margin.right, margin.bottom, margin.left],
                ),
                _ => radii,
            };
            let local = basic_shapes::rounded_rect_path(
                0.0,
                reference_box.width.to_float(),
                reference_box.height.to_float(),
                0.0,
                radii,
            );
            local.copy_transformed([
                1.0,
                0.0,
                0.0,
                1.0,
                reference_box.x.to_float(),
                reference_box.y.to_float(),
            ])
        }
    };

    // https://drafts.csswg.org/css-shapes-1/#shape-margin-property
    // Percentages resolve against the inline size of the containing block.
    let shape_margin = style_queries::handle_value(&misc.shape_margin)
        .map_or(CssPixels::default(), |value| {
            LengthPercentageRef::over(value).to_px(percentage_basis)
        })
        .to_float()
        .max(0.0);
    Some(shape_in_frame(
        &path,
        frame,
        margin_box_size.width.to_float(),
        margin_box_size.height.to_float(),
        shape_margin,
        in_whole_pixels,
    ))
}

fn border_radii(style: &StyleValues<'_>, border_box: CssPixelRect) -> BorderRadii {
    if crate::painting::border_shape::has_border_shape(**style) {
        return BorderRadii::default();
    }
    let border = style.border();
    let border_rect = CssPixelRect::new(
        CssPixels::default(),
        CssPixels::default(),
        border_box.width,
        border_box.height,
    );
    normalize_border_radii_data(
        border_rect,
        border_rect,
        [
            node_values::border_radius_pair(&border.border_top_left_radius),
            node_values::border_radius_pair(&border.border_top_right_radius),
            node_values::border_radius_pair(&border.border_bottom_right_radius),
            node_values::border_radius_pair(&border.border_bottom_left_radius),
        ],
    )
}

/// The shape of a physical path within a margin box of the given physical size, in `frame` and relative to the frame
/// origin of the margin box.
fn shape_in_frame(
    path: &Path,
    frame: Frame,
    width: f32,
    height: f32,
    margin: f32,
    in_whole_pixels: bool,
) -> FloatShape {
    // NB: This maps points as Frame::rect_from_physical() maps rects.
    let to_frame = |x: f32, y: f32| {
        if frame.is_physical() {
            return (x, y);
        }
        let x = if frame.vertical_axis_is_reversed() {
            width - x
        } else {
            x
        };
        let y = if frame.horizontal_axis_is_reversed() {
            height - y
        } else {
            y
        };
        (y, x)
    };
    let mut contours = flattened_contours(path);
    for point in contours.iter_mut().flatten() {
        *point = to_frame(point.0, point.1);
    }
    // NB: A shape without area takes up no space, unless a shape-margin gives it some.
    let (mut low, mut high) = ((f32::INFINITY, f32::INFINITY), (f32::NEG_INFINITY, f32::NEG_INFINITY));
    for &(x, y) in contours.iter().flatten() {
        (low, high) = ((low.0.min(x), low.1.min(y)), (high.0.max(x), high.1.max(y)));
    }
    if margin == 0.0 && (high.0 <= low.0 || high.1 <= low.1) {
        contours.clear();
    }
    let mut block_start = f32::INFINITY;
    let mut block_end = f32::NEG_INFINITY;
    for contour in &mut contours {
        if let (Some(&first), Some(&last)) = (contour.first(), contour.last())
            && first != last
        {
            contour.push(first);
        }
        for &(_, y) in contour.iter() {
            block_start = block_start.min(y - margin);
            block_end = block_end.max(y + margin);
        }
    }
    let (inline_size, block_size) = if frame.is_transposed() {
        (height, width)
    } else {
        (width, height)
    };
    FloatShape {
        contours,
        margin,
        in_whole_pixels,
        block_start,
        block_end,
        inline_size,
        block_size,
    }
}

/// Appends to `contour` the points of a polyline that follows the curve that `point_at` gives for parameters from 0 to
/// 1, from `start` to `end`, to well within a pixel, splitting it where it strays from a line between its ends.
fn flatten_curve(
    contour: &mut Vec<(f32, f32)>,
    start: (f32, f32),
    end: (f32, f32),
    point_at: &dyn Fn(f32) -> (f32, f32),
) {
    const TOLERANCE: f32 = 1.0 / 16.0;
    const MAXIMUM_DEPTH: u32 = 16;
    // NB: This is the distance from the chord itself, not the line through it, so a piece of a curve that turns back
    //     beyond an end of its chord is split.
    fn distance_from_chord(point: (f32, f32), start: (f32, f32), end: (f32, f32)) -> f32 {
        let (dx, dy) = (end.0 - start.0, end.1 - start.1);
        let length_squared = dx * dx + dy * dy;
        let t = if length_squared == 0.0 {
            0.0
        } else {
            (((point.0 - start.0) * dx + (point.1 - start.1) * dy) / length_squared).clamp(0.0, 1.0)
        };
        ((point.0 - (start.0 + t * dx)).powi(2) + (point.1 - (start.1 + t * dy)).powi(2)).sqrt()
    }
    fn split(
        contour: &mut Vec<(f32, f32)>,
        (t0, start): (f32, (f32, f32)),
        (t1, end): (f32, (f32, f32)),
        point_at: &dyn Fn(f32) -> (f32, f32),
        depth: u32,
    ) {
        let middle_t = (t0 + t1) / 2.0;
        let middle = point_at(middle_t);
        // NB: Checking the points a quarter of the way in from either end too keeps a piece of a curve whose middle
        //     lies on its chord from passing for a line.
        let is_flat = distance_from_chord(middle, start, end) <= TOLERANCE
            && [t0 + (t1 - t0) / 4.0, t1 - (t1 - t0) / 4.0]
                .into_iter()
                .all(|t| distance_from_chord(point_at(t), start, end) <= TOLERANCE);
        if is_flat || depth == MAXIMUM_DEPTH {
            contour.push(end);
            return;
        }
        split(contour, (t0, start), (middle_t, middle), point_at, depth + 1);
        split(contour, (middle_t, middle), (t1, end), point_at, depth + 1);
    }
    // NB: A curve is split a few times first, so that one that comes back to where it started is not taken for a
    //     point.
    const PIECES: u32 = 4;
    let mut previous = (0.0, start);
    for piece in 1..=PIECES {
        let t = piece as f32 / PIECES as f32;
        let point = if piece == PIECES { end } else { point_at(t) };
        split(contour, previous, (t, point), point_at, 0);
        previous = (t, point);
    }
}

/// The subpaths of `path` as polylines that follow its curves to well within a pixel.
fn flattened_contours(path: &Path) -> Vec<Vec<(f32, f32)>> {
    use libgfx_rust::path::PathVerb;
    let points = path.points();
    let weights = path.conic_weights();
    let (mut point_index, mut weight_index) = (0, 0);
    let mut contours: Vec<Vec<(f32, f32)>> = Vec::new();
    let mut start = (0.0, 0.0);
    let mut current = (0.0, 0.0);
    let mut needs_contour = true;
    let mut next_point = || {
        let point = points[point_index];
        point_index += 1;
        (point.x, point.y)
    };
    for &verb in path.verbs() {
        if verb == PathVerb::Move {
            current = next_point();
            start = current;
            contours.push(vec![current]);
            needs_contour = false;
            continue;
        }
        // NB: Drawing after a close, or without a move, starts a subpath where the last one started.
        if needs_contour {
            contours.push(vec![start]);
            current = start;
            needs_contour = false;
        }
        let contour = contours.last_mut().expect("a contour was started above");
        match verb {
            PathVerb::Move => unreachable!("handled above"),
            PathVerb::Line => {
                current = next_point();
                contour.push(current);
            }
            PathVerb::Quad | PathVerb::Conic => {
                let control = next_point();
                let end = next_point();
                let weight = if verb == PathVerb::Conic {
                    weight_index += 1;
                    weights[weight_index - 1]
                } else {
                    1.0
                };
                let start_point = current;
                flatten_curve(contour, start_point, end, &|t| {
                    let (a, b, c) = ((1.0 - t) * (1.0 - t), 2.0 * t * (1.0 - t) * weight, t * t);
                    let denominator = a + b + c;
                    (
                        (a * start_point.0 + b * control.0 + c * end.0) / denominator,
                        (a * start_point.1 + b * control.1 + c * end.1) / denominator,
                    )
                });
                current = end;
            }
            PathVerb::Cubic => {
                let (first, second, end) = (next_point(), next_point(), next_point());
                let start_point = current;
                flatten_curve(contour, start_point, end, &|t| {
                    let u = 1.0 - t;
                    let (a, b, c, d) = (u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t);
                    (
                        a * start_point.0 + b * first.0 + c * second.0 + d * end.0,
                        a * start_point.1 + b * first.1 + c * second.1 + d * end.1,
                    )
                });
                current = end;
            }
            PathVerb::Close => {
                contour.push(start);
                current = start;
                needs_contour = true;
            }
        }
    }
    contours
}
