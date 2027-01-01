/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! createImageBitmap(), https://html.spec.whatwg.org/multipage/imagebitmap-and-animations.html#dom-createimagebitmap

use core::cell::OnceCell;
use core::ffi::c_void;
use std::rc::Rc;

use libcompositing_rust::display_list::canvas_2d_recorder::ColorSpace;
use libgfx_rust::image_frame::ImageFrameHandle;
use libimagedecoderclient_rust::client::share_encoded_data;
use libimagedecoderclient_rust::frame::DecodedImageFrame;
use libjs_rust::api::{Trace, Vm};
use libweb_rust::dom::bindings as dom_bindings;
use libweb_rust::image_decoder;

use crate::bindings::conversions::CppInterface;
use crate::bindings::dom_event_target::DomEventTarget;
use crate::bindings::dom_node::DomNode;
use crate::bindings::environment_settings_object::{CppEnvironmentSettingsObject, settings_object_of_realm};
use crate::bindings::interface::with_temporary_execution_context_and_callbacks;
use crate::bindings::promise::{OnceSteps, TaskSource, WaitingSteps, deferred_invoke, queue_a_global_task};
use crate::bindings::world::BrandedCallContext;
use crate::bindings::world::StoredPromise;
use crate::bindings::{Exception, WebIdlResult};
use crate::canvas_2d::canvas::CanvasImageSourceKind;
use crate::html::canvas_bitmap::ReadIn;
use crate::html::canvas_draw_image::CanvasImageSource;
use crate::html::canvas_pattern::read_back_current_video_frame;
use crate::html::html_canvas_element::{self, canvas_element};
use crate::html::image_bitmap::{
    ColorSpaceConversion, ImageBitmap, ImageBitmapOptions, ImageBitmapSource, ImageOrientation, PixelView,
    PremultiplyAlpha, ResizeQuality, copy_of_pixels,
};

/// The Gfx::ScalingMode of a scaling of a bitmap, in its order.
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum ScalingMode {
    Bilinear = 1,
    BilinearMipmap = 2,
    NearestNeighbor = 3,
}

unsafe extern "C" {
    /// A frame of the frame's bitmap scaled to the size with the scaling mode by the Compositor of the page of the
    /// settings object, flipped vertically if `flip`, in the frame's color space, or null if it cannot be scaled. The
    /// frame is a Gfx::DecodedImageFrame allocated with new.
    fn web_html_scale_image_frame(
        settings: *mut c_void,
        frame: *const c_void,
        width: i32,
        height: i32,
        scaling_mode: ScalingMode,
        flip: bool,
    ) -> *mut c_void;

    /// A frame that shares the pixels of the frame, reinterpreted in sRGB, or null if there is no memory for it. The
    /// frame is a Gfx::DecodedImageFrame allocated with new.
    fn web_html_image_frame_reinterpreted_in_srgb(frame: *const c_void) -> *mut c_void;

    /// Begins the pending image decode of the rendering stats of the window of the settings object, if it is one, which
    /// stands for the token.
    fn web_html_begin_image_decode_for_image_bitmap(settings: *mut c_void, token: *mut c_void);
    fn web_html_end_image_decode_for_image_bitmap(token: *mut c_void);
}

/// The frame scaled to the size by the Compositor of the page of the settings object, flipped vertically if `flip`, in
/// its own color space. None if it cannot be scaled.
pub(crate) fn scale_image_frame(
    settings: &CppEnvironmentSettingsObject,
    frame: &ImageFrameHandle,
    width: i32,
    height: i32,
    scaling_mode: ScalingMode,
    flip: bool,
) -> Option<ImageFrameHandle> {
    // SAFETY: The settings object and the frame are live, and LibWeb hands over a frame it allocated with new, or null.
    unsafe {
        let scaled = web_html_scale_image_frame(settings.as_ptr(), frame.as_raw(), width, height, scaling_mode, flip);
        (!scaled.is_null()).then(|| ImageFrameHandle::adopt(scaled))
    }
}

/// The four integers sx, sy, sw and sh, if they are given.
type SourceRectangle = Option<(i32, i32, i32, i32)>;

/// https://html.spec.whatwg.org/multipage/imagebitmap-and-animations.html#dom-createimagebitmap
pub(crate) fn create_image_bitmap(
    _: &DomEventTarget,
    cx: &BrandedCallContext<'_>,
    promise: StoredPromise,
    image: ImageBitmapSource,
    options: ImageBitmapOptions,
) -> WebIdlResult<()> {
    create_image_bitmap_steps(cx.vm(), promise, image, None, options);
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/imagebitmap-and-animations.html#dom-createimagebitmap
#[expect(clippy::too_many_arguments, reason = "the operation has these arguments")]
pub(crate) fn create_image_bitmap_with_source_rectangle(
    _: &DomEventTarget,
    cx: &BrandedCallContext<'_>,
    promise: StoredPromise,
    image: ImageBitmapSource,
    sx: i32,
    sy: i32,
    sw: i32,
    sh: i32,
    options: ImageBitmapOptions,
) -> WebIdlResult<()> {
    create_image_bitmap_steps(cx.vm(), promise, image, Some((sx, sy, sw, sh)), options);
    Ok(())
}

impl ImageBitmapSource {
    /// The image as a CanvasImageSource, if it is one.
    fn canvas_image_source(&self) -> Option<CanvasImageSource> {
        Some(match self {
            Self::HTMLImageElement(source) => CanvasImageSource::HTMLImageElement(*source),
            Self::SVGImageElement(source) => CanvasImageSource::SVGImageElement(*source),
            Self::HTMLVideoElement(source) => CanvasImageSource::HTMLVideoElement(*source),
            Self::HTMLCanvasElement(source) => CanvasImageSource::HTMLCanvasElement(*source),
            Self::VideoFrame(source) => CanvasImageSource::VideoFrame(*source),
            Self::ImageBitmap(source) => CanvasImageSource::ImageBitmap(*source),
            Self::OffscreenCanvas(source) => CanvasImageSource::OffscreenCanvas(*source),
            Self::Blob(_) | Self::ImageData(_) => return None,
        })
    }
}

/// The createImageBitmap() method steps, given the promise that they return, which the bindings created in the realm of
/// the call.
fn create_image_bitmap_steps(
    vm: &Vm,
    p: StoredPromise,
    image: ImageBitmapSource,
    source_rectangle: SourceRectangle,
    options: ImageBitmapOptions,
) {
    let reject = |exception: Exception| p.reject_with_exception(vm, exception);

    // 1. If either sw or sh is given and is 0, then return a promise rejected with a RangeError.
    if let Some((_, _, sw, sh)) = source_rectangle
        && (sw == 0 || sh == 0)
    {
        let (value, name) = if sw == 0 { (sw, "sw") } else { (sh, "sh") };
        reject(Exception::range_error(&format!(
            "{value} is an invalid value for {name}"
        )));
        return;
    }

    // 2. If either options's resizeWidth or options's resizeHeight is present and is 0, then return a promise rejected
    //    with an "InvalidStateError" DOMException.
    if options.resize_width == Some(0) || options.resize_height == Some(0) {
        reject(Exception::dom(
            "InvalidStateError",
            "resizeWidth/resizeHeight must not be 0",
        ));
        return;
    }

    // 3. Check the usability of the image argument. If this throws an exception or returns bad, then return a promise
    //    rejected with an "InvalidStateError" DOMException.
    // NB: "Check the usability of the image argument" is only defined for CanvasImageSource.
    if let Some(canvas_image_source) = image.canvas_image_source()
        && !matches!(canvas_image_source.check_usability(), Ok(true))
    {
        reject(Exception::dom("InvalidStateError", "image argument is not usable"));
        return;
    }

    // 5. Let imageBitmap be a new ImageBitmap object.
    // NB: Each case below creates imageBitmap once it has the bitmap data, which nothing can tell apart from setting the
    //     bitmap data of an ImageBitmap that was created here.

    // 6. Switch on image:
    let crop = |input: PixelView,
                source_rectangle: SourceRectangle,
                options: &ImageBitmapOptions,
                image_is_image_element_or_blob: bool| {
        crop_to_the_source_rectangle_with_formatting(
            vm,
            p,
            &input,
            source_rectangle,
            options,
            image_is_image_element_or_blob,
        )
    };
    let (bitmap_data, origin_clean) = match image {
        // -> img
        // -> SVG image
        ImageBitmapSource::HTMLImageElement(element) | ImageBitmapSource::SVGImageElement(element) => {
            let kind = if matches!(image, ImageBitmapSource::HTMLImageElement(_)) {
                CanvasImageSourceKind::HTMLImageElement
            } else {
                CanvasImageSourceKind::SVGImageElement
            };
            // 1. If image's media data has no natural dimensions (e.g., it's a vector graphic with no specified content
            //    size) and options's resizeWidth or options's resizeHeight is not present, then return a promise
            //    rejected with an "InvalidStateError" DOMException.
            let natural_size = kind.natural_size(element);
            if natural_size.is_none() && (options.resize_width.is_none() || options.resize_height.is_none()) {
                reject(Exception::dom("InvalidStateError", "Image data is detached"));
                return;
            }
            image_element_bitmap(vm, p, element, kind, natural_size, source_rectangle, options);
            return;
        }
        // -> video
        ImageBitmapSource::HTMLVideoElement(video) => {
            // 1. If image's networkState attribute is NETWORK_EMPTY, then return a promise rejected with an
            //    "InvalidStateError" DOMException.
            // SAFETY: The wrapper is a live HTMLVideoElement, whose cell starts at its node, and the bindings run on
            //         the main thread.
            let network_state = unsafe {
                let node = DomNode::from_ptr(video.cell_ptr().as_ptr()).expect("a video is a node");
                dom_bindings::media_network_state(node.on_main_thread(), node.cell())
            };
            if network_state == NETWORK_EMPTY {
                reject(Exception::dom("InvalidStateError", "Video has no media resource"));
                return;
            }

            // 2. Set imageBitmap's bitmap data to a copy of the frame at the current playback position, at the media
            //    resource's natural width and natural height (i.e., after any aspect-ratio correction has been
            //    applied), cropped to the source rectangle with formatting.
            // AD-HOC: Reject promise with an "InvalidStateError" DOMException if the video has no frame to copy.
            // NB: The colors of a video can be outside the gamut of sRGB, so the frame is read back in the widest color
            //     space of a canvas.
            let Some(frame) = read_back_current_video_frame(video, ColorSpace::DisplayP3) else {
                reject(Exception::dom("InvalidStateError", "Video has no frame"));
                return;
            };
            let bitmap_data = crop(PixelView::of_frame(&frame), source_rectangle, &options, false);

            // 3. If image is not origin-clean, then set the origin-clean flag of imageBitmap's bitmap to false.
            (
                bitmap_data,
                !CanvasImageSource::HTMLVideoElement(video).is_not_origin_clean(),
            )
        }
        // -> canvas
        // -> OffscreenCanvas
        ImageBitmapSource::HTMLCanvasElement(_) | ImageBitmapSource::OffscreenCanvas(_) => {
            let canvas = image.canvas_image_source().expect("a canvas is a CanvasImageSource");
            // 1. Set imageBitmap's bitmap data to a copy of image's bitmap data, cropped to the source rectangle with
            //    formatting.
            // NB: The bitmap of a canvas element is copied without presenting it, which would clear the drawing buffer
            //     of a WebGL context that does not preserve it.
            let frame = match image {
                ImageBitmapSource::HTMLCanvasElement(canvas) => {
                    html_canvas_element::frame(&canvas_element(canvas), ReadIn::ColorSpaceOfContext)
                }
                _ => canvas.frame(),
            };
            // AD-HOC: Reject promise with an "InvalidStateError" DOMException on allocation failure
            //         Spec issue: https://github.com/whatwg/html/issues/3323
            let Some(frame) = frame else {
                reject(Exception::dom("InvalidStateError", "Image size is invalid"));
                return;
            };
            let bitmap_data = crop(PixelView::of_frame(&frame), source_rectangle, &options, false);

            // 2. Set the origin-clean flag of the imageBitmap's bitmap to the same value as the origin-clean flag of
            //    image's bitmap.
            (bitmap_data, !canvas.is_not_origin_clean())
        }
        // -> VideoFrame
        ImageBitmapSource::VideoFrame(source) => {
            // 1. Set imageBitmap's bitmap data to a copy of image's visible pixel data, cropped to the source rectangle
            //    with formatting.
            let Some(frame) = source.frame() else {
                reject(Exception::dom("InvalidStateError", "Video frame is unavailable"));
                return;
            };
            (
                crop(PixelView::of_frame(&frame), source_rectangle, &options, false),
                true,
            )
        }
        // -> ImageBitmap
        ImageBitmapSource::ImageBitmap(source_image_bitmap) => {
            // AD-HOC: An ImageBitmap that is not detached has no bitmap data if the bitmap it was created from had
            //         none, as that of an OffscreenCanvas that has no size.
            let Some(frame) = source_image_bitmap.frame() else {
                reject(Exception::dom("InvalidStateError", "Image size is invalid"));
                return;
            };

            // 1. Set imageBitmap's bitmap data to a copy of image's bitmap data, cropped to the source rectangle with
            //    formatting.
            let bitmap_data = crop(PixelView::of_frame(&frame), source_rectangle, &options, false);

            // 2. Set the origin-clean flag of imageBitmap's bitmap to the same value as the origin-clean flag of
            //    image's bitmap.
            (bitmap_data, source_image_bitmap.origin_clean())
        }
        // -> Blob
        ImageBitmapSource::Blob(blob) => {
            // Run these steps in parallel:
            let decode = BlobDecode {
                p,
                blob,
                source_rectangle,
                options,
                frame: Rc::new(OnceCell::new()),
            };
            // NB: The pending image decode of the rendering stats begins before the decode is deferred, so that the
            //     stats of the task that calls createImageBitmap() count it. The promise stands for the decode.
            let settings = settings_object_of_realm(vm, p.realm());
            // SAFETY: The settings object and the promise are live.
            unsafe { web_html_begin_image_decode_for_image_bitmap(settings.as_ptr(), p.as_ptr().cast()) };
            deferred_invoke(vm, decode, |vm, decode| {
                // 1. Let imageData be the result of reading image's data. If an error occurs during reading of the
                //    object, then queue a global task, using the bitmap task source, to reject promise with an
                //    "InvalidStateError" DOMException and abort these steps.
                // FIXME: I guess this is always fine for us as the data is already read.
                let encoded_data = share_encoded_data(&decode.blob.raw_bytes());

                // FIXME: 2. Apply the image sniffing rules to determine the file format of imageData, with MIME type
                //           of image (as given by image's type attribute) giving the official type.

                let decoded_frame = decode.frame.clone();
                let token = decode.p.as_ptr().cast();
                let premultiply_alpha = decode.options.premultiply_alpha != PremultiplyAlpha::None;
                let steps = OnceSteps::new(vm, BitmapDecoded { decode }).rooted();
                image_decoder::decode_image(encoded_data, None, None, premultiply_alpha, move |image| {
                    // SAFETY: The steps keep the promise, which is the token, alive.
                    unsafe { web_html_end_image_decode_for_image_bitmap(token) };
                    if let Ok(image) = image {
                        // NB: Nothing shows the gain map of a bitmap.
                        let frame = image.first_frame.map(|frame| DecodedImageFrame {
                            gain_map: None,
                            ..frame
                        });
                        let _ = decoded_frame.set(frame.and_then(ImageFrameHandle::receive));
                    }
                    steps.run();
                });
            });
            return;
        }
        // -> ImageData
        ImageBitmapSource::ImageData(image_data) => {
            // 1. Let buffer be image's data attribute value's [[ViewedArrayBuffer]] internal slot.
            // 2. If IsDetachedBuffer(buffer) is true, then return a promise rejected with an "InvalidStateError"
            //    DOMException.
            if image_data.is_detached() {
                reject(Exception::dom("InvalidStateError", "Image data is detached"));
                return;
            }
            let Some(pixels) = image_data.pixels() else {
                reject(Exception::dom(
                    "InvalidStateError",
                    "Image data is detached or out-of-bounds",
                ));
                return;
            };

            // AD-HOC: Reject promise with an "InvalidStateError" DOMException if the image data is too large for a
            //         bitmap
            let (width, height) = image_data.size();
            // NB: A bitmap is at most 65535 pixels wide and high, and has fewer than 2^31 bytes.
            let fits_in_a_bitmap =
                width <= 0xffff && height <= 0xffff && u64::from(width) * u64::from(height) * 4 <= i32::MAX as u64;
            if !fits_in_a_bitmap {
                reject(Exception::dom("InvalidStateError", "Image size is too large"));
                return;
            }
            let (width, height) = (width as i32, height as i32);

            // 3. Set imageBitmap's bitmap data to image's image data, cropped to the source rectangle with formatting.
            // SAFETY: The pixels are width × height × 4 bytes, which pixels() vouched for, and nothing runs script
            //         while the crop reads them.
            let pixels = unsafe { ak::slice_from_raw_parts(pixels.as_ptr(), width as usize * height as usize * 4) };
            let input = PixelView::of_image_data(pixels, width, height, image_data.predefined_color_space());
            (crop(input, source_rectangle, &options, false), true)
        }
    };
    resolve_with_new_image_bitmap(vm, p, bitmap_data, origin_clean);
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-network_empty
const NETWORK_EMPTY: u16 = 0;

/// The steps for an img element or an SVG image, after the check of its natural dimensions.
fn image_element_bitmap(
    vm: &Vm,
    p: StoredPromise,
    element: CppInterface,
    kind: CanvasImageSourceKind,
    natural_size: Option<(i32, i32)>,
    mut source_rectangle: SourceRectangle,
    mut options: ImageBitmapOptions,
) {
    // 2. If image's media data has no natural dimensions (e.g., it's a vector graphic with no specified content size),
    //    it should be rendered to a bitmap of the size specified by the resizeWidth and the resizeHeight options.

    // 3. Set imageBitmap's bitmap data to a copy of image's media data, cropped to the source rectangle with
    //    formatting. If this is an animated image, imageBitmap's bitmap data must only be taken from the default image
    //    of the animation (the one that the format defines is to be used when animation is not supported or is
    //    disabled), or, if there is no such image, the first frame of the animation.
    let premultiply_alpha = options.premultiply_alpha != PremultiplyAlpha::None;
    let frame = match natural_size {
        Some(natural_size) => {
            match rasterize_vector_image_for_resize(element, kind, natural_size, source_rectangle, options) {
                Some(raster) => {
                    source_rectangle = Some(raster.source_rectangle);
                    options = raster.options;
                    Some(raster.frame)
                }
                None => kind
                    .frame_rasterized_at(element, 0, 0, premultiply_alpha)
                    .map(|(frame, _)| frame),
            }
        }
        None => {
            let size = |length: Option<u32>| {
                i32::try_from(length.expect("the resize options are present")).unwrap_or(i32::MAX)
            };
            kind.frame_rasterized_at(
                element,
                size(options.resize_width),
                size(options.resize_height),
                premultiply_alpha,
            )
            .map(|(frame, _)| frame)
        }
    };
    let Some(frame) = frame else {
        p.reject_with_exception(vm, Exception::dom("InvalidStateError", "Image could not be rendered"));
        return;
    };
    let bitmap_data = crop_to_the_source_rectangle_with_formatting(
        vm,
        p,
        &PixelView::of_frame(&frame),
        source_rectangle,
        &options,
        true,
    );

    // 4. If image is not origin-clean, then set the origin-clean flag of imageBitmap's bitmap to false.
    let origin_clean = !kind.is_not_origin_clean(element);

    // 5. Queue a global task, using the bitmap task source, to resolve promise with imageBitmap.
    resolve_with_new_image_bitmap(vm, p, bitmap_data, origin_clean);
}

/// Rejects the promise if there is no bitmap data, as when it cannot be allocated, or creates imageBitmap with the
/// bitmap data and queues a global task, using the bitmap task source, to resolve promise with imageBitmap.
fn resolve_with_new_image_bitmap(vm: &Vm, p: StoredPromise, bitmap_data: Option<ImageFrameHandle>, origin_clean: bool) {
    // AD-HOC: Reject promise with an "InvalidStateError" DOMException on allocation failure
    //         Spec issue: https://github.com/whatwg/html/issues/3323
    let Some(bitmap_data) = bitmap_data else {
        p.reject_with_exception(vm, Exception::dom("InvalidStateError", "Image size is invalid"));
        return;
    };
    let image_bitmap = ImageBitmap::create(vm, Some(bitmap_data));
    image_bitmap.set_origin_clean(origin_clean);
    let global = p.realm().global_object();
    queue_a_global_task(
        vm,
        global,
        TaskSource::BitmapTask,
        (p, image_bitmap),
        |vm, (p, image_bitmap)| {
            with_temporary_execution_context_and_callbacks(p.realm(), || p.resolve(vm, image_bitmap));
        },
    );
}

/// A rejection of the promise with an "InvalidStateError" DOMException with the message.
#[derive(Clone, Trace)]
struct Rejection {
    p: StoredPromise,
    #[gc(untraced)]
    message: &'static str,
}

/// Queues a global task, using the bitmap task source, to reject promise with an "InvalidStateError" DOMException.
fn queue_rejection(vm: &Vm, p: StoredPromise, message: &'static str) {
    let global = p.realm().global_object();
    queue_a_global_task(
        vm,
        global,
        TaskSource::BitmapTask,
        Rejection { p, message },
        |vm, rejection| {
            with_temporary_execution_context_and_callbacks(rejection.p.realm(), || {
                rejection
                    .p
                    .reject_with_exception(vm, Exception::dom("InvalidStateError", rejection.message));
            });
        },
    );
}

/// What the steps for a Blob hold while its data is decoded.
#[derive(Clone, Trace)]
struct BlobDecode {
    p: StoredPromise,
    blob: crate::file_api::blob::AnyBlob,
    #[gc(untraced)]
    source_rectangle: SourceRectangle,
    #[gc(untraced)]
    options: ImageBitmapOptions,
    /// The frame of the default image or the first frame, once the data is decoded, or none if there was no memory for it. It is
    /// not set for data that is not a supported image.
    #[gc(untraced)]
    frame: Rc<OnceCell<Option<ImageFrameHandle>>>,
}

/// The steps for a Blob once its data is decoded.
fn decoded_blob(vm: &Vm, decode: BlobDecode) {
    // 3. If imageData is not in a supported image file format (e.g., it's not an image at all), or if imageData is
    //    corrupted in some fatal way such that the image dimensions cannot be obtained (e.g., a vector graphic with no
    //    natural size), then queue a global task, using the bitmap task source, to reject promise with an
    //    "InvalidStateError" DOMException and abort these steps.
    let Some(frame) = decode.frame.get() else {
        queue_rejection(vm, decode.p, "Image does not contain a supported image format");
        return;
    };
    // AD-HOC: Reject promise with an "InvalidStateError" DOMException on allocation failure
    //         Spec issue: https://github.com/whatwg/html/issues/3323
    let Some(frame) = frame else {
        queue_rejection(vm, decode.p, "Image size is invalid");
        return;
    };

    // 4. Set imageBitmap's bitmap data to imageData, cropped to the source rectangle with formatting. If this is an
    //    animated image, imageBitmap's bitmap data must only be taken from the default image of the animation (the one
    //    that the format defines is to be used when animation is not supported or is disabled), or, if there is no
    //    such image, the first frame of the animation.
    let bitmap_data = crop_to_the_source_rectangle_with_formatting(
        vm,
        decode.p,
        &PixelView::of_frame(frame),
        decode.source_rectangle,
        &decode.options,
        true,
    );
    // AD-HOC: Reject promise with an "InvalidStateError" DOMException on allocation failure
    //         Spec issue: https://github.com/whatwg/html/issues/3323
    let Some(bitmap_data) = bitmap_data else {
        queue_rejection(vm, decode.p, "Image size is invalid");
        return;
    };

    // 5. Queue a global task, using the bitmap task source, to resolve promise with imageBitmap.
    resolve_with_new_image_bitmap(vm, decode.p, Some(bitmap_data), true);
}

/// A vector image rasterized at the scale it is resized up to, with the source rectangle in its pixels and the output
/// size as resize options.
struct VectorImageRaster {
    frame: ImageFrameHandle,
    source_rectangle: (i32, i32, i32, i32),
    options: ImageBitmapOptions,
}

/// A vector image that is resized up is rasterized at the scale it is resized to, rather than scaled up from its natural
/// size, so that it stays sharp. Returns that raster, for cropping to the source rectangle with formatting.
fn rasterize_vector_image_for_resize(
    element: CppInterface,
    kind: CanvasImageSourceKind,
    (natural_width, natural_height): (i32, i32),
    source_rectangle: SourceRectangle,
    options: ImageBitmapOptions,
) -> Option<VectorImageRaster> {
    if options.resize_width.is_none() && options.resize_height.is_none() {
        return None;
    }

    let (x, y, width, height) = match source_rectangle {
        Some((_, _, sw, sh)) if sw < 0 || sh < 0 => return None,
        Some(source_rectangle) => source_rectangle,
        None => (0, 0, natural_width, natural_height),
    };
    if width <= 0 || height <= 0 {
        return None;
    }

    let (width_64, height_64) = (i64::from(width), i64::from(height));
    let output_width = match (options.resize_width, options.resize_height) {
        (Some(resize_width), _) => i64::from(resize_width),
        (None, Some(resize_height)) => ceil_div(width_64 * i64::from(resize_height), height_64),
        (None, None) => unreachable!("a resize option is present"),
    };
    let output_height = match (options.resize_height, options.resize_width) {
        (Some(resize_height), _) => i64::from(resize_height),
        (None, Some(resize_width)) => ceil_div(height_64 * i64::from(resize_width), width_64),
        (None, None) => unreachable!("a resize option is present"),
    };
    if output_width <= width_64 && output_height <= height_64 {
        return None;
    }

    // Every size and coordinate below must fit in an int.
    let fits_in_int = |value: f64| (f64::from(i32::MIN)..=f64::from(i32::MAX)).contains(&value);
    if !fits_in_int(output_width as f64) || !fits_in_int(output_height as f64) {
        return None;
    }

    // The image is rasterized at one scale in both directions, as the vector image would be fitted into a raster of
    // another aspect ratio rather than stretched. Cropping then scales the rest of the way to the output size.
    let scale = (output_width as f64 / f64::from(width)).max(output_height as f64 / f64::from(height));
    let raster_width = (f64::from(natural_width) * scale).ceil();
    let raster_height = (f64::from(natural_height) * scale).ceil();
    let raster_source = [
        (f64::from(x) * scale).round(),
        (f64::from(y) * scale).round(),
        (f64::from(width) * scale).round(),
        (f64::from(height) * scale).round(),
    ];
    if !fits_in_int(raster_width)
        || !fits_in_int(raster_height)
        || !raster_source.iter().all(|&value| fits_in_int(value))
    {
        return None;
    }
    // A small source rectangle resized up would need a raster far larger than the output.
    if raster_width * raster_height > 4.0 * output_width as f64 * output_height as f64 {
        return None;
    }

    // NB: Only a vector image is rasterized at the raster size.
    let (frame, rasterized) = kind.frame_rasterized_at(
        element,
        raster_width as i32,
        raster_height as i32,
        options.premultiply_alpha != PremultiplyAlpha::None,
    )?;
    if !rasterized {
        return None;
    }

    let mut raster_options = options;
    raster_options.resize_width = Some(output_width as u32);
    raster_options.resize_height = Some(output_height as u32);
    Some(VectorImageRaster {
        frame,
        source_rectangle: (
            raster_source[0] as i32,
            raster_source[1] as i32,
            raster_source[2] as i32,
            raster_source[3] as i32,
        ),
        options: raster_options,
    })
}

fn ceil_div(dividend: i64, divisor: i64) -> i64 {
    (dividend + divisor - 1) / divisor
}

fn clamp_to_i32(value: i64) -> i32 {
    value.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
}

/// https://html.spec.whatwg.org/multipage/imagebitmap-and-animations.html#cropped-to-the-source-rectangle-with-formatting
/// The bitmap data, or None if it cannot be allocated.
fn crop_to_the_source_rectangle_with_formatting(
    vm: &Vm,
    p: StoredPromise,
    input: &PixelView,
    source_rectangle: SourceRectangle,
    options: &ImageBitmapOptions,
    image_is_image_element_or_blob: bool,
) -> Option<ImageFrameHandle> {
    let realm = p.realm();

    // 1. Let input be the bitmap data being transformed.

    // 2. If sx, sy, sw and sh are specified, let sourceRectangle be a rectangle whose corners are the four points
    //    (sx, sy), (sx+sw, sy), (sx+sw, sy+sh), (sx, sy+sh). Otherwise, let sourceRectangle be a rectangle whose
    //    corners are the four points (0, 0), (width of input, 0), (width of input, height of input), (0, height of
    //    input).
    //    NOTE: If either sw or sh are negative, then the top-left corner of this rectangle will be to the left or above
    //    the (sx, sy) point.
    let source_rectangle = match source_rectangle {
        Some((sx, sy, sw, sh)) => {
            let (mut x, mut y, mut width, mut height) = (i64::from(sx), i64::from(sy), i64::from(sw), i64::from(sh));
            if width < 0 {
                x += width;
                width = -width;
            }
            if height < 0 {
                y += height;
                height = -height;
            }
            (
                clamp_to_i32(x),
                clamp_to_i32(y),
                clamp_to_i32(width),
                clamp_to_i32(height),
            )
        }
        None => (0, 0, input.width(), input.height()),
    };
    let (source_width, source_height) = (i64::from(source_rectangle.2), i64::from(source_rectangle.3));

    // 3. Let outputWidth be determined as follows:
    let output_width = match (options.resize_width, options.resize_height) {
        // -> If the resizeWidth member of options is specified
        //    the value of the resizeWidth member of options
        (Some(resize_width), _) => i64::from(resize_width),
        // -> If the resizeWidth member of options is not specified, but the resizeHeight member is specified
        //    the width of sourceRectangle, times the value of the resizeHeight member of options, divided by the
        //    height of sourceRectangle, rounded up to the nearest integer
        (None, Some(resize_height)) => ceil_div(source_width * i64::from(resize_height), source_height),
        // -> If neither resizeWidth nor resizeHeight are specified
        //    the width of sourceRectangle
        (None, None) => source_width,
    };

    // 4. Let outputHeight be determined as follows:
    let output_height = match (options.resize_height, options.resize_width) {
        // -> If the resizeHeight member of options is specified
        //    the value of the resizeHeight member of options
        (Some(resize_height), _) => i64::from(resize_height),
        // -> If the resizeHeight member of options is not specified, but the resizeWidth member is specified
        //    the height of sourceRectangle, times the value of the resizeWidth member of options, divided by the
        //    width of sourceRectangle, rounded up to the nearest integer
        (None, Some(resize_width)) => ceil_div(source_height * i64::from(resize_width), source_width),
        // -> If neither resizeWidth nor resizeHeight are specified
        //    the height of sourceRectangle
        (None, None) => source_height,
    };
    let (output_width, output_height) = (clamp_to_i32(output_width), clamp_to_i32(output_height));

    // 5. Place input on an infinite transparent black grid plane, positioned so that its top left corner is at the
    //    origin of the plane, with the x-coordinate increasing to the right, and the y-coordinate increasing down, and
    //    with each pixel in the input image data occupying a cell on the plane's grid.
    // 6. Let output be the rectangle on the plane denoted by sourceRectangle.
    // 8. If the value of the imageOrientation member of options is "flipY", output must be flipped vertically,
    //    disregarding any image orientation metadata of the source (such as EXIF metadata), if any. [EXIF]
    //    If the value is "from-image", no extra step is needed.
    let flip = options.image_orientation == ImageOrientation::FlipY;

    // 9. If image is an img element or a Blob object, let val be the value of the colorSpaceConversion member of
    //    options, and then run these substeps:
    //    1. If val is "default", the color space conversion behavior is implementation-specific, and should be chosen
    //       according to the default color space that the implementation uses for drawing images onto the canvas.
    //    NB: The image keeps its color space, from which a draw onto a canvas converts it.
    //    2. If val is "none", output must be decoded without performing any color space conversions. This means that
    //       the image decoding algorithm must ignore color profile metadata embedded in the source data as well as the
    //       display device color profile.
    let in_srgb = image_is_image_element_or_blob && options.color_space_conversion == ColorSpaceConversion::None;

    // 10. Let val be the value of premultiplyAlpha member of options, and then run these substeps:
    //     1. If val is "default", the alpha premultiplication behavior is implementation-specific, and should be chosen
    //        according to implementation deems optimal for drawing images onto the canvas.
    //     2. If val is "premultiply", the output that is not premultiplied by alpha must have its color components
    //        multiplied by alpha and that is premultiplied by alpha must be left untouched.
    //     3. If val is "none", the output that is not premultiplied by alpha must be left untouched and that is
    //        premultiplied by alpha must have its color components divided by alpha.
    let premultiply_alpha = options.premultiply_alpha != PremultiplyAlpha::None;

    // OPTIMIZATION: Output is flipped and put in sRGB as it is copied, unless step 7 scales it.
    let is_scaled = (output_width, output_height) != (source_rectangle.2, source_rectangle.3);
    let mut output = if is_scaled {
        copy_of_pixels(realm, input, source_rectangle, false, false, premultiply_alpha)?
    } else {
        copy_of_pixels(realm, input, source_rectangle, flip, in_srgb, premultiply_alpha)?
    };

    // 7. Scale output to the size specified by outputWidth and outputHeight. The user agent should use the value of the
    //    resizeQuality option to guide the choice of scaling algorithm.
    let mut scaling_passes = Vec::with_capacity(2);
    match options.resize_quality {
        // NOTE: The spec mentions Bicubic or Lanczos scaling as higher quality options. For now, medium and high both
        //       use bilinear filtering with mipmaps.
        // The "high" value indicates a preference for a high level of image interpolation quality. High-quality image
        // interpolation may be more computationally expensive than lower settings.
        // The "medium" value indicates a preference for a medium level of image interpolation quality.
        ResizeQuality::High | ResizeQuality::Medium => {
            scaling_passes.push((ScalingMode::BilinearMipmap, output_width, output_height));
        }
        // The "low" value indicates a preference for a low level of image interpolation quality. Low-quality image
        // interpolation may be more computationally efficient than higher settings.
        ResizeQuality::Low => scaling_passes.push((ScalingMode::Bilinear, output_width, output_height)),
        // The "pixelated" value indicates a preference for scaling the image to preserve the pixelation of the original
        // as much as possible, with minor smoothing as necessary to avoid distorting the image when the target size is
        // not a clean multiple of the original.
        ResizeQuality::Pixelated => {
            // To implement "pixelated", for each axis independently, first determine the integer multiple of its
            // natural size that puts it closest to the target size and is greater than zero. Scale it to this
            // integer-multiple-size using nearest neighbor,
            // NB: The copy above would have failed for a source rectangle without pixels, so its lengths are positive.
            let (source_width, source_height) = (source_rectangle.2, source_rectangle.3);
            let width_multiple = output_width / source_width;
            let height_multiple = output_height / source_height;
            if width_multiple > 0 && height_multiple > 0 {
                scaling_passes.push((
                    ScalingMode::NearestNeighbor,
                    source_width.saturating_mul(width_multiple),
                    source_height.saturating_mul(height_multiple),
                ));
            }

            // then scale it the rest of the way to the target size using bilinear interpolation.
            scaling_passes.push((ScalingMode::Bilinear, output_width, output_height));
        }
    }
    // NB: The pixels are scaled in the color space of input, which output keeps.
    // Scaling to the same size keeps every pixel as it is.
    let mut size = (output.width(), output.height());
    scaling_passes.retain(|&(_, width, height)| {
        let scales = (width, height) != size;
        size = (width, height);
        scales
    });
    let settings = settings_object_of_realm(vm, realm);
    let pass_count = scaling_passes.len();
    for (index, (scaling_mode, width, height)) in scaling_passes.into_iter().enumerate() {
        // OPTIMIZATION: The flip of step 8 is applied as the last pass writes the scaled pixels.
        let flip_pixels = flip && index + 1 == pass_count;
        output = scale_image_frame(&settings, &output, width, height, scaling_mode, flip_pixels)?;
    }

    // NB: Steps 8 and 9 are above. Output is scaled if and only if a pass ran, which flipped it.
    if is_scaled && in_srgb {
        // OPTIMIZATION: The scaled pixels are only relabeled as sRGB, not copied.
        // SAFETY: The handle keeps the frame live, and LibWeb hands over a frame it allocated with new, or null.
        let relabeled = unsafe { web_html_image_frame_reinterpreted_in_srgb(output.as_raw()) };
        output = (!relabeled.is_null()).then(|| unsafe { ImageFrameHandle::adopt(relabeled) })?;
    }

    // 11. Return output.
    Some(output)
}

/// When the image data of the blob has been decoded for createImageBitmap().
#[derive(Clone, Trace)]
struct BitmapDecoded {
    decode: BlobDecode,
}

impl WaitingSteps for BitmapDecoded {
    fn run(self, vm: &Vm) {
        decoded_blob(vm, self.decode);
    }
}
