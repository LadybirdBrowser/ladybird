/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The clip chains of background layers whose images and painting areas scroll independently.

use super::background::{BackgroundBox, background_box_for, background_contour, opaque_border_insets};
use super::background_resolution::{
    attachment_boxes, background_has_fixed_attachment, background_layers_style,
    background_paint_source_from_style_and_geometry, has_attached_background, root_background_canvas_rect,
};
use super::{fieldset, inline_box, table_backgrounds};
use crate::css::css_enums::{background_attachment, background_box};
use crate::css::css_pixels::{CssPixelPoint, CssPixelRect, CssPixels};
use crate::layout::node_data::{NodeKind, NodeSlotId};
use crate::painting::border_radii::fragment_border_box_and_radii;
use crate::painting::display_list::device_pixels::DevicePixelConverter;
use crate::painting::host::RootBackgroundSource;
use crate::painting::node_painting;
use crate::painting::paint_read::PaintRead;
use crate::painting::paintable_data::FfiPixelBox;
use crate::painting::paintable_geometry as geometry;
use crate::painting::space::Space;
use crate::painting::style_queries;
use crate::painting::visual_context::{
    AttachedBackgroundContext, BackgroundPart, ClipData, ClipMode, ClipNodeData, ContextRef, SpatialData,
    SpatialNodeIndex, TransformDataRole, VISUAL_VIEWPORT_NODE_INDEX, VisualContextNodeSink,
};
use libgfx_rust::IntPoint;

pub(super) fn fragment_background_rect(
    border_box: CssPixelRect,
    unbroken_height: CssPixels,
    block_offset: &mut CssPixels,
) -> CssPixelRect {
    let rect = CssPixelRect::new(
        border_box.x,
        border_box.y - *block_offset,
        border_box.width,
        unbroken_height,
    );
    *block_offset += border_box.height;
    rect
}

/// The same painting boxes and slices used when recording the box's image layers, in `space`.
fn for_each_background_box(
    arena: &impl PaintRead,
    slot: NodeSlotId,
    space: Space,
    source: RootBackgroundSource,
    mut visit: impl FnMut(BackgroundPart, BackgroundBox, FfiPixelBox, FfiPixelBox, Option<BackgroundBox>, bool),
) {
    let padding = geometry::committed_padding(arena, slot);
    let border = geometry::committed_border_box_edges(arena, slot);
    if node_painting::is_fragmented_inline(arena, slot) {
        inline_box::for_each_background_piece(arena, slot, space, |part, background, slice| {
            visit(part, background, padding, border, slice, false);
        });
    } else if geometry::fragment_count(arena, slot) > 1 {
        let (_, padding, border) = geometry::unbroken_box_model(arena, slot);
        let height = geometry::unbroken_border_box_size(arena, slot).height;
        let mut offset = CssPixels::default();
        for index in 0..geometry::fragment_count(arena, slot) {
            let (rect, radii) = fragment_border_box_and_radii(arena, slot, index);
            let rect = rect.in_space(space);
            let strip = fragment_background_rect(rect, height, &mut offset);
            visit(
                BackgroundPart::Fragment(index),
                BackgroundBox::square(strip),
                padding,
                border,
                Some(BackgroundBox { rect, radii }),
                false,
            );
        }
    } else if table_backgrounds::paints_background_in_cells(style_queries::display(arena, slot)) {
        for cell in table_backgrounds::originating_cells(arena, slot, &mut Default::default()) {
            let background = BackgroundBox::square(table_backgrounds::cell_background_rect(arena, slot, cell, space));
            visit(
                BackgroundPart::Cell(cell.index),
                background,
                padding,
                border,
                None,
                false,
            );
        }
    } else if let Some(background) = background_paint_source_from_style_and_geometry(arena, slot, source) {
        let mut rect = background.background_rect;
        if background.is_root_element {
            let viewport = arena.node_parent_if_live(slot).unwrap_or(slot);
            rect.unite(root_background_canvas_rect(
                arena,
                slot,
                geometry::page_rect(arena, viewport).on_page(),
            ));
        }
        let slice = if style_queries::display(arena, slot).is_table_cell() {
            table_backgrounds::collapsed_cell_clip(arena, slot, slot, space)
        } else {
            (arena.node_kind_if_live(slot) == Some(NodeKind::FieldSetBox))
                .then(|| BackgroundBox::square(fieldset::visual_border_box_rect(arena, slot).in_space(space)))
        };
        visit(
            BackgroundPart::Box,
            BackgroundBox {
                rect: rect.in_space(space),
                radii: background.border_radii,
            },
            padding,
            border,
            slice,
            background.is_root_element,
        );
    }
}

pub(crate) fn build_background_contexts<Arena: crate::painting::paintable_rows::PaintableRowsRead>(
    env: &crate::painting::visual_context::box_build::BoxBuildEnvironment<'_, Arena>,
    slot: NodeSlotId,
    space: Space,
    own: ContextRef,
    descendants: ContextRef,
    scroll: SpatialNodeIndex,
    sink: &mut impl VisualContextNodeSink,
) -> crate::painting::visual_context::BackgroundContexts {
    let arena = env.layout_arena;
    let source = env.root_background_source;
    let converter = DevicePixelConverter::new(env.pixel_ratio);
    let Some(style) = background_layers_style(arena, source, slot) else {
        return Vec::new();
    };
    // https://drafts.csswg.org/css-transforms-1/#transform-rendering
    // NB: The root element's transform moves the root element, but not the canvas background that it paints, as in
    //     other engines. So the background is painted in the space outside the root element's own transform.
    let canvas_space = (slot == source.root_layout_node
        && arena
            .node_style_if_live(slot)
            .is_some_and(|style| style_queries::has_css_transform(arena, slot, style)))
    .then(|| {
        let mut spatial = own.spatial;
        while spatial != VISUAL_VIEWPORT_NODE_INDEX {
            let node = sink.spatial_node_at(spatial);
            if node.data.is_scroll_like() {
                break;
            }
            spatial = node.parent;
        }
        spatial
    })
    .filter(|&spatial| spatial != own.spatial);
    if canvas_space.is_none() && !has_attached_background(style) {
        return Vec::new();
    }
    let mut fixed_space = own.spatial;
    if background_has_fixed_attachment(arena, source, slot) {
        let mut spatial = own.spatial;
        while spatial != VISUAL_VIEWPORT_NODE_INDEX {
            let node = sink.spatial_node_at(spatial);
            // NB: A box with will-change has a transform node though it has no transform, which moves what it holds with
            //     its space.
            let is_node_of_will_change = matches!(
                &node.data,
                SpatialData::Transform(transform)
                    if transform.role == TransformDataRole::CssTransform && !transform.synthetic_plane
            );
            if node.data.is_scroll_like() || is_node_of_will_change {
                fixed_space = node.parent;
            }
            spatial = node.parent;
        }
    }
    let mut layers = attachment_boxes(style, slot, canvas_space.is_some());
    layers.retain(|(attachment, _)| match *attachment {
        background_attachment::FIXED => fixed_space != own.spatial,
        background_attachment::LOCAL => {
            scroll != VISUAL_VIEWPORT_NODE_INDEX && geometry::page_scrollable_overflow_rect(arena, slot).is_some()
        }
        _ => canvas_space.is_some(),
    });
    let mut contexts = Vec::new();
    if layers.is_empty() {
        return contexts;
    }
    let origin_of_box_space_in = |ancestor: SpatialNodeIndex| {
        let mut origin = IntPoint::default();
        let mut spatial = own.spatial;
        while spatial != ancestor {
            let node = sink.spatial_node_at(spatial);
            if let SpatialData::Transform(transform) = &node.data {
                // NB: The user space of an SVG viewport stands in for the page.
                if transform.role == TransformDataRole::SvgViewportTransform {
                    break;
                }
                origin.x += transform.position.x;
                origin.y += transform.position.y;
            }
            spatial = node.parent;
        }
        env.space_origins.css_offset(origin)
    };
    let origin_of_box_space_in_fixed_space = origin_of_box_space_in(fixed_space);
    let origin_of_box_space_in_canvas_space = origin_of_box_space_in(canvas_space.unwrap_or(own.spatial));
    let insets = opaque_border_insets(arena.node_style_if_live(slot), converter);
    for_each_background_box(
        arena,
        slot,
        space,
        source,
        |part, border_box, padding, border, slice, root| {
            let contour = background_contour(arena, slot, space, converter, border_box, root);
            for &(attachment, clip_box) in &layers {
                let local = attachment == background_attachment::LOCAL;
                let (spatial, origin_of_box_space) = match attachment {
                    background_attachment::LOCAL => (scroll, CssPixelPoint::default()),
                    background_attachment::FIXED => (fixed_space, origin_of_box_space_in_fixed_space),
                    _ => (canvas_space.unwrap_or(own.spatial), origin_of_box_space_in_canvas_space),
                };
                let mut push = |context| {
                    contexts.push((
                        (part, attachment, clip_box),
                        AttachedBackgroundContext {
                            context,
                            origin_of_box_space,
                        },
                    ));
                };
                if attachment == background_attachment::SCROLL {
                    // https://drafts.csswg.org/css-backgrounds-3/#root-background
                    // NB: Only the root has such a context, and its background painting area covers the whole canvas,
                    //     whatever its background-clip.
                    push(ContextRef { spatial, ..own });
                    continue;
                }
                let mut clip = if local { descendants.clip } else { own.clip };
                let mut append = |data| clip = sink.append_clip_node(data, clip, own.spatial);
                let painting_box = background_box_for(clip_box, border_box, padding, border);
                let rect = converter.rounded_device_rect(painting_box.rect);
                let mut bounds = rect;
                if !root && !local && clip_box == background_box::BORDER_BOX {
                    bounds = rect.shrunken(insets.0, insets.1, insets.2, insets.3);
                }
                let rect_clip = |rect: libgfx_rust::IntRect, corner_radii| {
                    ClipNodeData::Rect(ClipData {
                        rect: rect.to_float(),
                        corner_radii,
                        mode: ClipMode::Intersect,
                    })
                };
                if let Some(slice) = slice {
                    let slice_rect = converter.rounded_device_rect(slice.rect);
                    bounds = bounds.intersected(slice_rect);
                    let radii = slice.radii.as_corners(&converter);
                    if radii.has_any_radius() {
                        append(rect_clip(slice_rect, radii));
                    }
                }
                let mut radii = libgfx_rust::CornerRadii::default();
                if !root {
                    if let Some(path) = contour(painting_box.rect) {
                        append(ClipNodeData::Path(path));
                    } else {
                        radii = painting_box.radii.corners_unconditionally(&converter);
                    }
                }
                if radii.has_any_radius() && bounds != rect {
                    append(rect_clip(rect, radii));
                    radii = Default::default();
                }
                append(rect_clip(bounds, radii));
                let context = ContextRef { spatial, clip, ..own };
                push(context);
            }
        },
    );
    contexts.sort_unstable_by_key(|(key, _)| *key);
    contexts
}
