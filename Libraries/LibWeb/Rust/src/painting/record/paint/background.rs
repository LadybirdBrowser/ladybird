/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::css::computed_value_views::ComputedValuesView;
use crate::painting::first_line::{LineStyles, first_line_background_box};
use crate::painting::paint_read::{GeometryRead, PaintRead};
use crate::painting::record::trace::{Observer, Operation};

use crate::css::css_enums;
use crate::css::css_pixels::{CssPixelRect, CssPixelSize, CssPixels};
use crate::layout::node_data::{NodeKind, NodeSlotId};
use crate::layout::node_facts;
use crate::painting::border_radii::BorderRadii;
use crate::painting::corner_shape::{CornerShapes, Insets, border_contour_path};
use crate::painting::display_list::builder::PendingInlineClip;
use crate::painting::display_list::commands::VISUAL_VIEWPORT_NODE_INDEX;
use crate::painting::display_list::commands::{Blend, Repeat};
use crate::painting::display_list::device_pixels::DevicePixelConverter;
use crate::painting::force_dark::ForceDarkRole;
use crate::painting::node_painting;
use crate::painting::paintable_data::FfiPixelBox;
use crate::painting::record::PaintRecorder;
use crate::painting::record::paint::background_resolution::{
    BackgroundPaintInputs, ResolvedBackgroundLayer, background_color_animation_effect,
    operator_erases_destination_outside_the_drawn_geometry, resolve_background_for_paint, resolve_background_layers,
};
use crate::painting::record::paint::gradient_resolution::{
    gradient_paint_value, record_gradient_fill, resolve_gradient_paint,
};
use crate::painting::record::paint::table_backgrounds;
use crate::painting::record::paint::text_decoration;
use crate::painting::space::{PageRect, Space};
use crate::painting::visual_context::SpatialData;
use crate::painting::visual_context::{AttachedBackgroundContext, BackgroundPart, ClipPathData};
use libgfx_rust::{
    AffineTransform, CompositingAndBlendingOperator, FloatRect, FloatSize, IntRect, IntSize, MaskKind, ScalingMode,
    WindingRule,
};

const MAX_DIRECT_GRADIENT_TILES: f64 = 1000.0;

#[derive(Clone, Copy, Debug)]
pub(crate) struct BackgroundBox {
    pub rect: CssPixelRect,
    pub radii: BorderRadii,
}

impl BackgroundBox {
    pub(crate) fn square(rect: CssPixelRect) -> Self {
        Self {
            rect,
            radii: BorderRadii::default(),
        }
    }

    fn shrink(&mut self, top: CssPixels, right: CssPixels, bottom: CssPixels, left: CssPixels) {
        self.rect.shrink(top, right, bottom, left);
        self.radii.shrink(top, right, bottom, left);
    }
}

fn path_clip(path: libgfx_rust::path::Path, fill_rule: WindingRule) -> ClipPathData {
    ClipPathData {
        bounding_rect: libgfx_rust::enclosing_int_rect(FloatRect::from_array(path.bounding_box())),
        path: std::sync::Arc::new(path),
        fill_rule,
    }
}

/// The outline of each background box of `paintable` that is not a rounded rect, in `space`, which `border_box` is in.
pub(super) fn background_contour<Arena: PaintRead>(
    source: &Arena,
    paintable: NodeSlotId,
    space: Space,
    converter: DevicePixelConverter,
    border_box: BackgroundBox,
    is_root_element: bool,
) -> impl Fn(CssPixelRect) -> Option<ClipPathData> + use<Arena> {
    // https://drafts.csswg.org/css-borders-4/#corner-shape-rendering
    // Shaped corners clip each background box to the border contour path inset to that box.
    let border_box_device_rect = converter.rounded_device_rect(border_box.rect).to_float();
    let border_box_corner_radii = border_box.radii.as_corners(&converter);
    let corner_shapes = source
        .node_style_if_live(paintable)
        .map(CornerShapes::of)
        .filter(|shapes| !is_root_element && shapes.needs_contour(border_box_corner_radii));
    // https://drafts.csswg.org/css-borders-4/#border-shape-radius-interaction
    // The inner border shape clips the background, and the border radii are ignored.
    let border_shape_clip = (!is_root_element)
        .then(|| crate::painting::border_shape::BorderShape::for_paintable(source, paintable, space, &converter))
        .flatten()
        .map(|border_shape| {
            let (path, fill_rule) = border_shape.into_background_clip_path();
            path_clip(path, fill_rule)
        });
    move |css_rect: CssPixelRect| {
        if let Some(clip) = &border_shape_clip {
            return Some(clip.clone());
        }
        corner_shapes.map(|shapes| {
            let rect = converter.rounded_device_rect(css_rect).to_float();
            let insets = Insets {
                top: f64::from(rect.y - border_box_device_rect.y),
                right: f64::from((border_box_device_rect.x + border_box_device_rect.width) - (rect.x + rect.width)),
                bottom: f64::from((border_box_device_rect.y + border_box_device_rect.height) - (rect.y + rect.height)),
                left: f64::from(rect.x - border_box_device_rect.x),
            };
            let contour = border_contour_path(border_box_device_rect, border_box_corner_radii, shapes, insets);
            path_clip(contour, WindingRule::Nonzero)
        })
    }
}

/// The part of a border-box background covered by opaque borders, in device pixels.
pub(super) fn opaque_border_insets(
    style: Option<ComputedValuesView<'_>>,
    converter: DevicePixelConverter,
) -> (i32, i32, i32, i32) {
    let Some(style) = style else {
        return (0, 0, 0, 0);
    };
    if [
        style.border_top_color(),
        style.border_right_color(),
        style.border_bottom_color(),
        style.border_left_color(),
    ]
    .into_iter()
    .all(|color| libgfx_rust::Color(color).alpha() == 255)
    {
        (
            converter.rounded_device_pixels(style.border_top_width()),
            converter.rounded_device_pixels(style.border_right_width()),
            converter.rounded_device_pixels(style.border_bottom_width()),
            converter.rounded_device_pixels(style.border_left_width()),
        )
    } else {
        (0, 0, 0, 0)
    }
}

pub(crate) fn paint_background<O: Observer>(recorder: &mut PaintRecorder<'_, O>, paintable: NodeSlotId) {
    if table_backgrounds::paints_background_in_cells(recorder.display(paintable)) {
        table_backgrounds::paint_table_part_background(recorder, paintable);
        return;
    }
    let Some(inputs) = resolve_background_for_paint(recorder, paintable) else {
        return;
    };
    paint_resolved_background(recorder, paintable, &inputs);
}

/// Paints the background of the `::first-line` that the first formatted line of `block` is in.
pub(crate) fn paint_first_line_background<O: Observer>(recorder: &mut PaintRecorder<'_, O>, block: NodeSlotId) {
    let source = recorder.source;
    let space = recorder.space_inside(block);
    let Some((rect, style)) = first_line_background_box(source, block, space) else {
        return;
    };
    if style.visibility() != crate::css::css_enums::visibility::VISIBLE || style.effects().opacity == 0.0 {
        return;
    }
    paint_background_within(
        recorder,
        block,
        style,
        BackgroundPart::FirstLine,
        BackgroundBox::square(rect),
        // NB: A ::first-line has no borders or padding.
        Some((FfiPixelBox::default(), FfiPixelBox::default())),
        None,
    );
}

pub(super) fn paint_background_within<O: Observer>(
    recorder: &mut PaintRecorder<'_, O>,
    paintable: NodeSlotId,
    style: ComputedValuesView<'_>,
    part: BackgroundPart,
    area: BackgroundBox,
    edges: Option<(FfiPixelBox, FfiPixelBox)>,
    slice: Option<BackgroundBox>,
) {
    // FIXME: Position the layers of a ::first-line with a fixed background-attachment against the viewport, where the
    //        background of the box has no such layer.
    // FIXME: Load the images that only a ::first-line names. The box keeps those of its own background under the same
    //        layers, so without an owner such images are left out instead of painting as those.
    let (layer_image_facts_owner, color_animation_effect) = match part {
        BackgroundPart::FirstLine => (NodeSlotId::INVALID, None),
        _ => (paintable, background_color_animation_effect(recorder, paintable)),
    };
    let resolved = resolve_background_layers(
        recorder,
        paintable,
        style,
        layer_image_facts_owner,
        libgfx_rust::Color(style.background_color()),
        style.background().background_color_clip,
        area.rect,
        area.radii,
        edges,
    );
    let inputs = BackgroundPaintInputs {
        resolved,
        color_animation_effect,
        part,
        border_radii: area.radii,
        image_rendering: style.image_rendering(),
        is_root_element: false,
        visible_device_rect: None,
        style_on_line: Some(style),
    };
    paint_background_slice(recorder, paintable, inputs, slice);
}

pub(crate) fn paint_background_slice<O: Observer>(
    recorder: &mut PaintRecorder<'_, O>,
    paintable: NodeSlotId,
    mut inputs: BackgroundPaintInputs<'_>,
    slice: Option<BackgroundBox>,
) {
    if let Some(slice) = slice {
        let rect = recorder.converter.rounded_device_rect(slice.rect);
        inputs.visible_device_rect = Some(rect);
        let clip =
            PendingInlineClip::intersecting_rounded_rect(rect.to_float(), slice.radii.as_corners(&recorder.converter));
        recorder.record_with_inline_clips(&[clip], |recorder| {
            paint_resolved_background(recorder, paintable, &inputs);
        });
    } else {
        paint_resolved_background(recorder, paintable, &inputs);
    }
}

pub(crate) fn paint_resolved_background<O: Observer>(
    recorder: &mut PaintRecorder<'_, O>,
    paintable: NodeSlotId,
    inputs: &BackgroundPaintInputs<'_>,
) {
    // https://www.w3.org/TR/css-backgrounds-3/#backgrounds
    let converter = recorder.converter;
    let resolved = &inputs.resolved;
    let color = resolved.color;
    let background_rect = resolved.background_rect;
    let color_box = resolved.color_box;
    let layers = &resolved.layers;
    // https://drafts.fxtf.org/compositing/#background-blend-mode
    // Background layers must not blend with the content that is behind the element, instead they
    // must act as if they are rendered into an isolated group.
    let some_layer_blends = layers
        .iter()
        .any(|layer| layer.compositing_and_blending_operator != CompositingAndBlendingOperator::Normal);
    // https://drafts.csswg.org/css-backgrounds-4/#valdef-background-clip-text
    // INTEROP: The root background ignores background-clip, but Chromium still clips
    //          mask images on the root element to the text for -webkit-mask-clip: text.
    let clips_to_text = resolved.clips_any_part_to_text()
        && (!inputs.is_root_element || layers.iter().any(|layer| layer.mask_composite.is_some()));
    let text_clip_fragments = if clips_to_text {
        text_clip_fragments(recorder, paintable)
    } else {
        Vec::new()
    };
    // With no text, nothing clipped to it shows: Paint just the layers clipped to some other box, without a mask.
    let omit_text_clipped = clips_to_text && text_clip_fragments.is_empty();
    let clips_to_text = clips_to_text && !omit_text_clipped;
    // One mask covers the whole stack when every part of it is clipped to the text. Otherwise, each part clipped to the
    // text is masked on its own, and the parts clipped to some other box paint unmasked between them.
    let masks_whole_stack = clips_to_text && resolved.clips_every_part_to_text();
    let text_mask_per_part = (clips_to_text && !masks_whole_stack).then_some(text_clip_fragments.as_slice());
    if !masks_whole_stack {
        // A lone image can blend against the opaque background color in its own shader when the color covers it.
        let backdrop = (some_layer_blends
            && layers.len() == 1
            && color.alpha() == 255
            && color_box.rect == background_rect
            && !omit_text_clipped
            && text_mask_per_part.is_none())
        .then_some(color);
        if !some_layer_blends || backdrop.is_some() {
            paint_background_layers(
                recorder,
                paintable,
                inputs,
                backdrop,
                omit_text_clipped,
                text_mask_per_part,
            );
            return;
        }
    }

    // https://drafts.fxtf.org/compositing/#background-blend-mode
    // Blending layers render into an isolated group, and background-clip: text masks the whole
    // stack by its glyphs, so the layers are recorded as one group command that plays them inside
    // its own saveLayer, masked by the glyph runs recorded after them.
    let group_device_rect = if masks_whole_stack {
        converter.rounded_device_rect(background_rect)
    } else {
        converter
            .rounded_device_rect(background_rect)
            .united(converter.enclosing_device_rect(color_box.rect))
    };
    let mut group = recorder.recorder.begin_isolated_group();
    recorder.trace_paint(Operation::Named(Some(paintable), "background-group"), |recorder| {
        paint_background_layers(recorder, paintable, inputs, None, omit_text_clipped, text_mask_per_part);
    });
    if masks_whole_stack {
        recorder.recorder.begin_group_mask(&mut group);
        recorder.trace_paint(Operation::Named(Some(paintable), "background-text-mask"), |recorder| {
            append_text_clip_paths(recorder, paintable, &text_clip_fragments);
        });
    }
    recorder.recorder.finish_isolated_group(
        group,
        group_device_rect.to_float(),
        CompositingAndBlendingOperator::Normal,
        MaskKind::Alpha,
    );
}

fn paint_background_layers<O: Observer>(
    recorder: &mut PaintRecorder<'_, O>,
    paintable: NodeSlotId,
    inputs: &BackgroundPaintInputs<'_>,
    isolated_backdrop_color: Option<libgfx_rust::Color>,
    // Leaves out the color and the layers clipped to the text, which the caller found none of.
    omit_text_clipped: bool,
    // The text that masks each part clipped to it, when only some parts are.
    text_mask_per_part: Option<&[(NodeSlotId, usize)]>,
) {
    let converter = recorder.converter;
    let resolved = &inputs.resolved;
    let is_root_element = inputs.is_root_element;
    let color = resolved.color;
    let background_rect = resolved.background_rect;
    let color_box = resolved.color_box;
    let layers = &resolved.layers;
    let is_first_line = matches!(inputs.part, BackgroundPart::FirstLine);

    let border_box = BackgroundBox {
        rect: background_rect,
        radii: inputs.border_radii,
    };
    let padding = resolved.padding;
    let border = resolved.border;

    let space = recorder.space_inside(paintable);
    let contour_clip = background_contour(
        recorder.source,
        paintable,
        space,
        converter,
        border_box,
        is_root_element,
    );
    let paint_color = |recorder: &mut PaintRecorder<'_, O>| {
        if is_root_element {
            recorder.recorder.fill_animated_background_color(
                converter.enclosing_device_rect(color_box.rect),
                color,
                libgfx_rust::CornerRadii::default(),
                inputs.color_animation_effect,
                ForceDarkRole::Background,
            );
        } else if let Some(clip) = contour_clip(color_box.rect) {
            recorder.recorder.record_with_inline_clips(
                &[PendingInlineClip::intersecting_path(&clip.path, clip.fill_rule)],
                |painter| {
                    painter.fill_animated_background_color(
                        converter.rounded_device_rect(color_box.rect),
                        color,
                        libgfx_rust::CornerRadii::default(),
                        inputs.color_animation_effect,
                        ForceDarkRole::Background,
                    );
                },
            );
        } else {
            recorder.recorder.fill_animated_background_color(
                converter.rounded_device_rect(color_box.rect),
                color,
                color_box.radii.as_corners(&converter),
                inputs.color_animation_effect,
                ForceDarkRole::Background,
            );
        }
    };
    if omit_text_clipped && resolved.color_clips_to_text {
        // The color is clipped to the text.
    } else if let Some(fragments) = text_mask_per_part.filter(|_| resolved.color_clips_to_text) {
        paint_masked_by_text(
            recorder,
            paintable,
            fragments,
            background_rect,
            CompositingAndBlendingOperator::Normal,
            paint_color,
        );
    } else {
        paint_color(recorder);
    }

    let mut painted_mask_layer = false;

    let source = recorder.source;
    let layer_clip_rect = |layer: &ResolvedBackgroundLayer<'_>| {
        // https://drafts.fxtf.org/css-masking-1/#the-mask-clip
        // NB: mask-clip determines the mask painting area of mask layer images that do not reference a mask element.
        //     A layer that names one paints as the mask element draws it, clipped to its masking area alone.
        if let Some(mask_box) = layer.svg_mask {
            let mut rect = border_box.rect;
            if let Some(mask_area) = crate::painting::svg_masking::css_box_mask_area(source, paintable, mask_box) {
                rect.unite(mask_area.in_space(space));
            }
            return rect;
        }
        let mut rect = background_box_for(layer.clip, border_box, padding, border).rect;
        if !layer.clip_follows_corners {
            let mut masked_rect = space.rect_on_page(rect);
            crate::painting::visual_context::node_values::include_mask_overflow(source, paintable, &mut masked_rect);
            rect = masked_rect.in_space(space);
        }
        rect
    };
    // https://drafts.fxtf.org/css-masking-1/#the-mask-composite
    // NB: The masking area of a mask element can reach past the painting area of the other layers, so a composite
    //     that erases what a layer leaves uncovered erases over the area of all of them.
    let all_layers_rect = layers
        .iter()
        .any(|layer| layer.svg_mask.is_some())
        .then(|| {
            layers.iter().map(layer_clip_rect).reduce(|mut all, rect| {
                all.unite(rect);
                all
            })
        })
        .flatten()
        .map(|rect| converter.rounded_device_rect(rect));

    // Background layers are ordered front-to-back, so we paint them in reverse.
    for layer in layers.iter().rev() {
        // NB: An empty text clip turns a mask image transparent. It still participates
        //     in compositing, e.g. intersecting with it clears the accumulated mask.
        let paint_image =
            layer.image.is_some() && !(omit_text_clipped && layer.clip == css_enums::background_box::TEXT);
        let clip_box = background_box_for(layer.clip, border_box, padding, border);
        let css_clip_rect = layer_clip_rect(layer);
        let clips_to_mask_clip = layer.svg_mask.is_none();
        let unshrunken_clip_rect = converter.rounded_device_rect(css_clip_rect);
        let mut clip_rect = unshrunken_clip_rect;
        if !is_root_element
            && !is_first_line
            && layer.mask_composite.is_none()
            && layer.clip == css_enums::background_box::BORDER_BOX
        {
            let style = inputs.style_on_line.or_else(|| source.node_style_if_live(paintable));
            let (top, right, bottom, left) = opaque_border_insets(style, converter);
            clip_rect = clip_rect.shrunken(top, right, bottom, left);
        }

        let mut compositing_and_blending_operator = layer.compositing_and_blending_operator;
        // https://drafts.fxtf.org/css-masking-1/#the-mask-composite
        // If there is no further mask layer, the compositing operator must be ignored.
        if let Some(mask_composite) = layer.mask_composite {
            if painted_mask_layer {
                compositing_and_blending_operator = mask_composite;
            }
            painted_mask_layer = true;
        }

        let text_mask = text_mask_per_part.filter(|_| paint_image && layer.clip == css_enums::background_box::TEXT);
        let blend = if text_mask.is_some() {
            // The masked group applies the layer's operator.
            Blend::NORMAL
        } else {
            Blend {
                compositing_and_blending_operator,
                isolated_backdrop_color: isolated_backdrop_color.unwrap_or(libgfx_rust::Color::TRANSPARENT),
            }
        };
        if (layer.attachment != css_enums::background_attachment::SCROLL || is_root_element)
            && paint_image
            && text_mask.is_none()
            && !recorder.recorder.is_recording_inside_group()
            && !recorder.is_recording_svg_resource_content()
            && let Some(attached) = recorder
                .source
                .with_paintable_visual_context_node_handles(paintable, |handles| {
                    handles.background_context(inputs.part, layer.attachment, layer.clip)
                })
        {
            paint_attached_image_layer(
                recorder,
                paintable,
                inputs,
                layer,
                attached,
                css_clip_rect,
                clip_rect,
                blend,
            );
            continue;
        }

        let mut layer_inline_clips = Vec::new();
        if !is_root_element {
            let unshrunken_clip_float_rect = unshrunken_clip_rect.to_float();
            if layer.clip_follows_corners && clips_to_mask_clip {
                let corner_radii = clip_box.radii.corners_unconditionally(&converter);
                if let Some(clip) = contour_clip(css_clip_rect) {
                    layer_inline_clips.push(PendingInlineClip::intersecting_path(&clip.path, clip.fill_rule));
                } else if corner_radii.has_any_radius() {
                    layer_inline_clips.push(PendingInlineClip::intersecting_rounded_rect(
                        unshrunken_clip_float_rect,
                        corner_radii,
                    ));
                }
            }
            layer_inline_clips.push(PendingInlineClip::intersecting_float_rect(unshrunken_clip_float_rect));
        }

        let layer_erases_uncovered_destination =
            operator_erases_destination_outside_the_drawn_geometry(compositing_and_blending_operator);
        if layer_erases_uncovered_destination || layer.mask_luminance || layer.svg_mask.is_some() {
            // https://drafts.fxtf.org/css-masking-1/#the-mask-composite
            // The composite must erase the accumulated mask outside the drawn geometry, but only
            // within the layer's clip: the layer plays as an isolated group composited with the
            // operator, and the command's own clip bounds the erase. The group takes the layer's
            // inline clips as its own, so a rounded clip bounds the erase to the box's curve.
            // NB: Where the layers of a mask element reach past this layer's clip, the erase covers them all, and the
            //     layer's inline clips bound its content alone.
            let all_layers_clip = all_layers_rect
                .filter(|_| layer_erases_uncovered_destination)
                .map(|rect| [PendingInlineClip::intersecting_float_rect(rect.to_float())]);
            let (group_clips, content_clips, group_rect) = match &all_layers_clip {
                Some(clip) => (
                    &clip[..],
                    &layer_inline_clips[..],
                    all_layers_rect.unwrap_or(unshrunken_clip_rect),
                ),
                None => (&layer_inline_clips[..], &[][..], unshrunken_clip_rect),
            };
            recorder.record_with_inline_clips(group_clips, |recorder| {
                let mut group = recorder.recorder.begin_isolated_group();
                // https://drafts.fxtf.org/css-masking-1/#the-mask-mode
                // luminance: The luminance values of the mask layer image should be used as the mask values.
                // NB: The layer then masks an opaque fill of its clip, which leaves the luminance of the layer as the
                //     alpha of the group.
                if layer.mask_luminance {
                    recorder.recorder.fill_rect(
                        unshrunken_clip_rect,
                        libgfx_rust::Color::from_rgb(0, 0, 0),
                        ForceDarkRole::Background,
                    );
                    recorder.recorder.begin_group_mask(&mut group);
                    // NB: A layer image that draws nothing still masks the fill away.
                    recorder.recorder.fill_rect_transparent(unshrunken_clip_rect);
                }
                recorder.record_with_inline_clips(content_clips, |recorder| {
                    let paint_mask_layer = |recorder: &mut PaintRecorder<'_, O>| {
                        if paint_image {
                            paint_image_layer(
                                recorder,
                                paintable,
                                layer,
                                layer.background_positioning_area,
                                inputs,
                                css_clip_rect,
                                clip_rect,
                                Blend::NORMAL,
                                inputs.visible_device_rect,
                            );
                        } else if let Some(mask_box) = layer.svg_mask {
                            recorder.record_css_mask_layer_svg_mask(paintable, mask_box);
                        }
                    };
                    recorder.trace_paint(Operation::Named(Some(paintable), "mask-layer"), |recorder| {
                        // NB: Clip the image to the glyphs before converting its luminance
                        //     or compositing it with the lower mask layers.
                        if let Some(fragments) = text_mask {
                            paint_masked_by_text(
                                recorder,
                                paintable,
                                fragments,
                                background_rect,
                                CompositingAndBlendingOperator::Normal,
                                paint_mask_layer,
                            );
                        } else {
                            paint_mask_layer(recorder);
                        }
                    });
                });
                recorder.recorder.finish_isolated_group(
                    group,
                    group_rect.to_float(),
                    compositing_and_blending_operator,
                    if layer.mask_luminance {
                        MaskKind::Luminance
                    } else {
                        MaskKind::Alpha
                    },
                );
            });
            continue;
        }

        let paint_layer = |recorder: &mut PaintRecorder<'_, O>| {
            if paint_image {
                paint_image_layer(
                    recorder,
                    paintable,
                    layer,
                    layer.background_positioning_area,
                    inputs,
                    css_clip_rect,
                    clip_rect,
                    blend,
                    inputs.visible_device_rect,
                );
            }
        };

        match text_mask {
            Some(fragments) => paint_masked_by_text(
                recorder,
                paintable,
                fragments,
                background_rect,
                compositing_and_blending_operator,
                |recorder| recorder.record_with_inline_clips(&layer_inline_clips, paint_layer),
            ),
            None => recorder.record_with_inline_clips(&layer_inline_clips, paint_layer),
        }
    }
}

// https://drafts.csswg.org/css-backgrounds-4/#valdef-background-clip-text
// Paints one part of a background stack that's clipped to the text, in a group masked by the text and its decorations,
// and composited with the part's operator.
fn paint_masked_by_text<'a, O: Observer>(
    recorder: &mut PaintRecorder<'a, O>,
    paintable: NodeSlotId,
    fragments: &[(NodeSlotId, usize)],
    background_rect: CssPixelRect,
    compositing_and_blending_operator: CompositingAndBlendingOperator,
    paint: impl FnOnce(&mut PaintRecorder<'a, O>),
) {
    let group_device_rect = recorder.converter.rounded_device_rect(background_rect);
    let mut group = recorder.recorder.begin_isolated_group();
    recorder.trace_paint(Operation::Named(Some(paintable), "background-text-clipped-part"), paint);
    recorder.recorder.begin_group_mask(&mut group);
    recorder.trace_paint(Operation::Named(Some(paintable), "background-text-mask"), |recorder| {
        append_text_clip_paths(recorder, paintable, fragments);
    });
    recorder.recorder.finish_isolated_group(
        group,
        group_device_rect.to_float(),
        compositing_and_blending_operator,
        MaskKind::Alpha,
    );
}

pub(crate) fn background_box_for(
    box_clip: u8,
    border_box: BackgroundBox,
    padding: FfiPixelBox,
    border: FfiPixelBox,
) -> BackgroundBox {
    let mut background_box = border_box;
    if box_clip == css_enums::background_box::CONTENT_BOX {
        background_box.shrink(padding.top, padding.right, padding.bottom, padding.left);
    }
    if box_clip == css_enums::background_box::CONTENT_BOX || box_clip == css_enums::background_box::PADDING_BOX {
        background_box.shrink(border.top, border.right, border.bottom, border.left);
    }
    background_box
}

/// Whether `image-rendering` lets an image be smoothed as it is scaled.
pub(crate) fn image_rendering_smooths(image_rendering: u8) -> bool {
    matches!(
        image_rendering,
        css_enums::image_rendering::AUTO
            | css_enums::image_rendering::HIGH_QUALITY
            | css_enums::image_rendering::OPTIMIZEQUALITY
            | css_enums::image_rendering::SMOOTH
    )
}

/// How to scale an image, or the part of it, that is `source` of its own pixels large to `target`. The rasterizer goes
/// without mipmaps where the frame it draws the image with holds no more pixels than the target.
pub(crate) fn to_gfx_scaling_mode(image_rendering: u8, source: (i32, i32), target: (i32, i32)) -> ScalingMode {
    if !image_rendering_smooths(image_rendering) {
        return ScalingMode::NearestNeighbor;
    }
    if target.0 < source.0 && target.1 < source.1 {
        ScalingMode::BilinearMipmap
    } else {
        ScalingMode::Bilinear
    }
}

pub(crate) fn paint_drawn_image<O: Observer>(
    recorder: &mut PaintRecorder<'_, O>,
    image: &crate::painting::drawn_image::DrawnImage,
    dest_rect: FloatRect,
    image_rendering: u8,
    blend: Blend,
    force_dark_role: ForceDarkRole,
) {
    let frame_id = recorder.register_image(image);
    let natural_size = image.natural_size();
    let target = (
        dest_rect.width.round_ties_even() as i32,
        dest_rect.height.round_ties_even() as i32,
    );
    let scaling_mode = to_gfx_scaling_mode(image_rendering, natural_size, target);
    let force_dark_role = crate::painting::force_dark::role_for_image(
        force_dark_role,
        dest_rect.width,
        dest_rect.height,
        recorder.inputs.device_pixels_per_css_pixel,
        natural_size,
    );
    recorder
        .recorder
        .draw_scaled_decoded_image_frame(dest_rect, None, frame_id, scaling_mode, blend, force_dark_role);
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_image_content<O: Observer>(
    recorder: &mut PaintRecorder<'_, O>,
    source: crate::painting::record::vector_images::VectorImageSource,
    content: &crate::painting::image_content::ImageContent,
    dest_rect: FloatRect,
    object_size: Option<FloatSize>,
    image_rendering: u8,
    blend: Blend,
    force_dark_role: ForceDarkRole,
) {
    use crate::painting::image_content::ImageContent;
    match content {
        ImageContent::Raster(image) => {
            paint_drawn_image(recorder, image, dest_rect, image_rendering, blend, force_dark_role);
        }
        ImageContent::Captured(image) => {
            let image = crate::painting::drawn_image::DrawnImage::Frame(image.frame.clone());
            // NB: What was captured is dark already where the page is forced to be.
            paint_drawn_image(recorder, &image, dest_rect, image_rendering, blend, ForceDarkRole::None);
        }
        ImageContent::Vector {
            image,
            has_active_view_box,
            ..
        } => recorder.paint_vector_image(source, image, *has_active_view_box, dest_rect, object_size, blend),
        ImageContent::None => {}
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_attached_image_layer<O: Observer>(
    recorder: &mut PaintRecorder<'_, O>,
    paintable: NodeSlotId,
    inputs: &BackgroundPaintInputs<'_>,
    layer: &ResolvedBackgroundLayer<'_>,
    attached: AttachedBackgroundContext,
    css_clip_rect: CssPixelRect,
    clip_rect: IntRect,
    blend: Blend,
) {
    let own_space = recorder.space_inside(paintable);
    let background_positioning_area = layer
        .background_positioning_area
        .translated_by(attached.origin_of_box_space);
    if layer.attachment == css_enums::background_attachment::SCROLL {
        // NB: A root background that scrolls with the canvas covers the whole canvas, as it does when painted in the
        //     root's own space.
        let css_clip_rect = css_clip_rect.translated_by(attached.origin_of_box_space);
        let clip_rect = recorder.converter.rounded_device_rect(css_clip_rect);
        let box_clips = recorder.recorder.replace_ambient_inline_clips(Vec::new());
        recorder.with_context(attached.context, |recorder| {
            paint_image_layer(
                recorder,
                paintable,
                layer,
                background_positioning_area,
                inputs,
                css_clip_rect,
                clip_rect,
                blend,
                None,
            );
        });
        recorder.recorder.replace_ambient_inline_clips(box_clips);
        return;
    }
    let area = if layer.attachment == css_enums::background_attachment::LOCAL {
        // https://drafts.csswg.org/css-backgrounds-3/#valdef-background-attachment-local
        // Record everything scrolling the box can reveal.
        crate::painting::paintable_geometry::page_scrollable_overflow_rect(recorder.source, paintable)
            .expect("a local background context has a scrollable area")
            .in_space(own_space)
    } else {
        if clip_rect.is_empty() || inputs.visible_device_rect.is_some_and(|rect| rect.is_empty()) {
            return;
        }
        // The clipped box can scroll anywhere in the viewport without another recording.
        PageRect::from_location_and_size(Default::default(), recorder.inputs.css_viewport_rect.size())
            .in_space(own_space)
    }
    .translated_by(attached.origin_of_box_space);
    let device_area = if layer.attachment == css_enums::background_attachment::LOCAL {
        recorder.converter.enclosing_device_rect(area)
    } else {
        recorder.converter.rounded_device_rect(area)
    };
    // The background context includes the layer and fragment clips in the space of the box.
    let box_clips = recorder.recorder.replace_ambient_inline_clips(Vec::new());
    recorder.with_context(attached.context, |recorder| {
        paint_image_layer(
            recorder,
            paintable,
            layer,
            background_positioning_area,
            inputs,
            area,
            device_area,
            blend,
            None,
        );
    });
    recorder.recorder.replace_ambient_inline_clips(box_clips);
}

#[allow(clippy::too_many_arguments)]
fn paint_image_layer<O: Observer>(
    recorder: &mut PaintRecorder<'_, O>,
    paintable: NodeSlotId,
    layer: &ResolvedBackgroundLayer<'_>,
    mut background_positioning_area: CssPixelRect,
    inputs: &BackgroundPaintInputs<'_>,
    css_clip_rect: CssPixelRect,
    clip_rect: IntRect,
    blend: Blend,
    visible_device_rect: Option<IntRect>,
) {
    let converter = recorder.converter;
    let image = layer.image.expect("an imageless layer never reaches the image paint");
    let vector_image_source = crate::painting::record::vector_images::VectorImageSource::Layer {
        owner: image.facts_owner,
        list: image.list,
        computed_index: image.computed_index,
    };
    let facts =
        crate::painting::record::paint::background_resolution::committed_layer_image_paint_facts(recorder, &image);
    let mut image_rect = layer.image_rect;

    match layer.attachment {
        css_enums::background_attachment::LOCAL
            if recorder.source.node_kind_if_live(paintable) != Some(NodeKind::Viewport)
                && recorder.recorder.accumulated_visual_context().spatial
                    != recorder.data(paintable).own_scroll_node_index =>
        {
            let scroll_offset = recorder.own_scroll_container_offset(paintable);
            background_positioning_area = background_positioning_area.translated(-scroll_offset.x, -scroll_offset.y);
        }
        _ => {}
    }

    image_rect.x = background_positioning_area.left() + layer.position_x;
    image_rect.y = background_positioning_area.top() + layer.position_y;
    let anchor_tile_rect = image_rect;

    // Repetition
    let repeat_x;
    let repeat_y;
    let mut repeat_x_has_gap = false;
    let mut repeat_y_has_gap = false;
    let mut x_step = CssPixels::from_raw(0);
    let mut y_step = CssPixels::from_raw(0);
    let zero = CssPixels::from_raw(0);

    match layer.repeat_x {
        css_enums::repetition::ROUND => {
            x_step = image_rect.width;
            repeat_x = true;
        }
        css_enums::repetition::SPACE => {
            let whole_images = fraction_to_int(background_positioning_area.width, image_rect.width);
            if whole_images <= 1 {
                x_step = image_rect.width;
                repeat_x = false;
            } else {
                let space = background_positioning_area.width.to_double() % image_rect.width.to_double();
                x_step = image_rect.width + CssPixels::nearest_value_for(space / (whole_images - 1) as f64);
                // NB: The first and last images touch the edges of the area, whatever background-position says.
                image_rect.x = background_positioning_area.left();
                repeat_x = true;
                repeat_x_has_gap = true;
            }
        }
        css_enums::repetition::REPEAT => {
            x_step = image_rect.width;
            repeat_x = true;
        }
        _ => repeat_x = false,
    }
    // Move image_rect to the left-most tile position that is still visible
    if repeat_x {
        image_rect.x = first_css_tile_start(image_rect.x, css_clip_rect.x, x_step);
    }

    match layer.repeat_y {
        css_enums::repetition::ROUND => {
            y_step = image_rect.height;
            repeat_y = true;
        }
        css_enums::repetition::SPACE => {
            let whole_images = fraction_to_int(background_positioning_area.height, image_rect.height);
            if whole_images <= 1 {
                y_step = image_rect.height;
                repeat_y = false;
            } else {
                let space = background_positioning_area.height.to_double() % image_rect.height.to_double();
                y_step = image_rect.height + CssPixels::nearest_value_for(space / (whole_images - 1) as f64);
                image_rect.y = background_positioning_area.top();
                repeat_y = true;
                repeat_y_has_gap = true;
            }
        }
        css_enums::repetition::REPEAT => {
            y_step = image_rect.height;
            repeat_y = true;
        }
        _ => repeat_y = false,
    }
    // Move image_rect to the top-most tile position that is still visible
    if repeat_y {
        image_rect.y = first_css_tile_start(image_rect.y, css_clip_rect.y, y_step);
    }

    let initial_image_x = image_rect.x;
    let image_y = image_rect.y;

    let gradient = gradient_paint_value(&image).map(|gradient_value| {
        let style = inputs
            .style_on_line
            .or_else(|| recorder.source.node_style_if_live(paintable))
            .expect("a painted layer's layout node is live");
        (style, gradient_value)
    });
    let snapped_size = |width: i32, height: i32| {
        let scale = converter.device_pixels_per_css_pixel();
        CssPixelSize::new(
            CssPixels::nearest_value_for(f64::from(width) / scale),
            CssPixels::nearest_value_for(f64::from(height) / scale),
        )
    };

    let tile_device_rect = |rect: CssPixelRect| -> IntRect {
        let mut rect = converter.rounded_device_rect(rect);
        // If the image's dimensions were rounded to zero then they need to be restored to avoid a crash.
        if rect.width == 0 {
            rect.width = 1;
        }
        if rect.height == 0 {
            rect.height = 1;
        }
        rect
    };

    let device_rects = |image_rect: CssPixelRect| -> Vec<IntRect> {
        let mut rects = Vec::new();
        let mut rect = image_rect;
        let mut image_y = image_y;
        while image_y < css_clip_rect.bottom() {
            rect.y = image_y;
            let mut image_x = initial_image_x;
            while image_x < css_clip_rect.right() {
                rect.x = image_x;
                let image_device_rect = tile_device_rect(rect);
                if visible_device_rect.is_none_or(|visible| !visible.intersected(image_device_rect).is_empty()) {
                    rects.push(image_device_rect);
                }
                if !repeat_x {
                    break;
                }
                image_x += x_step;
            }
            if !repeat_y {
                break;
            }
            image_y += y_step;
        }
        rects
    };

    let tile_columns = if repeat_x && x_step > zero {
        ((css_clip_rect.right() - initial_image_x).to_double() / x_step.to_double()).ceil()
    } else {
        1.0
    };
    let tile_rows = if repeat_y && y_step > zero {
        ((css_clip_rect.bottom() - image_y).to_double() / y_step.to_double()).ceil()
    } else {
        1.0
    };
    let tile_count = tile_columns * tile_rows;

    // On an axis with no repeat, the tile is drawn between whole device pixels, which can be one more than its own size.
    let raster_tile_size = {
        let (size, snapped) = (
            converter.rounded_device_size(image_rect.size()),
            tile_device_rect(image_rect),
        );
        IntSize {
            width: if repeat_x { size.width } else { snapped.width },
            height: if repeat_y { size.height } else { snapped.height },
        }
    };

    let device_scale = recorder.inputs.device_pixels_per_css_pixel;
    let tile_role = || match &facts.content {
        crate::painting::image_content::ImageContent::Raster(image) if repeat_x || repeat_y => {
            let tile = converter.rounded_device_rect(image_rect);
            crate::painting::force_dark::role_for_repeated_background(
                ForceDarkRole::Background,
                if repeat_x { clip_rect.width } else { tile.width } as f32,
                if repeat_y { clip_rect.height } else { tile.height } as f32,
                device_scale,
                image.natural_size(),
            )
        }
        _ => ForceDarkRole::Background,
    };
    let spaced = repeat_x_has_gap || repeat_y_has_gap;
    let pattern_geometry = || {
        let scale = converter.device_pixels_per_css_pixel() as f32;
        let mut dest_rect = tile_device_rect(image_rect).to_float();
        if repeat_x {
            dest_rect.x = image_rect.x.to_float() * scale;
            dest_rect.width = image_rect.width.to_float() * scale;
        }
        if repeat_y {
            dest_rect.y = image_rect.y.to_float() * scale;
            dest_rect.height = image_rect.height.to_float() * scale;
        }
        let tile_step = FloatSize {
            width: if repeat_x {
                x_step.to_float() * scale
            } else {
                dest_rect.width
            },
            height: if repeat_y {
                y_step.to_float() * scale
            } else {
                dest_rect.height
            },
        };
        (dest_rect, tile_step)
    };
    if let (None, Some(single_pixel_color)) = (&gradient, facts.single_pixel_color)
        && !spaced
    {
        // OPTIMIZATION: The first and last tiles bound the fill, without enumerating every tile in the scrollable area.
        // Round both tiles separately to preserve the one-device-pixel minimum size at the end of each repeated axis.
        let mut fill_rect = IntRect::default();
        if image_rect.x < css_clip_rect.right() && image_rect.y < css_clip_rect.bottom() {
            let mut last_tile = image_rect;
            if repeat_x {
                last_tile.x =
                    first_css_tile_start(image_rect.x, css_clip_rect.right() - CssPixels::from_raw(1), x_step);
            }
            if repeat_y {
                last_tile.y =
                    first_css_tile_start(image_rect.y, css_clip_rect.bottom() - CssPixels::from_raw(1), y_step);
            }
            fill_rect = tile_device_rect(image_rect).united(tile_device_rect(last_tile));
            if let Some(visible) = visible_device_rect {
                fill_rect = fill_rect.intersected(visible);
            }
        }
        if fill_rect.is_empty() {
            return;
        }
        if blend.compositing_and_blending_operator == CompositingAndBlendingOperator::Normal {
            recorder
                .recorder
                .fill_rect(fill_rect, single_pixel_color, ForceDarkRole::Background);
        } else {
            let group = blend.isolated_backdrop_color().map(|color| {
                let group = recorder.recorder.begin_isolated_group();
                recorder.recorder.fill_rect(fill_rect, color, ForceDarkRole::Background);
                group
            });
            recorder.recorder.fill_rect_with_compositing_and_blending_operator(
                fill_rect,
                single_pixel_color,
                blend.compositing_and_blending_operator,
                ForceDarkRole::Background,
            );
            if let Some(group) = group {
                recorder.recorder.finish_isolated_group(
                    group,
                    fill_rect.to_float(),
                    CompositingAndBlendingOperator::Normal,
                    MaskKind::Alpha,
                );
            }
        }
    } else if facts.content != crate::painting::image_content::ImageContent::None
        && ((repeat_x || repeat_y) || blend.compositing_and_blending_operator != CompositingAndBlendingOperator::Normal)
        && (!spaced
            || matches!(
                &facts.content,
                crate::painting::image_content::ImageContent::Vector { .. }
            ))
    {
        // Use a dedicated painting command for repeated images instead of recording a separate command for each
        // instance of a repeated background, so the painter has the opportunity to optimize the painting of
        // repeated images.
        // NB: Gapless patterns repeat at a whole device pixel size. Round the tile at the background position to
        //     get that size, as a tile any number of steps away can round to a different one. A lone tile has to stay
        //     where it is: only the tile that tile_count found covers the clip, and it is the only one that we paint.
        let mut dest_rect = tile_device_rect(if tile_count == 1.0 {
            image_rect
        } else {
            anchor_tile_rect
        });
        // NB: Whole tile steps don't change what repeats, but the painter works in floats, which can't hold the phase
        //     of a distant tile. Keep the origin next to the clip.
        if !spaced && tile_count != 1.0 {
            if repeat_x {
                dest_rect.x = first_tile_start(dest_rect.x, clip_rect.x, dest_rect.width);
            }
            if repeat_y {
                dest_rect.y = first_tile_start(dest_rect.y, clip_rect.y, dest_rect.height);
            }
        }
        if let crate::painting::image_content::ImageContent::Vector {
            image,
            has_active_view_box,
            ..
        } = &facts.content
        {
            use crate::painting::record::vector_images::{
                VectorImageRenderGeometry, VectorImageRenderRequest, vector_image_render_geometry,
            };
            if clip_rect.is_empty() {
                return;
            }
            let scaling_mode = to_gfx_scaling_mode(
                inputs.image_rendering,
                (dest_rect.width, dest_rect.height),
                (dest_rect.width, dest_rect.height),
            );
            let (dest_rect, tile_step) = if spaced {
                pattern_geometry()
            } else {
                (
                    dest_rect.to_float(),
                    FloatSize {
                        width: dest_rect.width as f32,
                        height: dest_rect.height as f32,
                    },
                )
            };
            let (is_untransformed, scaled_tile_size) =
                repeated_vector_tile_size(recorder, dest_rect, scaling_mode, spaced);
            let destination_size = IntSize {
                width: (dest_rect.width.round() as i32).max(1),
                height: (dest_rect.height.round() as i32).max(1),
            };
            // The image is rendered at one scale in both axes, in a viewport of the size of the destination, since a
            // viewport of other proportions can change how the image is laid out.
            // NB: The destination is in device pixels, and the image lays out in CSS pixels.
            let device_scale = recorder.inputs.device_pixels_per_css_pixel as f32;
            let css_dest_rect = FloatRect::new(
                0.0,
                0.0,
                dest_rect.width / device_scale,
                dest_rect.height / device_scale,
            );
            let tile_size = scaled_tile_size.unwrap_or(destination_size);
            let mut geometry = if spaced || scaled_tile_size.is_some() {
                let scale =
                    device_scale * tile_size.width.max(tile_size.height) as f32 / dest_rect.width.max(dest_rect.height);
                vector_image_render_geometry(
                    css_dest_rect,
                    FloatSize {
                        width: scale,
                        height: scale,
                    },
                    spaced && *has_active_view_box,
                    device_scale,
                )
            } else {
                VectorImageRenderGeometry {
                    css_width: CssPixels::nearest_value_for_f32(css_dest_rect.width),
                    css_height: CssPixels::nearest_value_for_f32(css_dest_rect.height),
                    raster_scale: device_scale,
                    list_size: destination_size,
                }
            };
            if spaced && *has_active_view_box {
                geometry.fit_view_box_to_object(FloatSize {
                    width: image_rect.width.to_float(),
                    height: image_rect.height.to_float(),
                });
            }
            let display_list_id = recorder.vector_image_placeholder(VectorImageRenderRequest::new(
                vector_image_source,
                geometry.css_width,
                geometry.css_height,
                geometry.raster_scale,
                std::sync::Arc::clone(image),
                recorder.vector_image_color_scheme(vector_image_source.owner()),
            ));
            // OPTIMIZATION: Paint a single untransformed SVG tile directly to keep filters clipped to the background.
            //               Rasterize other tiles to preserve placement, subpixel opacity and seamless boundaries.
            if blend.compositing_and_blending_operator == CompositingAndBlendingOperator::Normal
                && tile_count == 1.0
                && is_untransformed
                && !spaced
            {
                recorder
                    .recorder
                    .paint_vector_image_records(display_list_id, dest_rect, tile_size);
                return;
            }
            let group = recorder.recorder.begin_repeated_tile();
            recorder.recorder.paint_vector_image_records(
                display_list_id,
                FloatRect::new(0.0, 0.0, tile_size.width as f32, tile_size.height as f32),
                geometry.list_size,
            );
            recorder.recorder.finish_repeated_tile(
                group,
                dest_rect,
                clip_rect,
                tile_size,
                tile_step,
                scaling_mode,
                blend,
                Repeat {
                    x: repeat_x,
                    y: repeat_y,
                },
            );
        } else {
            let crate::painting::image_content::ImageContent::Raster(image) = &facts.content else {
                return;
            };
            let natural_size = image.natural_size();
            let tile_device_rect = dest_rect;
            let clip_device_rect = clip_rect;
            let visible_rect = tile_device_rect.intersected(clip_device_rect);
            let frame_id = recorder.register_image(image);
            if tile_count == 1.0 {
                let source_rect = source_rect_for_visible_image_part(visible_rect, tile_device_rect, natural_size);
                let scaling_mode = to_gfx_scaling_mode(
                    inputs.image_rendering,
                    (
                        source_rect.width.round_ties_even() as i32,
                        source_rect.height.round_ties_even() as i32,
                    ),
                    (visible_rect.width, visible_rect.height),
                );
                // Judge the tile's layout size and the full frame, like the multi-tile branch: the visible clip and
                // its source crop shrink at an edge, which would flip a photo-sized image into an invertible icon.
                let force_dark_role = crate::painting::force_dark::role_for_image(
                    ForceDarkRole::Background,
                    tile_device_rect.width as f32,
                    tile_device_rect.height as f32,
                    recorder.inputs.device_pixels_per_css_pixel,
                    natural_size,
                );
                recorder.recorder.draw_scaled_decoded_image_frame(
                    visible_rect.to_float(),
                    Some(source_rect),
                    frame_id,
                    scaling_mode,
                    blend,
                    force_dark_role,
                );
            } else if tile_count > 1.0 {
                let scaling_mode = to_gfx_scaling_mode(
                    inputs.image_rendering,
                    natural_size,
                    (tile_device_rect.width, tile_device_rect.height),
                );
                let force_dark_role = crate::painting::force_dark::role_for_image(
                    ForceDarkRole::Background,
                    tile_device_rect.width as f32,
                    tile_device_rect.height as f32,
                    recorder.inputs.device_pixels_per_css_pixel,
                    natural_size,
                );
                // Along an axis that doesn't repeat, the one tile bounds the painted extent.
                let painted_width = if repeat_x {
                    clip_device_rect.width
                } else {
                    visible_rect.width
                };
                let painted_height = if repeat_y {
                    clip_device_rect.height
                } else {
                    visible_rect.height
                };
                let force_dark_role = crate::painting::force_dark::role_for_repeated_background(
                    force_dark_role,
                    painted_width as f32,
                    painted_height as f32,
                    recorder.inputs.device_pixels_per_css_pixel,
                    natural_size,
                );
                recorder.recorder.draw_repeated_decoded_image_frame(
                    tile_device_rect.to_float(),
                    FloatSize {
                        width: tile_device_rect.width as f32,
                        height: tile_device_rect.height as f32,
                    },
                    clip_device_rect,
                    frame_id,
                    scaling_mode,
                    repeat_x,
                    repeat_y,
                    blend,
                    force_dark_role,
                );
            }
        }
    } else if (spaced
        || (gradient.is_some()
            && (tile_count > MAX_DIRECT_GRADIENT_TILES
                || (repeat_x && css_clip_rect.width.to_double() >= 2.0 * image_rect.width.to_double())
                || (repeat_y && css_clip_rect.height.to_double() >= 2.0 * image_rect.height.to_double()))))
        && let Some(tile_size) = repeated_tile_size(raster_tile_size, tile_count, gradient.is_some() && !spaced)
    {
        if clip_rect.is_empty() {
            return;
        }

        let (dest_rect, tile_step) = pattern_geometry();
        if let crate::painting::image_content::ImageContent::Raster(image) = &facts.content {
            let frame_id = recorder.register_image(image);
            let scaling_mode = to_gfx_scaling_mode(
                inputs.image_rendering,
                image.natural_size(),
                (tile_size.width, tile_size.height),
            );
            let role = crate::painting::force_dark::role_for_image(
                tile_role(),
                dest_rect.width,
                dest_rect.height,
                device_scale,
                image.natural_size(),
            );
            recorder.recorder.draw_repeated_decoded_image_frame(
                dest_rect,
                tile_step,
                clip_rect,
                frame_id,
                scaling_mode,
                repeat_x,
                repeat_y,
                blend,
                role,
            );
            return;
        }
        let Some((style, value)) = gradient else { return };
        let scaling_mode = to_gfx_scaling_mode(
            inputs.image_rendering,
            (tile_size.width, tile_size.height),
            (tile_size.width, tile_size.height),
        );
        let tile_size = repeated_vector_tile_size(recorder, dest_rect, scaling_mode, spaced)
            .1
            .unwrap_or(tile_size);
        let group = recorder.recorder.begin_repeated_tile();
        let snapped = snapped_size(dest_rect.width as i32, dest_rect.height as i32);
        let size = CssPixelSize::new(
            if repeat_x { image_rect.width } else { snapped.width },
            if repeat_y { image_rect.height } else { snapped.height },
        );
        let gradient = resolve_gradient_paint(style, value, size);
        // The image pattern scales the raster back to the destination tile. Apply the inverse scale here so absolute
        // lengths in the gradient stay in place.
        let transform = AffineTransform::identity().scaled(
            tile_size.width as f32 / dest_rect.width,
            tile_size.height as f32 / dest_rect.height,
        );
        let previous_transform = recorder.recorder.set_ambient_inline_transform(Some(transform));
        recorder.trace_paint(Operation::Named(Some(paintable), "background-tile"), |recorder| {
            record_gradient_fill(
                recorder,
                &gradient,
                FloatRect::new(0.0, 0.0, dest_rect.width, dest_rect.height),
                Blend::NORMAL,
            );
        });
        recorder.recorder.set_ambient_inline_transform(previous_transform);
        recorder.recorder.finish_repeated_tile(
            group,
            dest_rect,
            clip_rect,
            tile_size,
            tile_step,
            scaling_mode,
            blend,
            Repeat {
                x: repeat_x,
                y: repeat_y,
            },
        );
    } else {
        let tile_role = tile_role();
        for image_device_rect in device_rects(image_rect) {
            let dest_rect = image_device_rect.to_float();
            if let Some((style, value)) = gradient {
                let size = snapped_size(image_device_rect.width, image_device_rect.height);
                let gradient = resolve_gradient_paint(style, value, size);
                record_gradient_fill(recorder, &gradient, dest_rect, blend);
                continue;
            }
            paint_image_content(
                recorder,
                vector_image_source,
                &facts.content,
                dest_rect,
                None,
                inputs.image_rendering,
                blend,
                tile_role,
            );
        }
    }
}

fn repeated_vector_tile_size<O: Observer>(
    recorder: &PaintRecorder<'_, O>,
    dest_rect: FloatRect,
    scaling_mode: ScalingMode,
    spaced: bool,
) -> (bool, Option<IntSize>) {
    let mut spatial = recorder.recorder.accumulated_visual_context().spatial;
    let mut is_untransformed = recorder.recorder.ambient_inline_transform().is_none();
    while is_untransformed && spatial != VISUAL_VIEWPORT_NODE_INDEX {
        let tree = recorder.paint_state.visual_context_tree.as_ref().unwrap();
        let node = &tree.spatial_nodes[spatial.0 as usize];
        is_untransformed = !matches!(node.data, SpatialData::Transform(_) | SpatialData::Perspective(_));
        spatial = node.parent;
    }
    let scaled = if is_untransformed || (!spaced && scaling_mode == ScalingMode::NearestNeighbor) {
        None
    } else {
        scaled_size_of_repeated_vector_tile(
            FloatSize {
                width: dest_rect.width,
                height: dest_rect.height,
            },
            recorder.accumulated_2d_scale_at(recorder.recorder.accumulated_visual_context().spatial),
            spaced,
        )
    };
    (is_untransformed, scaled)
}

fn repeated_tile_size(size: IntSize, tile_count: f64, is_gradient: bool) -> Option<IntSize> {
    const MAX_TILE_DIMENSION: i32 = 16384;
    const MAX_GRADIENT_TILE_PIXELS: i64 = 1024 * 1024;
    let size = IntSize {
        width: size.width.max(1),
        height: size.height.max(1),
    };
    let small_gradient = size.width <= MAX_TILE_DIMENSION
        && size.height <= MAX_TILE_DIMENSION
        && i64::from(size.width) * i64::from(size.height) <= MAX_GRADIENT_TILE_PIXELS;
    (!is_gradient || tile_count > MAX_DIRECT_GRADIENT_TILES || small_gradient).then_some(size)
}

fn fraction_to_int(numerator: CssPixels, denominator: CssPixels) -> i32 {
    if denominator.raw_value() == 0 {
        return 0;
    }
    numerator.div_as_fraction(denominator).to_int()
}

/// The most device pixels that the tile of a repeated vector image without space between its tiles is recorded with,
/// where its transforms enlarge it, and the most along one side.
const MAXIMUM_SCALED_VECTOR_TILE_AREA: f32 = 2048.0 * 2048.0;
const MAXIMUM_SCALED_VECTOR_TILE_DIMENSION: f32 = 8192.0;

/// Whole-pixel tiles without space between them keep their aspect ratio exactly. Any other tile needs a whole raster on
/// each axis, independent of the step the pattern repeats at.
fn scaled_size_of_repeated_vector_tile(
    destination_size: FloatSize,
    accumulated_scale: FloatSize,
    spaced: bool,
) -> Option<IntSize> {
    let FloatSize { width, height } = destination_size;
    let scale = accumulated_scale.width.max(accumulated_scale.height);
    if !scale.is_finite() || width <= 0.0 || height <= 0.0 {
        return None;
    }
    let scale = if spaced {
        // A tile that's too large for one raster is drawn directly in each place, which keeps its detail.
        scale
    } else {
        scale
            .min((MAXIMUM_SCALED_VECTOR_TILE_AREA / (width * height)).sqrt())
            .min(MAXIMUM_SCALED_VECTOR_TILE_DIMENSION / width.max(height))
    };
    if spaced || width.fract() != 0.0 || height.fract() != 0.0 {
        return (scale > 1.0).then(|| IntSize {
            width: ((width * scale).round() as i32).max(1),
            height: ((height * scale).round() as i32).max(1),
        });
    }
    let destination_size = IntSize {
        width: width as i32,
        height: height as i32,
    };
    let mut divisor = destination_size.width;
    let mut remainder = destination_size.height;
    while remainder != 0 {
        (divisor, remainder) = (remainder, divisor % remainder);
    }
    // A scale within 1/64 of a step below one counts as that step, since a scale read back from a matrix can fall
    // just short of the scale that the matrix was made with.
    let steps = (scale * divisor as f32 + 1.0 / 64.0) as i32;
    (steps > divisor).then(|| IntSize {
        width: destination_size.width / divisor * steps,
        height: destination_size.height / divisor * steps,
    })
}

/// Moves a tile start by whole steps to the last position at or before the clip start. Integer math keeps this exact: a
/// fixed point quotient truncates a gap below 1/64 of a step to zero steps.
fn first_tile_start(tile_start: i32, clip_start: i32, step: i32) -> i32 {
    if step <= 0 {
        return tile_start;
    }
    let clip_start = i64::from(clip_start);
    let clip_offset_from_tile = clip_start - i64::from(tile_start);
    let first_start = clip_start - clip_offset_from_tile.rem_euclid(i64::from(step));
    first_start.max(i64::from(i32::MIN)) as i32
}

fn first_css_tile_start(tile_start: CssPixels, clip_start: CssPixels, step: CssPixels) -> CssPixels {
    CssPixels::from_raw(first_tile_start(
        tile_start.raw_value(),
        clip_start.raw_value(),
        step.raw_value(),
    ))
}

fn source_rect_for_visible_image_part(
    visible_rect: IntRect,
    image_rect: IntRect,
    source_size: (i32, i32),
) -> FloatRect {
    let scale_x = source_size.0 as f32 / image_rect.width as f32;
    let scale_y = source_size.1 as f32 / image_rect.height as f32;
    FloatRect::new(
        (visible_rect.x - image_rect.x) as f32 * scale_x,
        (visible_rect.y - image_rect.y) as f32 * scale_y,
        visible_rect.width as f32 * scale_x,
        visible_rect.height as f32 * scale_y,
    )
}

fn append_text_clip_paths<O: Observer>(
    recorder: &mut PaintRecorder<'_, O>,
    clipped_box: NodeSlotId,
    fragments: &[(NodeSlotId, usize)],
) {
    let converter = recorder.converter;
    // NB: The text clips the background where layout puts it, whatever transforms lie between the two.
    let space = recorder.space_inside(clipped_box);
    let scale = recorder.inputs.device_pixels_per_css_pixel;

    for &(owner, fragment_index) in fragments {
        let side = recorder.source.committed_side_data(owner);
        let fragment = &side.fragments()[fragment_index];
        let Some(run) = &fragment.glyph_run else {
            continue;
        };
        let fragment_absolute_rect =
            crate::painting::text_fragment::page_rect(recorder.source, fragment).in_space(space);
        let fragment_absolute_device_rect = converter.enclosing_device_rect(fragment_absolute_rect);
        let font_id = recorder.register_font(&run.font);
        let emission = crate::painting::record::paint::text::glyph_run_emission(
            fragment,
            run,
            fragment_absolute_rect,
            fragment_absolute_device_rect,
            scale,
        );
        let style = LineStyles::of_fragment(recorder.source, owner, fragment)
            .style(fragment.style_source)
            .unwrap();
        let stroke_width = style.inherited_text().webkit_text_stroke_width * scale;
        for width in [0.0, stroke_width as f32]
            .into_iter()
            .take(if stroke_width > 0.0 { 2 } else { 1 })
        {
            recorder.recorder.draw_glyph_run(
                emission.baseline_start,
                crate::painting::display_list::recorder::GlyphRunForRecording {
                    font_smoothing: style.inherited_text().font_smoothing,
                    font_id: crate::painting::display_list::commands::FontResourceId(font_id),
                    horizontal_scale: run.horizontal_scale,
                    glyphs: run
                        .glyphs
                        .placed()
                        .filter(|placed| placed.glyph.should_paint())
                        .map(crate::painting::display_list::commands::DisplayListGlyph::from),
                },
                libgfx_rust::Color::from_rgb(0, 0, 0),
                width,
                fragment_absolute_device_rect,
                scale,
                emission.orientation,
                emission.glyph_bounding_rect,
                ForceDarkRole::None,
            );
        }

        if let Some(marks) = crate::painting::record::paint::text_emphasis::EmphasisMarkRun::of(
            recorder.source,
            owner,
            fragment_index as u32,
            space,
            0..fragment.length_in_code_units(),
            None,
        ) {
            let font_id = recorder.register_font(&marks.font);
            let (emission, device_rect) = marks.emission(converter, scale);
            recorder.recorder.draw_glyph_run(
                emission.baseline_start,
                marks.for_recording(font_id),
                libgfx_rust::Color::from_rgb(0, 0, 0),
                0.0,
                device_rect,
                scale,
                emission.orientation,
                emission.glyph_bounding_rect,
                ForceDarkRole::None,
            );
        }

        // https://drafts.csswg.org/css-backgrounds-4/#valdef-background-clip-text
        // The background is painted within (clipped to) the intersection of the border box and the geometry of the
        // text including any decorations [...]
        // NB: Like the glyphs, the lines mask the background with their whole coverage, whatever their color.
        let span = crate::painting::record::paint::text::RenderSpan {
            fragment_index: fragment_index as u32,
            start_code_unit: 0,
            end_code_unit: fragment.length_in_code_units(),
            text_color: 0,
            shadow_layers: Vec::new(),
            highlights: Vec::new(),
            decoration_color: None,
        };
        for mut set in text_decoration::decoration_sets_for_span(recorder.source, owner, space, &span) {
            set.color = libgfx_rust::Color::from_rgb(0, 0, 0).0;
            text_decoration::paint_decoration_lines(
                recorder,
                owner,
                span.fragment_index,
                space,
                fragment_absolute_rect,
                &set,
                libgfx_rust::IntPoint::default(),
                ForceDarkRole::None,
            );
        }
    }
}

/// The text fragments, in the paintable and its in-flow and floated descendants, whose glyphs the background is clipped
/// to: each one as its owner and its index among the owner's fragments.
fn text_clip_fragments<O: Observer>(
    recorder: &PaintRecorder<'_, O>,
    paintable: NodeSlotId,
) -> Vec<(NodeSlotId, usize)> {
    let mut fragments = Vec::new();
    let mut append_fragment = |owner: NodeSlotId, fragment_index: usize| {
        let side = recorder.source.committed_side_data(owner);
        let fragment = &side.fragments()[fragment_index];
        let is_text = recorder
            .source
            .node_kind_if_live(fragment.layout_node)
            .is_some_and(node_facts::kind_is_text);
        if is_text && fragment.glyph_run.as_ref().is_some_and(|run| !run.glyphs.is_empty()) {
            fragments.push((owner, fragment_index));
        }
    };

    let data = recorder.data(paintable);
    if node_painting::is_fragmented_inline(recorder.source, paintable) {
        let root = data.containing_block;
        if !root.is_invalid()
            && recorder.source.paintable_row_is_populated(root)
            && node_painting::has_lines(recorder.source, root)
        {
            let layout_arena = recorder.source;
            let side = layout_arena.committed_side_data(root);
            for piece_index in side.inline_box_piece_indices(paintable) {
                let piece = &side.inline_box_pieces()[*piece_index as usize];
                for fragment_index in piece.fragment_indices() {
                    append_fragment(root, fragment_index as usize);
                }
            }
        }
    }

    let mut stack = vec![paintable];
    while let Some(current) = stack.pop() {
        if current != paintable {
            let out_of_flow_not_floating = matches!(
                crate::painting::style_queries::position(recorder.source, current),
                crate::css::css_enums::positioning::ABSOLUTE | crate::css::css_enums::positioning::FIXED
            ) && !crate::painting::style_queries::is_floating(recorder.source, current);
            if let Some(next) = crate::painting::paint_order::next_paint_sibling(recorder.source, current) {
                stack.push(next);
            }
            if out_of_flow_not_floating {
                continue;
            }
        }
        if let Some(first_child) = crate::painting::paint_order::first_paint_child(recorder.source, current) {
            stack.push(first_child);
        }
        if node_painting::has_lines(recorder.source, current) {
            let count = recorder.source.committed_side_data(current).fragments().len();
            for fragment_index in 0..count {
                append_fragment(current, fragment_index);
            }
        }
    }
    fragments
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tile_size(width: i32, height: i32, scale_x: f32, scale_y: f32) -> Option<(i32, i32)> {
        tile_size_with_space(width, height, scale_x, scale_y, false)
    }

    fn tile_size_with_space(width: i32, height: i32, scale_x: f32, scale_y: f32, spaced: bool) -> Option<(i32, i32)> {
        scaled_size_of_repeated_vector_tile(
            FloatSize {
                width: width as f32,
                height: height as f32,
            },
            FloatSize {
                width: scale_x,
                height: scale_y,
            },
            spaced,
        )
        .map(|size| (size.width, size.height))
    }

    #[test]
    fn large_repetitions_are_recorded_at_any_tile_size() {
        for (width, height) in [(1, 1), (4096, 4097), (16385, 1), (1, 20000)] {
            let tile = IntSize { width, height };
            assert_eq!(repeated_tile_size(tile, 4097.0, false), Some(tile));
            assert_eq!(repeated_tile_size(tile, 4097.0, true), Some(tile));
        }
    }

    #[test]
    fn repeated_vector_tile_is_recorded_at_the_larger_scale_of_its_transforms() {
        assert_eq!(tile_size(24, 24, 4.0, 4.0), Some((96, 96)));
        assert_eq!(tile_size(24, 24, 2.0, 3.0), Some((72, 72)));
        assert_eq!(tile_size(24, 24, 2.0, 0.5), Some((48, 48)));
        assert_eq!(tile_size(24, 12, 1.5, 1.5), Some((36, 18)));

        assert_eq!(tile_size(24, 24, 1.0, 1.0), None);
        assert_eq!(tile_size(24, 24, 0.5, 0.75), None);
        assert_eq!(tile_size(24, 24, f32::NAN, f32::NAN), None);
        assert_eq!(tile_size(24, 24, f32::INFINITY, 1.0), None);
    }

    #[test]
    fn repeated_vector_tile_is_recorded_at_a_whole_number_of_pixels() {
        assert_eq!(tile_size(24, 12, 3.7, 3.7), Some((88, 44)));
        assert_eq!(tile_size(24, 24, 4.3, 4.3), Some((103, 103)));
        assert_eq!(tile_size(24, 1, 1.5, 1.5), None);
        assert_eq!(tile_size(24, 1, 2.5, 2.5), Some((48, 2)));
        assert_eq!(tile_size(24, 24, 1.03, 1.0), None);
        // A scale just short of a whole size gives that size.
        assert_eq!(tile_size(24, 24, 3.9999998, 3.9999998), Some((96, 96)));
        assert_eq!(tile_size(101, 51, 1.5, 1.5), None);
        assert_eq!(tile_size_with_space(101, 51, 1.5, 1.5, true), Some((152, 77)));
        assert_eq!(tile_size_with_space(101, 51, 0.5, 0.5, true), None);
    }

    #[test]
    fn repeated_vector_tile_stays_within_its_limits() {
        assert_eq!(tile_size(1024, 1024, 4.0, 4.0), Some((2048, 2048)));
        assert_eq!(tile_size(1024, 1024, 1.0, 100.0), Some((2048, 2048)));
        assert_eq!(tile_size(4096, 16, 4.0, 4.0), Some((8192, 32)));
        assert_eq!(tile_size(16, 4096, 4.0, 4.0), Some((32, 8192)));

        assert_eq!(tile_size(4096, 4096, 4.0, 4.0), None);
        assert_eq!(tile_size(10000, 16, 4.0, 4.0), None);

        assert_eq!(tile_size_with_space(1500, 1500, 4.0, 4.0, true), Some((6000, 6000)));
        assert_eq!(tile_size_with_space(10000, 16, 4.0, 4.0, true), Some((40000, 64)));
    }
}
