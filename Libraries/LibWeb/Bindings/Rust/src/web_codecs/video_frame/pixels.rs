/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::bindings::environment_settings_object::settings_object_of_realm;
use crate::canvas_2d::canvas::{create_transport_for_settings_object, image_frame_from_pixels};
use crate::html::image_bitmap::frame_is_srgb;
use VideoPixelFormat::*;
use libcompositing_rust::display_list::canvas_2d::Compositing;
use libcompositing_rust::display_list::canvas_2d_recorder::{AlphaType, ColorSpace, Recorder};
use libgfx_rust::{FloatRect, IntRect, ScalingMode};

pub(super) enum FrameBytes {
    Owned(Vec<u8>),
    Shared(SharedBytes),
}

impl FrameBytes {
    pub(super) fn as_slice(&self) -> &[u8] {
        match self {
            Self::Owned(bytes) => bytes,
            Self::Shared(bytes) => bytes.as_slice(),
        }
    }

    pub(super) fn share(&self) -> Option<SharedBytes> {
        match self {
            Self::Owned(bytes) => SharedBytes::copy_of(bytes),
            Self::Shared(bytes) => bytes.share(),
        }
    }
}

impl Picture {
    fn read_back_planes(&self, color_space: ColorSpace) -> WebIdlResult<ImageFrameHandle> {
        let transport = Self::transport().ok_or_else(unavailable)?;
        let hold = self.hold_in(&transport).ok_or_else(unavailable)?;
        crate::html::canvas_pattern::read_back_held_frame(
            transport,
            &hold,
            self.coded.w as i32,
            self.coded.h as i32,
            color_space,
            AlphaType::Unpremultiplied,
        )
        .ok_or_else(unavailable)
    }

    pub(super) fn snapshot(cx: &BrandedCallContext<'_>, frame: &ImageFrameHandle) -> WebIdlResult<Self> {
        if frame_is_srgb(frame) {
            return Self::snapshot_rgb(frame);
        }

        let settings = settings_object_of_realm(cx.vm(), cx.realm());
        let transport = create_transport_for_settings_object(&settings).ok_or_else(unavailable)?;
        let mut recorder = Recorder::new(transport);
        if !recorder.create_context(frame.size(), true, true, ColorSpace::Srgb) {
            return Err(unavailable());
        }
        let rect = FloatRect::new(0.0, 0.0, frame.width() as f32, frame.height() as f32);
        recorder.draw_image_frame(frame, rect, rect, ScalingMode::NearestNeighbor, &Compositing::default());
        recorder.flush();
        let pixels = recorder.read_back_pixels(
            IntRect::new(0, 0, frame.width(), frame.height()),
            AlphaType::Unpremultiplied,
            ColorSpace::Srgb,
        );
        recorder.destroy_context();
        Self::snapshot_rgb(&pixels.ok_or_else(unavailable)?)
    }

    pub(super) fn snapshot_rgb(frame: &ImageFrameHandle) -> WebIdlResult<Self> {
        let coded = Rect::full(frame.width() as u32, frame.height() as u32)?;
        let format = match frame.bitmap_format_value() {
            1 => BGRX,
            2 => BGRA,
            3 => RGBX,
            4 => RGBA,
            _ => return Err(unsupported()),
        };
        let layout = Layout::new(coded, format, None)?;
        // SAFETY: The handle keeps the immutable bitmap mapped for the duration of the copy.
        let source = unsafe { ak::slice_from_raw_parts(frame.pixels().as_ptr(), frame.size_in_bytes()) };
        let pitch = coded.w as usize * 4;
        let unpremultiply = frame.alpha_type_value() == 0 && format != format.opaque();
        let buffer = if frame.pitch() == pitch && !unpremultiply {
            let pixels = source.get(..layout.size as usize).ok_or_else(invalid)?;
            FrameBytes::Shared(SharedBytes::copy_of(pixels).ok_or_else(unavailable)?)
        } else {
            let mut bytes = layout.allocate()?;
            for (row, dst) in bytes.chunks_exact_mut(pitch).enumerate() {
                let start = row.checked_mul(frame.pitch()).ok_or_else(invalid)?;
                let end = start.checked_add(dst.len()).ok_or_else(invalid)?;
                dst.copy_from_slice(source.get(start..end).ok_or_else(invalid)?);
            }
            if unpremultiply {
                for pixel in bytes.as_chunks_mut::<4>().0 {
                    let alpha = u32::from(pixel[3]);
                    if alpha != 0 && alpha != 255 {
                        for channel in &mut pixel[..3] {
                            *channel = ((u32::from(*channel) * 255 + alpha / 2) / alpha).min(255) as u8;
                        }
                    }
                }
            }
            FrameBytes::Owned(bytes)
        };
        Ok(Self {
            buffer: Rc::new(buffer),
            format,
            coded,
            visible: coded,
            display: (coded.w, coded.h),
            turns: 0,
            flip: false,
            planar: None,
            color: pick_color_space(None, format),
            metadata: VideoFrameMetadata::default(),
        })
    }

    pub(super) fn discard_alpha(&mut self) -> WebIdlResult<()> {
        let opaque = self.format.opaque();
        if !opaque.rgb() && opaque != self.format {
            self.planar = self.planar.as_ref().map(|planes| planes::Planar::new(planes.color));
            let size = Layout::new(self.coded, opaque, None)?.size as usize;
            self.buffer = Rc::new(FrameBytes::Shared(
                SharedBytes::copy_of(&self.buffer.as_slice()[..size]).ok_or_else(unavailable)?,
            ));
        }
        self.format = opaque;
        Ok(())
    }

    // https://w3c.github.io/webcodecs/#dom-videoframe-copyto
    pub(super) fn copy(
        &self,
        rect: Rect,
        format: VideoPixelFormat,
        dst: &Layout,
        color: Option<PredefinedColorSpace>,
        write: &mut dyn FnMut(usize, &[u8]),
    ) -> WebIdlResult<()> {
        // 1. Let resource be the media resource referenced by [[resource reference]].
        // 2. Let numPlanes be the number of planes as defined by [[format]].
        // 3. Let planeIndex be 0.
        let src = Layout::new(self.coded, self.format, None)?;
        let bytes = self.buffer.as_slice();
        if !format.rgb() || (format == self.format && format != format.opaque() && color.is_none()) {
            // 4. While planeIndex is less than combinedLayout's numPlanes:
            for (input, output) in src.planes.iter().zip(&dst.planes) {
                // 1. Let sourceStride be the stride of the plane in resource as identified by planeIndex.
                // 2. Let computedLayout be the computed plane layout in combinedLayout's computedLayouts at the
                //    position of planeIndex
                // 3. Let sourceOffset be the product of multiplying computedLayout's sourceTop by sourceStride
                // 4. Add computedLayout's sourceLeftBytes to sourceOffset.
                let offset = input.sample(rect.x, rect.y);
                // 5. Let destinationOffset be computedLayout's destinationOffset.
                // 6. Let rowBytes be computedLayout's sourceWidthBytes.
                // 7. Let layout be a new PlaneLayout, with offset set to destinationOffset and stride set to rowBytes.
                // AD-HOC: Report the destination stride instead of rowBytes so callers can locate rows with padding.
                // 8. Let row be 0.
                // 9. While row is less than computedLayout's sourceHeight:
                for row in 0..output.rows {
                    // 1. Copy rowBytes bytes from resource starting at sourceOffset to destination starting at
                    //    destinationOffset.
                    // 2. Increment sourceOffset by sourceStride.
                    // 3. Increment destinationOffset by computedLayout's destinationStride.
                    // 4. Increment row by 1.
                    let start = offset + (row * input.layout.stride) as usize;
                    write(output.start(row), &bytes[start..start + output.row_bytes as usize]);
                }
                // 10. Increment planeIndex by 1.
                // 11. Append layout to planeLayouts.
            }
            return Ok(());
        }
        // https://w3c.github.io/webcodecs/#videoframe-convert-to-rgb-frame
        // 1. This algorithm MUST be called only if format is equal to one of RGBA, RGBX, BGRA, BGRX.
        // 2. Let convertedFrame be a new VideoFrame, constructed as follows:
        //     1. Assign false to [[Detached]].
        //     2. Assign format to [[format]].
        //     3. Let width be frame's [[visible width]].
        //     4. Let height be frame's [[visible height]].
        //     5. Assign width, height, 0, 0, width, height, width, and height to [[coded width]], [[coded height]],
        //        [[visible left]], [[visible top]], [[visible width]], and [[visible height]] respectively.
        //     6. Assign frame's [[duration]] and frame's [[timestamp]] to [[duration]] and [[timestamp]] respectively.
        //     7. Assign the result of running the Convert PredefinedColorSpace to VideoColorSpace algorithm with
        //        colorSpace to [[color space]].
        // https://w3c.github.io/webcodecs/#convert-predefinedcolorspace-to-videocolorspace
        // 1. Assert: colorSpace is equal to one of srgb or display-p3.
        // 2. If colorSpace is equal to srgb return a new instance of the sRGB Color Space
        // 3. If colorSpace is equal to display-p3 return a new instance of the Display P3 Color Space
        //     8. Let resource be a new media resource containing the result of conversion of media resource referenced
        //        by frame's [[resource reference]] into a color space and pixel format specified by [[color space]] and
        //        [[format]] respectively.
        //     9. Assign the reference to resource to [[resource reference]]
        // 3. Return convertedFrame.
        if !self.format.rgb() {
            let target = if color == Some(PredefinedColorSpace::DisplayP3) {
                ColorSpace::DisplayP3
            } else {
                ColorSpace::Srgb
            };
            let rgb = Self::snapshot_rgb(&self.read_back_planes(target)?)?;
            return rgb.copy(rect, format, dst, None, write);
        }
        let mut row = vec![0; rect.w as usize * 4];
        for y in 0..rect.h {
            for x in 0..rect.w {
                let mut rgba = self.rgba(&src, bytes, rect.x + x, rect.y + y);
                if color == Some(PredefinedColorSpace::DisplayP3) {
                    to_display_p3(&mut rgba);
                }
                if matches!(format, BGRA | BGRX) {
                    rgba.swap(0, 2);
                }
                if matches!(format, RGBX | BGRX) {
                    rgba[3] = 255;
                }
                row[(x * 4) as usize..(x * 4 + 4) as usize].copy_from_slice(&rgba);
            }
            write(dst.planes[0].start(y), &row);
        }
        Ok(())
    }

    // FIXME: Apply the source transfer function and primaries of RGB frames when converting to sRGB.
    fn rgba(&self, layout: &Layout, bytes: &[u8], x: u32, y: u32) -> [u8; 4] {
        let start = layout.planes[0].sample(x, y);
        let mut pixel = [bytes[start], bytes[start + 1], bytes[start + 2], bytes[start + 3]];
        if matches!(self.format, BGRA | BGRX) {
            pixel.swap(0, 2);
        }
        if matches!(self.format, RGBX | BGRX) {
            pixel[3] = 255;
        }
        pixel
    }

    // https://w3c.github.io/webcodecs/#videoframe-rendering
    pub(super) fn render(&self) -> WebIdlResult<ImageFrameHandle> {
        let (width, height) = self.display_size();
        let bytes = self.buffer.as_slice();
        let direct = !self.flip
            && self.turns == 0
            && self.visible == self.coded
            && (width, height) == (self.coded.w, self.coded.h);
        if !self.format.rgb() {
            let frame = self.read_back_planes(ColorSpace::Srgb)?;
            if direct {
                return Ok(frame);
            }
            let mut rgb = Self::snapshot_rgb(&frame)?;
            rgb.visible = self.visible;
            rgb.display = self.display;
            rgb.turns = self.turns;
            rgb.flip = self.flip;
            return rgb.render();
        }
        if direct && self.format == RGBA {
            return image_from_rgba(bytes, width, height);
        }
        let dst = Layout::new(Rect::full(width, height)?, RGBA, None)?;
        let mut pixels = dst.allocate()?;
        if direct {
            let swap = matches!(self.format, BGRA | BGRX);
            let opaque = matches!(self.format, RGBX | BGRX);
            for (dst, src) in pixels.as_chunks_mut::<4>().0.iter_mut().zip(bytes.as_chunks::<4>().0) {
                *dst = *src;
                if swap {
                    dst.swap(0, 2);
                }
                if opaque {
                    dst[3] = 255;
                }
            }
            return image_from_rgba(&pixels, width, height);
        }
        let src = Layout::new(self.coded, self.format, None)?;
        let scale = |position: u32, length: u32, size: u32| {
            ((2 * u64::from(position) + 1) * u64::from(length) / (2 * u64::from(size))) as u32
        };
        for y in 0..height {
            for x in 0..width {
                let dx = if self.flip { width - 1 - x } else { x };
                let (sx, sy) = match self.turns {
                    1 => (y, width - 1 - dx),
                    2 => (width - 1 - dx, height - 1 - y),
                    3 => (height - 1 - y, dx),
                    _ => (dx, y),
                };
                let sx = self.visible.x + scale(sx, self.visible.w, self.display.0);
                let sy = self.visible.y + scale(sy, self.visible.h, self.display.1);
                let start = dst.planes[0].sample(x, y);
                pixels[start..start + 4].copy_from_slice(&self.rgba(&src, bytes, sx, sy));
            }
        }
        image_from_rgba(&pixels, width, height)
    }
}

fn image_from_rgba(pixels: &[u8], width: u32, height: u32) -> WebIdlResult<ImageFrameHandle> {
    let storage = core::ptr::NonNull::from(pixels.first().ok_or_else(unavailable)?);
    // SAFETY: The validated layout contains height complete rows of unpremultiplied RGBA, copied before returning.
    unsafe {
        image_frame_from_pixels(
            storage,
            width as usize * 4,
            width as i32,
            height as i32,
            ColorSpace::Srgb,
        )
    }
    .ok_or_else(unavailable)
}

// https://www.w3.org/TR/css-color-4/#color-conversion-code
fn to_display_p3(pixel: &mut [u8; 4]) {
    let linear = |value: u8| {
        let c = f32::from(value) / 255.0;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ak::math::pow((c + 0.055) / 1.055, 2.4)
        }
    };
    let encode = |c: f32| {
        let c = if c <= 0.0031308 {
            c * 12.92
        } else {
            1.055 * ak::math::pow(c, 1.0 / 2.4) - 0.055
        };
        (c * 255.0).round() as u8
    };
    let (r, g, b) = (linear(pixel[0]), linear(pixel[1]), linear(pixel[2]));
    pixel[0] = encode(0.822462 * r + 0.177538 * g);
    pixel[1] = encode(0.033194 * r + 0.966806 * g);
    pixel[2] = encode(0.017083 * r + 0.072397 * g + 0.91052 * b);
}
