/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::layout::fragment_tree::SvgMarkerPlacement;
use crate::layout::node_data::{NodeKind, NodeSlotId};
use crate::painting::display_list::builder::PendingInlineClip;
use crate::painting::display_list::commands::ContextRef;
use crate::painting::display_list::recorder::{IsolatedGroupEffects, OpenRecorderGroup};
use crate::painting::paint_read::{GeometryRead, PaintRead};
use crate::painting::record::order_tree::ProducerKind;
use crate::painting::record::trace::{Action, Observer, Operation};
use crate::painting::record::{PaintPhase, PaintRecorder};
use crate::painting::visual_context::build::{
    BoxFacts, compute_svg_viewport_transform_data, svg_viewport_transform_of,
};
use crate::painting::visual_context::node_values::border_radii_data;
use crate::painting::visual_context::{ClipData, EffectNodeData, EffectNodeIndex, MaskData, MaskLayerOrigin};
use libgfx_rust::path::Path;
use libgfx_rust::{AffineTransform, CompositingAndBlendingOperator, FloatPoint, FloatRect, MaskKind, multiply_affine};
use smallvec::SmallVec;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum MaskLayerSet {
    CssAndSvg,
    SvgOnly,
}

/// Where the content of an SVG resource lies in the space that strokes with the non-scaling-stroke vector effect are
/// outlined in, which is that of the outermost svg element.
#[derive(Clone, Copy)]
pub(crate) enum HostOfSvgResource {
    /// The space the resource is recorded in is that space.
    RecordedSpace,
    /// The resource is recorded in the user space of the shape in this slot, whose markers it draws.
    MarkedShape(NodeSlotId),
    /// The space the resource is recorded in stands in for that space, but without the zoom of the svg element.
    // FIXME: Patterns, masks and clip paths should outline the strokes in the space of the svg element too.
    Unzoomed,
}

#[derive(Clone, Copy)]
pub(crate) struct SvgResourceWalk {
    pub host: HostOfSvgResource,
    pub enclosing_context: ContextRef,
    pub draws_clip_path_geometry: bool,
    // The rect of the recording's space, outside any group recorded under a transform, that whatever consumes the
    // resource clips it to: the mask region or the pattern tile. Clipping the resource's groups to it bounds their
    // ink, filters included, without changing what they draw.
    pub consumer_clip_rect: FloatRect,
}

fn affine_of_matrix(matrix: libgfx_rust::FloatMatrix4x4) -> AffineTransform {
    matrix.extract_2d_affine()
}

// Both spaces record in user units scaled by the device pixel ratio. That scale cancels out of the linear part.
fn scale_affine_for_device_pixels(mut transform: AffineTransform, device_scale: f32) -> AffineTransform {
    transform.values[4] *= device_scale;
    transform.values[5] *= device_scale;
    transform
}

fn transformed_rect_clip(transform: AffineTransform, rect: FloatRect, clip: &ClipData) -> PendingInlineClip {
    if transform.b() == 0.0 && transform.c() == 0.0 {
        let mapped = transform.map_rect(rect);
        let mut corner_radii = clip.corner_radii;
        let scale_x = transform.a().abs();
        let scale_y = transform.d().abs();
        let mut has_corner_radii = false;
        for corner in [
            &mut corner_radii.top_left,
            &mut corner_radii.top_right,
            &mut corner_radii.bottom_right,
            &mut corner_radii.bottom_left,
        ] {
            corner.horizontal_radius = (corner.horizontal_radius as f32 * scale_x).round() as i32;
            corner.vertical_radius = (corner.vertical_radius as f32 * scale_y).round() as i32;
            has_corner_radii |= corner.horizontal_radius != 0 || corner.vertical_radius != 0;
        }
        if !has_corner_radii {
            return PendingInlineClip::intersecting_float_rect(mapped);
        }
        return PendingInlineClip::intersecting_rounded_rect(mapped, corner_radii);
    }
    PendingInlineClip::intersecting_path(
        &transformed_rect_path(transform, rect),
        libgfx_rust::WindingRule::Nonzero,
    )
}

fn transformed_rect_path(transform: AffineTransform, rect: FloatRect) -> Path {
    let corners = [
        FloatPoint { x: rect.x, y: rect.y },
        FloatPoint {
            x: rect.x + rect.width,
            y: rect.y,
        },
        FloatPoint {
            x: rect.x + rect.width,
            y: rect.y + rect.height,
        },
        FloatPoint {
            x: rect.x,
            y: rect.y + rect.height,
        },
    ]
    .map(|corner| transform.map_point(corner));
    let mut path = Path::new();
    path.move_to(corners[0]);
    for corner in &corners[1..] {
        path.line_to(*corner);
    }
    path.close();
    path
}

fn transformed_int_rect_clip(transform: AffineTransform, rect: libgfx_rust::IntRect) -> PendingInlineClip {
    let rect = rect.to_float();
    if transform.b() == 0.0 && transform.c() == 0.0 {
        return PendingInlineClip::intersecting_float_rect(transform.map_rect(rect));
    }
    PendingInlineClip::intersecting_path(
        &transformed_rect_path(transform, rect),
        libgfx_rust::WindingRule::Nonzero,
    )
}

impl<O: Observer> PaintRecorder<'_, O> {
    /// The masks the visual context update gave `paintable` that are in `set`, each with the effect node that
    /// composites its content, outermost first.
    fn mask_effects_of(&self, paintable: NodeSlotId, set: MaskLayerSet) -> SmallVec<[(EffectNodeIndex, MaskData); 3]> {
        let Some(tree) = self.paint_state.visual_context_tree.as_deref() else {
            return SmallVec::new();
        };
        self.source
            .with_paintable_visual_context_node_handles(paintable, |handles| {
                handles
                    .effects
                    .iter()
                    .filter_map(|effect| match &tree.effect_nodes[effect.0 as usize].data {
                        EffectNodeData::Mask(mask)
                            if set == MaskLayerSet::CssAndSvg || mask.origin != MaskLayerOrigin::CssMaskLayers =>
                        {
                            Some((*effect, *mask))
                        }
                        _ => None,
                    })
                    .collect()
            })
    }

    /// Declares the content of the masks of `paintable` that are in `set`. Returns whether an SVG mask or clip path
    /// that covers no area leaves nothing of an SVG box, whose masks then declare no content.
    pub(crate) fn declare_mask_contents(&mut self, paintable: NodeSlotId, set: MaskLayerSet) -> bool {
        let masks = self.mask_effects_of(paintable, set);
        if set == MaskLayerSet::SvgOnly && masks.iter().any(|(_, mask)| mask.rect.is_empty()) {
            return true;
        }
        for (effect, mask) in masks {
            let group = self.recorder.begin_mask_content();
            match mask.origin {
                MaskLayerOrigin::CssMaskLayers => {
                    self.trace_paint(Operation::Named(Some(paintable), "css-mask"), |this| {
                        this.paint_css_mask_layers(paintable);
                    });
                }
                MaskLayerOrigin::SvgMask | MaskLayerOrigin::SvgClip => {
                    self.record_referenced_svg_mask_or_clip_content(
                        paintable,
                        mask.origin,
                        AffineTransform::identity(),
                        mask.rect.to_float(),
                    );
                }
            }
            self.recorder.finish_mask_content(group, effect, mask.rect);
        }
        false
    }

    // The referenced mask or clip path is laid out as a resource subtree below the element
    // referencing it, so a change inside it reaches the element as descendant damage.
    pub(crate) fn paints_svg_mask_or_clip_resource_subtree(&self, paintable: NodeSlotId) -> bool {
        self.first_child_paintable_of_kind(paintable, NodeKind::SVGMaskBox)
            .is_some()
            || self
                .first_child_paintable_of_kind(paintable, NodeKind::SVGClipBox)
                .is_some()
    }

    fn first_child_paintable_of_kind(&self, paintable: NodeSlotId, kind: NodeKind) -> Option<NodeSlotId> {
        crate::painting::svg_masking::first_child_paintable_of_kind(self.source, paintable, kind)
    }

    fn record_referenced_svg_mask_or_clip_content(
        &mut self,
        target: NodeSlotId,
        origin: MaskLayerOrigin,
        target_to_enclosing_space: AffineTransform,
        consumer_clip_rect: FloatRect,
    ) {
        let (resource_kind, draws_clip_path_geometry, producer) = match origin {
            MaskLayerOrigin::SvgMask => (NodeKind::SVGMaskBox, false, "svg-mask"),
            MaskLayerOrigin::SvgClip => (NodeKind::SVGClipBox, true, "svg-clip"),
            MaskLayerOrigin::CssMaskLayers => unreachable!("CSS mask layers are painted, not walked"),
        };
        let Some(resource_box) = self.first_child_paintable_of_kind(target, resource_kind) else {
            return;
        };
        self.record_svg_resource_box_content(
            target,
            resource_box,
            draws_clip_path_geometry,
            producer,
            target_to_enclosing_space,
            consumer_clip_rect,
        );
    }

    /// Records the content of `mask_box`, the box of the SVG mask that a mask layer of `target`, a CSS box, names, as
    /// the image of that layer: clipped to its masking area.
    pub(crate) fn record_css_mask_layer_svg_mask(&mut self, target: NodeSlotId, mask_box: NodeSlotId) {
        let Some(area) = crate::painting::svg_masking::css_box_mask_area(self.source, target, mask_box) else {
            return;
        };
        if area.is_empty() {
            return;
        }
        let area = area.in_space(self.space_inside(target));
        let device_area = self.converter.enclosing_device_rect(area).to_float();
        self.record_with_inline_clips(&[PendingInlineClip::intersecting_float_rect(device_area)], |this| {
            this.record_svg_resource_box_content(
                target,
                mask_box,
                false,
                "svg-mask-layer",
                AffineTransform::identity(),
                device_area,
            );
        });
    }

    fn record_svg_resource_box_content(
        &mut self,
        target: NodeSlotId,
        resource_box: NodeSlotId,
        draws_clip_path_geometry: bool,
        producer: &'static str,
        target_to_enclosing_space: AffineTransform,
        consumer_clip_rect: FloatRect,
    ) {
        let content_units_object_bbox =
            crate::painting::paintable_geometry::committed_svg_resource_content_units_are_object_bounding_box(
                self.source,
                resource_box,
            );
        let mut content_units_transform_in_recorded_space = if content_units_object_bbox {
            crate::painting::svg_masking::object_bounding_box_content_units_transform(self.source, resource_box)
        } else {
            AffineTransform::identity()
        };
        let device_scale = self.inputs.device_pixels_per_css_pixel as f32;
        content_units_transform_in_recorded_space =
            scale_affine_for_device_pixels(content_units_transform_in_recorded_space, device_scale);
        let mut target_to_enclosing_space = target_to_enclosing_space;
        if crate::painting::style_queries::is_clipped_as_css_box(self.source, target) {
            // A CSS box records in its space, where its border box can lie anywhere.
            let origin = self.border_box_rect(target).location();
            target_to_enclosing_space = multiply_affine(
                target_to_enclosing_space,
                AffineTransform {
                    values: [
                        1.0,
                        0.0,
                        0.0,
                        1.0,
                        origin.x.to_float() * device_scale,
                        origin.y.to_float() * device_scale,
                    ],
                },
            );
        }
        let root_transform = multiply_affine(target_to_enclosing_space, content_units_transform_in_recorded_space);
        // A mask's output is coverage rather than color anyone sees, and a luminance mask's lightness is its alpha,
        // so force-dark stays out of it. Patterns keep it: they render as page content.
        let suspended_force_dark = self.recorder.suspend_force_dark();
        self.trace_paint(Operation::Named(Some(target), producer), |this| {
            this.walk_svg_resource(
                resource_box,
                root_transform,
                true,
                draws_clip_path_geometry,
                consumer_clip_rect,
                HostOfSvgResource::Unzoomed,
            );
        });
        self.recorder.restore_force_dark(suspended_force_dark);
    }

    fn paint_css_mask_layers(&mut self, paintable: NodeSlotId) {
        use crate::painting::record::paint::background::{BackgroundBox, paint_background_slice};
        use crate::painting::record::paint::background_resolution::{BackgroundPaintInputs, resolve_mask_layers};
        use crate::painting::visual_context::BackgroundPart;

        let layout_arena = self.source;
        let style = layout_arena
            .node_style_if_live(paintable)
            .expect("the mask recording target holds a live layout node");
        let is_root_element = crate::painting::style_queries::node_is_root_element(layout_arena, paintable);
        let space = self.space_inside(paintable);
        // A mask's output is coverage rather than color anyone sees, and a luminance mask's lightness is its alpha,
        // so force-dark stays out of it.
        let suspended_force_dark = self.recorder.suspend_force_dark();
        let mut paint = |part, area: BackgroundBox, slice| {
            // FIXME: Respect `image-rendering` here.
            let inputs = BackgroundPaintInputs {
                part,
                resolved: resolve_mask_layers(self, paintable, style, area.rect),
                color_animation_effect: None,
                // https://drafts.csswg.org/css-backgrounds-3/#corner-clipping
                // Although border images are not affected by border-radius, other effects that clip painting or event
                // handling to the border, padding, or content edge must clip to their respective curves.
                border_radii: area.radii,
                image_rendering: crate::css::css_enums::image_rendering::AUTO,
                is_root_element,
                visible_device_rect: None,
                style_on_line: None,
            };
            paint_background_slice(self, paintable, inputs, slice);
        };
        let mut painted_piece = false;
        if crate::painting::node_painting::is_fragmented_inline(layout_arena, paintable) {
            let mut paint_piece = |part, area, slice| {
                painted_piece = true;
                paint(part, area, slice);
            };
            crate::painting::record::paint::inline_box::for_each_background_piece(
                layout_arena,
                paintable,
                space,
                &mut paint_piece,
            );
            crate::painting::client_rects::for_each_interrupting_block_rect(layout_arena, paintable, |rect| {
                paint_piece(BackgroundPart::Box, BackgroundBox::square(rect.in_space(space)), None);
            });
        }
        if !painted_piece {
            let area = BackgroundBox {
                rect: crate::painting::paintable_geometry::page_border_box_rect(layout_arena, paintable)
                    .in_space(space),
                radii: border_radii_data(style, layout_arena, paintable),
            };
            paint(BackgroundPart::Box, area, None);
        }
        if crate::painting::style_queries::mask_border_has_image(style.mask()) {
            self.paint_mask_border(paintable, style);
        }
        self.recorder.restore_force_dark(suspended_force_dark);
    }

    // https://drafts.csswg.org/css-masking-1/#masking-with-the-mask-border-image
    fn paint_mask_border(
        &mut self,
        paintable: NodeSlotId,
        style: crate::css::computed_value_views::ComputedValuesView<'_>,
    ) {
        use crate::painting::record::paint::{border, border_image};
        // INTEROP: The spec masks the element by the mask layers and the mask border image one after the other, but
        //          engines that support a mask border paint it into the same mask as the mask layers, so content that
        //          either of them covers stays visible.
        // INTEROP: The spec has a mask border image that can't be displayed not mask the element, but engines that
        //          support a mask border mask the element by it as by an image that paints nothing, which also keeps
        //          an element whose mask border image is still loading from flashing unmasked.
        // INTEROP: The spec leaves the content under the middle part of a mask border image whose slice has no fill
        //          unmasked, but engines that support a mask border paint nothing there, like for a border image, so
        //          it masks that content out.
        // FIXME: Respect mask-border-mode: luminance.
        let border_widths = border::present_css_border_widths(
            style,
            crate::painting::paintable_geometry::committed_border(self.source, paintable),
            border::ALL_PIECE_EDGES,
        );
        let border_box_rect = self.border_box_rect(paintable);
        border_image::paint_nine_piece_image(
            self,
            paintable,
            style,
            border_image::mask_border_values(style),
            border_widths,
            border::ALL_PIECE_EDGES,
            border_box_rect,
        );
    }

    // https://svgwg.org/svg2-draft/painting.html#RenderingMarkers
    pub(crate) fn paint_svg_markers(&mut self, shape: NodeSlotId, placements: &[SvgMarkerPlacement]) {
        // NB: The markers of a shape inside a resource are recorded in the space of that resource.
        let host = self
            .svg_resource_walk
            .map_or(HostOfSvgResource::MarkedShape(shape), |walk| walk.host);
        let device_scale = self.inputs.device_pixels_per_css_pixel as f32;
        for placement in placements {
            let marker = placement.marker;

            // https://drafts.csswg.org/css-transforms-1/#transform-function-lists
            // NB: With markerUnits="strokeWidth", a zero stroke-width makes the placement transform non-invertible.
            if crate::painting::paintable_geometry::svg_marker_viewport(self.source, marker).is_empty()
                || placement.viewport_to_host.determinant() == 0.0
            {
                continue;
            }

            let mut viewport_to_recorded_space =
                scale_affine_for_device_pixels(placement.viewport_to_host, device_scale);
            if let Some(enclosing) = self.recorder.ambient_inline_transform() {
                viewport_to_recorded_space = multiply_affine(enclosing, viewport_to_recorded_space);
            }

            let consumer_clip = self
                .svg_resource_walk
                .map_or_else(crate::painting::display_list::placement::extent_limit_rect, |walk| {
                    walk.consumer_clip_rect
                });

            // The placement supplies the root transform. Paint the marker as ordinary SVG content.
            self.walk_svg_resource(marker, viewport_to_recorded_space, false, false, consumer_clip, host);
        }
    }

    pub(crate) fn walk_svg_resource(
        &mut self,
        root: NodeSlotId,
        root_transform: AffineTransform,
        include_root_element_transform: bool,
        draws_clip_path_geometry: bool,
        consumer_clip_rect: FloatRect,
        host: HostOfSvgResource,
    ) {
        let walk = SvgResourceWalk {
            host,
            enclosing_context: self.recorder.accumulated_visual_context(),
            draws_clip_path_geometry,
            consumer_clip_rect,
        };
        let enclosing_walk = self.svg_resource_walk.replace(walk);
        // The edges of the root box of an SVG image are rounded to whole pixels of its raster, which the root transform
        // fits the rest of the image to.
        let box_transform = if self.source.node_kind_if_live(root) == Some(NodeKind::SVGSVGBox) {
            AffineTransform::identity()
        } else {
            root_transform
        };
        let enclosing_transform = self.recorder.set_ambient_inline_transform(Some(box_transform));
        self.record_box_phase_inside_resource(root, PaintPhase::Background);
        self.record_box_phase_inside_resource(root, PaintPhase::Border);
        self.recorder.set_ambient_inline_transform(Some(root_transform));
        self.paint_svg_box_inside_resource(root, root_transform, include_root_element_transform);
        self.recorder.set_ambient_inline_transform(enclosing_transform);
        self.svg_resource_walk = enclosing_walk;
        self.recorder.set_accumulated_visual_context(walk.enclosing_context);
    }

    /// Records the document of an SVG image, whose viewport is `viewport`, as the content of an SVG resource is
    /// recorded: under no visual context, with the transforms, clips and effects of its boxes in the records.
    pub(crate) fn record_svg_image_document(&mut self, viewport: NodeSlotId) {
        let css_size = self.inputs.css_viewport_rect.size();
        let device_scale = self.inputs.device_pixels_per_css_pixel as f32;
        let transform = super::vector_images::viewport_to_raster_transform(css_size, device_scale);
        let consumer_clip_rect = transform.map_rect(FloatRect::new(
            0.0,
            0.0,
            css_size.width.to_float() * device_scale,
            css_size.height.to_float() * device_scale,
        ));
        let walk = SvgResourceWalk {
            host: HostOfSvgResource::RecordedSpace,
            enclosing_context: self.recorder.accumulated_visual_context(),
            draws_clip_path_geometry: false,
            consumer_clip_rect,
        };
        // The viewport paints the background its root propagates to it.
        let enclosing_walk = self.svg_resource_walk.replace(walk);
        let enclosing_transform = self
            .recorder
            .set_ambient_inline_transform(Some(AffineTransform::identity()));
        self.record_box_phase_inside_resource(viewport, PaintPhase::Background);
        self.recorder.set_ambient_inline_transform(enclosing_transform);
        self.svg_resource_walk = enclosing_walk;
        self.recorder.set_accumulated_visual_context(walk.enclosing_context);
        let mut child = crate::painting::paint_order::first_paint_child(self.source, viewport);
        while let Some(current) = child {
            child = crate::painting::paint_order::next_paint_sibling(self.source, current);
            self.walk_svg_resource(
                current,
                transform,
                true,
                false,
                consumer_clip_rect,
                HostOfSvgResource::RecordedSpace,
            );
        }
    }

    fn paint_svg_box_inside_resource(
        &mut self,
        svg_box: NodeSlotId,
        parent_to_enclosing_space: AffineTransform,
        include_element_transform: bool,
    ) {
        self.trace_scope(Operation::Named(Some(svg_box), "svg"), Action::Record, |this| {
            this.paint_svg_box_inside_resource_impl(svg_box, parent_to_enclosing_space, include_element_transform);
        });
    }

    fn paint_svg_box_inside_resource_impl(
        &mut self,
        svg_box: NodeSlotId,
        parent_to_enclosing_space: AffineTransform,
        include_element_transform: bool,
    ) {
        let walk = self
            .svg_resource_walk
            .as_mut()
            .expect("resource content paints inside a resource walk");
        let (facts, svg_filter_bounds) = BoxFacts::gather_for_resource_content(
            self.source,
            svg_box,
            self.inputs.device_pixels_per_css_pixel,
            self.recorder.force_dark_settings().is_some(),
        );
        if facts.is_hidden_by_empty_svg_mask_or_clip() {
            return;
        }
        let is_resource_root = self
            .source
            .node_kind_if_live(svg_box)
            .is_some_and(crate::layout::node_facts::kind_is_svg_resource_box);
        if is_resource_root && let Some(clip) = facts.overflow_clip {
            // NB: The walk bounds effect groups in the recording's space, outside any enclosing filter groups.
            //     The transformed clip below still clips descendants to the exact shape of the viewport.
            let transform = self
                .recorder
                .accumulated_inline_transform()
                .expect("the resource walk installed its root transform");
            walk.consumer_clip_rect = transform.map_rect(clip.rect);
        }
        let walk = *walk;
        self.recorder.set_accumulated_visual_context(walk.enclosing_context);

        let mut to_enclosing_space = parent_to_enclosing_space;
        if include_element_transform && let Some(transform) = facts.transform {
            to_enclosing_space = multiply_affine(
                to_enclosing_space,
                affine_of_matrix(transform.matrix_including_origin()),
            );
        }

        let clip_path_depth = self.recorder.ambient_inline_clip_depth();
        // FIXME: Support clip-path on markers. Use the content bounds and viewBox transform for basic shapes,
        //        and build and lay out the referenced <clipPath> for url(...).
        if let Some((path, _, winding_rule)) = &facts.clip_path
            && !is_resource_root
        {
            self.recorder
                .push_ambient_inline_clips(&[PendingInlineClip::intersecting_path(
                    &path.copy_transformed(to_enclosing_space.values),
                    *winding_rule,
                )]);
        }
        let effects_group = facts.effects_data().map(|effects| {
            // A filter's lengths are in the box's own coordinate system, so its group runs under the box's transform.
            if effects.filter.is_some() && !to_enclosing_space.is_identity() {
                let group = self.recorder.begin_isolated_group_under_transform(to_enclosing_space);
                to_enclosing_space = AffineTransform::identity();
                return (group, effects);
            }
            (self.recorder.begin_isolated_group(), effects)
        });
        let consumer_clip_rect = self
            .recorder
            .enclosing_group_transform()
            .and_then(AffineTransform::inverse)
            .map_or(walk.consumer_clip_rect, |to_group_space| {
                to_group_space.map_rect(walk.consumer_clip_rect)
            });

        // NB: The clipping path that clips a <clipPath> applies to the element the <clipPath> clips, in its user space,
        //     not in the space objectBoundingBox content units give the <clipPath>'s content.
        let mut masks_to_enclosing_space = to_enclosing_space;
        if self.source.node_kind_if_live(svg_box) == Some(NodeKind::SVGClipBox)
            && crate::painting::paintable_geometry::committed_svg_resource_content_units_are_object_bounding_box(
                self.source,
                svg_box,
            )
        {
            let content_units_transform =
                crate::painting::svg_masking::object_bounding_box_content_units_transform(self.source, svg_box);
            let device_scale = self.inputs.device_pixels_per_css_pixel as f32;
            if let Some(inverse) = scale_affine_for_device_pixels(content_units_transform, device_scale).inverse() {
                masks_to_enclosing_space = multiply_affine(masks_to_enclosing_space, inverse);
            }
        }
        let mut mask_groups: Vec<(OpenRecorderGroup, MaskData, usize)> = Vec::new();
        for mask in facts
            .mask_layers
            .iter()
            .filter(|layer| layer.origin != MaskLayerOrigin::CssMaskLayers)
        {
            let clip_depth = self.recorder.ambient_inline_clip_depth();
            self.recorder
                .push_ambient_inline_clips(&[transformed_int_rect_clip(masks_to_enclosing_space, mask.rect)]);
            mask_groups.push((self.recorder.begin_isolated_group(), *mask, clip_depth));
        }

        let enclosing_transform = self.recorder.set_ambient_inline_transform(Some(to_enclosing_space));
        self.paint_svg_box_own_content_inside_resource(svg_box, svg_filter_bounds);

        let clip_depth = self.recorder.ambient_inline_clip_depth();
        if facts.may_have_clip
            && let Some(clip) = facts.overflow_clip
        {
            self.recorder
                .push_ambient_inline_clips(&[transformed_rect_clip(to_enclosing_space, clip.rect, &clip)]);
        }
        let mut descendants_to_enclosing_space = to_enclosing_space;
        if let Some(svg_viewport_transform) = svg_viewport_transform_of(self.source, svg_box) {
            let viewport_transform_data = compute_svg_viewport_transform_data(
                self.source,
                svg_box,
                self.space_inside(svg_box),
                svg_viewport_transform,
                self.inputs.device_pixels_per_css_pixel,
            );
            descendants_to_enclosing_space = multiply_affine(
                descendants_to_enclosing_space,
                affine_of_matrix(viewport_transform_data.matrix),
            );
        }
        self.recorder
            .set_ambient_inline_transform(Some(descendants_to_enclosing_space));
        let mut child = crate::painting::paint_order::first_paint_child(self.source, svg_box);
        let mut next_text_part = if matches!(
            self.source.node_kind_if_live(svg_box),
            Some(NodeKind::SVGTextBox | NodeKind::SVGTextPathBox)
        ) {
            crate::painting::record::paint::svg::text_parts_before_children(self, svg_box)
        } else {
            None
        };
        while let Some(current) = child {
            child = crate::painting::paint_order::next_paint_sibling(self.source, current);
            self.paint_svg_box_inside_resource(current, descendants_to_enclosing_space, true);
            if let Some(next_text_part) = &mut next_text_part {
                self.recorder.set_ambient_inline_transform(Some(to_enclosing_space));
                crate::painting::record::paint::svg::paint_text_after_child(self, svg_box, current, next_text_part);
                self.recorder
                    .set_ambient_inline_transform(Some(descendants_to_enclosing_space));
            }
        }
        if let Some(next_text_part) = next_text_part {
            self.recorder.set_ambient_inline_transform(Some(to_enclosing_space));
            crate::painting::record::paint::svg::paint_text_after_children(self, svg_box, next_text_part);
        }
        self.recorder.truncate_ambient_inline_clips(clip_depth);
        self.recorder.set_ambient_inline_transform(enclosing_transform);

        for (mut group, mask, clip_depth) in mask_groups.into_iter().rev() {
            self.recorder.begin_group_mask(&mut group);
            self.record_referenced_svg_mask_or_clip_content(
                svg_box,
                mask.origin,
                masks_to_enclosing_space,
                walk.consumer_clip_rect,
            );
            self.recorder.finish_group_with_effects(
                group,
                IsolatedGroupEffects {
                    clip_rect: consumer_clip_rect,
                    opacity: 1.0,
                    filter: None,
                    compositing_and_blending_operator: CompositingAndBlendingOperator::Normal,
                    mask_kind: mask.kind,
                },
            );
            self.recorder.truncate_ambient_inline_clips(clip_depth);
        }
        if let Some((group, effects)) = effects_group {
            self.recorder.finish_group_with_effects(
                group,
                IsolatedGroupEffects {
                    clip_rect: consumer_clip_rect,
                    opacity: effects.opacity,
                    filter: effects.filter,
                    compositing_and_blending_operator: effects.blend_mode,
                    mask_kind: MaskKind::Alpha,
                },
            );
        }
        self.recorder.truncate_ambient_inline_clips(clip_path_depth);
    }

    fn paint_svg_box_own_content_inside_resource(
        &mut self,
        svg_box: NodeSlotId,
        svg_filter_bounds: Option<crate::layout::used_values::FfiCssPixelRect>,
    ) {
        // For elements with SVG filters, emit a transparent FillRect to trigger filter application.
        // This ensures content-generating filters (feFlood, feImage) work even with empty source.
        if let Some(svg_filter_bounds) = svg_filter_bounds {
            let device_rect = self
                .converter
                .enclosing_device_rect(crate::css::css_pixels::CssPixelRect::from(svg_filter_bounds));
            self.recorder.fill_rect_transparent(device_rect);
        }
        self.trace_paint(Operation::Producer(svg_box, ProducerKind::DrawForeground), |this| {
            crate::painting::record::paint::paint(this, svg_box, PaintPhase::Foreground);
        });
    }
}
