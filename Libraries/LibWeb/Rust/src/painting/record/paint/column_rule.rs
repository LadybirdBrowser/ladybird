/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::painting::paint_read::{GeometryRead, PaintRead};
use crate::painting::record::trace::Observer;

use crate::css::computed_value_views::ComputedValuesView;
use crate::css::css_enums::{direction, line_style, writing_mode};
use crate::css::css_pixels::{CssPixelRect, CssPixels};
use crate::layout::node_data::NodeSlotId;
use crate::painting::force_dark::ForceDarkRole;
use crate::painting::paintable_geometry;
use crate::painting::record::PaintRecorder;
use crate::painting::record::paint::border::{BordersDataDevicePixels, border_side, paint_all_borders};
use crate::painting::space::Space;
use libgfx_rust::CornerRadii;

pub(crate) fn has_visible_column_rule(style: ComputedValuesView<'_>) -> bool {
    !matches!(style.column_rule_style(), line_style::NONE | line_style::HIDDEN)
        && style.column_rule_width() > CssPixels::default()
        && style.establishes_multi_column_container()
}

// https://drafts.csswg.org/css-multicol-1/#column-gaps-and-rules
pub(crate) fn paint_column_rules<O: Observer>(recorder: &mut PaintRecorder<'_, O>, paintable: NodeSlotId) {
    let Some(style) = recorder.source.node_style_if_live(paintable) else {
        return;
    };
    let rule_width = style.column_rule_width();
    let converter = recorder.converter;
    let rule_side = border_side(
        &converter,
        true,
        style.column_rule_color(),
        match style.column_rule_style() {
            line_style::INSET => line_style::RIDGE,
            line_style::OUTSET => line_style::GROOVE,
            rule_style => rule_style,
        },
        rule_width,
    );
    // NB: A rule runs along the block axis, so it is drawn as the left border of its rect in horizontal writing modes,
    //     and as the top border in vertical ones.
    let borders_data = if style.writing_mode() == writing_mode::HORIZONTAL_TB {
        BordersDataDevicePixels {
            left: rule_side,
            force_dark_role: ForceDarkRole::Border,
            ..BordersDataDevicePixels::default()
        }
    } else {
        BordersDataDevicePixels {
            top: rule_side,
            force_dark_role: ForceDarkRole::Border,
            ..BordersDataDevicePixels::default()
        }
    };
    for rule_rect in column_rule_rects(recorder.source, paintable, recorder.space_inside(paintable), style) {
        paint_all_borders(
            &mut recorder.recorder,
            converter.rounded_device_rect(rule_rect),
            CornerRadii::default(),
            &borders_data,
        );
    }
}

/// The rules between the columns of each row of a multi-column container, in `space`.
pub(crate) fn column_rule_rects(
    arena: &impl GeometryRead,
    paintable: NodeSlotId,
    space: Space,
    style: ComputedValuesView<'_>,
) -> Vec<CssPixelRect> {
    let Some(data) = paintable_geometry::committed_multicol_layout_data(arena, paintable) else {
        return Vec::new();
    };
    let content_box = paintable_geometry::page_rect(arena, paintable).in_space(space);
    let rule_width = style.column_rule_width();
    let is_right_to_left = style.direction() == direction::RTL;
    let mode = style.writing_mode();
    let is_vertical = mode != writing_mode::HORIZONTAL_TB;
    let content_inline_size = if is_vertical {
        content_box.height
    } else {
        content_box.width
    };
    // https://drafts.csswg.org/css-writing-modes-4/#logical-to-physical
    // The inline axis runs up in sideways-lr, and the block axis runs leftwards in vertical-rl and sideways-rl.
    let inline_runs_backwards = if mode == writing_mode::SIDEWAYS_LR {
        !is_right_to_left
    } else {
        is_right_to_left
    };
    let block_runs_leftwards = mode == writing_mode::VERTICAL_RL || mode == writing_mode::SIDEWAYS_RL;
    let mut rects = Vec::new();
    for row in &data.rows {
        for gap_index in 0..row.column_count.saturating_sub(1) {
            let gap_center = data
                .geometry
                .gap_center(gap_index, content_inline_size, inline_runs_backwards);
            let rule_start = gap_center - rule_width / 2usize;
            rects.push(if !is_vertical {
                CssPixelRect::new(
                    content_box.x + rule_start,
                    content_box.y + row.block_offset,
                    rule_width,
                    row.block_size,
                )
            } else {
                let block_start = if block_runs_leftwards {
                    content_box.right() - row.block_offset - row.block_size
                } else {
                    content_box.x + row.block_offset
                };
                CssPixelRect::new(block_start, content_box.y + rule_start, row.block_size, rule_width)
            });
        }
    }
    rects
}
