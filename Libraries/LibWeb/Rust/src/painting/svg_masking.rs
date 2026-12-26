/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::css::computed_value_views::ComputedValuesView;
use crate::css::css_pixels::{CssPixelRect, CssPixels};
use crate::layout::node_data::{NodeKind, NodeSlotId};
use crate::layout::svg_formatting_context::css_pixel_rect_of;
use crate::painting::node_painting;
use crate::painting::paint_read::PaintRead;
use crate::painting::paintable_geometry;
use crate::painting::space::PageRect;
use crate::painting::style_queries;
use libgfx_rust::matrix::multiply_affine;
use libgfx_rust::{AffineTransform, FloatPoint, FloatRect, MaskKind, WindingRule};

pub(crate) fn first_child_paintable_of_kind(
    arena: &impl PaintRead,
    paintable: NodeSlotId,
    kind: NodeKind,
) -> Option<NodeSlotId> {
    let node = arena
        .children(paintable)
        .find(|&node| arena.node_kind_if_live(node) == Some(kind))?;
    arena.paintable_row_is_populated(node).then_some(node)
}

/// The masking area of `mask_box`, the box of a mask that a mask layer of `target`, a CSS box, names.
pub(crate) fn css_box_mask_area(arena: &impl PaintRead, target: NodeSlotId, mask_box: NodeSlotId) -> Option<PageRect> {
    let area = paintable_geometry::committed_svg_mask_area_in_target_user_space(arena, mask_box)?;
    // A CSS box's user space has its origin at the top left of its border box.
    let origin = paintable_geometry::page_border_box_rect(arena, target).location();
    Some(origin.place(css_pixel_rect_of(area)))
}

/// The box of the mask that the mask layer at `index` of `target`, a CSS box with more than one mask layer, names.
pub(crate) fn css_mask_layer_box(arena: &impl PaintRead, target: NodeSlotId, index: usize) -> Option<NodeSlotId> {
    if index >= u32::BITS as usize {
        return None;
    }
    arena.children(target).find(|&node| {
        arena.node_kind_if_live(node) == Some(NodeKind::SVGMaskBox)
            && arena.paintable_row_is_populated(node)
            && paintable_geometry::committed_svg_css_mask_layers(arena, node) & (1 << index) != 0
    })
}

/// The transform from objectBoundingBox content units of `resource_box`, a mask, clip path or pattern box, to the user
/// space of the element it was laid out for.
pub(crate) fn object_bounding_box_content_units_transform(
    arena: &impl PaintRead,
    resource_box: NodeSlotId,
) -> AffineTransform {
    // NB: The bounding box keeps the precision of the geometry it is of, which objectBoundingBox units scale up.
    let bounding_box = paintable_geometry::committed_object_bounding_box_of_svg_resource_target(arena, resource_box)
        .unwrap_or_default();
    AffineTransform {
        values: [
            bounding_box.width,
            0.0,
            0.0,
            bounding_box.height,
            bounding_box.x,
            bounding_box.y,
        ],
    }
}

/// The masking area of the mask that `target` references, in the target's user space, as layout resolved it. A mask
/// layer with an empty area clips the target away entirely.
pub(crate) fn mask_area(arena: &impl PaintRead, target: NodeSlotId) -> Option<CssPixelRect> {
    let mask_box = first_child_paintable_of_kind(arena, target, NodeKind::SVGMaskBox)?;
    paintable_geometry::committed_svg_mask_area_in_target_user_space(arena, mask_box).map(css_pixel_rect_of)
}

fn committed_local_transform(arena: &impl PaintRead, slot: NodeSlotId) -> AffineTransform {
    paintable_geometry::committed_svg_geometry(arena, slot)
        .map_or_else(AffineTransform::identity, |geometry| geometry.local_transform.into())
}

/// https://drafts.csswg.org/css-masking-1/#ClipPathElement
/// If a child element is made invisible by display or visibility it does not contribute to the
/// clipping path.
fn contributes_to_clip_path(arena: &impl PaintRead, node: NodeSlotId) -> bool {
    arena.node_style_if_live(node).is_some_and(|style| {
        style.visibility() == crate::css::css_enums::visibility::VISIBLE && !style.display().is_none()
    })
}

struct ClipPathBoundingBox {
    min_x: CssPixels,
    min_y: CssPixels,
    max_x: CssPixels,
    max_y: CssPixels,
    has_points: bool,
}

impl ClipPathBoundingBox {
    fn add_point(&mut self, x: CssPixels, y: CssPixels) {
        if !self.has_points {
            self.min_x = x;
            self.min_y = y;
            self.max_x = x;
            self.max_y = y;
            self.has_points = true;
            return;
        }
        self.min_x = self.min_x.min(x);
        self.min_y = self.min_y.min(y);
        self.max_x = self.max_x.max(x);
        self.max_y = self.max_y.max(y);
    }
}

fn clip_path_children(arena: &impl PaintRead, node: NodeSlotId) -> impl Iterator<Item = NodeSlotId> + '_ {
    arena.children(node).filter(|&child| {
        arena.node_kind_if_live(child).is_some_and(|kind| {
            node_painting::is_svg(kind) && !crate::layout::node_facts::kind_is_svg_resource_box(kind)
        }) && arena.paintable_row_is_populated(child)
    })
}

/// https://drafts.csswg.org/css-masking-1/#ClipPathElement
/// When the clipPath element contains multiple child elements, the silhouettes of the child
/// elements are logically OR'd together to create a single silhouette which is then used to
/// restrict the region onto which paint can be applied.
fn svg_clip_path_geometry_bounds(
    arena: &impl PaintRead,
    node: NodeSlotId,
    additional_transform: AffineTransform,
) -> Option<CssPixelRect> {
    if !contributes_to_clip_path(arena, node) {
        return None;
    }
    let kind = arena.node_kind_if_live(node)?;
    let mut bounding_box = ClipPathBoundingBox {
        min_x: CssPixels::default(),
        min_y: CssPixels::default(),
        max_x: CssPixels::default(),
        max_y: CssPixels::default(),
        has_points: false,
    };
    if node_painting::is_svg_path(kind) {
        let path = paintable_geometry::committed_svg_path(arena, node);
        let bounds = |path: &libgfx_rust::path::Path| {
            let [x, y, width, height] = path.copy_transformed(additional_transform.values).bounding_box();
            css_pixel_rect_of(FloatRect::new(x, y, width, height))
        };
        if kind == NodeKind::SVGGeometryBox {
            return Some(bounds(&path?.path));
        }
        // NB: The path of a text content element holds its own glyphs. Those of its child elements, like a tspan, are
        //     in their own paths.
        if let Some(path) = path.filter(|path| !path.is_empty()) {
            let bounds = bounds(&path.path);
            bounding_box.add_point(bounds.x, bounds.y);
            bounding_box.add_point(bounds.right(), bounds.bottom());
        }
    }
    for child_node in clip_path_children(arena, node) {
        let child_transform = multiply_affine(additional_transform, committed_local_transform(arena, child_node));
        let Some(child_bounds) = svg_clip_path_geometry_bounds(arena, child_node, child_transform) else {
            continue;
        };
        bounding_box.add_point(child_bounds.x, child_bounds.y);
        bounding_box.add_point(child_bounds.right(), child_bounds.bottom());
    }
    if !bounding_box.has_points {
        return None;
    }
    Some(CssPixelRect::new(
        bounding_box.min_x,
        bounding_box.min_y,
        bounding_box.max_x - bounding_box.min_x,
        bounding_box.max_y - bounding_box.min_y,
    ))
}

fn clip_path_box(arena: &impl PaintRead, target: NodeSlotId) -> Option<(NodeSlotId, AffineTransform)> {
    let clip_box = first_child_paintable_of_kind(arena, target, NodeKind::SVGClipBox)?;
    let mut clip_path_transform = committed_local_transform(arena, clip_box);
    if paintable_geometry::committed_svg_resource_content_units_are_object_bounding_box(arena, clip_box) {
        clip_path_transform = multiply_affine(
            object_bounding_box_content_units_transform(arena, clip_box),
            clip_path_transform,
        );
    }
    Some((clip_box, clip_path_transform))
}

// An empty clipping path completely clips away the element that had the clip-path property applied.
pub(crate) fn clip_area(arena: &impl PaintRead, target: NodeSlotId) -> Option<CssPixelRect> {
    if !arena
        .node_kind_if_live(target)
        .is_some_and(node_painting::supports_svg_masking)
    {
        return None;
    }
    let (clip_box, clip_path_transform) = clip_path_box(arena, target)?;
    Some(svg_clip_path_geometry_bounds(arena, clip_box, clip_path_transform).unwrap_or_default())
}

fn css_box_clip_path_box(arena: &impl PaintRead, target: NodeSlotId) -> Option<(NodeSlotId, AffineTransform)> {
    if !style_queries::is_clipped_as_css_box(arena, target) {
        return None;
    }
    clip_path_box(arena, target)
}

fn lone_shape_of_clip_path(arena: &impl PaintRead, clip_box: NodeSlotId) -> Option<NodeSlotId> {
    // NB: A clipping path that is clipped itself is more than its shape.
    if arena
        .node_style_if_live(clip_box)
        .is_some_and(|style| style_queries::clip_path_has_value(style.mask()))
    {
        return None;
    }
    let mut contributing_children = arena.children(clip_box).filter(|&child| {
        arena.paintable_row_is_populated(child)
            && arena.node_kind_if_live(child).is_some_and(node_painting::is_svg)
            && contributes_to_clip_path(arena, child)
    });
    let (Some(shape), None) = (contributing_children.next(), contributing_children.next()) else {
        return None;
    };
    (arena.node_kind_if_live(shape) == Some(NodeKind::SVGGeometryBox)
        && paintable_geometry::committed_svg_path(arena, shape).is_some()
        && arena
            .node_style_if_live(shape)
            .is_some_and(|style| !style_queries::clip_path_has_value(style.mask())))
    .then_some(shape)
}

/// The clipping path of the `<clipPath>` that `target`, a CSS box, references, where it is the silhouette of a single
/// shape.
pub(crate) fn css_box_clip_path_of_lone_shape(
    arena: &impl PaintRead,
    target: NodeSlotId,
) -> Option<(libgfx_rust::path::Path, WindingRule)> {
    let (clip_box, clip_path_transform) = css_box_clip_path_box(arena, target)?;
    let shape = lone_shape_of_clip_path(arena, clip_box)?;
    let path = paintable_geometry::committed_svg_path(arena, shape)?;
    let style = arena.node_style_if_live(shape)?;
    let transform = multiply_affine(clip_path_transform, committed_local_transform(arena, shape));
    Some((path.copy_transformed(transform.values), clip_rule(style)))
}

fn clip_rule(style: ComputedValuesView<'_>) -> WindingRule {
    if style.inherited_svg().clip_rule == crate::css::css_enums::fill_rule::EVENODD {
        WindingRule::EvenOdd
    } else {
        WindingRule::Nonzero
    }
}

/// Whether the clip path of `target` leaves `point`, on the page.
pub(crate) fn clip_path_contains_point(arena: &impl PaintRead, target: NodeSlotId, mut point: FloatPoint) -> bool {
    if style_queries::is_clipped_as_css_box(arena, target) {
        let origin = paintable_geometry::page_border_box_rect(arena, target)
            .location()
            .on_page();
        point.x -= origin.x.to_float();
        point.y -= origin.y.to_float();
    }
    inside_referenced_clip(arena, target, point)
}

fn inside_referenced_clip(arena: &impl PaintRead, target: NodeSlotId, point: FloatPoint) -> bool {
    let Some((clip_box, transform)) = clip_path_box(arena, target) else {
        return true;
    };
    let Some(inverse) = transform.inverse() else {
        return false;
    };
    inside_referenced_clip(arena, clip_box, point)
        && clip_content_contains_point(arena, clip_box, inverse.map_point(point))
}

fn clip_content_contains_point(arena: &impl PaintRead, node: NodeSlotId, point: FloatPoint) -> bool {
    if !contributes_to_clip_path(arena, node) {
        return false;
    }
    if let Some(path) = paintable_geometry::committed_svg_path(arena, node)
        && let Some(style) = arena.node_style_if_live(node)
        && path.contains(point.x, point.y, clip_rule(style))
    {
        return true;
    }
    clip_path_children(arena, node).any(|child| {
        let Some(inverse) = committed_local_transform(arena, child).inverse() else {
            return false;
        };
        let local = inverse.map_point(point);
        inside_referenced_clip(arena, child, local) && clip_content_contains_point(arena, child, local)
    })
}

/// The area, in the user space of `target`, of the content of the `<clipPath>` that `target`, a CSS box, references,
/// where the clipping path is recorded as a mask.
pub(crate) fn css_box_clip_path_mask_area(arena: &impl PaintRead, target: NodeSlotId) -> Option<CssPixelRect> {
    let (clip_box, clip_path_transform) = css_box_clip_path_box(arena, target)?;
    if lone_shape_of_clip_path(arena, clip_box).is_some() {
        return None;
    }
    Some(svg_clip_path_geometry_bounds(arena, clip_box, clip_path_transform).unwrap_or_default())
}

pub(crate) fn mask_kind(arena: &impl PaintRead, target: NodeSlotId) -> MaskKind {
    use crate::css::css_enums::keyword;
    if let Some(style) = arena.node_style_if_live(target)
        && let Some(mode) = style_queries::handle_value(&style.mask().mask_mode)
        && let Some(crate::css::style_value::StyleValueData::Keyword { keyword }) =
            style_queries::comma_items(mode).first()
    {
        match *keyword {
            keyword::ALPHA => return MaskKind::Alpha,
            keyword::LUMINANCE => return MaskKind::Luminance,
            _ => {}
        }
    }
    let Some(mask_box) = first_child_paintable_of_kind(arena, target, NodeKind::SVGMaskBox) else {
        return MaskKind::Alpha;
    };
    mask_type_kind(arena, mask_box)
}

/// What the mask of `mask_box` masks by as its mask-type gives it.
pub(crate) fn mask_type_kind(arena: &impl PaintRead, mask_box: NodeSlotId) -> MaskKind {
    use crate::css::css_enums::keyword;
    let Some(style) = arena.node_style_if_live(mask_box) else {
        return MaskKind::Alpha;
    };
    match style_queries::handle_value(&style.mask().mask_type) {
        Some(crate::css::style_value::StyleValueData::Keyword { keyword }) if *keyword == keyword::LUMINANCE => {
            MaskKind::Luminance
        }
        _ => MaskKind::Alpha,
    }
}
