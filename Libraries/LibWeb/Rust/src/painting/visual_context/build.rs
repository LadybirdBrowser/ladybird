/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::box_build::PaintableVisualContextAssignment;
use super::scroll_state::NO_SCROLL_STATE_SLOT;
use super::*;
use crate::layout::node_data::NodeSlotId;
use crate::painting::host::FfiVisualContextTreeInputs;
use crate::painting::paint_read::PaintRead;
use crate::painting::paintable_geometry;
use crate::painting::paintable_rows::PaintableRowsRead;
use libgfx_rust::CornerRadii;
use libgfx_rust::{
    AffineTransform, CompositingAndBlendingOperator, FloatPoint, IntRect, WindingRule, affine_to_matrix,
    scale_matrix_for_device_pixels, translated_then_multiplied,
};

// Content below a viewport node records in the viewport's user units scaled by the device pixel
// ratio, mirroring how ordinary content records in CSS pixels scaled by it; the node folds the
// viewport box's position in its own recorded space together with the viewBox transform.
pub(crate) fn compute_svg_viewport_transform_data(
    layout_arena: &impl PaintRead,
    slot: NodeSlotId,
    viewbox_transform: AffineTransform,
    pixel_ratio: f64,
) -> TransformData {
    let location = paintable_geometry::absolute_rect(layout_arena, slot).location();
    let matrix = translated_then_multiplied(
        FloatPoint {
            x: location.x.to_float(),
            y: location.y.to_float(),
        },
        viewbox_transform,
    );
    TransformData {
        matrix: scale_matrix_for_device_pixels(affine_to_matrix(matrix), pixel_ratio as f32),
        origin: FloatPoint::default(),
        sorting_context_root_index: None,
        flattens_inherited_transform: false,
        role: TransformDataRole::SvgViewportTransform,
        synthetic_plane: false,
        establishes_sorting_context: false,
        bounds: libgfx_rust::FloatRect::default(),
    }
}

pub(crate) fn svg_viewport_transform_of(
    layout_arena: &impl crate::painting::paint_read::GeometryRead,
    slot: NodeSlotId,
) -> Option<AffineTransform> {
    crate::painting::paintable_geometry::committed_svg_viewport_transform(layout_arena, slot).map(Into::into)
}

pub(crate) struct BoxFacts {
    pub needs_compositor_background_color_effect: bool,
    pub transform: Option<TransformData>,
    pub transform_is_invertible: bool,
    pub perspective: Option<PerspectiveData>,
    pub effects: Option<std::rc::Rc<EffectsData>>,
    pub overflow_clip: Option<ClipData>,
    /// The overflow clip's shape, when shaped corners make it a path rather than a rounded rectangle.
    pub overflow_clip_contour: Option<ClipPathData>,
    pub css_clip: Option<ClipData>,
    /// The clip that layout put on the box's link.
    pub clip_decided_by_parent: Option<ClipData>,
    pub clip_path: Option<(
        std::sync::Arc<libgfx_rust::path::Path>,
        IntRect,
        WindingRule,
        Option<crate::painting::display_list::path_shape::Shape>,
    )>,
    pub mask_layers: Vec<MaskData>,
    pub establishes_absolute_containing_block: bool,
    pub establishes_fixed_containing_block: bool,
    pub backface_hidden: bool,
    pub establishes_or_extends_3d_rendering_context: bool,
    pub may_have_clip: bool,
    pub default_scroll_shift_anchor: NodeSlotId,
}

impl BoxFacts {
    pub(crate) fn effects_data(&self) -> Option<EffectsData> {
        self.effects.as_ref().map(|effects| EffectsData {
            isolation: effects.isolation,
            opacity: effects.opacity,
            blend_mode: effects.blend_mode,
            filter: effects.filter.clone(),
            backdrop_filter: effects.backdrop_filter.clone(),
        })
    }

    /// Whether an SVG mask or clip path of the box covers no area, which leaves nothing of the box.
    pub(crate) fn is_hidden_by_empty_svg_mask_or_clip(&self) -> bool {
        self.mask_layers
            .iter()
            .any(|mask| mask.origin != super::MaskLayerOrigin::CssMaskLayers && mask.rect.is_empty())
    }

    /// Whether the box's effects layer sits under its transform, clip and mask nodes, rather than above them: for a
    /// filter or a backdrop filter.
    pub(crate) fn effects_layer_is_inside_transform_and_clips(&self) -> bool {
        // https://drafts.csswg.org/filter-effects-1/#placement
        // "The compositing model follows the SVG compositing model: first any filter effect is applied, then any
        // clipping, masking and opacity."
        // NB: The lengths of a filter are in the box's local coordinate system, so it also runs under the box's
        //     transform.
        self.effects
            .as_ref()
            .is_some_and(|effects| effects.filter.is_some() || effects.backdrop_filter.is_some())
    }

    /// The box's blend mode, where it needs an effects node of its own above the box's masks.
    pub(crate) fn blend_mode_composited_above_masks(&self) -> Option<CompositingAndBlendingOperator> {
        // https://drafts.fxtf.org/compositing-1/#mix-blend-mode
        // NB: A mask is a layer of its own, so a blend mode on the effects layer under the box's masks would blend the
        //     box with that empty layer rather than with the backdrop of the box. The masks of a box with a backdrop
        //     filter blend for it instead, as they are what draws its backdrop.
        let effects = self.effects.as_ref()?;
        (effects.filter.is_some()
            && effects.backdrop_filter.is_none()
            && !self.mask_layers.is_empty()
            && effects.blend_mode != CompositingAndBlendingOperator::Normal)
            .then_some(effects.blend_mode)
    }

    /// Gathers a box's facts for the visual context update, with the bounds of the SVG filter the box references,
    /// which the update keeps on its row.
    pub(crate) fn gather(
        layout_arena: &impl PaintableRowsRead,
        slot: NodeSlotId,
        pixel_ratio: f64,
        force_dark: bool,
        consults_default_scroll_shift_anchors: bool,
    ) -> (Self, Option<crate::layout::used_values::FfiCssPixelRect>) {
        let default_scroll_shift_anchor = if consults_default_scroll_shift_anchors {
            layout_arena.default_scroll_shift_anchor(slot)
        } else {
            NodeSlotId::INVALID
        };
        let mut svg_filter_bounds = None;
        let facts = Self::gather_with_effects(
            layout_arena,
            slot,
            pixel_ratio,
            default_scroll_shift_anchor,
            |layout_arena| {
                let resolved = super::node_values::resolve_effects_data(layout_arena, slot, pixel_ratio, force_dark)?;
                svg_filter_bounds = resolved.svg_filter_bounds;
                resolved.effects
            },
        );
        (facts, svg_filter_bounds)
    }

    /// Gathers the facts of a box painted inside an SVG resource, which the visual context update
    /// does not reach, along with the bounds of the SVG filter it references. Nothing is stored.
    pub(crate) fn gather_for_resource_content(
        layout_arena: &impl PaintRead,
        slot: NodeSlotId,
        pixel_ratio: f64,
        force_dark: bool,
    ) -> (Self, Option<crate::layout::used_values::FfiCssPixelRect>) {
        let mut svg_filter_bounds = None;
        let facts = Self::gather_with_effects(layout_arena, slot, pixel_ratio, NodeSlotId::INVALID, |layout_arena| {
            let resolved = super::node_values::resolve_effects_data(layout_arena, slot, pixel_ratio, force_dark)?;
            svg_filter_bounds = resolved.svg_filter_bounds;
            resolved.effects
        });
        (facts, svg_filter_bounds)
    }

    fn gather_with_effects<Arena: PaintRead>(
        layout_arena: &Arena,
        slot: NodeSlotId,
        pixel_ratio: f64,
        default_scroll_shift_anchor: NodeSlotId,
        effects: impl FnOnce(&Arena) -> Option<EffectsData>,
    ) -> Self {
        let mut facts = Self {
            needs_compositor_background_color_effect: layout_arena.node_has_compositor_animation_frame(
                slot,
                crate::layout::node_data::CompositorAnimationFrameKind::BackgroundColor,
            ),
            transform: None,
            transform_is_invertible: false,
            perspective: None,
            effects: None,
            overflow_clip: None,
            css_clip: None,
            clip_decided_by_parent: None,
            clip_path: None,
            mask_layers: Vec::new(),
            overflow_clip_contour: None,
            establishes_absolute_containing_block: false,
            establishes_fixed_containing_block: false,
            backface_hidden: false,
            establishes_or_extends_3d_rendering_context: false,
            may_have_clip: false,
            default_scroll_shift_anchor,
        };
        if let Some((transform, transform_is_invertible)) =
            super::node_values::compute_transform(layout_arena, slot, pixel_ratio)
        {
            facts.transform = Some(transform);
            facts.transform_is_invertible = transform_is_invertible;
        }
        facts.perspective = super::node_values::compute_perspective_data(layout_arena, slot, pixel_ratio);
        facts.effects = effects(layout_arena).map(std::rc::Rc::new);
        facts.backface_hidden = super::node_values::backface_hidden(layout_arena, slot);
        let node = slot;
        facts.establishes_or_extends_3d_rendering_context =
            crate::painting::style_queries::establishes_or_extends_a_3d_rendering_context(layout_arena, node);
        let (establishes_absolute, establishes_fixed) =
            crate::painting::style_queries::establishes_positioning_containing_blocks(layout_arena, node);
        facts.establishes_absolute_containing_block = establishes_absolute;
        facts.establishes_fixed_containing_block = establishes_fixed;
        facts.clip_path = super::basic_shapes::compute_basic_shape_clip_path_data(layout_arena, slot, pixel_ratio).map(
            |(path, bounding_rect, fill_rule, shape)| (std::sync::Arc::new(path), bounding_rect, fill_rule, shape),
        );
        let converter = crate::painting::display_list::device_pixels::DevicePixelConverter::new(pixel_ratio);
        let masks_backdrop = facts
            .effects
            .as_ref()
            .is_some_and(|effects| effects.backdrop_filter.is_some());
        facts.mask_layers = super::node_values::mask_layer_presence(layout_arena, slot)
            .into_iter()
            .map(|layer| MaskData {
                rect: converter.enclosing_device_rect(layer.area),
                kind: layer.kind,
                origin: layer.origin,
                masks_backdrop,
            })
            .collect();
        facts.css_clip = super::node_values::compute_css_clip_data(layout_arena, slot, pixel_ratio);
        facts.clip_decided_by_parent = layout_arena
            .with_committed_fragment_link(slot, |link| {
                link.and_then(|link| link.placement.clip_decided_by_parent())
            })
            .map(|clip_relative_to_border_box| {
                let border_box =
                    crate::painting::paintable_geometry::first_fragment_border_box_rect(layout_arena, slot);
                let converter = crate::painting::display_list::device_pixels::DevicePixelConverter::new(pixel_ratio);
                ClipData {
                    rect: converter
                        .rounded_device_rect(clip_relative_to_border_box.translated_by(border_box.location()))
                        .to_float(),
                    corner_radii: CornerRadii::default(),
                    mode: ClipMode::Intersect,
                }
            });
        facts.may_have_clip = super::node_values::may_have_clip(layout_arena, slot);
        facts.overflow_clip = if facts.may_have_clip {
            super::node_values::compute_clip_data(layout_arena, slot, pixel_ratio)
        } else {
            None
        };
        // https://drafts.csswg.org/css-borders-4/#corner-shape-rendering
        // An element's overflow area is shaped by its inner contour.
        // NB: As with rounded corners, a clip in one axis only is not shaped.
        // FIXME: Shape an overflow clip edge that overflow-clip-margin moves off the padding box.
        if let Some(overflow_clip) = &mut facts.overflow_clip
            && super::node_values::overflow_clips_both_axes(layout_arena, slot)
            && let Some(border_shape) =
                crate::painting::border_shape::BorderShape::for_paintable(layout_arena, slot, &converter)
        {
            let (path, fill_rule, shape) = border_shape.into_overflow_clip_path();
            facts.overflow_clip_contour = Some(ClipPathData {
                path: std::sync::Arc::new(path),
                bounding_rect: libgfx_rust::enclosing_int_rect(overflow_clip.rect),
                fill_rule,
                shape,
            });
            overflow_clip.corner_radii = CornerRadii::default();
        } else if let Some(overflow_clip) = &mut facts.overflow_clip
            && overflow_clip.corner_radii.has_any_radius()
            && let Some(style) = layout_arena.node_style_if_live(slot)
        {
            let border_box = crate::painting::paintable_geometry::absolute_border_box_rect(layout_arena, slot);
            let border_box_rect = converter.rounded_device_rect(border_box).to_float();
            let border_radii = super::node_values::border_radii_data(style, layout_arena, slot).as_corners(&converter);
            let shapes = crate::painting::corner_shape::CornerShapes::of(style);
            if shapes.needs_contour(border_radii) {
                let insets = crate::painting::corner_shape::Insets {
                    top: f64::from(converter.rounded_device_pixels(style.border_top_width())),
                    right: f64::from(converter.rounded_device_pixels(style.border_right_width())),
                    bottom: f64::from(converter.rounded_device_pixels(style.border_bottom_width())),
                    left: f64::from(converter.rounded_device_pixels(style.border_left_width())),
                };
                let contour =
                    crate::painting::corner_shape::border_contour_path(border_box_rect, border_radii, shapes, insets);
                facts.overflow_clip_contour = Some(ClipPathData {
                    path: std::sync::Arc::new(contour),
                    bounding_rect: libgfx_rust::enclosing_int_rect(overflow_clip.rect),
                    fill_rule: WindingRule::Nonzero,
                    shape: None,
                });
                overflow_clip.corner_radii = CornerRadii::default();
            }
        }
        facts
    }

    pub(crate) fn clip_path_data(&self) -> Option<ClipPathData> {
        self.clip_path
            .as_ref()
            .map(|(path, bounding_rect, fill_rule, shape)| ClipPathData {
                path: path.clone(),
                bounding_rect: *bounding_rect,
                fill_rule: *fill_rule,
                shape: *shape,
            })
    }
}

pub(crate) struct FreshTree {
    pub tree: VisualContextTree,
    pub viewport_assignment: PaintableVisualContextAssignment,
}

pub(crate) const FIND_IN_PAGE_DIM_EFFECT: EffectNodeIndex = EffectNodeIndex(1);
pub(crate) const FIND_IN_PAGE_HOLES_EFFECT: EffectNodeIndex = EffectNodeIndex(2);

pub(crate) fn create_fresh_tree_with_viewport_nodes(
    layout_arena: &impl PaintableRowsRead,
    viewport: NodeSlotId,
    inputs: &FfiVisualContextTreeInputs,
) -> FreshTree {
    let mut tree = VisualContextTree::create(super::node_values::visual_viewport_transform_data(inputs));
    let root_isolation_effect = tree.append_effect(
        EffectNodeData::layer_blending_with(CompositingAndBlendingOperator::Normal),
        EffectNodeIndex::NONE,
        VISUAL_VIEWPORT_NODE_INDEX,
        ClipNodeIndex::NONE,
    );
    tree.root_isolation_effect = Some(root_isolation_effect);
    let find_in_page_dim_effect = tree.append_effect(
        EffectNodeData::Effects(EffectsData {
            isolation: true,
            opacity: 1.0,
            blend_mode: CompositingAndBlendingOperator::Normal,
            filter: None,
            backdrop_filter: None,
        }),
        root_isolation_effect,
        VISUAL_VIEWPORT_NODE_INDEX,
        ClipNodeIndex::NONE,
    );
    assert_eq!(find_in_page_dim_effect, FIND_IN_PAGE_DIM_EFFECT);
    let holes = tree.append_effect(
        EffectNodeData::layer_blending_with(CompositingAndBlendingOperator::DestinationOut),
        find_in_page_dim_effect,
        VISUAL_VIEWPORT_NODE_INDEX,
        ClipNodeIndex::NONE,
    );
    assert_eq!(holes, FIND_IN_PAGE_HOLES_EFFECT);
    let root_context = ContextRef {
        spatial: VISUAL_VIEWPORT_NODE_INDEX,
        clip: ClipNodeIndex::NONE,
        effect: root_isolation_effect,
    };

    let viewport_scroll_node = tree.append_spatial(
        SpatialData::Scroll(ScrollData {
            state_slot: NO_SCROLL_STATE_SLOT,
            owner_paintable: viewport,
        }),
        VISUAL_VIEWPORT_NODE_INDEX,
    );
    let viewport_state_for_descendants = ContextRef {
        spatial: viewport_scroll_node,
        clip: ClipNodeIndex::NONE,
        effect: root_isolation_effect,
    };

    let scrolled = PositioningContext {
        spatial: viewport_scroll_node,
        clip: ClipNodeIndex::NONE,
        nearest_scroll_like_node: viewport_scroll_node,
        plane_root: viewport_scroll_node,
    };
    let viewport_contexts = DescendantVisualContexts {
        effect: root_isolation_effect,
        normal: scrolled,
        absolute_position: scrolled,
        fixed_position: PositioningContext {
            spatial: VISUAL_VIEWPORT_NODE_INDEX,
            plane_root: VISUAL_VIEWPORT_NODE_INDEX,
            ..scrolled
        },
        flattens_inherited_transform: true,
        sorting_context_root: None,
        enclosing_stacking_context: viewport,
    };
    let mut viewport_assignment = PaintableVisualContextAssignment::from_data(
        viewport,
        layout_arena.paintable_data(viewport),
        PaintableVisualContextRecord {
            inherited_input: viewport_contexts,
            output_for_descendants: viewport_contexts,
            owns_geometry_dependent_nodes: false,
            subtree_may_own_geometry_dependent_nodes: false,
            stacking_context: crate::painting::stacking_context::StackingContextFacts::for_viewport(),
        },
    );
    viewport_assignment.own_scroll_node_index = viewport_scroll_node;
    viewport_assignment.has_accumulated_visual_context = true;
    viewport_assignment.accumulated_visual_context = root_context;
    viewport_assignment.accumulated_visual_context_for_descendants = viewport_state_for_descendants;
    FreshTree {
        tree,
        viewport_assignment,
    }
}
