/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::painting::paint_read::PaintRead;
use crate::painting::record::trace::Observer;

use crate::css::css_enums::line_style;
use crate::css::css_pixels::CssPixels;
use crate::layout::node_data::NodeSlotId;
use crate::painting::border_radii::BorderRadii;
use crate::painting::corner_shape::{CornerShapes, Insets, append_border_contour_path};
use crate::painting::display_list::builder::PendingInlineClip;
use crate::painting::display_list::recorder::{DisplayListRecorder, PaintStyleOrColor, StrokePathParams};
use crate::painting::force_dark::ForceDarkRole;
use crate::painting::paintable_geometry;
use crate::painting::record::PaintRecorder;
use crate::painting::record::paint::border::{
    self, BorderDataDevicePixels, BordersDataDevicePixels, paint_all_borders,
};
use crate::painting::style_queries::OutlineGeometry;
use libgfx_rust::path::Path;
use libgfx_rust::{CapStyle, Color, CornerRadii, IntRect, JoinStyle, LineStyle, ShouldAntiAlias, WindingRule};

pub(crate) fn paint_outline_phase<O: Observer>(recorder: &mut PaintRecorder<'_, O>, paintable: NodeSlotId) {
    let node = paintable;
    let (outline, outline_offset) = outline_data_and_offset(
        recorder.source,
        node,
        recorder.inputs.accessibility_focus_target,
        || recorder.window_is_focused(),
        recorder.inputs.outline_auto_color.0,
    );
    if outline.is_some() {
        for (border_box_rect, border_radii) in recorder.border_boxes_of_fragments(paintable) {
            paint_outline(
                recorder,
                paintable,
                outline,
                outline_offset,
                border_box_rect,
                border_radii,
            );
        }
    }
    paint_focused_area_outline(recorder, paintable);
}

// The assistive-technology focus target gets an auto-style ring in place of whatever outline its style computes —
// so the ring shows on an element with outline: none, and replaces an author outline rather than stacking on it.
pub(crate) fn outline_data_and_offset(
    arena: &impl PaintRead,
    node: NodeSlotId,
    accessibility_focus_target: Option<NodeSlotId>,
    window_is_focused: impl FnOnce() -> bool,
    auto_outline_color: u32,
) -> (Option<crate::painting::style_queries::OutlineData>, CssPixels) {
    let outline = if Some(node) == accessibility_focus_target {
        Some(crate::painting::style_queries::auto_outline_data(auto_outline_color))
    } else {
        crate::painting::style_queries::outline_data(arena, node, window_is_focused, auto_outline_color)
    };
    (outline, crate::painting::style_queries::outline_offset(arena, node))
}

pub(crate) fn outline_border_geometry(
    outline_width: CssPixels,
    outline_offset: CssPixels,
    border_box_rect: crate::css::css_pixels::CssPixelRect,
    border_radii: BorderRadii,
) -> (crate::css::css_pixels::CssPixelRect, BorderRadii) {
    let mut border_radius_data = border_radii;
    let mut borders_rect = border_box_rect;
    let two = CssPixels::from_integer(2);
    let zero = CssPixels::from_raw(0);

    let mut outline_offset_x = outline_offset;
    let mut outline_offset_y = outline_offset;
    // https://www.w3.org/TR/css-ui-4/#outline-offset
    if borders_rect.width.div_as_fraction(two) + outline_offset_x < zero {
        outline_offset_x = (-borders_rect.width).div_as_fraction(two);
    }
    if borders_rect.height.div_as_fraction(two) + outline_offset_y < zero {
        outline_offset_y = (-borders_rect.height).div_as_fraction(two);
    }

    let width = outline_width;
    border_radius_data.inflate(
        width + outline_offset_y,
        width + outline_offset_x,
        width + outline_offset_y,
        width + outline_offset_x,
    );
    borders_rect.inflate(
        width + outline_offset_y,
        width + outline_offset_x,
        width + outline_offset_y,
        width + outline_offset_x,
    );
    (borders_rect, border_radius_data)
}

pub(crate) fn outline_borders_data(
    geometry: OutlineGeometry,
    color: Color,
    force_dark_role: ForceDarkRole,
    converter: &crate::painting::display_list::device_pixels::DevicePixelConverter,
) -> BordersDataDevicePixels {
    let side = BorderDataDevicePixels {
        color,
        line_style: geometry.line_style,
        width: converter.border_width_device_pixels(geometry.width),
    };
    BordersDataDevicePixels {
        force_dark_role,
        top: side,
        right: side,
        bottom: side,
        left: side,
    }
}

pub(crate) fn paint_outline<O: Observer>(
    recorder: &mut PaintRecorder<'_, O>,
    paintable: NodeSlotId,
    outline: Option<crate::painting::style_queries::OutlineData>,
    outline_offset: CssPixels,
    border_box_rect: crate::css::css_pixels::CssPixelRect,
    border_radii: BorderRadii,
) {
    let Some(outline) = outline else {
        return;
    };
    let converter = recorder.converter;
    let (borders_rect, border_radius_data) =
        outline_border_geometry(outline.geometry.width, outline_offset, border_box_rect, border_radii);
    // An author's outline is decoration like a border, so it takes the glare pass; the user agent's own focus ring is
    // an accessibility affordance and keeps its color.
    let force_dark_role = if outline.is_auto {
        ForceDarkRole::None
    } else {
        ForceDarkRole::Border
    };
    let borders_data = outline_borders_data(outline.geometry, Color(outline.color), force_dark_role, &converter);
    let outer = converter.rounded_device_rect(borders_rect);
    let radii = border_radii.as_corners(&converter);
    if let Some(shapes) = recorder.source.node_style_if_live(paintable).map(CornerShapes::of)
        && shapes.needs_contour(radii)
    {
        paint_shaped_outline(
            &mut recorder.recorder,
            converter.rounded_device_rect(border_box_rect),
            outer,
            radii,
            shapes,
            borders_data,
        );
        return;
    }
    paint_all_borders(
        &mut recorder.recorder,
        outer,
        border_radius_data.as_corners(&converter),
        &borders_data,
    );
}

// https://drafts.csswg.org/css-borders-4/#corner-shape-rendering
fn paint_shaped_outline(
    painter: &mut DisplayListRecorder,
    border: IntRect,
    outer: IntRect,
    radii: CornerRadii,
    shapes: CornerShapes,
    borders: BordersDataDevicePixels,
) {
    let side = borders.top;
    let width = side.width;
    let append_contour = |path: &mut Path, inset: f64| {
        if f64::from(outer.width.min(outer.height)) <= 2.0 * inset {
            return;
        }
        let insets = Insets {
            top: f64::from(outer.y) - f64::from(border.y) + inset,
            right: f64::from(border.right()) - f64::from(outer.right()) + inset,
            bottom: f64::from(border.bottom()) - f64::from(outer.bottom()) + inset,
            left: f64::from(outer.x) - f64::from(border.x) + inset,
        };
        append_border_contour_path(path, border.to_float(), radii, shapes, insets);
    };
    let rect = outer.to_float();
    let outside_contour = |inset: i32| {
        let mut path = Path::new();
        path.move_to(rect.top_left());
        path.line_to(rect.bottom_left());
        path.line_to(rect.bottom_right());
        path.line_to(rect.top_right());
        path.close();
        append_contour(&mut path, f64::from(inset));
        path
    };
    let has_concave_corner = shapes.0.iter().any(|shape| *shape < 0.0);
    if matches!(side.line_style, line_style::DASHED | line_style::DOTTED) {
        let mut centerline = Path::new();
        append_contour(&mut centerline, f64::from(width) / 2.0);
        if !centerline.is_empty() {
            let style = if side.line_style == line_style::DOTTED {
                LineStyle::Dotted
            } else {
                LineStyle::Dashed
            };
            let stroke = |painter: &mut DisplayListRecorder| {
                border::stroke_patterned_path(
                    painter,
                    &centerline,
                    style,
                    width as f32,
                    side.color,
                    borders.force_dark_role,
                    true,
                );
            };
            if has_concave_corner {
                let clips = [
                    PendingInlineClip::subtracting_path(&outside_contour(0), WindingRule::Nonzero),
                    PendingInlineClip::intersecting_path(&outside_contour(width), WindingRule::Nonzero),
                ];
                painter.record_with_inline_clips(&clips, stroke);
            } else {
                stroke(painter);
            }
        }
        return;
    }

    let mut paint_band = |start: i32, end: i32, style| {
        let mut band = borders;
        for edge in border::BorderEdge::ALL {
            band.for_edge_mut(edge).line_style = style;
        }
        if has_concave_corner {
            let corners = PendingInlineClip::subtracting_path(&outside_contour(start), WindingRule::Nonzero);
            painter.record_with_inline_clips(&[corners], |painter| {
                border::fill_shaped_ring(painter, rect, &band, &outside_contour(end), WindingRule::Nonzero);
            });
        } else {
            let mut ring = Path::new();
            append_contour(&mut ring, f64::from(start));
            append_contour(&mut ring, f64::from(end));
            border::fill_shaped_ring(painter, rect, &band, &ring, WindingRule::EvenOdd);
        }
    };
    match side.line_style {
        line_style::DOUBLE if width >= 3 => {
            let third = border::split_line_width(width, 1.0 / 3.0);
            paint_band(0, third, line_style::SOLID);
            paint_band(width - third, width, line_style::SOLID);
        }
        line_style::GROOVE | line_style::RIDGE => {
            let (first, second) = if side.line_style == line_style::GROOVE {
                (line_style::INSET, line_style::OUTSET)
            } else {
                (line_style::OUTSET, line_style::INSET)
            };
            let half = border::split_line_width(width, 0.5);
            paint_band(0, half, first);
            paint_band(half, width, second);
        }
        _ => paint_band(0, width, side.line_style),
    }
}

fn paint_focused_area_outline<O: Observer>(recorder: &mut PaintRecorder<'_, O>, paintable: NodeSlotId) {
    // https://html.spec.whatwg.org/multipage/interaction.html#focusable-area
    // The shapes of area elements in an image map associated with an img element that is being rendered and is not
    // inert.
    // NB: Focused area elements have no paintable of their own, so the image whose rendering makes the area's shape a
    // focusable area paints the focus outline along that shape.
    // AD-HOC: Only the user agent focus ring is painted, as an `outline: auto` would paint it. Other engines do not let
    //         author outline values style the focus indicator of an image map area.
    let Some(outline) = &recorder.inputs.focused_area_outline else {
        return;
    };
    if outline.image != paintable || !recorder.window_is_focused() {
        return;
    }
    let image_rect = paintable_geometry::absolute_rect(recorder.source, paintable);
    let Some(path) = recorder.source.image_map_area_shape_path(
        outline.image,
        outline.area,
        image_rect.width.to_float(),
        image_rect.height.to_float(),
    ) else {
        return;
    };
    let converter = recorder.converter;
    let scale = recorder.inputs.device_pixels_per_css_pixel as f32;
    let color = recorder.inputs.outline_auto_color;
    let device_origin = converter.rounded_device_point(image_rect.location());
    let transformed = path.copy_transformed([scale, 0.0, 0.0, scale, device_origin.x as f32, device_origin.y as f32]);

    recorder
        .recorder
        .record_clipped_to(converter.enclosing_device_rect(image_rect), |recorder| {
            recorder.stroke_path(StrokePathParams {
                // The user agent focus ring keeps its color under force-dark, as in paint_outline.
                force_dark_role: ForceDarkRole::None,
                cap_style: CapStyle::Round,
                join_style: JoinStyle::Round,
                miter_limit: 4.0,
                dash_array: Vec::new(),
                dash_offset: 0.0,
                path: &transformed,
                opacity: 1.0,
                paint_style_or_color: PaintStyleOrColor::Color(color),
                thickness: crate::painting::style_queries::auto_outline_width().to_double() as f32 * scale,
                should_anti_alias: ShouldAntiAlias::Yes,
            });
        });
}
