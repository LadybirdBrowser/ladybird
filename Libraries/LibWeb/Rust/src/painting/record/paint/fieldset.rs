/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::painting::record::trace::Observer;

use crate::css::computed_value_views::ComputedValuesView;
use crate::css::css_enums::positioning;
use crate::css::css_pixels::{CssPixelPoint, CssPixels};
use crate::layout::node_data::NodeSlotId;
use crate::painting::display_list::builder::PendingInlineClip;
use crate::painting::display_list::device_pixels::DevicePixelConverter;
use crate::painting::force_dark::ForceDarkRole;
use crate::painting::paint_read::{PaintRead, PaintRow};
use crate::painting::paintable_geometry::{committed_inset, committed_margin, page_border_box_rect};
use crate::painting::record::PaintRecorder;
use crate::painting::record::paint::background;
use crate::painting::record::paint::border::{BorderDataDevicePixels, BordersDataDevicePixels, paint_all_borders};
use crate::painting::space::PageRect;
use libgfx_rust::{Color, IntRect};

pub(crate) fn legend_paintable(arena: &impl PaintRead, fieldset: NodeSlotId) -> Option<NodeSlotId> {
    let legend = arena.node_first_child_if_live(fieldset)?;
    (arena.node(legend)?.is_rendered_legend() && arena.paintable_row_is_populated(legend)).then_some(legend)
}

/// The border box of the legend at its static position.
fn static_border_box_rect(arena: &impl PaintRead, legend: NodeSlotId) -> PageRect {
    let rect = page_border_box_rect(arena, legend);
    let is_relatively_positioned = arena
        .node_style_if_live(legend)
        .is_some_and(|style| style.position() == positioning::RELATIVE);
    if !is_relatively_positioned {
        return rect;
    }
    let inset = committed_inset(arena, legend);
    rect.translated_by(CssPixelPoint::new(-inset.left, -inset.top))
}

fn css_border_top_width(arena: &impl PaintRead, fieldset: NodeSlotId) -> CssPixels {
    arena
        .node_style_if_live(fieldset)
        .map(|style| style.border_top_width())
        .unwrap_or_default()
}

fn effective_border_top(arena: &impl PaintRead, fieldset: NodeSlotId) -> CssPixels {
    let css_border_top = css_border_top_width(arena, fieldset);
    if let Some(legend) = legend_paintable(arena, fieldset) {
        let legend_margin = committed_margin(arena, legend);
        let legend_margin_box_height =
            legend_margin.top + page_border_box_rect(arena, legend).height() + legend_margin.bottom;
        return css_border_top.max(legend_margin_box_height);
    }
    css_border_top
}

pub(crate) fn visual_border_box_rect(arena: &impl PaintRead, fieldset: NodeSlotId) -> PageRect {
    let css_border_top = css_border_top_width(arena, fieldset);
    let allocated_border_top = effective_border_top(arena, fieldset);
    let border_box = page_border_box_rect(arena, fieldset);
    if allocated_border_top <= css_border_top {
        return border_box;
    }
    let zero = CssPixels::default();
    let taken = ((allocated_border_top - css_border_top) / 2usize).min(border_box.height());
    border_box.map(|rect| rect.shrunken(taken, zero, zero, zero))
}

pub(crate) fn fieldset_borders_data(
    style: ComputedValuesView<'_>,
    converter: &DevicePixelConverter,
) -> BordersDataDevicePixels {
    let side = |color: u32, line_style: u8, width: CssPixels| BorderDataDevicePixels {
        color: Color(color),
        line_style,
        width: converter.border_width_device_pixels(width),
    };
    BordersDataDevicePixels {
        force_dark_role: ForceDarkRole::Border,
        top: side(
            style.border_top_color(),
            style.border_top_style(),
            style.border_top_width(),
        ),
        right: side(
            style.border_right_color(),
            style.border_right_style(),
            style.border_right_width(),
        ),
        bottom: side(
            style.border_bottom_color(),
            style.border_bottom_style(),
            style.border_bottom_width(),
        ),
        left: side(
            style.border_left_color(),
            style.border_left_style(),
            style.border_left_width(),
        ),
    }
}

pub(crate) fn paint_background<O: Observer>(recorder: &mut PaintRecorder<'_, O>, fieldset: NodeSlotId) {
    let device_border_rect = recorder.converter.rounded_device_rect(
        visual_border_box_rect(recorder.source, fieldset).in_space(recorder.space_inside(fieldset)),
    );
    let visual_border_box_clip = PendingInlineClip::intersecting_float_rect(device_border_rect.to_float());
    recorder.record_with_inline_clips(&[visual_border_box_clip], |recorder| {
        background::paint_background(recorder, fieldset);
    });
}

pub(crate) fn paint_border<O: Observer>(recorder: &mut PaintRecorder<'_, O>, fieldset: NodeSlotId) {
    let Some(legend) = legend_paintable(recorder.source, fieldset) else {
        super::paint_base(recorder, fieldset, crate::painting::record::PaintPhase::Border);
        return;
    };
    let Some(style) = recorder.source.node_style_if_live(fieldset) else {
        return;
    };
    let converter = recorder.converter;
    let space = recorder.space_inside(fieldset);
    let device_border_rect =
        converter.rounded_device_rect(visual_border_box_rect(recorder.source, fieldset).in_space(space));
    let corners = recorder.border_radii(fieldset).as_corners(&converter);
    let borders = fieldset_borders_data(style, &converter);

    // https://html.spec.whatwg.org/multipage/rendering.html#the-fieldset-and-legend-elements
    // If the element has a rendered legend, then the border is expected to not be painted behind the rectangle defined as
    // follows, using the writing mode of the fieldset:
    // NB: It is as wide as the legend's border rectangle, and covers its margin rectangle and the top border.
    // FIXME: Support vertical writing modes.
    let top_border = converter.border_width_device_pixels(css_border_top_width(recorder.source, fieldset));
    let legend_rect = static_border_box_rect(recorder.source, legend).in_space(space);
    let legend_border_rect = converter.rounded_device_rect(legend_rect);
    let margin = committed_margin(recorder.source, legend);
    let zero = CssPixels::default();
    let legend_margin_rect = converter.rounded_device_rect(legend_rect.inflated(margin.top, zero, margin.bottom, zero));
    let top = legend_margin_rect.y.min(device_border_rect.y);
    let bottom = (legend_margin_rect.y + legend_margin_rect.height).max(device_border_rect.y + top_border);
    let legend_cutout = IntRect::new(legend_border_rect.x, top, legend_border_rect.width, bottom - top);
    let legend_cutout_clip = [PendingInlineClip::subtracting_rect(legend_cutout.to_float())];
    recorder.record_with_inline_clips(&legend_cutout_clip, |recorder| {
        paint_all_borders(&mut recorder.recorder, device_border_rect, corners, &borders);
    });
}
