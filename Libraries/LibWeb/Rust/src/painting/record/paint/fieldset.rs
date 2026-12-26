/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::painting::record::trace::Observer;

use crate::css::computed_value_views::ComputedValuesView;
use crate::css::css_pixels::CssPixels;
use crate::layout::node_data::NodeSlotId;
use crate::painting::display_list::builder::PendingInlineClip;
use crate::painting::display_list::device_pixels::DevicePixelConverter;
use crate::painting::force_dark::ForceDarkRole;
use crate::painting::paint_read::{PaintRead, PaintRow};
use crate::painting::paintable_geometry::page_border_box_rect;
use crate::painting::record::PaintRecorder;
use crate::painting::record::paint::background;
use crate::painting::record::paint::border::{BorderDataDevicePixels, BordersDataDevicePixels, paint_all_borders};
use crate::painting::space::PageRect;
use libgfx_rust::{Color, IntRect};

pub(crate) fn legend_paintable(arena: &impl PaintRead, fieldset: NodeSlotId) -> Option<NodeSlotId> {
    let legend = arena.node_first_child_if_live(fieldset)?;
    (arena.node(legend)?.is_rendered_legend() && arena.paintable_row_is_populated(legend)).then_some(legend)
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
        let legend_margin = crate::painting::paintable_geometry::committed_margin(arena, legend);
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

    // The top border is not expected to be painted behind the border box of the legend.
    // NB: The cutout only covers the top border band, so all the borders are painted together and their corners join
    //     as they would without a legend.
    let top_border = converter.border_width_device_pixels(css_border_top_width(recorder.source, fieldset));
    let legend_border_rect =
        converter.rounded_device_rect(page_border_box_rect(recorder.source, legend).in_space(space));
    let legend_cutout = IntRect::new(
        legend_border_rect.x,
        device_border_rect.y,
        legend_border_rect.width,
        top_border,
    );
    let legend_cutout_clip = [PendingInlineClip::subtracting_rect(legend_cutout.to_float())];
    recorder.record_with_inline_clips(&legend_cutout_clip, |recorder| {
        paint_all_borders(&mut recorder.recorder, device_border_rect, corners, &borders);
    });
}
