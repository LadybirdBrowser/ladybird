/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::css::computed_value_views::ComputedValuesView;
use crate::css::computed_value_views::LengthPercentageRef;
use crate::css::css_enums::object_fit;
use crate::css::css_pixels::{CssPixelRect, CssPixelSize, CssPixels};
use crate::layout::node_data::NodeSlotId;
use crate::layout::replaced_sizing::{Fraction, SizeWithAspectRatio, run_default_sizing_algorithm};
use crate::layout::{
    RenderedText, formatting_context, grid_formatting_context, svg_formatting_context, table_formatting_context,
    used_values,
};
use crate::painting::host::FfiNaturalSize;
use crate::painting::node_painting;
use crate::painting::paint_read::{GeometryRead, PaintRead};
use crate::painting::paintable_data::*;
use crate::painting::space::{PagePoint, PageRect};

/// The first fragment's content rect, relative to its containing block.
#[inline]
fn committed_content_rect(arena: &impl GeometryRead, slot: NodeSlotId) -> CssPixelRect {
    // NB: An inline box without pieces keeps the geometry its link gives it.
    if node_painting::is_fragmented_inline(arena, slot)
        && let Some(unions) = crate::painting::inline_box_geometry::unions(arena, slot)
    {
        return unions.content;
    }
    arena.with_committed_fragment_link(slot, |link| {
        link.map_or_else(CssPixelRect::default, |link| {
            CssPixelRect::from_location_and_size(link.offset.into(), link.fragment.sides.content_size.into())
        })
    })
}

pub(crate) fn committed_offset(arena: &impl GeometryRead, slot: NodeSlotId) -> used_values::FfiCssPixelPoint {
    committed_content_rect(arena, slot).location().into()
}

pub(crate) fn committed_content_size(arena: &impl GeometryRead, slot: NodeSlotId) -> used_values::FfiCssPixelSize {
    committed_content_rect(arena, slot).size().into()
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

/// Whether layout removed the box and its contents from the display due to collapsed table tracks or position-visibility.
pub(crate) fn committed_hidden_from_display(arena: &impl GeometryRead, slot: NodeSlotId) -> bool {
    arena.with_committed_fragment_link(slot, |link| {
        link.is_some_and(|link| {
            link.placement.hidden_by_collapsed_tracks() || link.placement.hidden_by_position_visibility()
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

pub(crate) fn table_background_bounds(
    arena: &impl GeometryRead,
    slot: NodeSlotId,
    rect: CssPixelRect,
) -> Option<CssPixelRect> {
    arena.with_committed_fragment_link(slot, |link| match link?.fragment.payload.as_deref()? {
        crate::layout::fragment_tree::FcPayload::TableBackgroundOverflow(extra) => {
            Some(rect.inflated(extra.top, extra.right, extra.bottom, extra.left))
        }
        _ => None,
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
            let text = rendered.and_then(RenderedText::svg_source_text).unwrap_or_default();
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

/// The box of the outermost svg element around the content in `slot`, if it is SVG content.
fn outermost_svg_box(arena: &impl GeometryRead, slot: NodeSlotId) -> Option<NodeSlotId> {
    use crate::layout::node_data::NodeKind;
    std::iter::successors(Some(slot), |&node| arena.node_parent_if_live(node))
        .take_while(|&node| {
            arena
                .node_kind_if_live(node)
                .is_some_and(|kind| kind == NodeKind::SVGSVGBox || crate::painting::node_painting::is_svg(kind))
        })
        .filter(|&node| arena.node_kind_if_live(node) == Some(NodeKind::SVGSVGBox))
        .last()
}

/// The zoom of the outermost svg element around the content in `slot`, which zooms the content as a whole.
/// https://drafts.csswg.org/css-viewport/#zoom-property
pub(crate) fn outermost_svg_zoom(arena: &impl crate::painting::paint_read::PaintRead, slot: NodeSlotId) -> f32 {
    outermost_svg_box(arena, slot)
        .and_then(|outermost| arena.node_style_if_live(outermost))
        .map_or(1.0, |style| style.effective_zoom())
}

/// The transform from the user space of the SVG box in `slot` to the space of the box of its outermost svg element,
/// without what it translates by. The boxes lie where `spaces` puts their visual contexts.
pub(crate) fn svg_user_space_to_outermost_svg(
    arena: &impl crate::painting::paint_read::PaintRead,
    spaces: &crate::painting::visual_context::WorldTransforms,
    slot: NodeSlotId,
) -> libgfx_rust::AffineTransform {
    let to_viewport = |slot: NodeSlotId| {
        spaces.to_viewport_matrix(
            arena.paintable_data(slot).accumulated_visual_context.spatial,
            crate::painting::visual_context::IncludeVisualViewportTransform::No,
        )
    };
    outermost_svg_box(arena, slot)
        .and_then(|outermost| to_viewport(outermost).inverse())
        .map_or_else(libgfx_rust::AffineTransform::identity, |viewport_to_outermost| {
            viewport_to_outermost.multiplied(to_viewport(slot)).extract_2d_affine()
        })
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

pub(crate) fn page_rect_or_default(arena: &impl GeometryRead, slot: NodeSlotId) -> PageRect {
    if !arena.paintable_row_is_populated(slot) {
        return PageRect::default();
    }
    page_rect(arena, slot)
}

/// Where the content box of the box in `slot` lies on the page, that of the first fragment of a box in fragments.
pub(crate) fn page_rect(arena: &impl GeometryRead, slot: NodeSlotId) -> PageRect {
    if let Some(rect) = arena.memoized_page_rect(slot) {
        return rect;
    }
    let data = arena.paintable_data(slot);
    let mut rect = PageRect::new(committed_content_rect(arena, slot));
    if arena.node_kind_if_live(slot).is_some_and(node_painting::is_svg) {
        arena.memoize_page_rect(slot, rect);
        return rect;
    }
    let mut block = data.containing_block;
    let mut block_fragment = containing_block_fragment(arena, slot, data);
    while !block.is_invalid() && arena.paintable_row_is_populated(block) {
        if block_fragment != 0 {
            rect = rect.translated_by(
                page_fragment_rect(arena, block, block_fragment as usize)
                    .location()
                    .on_page(),
            );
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
        if let Some(block_rect) = arena.memoized_page_rect(block) {
            rect = rect.translated_by(block_rect.location().on_page());
            break;
        }
        rect = rect.translated_by(committed_offset(arena, block).into());
        block_fragment = containing_block_fragment(arena, block, block_data);
        block = block_data.containing_block;
    }
    arena.memoize_page_rect(slot, rect);
    rect
}

/// Where the content of a replaced box, whose concrete object size is `object_size`, lies in relation to its content box
/// `content_rect`, as `object_fit` and the object-position in `style` place it.
/// https://drafts.csswg.org/css-images/#the-object-fit
pub(crate) fn fitted_object_rect(
    style: Option<ComputedValuesView<'_>>,
    content_rect: CssPixelRect,
    object_fit: u8,
    object_size: CssPixelSize,
) -> CssPixelRect {
    let object_fit = match object_fit {
        object_fit::SCALE_DOWN
            if object_size.width > content_rect.width || object_size.height > content_rect.height =>
        {
            object_fit::CONTAIN
        }
        object_fit::SCALE_DOWN => object_fit::NONE,
        object_fit => object_fit,
    };

    let object_is_narrower =
        Fraction::of(object_size.height, object_size.width).ge(Fraction::of(content_rect.height, content_rect.width));
    let horizontal_scale = || Fraction::of(content_rect.width, object_size.width);
    let vertical_scale = || Fraction::of(content_rect.height, object_size.height);
    let (scale_x, scale_y) = match object_fit {
        object_fit::FILL => (horizontal_scale(), vertical_scale()),
        object_fit::CONTAIN if object_is_narrower => (vertical_scale(), vertical_scale()),
        object_fit::CONTAIN => (horizontal_scale(), horizontal_scale()),
        object_fit::COVER if object_is_narrower => (horizontal_scale(), horizontal_scale()),
        object_fit::COVER => (vertical_scale(), vertical_scale()),
        _ => (Fraction::one(), Fraction::one()),
    };
    let width = scale_x.multiply(object_size.width);
    let height = scale_y.multiply(object_size.height);

    // https://drafts.csswg.org/css-images/#the-object-position
    // The computed object-position stores offsets normalized to the left/top edges.
    let (offset_x, offset_y) = style.map_or_else(Default::default, |style| {
        let misc = style.misc_layout();
        (
            LengthPercentageRef::of(&misc.object_position_x)
                .map_or_else(CssPixels::default, |offset| offset.to_px(content_rect.width - width)),
            LengthPercentageRef::of(&misc.object_position_y)
                .map_or_else(CssPixels::default, |offset| offset.to_px(content_rect.height - height)),
        )
    });
    CssPixelRect::new(content_rect.x + offset_x, content_rect.y + offset_y, width, height)
}

/// Where the viewport of the document that the navigable container in `slot` shows lies in relation to the content box
/// `content_rect` of the container, if object-fit and object-position place it other than over the whole of that. Only
/// a document with a natural size, the `<svg>` in an embed or object element, is fitted like an image is.
pub(crate) fn fitted_content_navigable_rect(
    arena: &impl PaintRead,
    slot: NodeSlotId,
    content_rect: CssPixelRect,
    natural_size: &FfiNaturalSize,
) -> Option<CssPixelRect> {
    if !natural_size.width.has_value && !natural_size.height.has_value && !natural_size.has_aspect_ratio {
        return None;
    }
    let style = arena.node_style_if_live(slot)?;
    let mut natural_size = SizeWithAspectRatio::from_ffi(natural_size).zoomed(style.effective_zoom());
    let object_fit = style.misc_layout().object_fit;
    if matches!(object_fit, object_fit::CONTAIN | object_fit::COVER) {
        natural_size = natural_size.without_empty_size();
    }
    // NB: `fill` stretches the document over the content box even where its natural size is zero.
    let object_size = if object_fit == object_fit::FILL {
        content_rect.size()
    } else {
        run_default_sizing_algorithm(None, None, &natural_size, content_rect.size())
    };
    if object_size.is_empty() || content_rect.is_empty() {
        return Some(CssPixelRect::from_location_and_size(
            content_rect.location(),
            CssPixelSize::default(),
        ));
    }
    let rect = fitted_object_rect(Some(style), content_rect, object_fit, object_size);
    if rect == content_rect {
        return None;
    }
    // NB: The size is rounded so that the document isn't laid out for a part of a pixel. It doesn't depend on where the
    //     document lies, and that is rounded in relation to the content box, so every space `content_rect` may be in
    //     gives the same answer.
    Some(CssPixelRect::new(
        content_rect.x + (rect.x - content_rect.x).round(),
        content_rect.y + (rect.y - content_rect.y).round(),
        rect.width.round(),
        rect.height.round(),
    ))
}

/// Whether `point` hits the navigable container with the content box `content_box` itself rather than the document it
/// shows, whose viewport lies at `content_navigable_rect`: object-fit may leave a part of the content box empty, or have
/// the document reach out of the content box, which clips it.
pub(crate) fn point_misses_fitted_content_navigable(
    point: PagePoint,
    content_box: PageRect,
    content_navigable_rect: PageRect,
) -> bool {
    content_navigable_rect != content_box && !(point.lies_in(content_box) && point.lies_in(content_navigable_rect))
}

/// Where the viewport of the document that the navigable container in `slot` shows lies on the page.
pub(crate) fn content_navigable_rect_or_default(
    arena: &impl PaintRead,
    slot: NodeSlotId,
    natural_size: &FfiNaturalSize,
) -> PageRect {
    if !arena.paintable_row_is_populated(slot) {
        return PageRect::default();
    }
    page_rect(arena, slot).map(|content_rect| {
        fitted_content_navigable_rect(arena, slot, content_rect, natural_size).unwrap_or(content_rect)
    })
}

fn containing_block_fragment(arena: &impl GeometryRead, slot: NodeSlotId, data: &PaintableData) -> u32 {
    if !data.has_flag(PaintableFlag::InLaterContainingBlockFragment) {
        return 0;
    }
    arena.committed_side_data(slot).containing_block_fragment
}

#[inline]
pub(crate) fn fragment_count(arena: &impl GeometryRead, slot: NodeSlotId) -> usize {
    if !arena
        .paintable_data(slot)
        .has_flag(crate::painting::paintable_data::PaintableFlag::HasLaterBoxFragments)
    {
        return 1;
    }
    1 + arena.committed_side_data(slot).box_fragments().len()
}

pub(crate) fn page_fragment_rect(arena: &impl GeometryRead, slot: NodeSlotId, index: usize) -> PageRect {
    if index == 0 {
        return page_rect(arena, slot);
    }
    let Some((rect, containing_block_fragment)) = with_later_box_fragment(arena, slot, index, |fragment| {
        let link = &fragment.link;
        (
            CssPixelRect::from_location_and_size(link.offset.into(), link.fragment.sides.content_size.into()),
            fragment.containing_block_fragment,
        )
    }) else {
        return page_rect(arena, slot);
    };
    let block = arena.paintable_data(slot).containing_block;
    if block.is_invalid() || !arena.paintable_row_is_populated(block) {
        return PageRect::new(rect);
    }
    page_fragment_rect(arena, block, containing_block_fragment as usize)
        .location()
        .place(rect)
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
    let first_fragment = page_first_fragment_border_box_rect(arena, slot);
    if fragment_count(arena, slot) == 1 {
        return used_values::FfiCssPixelSize {
            width: first_fragment.width(),
            height: first_fragment.height(),
        };
    }
    let content = unbroken_content_size(arena, slot);
    let (_, padding, border) = unbroken_box_model(arena, slot);
    used_values::FfiCssPixelSize {
        width: first_fragment.width(),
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

pub(crate) fn page_fragment_padding_box_rect(arena: &impl GeometryRead, slot: NodeSlotId, index: usize) -> PageRect {
    if index == 0 {
        return page_first_fragment_padding_box_rect(arena, slot);
    }
    let padding = committed_fragment_padding(arena, slot, index);
    page_fragment_rect(arena, slot, index).inflated(padding.top, padding.right, padding.bottom, padding.left)
}

pub(crate) fn page_fragment_border_box_rect(arena: &impl GeometryRead, slot: NodeSlotId, index: usize) -> PageRect {
    if index == 0 {
        return page_first_fragment_border_box_rect(arena, slot);
    }
    let border = committed_fragment_border(arena, slot, index);
    page_fragment_padding_box_rect(arena, slot, index).inflated(border.top, border.right, border.bottom, border.left)
}

#[derive(Clone)]
pub(crate) struct LineRootPagePositions(smallvec::SmallVec<[PagePoint; 1]>);

impl LineRootPagePositions {
    pub(crate) fn new(arena: &impl GeometryRead, root: NodeSlotId) -> Self {
        Self(
            (0..fragment_count(arena, root))
                .map(|index| page_fragment_rect(arena, root, index).location())
                .collect(),
        )
    }

    pub(crate) fn of_fragment(&self, box_fragment: u32) -> PagePoint {
        self.0.get(box_fragment as usize).copied().unwrap_or(self.0[0])
    }

    pub(crate) fn of_line(&self, lines: &[crate::layout::inline_content::LineRecord], line_index: usize) -> PagePoint {
        if self.0.len() == 1 {
            return self.0[0];
        }
        self.of_fragment(box_fragment_of_line(lines, line_index))
    }
}

fn box_fragment_of_line(lines: &[crate::layout::inline_content::LineRecord], line_index: usize) -> u32 {
    lines.get(line_index).map_or(0, |line| line.box_fragment)
}

pub(crate) fn page_line_root_position(arena: &impl GeometryRead, root: NodeSlotId, line_index: usize) -> PagePoint {
    let box_fragment = box_fragment_of_line(arena.committed_side_data(root).lines(), line_index);
    page_fragment_rect(arena, root, box_fragment as usize).location()
}

pub(crate) fn page_position(arena: &impl GeometryRead, slot: NodeSlotId) -> PagePoint {
    page_rect(arena, slot).location()
}

pub(crate) fn page_padding_box_rect(arena: &impl GeometryRead, slot: NodeSlotId) -> PageRect {
    let mut rect = page_first_fragment_padding_box_rect(arena, slot);
    let count = fragment_count(arena, slot);
    if count == 1 || node_painting::is_fragmented_inline(arena, slot) {
        return rect;
    }
    for index in 1..count {
        rect.unite(page_fragment_padding_box_rect(arena, slot, index));
    }
    rect
}

/// A union of the pieces of the inline box `slot`, placed where its content union lies at `content_rect`.
fn inline_box_union_at(
    arena: &impl GeometryRead,
    slot: NodeSlotId,
    content_rect: PageRect,
    union: impl FnOnce(&crate::painting::inline_box_geometry::InlineBoxUnions) -> CssPixelRect,
) -> PageRect {
    let Some(unions) = crate::painting::inline_box_geometry::unions(arena, slot) else {
        return PageRect::from_location_and_size(content_rect.location(), Default::default());
    };
    content_rect
        .location()
        .place(union(&unions).translated(-unions.content.x, -unions.content.y))
}

pub(crate) fn page_first_fragment_padding_box_rect(arena: &impl GeometryRead, slot: NodeSlotId) -> PageRect {
    let content_rect = page_rect(arena, slot);
    if node_painting::is_fragmented_inline(arena, slot) {
        return inline_box_union_at(arena, slot, content_rect, |unions| unions.padding);
    }
    let padding = committed_padding(arena, slot);
    content_rect.inflated(padding.top, padding.right, padding.bottom, padding.left)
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

pub(crate) fn page_border_box_rect(arena: &impl GeometryRead, slot: NodeSlotId) -> PageRect {
    let mut rect = page_first_fragment_border_box_rect(arena, slot);
    let count = fragment_count(arena, slot);
    if count == 1 || node_painting::is_fragmented_inline(arena, slot) {
        return rect;
    }
    for index in 1..count {
        rect.unite(page_fragment_border_box_rect(arena, slot, index));
    }
    rect
}

pub(crate) fn page_border_box_rects_of_fragments(
    arena: &impl GeometryRead,
    slot: NodeSlotId,
) -> smallvec::SmallVec<[PageRect; 1]> {
    let count = fragment_count(arena, slot);
    if count == 1 || node_painting::is_fragmented_inline(arena, slot) {
        return smallvec::smallvec![page_first_fragment_border_box_rect(arena, slot)];
    }
    (0..count)
        .map(|index| page_fragment_border_box_rect(arena, slot, index))
        .collect()
}

pub(crate) fn page_first_fragment_border_box_rect(arena: &impl GeometryRead, slot: NodeSlotId) -> PageRect {
    let content_rect = page_rect(arena, slot);
    if node_painting::is_fragmented_inline(arena, slot) {
        return inline_box_union_at(arena, slot, content_rect, |unions| unions.border);
    }
    arena.with_committed_fragment_link(slot, |link| {
        link.map_or(content_rect, |link| {
            content_rect.map(|rect| crate::layout::fragment_overflow::physical_border_box_around(rect, &link.fragment))
        })
    })
}

/// The scrollable overflow of the box in `slot`, united over its fragments, where its committed fragments hold one. An
/// inline box has none until it stores a scroll offset, which its padding box then bounds.
pub(crate) fn page_scrollable_overflow_rect(arena: &impl GeometryRead, slot: NodeSlotId) -> Option<PageRect> {
    if !arena.paintable_row_is_populated(slot) {
        return None;
    }
    if !arena
        .node_kind_if_live(slot)
        .is_some_and(crate::layout::node_facts::kind_is_box)
    {
        let stores_scroll_offset =
            arena.node_flags_if_live(slot) & crate::layout::node_data::NodeFlag::HasScrollOffset as u32 != 0;
        return stores_scroll_offset.then(|| page_first_fragment_padding_box_rect(arena, slot));
    }
    let first = arena.with_committed_fragment_link(slot, |link| {
        link.map(|link| link.fragment.scrollable_overflow.rect_relative_to_padding_box)
    })?;
    let mut rect = page_first_fragment_padding_box_rect(arena, slot)
        .location()
        .place(first);
    for (index, fragment) in arena.committed_side_data(slot).box_fragments().iter().enumerate() {
        rect.unite(
            page_fragment_padding_box_rect(arena, slot, index + 1)
                .location()
                .place(fragment.link.fragment.scrollable_overflow.rect_relative_to_padding_box),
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
