/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! https://html.spec.whatwg.org/multipage/canvas.html#canvasdrawimage

use ak::Utf16String;
use libcompositing_rust::display_list::commands::CanvasId;
use libgfx_rust::image_frame::ImageFrameHandle;
use libgfx_rust::{AffineTransform, FloatRect, IntSize, ScalingMode};

use super::canvas_bitmap::ReadIn;
use super::html_canvas_element::{self, canvas_element};
use super::image_bitmap::ImageBitmap;
use super::offscreen_canvas::OffscreenCanvas;
use crate::bindings::conversions::CppInterface;
use crate::bindings::interface::Ref;
use crate::bindings::world::BrandedCallContext;
use crate::bindings::{Exception, WebIdlResult};
use crate::canvas_2d::canvas::{CanvasImageSourceKind, Usability, capture_video_frame};
use crate::canvas_2d::context::{CanvasKind, ContextState, RenderingContext2D};
use crate::canvas_2d::float;
use crate::web_codecs::video_frame::VideoFrame;

/// The union CanvasImageSource of HTML/Canvas/CanvasDrawImage.idl, whose members the bindings convert.
#[derive(Clone, Copy)]
pub(crate) enum CanvasImageSource {
    HTMLImageElement(CppInterface),
    SVGImageElement(CppInterface),
    HTMLVideoElement(CppInterface),
    HTMLCanvasElement(CppInterface),
    ImageBitmap(Ref<ImageBitmap>),
    OffscreenCanvas(Ref<OffscreenCanvas>),
    VideoFrame(Ref<VideoFrame>),
}

impl CanvasImageSource {
    /// The source and its kind, if it is implemented in C++.
    fn cpp_source(self) -> Option<(CppInterface, CanvasImageSourceKind)> {
        match self {
            Self::HTMLImageElement(source) => Some((source, CanvasImageSourceKind::HTMLImageElement)),
            Self::SVGImageElement(source) => Some((source, CanvasImageSourceKind::SVGImageElement)),
            Self::HTMLVideoElement(source) => Some((source, CanvasImageSourceKind::HTMLVideoElement)),
            Self::VideoFrame(_) | Self::HTMLCanvasElement(_) | Self::ImageBitmap(_) | Self::OffscreenCanvas(_) => None,
        }
    }

    /// https://html.spec.whatwg.org/multipage/canvas.html#check-the-usability-of-the-image-argument
    /// Whether the image is good, or an exception.
    pub(crate) fn check_usability(self) -> WebIdlResult<bool> {
        let usability = match self {
            // HTMLCanvasElement
            Self::HTMLCanvasElement(canvas) => {
                // If image has either a horizontal dimension or a vertical dimension equal to zero, then throw an
                // "InvalidStateError" DOMException.
                if html_canvas_element::unlimited_bitmap_size(&canvas_element(canvas)).is_empty() {
                    Usability::InvalidState(Utf16String::from_ascii(b"Canvas width or height is zero"))
                } else {
                    Usability::Good
                }
            }
            // OffscreenCanvas
            Self::OffscreenCanvas(offscreen_canvas) => {
                // If image has either a horizontal dimension or a vertical dimension equal to zero, then throw an
                // "InvalidStateError" DOMException.
                if offscreen_canvas.has_zero_dimension() {
                    Usability::InvalidState(Utf16String::from_ascii(b"OffscreenCanvas width or height is zero"))
                } else {
                    Usability::Good
                }
            }
            // VideoFrame
            Self::VideoFrame(frame) => {
                // If image's [[Detached]] internal slot value is set to true, then throw an "InvalidStateError"
                // DOMException.
                if frame.is_closed() {
                    Usability::InvalidState(Utf16String::from_ascii(b"Video frame is closed"))
                } else {
                    Usability::Good
                }
            }
            // ImageBitmap
            Self::ImageBitmap(image_bitmap) => {
                if image_bitmap.is_detached() {
                    Usability::InvalidState(Utf16String::from_ascii(b"Image bitmap is detached"))
                } else {
                    Usability::Good
                }
            }
            _ => {
                let (source, kind) = self.cpp_source().expect("the image source is implemented in C++");
                kind.check_usability(source)
            }
        };
        match usability {
            Usability::Good => Ok(true),
            Usability::Bad => Ok(false),
            Usability::InvalidState(message) => Err(Exception::Dom("InvalidStateError", message)),
        }
    }

    /// The width and the height of the image, as the operations that do not take its size use them. An image without a
    /// natural size is sized against the default object size, the size of the canvas it is drawn into.
    pub(crate) fn size(self, default_object_size: IntSize) -> (i32, i32) {
        match self {
            Self::HTMLCanvasElement(canvas) => {
                let size = html_canvas_element::unlimited_bitmap_size(&canvas_element(canvas));
                (size.width, size.height)
            }
            Self::OffscreenCanvas(offscreen_canvas) => {
                let size = offscreen_canvas.bitmap_size();
                (size.width, size.height)
            }
            Self::VideoFrame(frame) => {
                let (width, height) = frame.size();
                (width as i32, height as i32)
            }
            Self::ImageBitmap(image_bitmap) => match image_bitmap.frame() {
                Some(frame) => (frame.width(), frame.height()),
                None => (
                    i32::try_from(image_bitmap.width_of_bitmap()).unwrap_or(i32::MAX),
                    i32::try_from(image_bitmap.height_of_bitmap()).unwrap_or(i32::MAX),
                ),
            },
            _ => {
                let (source, kind) = self.cpp_source().expect("the image source is implemented in C++");
                kind.size(source, default_object_size)
            }
        }
    }

    /// https://html.spec.whatwg.org/multipage/canvas.html#the-image-argument-is-not-origin-clean
    pub(crate) fn is_not_origin_clean(self) -> bool {
        match self {
            // HTMLCanvasElement
            // image's bitmap's origin-clean flag is false.
            Self::HTMLCanvasElement(canvas) => !html_canvas_element::is_origin_clean(&canvas_element(canvas)),
            // OffscreenCanvas
            // image's bitmap's origin-clean flag is false.
            Self::OffscreenCanvas(offscreen_canvas) => !offscreen_canvas.is_origin_clean(),
            // NB: A VideoFrame is only ever made from an image that is origin-clean.
            Self::VideoFrame(_) => false,
            // ImageBitmap
            // image's bitmap's origin-clean flag is false.
            Self::ImageBitmap(image_bitmap) => !image_bitmap.origin_clean(),
            _ => {
                let (source, kind) = self.cpp_source().expect("the image source is implemented in C++");
                kind.is_not_origin_clean(source)
            }
        }
    }

    /// The frame of an image, a canvas or an ImageBitmap, if it has one. A canvas is read back for it, which flushes
    /// the commands of every canvas.
    pub(crate) fn frame(self) -> Option<ImageFrameHandle> {
        match self {
            Self::VideoFrame(frame) => frame.frame(),
            Self::ImageBitmap(image_bitmap) => image_bitmap.frame(),
            Self::HTMLCanvasElement(canvas) => html_canvas_element::presented_frame(&canvas_element(canvas)),
            Self::OffscreenCanvas(offscreen_canvas) => offscreen_canvas.frame(ReadIn::ColorSpaceOfContext),
            Self::HTMLVideoElement(_) => unreachable!("a video is drawn by its frames, which it holds"),
            _ => {
                let (source, kind) = self.cpp_source().expect("the image source is implemented in C++");
                kind.frame(source)
            }
        }
    }

    /// The frame to paint the source rectangle of the image from, and that rectangle in the frame's pixels. A vector
    /// image is rasterized at the size it is painted at, so that it stays sharp when it is scaled up.
    fn frame_for_painting(
        self,
        source_rect: FloatRect,
        destination_rect: FloatRect,
        transform: AffineTransform,
        canvas_size: IntSize,
    ) -> Option<(ImageFrameHandle, FloatRect)> {
        let (Self::HTMLImageElement(source) | Self::SVGImageElement(source)) = self else {
            return self.frame().map(|frame| (frame, source_rect));
        };
        let kind = self.cpp_source().expect("an image element is implemented in C++").1;
        let (natural_width, natural_height) = kind.size(source, canvas_size);
        if natural_width <= 0 || natural_height <= 0 {
            return kind.frame(source).map(|frame| (frame, source_rect));
        }
        let scale_x = destination_rect.width / source_rect.width * transform.x_scale();
        let scale_y = destination_rect.height / source_rect.height * transform.y_scale();
        if scale_x <= 1.0 && scale_y <= 1.0 {
            // A vector image without a natural size has no frame of its own, so it's rasterized at the size it's drawn
            // from.
            return kind
                .frame_rasterized_at(source, natural_width, natural_height, true)
                .map(|(frame, _)| (frame, source_rect));
        }

        // The image is rasterized at one scale in both directions, as the vector image would be fitted into a raster of
        // another aspect ratio rather than stretched. The raster is capped at the canvas's size, so that painting a
        // small part of an image enlarged can't allocate a raster much larger than the canvas.
        let scale = scale_x
            .max(scale_y)
            .min(canvas_size.width.max(natural_width) as f32 / natural_width as f32)
            .min(canvas_size.height.max(natural_height) as f32 / natural_height as f32);
        let raster_width = (natural_width as f32 * scale).ceil() as i32;
        let raster_height = (natural_height as f32 * scale).ceil() as i32;
        let (frame, rasterized) = kind.frame_rasterized_at(source, raster_width, raster_height, true)?;
        if !rasterized {
            return Some((frame, source_rect));
        }

        let frame_scale_x = frame.width() as f32 / natural_width as f32;
        let frame_scale_y = frame.height() as f32 / natural_height as f32;
        let frame_source_rect = FloatRect::new(
            source_rect.x * frame_scale_x,
            source_rect.y * frame_scale_y,
            source_rect.width * frame_scale_x,
            source_rect.height * frame_scale_y,
        );
        Some((frame, frame_source_rect))
    }
}

impl ContextState {
    /// 4.12.5.1.15 Drawing images, https://html.spec.whatwg.org/multipage/canvas.html#drawing-images
    #[allow(clippy::too_many_arguments, reason = "the arguments of drawImage()")]
    pub(crate) fn draw_image_internal(
        &self,
        image: CanvasImageSource,
        mut source_x: f32,
        mut source_y: f32,
        mut source_width: f32,
        mut source_height: f32,
        mut destination_x: f32,
        mut destination_y: f32,
        mut destination_width: f32,
        mut destination_height: f32,
    ) -> WebIdlResult<()> {
        // 1. If any of the arguments are infinite or NaN, then return.
        let arguments = [
            source_x,
            source_y,
            source_width,
            source_height,
            destination_x,
            destination_y,
            destination_width,
            destination_height,
        ];
        if !arguments.iter().all(|argument| argument.is_finite()) {
            return Ok(());
        }

        // 2. Let usability be the result of checking the usability of image.
        // 3. If usability is bad, then return (without drawing anything).
        if !image.check_usability()? {
            return Ok(());
        }

        // 4. Establish the source and destination rectangles as follows:
        //    If not specified, the dw and dh arguments must default to the values of sw and sh, interpreted such that
        //    one CSS pixel in the image is treated as one unit in the output bitmap's coordinate space.
        //    If the sx, sy, sw, and sh arguments are omitted, then they must default to 0, 0, the image's natural
        //    width in image pixels, and the image's natural height in image pixels, respectively.
        //    If the image has no natural dimensions, then the concrete object size must be used instead, as
        //    determined using the CSS "Concrete Object Size Resolution" algorithm, with the specified size having
        //    neither a definite width nor height, nor any additional constraints, the object's natural properties
        //    being those of the image argument, and the default object size being the size of the output bitmap.
        // NOTE: Implemented in drawImage() overloads
        if source_width < 0.0 {
            source_x += source_width;
            source_width = source_width.abs();
        }
        if source_height < 0.0 {
            source_y += source_height;
            source_height = source_height.abs();
        }
        if destination_width < 0.0 {
            destination_x += destination_width;
            destination_width = destination_width.abs();
        }
        if destination_height < 0.0 {
            destination_y += destination_height;
            destination_height = destination_height.abs();
        }

        //    The source rectangle is the rectangle whose corners are the four points (sx, sy), (sx+sw, sy),
        //    (sx+sw, sy+sh), (sx, sy+sh).
        let source_rect = FloatRect::new(source_x, source_y, source_width, source_height);
        //    The destination rectangle is the rectangle whose corners are the four points (dx, dy), (dx+dw, dy),
        //    (dx+dw, dy+dh), (dx, dy+dh).
        let destination_rect = FloatRect::new(destination_x, destination_y, destination_width, destination_height);
        // FIXME: When the source rectangle is outside the source image, the source rectangle must be clipped to the
        //        source image and the destination rectangle must be clipped in the same proportion.

        // 5. If one of the sw or sh arguments is zero, then return. Nothing is painted.
        if source_width == 0.0 || source_height == 0.0 {
            return Ok(());
        }

        // 6. Paint the region of the image argument specified by the source rectangle on the region of the rendering
        //    context's output bitmap specified by the destination rectangle, after applying the current
        //    transformation matrix to the destination rectangle.
        let scaling_mode = if self.drawing_state().image_smoothing_enabled {
            // FIXME: Honor the image smoothing quality.
            ScalingMode::BilinearMipmap
        } else {
            ScalingMode::NearestNeighbor
        };

        // 7. If image is not origin-clean, then set the CanvasRenderingContext2D's origin-clean flag to false.
        let update_origin_clean = || {
            if image.is_not_origin_clean() {
                self.set_origin_clean(false);
            }
        };

        // A canvas is drawn by its id. A 2D source needs no eager synchronization: its recorded commands precede this
        // DrawCanvas in the shared ordered stream, so the replay sees them by construction. WebGL frames are presented
        // by a separate message and the source's registry surface is its live drawing buffer, so the source is
        // presented now and the DrawCanvas is flushed right after it, before a later WebGL frame can overtake the
        // reference.
        let source_canvas_id = match image {
            CanvasImageSource::HTMLCanvasElement(source) => {
                html_canvas_element::canvas_id_to_draw(&canvas_element(source))
            }
            CanvasImageSource::OffscreenCanvas(source) => source.canvas_id_of_2d_context().map(|id| (id, true)),
            _ => None,
        };
        {
            if let Some((source_canvas_id, source_is_2d)) = source_canvas_id {
                if self.recorder_is_ready() {
                    let state = self.drawing_state();
                    self.record_draw(&state, |recorder, compositing| {
                        recorder.draw_canvas(
                            CanvasId(source_canvas_id),
                            destination_rect,
                            source_rect,
                            scaling_mode,
                            compositing,
                        );
                    });
                    drop(state);
                    self.did_draw();
                    if !source_is_2d {
                        self.record(|recorder| recorder.flush());
                    }
                }
                update_origin_clean();
                return Ok(());
            }
        }

        let held_frame = match image {
            CanvasImageSource::HTMLVideoElement(video) => capture_video_frame(video),
            CanvasImageSource::VideoFrame(frame) => frame.held_frame(),
            _ => None,
        };
        if let Some(hold) = held_frame {
            if self.recorder_is_ready() {
                let state = self.drawing_state();
                self.record_draw(&state, |recorder, compositing| {
                    recorder.draw_video_frame(
                        &hold,
                        hold.sink_handle().0,
                        hold.generation(),
                        destination_rect,
                        source_rect,
                        scaling_mode,
                        compositing,
                    );
                });
                drop(state);
                self.did_draw();
            }
            update_origin_clean();
            return Ok(());
        }

        if matches!(image, CanvasImageSource::HTMLVideoElement(_)) {
            return Ok(());
        }

        let transform = self.drawing_state().transform;
        let Some((frame, source_rect)) =
            image.frame_for_painting(source_rect, destination_rect, transform, self.size())
        else {
            return Ok(());
        };

        // NOTE: Reading a canvas back for its frame may flush the shared command stream, so the recorder is readied
        //       only afterwards.
        if self.recorder_is_ready() {
            let state = self.drawing_state();
            self.record_draw(&state, |recorder, compositing| {
                recorder.draw_image_frame(&frame, destination_rect, source_rect, scaling_mode, compositing);
            });
            drop(state);
            self.did_draw();
        }

        // 7. If image is not origin-clean, then set the CanvasRenderingContext2D's origin-clean flag to false.
        update_origin_clean();

        Ok(())
    }
}

impl<K: CanvasKind> RenderingContext2D<K> {
    /// https://html.spec.whatwg.org/multipage/canvas.html#dom-context-2d-drawimage
    pub(crate) fn draw_image(
        &self,
        _: &BrandedCallContext<'_>,
        image: CanvasImageSource,
        dx: f64,
        dy: f64,
    ) -> WebIdlResult<()> {
        // If not specified, the dw and dh arguments must default to the values of sw and sh, interpreted such that one
        // CSS pixel in the image is treated as one unit in the output bitmap's coordinate space.
        // If the sx, sy, sw, and sh arguments are omitted, then they must default to 0, 0, the image's natural
        // width in image pixels, and the image's natural height in image pixels, respectively.
        let (dx, dy) = (float(dx), float(dy));
        let (width, height) = image.size(self.size());
        let (width, height) = (int_to_float(width), int_to_float(height));
        self.draw_image_internal(image, 0.0, 0.0, width, height, dx, dy, width, height)
    }

    /// https://html.spec.whatwg.org/multipage/canvas.html#dom-context-2d-drawimage
    #[allow(clippy::too_many_arguments, reason = "the arguments of drawImage()")]
    pub(crate) fn draw_image_with_size(
        &self,
        _: &BrandedCallContext<'_>,
        image: CanvasImageSource,
        dx: f64,
        dy: f64,
        dw: f64,
        dh: f64,
    ) -> WebIdlResult<()> {
        // If the sx, sy, sw, and sh arguments are omitted, then they must default to 0, 0, the image's natural
        // width in image pixels, and the image's natural height in image pixels, respectively.
        let (dx, dy, dw, dh) = (float(dx), float(dy), float(dw), float(dh));
        let (width, height) = image.size(self.size());
        let (width, height) = (int_to_float(width), int_to_float(height));
        self.draw_image_internal(image, 0.0, 0.0, width, height, dx, dy, dw, dh)
    }

    /// https://html.spec.whatwg.org/multipage/canvas.html#dom-context-2d-drawimage
    #[allow(clippy::too_many_arguments, reason = "the arguments of drawImage()")]
    pub(crate) fn draw_image_with_source_rectangle(
        &self,
        _: &BrandedCallContext<'_>,
        image: CanvasImageSource,
        sx: f64,
        sy: f64,
        sw: f64,
        sh: f64,
        dx: f64,
        dy: f64,
        dw: f64,
        dh: f64,
    ) -> WebIdlResult<()> {
        self.draw_image_internal(
            image,
            float(sx),
            float(sy),
            float(sw),
            float(sh),
            float(dx),
            float(dy),
            float(dw),
            float(dh),
        )
    }
}

#[allow(
    clippy::cast_precision_loss,
    reason = "a size of an image becomes a float, as the C++ had it"
)]
fn int_to_float(value: i32) -> f32 {
    value as f32
}
