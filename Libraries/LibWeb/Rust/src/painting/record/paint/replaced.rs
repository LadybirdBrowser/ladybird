/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::painting::display_list::device_pixels::rounded_device_position;
use crate::painting::paint_read::{GeometryRead, PaintRead};
use crate::painting::paintable_geometry;
use crate::painting::record::trace::Observer;

use crate::css::computed_value_views::ComputedValuesView;
use crate::css::css_enums::{image_rendering, object_fit, overflow};
use crate::css::css_pixels::CssPixelSize;
use crate::css::css_pixels::CssPixels;
use crate::css::style_value::StyleValueData;
use crate::layout::node_data::{NodeKind, NodeSlotId};
use crate::layout::replaced_sizing::run_default_sizing_algorithm;
use crate::painting::border_radii::border_radii;
use crate::painting::display_list::builder::PendingInlineClip;
use crate::painting::display_list::commands::{
    Blend, CanvasId, CompositorContextId, CompositorNestedContextWheelRegion, VideoSinkHandle,
};
use crate::painting::drawn_image::DrawnImage;
use crate::painting::force_dark::ForceDarkRole;
use crate::painting::image_content::ImageContent;
use crate::painting::record::PaintRecorder;
use crate::painting::record::paint::background::{paint_drawn_image, paint_image_content, to_gfx_scaling_mode};
use crate::painting::replaced_paint_facts::{ImagePaintFacts, ReplacedPaintFacts, VideoPaintFacts};
use crate::painting::view_transition_image::ViewTransitionImage;
use libgfx_rust::{Color, CornerRadii, CornerRadius, FloatRect, FloatSize, IntRect, ScalingMode};

/// The content box of a replaced box in device pixels: the inner edges of its border as the border painter draws them,
/// inset by its padding. At a fractional device pixel ratio, a border width snapped to whole device pixels isn't exact
/// in CSS pixels, so rounding the content box's own edges can land them a device pixel off the border's inner edges,
/// and the replaced content then covers a row of the border or leaves a gap beside it.
fn replaced_content_device_rect<O: Observer>(recorder: &PaintRecorder<'_, O>, paintable: NodeSlotId) -> IntRect {
    let converter = &recorder.converter;
    let border_box = recorder.border_box_rect(paintable);
    let padding_box = recorder.padding_box_rect(paintable);
    let content_box = recorder.content_box_rect(paintable);
    let padding_edges = converter.rounded_device_rect(border_box).shrunken(
        converter.border_width_device_pixels(padding_box.y - border_box.y),
        converter.border_width_device_pixels(border_box.right() - padding_box.right()),
        converter.border_width_device_pixels(border_box.bottom() - padding_box.bottom()),
        converter.border_width_device_pixels(padding_box.x - border_box.x),
    );
    // Each edge of the content box is rounded where it lies, rather than inset by a padding width rounded on its own:
    // A padding that rounds up on both sides would otherwise empty a content box that has room for a device pixel.
    let scale = converter.device_pixels_per_css_pixel();
    let rounded_edge = |edge: i32, css_inset: CssPixels| {
        rounded_device_position(f64::from(edge) + css_inset.to_double() * scale) as i32
    };
    let left = rounded_edge(padding_edges.x, content_box.x - padding_box.x);
    let top = rounded_edge(padding_edges.y, content_box.y - padding_box.y);
    let right = rounded_edge(padding_edges.right(), content_box.right() - padding_box.right());
    let bottom = rounded_edge(padding_edges.bottom(), content_box.bottom() - padding_box.bottom());
    IntRect::new(left, top, (right - left).max(0), (bottom - top).max(0))
}

fn replaced_content_clip_geometry<O: Observer>(
    recorder: &PaintRecorder<'_, O>,
    paintable: NodeSlotId,
) -> (FloatRect, Option<CornerRadii>) {
    let content_rect = replaced_content_device_rect(recorder, paintable);
    // The clip's corners follow the border's inner curves as the border painter draws them: the border box's radii in
    // device pixels, each inset by the device pixels between the snapped border box and the content box.
    let border_box = recorder
        .converter
        .rounded_device_rect(recorder.border_box_rect(paintable));
    let (left, top) = (content_rect.x - border_box.x, content_rect.y - border_box.y);
    let (right, bottom) = (
        border_box.right() - content_rect.right(),
        border_box.bottom() - content_rect.bottom(),
    );
    let inset = |corner: CornerRadius, horizontal: i32, vertical: i32| CornerRadius {
        horizontal_radius: (corner.horizontal_radius - horizontal).max(0),
        vertical_radius: (corner.vertical_radius - vertical).max(0),
    };
    let corner_radii = Some(border_radii(recorder.source, paintable))
        .filter(|radii| radii.has_any_radius())
        .map(|radii| {
            let outer = radii.corners_unconditionally(&recorder.converter);
            CornerRadii {
                top_left: inset(outer.top_left, left, top),
                top_right: inset(outer.top_right, right, top),
                bottom_right: inset(outer.bottom_right, right, bottom),
                bottom_left: inset(outer.bottom_left, left, bottom),
            }
        })
        .filter(|corner_radii| corner_radii.has_any_radius());
    (content_rect.to_float(), corner_radii)
}

pub(crate) fn get_replaced_box_painting_area<O: Observer>(
    recorder: &mut PaintRecorder<'_, O>,
    paintable: NodeSlotId,
    object_fit: u8,
    content_size: CssPixelSize,
) -> IntRect {
    if content_size.is_empty() {
        return IntRect::default();
    }
    let paintable_rect = recorder.content_box_rect(paintable);
    if paintable_rect.is_empty() {
        return IntRect::default();
    }
    let converter = recorder.converter;

    let css_draw_rect = paintable_geometry::fitted_object_rect(
        recorder.source.node_style_if_live(paintable),
        paintable_rect,
        object_fit,
        content_size,
    );
    // NB: Each edge of the content that reaches an edge of the content box moves with that edge as
    //     replaced_content_device_rect() snaps it — so content that fills the content box fills the snapped rect,
    //     and content placed against an edge keeps its outer row or column inside the content clip.
    let rounded_content_rect = converter.rounded_device_rect(paintable_rect);
    let snapped_content_rect = replaced_content_device_rect(recorder, paintable);
    let shift_if = |reaches_edge: bool, shift: i32| if reaches_edge { shift } else { 0 };
    converter.rounded_device_rect(css_draw_rect).inflated_edges(
        shift_if(
            css_draw_rect.y <= paintable_rect.y,
            rounded_content_rect.y - snapped_content_rect.y,
        ),
        shift_if(
            css_draw_rect.right() >= paintable_rect.right(),
            snapped_content_rect.right() - rounded_content_rect.right(),
        ),
        shift_if(
            css_draw_rect.bottom() >= paintable_rect.bottom(),
            snapped_content_rect.bottom() - rounded_content_rect.bottom(),
        ),
        shift_if(
            css_draw_rect.x <= paintable_rect.x,
            rounded_content_rect.x - snapped_content_rect.x,
        ),
    )
}

pub(crate) fn paint_replaced_image_content<O: Observer>(
    recorder: &mut PaintRecorder<'_, O>,
    paintable: NodeSlotId,
    content: &crate::painting::image_content::ImageContent,
    dest_rect: FloatRect,
    object_size: Option<FloatSize>,
    image_rendering: u8,
) {
    paint_image_content(
        recorder,
        crate::painting::record::vector_images::VectorImageSource::ReplacedContent { owner: paintable },
        content,
        dest_rect,
        object_size,
        image_rendering,
        Blend::NORMAL,
        ForceDarkRole::Foreground,
    );
}

fn replaced_style<O: Observer>(recorder: &PaintRecorder<'_, O>, paintable: NodeSlotId) -> (u8, u8) {
    recorder
        .source
        .node_style_if_live(paintable)
        .map_or((object_fit::FILL, image_rendering::AUTO), |style| {
            (style.misc_layout().object_fit, style.image_rendering())
        })
}

/// The zoom of the content box of a replaced box, which the natural size of its content lacks.
fn effective_zoom<O: Observer>(recorder: &PaintRecorder<'_, O>, paintable: NodeSlotId) -> f32 {
    recorder
        .source
        .node_style_if_live(paintable)
        .map_or(1.0, |style| style.effective_zoom())
}

/// Whether `object_fit` scales the content to the content box whatever its size is. The natural size is best left
/// without the zoom then, as rounding a small zoomed size changes its aspect ratio, or makes it empty.
fn scales_to_content_box(object_fit: u8) -> bool {
    matches!(object_fit, object_fit::FILL | object_fit::CONTAIN | object_fit::COVER)
}

/// The natural size `size` of the content of a replaced box as `object_fit` takes it, with the zoom of the box.
fn zoomed_size<O: Observer>(
    recorder: &PaintRecorder<'_, O>,
    paintable: NodeSlotId,
    object_fit: u8,
    size: CssPixelSize,
) -> CssPixelSize {
    if scales_to_content_box(object_fit) {
        return size;
    }
    let zoom = f64::from(effective_zoom(recorder, paintable));
    CssPixelSize::new(size.width.scaled(zoom), size.height.scaled(zoom))
}

/// Paints the image `facts` describes into the content box of a replaced box, as object-fit and object-position place
/// it.
fn paint_fitted_image<O: Observer>(
    recorder: &mut PaintRecorder<'_, O>,
    paintable: NodeSlotId,
    facts: &ImagePaintFacts,
    object_fit: u8,
    image_rendering: u8,
) {
    let image_rect = recorder.content_box_rect(paintable);
    let image_rect_device_pixels = replaced_content_device_rect(recorder, paintable);
    // https://drafts.csswg.org/css-images/#the-object-fit
    let concrete_object_size = if object_fit == object_fit::FILL
        && matches!(
            facts.content,
            crate::painting::image_content::ImageContent::Vector { .. }
        ) {
        // NB: An SVG image fills the content box with its viewport, even where its natural size is zero in an
        //     axis, which leaves no concrete object size to scale.
        image_rect.size()
    } else {
        let natural_size = if scales_to_content_box(object_fit) && facts.natural.aspect_ratio.is_some() {
            facts.natural.without_empty_size()
        } else {
            facts.natural.zoomed(effective_zoom(recorder, paintable))
        };
        run_default_sizing_algorithm(None, None, &natural_size, image_rect.size())
    };

    if let ImageContent::Captured(image) = &facts.content {
        paint_captured_image(recorder, paintable, facts, image, concrete_object_size, image_rendering);
        return;
    }

    let draw_rect = get_replaced_box_painting_area(recorder, paintable, object_fit, concrete_object_size);
    if !draw_rect.is_empty() {
        let (content_rect, corner_radii) = replaced_content_clip_geometry(recorder, paintable);
        let mut inline_clips = Vec::new();
        if let Some(corner_radii) = corner_radii {
            inline_clips.push(PendingInlineClip::intersecting_rounded_rect(content_rect, corner_radii));
        }
        if !image_rect_device_pixels.contains_rect(draw_rect) {
            inline_clips.push(PendingInlineClip::intersecting_float_rect(content_rect));
        }
        let dest_rect = draw_rect.to_float();
        recorder.record_with_inline_clips(&inline_clips, |recorder| {
            paint_replaced_image_content(
                recorder,
                paintable,
                &facts.content,
                dest_rect,
                (object_fit == object_fit::FILL).then(|| FloatSize {
                    width: image_rect.width.to_float(),
                    height: image_rect.height.to_float(),
                }),
                image_rendering,
            );
        });
    }
}

/// Paints the image `facts` describes, whose content is the captured image `image`, scaled
/// as object-fit scales it to `concrete_object_size` and moved as object-position moves it.
/// https://drafts.csswg.org/css-view-transitions-1/#capture-the-image
fn paint_captured_image<O: Observer>(
    recorder: &mut PaintRecorder<'_, O>,
    paintable: NodeSlotId,
    facts: &ImagePaintFacts,
    image: &ViewTransitionImage,
    concrete_object_size: CssPixelSize,
    image_rendering: u8,
) {
    let (Some(natural_width), Some(natural_height)) = (facts.natural.width, facts.natural.height) else {
        return;
    };
    let content_box = recorder.content_box_rect(paintable);
    // NB: An element whose box is empty in an axis still shows what overflows it, such as floats. There is nothing to
    //     fit in that axis, where the image keeps its scale.
    let object_rect = if concrete_object_size.is_empty() {
        content_box
    } else {
        paintable_geometry::fitted_object_rect(
            recorder.source.node_style_if_live(paintable),
            content_box,
            replaced_style(recorder, paintable).0,
            concrete_object_size,
        )
    };
    let scale = |fitted: CssPixels, natural: CssPixels| {
        if natural > CssPixels::default() {
            fitted.to_double() / natural.to_double()
        } else {
            1.0
        }
    };
    let painted_area = image.painted_area;
    let device_scale = recorder.converter.device_pixels_per_css_pixel();
    let scale_x = scale(object_rect.width, natural_width);
    let scale_y = scale(object_rect.height, natural_height);
    let dest_rect = FloatRect::new(
        ((object_rect.x.to_double() + painted_area.x.to_double() * scale_x) * device_scale) as f32,
        ((object_rect.y.to_double() + painted_area.y.to_double() * scale_y) * device_scale) as f32,
        (painted_area.width.to_double() * scale_x * device_scale) as f32,
        (painted_area.height.to_double() * scale_y * device_scale) as f32,
    );
    if dest_rect.is_empty() {
        return;
    }
    // The image of an element holds its ink overflow too, which only overflow: visible shows outside the box.
    let mut inline_clips = Vec::new();
    let (clips_x, clips_y) = recorder
        .source
        .node_style_if_live(paintable)
        .map_or((false, false), |style| {
            (
                style.overflow_x() != overflow::VISIBLE,
                style.overflow_y() != overflow::VISIBLE,
            )
        });
    if clips_x || clips_y {
        let (content_rect, corner_radii) = replaced_content_clip_geometry(recorder, paintable);
        let mut clip_rect = content_rect;
        if !clips_x {
            (clip_rect.x, clip_rect.width) = (dest_rect.x, dest_rect.width);
        }
        if !clips_y {
            (clip_rect.y, clip_rect.height) = (dest_rect.y, dest_rect.height);
        }
        inline_clips.push(PendingInlineClip::intersecting_float_rect(clip_rect));
        // https://drafts.csswg.org/css-overflow-3/#corner-clipping
        // NB: Rounded corners clip only where both axes do.
        if let Some(corner_radii) = corner_radii.filter(|_| clips_x && clips_y) {
            inline_clips.push(PendingInlineClip::intersecting_rounded_rect(content_rect, corner_radii));
        }
    }
    recorder.record_with_inline_clips(&inline_clips, |recorder| {
        paint_replaced_image_content(recorder, paintable, &facts.content, dest_rect, None, image_rendering);
    });
}

/// The gradient or color image that the image box `paintable` shows, with the style that names it: the one that replaces
/// the contents of its element or pseudo-element, or the `list-style-image` of the marker it is in.
fn generated_gradient<'a, O: Observer>(
    recorder: &PaintRecorder<'a, O>,
    paintable: NodeSlotId,
) -> Option<(ComputedValuesView<'a>, &'a StyleValueData)> {
    use crate::layout::generated_content::{content_replacement_gradient, marker_gradient};
    let source = recorder.source;
    let style = source.node_style_if_live(paintable)?;
    if let Some(gradient) = content_replacement_gradient(style) {
        return Some((style, gradient));
    }
    let parent = source.node_parent_if_live(paintable)?;
    if source.node_kind_if_live(parent) != Some(NodeKind::ListItemMarkerBox) {
        return None;
    }
    let marker = source.node_style_if_live(parent)?;
    marker_gradient(marker).map(|gradient| (marker, gradient))
}

pub(crate) fn paint_image_foreground<O: Observer>(recorder: &mut PaintRecorder<'_, O>, paintable: NodeSlotId) {
    let facts = recorder
        .source
        .replaced_paint_facts(paintable)
        .and_then(|facts| facts.image())
        .unwrap_or_default();
    let (object_fit, image_rendering) = replaced_style(recorder, paintable);
    let image_rect = recorder.content_box_rect(paintable);
    let image_rect_device_pixels = replaced_content_device_rect(recorder, paintable);
    if facts.content != crate::painting::image_content::ImageContent::None {
        paint_fitted_image(recorder, paintable, &facts, object_fit, image_rendering);
    } else if !image_rect_device_pixels.is_empty()
        && let Some((style, gradient)) = generated_gradient(recorder, paintable)
    {
        use super::gradient_resolution::{record_resolved_gradient_fill, resolve_gradient_paint};
        let paint = resolve_gradient_paint(style, gradient, image_rect.size());
        let (content_rect, corner_radii) = replaced_content_clip_geometry(recorder, paintable);
        let clip = corner_radii.map(|radii| PendingInlineClip::intersecting_rounded_rect(content_rect, radii));
        recorder.record_with_inline_clips(clip.as_slice(), |recorder| {
            record_resolved_gradient_fill(
                &mut recorder.recorder,
                recorder.converter,
                &paint,
                image_rect_device_pixels.to_float(),
                Blend::NORMAL,
                ForceDarkRole::Foreground,
            );
        });
    }

    paint_custom_highlight_washes(recorder, paintable, image_rect_device_pixels);

    if recorder.data(paintable).selection_state != 0 {
        let selection_wash_color = recorder.element_selection_style(paintable).facts.wash_color;
        if selection_wash_color.alpha() > 0 {
            let backdrop = recorder
                .source
                .node_style_if_live(paintable)
                .map(|style| libgfx_rust::Color(style.background_color()));
            let previous = recorder.recorder.set_contrast_backdrop(backdrop);
            recorder
                .recorder
                .fill_rect(image_rect_device_pixels, selection_wash_color, ForceDarkRole::Selection);
            recorder.recorder.set_contrast_backdrop(previous);
        }
    }
}

// https://drafts.csswg.org/css-pseudo-4/#highlight-replaced
// [...] for replaced content, the UA should create a semi-transparent wash to coat the content so that it can show
// through the selection. This wash should be of the specified background-color if that is not transparent, else of the
// specified color; however the UA may adjust the alpha channel.
fn paint_custom_highlight_washes<O: Observer>(
    recorder: &mut PaintRecorder<'_, O>,
    paintable: NodeSlotId,
    rect: libgfx_rust::IntRect,
) {
    let Some(layers) = recorder.paint_state.custom_highlights.replaced.get(&paintable).cloned() else {
        return;
    };
    let Some(style) = recorder.source.node_style_if_live(paintable) else {
        return;
    };
    let backdrop = libgfx_rust::Color(style.background_color());
    // https://drafts.csswg.org/css-pseudo-4/#highlight-text
    // [...] currentColor on a highlight pseudo-element’s color property represents the color of the next active
    // highlight pseudo-element layer below, falling back finally to the colors that would otherwise have been
    // used [...].
    let mut current_color = libgfx_rust::Color(style.inherited_text().color);
    for layer in layers {
        let Some(answer) = recorder.custom_highlight_style(paintable, layer) else {
            continue;
        };
        let facts = &answer.facts;
        if !facts.colors_authored {
            continue;
        }
        let color = facts.text_color.get().unwrap_or(current_color);
        current_color = color;
        let background_color = if facts.background_color_is_current_color {
            color
        } else {
            facts.background_color
        };
        let wash_color = if background_color.alpha() > 0 {
            background_color
        } else {
            color
        };
        if wash_color.alpha() == 0 {
            continue;
        }
        let previous = recorder.recorder.set_contrast_backdrop(Some(backdrop));
        recorder.recorder.fill_rect(rect, wash_color, ForceDarkRole::Selection);
        recorder.recorder.set_contrast_backdrop(previous);
    }
}

pub(crate) fn paint_canvas_foreground<O: Observer>(recorder: &mut PaintRecorder<'_, O>, paintable: NodeSlotId) {
    let Some(facts) = recorder.source.replaced_paint_facts(paintable) else {
        return;
    };
    let natural_size = match &facts {
        ReplacedPaintFacts::Image(image) if image.content != crate::painting::image_content::ImageContent::None => {
            CssPixelSize::new(
                image.natural.width.unwrap_or_default(),
                image.natural.height.unwrap_or_default(),
            )
        }
        ReplacedPaintFacts::Canvas(canvas) if canvas.has_content => CssPixelSize::new(
            CssPixels::from_integer(i64::from(canvas.content_width)),
            CssPixels::from_integer(i64::from(canvas.content_height)),
        ),
        _ => return,
    };
    let (object_fit, image_rendering) = replaced_style(recorder, paintable);
    let canvas_rect = replaced_content_device_rect(recorder, paintable);
    let natural_size = zoomed_size(recorder, paintable, object_fit, natural_size);
    let draw_rect = if natural_size.is_empty() {
        canvas_rect
    } else {
        get_replaced_box_painting_area(recorder, paintable, object_fit, natural_size)
    };
    if draw_rect.is_empty() {
        return;
    }
    let (content_rect, corner_radii) = replaced_content_clip_geometry(recorder, paintable);
    let mut inline_clips = Vec::new();
    if let Some(corner_radii) = corner_radii {
        inline_clips.push(PendingInlineClip::intersecting_rounded_rect(content_rect, corner_radii));
    }
    if !canvas_rect.contains_rect(draw_rect) {
        inline_clips.push(PendingInlineClip::intersecting_float_rect(content_rect));
    }
    recorder.record_with_inline_clips(&inline_clips, |recorder| match &facts {
        // AD-HOC: The spec has the canvas take the natural dimensions of its output bitmap. Instead, the canvas keeps
        //         the dimensions its width and height attributes give it, and fits the bitmap using those dimensions.
        //         So, transferring a bitmap never changes the layout of the page.
        //         https://html.spec.whatwg.org/multipage/canvas.html#the-canvas-element
        // FIXME: Composite the output bitmap onto opaque black when the alpha flag of the context is false.
        ReplacedPaintFacts::Image(image) => {
            paint_replaced_image_content(
                recorder,
                paintable,
                &image.content,
                draw_rect.to_float(),
                None,
                image_rendering,
            );
        }
        ReplacedPaintFacts::Canvas(canvas) => {
            let scaling_mode = to_gfx_scaling_mode(
                image_rendering,
                (canvas.content_width, canvas.content_height),
                (draw_rect.width, draw_rect.height),
            );
            recorder
                .recorder
                .draw_canvas(draw_rect, CanvasId(canvas.canvas_id), scaling_mode);
        }
        _ => unreachable!(),
    });
}

pub(crate) fn paint_video_foreground<O: Observer>(recorder: &mut PaintRecorder<'_, O>, paintable: NodeSlotId) {
    let facts = recorder
        .source
        .replaced_paint_facts(paintable)
        .and_then(|facts| facts.video())
        .unwrap_or_default();
    let (object_fit, image_rendering) = replaced_style(recorder, paintable);
    if let VideoPaintFacts::PosterFrame(Some(poster_frame)) = &facts {
        paint_fitted_image(recorder, paintable, poster_frame, object_fit, image_rendering);
        return;
    }
    let video_rect = replaced_content_device_rect(recorder, paintable);
    let (content_rect, corner_radii) = replaced_content_clip_geometry(recorder, paintable);
    let mut inline_clips = vec![PendingInlineClip::intersecting_float_rect(content_rect)];
    if let Some(corner_radii) = corner_radii {
        inline_clips.push(PendingInlineClip::intersecting_rounded_rect(content_rect, corner_radii));
    }
    recorder.record_with_inline_clips(&inline_clips, |recorder| match &facts {
        VideoPaintFacts::VideoFrame(Some(video_frame)) => {
            let src_size = (video_frame.src_width, video_frame.src_height);
            let natural_size = CssPixelSize::new(
                CssPixels::from_integer(src_size.0 as i64),
                CssPixels::from_integer(src_size.1 as i64),
            );
            let natural_size = zoomed_size(recorder, paintable, object_fit, natural_size);
            let dst_rect = get_replaced_box_painting_area(recorder, paintable, object_fit, natural_size);
            if !dst_rect.is_empty() {
                let scaling_mode = to_gfx_scaling_mode(image_rendering, src_size, (dst_rect.width, dst_rect.height));
                recorder
                    .recorder
                    .draw_video_frame(dst_rect, VideoSinkHandle(video_frame.sink_handle), scaling_mode);
            }
        }
        VideoPaintFacts::VideoFrame(None) | VideoPaintFacts::PosterFrame(_) => {}
        VideoPaintFacts::TransparentBlack => {
            recorder
                .recorder
                .fill_rect(video_rect, Color::TRANSPARENT, ForceDarkRole::Background);
        }
    });
}

pub(crate) fn paint_navigable_container_foreground<O: Observer>(
    recorder: &mut PaintRecorder<'_, O>,
    paintable: NodeSlotId,
) {
    let facts = recorder
        .source
        .replaced_paint_facts(paintable)
        .and_then(|facts| facts.navigable_container())
        .unwrap_or_default();
    let Some(composited_context_id) = facts.composited_context_id else {
        return;
    };
    let content_box_rect = recorder.content_box_rect(paintable);
    let absolute_rect = paintable_geometry::fitted_content_navigable_rect(
        recorder.source,
        paintable,
        content_box_rect,
        &facts.natural_size,
    )
    .unwrap_or(content_box_rect);
    let (content_rect, corner_radii) = replaced_content_clip_geometry(recorder, paintable);
    let mut inline_clips = vec![PendingInlineClip::intersecting_float_rect(content_rect)];
    if let Some(corner_radii) = corner_radii {
        inline_clips.push(PendingInlineClip::intersecting_rounded_rect(content_rect, corner_radii));
    }

    let scale = recorder.converter.device_pixels_per_css_pixel();
    let destination_rect = FloatRect::new(
        (absolute_rect.x.to_double() * scale) as f32,
        (absolute_rect.y.to_double() * scale) as f32,
        (absolute_rect.width.to_double() * scale) as f32,
        (absolute_rect.height.to_double() * scale) as f32,
    );
    if let Some(shown_frames) = recorder.inputs.shown_frames.clone() {
        if let Some(frame) = shown_frames.get(&composited_context_id) {
            let image = DrawnImage::Frame(frame.clone());
            recorder.record_with_inline_clips(&inline_clips, |recorder| {
                paint_drawn_image(
                    recorder,
                    &image,
                    destination_rect,
                    image_rendering::AUTO,
                    Blend::NORMAL,
                    ForceDarkRole::None,
                );
            });
        }
        return;
    }
    let child_context_id = CompositorContextId(composited_context_id);
    recorder.record_with_inline_clips(&inline_clips, |recorder| {
        recorder
            .recorder
            .draw_composited_context(destination_rect, child_context_id, ScalingMode::NearestNeighbor);
    });

    // The compositor only reads the metadata outside groups, and a record under ambient clips would count as drawn.
    if destination_rect.is_empty()
        || !recorder.visible_for_hit_testing(paintable)
        || recorder.recorder.is_recording_inside_group()
    {
        return;
    }
    recorder
        .recorder
        .compositor_nested_context_wheel_region(CompositorNestedContextWheelRegion {
            rect: content_rect,
            viewport_rect: destination_rect,
            corner_radii: corner_radii.unwrap_or_default(),
            child_context_id,
        });
}
