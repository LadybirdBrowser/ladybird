/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! https://w3c.github.io/webcodecs/#videoframe-interface

mod layout;
mod pixels;
mod planes;
mod serialization;

use super::video_color_space::*;
use crate::bindings::conversions::BufferSource;
use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;
#[cfg(web_idl_bindings)]
use crate::bindings::world::{self, StoredPromise};
use crate::bindings::{Exception, WebIdlResult};
use crate::canvas_2d::canvas::{CanvasImageSourceKind, capture_video_frame_and_media_time, video_transport};
use crate::file_api::blob::SharedBytes;
use crate::geometry::dom_rect_read_only::{DOMRectInit, DOMRectReadOnly};
use crate::html::canvas_draw_image::CanvasImageSource;
use crate::html::canvas_pattern::read_back_video_frame;
use crate::html::html_media_element;
use crate::html::predefined_color_space::PredefinedColorSpace;
use crate::webidl::buffers::{AllowSharedBufferSource, ArrayBufferTransferList, validate_transfer_list};
use layout::{Layout, Rect};
use libgfx_rust::image_frame::ImageFrameHandle;
use libjs_rust::api::{Trace, detach_array_buffer};
use libmedia_rust::limits::video_frame_exceeds_limits;
use libweb_rust::dom::node_class::NodeClassId;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

#[derive(Clone, Copy, Eq, PartialEq)]
pub(crate) enum AlphaOption {
    Keep,
    Discard,
}

#[derive(Clone, Copy, Eq, PartialEq, libipc_rust::wire::Encode, libipc_rust::wire::Decode)]
#[allow(clippy::upper_case_acronyms, reason = "the pixel format names in WebIDL")]
pub(crate) enum VideoPixelFormat {
    I420,
    I420P10,
    I420P12,
    I420A,
    I420AP10,
    I420AP12,
    I422,
    I422P10,
    I422P12,
    I422A,
    I422AP10,
    I422AP12,
    I444,
    I444P10,
    I444P12,
    I444A,
    I444AP10,
    I444AP12,
    NV12,
    RGBA,
    RGBX,
    BGRA,
    BGRX,
}

#[derive(Clone, Copy, Default)]
pub(crate) struct VideoFrameMetadata {}

pub(crate) struct VideoFrameInit {
    pub(crate) timestamp: Option<i64>,
    pub(crate) duration: Option<u64>,
    pub(crate) alpha: AlphaOption,
    pub(crate) visible_rect: Option<DOMRectInit>,
    pub(crate) rotation: f64,
    pub(crate) flip: bool,
    pub(crate) display_width: Option<u32>,
    pub(crate) display_height: Option<u32>,
    pub(crate) metadata: Option<VideoFrameMetadata>,
}

pub(crate) struct VideoFrameBufferInit<'vm> {
    pub(crate) format: VideoPixelFormat,
    pub(crate) coded_width: u32,
    pub(crate) coded_height: u32,
    pub(crate) timestamp: i64,
    pub(crate) duration: Option<u64>,
    pub(crate) layout: Option<Vec<PlaneLayout>>,
    pub(crate) visible_rect: Option<DOMRectInit>,
    pub(crate) rotation: f64,
    pub(crate) flip: bool,
    pub(crate) display_width: Option<u32>,
    pub(crate) display_height: Option<u32>,
    pub(crate) color_space: Option<VideoColorSpaceInit>,
    pub(crate) transfer: ArrayBufferTransferList<'vm>,
    pub(crate) metadata: Option<VideoFrameMetadata>,
}

pub(crate) struct VideoFrameCopyToOptions {
    pub(crate) rect: Option<DOMRectInit>,
    pub(crate) layout: Option<Vec<PlaneLayout>>,
    pub(crate) format: Option<VideoPixelFormat>,
    pub(crate) color_space: Option<PredefinedColorSpace>,
}

#[derive(Clone, Copy)]
pub(crate) struct PlaneLayout {
    pub(crate) offset: u32,
    pub(crate) stride: u32,
}

fn missing_timestamp() -> Exception {
    Exception::type_error("A video frame needs a timestamp")
}

// https://w3c.github.io/webcodecs/#videoframe-pick-color-space
fn pick_color_space(color: Option<VideoColorSpaceInit>, format: VideoPixelFormat) -> VideoColorSpaceInit {
    // 1. If overrideColorSpace is provided, return a new VideoColorSpace constructed with overrideColorSpace.
    // 2. Otherwise, if [[format]] is an RGB format return a new instance of the sRGB Color Space
    // 3. Otherwise, return a new instance of the REC709 Color Space.
    color.unwrap_or_else(|| VideoColorSpaceInit::for_format(format.rgb()))
}

fn invalid() -> Exception {
    Exception::type_error("Invalid video frame dimensions or layout")
}

fn unavailable() -> Exception {
    Exception::dom("InvalidStateError", "No video frame is available")
}

fn clone_error() -> Exception {
    Exception::dom("DataCloneError", "Cannot clone video frame data")
}

fn unsupported() -> Exception {
    Exception::dom("NotSupportedError", "Unsupported video frame conversion")
}

#[derive(Clone)]
struct Picture {
    planar: Option<Rc<planes::Planar>>,
    buffer: Rc<pixels::FrameBytes>,
    format: VideoPixelFormat,
    coded: Rect,
    visible: Rect,
    display: (u32, u32),
    turns: u8,
    flip: bool,
    color: VideoColorSpaceInit,
    metadata: VideoFrameMetadata,
}

impl Picture {
    fn display_size(&self) -> (u32, u32) {
        if self.turns % 2 == 1 {
            (self.display.1, self.display.0)
        } else {
            self.display
        }
    }

    // https://w3c.github.io/webcodecs/#videoframe-initialize-visible-rect-orientation-and-display-size
    fn configure(&mut self, init: &VideoFrameInit) -> WebIdlResult<()> {
        // 1. Let visibleRect be defaultVisibleRect.
        // 2. If init.visibleRect exists:
        //     1. If any attribute of init.visibleRect is negative or not finite, throw a TypeError.
        //     2. Assign init.visibleRect to visibleRect.
        // 3. Assign visibleRect's x, y, width, and height, to frame's [[visible left]], [[visible top]], [[visible
        //    width]], and [[visible height]] respectively.
        let default = self.visible;
        self.visible = init.visible_rect.map(Rect::truncated).unwrap_or(default);
        // 4. Let rotation be the result of running the Parse Rotation algorithm, with init.rotation.
        let rotation = parse_rotation(init.rotation);
        // 5. Assign the result of running the Add Rotations algorithm, with baseRotation, baseFlip, and rotation, to
        //    frame's [[rotation]].
        self.turns = add_rotations(self.turns, self.flip, rotation);
        // 6. If baseFlip is equal to init.flip, assign false to frame's [[flip]]. Otherwise, assign true to frame's
        //    [[flip]].
        self.flip ^= init.flip;
        // 7. If displayWidth and displayHeight exist in init, assign them to [[display width]] and [[display height]]
        //    respectively.
        if let (Some(w), Some(h)) = (init.display_width, init.display_height) {
            self.set_display_size(w, h);
        } else {
            // 8. Otherwise:
            //     1. If baseRotation is equal to 0 or 180:
            //         1. Let widthScale be the result of dividing defaultDisplayWidth by defaultVisibleRect.width.
            //         2. Let heightScale be the result of dividing defaultDisplayHeight by defaultVisibleRect.height.
            //     2. Otherwise:
            //         1. Let widthScale be the result of dividing defaultDisplayHeight by defaultVisibleRect.width.
            //         2. Let heightScale be the result of dividing defaultDisplayWidth by defaultVisibleRect.height.
            let width_scale = f64::from(self.display.0) / f64::from(default.w);
            let height_scale = f64::from(self.display.1) / f64::from(default.h);
            //     3. Let displayWidth be frame's [[visible width]] * widthScale, rounded to the nearest integer.
            //     4. Let displayHeight be frame's [[visible height]] * heightScale, rounded to the nearest integer.
            let width = (f64::from(self.visible.w) * width_scale).round() as u32;
            let height = (f64::from(self.visible.h) * height_scale).round() as u32;
            //     5. If displayWidth is equal to 0 or displayHeight is equal to 0, throw a TypeError.
            Rect::full(width, height)?;
            //     6. If rotation is equal to 0 or 180:
            //         1. Assign displayWidth to frame's [[display width]].
            //         2. Assign displayHeight to frame's [[display height]].
            //     7. Otherwise:
            //         1. Assign displayHeight to frame's [[display width]].
            //         2. Assign displayWidth to frame's [[display height]].
            //         AD-HOC: The spec swaps for the added rotation alone. Keep the size unrotated and apply the combined
            //                 rotation in display_size(), so deriving a frame without a rotation preserves its dimensions.
            self.display = (width, height);
        }
        Ok(())
    }

    fn set_display_size(&mut self, width: u32, height: u32) {
        self.display = if self.turns % 2 == 1 {
            (height, width)
        } else {
            (width, height)
        };
    }

    // https://w3c.github.io/webcodecs/#videoframe-parse-videoframecopytooptions
    fn options(&self, options: &VideoFrameCopyToOptions) -> WebIdlResult<(Rect, VideoPixelFormat, Layout)> {
        // 1. Let defaultRect be the result of performing the getter steps for visibleRect.
        // 2. Let overrideRect be undefined.
        // 3. If options.rect exists, assign the value of options.rect to overrideRect.
        // 4. Let parsedRect be the result of running the Parse Visible Rect algorithm with defaultRect, overrideRect,
        //    [[coded width]], [[coded height]], and [[format]].
        // 5. If parsedRect is an exception, return parsedRect.
        let rect = self.coded.parse(options.rect, self.visible, self.format)?;
        // 6. Let optLayout be undefined.
        // 7. If options.layout exists, assign its value to optLayout.
        let planes = options.layout.as_deref();
        // 8. Let format be undefined.
        // 9. If options.format does not exist, assign [[format]] to format.
        // 10. Otherwise, if options.format is equal to one of RGBA, RGBX, BGRA, BGRX, then assign options.format to
        //     format, otherwise return NotSupportedError.
        let format = options.format.unwrap_or(self.format);
        if options.format.is_some() && !format.rgb() {
            return Err(unsupported());
        }
        // 11. Let combinedLayout be the result of running the Compute Layout and Allocation Size algorithm with
        //     parsedRect, format, and optLayout.
        // 12. Return combinedLayout.
        let layout = Layout::new(rect, format, planes)?;
        Ok((rect, format, layout))
    }
}

// https://w3c.github.io/webcodecs/#videoframe-parse-rotation
fn parse_rotation(rotation: f64) -> u8 {
    // 1. Let alignedRotation be the nearest multiple of 90 to rotation, rounding ties towards positive infinity.
    // 2. Let fullTurns be the greatest multiple of 360 less than or equal to alignedRotation.
    // 3. Return alignedRotation - fullTurns.
    ((rotation.rem_euclid(360.0) + 45.0) / 90.0) as u8 % 4
}

// https://w3c.github.io/webcodecs/#videoframe-add-rotations
fn add_rotations(base: u8, flip: bool, rotation: u8) -> u8 {
    // 1. If baseFlip is false, let combinedRotation be baseRotation + rotation. Otherwise, let combinedRotation be
    //    baseRotation - rotation.
    // 2. Let fullTurns be the greatest multiple of 360 less than or equal to combinedRotation.
    // 3. Return combinedRotation - fullTurns.
    (base + if flip { 4 - rotation } else { rotation }) % 4
}

// https://w3c.github.io/webcodecs/#videoframe-copy-videoframe-metadata
fn copy_metadata(metadata: VideoFrameMetadata) -> VideoFrameMetadata {
    // 1. Let metadataCopySerialized be StructuredSerialize(metadata).
    // 2. Let metadataCopy be StructuredDeserialize(metadataCopySerialized, the current Realm).
    // 3. Return metadataCopy.
    // NB: VideoFrameMetadata has no members, so copying it by value makes an independent dictionary.
    metadata
}

#[derive(Trace)]
pub(crate) struct VideoFrame {
    #[gc(untraced)]
    picture: RefCell<Option<Picture>>,
    #[gc(untraced)]
    detached: Cell<bool>,
    #[gc(untraced)]
    timestamp: i64,
    #[gc(untraced)]
    duration: Option<u64>,
}

impl Wrappable for VideoFrame {
    const OWNS_EXTERNAL_MEMORY: bool = true;
    // external_memory_size() reads the non-atomic reference count shared by clones.
    const TRACED_ON_OWNER_THREAD_ONLY: bool = true;

    fn external_memory_size_when_allocated(&self) -> usize {
        self.picture
            .borrow()
            .as_ref()
            .filter(|p| Rc::strong_count(&p.buffer) == 1)
            .map_or(0, |p| p.buffer.as_slice().len())
    }

    fn external_memory_size(&self) -> usize {
        self.picture
            .try_borrow()
            .ok()
            .and_then(|p| {
                p.as_ref()
                    .map(|p| p.buffer.as_slice().len() / Rc::strong_count(&p.buffer))
            })
            .unwrap_or(0)
    }
}

impl VideoFrame {
    fn new(picture: Picture, timestamp: i64, duration: Option<u64>) -> Self {
        Self {
            picture: RefCell::new(Some(picture)),
            detached: Cell::new(false),
            timestamp,
            duration,
        }
    }

    fn picture(&self) -> WebIdlResult<Picture> {
        self.picture.borrow().clone().ok_or_else(unavailable)
    }

    // https://w3c.github.io/webcodecs/#dom-videoframe-videoframe-data-init
    pub(crate) fn construct_from_buffer(
        cx: &BrandedCallContext<'_>,
        data: AllowSharedBufferSource,
        init: VideoFrameBufferInit<'_>,
    ) -> WebIdlResult<Self> {
        // 1. If init is not a valid VideoFrameBufferInit, throw a TypeError.
        let coded = Rect::validate_buffer(&init)?;
        // AD-HOC: The spec sets no limit, but larger planes can't be drawn or converted to RGB.
        if !init.format.rgb() && video_frame_exceeds_limits(coded.w.into(), coded.h.into()) {
            return Err(invalid());
        }
        // 2. Let defaultRect be «[ "x:" → 0, "y" → 0, "width" → init.codedWidth, "height" → init.codedWidth ]».
        // AD-HOC: The default rectangle lists codedWidth twice. Use codedHeight for the height of a non-square frame.
        // 3. Let overrideRect be undefined.
        // 4. If init.visibleRect exists, assign its value to overrideRect.
        // 5. Let parsedRect be the result of running the Parse Visible Rect algorithm with defaultRect, overrideRect,
        //    init.codedWidth, init.codedHeight, and init.format.
        // 6. If parsedRect is an exception, throw parsedRect.
        let visible = coded.parse(init.visible_rect, coded, init.format)?;
        // 7. Let optLayout be undefined.
        // 8. If init.layout exists, assign its value to optLayout.
        // 9. Let combinedLayout be the result of running the Compute Layout and Allocation Size algorithm with «[ "x" →
        //    0, "y" → 0, "width" → init.codedWidth, "height" → init.codedHeight ]», init.format, and optLayout.
        // 10. If combinedLayout is an exception, throw combinedLayout.
        let layout = Layout::new(coded, init.format, init.layout.as_deref())?;
        // 11. If data.byteLength is less than combinedLayout's allocationSize, throw a TypeError.
        let input = BufferSource::from(data).extent();
        if input.buffer.is_detached() || input.byte_length < layout.size as usize {
            return Err(invalid());
        }
        // 12. If init.transfer contains more than one reference to the same ArrayBuffer, then throw a DataCloneError
        //     DOMException.
        // 13. For each transferable in init.transfer:
        //     1. If [[Detached]] internal slot is true, then throw a DataCloneError DOMException.
        let transferred = validate_transfer_list(cx.vm(), &init.transfer, input.buffer).ok_or_else(clone_error)?;
        // 14. If init.transfer contains an ArrayBuffer referenced by data the User Agent MAY choose to:
        //     1. Let resource be a new media resource referencing pixel data in data.
        // 15. Otherwise:
        //     1. Let resource be a new media resource containing a copy of data. Use visibleRect and layout to
        //        determine where in data the pixels for each plane reside.
        let crop = if transferred { coded } else { visible };
        let size = Rect::full(crop.w, crop.h)?;
        let packed = Layout::new(size, init.format, None)?;
        let mut bytes = packed.allocate()?;
        for (src, dst) in layout.planes.iter().zip(&packed.planes) {
            for row in 0..dst.rows {
                let offset = input
                    .byte_offset
                    .checked_add(src.sample(crop.x, crop.y + row * src.sy))
                    .ok_or_else(invalid)?;
                input.buffer.copy_to(offset, &mut bytes[dst.range(row)]);
            }
        }
        // 16. For each transferable in init.transfer:
        //     1. Perform DetachArrayBuffer on transferable
        for buffer in init.transfer.values().iter().copied() {
            detach_array_buffer(cx.vm(), buffer, None)?;
        }
        // 17. Let resourceCodedWidth be the coded width of resource.
        // 18. Let resourceCodedHeight be the coded height of resource.
        // 19. Let resourceVisibleLeft be the left offset for the visible rectangle of resource.
        // 20. Let resourceVisibleTop be the top offset for the visible rectangle of resource.
        // 21. Let frame be a new VideoFrame object initialized as follows:
        //     1. Assign resourceCodedWidth, resourceCodedHeight, resourceVisibleLeft, and resourceVisibleTop to [[coded
        //        width]], [[coded height]], [[visible left]], and [[visible top]] respectively.
        //     2. If init.visibleRect exists:
        //         1. Let truncatedVisibleWidth be the value of visibleRect.width after truncating.
        //         2. Assign truncatedVisibleWidth to [[visible width]].
        //         3. Let truncatedVisibleHeight be the value of visibleRect.height after truncating.
        //         4. Assign truncatedVisibleHeight to [[visible height]].
        //     3. Otherwise:
        //         1. Assign [[coded width]] to [[visible width]].
        //         2. Assign [[coded height]] to [[visible height]].
        let visible = if transferred { visible } else { size };
        //     4. Assign the result of running the Parse Rotation algorithm, with init.rotation, to [[rotation]].
        //     5. Assign init.flip to [[flip]].
        let turns = parse_rotation(init.rotation);
        //     6. If displayWidth and displayHeight exist in init, assign them to [[display width]] and [[display
        //        height]] respectively.
        //     7. Otherwise:
        //         1. If [[rotation]] is equal to 0 or 180:
        //             1. Assign [[visible width]] to [[display width]].
        //             2. Assign [[visible height]] to [[display height]].
        //         2. Otherwise:
        //             1. Assign [[visible height]] to [[display width]].
        //             2. Assign [[visible width]] to [[display height]].
        let display = (visible.w, visible.h);
        //     8. Assign init's timestamp and duration to [[timestamp]] and [[duration]] respectively.
        //     9. Let colorSpace be undefined.
        //     10. If init.colorSpace exists, assign its value to colorSpace.
        //     11. Assign init's format to [[format]].
        //     12. Assign the result of running the Pick Color Space algorithm, with colorSpace and [[format]], to
        //         [[color space]].
        let color = pick_color_space(init.color_space, init.format);
        let mut picture = Picture {
            buffer: Rc::new(pixels::FrameBytes::Owned(bytes)),
            coded: size,
            visible,
            display,
            turns,
            flip: init.flip,
            format: init.format,
            color,
            planar: (!init.format.rgb()).then(|| planes::Planar::from_color(color)),
            // 13. Assign the result of calling Copy VideoFrame metadata with init's metadata to frame.[[metadata]].
            metadata: copy_metadata(init.metadata.unwrap_or_default()),
        };
        if let (Some(w), Some(h)) = (init.display_width, init.display_height) {
            picture.set_display_size(w, h);
        }
        // 22. Return frame.
        Ok(Self::new(picture, init.timestamp, init.duration))
    }

    // https://w3c.github.io/webcodecs/#dom-videoframe-videoframe-image-init
    pub(crate) fn construct_from_image(
        cx: &BrandedCallContext<'_>,
        image: CanvasImageSource,
        init: VideoFrameInit,
    ) -> WebIdlResult<Self> {
        // 1. Check the usability of the image argument. If this throws an exception or returns bad, then throw an
        //    InvalidStateError DOMException.
        if !image.check_usability().unwrap_or(false) {
            return Err(unavailable());
        }
        // 2. If image is not origin-clean, then throw a SecurityError DOMException.
        if image.is_not_origin_clean() {
            return Err(Exception::dom("SecurityError", "Image is not origin-clean"));
        }
        // 3. Let frame be a new VideoFrame.
        // 5. Switch on image:
        let frame = match image {
            CanvasImageSource::HTMLImageElement(element) | CanvasImageSource::SVGImageElement(element) => {
                // 1. If timestamp does not exist in init, throw a TypeError.
                let timestamp = init.timestamp.ok_or_else(missing_timestamp)?;
                // 2. If image's media data has no natural dimensions (e.g., it's a vector graphic with no specified
                //    content size), then throw an InvalidStateError DOMException.
                let kind = if matches!(image, CanvasImageSource::HTMLImageElement(_)) {
                    CanvasImageSourceKind::HTMLImageElement
                } else {
                    CanvasImageSourceKind::SVGImageElement
                };
                let (width, height) = kind.natural_size(element).ok_or_else(unavailable)?;
                // 3. Let resource be a new media resource containing a copy of image's media data. If this is an
                //    animated image, image's bitmap data MUST only be taken from the default image of the animation
                //    (the one that the format defines is to be used when animation is not supported or is disabled),
                //    or, if there is no such image, the first frame of the animation.
                let mut picture = Picture::snapshot(cx, &image.frame().ok_or_else(unavailable)?)?;
                // 4. Let codedWidth and codedHeight be the width and height of resource.
                // 5. Let baseRotation and baseFlip describe the rotation and flip of image relative to resource.
                // 6. Let defaultDisplayWidth and defaultDisplayHeight be the natural width and natural height of image.
                picture.display = (width as u32, height as u32);
                // 7. Run the Initialize Frame With Resource algorithm with init, frame, resource, codedWidth,
                //    codedHeight, baseRotation, baseFlip, defaultDisplayWidth, and defaultDisplayHeight.
                Self::from_resource(picture, init, timestamp)?
            }
            CanvasImageSource::HTMLVideoElement(video) => {
                use libcompositing_rust::display_list::canvas_2d_recorder::ColorSpace;
                // 1. If image's networkState attribute is NETWORK_EMPTY, then throw an InvalidStateError DOMException.
                let node =
                    DomNode::of_wrapper(&video.wrapper(), NodeClassId::HTMLVideoElement).ok_or_else(unavailable)?;
                const NETWORK_EMPTY: u16 = 0;
                if html_media_element::network_state(&node, cx)? == NETWORK_EMPTY {
                    return Err(unavailable());
                }
                // 2. Let currentPlaybackFrame be the VideoFrame at the current playback position.
                let (hold, media_time) = capture_video_frame_and_media_time(video).ok_or_else(unavailable)?;
                let response = video_transport(video)
                    .and_then(|transport| transport.read_back_video_planes(&hold))
                    .filter(|response| response.success)
                    .ok_or_else(unavailable)?;
                let picture = if let Some(planes) = response.planes {
                    drop(hold);
                    let size = CanvasImageSourceKind::HTMLVideoElement.size(video, libgfx_rust::IntSize::default());
                    Picture::from_video_planes(planes, size)?
                } else {
                    let frame = read_back_video_frame(video, &hold, ColorSpace::Srgb).ok_or_else(unavailable)?;
                    drop(hold);
                    Picture::snapshot_rgb(&frame)?
                };
                // 3. If metadata does not exist in init, assign currentPlaybackFrame.[[metadata]] to it.
                let mut init = init;
                init.metadata.get_or_insert(picture.metadata);
                // 4. Run the Initialize Frame From Other Frame algorithm with init, frame, and currentPlaybackFrame.
                Self::from_other_frame(picture, init, media_time.to_microseconds(), None)?
            }
            CanvasImageSource::HTMLCanvasElement(_)
            | CanvasImageSource::OffscreenCanvas(_)
            | CanvasImageSource::ImageBitmap(_) => {
                // 1. If timestamp does not exist in init, throw a TypeError.
                let timestamp = init.timestamp.ok_or_else(missing_timestamp)?;
                // 2. Let resource be a new media resource containing a copy of image's bitmap data.
                let frame = match image {
                    CanvasImageSource::HTMLCanvasElement(canvas) => {
                        use crate::html::canvas_bitmap::ReadIn;
                        use crate::html::html_canvas_element::{canvas_element, frame};
                        frame(&canvas_element(canvas), ReadIn::ColorSpaceOfContext)
                    }
                    _ => image.frame(),
                }
                .ok_or_else(unavailable)?;
                // 3. Let width be image.width and height be image.height.
                // 4. Run the Initialize Frame With Resource algorithm with init, frame, resource, width, height, 0,
                //    false, width, and height.
                Self::from_resource(Picture::snapshot(cx, &frame)?, init, timestamp)?
            }
            CanvasImageSource::VideoFrame(frame) => {
                // 1. Run the Initialize Frame From Other Frame algorithm with init, frame, and image.
                Self::from_other_frame(frame.picture()?, init, frame.timestamp, frame.duration)?
            }
        };
        // 6. Return frame.
        Ok(frame)
    }

    // https://w3c.github.io/webcodecs/#videoframe-initialize-frame-from-other-frame
    fn from_other_frame(
        mut picture: Picture,
        init: VideoFrameInit,
        timestamp: i64,
        duration: Option<u64>,
    ) -> WebIdlResult<Self> {
        // 1. Let format be otherFrame.format.
        // 2. If init.alpha is discard, assign otherFrame.format's equivalent opaque format format.
        let format = if init.alpha == AlphaOption::Discard {
            picture.format.opaque()
        } else {
            picture.format
        };
        // 3. Let validInit be the result of running the Validate VideoFrameInit algorithm with format and otherFrame's
        //    [[coded width]] and [[coded height]].
        // 4. If validInit is false, throw a TypeError.
        picture.coded.validate(format, &init)?;
        // 5. Let resource be the media resource referenced by otherFrame's [[resource reference]].
        // 6. Assign a new reference for resource to frame's [[resource reference]].
        // 7. Assign the following attributes from otherFrame to frame: codedWidth, codedHeight, colorSpace.
        // 8. Let defaultVisibleRect be the result of performing the getter steps for visibleRect on otherFrame.
        // 9. Let baseRotation and baseFlip be otherFrame's [[rotation]] and [[flip]], respectively.
        // 10. Let defaultDisplayWidth and defaultDisplayHeight be otherFrame's [[display width]] and [[display
        //     height]], respectively.
        // 11. Run the Initialize Visible Rect, Orientation, and Display Size algorithm with init, frame,
        //     defaultVisibleRect, baseRotation, baseFlip, defaultDisplayWidth, and defaultDisplayHeight.
        picture.configure(&init)?;
        // 12. If duration exists in init, assign it to frame's [[duration]]. Otherwise, assign otherFrame.duration to
        //     frame's [[duration]].
        let duration = init.duration.or(duration);
        // 13. If timestamp exists in init, assign it to frame's [[timestamp]]. Otherwise, assign otherFrame's timestamp
        //     to frame's [[timestamp]].
        let timestamp = init.timestamp.unwrap_or(timestamp);
        // 14. Assign format to frame.[[format]].
        if format != picture.format {
            picture.discard_alpha()?;
        }
        // 15. Assign the result of calling Copy VideoFrame metadata with init's metadata to frame.[[metadata]].
        picture.metadata = copy_metadata(init.metadata.unwrap_or_default());
        Ok(Self::new(picture, timestamp, duration))
    }

    // https://w3c.github.io/webcodecs/#videoframe-initialize-frame-with-resource
    fn from_resource(mut picture: Picture, init: VideoFrameInit, timestamp: i64) -> WebIdlResult<Self> {
        // 1. Let format be null.
        // 2. If resource uses a recognized VideoPixelFormat, assign the VideoPixelFormat of resource to format.
        // 3. Let validInit be the result of running the Validate VideoFrameInit algorithm with format, width and
        //    height.
        // 4. If validInit is false, throw a TypeError.
        picture.coded.validate(picture.format, &init)?;
        // 5. Assign a new reference for resource to frame's [[resource reference]].
        // 6. If init.alpha is discard, assign format's equivalent opaque format to format.
        // 7. Assign format to [[format]]
        if init.alpha == AlphaOption::Discard {
            picture.discard_alpha()?;
        }
        // 8. Assign codedWidth and codedHeight to frame's [[coded width]] and [[coded height]] respectively.
        // 9. Let defaultVisibleRect be a new DOMRect constructed with «[ "x:" → 0, "y" → 0, "width" → codedWidth,
        //    "height" → codedHeight ]»
        // 10. Run the Initialize Visible Rect, Orientation, and Display Size algorithm with init, frame,
        //     defaultVisibleRect, defaultDisplayWidth, and defaultDisplayHeight.
        picture.configure(&init)?;
        // 11. Assign init.duration to frame's [[duration]].
        // 12. Assign init.timestamp to frame's [[timestamp]].
        // 13. If resource has a known VideoColorSpace, assign its value to [[color space]].
        // 14. Otherwise, assign a new VideoColorSpace, constructed with an empty VideoColorSpaceInit, to [[color
        //     space]].
        Ok(Self::new(picture, timestamp, init.duration))
    }

    pub(crate) fn is_closed(&self) -> bool {
        self.detached.get()
    }

    pub(crate) fn size(&self) -> (u32, u32) {
        self.picture.borrow().as_ref().map_or((0, 0), Picture::display_size)
    }

    pub(crate) fn held_frame(&self) -> Option<Rc<libcompositing_rust::video_frame_hold::VideoFrameHold>> {
        let picture = self.picture().ok()?;
        if picture.turns != 0
            || picture.flip
            || picture.visible != picture.coded
            || picture.display != (picture.coded.w, picture.coded.h)
        {
            return None;
        }
        picture.hold()
    }

    pub(crate) fn frame(&self) -> Option<ImageFrameHandle> {
        self.picture().ok()?.render().ok()
    }

    // https://w3c.github.io/webcodecs/#dom-videoframe-format
    pub(crate) fn format(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<VideoPixelFormat>> {
        Ok(self.picture.borrow().as_ref().map(|p| p.format))
    }

    // https://w3c.github.io/webcodecs/#dom-videoframe-codedwidth
    pub(crate) fn coded_width(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
        Ok(self.picture.borrow().as_ref().map_or(0, |p| p.coded.w))
    }

    // https://w3c.github.io/webcodecs/#dom-videoframe-codedheight
    pub(crate) fn coded_height(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
        Ok(self.picture.borrow().as_ref().map_or(0, |p| p.coded.h))
    }

    // https://w3c.github.io/webcodecs/#dom-videoframe-codedrect
    pub(crate) fn coded_rect(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<Ref<DOMRectReadOnly>>> {
        // 1. If [[Detached]] is true, return null.
        // 2. Let rect be a new DOMRectReadOnly, initialized as follows:
        //     1. Assign 0 to x and y.
        //     2. Assign [[coded width]] and [[coded height]] to width and height respectively.
        // 3. Return rect.
        Ok(self.picture().ok().map(|p| p.coded.dom(cx)))
    }

    // https://w3c.github.io/webcodecs/#dom-videoframe-visiblerect
    pub(crate) fn visible_rect(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<Ref<DOMRectReadOnly>>> {
        // 1. If [[Detached]] is true, return null.
        // 2. Let rect be a new DOMRectReadOnly, initialized as follows:
        //     1. Assign [[visible left]], [[visible top]], [[visible width]], and [[visible height]] to x, y, width,
        //        and height respectively.
        // 3. Return rect.
        Ok(self.picture().ok().map(|p| p.visible.dom(cx)))
    }

    // https://w3c.github.io/webcodecs/#dom-videoframe-rotation
    pub(crate) fn rotation(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
        Ok(self
            .picture
            .borrow()
            .as_ref()
            .map_or(0.0, |p| f64::from(p.turns) * 90.0))
    }

    // https://w3c.github.io/webcodecs/#dom-videoframe-flip
    pub(crate) fn flip(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        Ok(self.picture.borrow().as_ref().is_some_and(|p| p.flip))
    }

    // https://w3c.github.io/webcodecs/#dom-videoframe-displaywidth
    pub(crate) fn display_width(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
        Ok(self.size().0)
    }

    // https://w3c.github.io/webcodecs/#dom-videoframe-displayheight
    pub(crate) fn display_height(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
        Ok(self.size().1)
    }

    // https://w3c.github.io/webcodecs/#dom-videoframe-timestamp
    pub(crate) fn timestamp(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<i64> {
        Ok(self.timestamp)
    }

    // https://w3c.github.io/webcodecs/#dom-videoframe-duration
    pub(crate) fn duration(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<u64>> {
        Ok(self.duration)
    }

    // https://w3c.github.io/webcodecs/#dom-videoframe-colorspace
    pub(crate) fn color_space(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<VideoColorSpace>> {
        // AD-HOC: Close VideoFrame doesn't clear the color space. For compatibility, report an empty color space
        //         once the pixel data it describes is gone.
        let values = self.picture().map(|p| p.color).unwrap_or_default();
        Ok(allocate(cx.vm(), |_| VideoColorSpace { values }))
    }

    // https://w3c.github.io/webcodecs/#dom-videoframe-metadata
    pub(crate) fn metadata(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<VideoFrameMetadata> {
        // 1. If [[Detached]] is true, throw an InvalidStateError DOMException.
        // 2. Return the result of calling Copy VideoFrame metadata with [[metadata]].
        Ok(copy_metadata(self.picture()?.metadata))
    }

    // https://w3c.github.io/webcodecs/#dom-videoframe-allocationsize
    pub(crate) fn allocation_size(
        &self,
        _: &BrandedCallContext<'_>,
        options: VideoFrameCopyToOptions,
    ) -> WebIdlResult<u32> {
        // 1. If [[Detached]] is true, throw an InvalidStateError DOMException.
        // 2. If [[format]] is null and options.format does not exist, throw a NotSupportedError DOMException.
        let picture = self.picture()?;
        // 3. Let combinedLayout be the result of running the Parse VideoFrameCopyToOptions algorithm with options.
        // 4. If combinedLayout is an exception, throw combinedLayout.
        // 5. Return combinedLayout's allocationSize.
        Ok(picture.options(&options)?.2.size)
    }

    // https://w3c.github.io/webcodecs/#dom-videoframe-copyto
    #[cfg(web_idl_bindings)]
    pub(crate) fn copy_to<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        destination: AllowSharedBufferSource,
        options: VideoFrameCopyToOptions,
    ) -> WebIdlResult<world::Promise<'w>> {
        use crate::bindings::conversions::{ToJs, sequence_to_js};
        use crate::bindings::interface::with_temporary_execution_context_and_callbacks;
        use crate::bindings::promise::{TaskSource, queue_a_global_task};

        // 1. If [[Detached]] is true, return a promise rejected with a InvalidStateError DOMException.
        // 2. If [[format]] is null and options.format does not exist, return a promise rejected with a
        //    NotSupportedError DOMException.
        let picture = self.picture()?;
        // 3. Let combinedLayout be the result of running the Parse VideoFrameCopyToOptions algorithm with options.
        // 4. If combinedLayout is an exception, return a promise rejected with combinedLayout.
        let (rect, format, layout) = picture.options(&options)?;
        // 5. If destination.byteLength is less than combinedLayout's allocationSize, return a promise rejected with a
        //    TypeError.
        let output = BufferSource::from(destination).extent();
        if output.buffer.is_detached() || output.byte_length < layout.size as usize {
            return Err(invalid());
        }
        // 6. If options.format is equal to one of RGBA, RGBX, BGRA, BGRX then:
        //     1. Let newOptions be the result of running the Clone Configuration algorithm with options.
        //     2. Assign undefined to newOptions.format.
        //     3. Let rgbFrame be the result of running the Convert to RGB frame algorithm with this, options.format,
        //        and options.colorSpace.
        //     4. Return the result of calling copyTo() on rgbFrame with destination and newOptions.
        //     AD-HOC: Convert directly into the requested rows. A temporary RGB frame would rebase the source rectangle
        //             to (0, 0), so applying the same options again could crop it twice.
        let color = options.format.and(options.color_space);
        // 7. Let p be a new Promise.
        let promise = StoredPromise::create(cx.vm(), cx.realm());
        // 8. Let copyStepsQueue be the result of starting a new parallel queue.
        // 9. Let planeLayouts be a new list.
        // 10. Enqueue the following steps to copyStepsQueue:
        // AD-HOC: Copy on the calling thread while the destination is attached, then queue the resolution task.
        picture.copy(rect, format, &layout, color, &mut |offset, row| {
            output.buffer.overwrite(output.byte_offset + offset, row);
        })?;
        let planes: Vec<_> = layout.planes.into_iter().map(|p| p.layout).collect();
        let value = sequence_to_js(cx, planes, |plane| ToJs::to_js(plane, cx))?;
        //     5. Queue a task to resolve p with planeLayouts.
        queue_a_global_task(
            cx.vm(),
            cx.realm().global_object(),
            TaskSource::Unspecified,
            (promise, value),
            |vm, (promise, value)| {
                with_temporary_execution_context_and_callbacks(promise.realm(), || promise.resolve(vm, value));
            },
        );
        // 11. Return p.
        Ok(promise.load(cx))
    }

    // https://w3c.github.io/webcodecs/#dom-videoframe-clone
    pub(crate) fn clone(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<Self>> {
        // 1. If the value of frame's [[Detached]] internal slot is true, throw an InvalidStateError DOMException.
        let picture = self.picture()?;
        // 2. Return the result of running the Clone VideoFrame algorithm with this.
        // https://w3c.github.io/webcodecs/#clone-videoframe
        // 1. Let clone be a new VideoFrame initialized as follows:
        //     1. Let resource be the media resource referenced by frame's [[resource reference]].
        //     2. Let newReference be a new reference to resource.
        //     3. Assign newReference to clone's [[resource reference]].
        //     4. Assign all remaining internal slots of frame (excluding [[resource reference]]) to those of the same
        //        name in clone.
        // 2. Return clone.
        Ok(allocate(cx.vm(), |_| Self::new(picture, self.timestamp, self.duration)))
    }

    // https://w3c.github.io/webcodecs/#dom-videoframe-close
    // https://w3c.github.io/webcodecs/#close-videoframe
    pub(crate) fn close(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        // 1. Assign null to frame's [[resource reference]].
        self.picture.take();
        // 2. Assign true to frame's [[Detached]].
        // 3. Assign null to frame's format.
        // 4. Assign 0 to frame's [[coded width]], [[coded height]], [[visible left]], [[visible top]], [[visible
        //    width]], [[visible height]], [[rotation]], [[display width]], and [[display height]].
        // 5. Assign false to frame's [[flip]].
        // 6. Assign a new VideoFrameMetadata to frame.[[metadata]].
        self.detached.set(true);
        Ok(())
    }
}
