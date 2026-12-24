/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::builder::read_command;
use super::canvas_2d::for_each_canvas_2d_command;
use super::commands::{
    Canvas2DClearCanvas, Canvas2DClearRect, Canvas2DClipPath, Canvas2DColorSpace, Canvas2DCompositing,
    Canvas2DDrawCanvas, Canvas2DDrawGlyphRuns, Canvas2DDrawImageFrame, Canvas2DDrawVideoFrame, Canvas2DFillPath,
    Canvas2DGlyphRun, Canvas2DPaint, Canvas2DPaintKind, Canvas2DPatternRepetition, Canvas2DPutImageFrame,
    Canvas2DPutPixels, Canvas2DSetTransform, Canvas2DSolidFillPath, Canvas2DSolidStrokePath, Canvas2DStrokePath,
    CanvasId, ClipMode, DisplayListCommandType, DisplayListDataSpan, DisplayListGlyph, ImageFrameResourceId,
    OptionalColor, OptionalFloatRect, Repeat, ReplayClip, ReplayLayer, VideoSinkHandle,
};
use super::nested_records::span_bytes;
use super::placement::is_finite_rect;
use super::replay::{
    ImageSource, OpaqueSurface, OpaqueVideoFrame, Paint, PaintSource, ReplayPainter, Shape, ValueOfAnyBits,
    rotation_about,
};
use crate::host::{GlyphRunDraw, Gradient, GradientKind, ImageDraw, ImageFrameSource, ImagePattern, Stroke};
use ak::Span;
use libgfx_rust::CompositingAndBlendingOperator as Operator;
use libgfx_rust::path::Path;
use libgfx_rust::{
    AffineTransform, CapStyle, Color, CornerRadii, FloatPoint, FloatRect, IntPoint, IntSize, JoinStyle, ScalingMode,
    WindingRule, affine_to_matrix,
};
use std::borrow::Cow;

const LARGEST_SIGMA_OF_BLURRED_GEOMETRY: f32 = 128.0;

/// The matrix, the clips and the saved states of a 2D canvas, which outlive a tape.
#[derive(Default)]
pub struct Canvas2DState {
    matrix: AffineTransform,
    clips: Vec<ClipOfState>,
    saved_states: Vec<SavedState>,
    /// Whether the painter holds a push for each saved state and one for the current state. It is to be given the state
    /// before it draws otherwise.
    is_on_painter: bool,
}

#[derive(PartialEq)]
struct ClipOfState {
    matrix: AffineTransform,
    path_bytes: Box<[u8]>,
    winding_rule: WindingRule,
}

struct SavedState {
    matrix: AffineTransform,
    clip_count: usize,
}

/// What a canvas writes to its pixels directly, whatever its matrix, clip and compositing.
pub enum Canvas2DPixelWrite<'a> {
    PutImageFrame(ImageFrameResourceId, IntPoint),
    PutPixels {
        pixels: &'a [u32],
        position: IntPoint,
        size: IntSize,
        color_space: Canvas2DColorSpace,
    },
}

/// A draw, and how to find the bounds of what it covers before it is filtered, in the coordinates of the matrix, for the
/// layers that need them. The fill or the stroke of one path reaches each pixel one time only. Glyphs can overlap, and
/// an image has an alpha of its own in each pixel.
struct Draw<'a, Bounds> {
    compositing: &'a Canvas2DCompositing,
    filter: &'a [u8],
    bounds: Bounds,
    is_one_path: bool,
    is_one_glyph: bool,
    is_several_painter_calls: bool,
}

impl<'a, Bounds> Draw<'a, Bounds> {
    fn new(payload: &'a [u8], compositing: &'a Canvas2DCompositing, bounds: Bounds) -> Self {
        Self {
            compositing,
            filter: span_bytes(payload, compositing.filter),
            bounds,
            is_one_path: false,
            is_one_glyph: false,
            is_several_painter_calls: false,
        }
    }

    fn bounds_for_layer<P: ?Sized>(&self, painter: &mut P) -> Option<FloatRect>
    where
        Bounds: Fn(&mut P) -> FloatRect,
    {
        let layers_need_bounds =
            self.compositing.has_shadow || (self.compositing.has_filter && self.compositing.filter_in_bitmap_space);
        layers_need_bounds.then(|| (self.bounds)(painter))
    }
}

fn draw_of_path<'a, P: ?Sized>(
    payload: &'a [u8],
    compositing: &'a Canvas2DCompositing,
    path_bytes: &'a [u8],
    outset: f32,
) -> Draw<'a, impl Fn(&mut P) -> FloatRect + 'a> {
    Draw {
        is_one_path: true,
        ..Draw::new(payload, compositing, move |_: &mut P| {
            let [x, y, width, height] = Path::from_serialized_bytes(path_bytes).bounding_box();
            FloatRect::new(x, y, width, height).inflated(outset * 2.0, outset * 2.0)
        })
    }
}

impl Canvas2DState {
    fn give_to_painter<P: ReplayPainter + ?Sized>(&mut self, painter: &mut P) {
        let mut matrix_of_painter = AffineTransform::identity();
        let mut give_clips_and_matrix = |painter: &mut P, clips: &[ClipOfState], matrix: AffineTransform| {
            let mut give_matrix = |painter: &mut P, matrix: AffineTransform| {
                if std::mem::replace(&mut matrix_of_painter, matrix) != matrix {
                    set_matrix(painter, matrix);
                }
            };
            for clip in clips {
                give_matrix(painter, clip.matrix);
                painter.clip_path_bytes(&clip.path_bytes, clip.winding_rule, ClipMode::Intersect);
            }
            give_matrix(painter, matrix);
        };
        painter.push();
        let mut given_clip_count = 0;
        for saved_state in &self.saved_states {
            let clips = &self.clips[given_clip_count..saved_state.clip_count];
            give_clips_and_matrix(painter, clips, saved_state.matrix);
            given_clip_count = saved_state.clip_count;
            painter.push();
        }
        give_clips_and_matrix(painter, &self.clips[given_clip_count..], self.matrix);
        self.is_on_painter = true;
    }

    fn take_from_painter<P: ReplayPainter + ?Sized>(&mut self, painter: &mut P) {
        if std::mem::take(&mut self.is_on_painter) {
            for _ in 0..=self.saved_states.len() {
                painter.pop();
            }
        }
    }

    /// Plays a tape that passed `validate_canvas_2d_tape`. `held_video_frame` answers the frame that WebContent holds of
    /// a sink under a generation, and `canvas_surface` the surface that holds the content of another canvas, or of this
    /// one, as of the commands played so far.
    pub fn play_tape<P: ReplayPainter + ?Sized>(
        &mut self,
        tape: &[u8],
        painter: &mut P,
        held_video_frame: impl Fn(VideoSinkHandle, u64) -> Option<OpaqueVideoFrame>,
        canvas_surface: impl Fn(CanvasId) -> Option<OpaqueSurface>,
        mut write_pixels: impl FnMut(Canvas2DPixelWrite<'_>),
    ) {
        for_each_canvas_2d_command(tape, |command_type, payload| {
            if !self.is_on_painter {
                self.give_to_painter(painter);
            }
            match command_type {
                DisplayListCommandType::Canvas2DSolidFillPath => {
                    let command: Canvas2DSolidFillPath = read_command(payload);
                    let shape = Shape::Path {
                        bytes: span_bytes(payload, command.path_data),
                        winding_rule: command.winding_rule,
                    };
                    let paint = solid_source_over(command.color, command.global_alpha);
                    painter.fill(&shape, &paint);
                }
                DisplayListCommandType::Canvas2DFillPath => self.fill_path(painter, read_command(payload), payload),
                DisplayListCommandType::Canvas2DSolidStrokePath => {
                    let command: Canvas2DSolidStrokePath = read_command(payload);
                    // NB: A stroke of no thickness would be a hairline.
                    if command.thickness <= 0.0 {
                        return;
                    }
                    let shape = Shape::Path {
                        bytes: span_bytes(payload, command.path_data),
                        winding_rule: WindingRule::Nonzero,
                    };
                    let stroke = Stroke {
                        thickness: command.thickness,
                        cap_style: command.cap_style,
                        join_style: command.join_style,
                        miter_limit: command.miter_limit,
                        dash_array: Span::new(&[]),
                        dash_offset: 0.0,
                    };
                    let paint = solid_source_over(command.color, command.global_alpha);
                    painter.stroke(&shape, &stroke, &paint);
                }
                DisplayListCommandType::Canvas2DStrokePath => self.stroke_path(painter, read_command(payload), payload),
                DisplayListCommandType::Canvas2DDrawGlyphRuns => {
                    self.draw_glyph_runs(painter, read_command(payload), payload);
                }
                DisplayListCommandType::Canvas2DClearRect => {
                    let command: Canvas2DClearRect = read_command(payload);
                    clear_rect(painter, command.rect, command.color);
                }
                DisplayListCommandType::Canvas2DSetTransform => {
                    self.matrix = read_command::<Canvas2DSetTransform>(payload).transform;
                    set_matrix(painter, self.matrix);
                }
                DisplayListCommandType::Canvas2DSave => {
                    painter.push();
                    self.saved_states.push(SavedState {
                        matrix: self.matrix,
                        clip_count: self.clips.len(),
                    });
                }
                DisplayListCommandType::Canvas2DRestore => {
                    if let Some(saved_state) = self.saved_states.pop() {
                        painter.pop();
                        self.matrix = saved_state.matrix;
                        self.clips.truncate(saved_state.clip_count);
                    }
                }
                DisplayListCommandType::Canvas2DClipPath => {
                    let command: Canvas2DClipPath = read_command(payload);
                    let path_bytes = span_bytes(payload, command.path_data);
                    let clip = ClipOfState {
                        matrix: self.matrix,
                        path_bytes: path_bytes.into(),
                        winding_rule: command.winding_rule,
                    };
                    // NB: A script that sets the same clips for each of its frames, without a restore, would otherwise
                    //     have the clips grow without end.
                    if !self.clips.contains(&clip) {
                        painter.clip_path_bytes(path_bytes, command.winding_rule, ClipMode::Intersect);
                        self.clips.push(clip);
                    }
                }
                DisplayListCommandType::Canvas2DReset => {
                    self.take_from_painter(painter);
                    *self = Self::default();
                }
                DisplayListCommandType::Canvas2DDrawImageFrame => {
                    let command: Canvas2DDrawImageFrame = read_command(payload);
                    let source = ImageSource::ImageFrame(ImageFrameSource {
                        id: command.frame_id,
                        ..Default::default()
                    });
                    let draw = canvas_image_draw(command.dst_rect, command.src_rect, command.scaling_mode);
                    self.draw_image(painter, payload, &source, draw, &command.compositing);
                }
                DisplayListCommandType::Canvas2DDrawCanvas => {
                    let command: Canvas2DDrawCanvas = read_command(payload);
                    if let Some(surface) = canvas_surface(command.source_canvas_id) {
                        let source = ImageSource::Canvas(surface);
                        let draw = canvas_image_draw(command.dst_rect, command.src_rect, command.scaling_mode);
                        self.draw_image(painter, payload, &source, draw, &command.compositing);
                    }
                }
                DisplayListCommandType::Canvas2DDrawVideoFrame => {
                    let command: Canvas2DDrawVideoFrame = read_command(payload);
                    let sink_handle = VideoSinkHandle(command.video_sink_handle);
                    if let Some(frame) = held_video_frame(sink_handle, command.generation) {
                        let source = ImageSource::VideoFrame { sink_handle, frame };
                        let draw = canvas_image_draw(command.dst_rect, command.src_rect, command.scaling_mode);
                        self.draw_image(painter, payload, &source, draw, &command.compositing);
                    }
                }
                DisplayListCommandType::Canvas2DClearCanvas => {
                    if !self.clips.is_empty() {
                        self.take_from_painter(painter);
                    }
                    replace_everything_inside_clip(painter, read_command::<Canvas2DClearCanvas>(payload).color);
                }
                DisplayListCommandType::Canvas2DPutImageFrame => {
                    let command: Canvas2DPutImageFrame = read_command(payload);
                    write_pixels(Canvas2DPixelWrite::PutImageFrame(command.frame_id, command.position));
                }
                DisplayListCommandType::Canvas2DPutPixels => {
                    let command: Canvas2DPutPixels = read_command(payload);
                    write_pixels(Canvas2DPixelWrite::PutPixels {
                        pixels: &values_of_span(payload, command.pixels),
                        position: command.position,
                        size: command.size,
                        color_space: command.color_space,
                    });
                }
                _ => {}
            }
        });
    }

    fn fill_path<P: ReplayPainter + ?Sized>(&self, painter: &mut P, command: Canvas2DFillPath, payload: &[u8]) {
        let bytes = span_bytes(payload, command.path_data);
        let draw = draw_of_path(payload, &command.compositing, bytes, 0.0);
        let shape = Shape::Path {
            bytes,
            winding_rule: command.winding_rule,
        };
        with_paint(payload, &command.paint, &command.compositing, |paint| {
            self.draw_with_compositing(painter, &draw, paint, |painter, paint| painter.fill(&shape, paint));
        });
    }

    fn stroke_path<P: ReplayPainter + ?Sized>(&self, painter: &mut P, command: Canvas2DStrokePath, payload: &[u8]) {
        // NB: A stroke of no thickness would be a hairline.
        if command.thickness <= 0.0 {
            return;
        }
        let dash_array = values_of_span::<f32>(payload, command.dash_array);
        let stroke = Stroke {
            thickness: command.thickness,
            cap_style: command.cap_style,
            join_style: command.join_style,
            miter_limit: command.miter_limit,
            dash_array: Span::new(&dash_array),
            dash_offset: command.dash_offset,
        };
        let mut outset = command.thickness / 2.0;
        if command.join_style == JoinStyle::Miter {
            outset *= command.miter_limit.max(1.0);
        }
        if command.cap_style == CapStyle::Square {
            outset = outset.max(command.thickness / 2.0 * std::f32::consts::SQRT_2);
        }
        let bytes = span_bytes(payload, command.path_data);
        let draw = draw_of_path(payload, &command.compositing, bytes, outset);
        let shape = Shape::Path {
            bytes,
            winding_rule: WindingRule::Nonzero,
        };
        with_paint(payload, &command.paint, &command.compositing, |paint| {
            self.draw_with_compositing(painter, &draw, paint, |painter, paint| {
                painter.stroke(&shape, &stroke, paint);
            });
        });
    }

    fn draw_glyph_runs<P: ReplayPainter + ?Sized>(
        &self,
        painter: &mut P,
        command: Canvas2DDrawGlyphRuns,
        payload: &[u8],
    ) {
        let glyphs = values_of_span::<DisplayListGlyph>(payload, command.glyphs);
        let runs = values_of_span::<Canvas2DGlyphRun>(payload, command.runs);
        let glyph_runs = || {
            let mut glyphs_after_run = &glyphs[..];
            runs.iter()
                .map_while(move |run| {
                    let (run_glyphs, rest) = glyphs_after_run.split_at_checked(run.glyph_count as usize)?;
                    glyphs_after_run = rest;
                    Some(GlyphRunDraw {
                        font_id: run.font_id,
                        glyphs: Span::new(run_glyphs),
                        baseline_start: command.translation,
                        scale: 1.0,
                        horizontal_scale: command.horizontal_scale,
                        ..Default::default()
                    })
                })
                .filter(|run| !run.glyphs.as_slice().is_empty())
        };
        let draw = Draw {
            is_one_glyph: glyph_runs().map(|run| run.glyphs.as_slice().len()).sum::<usize>() == 1,
            // NB: The text is one draw, so a filter of the context takes all of its runs at once.
            is_several_painter_calls: glyph_runs().nth(1).is_some(),
            ..Draw::new(payload, &command.compositing, |painter: &mut P| {
                glyph_runs()
                    .map(|run| painter.bounds_of_glyph_run(&run))
                    .fold(FloatRect::default(), FloatRect::united)
            })
        };
        with_paint(payload, &command.paint, &command.compositing, |paint| {
            self.draw_with_compositing(painter, &draw, paint, |painter, paint| {
                for run in glyph_runs() {
                    painter.draw_glyph_run(&run, paint);
                }
            });
        });
    }

    fn draw_image<P: ReplayPainter + ?Sized>(
        &self,
        painter: &mut P,
        payload: &[u8],
        source: &ImageSource,
        image_draw: ImageDraw<'_>,
        compositing: &Canvas2DCompositing,
    ) {
        let draw = Draw::new(payload, compositing, |_: &mut P| image_draw.dst_rect);
        // NB: Only the opacity, the operator and the filter of the paint reach the image.
        let paint = Paint {
            opacity: compositing.global_alpha,
            ..Paint::new(PaintSource::Color(Color::TRANSPARENT))
        };
        // NB: A canvas can be drawn onto itself, and its shadow must not show up in the image drawn after it.
        painter.with_image(source, &mut |painter, image| {
            self.draw_with_compositing(painter, &draw, paint, |painter, paint| {
                let image_draw = ImageDraw {
                    compositing_and_blending_operator: paint.compositing_and_blending_operator,
                    opacity: paint.opacity,
                    filter_bytes: Span::new(paint.filter_bytes),
                    ..image_draw
                };
                painter.draw_image(image, &image_draw);
            });
        });
    }

    // https://html.spec.whatwg.org/multipage/canvas.html#drawing-model
    fn draw_with_compositing<P: ReplayPainter + ?Sized>(
        &self,
        painter: &mut P,
        draw: &Draw<'_, impl Fn(&mut P) -> FloatRect>,
        mut paint: Paint<'_, P::Raster>,
        mut draw_source: impl FnMut(&mut P, &Paint<'_, P::Raster>),
    ) {
        // 5. When shadows are drawn, render the shadow from image B, using the current shadow styles, creating image C.
        // 6. When shadows are drawn, composite C within the clipping region over the current output bitmap using the
        //    current compositing and blending operator.
        if draw.compositing.has_shadow {
            self.draw_shadow(painter, draw, &paint, &mut draw_source);
        }

        // 7. Composite B within the clipping region over the current output bitmap using the current compositing and
        //    blending operator.
        let operator = draw.compositing.compositing_and_blending_operator;
        if !affects_pixels_not_covered_by_source(operator) {
            paint.compositing_and_blending_operator = operator;
            return self.draw_filtered(painter, draw, &paint, &mut draw_source);
        }
        // NB: A draw only touches the pixels that it covers. For the operators that also affect uncovered pixels, the
        //     source is drawn into a transparent layer, which is then composited onto all of the destination inside
        //     the clip.
        painter.push_layer(&ReplayLayer {
            blend_mode: operator,
            ..Default::default()
        });
        self.draw_filtered(painter, draw, &paint, &mut draw_source);
        painter.pop();
    }

    fn draw_shadow<P: ReplayPainter + ?Sized>(
        &self,
        painter: &mut P,
        draw: &Draw<'_, impl Fn(&mut P) -> FloatRect>,
        paint: &Paint<'_, P::Raster>,
        draw_source: &mut impl FnMut(&mut P, &Paint<'_, P::Raster>),
    ) {
        let operator = draw.compositing.compositing_and_blending_operator;
        let shadow = &draw.compositing.shadow;
        // NB: The current transformation matrix affects neither the offset nor the blur of a shadow. A shadow without
        //     blur of one path in one color is the same path in the color of the shadow, moved by the offset of the
        //     shadow. With an offset of whole pixels, the path has the same edges as a layer moved by the offset. With
        //     an operator other than source-over, a pixel that the path covers partly can blend differently from the
        //     same pixel of a layer. A blurred shadow of one path or of one glyph in one color is the same geometry
        //     blurred. The blurs of several glyphs would composite where they meet rather than blur as one shape.
        let is_moved_path = draw.is_one_path
            && shadow.blur == 0.0
            && shadow.offset_x == shadow.offset_x.round()
            && shadow.offset_y == shadow.offset_y.round();
        let is_blurred_geometry = (draw.is_one_path || draw.is_one_glyph)
            && shadow.blur > 0.0
            && shadow.blur / 2.0 <= LARGEST_SIGMA_OF_BLURRED_GEOMETRY;
        match paint.source {
            PaintSource::Color(color)
                if (is_moved_path || is_blurred_geometry)
                    && matches!(operator, Operator::Normal | Operator::SourceOver)
                    && !draw.compositing.has_filter =>
            {
                let mut shadow_matrix = self.matrix;
                shadow_matrix.values[4] += shadow.offset_x;
                shadow_matrix.values[5] += shadow.offset_y;
                set_matrix(painter, shadow_matrix);
                // NB: The shadow takes the alpha of image B, which is the alpha of the paint.
                let shadow_paint = Paint {
                    source: PaintSource::Color(shadow.color),
                    opacity: f32::from(color.alpha()) / 255.0 * paint.opacity,
                    color_glyphs_as_silhouettes: is_blurred_geometry,
                    blur_sigma: if is_blurred_geometry { shadow.blur / 2.0 } else { 0.0 },
                    blur_ignores_matrix: true,
                    ..*paint
                };
                draw_source(painter, &shadow_paint);
                set_matrix(painter, self.matrix);
            }
            _ => {
                // NB: Otherwise the source is drawn into a layer that makes its shadow in the coordinates of the canvas.
                //     A layer without bounds is as large as the clipping region, which makes each draw that casts a
                //     shadow cost as much as a draw that fills the canvas. An operator that also affects the pixels that
                //     the shadow does not cover needs the layer to span the clipping region.
                let content_bounds = (!affects_pixels_not_covered_by_source(operator) && !draw.compositing.has_filter)
                    .then(|| bounds_in_canvas_pixels(self.matrix, draw.bounds_for_layer(painter)))
                    .flatten();
                set_matrix(painter, AffineTransform::identity());
                painter.push_layer(&ReplayLayer {
                    blend_mode: operator,
                    content_bounds: content_bounds.into(),
                    shadow_color: OptionalColor::some(shadow.color),
                    shadow_offset: FloatPoint {
                        x: shadow.offset_x,
                        y: shadow.offset_y,
                    },
                    shadow_sigma: shadow.blur / 2.0,
                    ..Default::default()
                });
                set_matrix(painter, self.matrix);
                self.draw_filtered(painter, draw, paint, draw_source);
                painter.pop();
                set_matrix(painter, self.matrix);
            }
        }
    }

    fn draw_filtered<P: ReplayPainter + ?Sized>(
        &self,
        painter: &mut P,
        draw: &Draw<'_, impl Fn(&mut P) -> FloatRect>,
        paint: &Paint<'_, P::Raster>,
        draw_source: &mut impl FnMut(&mut P, &Paint<'_, P::Raster>),
    ) {
        if !draw.compositing.has_filter {
            return draw_source(painter, paint);
        }
        // https://html.spec.whatwg.org/multipage/canvas.html#filters
        // Filter coordinates are not affected by the current transformation matrix.
        let in_bitmap_space = draw.compositing.filter_in_bitmap_space;
        if !in_bitmap_space && !draw.is_several_painter_calls {
            let filtered_paint = Paint {
                filter_bytes: draw.filter,
                ..*paint
            };
            return draw_source(painter, &filtered_paint);
        }
        let content_bounds = if in_bitmap_space {
            set_matrix(painter, AffineTransform::identity());
            bounds_in_canvas_pixels(self.matrix, draw.bounds_for_layer(painter))
        } else {
            draw.bounds_for_layer(painter).filter(|bounds| is_finite_rect(*bounds))
        };
        painter.push_layer(&ReplayLayer {
            blend_mode: paint.compositing_and_blending_operator,
            filter_bytes: draw.filter.as_ptr(),
            filter_bytes_size: draw.filter.len(),
            content_bounds: content_bounds.into(),
            ..Default::default()
        });
        set_matrix(painter, self.matrix);
        let unfiltered_paint = Paint {
            compositing_and_blending_operator: Operator::Normal,
            ..*paint
        };
        draw_source(painter, &unfiltered_paint);
        painter.pop();
        set_matrix(painter, self.matrix);
    }
}

fn canvas_image_draw(dst_rect: FloatRect, src_rect: FloatRect, scaling_mode: ScalingMode) -> ImageDraw<'static> {
    ImageDraw {
        src_rect: OptionalFloatRect::some(src_rect),
        dst_rect,
        scaling_mode,
        anti_aliased: false,
        ..Default::default()
    }
}

fn solid_source_over<'a, R>(color: Color, global_alpha: f32) -> Paint<'a, R> {
    Paint {
        opacity: global_alpha,
        compositing_and_blending_operator: Operator::SourceOver,
        ..Paint::new(PaintSource::Color(color))
    }
}

fn set_matrix<P: ReplayPainter + ?Sized>(painter: &mut P, matrix: AffineTransform) {
    painter.set_matrix(&affine_to_matrix(matrix));
}

fn clear_rect<P: ReplayPainter + ?Sized>(painter: &mut P, rect: FloatRect, color: Color) {
    painter.push_clip(&ReplayClip {
        rect,
        corner_radii: CornerRadii::default(),
        mode: ClipMode::Intersect,
        anti_aliased: false,
    });
    replace_everything_inside_clip(painter, color);
    painter.pop();
}

fn replace_everything_inside_clip<P: ReplayPainter + ?Sized>(painter: &mut P, color: Color) {
    let paint = Paint {
        compositing_and_blending_operator: Operator::Copy,
        anti_aliased: false,
        ..Paint::new(PaintSource::Color(color))
    };
    painter.fill(&Shape::EverythingInsideClip, &paint);
}

// NB: These operators change the destination even where the source is fully transparent, which makes them affect
//     pixels that the source does not cover.
fn affects_pixels_not_covered_by_source(operator: Operator) -> bool {
    matches!(
        operator,
        Operator::Copy | Operator::SourceIn | Operator::SourceOut | Operator::DestinationIn | Operator::DestinationATop
    )
}

fn bounds_in_canvas_pixels(matrix: AffineTransform, bounds: Option<FloatRect>) -> Option<FloatRect> {
    let bounds = bounds.filter(|bounds| is_finite_rect(*bounds) && matrix.values.iter().all(|v| v.is_finite()))?;
    let rect = matrix.map_rect(bounds);
    // NB: Antialiasing can reach into the pixels around the shape.
    is_finite_rect(rect).then(|| rect.inflated(2.0, 2.0))
}

fn with_paint<R>(
    payload: &[u8],
    style: &Canvas2DPaint,
    compositing: &Canvas2DCompositing,
    draw: impl FnOnce(Paint<'_, R>),
) {
    let colors = values_of_span::<Color>(payload, style.color_stops.colors);
    let positions = values_of_span::<f32>(payload, style.color_stops.positions);
    let gradient = Gradient {
        colors: Span::new(&colors),
        positions: Span::new(&positions),
        ..Default::default()
    };
    let paints_nothing = PaintSource::Color(Color::TRANSPARENT);
    let source = match style.kind {
        Canvas2DPaintKind::Color => PaintSource::Color(style.color),
        Canvas2DPaintKind::Pattern if !style.pattern_has_image => return,
        Canvas2DPaintKind::Pattern => {
            let repeats = |axis| {
                style.pattern_repetition == Canvas2DPatternRepetition::Repeat || style.pattern_repetition == axis
            };
            let pattern = ImagePattern {
                tiles_at_picture_size: true,
                repeat: Repeat {
                    x: repeats(Canvas2DPatternRepetition::RepeatX),
                    y: repeats(Canvas2DPatternRepetition::RepeatY),
                },
                transform: style.pattern_transform,
                // FIXME: Honor the image smoothing quality.
                scaling_mode: if style.pattern_smoothing_disabled {
                    ScalingMode::NearestNeighbor
                } else {
                    ScalingMode::Bilinear
                },
                ..Default::default()
            };
            PaintSource::ImageFramePattern(style.pattern_image_id, pattern)
        }
        // https://html.spec.whatwg.org/multipage/canvas.html#gradients
        // When there are no stops, the gradient is transparent black.
        _ if colors.is_empty() => paints_nothing,
        // https://html.spec.whatwg.org/multipage/canvas.html#dom-context-2d-createlineargradient
        // If x0 = x1 and y0 = y1, then the linear gradient must paint nothing.
        Canvas2DPaintKind::LinearGradient if style.start_point == style.end_point => paints_nothing,
        Canvas2DPaintKind::LinearGradient => PaintSource::Gradient(Gradient {
            start_point: style.start_point,
            end_point: style.end_point,
            ..gradient
        }),
        // https://html.spec.whatwg.org/multipage/canvas.html#dom-context-2d-createradialgradient
        // 1. If x0 = x1 and y0 = y1 and r0 = r1, then the radial gradient must paint nothing. Return.
        Canvas2DPaintKind::RadialGradient
            if style.start_point == style.end_point && style.start_radius == style.end_radius =>
        {
            paints_nothing
        }
        Canvas2DPaintKind::RadialGradient => PaintSource::Gradient(Gradient {
            kind: GradientKind::TwoCircleRadial,
            start_point: style.start_point,
            start_radius: style.start_radius,
            end_point: style.end_point,
            end_radius: style.end_radius,
            ..gradient
        }),
        // NB: The angles of a sweep gradient pick where its colors start and end, and every angle outside of them takes
        //     the color of the nearest end. So the gradient is rotated to its start angle instead.
        Canvas2DPaintKind::ConicGradient => PaintSource::Gradient(Gradient {
            kind: GradientKind::Sweep,
            start_point: style.start_point,
            end_angle: 360.0,
            transform: rotation_about(style.start_point, style.start_angle * 180.0 / std::f32::consts::PI),
            ..gradient
        }),
    };
    draw(Paint {
        opacity: compositing.global_alpha,
        ..Paint::new(source)
    });
}

impl ValueOfAnyBits for Canvas2DGlyphRun {}
impl ValueOfAnyBits for u32 {}

/// The values of an array span, which a tape may hold unaligned.
pub(super) fn values_of_span<T: ValueOfAnyBits + Copy>(payload: &[u8], span: DisplayListDataSpan) -> Cow<'_, [T]> {
    let bytes = span_bytes(payload, span);
    // SAFETY: Any bits are a valid `T`, and `align_to` leaves out the bytes that are not aligned for one.
    let (unaligned_start, values, unaligned_end) = unsafe { bytes.align_to::<T>() };
    if unaligned_start.is_empty() && unaligned_end.is_empty() {
        return Cow::Borrowed(values);
    }
    // SAFETY: The bytes hold whole values, and any bits are a valid `T`.
    let read = |index| unsafe { bytes.as_ptr().cast::<T>().add(index).read_unaligned() };
    Cow::Owned((0..bytes.len() / size_of::<T>()).map(read).collect())
}
