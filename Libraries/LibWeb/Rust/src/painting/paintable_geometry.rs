/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::css::css_pixels::{CssPixelPoint, CssPixelRect};
use crate::layout::node_data::NodeSlotId;
use crate::layout::{
    RenderedText, formatting_context, grid_formatting_context, svg_formatting_context, table_formatting_context,
    used_values,
};
use crate::painting::node_painting;
use crate::painting::paint_read::{GeometryRead, PaintRead};
use crate::painting::paintable_data::*;

pub(crate) fn committed_offset(arena: &impl GeometryRead, slot: NodeSlotId) -> used_values::FfiCssPixelPoint {
    // NB: An inline box without pieces keeps the geometry its link gives it.
    if node_painting::is_fragmented_inline(arena, slot)
        && let Some(unions) = crate::painting::inline_box_geometry::unions(arena, slot)
    {
        return unions.content.location().into();
    }
    arena.with_committed_fragment_link(slot, |link| {
        link.map_or_else(used_values::FfiCssPixelPoint::default, |link| link.offset)
    })
}

pub(crate) fn committed_content_size(arena: &impl GeometryRead, slot: NodeSlotId) -> used_values::FfiCssPixelSize {
    if node_painting::is_fragmented_inline(arena, slot)
        && let Some(unions) = crate::painting::inline_box_geometry::unions(arena, slot)
    {
        return unions.content.size().into();
    }
    arena.with_committed_fragment_link(slot, |link| {
        link.map_or_else(used_values::FfiCssPixelSize::default, |link| {
            link.fragment.sides.content_size
        })
    })
}

pub(crate) fn committed_margin(arena: &impl GeometryRead, slot: NodeSlotId) -> FfiPixelBox {
    arena.with_committed_fragment_link(slot, |link| {
        link.map_or_else(FfiPixelBox::default, |link| link.placement.margins().into())
    })
}

pub(crate) fn committed_border(arena: &impl GeometryRead, slot: NodeSlotId) -> FfiPixelBox {
    arena.with_committed_fragment_link(slot, |link| {
        link.map_or_else(FfiPixelBox::default, |link| link.fragment.sides.border.into())
    })
}

pub(crate) fn committed_padding(arena: &impl GeometryRead, slot: NodeSlotId) -> FfiPixelBox {
    arena.with_committed_fragment_link(slot, |link| {
        link.map_or_else(FfiPixelBox::default, |link| link.fragment.sides.padding.into())
    })
}

pub(crate) fn committed_inset(arena: &impl GeometryRead, slot: NodeSlotId) -> FfiPixelBox {
    arena.with_committed_fragment_link(slot, |link| {
        link.map_or_else(FfiPixelBox::default, |link| link.placement.insets().into())
    })
}

pub(crate) fn committed_uses_collapsing_borders_model(arena: &impl GeometryRead, slot: NodeSlotId) -> bool {
    arena.with_committed_fragment_link(slot, |link| {
        link.is_some_and(|link| link.fragment.sides.collapsing.uses_collapsing_borders_model())
    })
}

/// Whether layout removed the box from the display along with its contents: a table cell every column of which has
/// 'visibility: collapse' (CSS 2.2 §17.5.5), or an absolutely positioned box its position-visibility hides.
pub(crate) fn committed_hidden_from_display(arena: &impl GeometryRead, slot: NodeSlotId) -> bool {
    arena.with_committed_fragment_link(slot, |link| {
        link.is_some_and(|link| {
            link.placement.hidden_by_collapsed_columns() || link.placement.hidden_by_position_visibility()
        })
    })
}

/// For a table cell or a table-column(-group) box: the first grid column it occupies and the number of grid columns
/// it spans.
pub(crate) fn committed_table_column_range(arena: &impl GeometryRead, slot: NodeSlotId) -> (u32, u32) {
    arena.with_committed_fragment_link(slot, |link| {
        link.map_or((0, 0), |link| {
            let facts = link.placement.show_facts();
            (facts.table_column_index, facts.table_column_span)
        })
    })
}

pub(crate) fn committed_grid_layout_data(
    arena: &impl GeometryRead,
    slot: NodeSlotId,
) -> Option<std::sync::Arc<grid_formatting_context::GridLayoutData>> {
    arena.with_committed_fragment_link(slot, |link| {
        link.and_then(|link| link.fragment.grid()?.layout_data.clone())
    })
}

pub(crate) fn committed_multicol_layout_data(
    arena: &impl GeometryRead,
    slot: NodeSlotId,
) -> Option<std::sync::Arc<crate::layout::fragmentation::MulticolLayoutData>> {
    arena.with_committed_fragment_link(slot, |link| {
        link.and_then(|link| link.fragment.multicol_layout_data().cloned())
    })
}

pub(crate) fn committed_math_paint_data(
    arena: &impl GeometryRead,
    slot: NodeSlotId,
) -> Option<std::sync::Arc<crate::layout::math_formatting_context::MathPaintData>> {
    arena.with_committed_fragment_link(slot, |link| {
        link.and_then(|link| link.fragment.math_paint_data().cloned())
    })
}

pub(crate) fn committed_flex_layout_data(
    arena: &impl GeometryRead,
    slot: NodeSlotId,
) -> Option<std::sync::Arc<formatting_context::FlexLayoutData>> {
    arena.with_committed_fragment_link(slot, |link| {
        link.and_then(|link| link.fragment.flex_layout_data().cloned())
    })
}

pub(crate) fn committed_used_grid_tracks(
    arena: &impl GeometryRead,
    slot: NodeSlotId,
) -> Option<std::sync::Arc<grid_formatting_context::OwnedUsedGridTracks>> {
    arena.with_committed_fragment_link(slot, |link| {
        link.and_then(|link| link.fragment.grid()?.used_tracks.clone())
    })
}

pub(crate) fn committed_collapsed_table_borders(
    arena: &impl GeometryRead,
    slot: NodeSlotId,
) -> Option<std::sync::Arc<table_formatting_context::OwnedCollapsedTableBorders>> {
    arena.with_committed_fragment_link(slot, |link| {
        link.and_then(|link| link.fragment.collapsed_table_borders().cloned())
    })
}

pub(crate) fn committed_svg_path(
    arena: &impl GeometryRead,
    slot: NodeSlotId,
) -> Option<std::sync::Arc<crate::layout::fragment_tree::CommittedSvgPath>> {
    if !arena.node_kind_if_live(slot).is_some_and(node_painting::is_svg_path) {
        return None;
    }
    arena.with_committed_fragment_link(slot, |link| link.and_then(|link| link.fragment.svg()?.path.clone()))
}

/// The parts a text content element's path paints in, as its box committed them; None for a box whose path paints in
/// one go.
pub(crate) fn committed_svg_text_segments(
    arena: &impl GeometryRead,
    slot: NodeSlotId,
) -> Option<std::sync::Arc<Vec<crate::layout::fragment_tree::SvgTextSegment>>> {
    if !matches!(
        arena.node_kind_if_live(slot),
        Some(crate::layout::node_data::NodeKind::SVGTextBox | crate::layout::node_data::NodeKind::SVGTextPathBox)
    ) {
        return None;
    }
    arena.with_committed_fragment_link(slot, |link| {
        link.and_then(|link| link.fragment.svg()?.text_segments.clone())
    })
}

/// The glyph cell of every code unit of the character data in a text content element's subtree, in document order, as
/// its box committed them; None for any other box, and for a text box that has not been committed.
pub(crate) fn committed_svg_text_character_cells(
    arena: &impl GeometryRead,
    slot: NodeSlotId,
) -> Option<std::sync::Arc<Vec<svg_formatting_context::FfiSvgTextCharacterCell>>> {
    if !matches!(
        arena.node_kind_if_live(slot),
        Some(crate::layout::node_data::NodeKind::SVGTextBox | crate::layout::node_data::NodeKind::SVGTextPathBox)
    ) {
        return None;
    }
    arena.with_committed_fragment_link(slot, |link| {
        link.and_then(|link| link.fragment.svg()?.text_character_cells.clone())
    })
}

/// The cells of the characters of a <text> or <tspan>'s own text nodes, as its box committed them; None for any other box,
/// and for a text box laid along a path or not committed.
pub(crate) fn committed_svg_text_own_character_cells(
    arena: &impl GeometryRead,
    slot: NodeSlotId,
) -> Option<std::sync::Arc<Vec<svg_formatting_context::FfiSvgTextCharacterCell>>> {
    if arena.node_kind_if_live(slot) != Some(crate::layout::node_data::NodeKind::SVGTextBox) {
        return None;
    }
    arena.with_committed_fragment_link(slot, |link| {
        link.and_then(|link| link.fragment.svg()?.text_own_character_cells.clone())
    })
}

pub(crate) struct SvgTextCharacter {
    pub text_node: NodeSlotId,
    pub offset_in_text_node: usize,
    pub cell: svg_formatting_context::FfiSvgTextCharacterCell,
}

pub(crate) fn committed_svg_text_characters(arena: &impl PaintRead, text_element: NodeSlotId) -> Vec<SvgTextCharacter> {
    use crate::layout::node_data::NodeKind;
    let Some(cells) = committed_svg_text_character_cells(arena, text_element) else {
        return Vec::new();
    };
    let mut text_nodes = Vec::new();
    arena.for_each_node_in_layout_subtree_in_pre_order_with_pruning(text_element, |node| {
        let kind = arena.node_kind_if_live(node);
        if kind.is_some_and(crate::layout::node_facts::kind_is_text) {
            text_nodes.push(node);
        }
        matches!(kind, Some(NodeKind::SVGTextBox | NodeKind::SVGTextPathBox))
    });
    let (sources, mut masked_dom_ranges): (Vec<_>, Vec<_>) = text_nodes
        .iter()
        .map(|&node| {
            let rendered = arena.rendered_text(node);
            let text = rendered
                .and_then(|rendered| rendered.svg_source_text.as_deref())
                .unwrap_or_default();
            let style = arena
                .node_parent_if_live(node)
                .and_then(|parent| arena.node_style_if_live(parent));
            let white_space_collapse = style
                .as_ref()
                .map_or(crate::css::css_enums::white_space_collapse::COLLAPSE, |style| {
                    style.white_space_collapse()
                });
            let is_masked = style.is_some_and(|style| {
                style.inherited_text().text_security != crate::css::css_enums::text_security::NONE
            });
            let masked_dom_range = rendered.filter(|_| is_masked).map(RenderedText::dom_range);
            ((text, white_space_collapse), masked_dom_range)
        })
        .unzip();
    // A text path whose path does not resolve has no cells, but its text still takes part in white space processing.
    let has_cells: Vec<bool> = text_nodes
        .iter()
        .map(|&node| {
            let mut ancestor = arena.node_parent_if_live(node);
            while let Some(box_node) = ancestor
                && box_node != text_element
            {
                if arena.node_kind_if_live(box_node) == Some(NodeKind::SVGTextPathBox) {
                    return committed_svg_text_character_cells(arena, box_node).is_some_and(|cells| !cells.is_empty());
                }
                ancestor = arena.node_parent_if_live(box_node);
            }
            true
        })
        .collect();
    let mut code_units = Vec::with_capacity(cells.len());
    svg_formatting_context::for_each_processed_svg_text_code_unit(&sources, |index, offset_in_text_node, _| {
        if !has_cells[index] {
            return;
        }
        match &mut masked_dom_ranges[index] {
            Some(dom_range) => code_units.extend(dom_range.map(|offset| (text_nodes[index], offset))),
            None => code_units.push((text_nodes[index], offset_in_text_node)),
        }
    });
    if code_units.len() != cells.len() {
        return Vec::new();
    }
    code_units
        .into_iter()
        .zip(cells.iter())
        .map(|((text_node, offset_in_text_node), &cell)| SvgTextCharacter {
            text_node,
            offset_in_text_node,
            cell,
        })
        .collect()
}

pub(crate) fn committed_svg_viewport_transform(
    arena: &impl GeometryRead,
    slot: NodeSlotId,
) -> Option<svg_formatting_context::FfiAffineTransform> {
    arena.with_committed_fragment_link(slot, |link| {
        link.and_then(|link| link.fragment.svg()?.facts.viewport_transform)
    })
}

pub(crate) fn committed_svg_additional_element_transform(
    arena: &impl GeometryRead,
    slot: NodeSlotId,
) -> Option<svg_formatting_context::FfiAffineTransform> {
    arena.with_committed_fragment_link(slot, |link| {
        link.and_then(|link| link.fragment.svg()?.facts.additional_element_transform)
    })
}

/// The masking area a mask box committed, in the user space of the element it masks.
pub(crate) fn committed_svg_mask_area_in_target_user_space(
    arena: &impl GeometryRead,
    slot: NodeSlotId,
) -> Option<libgfx_rust::FloatRect> {
    arena.with_committed_fragment_link(slot, |link| {
        link.and_then(|link| link.fragment.svg()?.facts.mask_area_in_target_user_space)
    })
}

/// The mask layers of the CSS box that a mask box was laid out for that paint the mask, one bit per layer.
pub(crate) fn committed_svg_css_mask_layers(arena: &impl GeometryRead, slot: NodeSlotId) -> u32 {
    arena.with_committed_fragment_link(slot, |link| {
        link.and_then(|link| link.fragment.svg().map(|svg| svg.facts.css_mask_layers))
            .unwrap_or_default()
    })
}

/// The object bounding box of the element that a mask, clip path or pattern box was laid out for, as the box committed
/// it, in that element's user space.
pub(crate) fn committed_object_bounding_box_of_svg_resource_target(
    arena: &impl GeometryRead,
    slot: NodeSlotId,
) -> Option<libgfx_rust::FloatRect> {
    arena.with_committed_fragment_link(slot, |link| {
        link.and_then(|link| link.fragment.svg()?.facts.object_bounding_box_of_resource_target)
    })
}

pub(crate) fn committed_svg_resource_content_units_are_object_bounding_box(
    arena: &impl GeometryRead,
    slot: NodeSlotId,
) -> bool {
    arena.with_committed_fragment_link(slot, |link| {
        link.is_some_and(|link| {
            link.fragment
                .svg()
                .is_some_and(|svg| svg.facts.resource_content_units_are_object_bounding_box)
        })
    })
}

/// The geometry the box of an SVG element committed.
pub(crate) fn committed_svg_geometry(
    arena: &impl GeometryRead,
    slot: NodeSlotId,
) -> Option<svg_formatting_context::SvgGeometry> {
    arena.with_committed_fragment_link(slot, |link| link.and_then(|link| Some(link.fragment.svg()?.geometry)))
}

/// A marker's viewport in user units, before its size is rounded for layout.
pub(crate) fn svg_marker_viewport(arena: &impl GeometryRead, marker: NodeSlotId) -> libgfx_rust::FloatRect {
    committed_svg_geometry(arena, marker)
        .expect("a referenced marker has committed SVG geometry")
        .object_bounding_box
}

/// The `pathLength` the box of a geometry element committed, where its element has one.
pub(crate) fn committed_svg_author_path_length(arena: &impl GeometryRead, slot: NodeSlotId) -> Option<f32> {
    arena.with_committed_fragment_link(slot, |link| {
        link.and_then(|link| link.fragment.svg())
            .and_then(|svg| svg.facts.author_path_length)
    })
}

pub(crate) fn absolute_rect_or_default(arena: &impl GeometryRead, slot: NodeSlotId) -> CssPixelRect {
    if !arena.paintable_row_is_populated(slot) {
        return CssPixelRect::default();
    }
    absolute_rect(arena, slot)
}

pub(crate) fn absolute_rect(arena: &impl GeometryRead, slot: NodeSlotId) -> CssPixelRect {
    if let Some(rect) = arena.memoized_absolute_rect(slot) {
        return rect;
    }
    let data = arena.paintable_data(slot);
    let mut rect = CssPixelRect::from_location_and_size(
        committed_offset(arena, slot).into(),
        committed_content_size(arena, slot).into(),
    );
    if arena.node_kind_if_live(slot).is_some_and(node_painting::is_svg) {
        arena.memoize_absolute_rect(slot, rect);
        return rect;
    }
    let mut block = data.containing_block;
    let mut block_fragment = containing_block_fragment(arena, slot);
    while !block.is_invalid() && arena.paintable_row_is_populated(block) {
        if block_fragment != 0 {
            rect = rect.translated_by(absolute_fragment_rect(arena, block, block_fragment as usize).location());
            break;
        }
        let block_data = arena.paintable_data(block);
        let block_kind = arena.node_kind_if_live(block);
        if block_kind == Some(crate::layout::node_data::NodeKind::SVGSVGBox)
            || block_kind.is_some_and(node_painting::is_svg)
        {
            break;
        }
        if block_kind == Some(crate::layout::node_data::NodeKind::SVGForeignObjectBox) {
            rect = rect.translated_by(committed_offset(arena, block).into());
            break;
        }
        // A containing block whose rect this geometry already memoized carries its own containing blocks.
        if let Some(block_rect) = arena.memoized_absolute_rect(block) {
            rect = rect.translated_by(block_rect.location());
            break;
        }
        rect = rect.translated_by(committed_offset(arena, block).into());
        block_fragment = containing_block_fragment(arena, block);
        block = block_data.containing_block;
    }
    arena.memoize_absolute_rect(slot, rect);
    rect
}

fn containing_block_fragment(arena: &impl GeometryRead, slot: NodeSlotId) -> u32 {
    if !arena
        .paintable_data(slot)
        .has_flag(crate::painting::paintable_data::PaintableFlag::InLaterContainingBlockFragment)
    {
        return 0;
    }
    arena.committed_side_data(slot).containing_block_fragment
}

pub(crate) fn fragment_count(arena: &impl GeometryRead, slot: NodeSlotId) -> usize {
    if !arena
        .paintable_data(slot)
        .has_flag(crate::painting::paintable_data::PaintableFlag::HasLaterBoxFragments)
    {
        return 1;
    }
    1 + arena.committed_side_data(slot).box_fragments().len()
}

pub(crate) fn absolute_fragment_rect(arena: &impl GeometryRead, slot: NodeSlotId, index: usize) -> CssPixelRect {
    if index == 0 {
        return absolute_rect(arena, slot);
    }
    let Some((rect, containing_block_fragment)) = with_later_box_fragment(arena, slot, index, |fragment| {
        let link = &fragment.link;
        (
            CssPixelRect::from_location_and_size(link.offset.into(), link.fragment.sides.content_size.into()),
            fragment.containing_block_fragment,
        )
    }) else {
        return absolute_rect(arena, slot);
    };
    let block = arena.paintable_data(slot).containing_block;
    if block.is_invalid() || !arena.paintable_row_is_populated(block) {
        return rect;
    }
    rect.translated_by(absolute_fragment_rect(arena, block, containing_block_fragment as usize).location())
}

fn with_later_box_fragment<R>(
    arena: &impl GeometryRead,
    slot: NodeSlotId,
    index: usize,
    read: impl FnOnce(&CommittedBoxFragment) -> R,
) -> Option<R> {
    arena.committed_side_data(slot).box_fragments().get(index - 1).map(read)
}

pub(crate) fn unbroken_content_size(arena: &impl GeometryRead, slot: NodeSlotId) -> used_values::FfiCssPixelSize {
    let mut size = committed_content_size(arena, slot);
    for fragment in arena.committed_side_data(slot).box_fragments() {
        size.height += fragment.link.fragment.sides.content_size.height;
    }
    size
}

pub(crate) fn unbroken_box_model(
    arena: &impl GeometryRead,
    slot: NodeSlotId,
) -> (FfiPixelBox, FfiPixelBox, FfiPixelBox) {
    let (mut margin, mut padding, mut border) = (
        committed_margin(arena, slot),
        committed_padding(arena, slot),
        committed_border(arena, slot),
    );
    if let Some(last) = arena.committed_side_data(slot).box_fragments().last() {
        let fragment = &last.link.fragment;
        margin.bottom = last.link.placement.margins().bottom;
        padding.bottom = fragment.sides.padding.bottom;
        border.bottom = fragment.sides.border.bottom;
    }
    (margin, padding, border)
}

pub(crate) fn unbroken_border_box_size(arena: &impl GeometryRead, slot: NodeSlotId) -> used_values::FfiCssPixelSize {
    let first_fragment = first_fragment_border_box_rect(arena, slot);
    if fragment_count(arena, slot) == 1 {
        return used_values::FfiCssPixelSize {
            width: first_fragment.width,
            height: first_fragment.height,
        };
    }
    let content = unbroken_content_size(arena, slot);
    let (_, padding, border) = unbroken_box_model(arena, slot);
    used_values::FfiCssPixelSize {
        width: first_fragment.width,
        height: content.height + padding.top + padding.bottom + border.top + border.bottom,
    }
}

pub(crate) fn committed_fragment_padding(arena: &impl GeometryRead, slot: NodeSlotId, index: usize) -> FfiPixelBox {
    if index == 0 {
        return committed_padding(arena, slot);
    }
    with_later_box_fragment(arena, slot, index, |fragment| {
        fragment.link.fragment.sides.padding.into()
    })
    .unwrap_or_default()
}

pub(crate) fn committed_fragment_border(arena: &impl GeometryRead, slot: NodeSlotId, index: usize) -> FfiPixelBox {
    if index == 0 {
        return committed_border_box_edges(arena, slot);
    }
    with_later_box_fragment(arena, slot, index, |fragment| {
        fragment.link.fragment.sides.border.into()
    })
    .unwrap_or_default()
}

pub(crate) fn committed_fragment_present_edges(arena: &impl GeometryRead, slot: NodeSlotId, index: usize) -> u8 {
    let edges_of = |fragment: &crate::layout::fragment_tree::Fragment| {
        let mut edges = PIECE_EDGE_LEFT | PIECE_EDGE_RIGHT;
        if !fragment.breaks.continues_from_previous {
            edges |= PIECE_EDGE_TOP;
        }
        if !fragment.breaks.continues_in_next {
            edges |= PIECE_EDGE_BOTTOM;
        }
        edges
    };
    if index == 0 {
        return arena.with_committed_fragment_link(slot, |link| {
            link.map_or(crate::painting::record::paint::border::ALL_PIECE_EDGES, |link| {
                edges_of(&link.fragment)
            })
        });
    }
    with_later_box_fragment(arena, slot, index, |fragment| edges_of(&fragment.link.fragment)).unwrap_or(0)
}

pub(crate) fn absolute_fragment_padding_box_rect(
    arena: &impl GeometryRead,
    slot: NodeSlotId,
    index: usize,
) -> CssPixelRect {
    if index == 0 {
        return first_fragment_padding_box_rect(arena, slot);
    }
    let padding = committed_fragment_padding(arena, slot, index);
    absolute_fragment_rect(arena, slot, index).inflated(padding.top, padding.right, padding.bottom, padding.left)
}

pub(crate) fn absolute_fragment_border_box_rect(
    arena: &impl GeometryRead,
    slot: NodeSlotId,
    index: usize,
) -> CssPixelRect {
    if index == 0 {
        return first_fragment_border_box_rect(arena, slot);
    }
    let border = committed_fragment_border(arena, slot, index);
    absolute_fragment_padding_box_rect(arena, slot, index).inflated(
        border.top,
        border.right,
        border.bottom,
        border.left,
    )
}

#[derive(Clone)]
pub(crate) struct LineRootPositions(smallvec::SmallVec<[CssPixelPoint; 1]>);

impl LineRootPositions {
    pub(crate) fn new(arena: &impl GeometryRead, root: NodeSlotId) -> Self {
        Self(
            (0..fragment_count(arena, root))
                .map(|index| absolute_fragment_rect(arena, root, index).location())
                .collect(),
        )
    }

    pub(crate) fn of_fragment(&self, box_fragment: u32) -> CssPixelPoint {
        self.0.get(box_fragment as usize).copied().unwrap_or(self.0[0])
    }

    pub(crate) fn of_line(
        &self,
        lines: &[crate::layout::inline_content::LineRecord],
        line_index: usize,
    ) -> CssPixelPoint {
        if self.0.len() == 1 {
            return self.0[0];
        }
        self.of_fragment(box_fragment_of_line(lines, line_index))
    }
}

fn box_fragment_of_line(lines: &[crate::layout::inline_content::LineRecord], line_index: usize) -> u32 {
    lines.get(line_index).map_or(0, |line| line.box_fragment)
}

pub(crate) fn absolute_line_root_position(
    arena: &impl GeometryRead,
    root: NodeSlotId,
    line_index: usize,
) -> CssPixelPoint {
    let box_fragment = box_fragment_of_line(arena.committed_side_data(root).lines(), line_index);
    absolute_fragment_rect(arena, root, box_fragment as usize).location()
}

pub(crate) fn absolute_position(arena: &impl GeometryRead, slot: NodeSlotId) -> CssPixelPoint {
    absolute_rect(arena, slot).location()
}

pub(crate) fn absolute_padding_box_rect(arena: &impl GeometryRead, slot: NodeSlotId) -> CssPixelRect {
    let mut rect = first_fragment_padding_box_rect(arena, slot);
    if node_painting::is_fragmented_inline(arena, slot) {
        return rect;
    }
    for index in 1..fragment_count(arena, slot) {
        rect.unite(absolute_fragment_padding_box_rect(arena, slot, index));
    }
    rect
}

/// A union of the pieces of the inline box `slot`, placed where its content union lies at `absolute_content_rect`.
fn inline_box_union_at(
    arena: &impl GeometryRead,
    slot: NodeSlotId,
    absolute_content_rect: CssPixelRect,
    union: impl FnOnce(&crate::painting::inline_box_geometry::InlineBoxUnions) -> CssPixelRect,
) -> CssPixelRect {
    let Some(unions) = crate::painting::inline_box_geometry::unions(arena, slot) else {
        return CssPixelRect::from_location_and_size(absolute_content_rect.location(), Default::default());
    };
    union(&unions).translated(
        absolute_content_rect.x - unions.content.x,
        absolute_content_rect.y - unions.content.y,
    )
}

pub(crate) fn first_fragment_padding_box_rect(arena: &impl GeometryRead, slot: NodeSlotId) -> CssPixelRect {
    let absolute = absolute_rect(arena, slot);
    if node_painting::is_fragmented_inline(arena, slot) {
        return inline_box_union_at(arena, slot, absolute, |unions| unions.padding);
    }
    let padding = committed_padding(arena, slot);
    let content_size = committed_content_size(arena, slot);
    CssPixelRect::new(
        absolute.x - padding.left,
        absolute.y - padding.top,
        content_size.width + padding.left + padding.right,
        content_size.height + padding.top + padding.bottom,
    )
}

/// The border widths that lie within the box's border box. In the collapsing borders model, a collapsed border is
/// centered on the grid line between two boxes, so only a part of it belongs to each: "the border-box of the table
/// includes half of the table border" and, for cells, "half the width of the collapsed border on each side".
/// https://www.w3.org/TR/CSS22/tables.html#collapsing-borders
/// The border is split the same way layout splits it when placing the boxes (`BoxMetricCells::border_left_collapsed`):
/// the part before the grid line goes to the box before the line, the part after it to the box after the line.
pub(crate) fn committed_border_box_edges(arena: &impl GeometryRead, slot: NodeSlotId) -> FfiPixelBox {
    arena.with_committed_fragment_link(slot, |link| {
        link.map_or_else(FfiPixelBox::default, |link| {
            link.fragment.sides.border_box_edges().into()
        })
    })
}

pub(crate) fn absolute_border_box_rect(arena: &impl GeometryRead, slot: NodeSlotId) -> CssPixelRect {
    let mut rect = first_fragment_border_box_rect(arena, slot);
    if node_painting::is_fragmented_inline(arena, slot) {
        return rect;
    }
    for index in 1..fragment_count(arena, slot) {
        rect.unite(absolute_fragment_border_box_rect(arena, slot, index));
    }
    rect
}

pub(crate) fn absolute_border_box_rects_of_fragments(
    arena: &impl GeometryRead,
    slot: NodeSlotId,
) -> smallvec::SmallVec<[CssPixelRect; 1]> {
    let count = fragment_count(arena, slot);
    if count == 1 || node_painting::is_fragmented_inline(arena, slot) {
        return smallvec::smallvec![absolute_border_box_rect(arena, slot)];
    }
    (0..count)
        .map(|index| absolute_fragment_border_box_rect(arena, slot, index))
        .collect()
}

pub(crate) fn first_fragment_border_box_rect(arena: &impl GeometryRead, slot: NodeSlotId) -> CssPixelRect {
    if node_painting::is_fragmented_inline(arena, slot) {
        return inline_box_union_at(arena, slot, absolute_rect(arena, slot), |unions| unions.border);
    }
    let padded = first_fragment_padding_box_rect(arena, slot);
    let border = committed_border_box_edges(arena, slot);
    CssPixelRect::new(
        padded.x - border.left,
        padded.y - border.top,
        padded.width + border.left + border.right,
        padded.height + border.top + border.bottom,
    )
}

/// The scrollable overflow of the box in `slot`, united over its fragments, where its committed fragments hold one. An
/// inline box has none until it stores a scroll offset, which its padding box then bounds.
pub(crate) fn scrollable_overflow_rect(arena: &impl GeometryRead, slot: NodeSlotId) -> Option<CssPixelRect> {
    if !arena.paintable_row_is_populated(slot) {
        return None;
    }
    if !arena
        .node_kind_if_live(slot)
        .is_some_and(crate::layout::node_facts::kind_is_box)
    {
        let stores_scroll_offset =
            arena.node_flags_if_live(slot) & crate::layout::node_data::NodeFlag::HasScrollOffset as u32 != 0;
        return stores_scroll_offset.then(|| first_fragment_padding_box_rect(arena, slot));
    }
    let first = arena.with_committed_fragment_link(slot, |link| {
        link.map(|link| link.fragment.scrollable_overflow.rect_relative_to_padding_box)
    })?;
    let mut rect = first.translated_by(first_fragment_padding_box_rect(arena, slot).location());
    for (index, fragment) in arena.committed_side_data(slot).box_fragments().iter().enumerate() {
        rect.unite(
            fragment
                .link
                .fragment
                .scrollable_overflow
                .rect_relative_to_padding_box
                .translated_by(absolute_fragment_padding_box_rect(arena, slot, index + 1).location()),
        );
    }
    Some(rect)
}

pub(crate) fn has_scrollable_overflow(arena: &impl GeometryRead, slot: NodeSlotId) -> bool {
    if !arena.paintable_row_is_populated(slot)
        || !arena
            .node_kind_if_live(slot)
            .is_some_and(crate::layout::node_facts::kind_is_box)
    {
        return false;
    }
    arena.with_committed_fragment_link(slot, |link| {
        link.is_some_and(|link| link.fragment.scrollable_overflow.has_scrollable_overflow)
    }) || arena
        .committed_side_data(slot)
        .box_fragments()
        .iter()
        .any(|fragment| fragment.link.fragment.scrollable_overflow.has_scrollable_overflow)
}
