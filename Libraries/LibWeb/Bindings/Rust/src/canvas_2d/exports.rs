/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The C ABI that Libraries/LibWeb/HTML/Canvas/Canvas2DContextBase.cpp declares, and calls with the cell of a context
//! of either kind.

use core::ffi::c_void;
use core::ptr::NonNull;

use libcompositing_rust::display_list::canvas_2d_recorder::{AlphaType, ColorSpace};
use libgfx_rust::{IntRect, IntSize};
use libjs_rust::api::Vm;

use super::canvas::Canvas;
use super::context::{ContextParameters, ContextState, Offscreen, OnScreen, RenderingContext2D};
use crate::bindings::conversions::CppInterface;
use crate::bindings::cpp_cell::{LentCppCell, cpp_class};
use crate::bindings::environment_settings_object::CppEnvironmentSettingsObject;
use crate::bindings::interface::{InterfaceCell, Ref, allocate, cell_into_abi};
use crate::bindings::wrapper::wrap_wrappable_in_realm;
use crate::html::canvas_draw_image::CanvasImageSource;
use crate::html::canvas_pattern::read_back_current_video_frame;
use crate::html::canvas_rendering_context2d_settings::{CanvasColorType, CanvasRenderingContext2DSettings};
use crate::html::image_bitmap::ImageBitmap;
use crate::html::predefined_color_space::PredefinedColorSpace;

/// Mirrors `Web::HTML::ContextCreationArguments`.
#[repr(C)]
pub struct ContextCreationArguments {
    canvas: *mut c_void,
    canvas_host: *mut c_void,
    width: i32,
    height: i32,
    alpha: bool,
    desynchronized: bool,
    /// The underlying value of a Web::Bindings::PredefinedColorSpace.
    color_space: u8,
    /// The underlying value of a Web::Bindings::CanvasColorType.
    color_type: u8,
    will_read_frequently: bool,
}

fn with_context<R>(context: &InterfaceCell, function: impl FnOnce(&ContextState) -> R) -> R {
    if let Some(context) = context.object_if::<RenderingContext2D<OnScreen>>() {
        return function(&context);
    }
    function(&context.object::<RenderingContext2D<Offscreen>>())
}

/// Creates the CanvasRenderingContext2D of the canvas element that the arguments name, and returns its cell.
///
/// # Safety
///
/// The pointers of the arguments are what [`ContextCreationArguments`] describes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_canvas_2d_context_create(arguments: &ContextCreationArguments) -> *mut c_void {
    let vm = libjs_rust::api::Vm::of_this_thread();
    let canvas = Canvas::Element {
        cell: NonNull::new(arguments.canvas).expect("C++ passes the canvas"),
        host: NonNull::new(arguments.canvas_host).expect("C++ passes the canvas"),
    };
    let parameters = ContextParameters {
        canvas,
        context_attributes: CanvasRenderingContext2DSettings {
            alpha: arguments.alpha,
            desynchronized: arguments.desynchronized,
            color_space: PredefinedColorSpace::from_u8(arguments.color_space).expect("C++ passes a color space"),
            color_type: CanvasColorType::from_u8(arguments.color_type).expect("C++ passes a color type"),
            will_read_frequently: arguments.will_read_frequently,
        },
        size: IntSize {
            width: arguments.width,
            height: arguments.height,
        },
    };
    cell_into_abi(allocate(vm, |defer_gc| {
        RenderingContext2D::<OnScreen>::new(defer_gc, ContextState::new(defer_gc, parameters))
    }))
}

/// Creates the OffscreenCanvasRenderingContext2D of an OffscreenCanvas, whose bitmap has the size.
pub(crate) fn create_offscreen_context(
    vm: &Vm,
    canvas: Canvas,
    context_attributes: CanvasRenderingContext2DSettings,
    size: IntSize,
) -> Ref<RenderingContext2D<Offscreen>> {
    let parameters = ContextParameters {
        canvas,
        context_attributes,
        size,
    };
    allocate(vm, |defer_gc| {
        RenderingContext2D::<Offscreen>::new(defer_gc, ContextState::new(defer_gc, parameters))
    })
}

/// The Web::HTML::CanvasHost of the canvas of the context.
#[unsafe(no_mangle)]
pub extern "C" fn web_canvas_2d_context_canvas_host(context: &InterfaceCell) -> *mut c_void {
    let canvas = with_context(context, ContextState::canvas_handle);
    let Canvas::Element { host, .. } = canvas else {
        unreachable!("C++ only asks a CanvasRenderingContext2D for its canvas element");
    };
    host.as_ptr()
}

#[unsafe(no_mangle)]
pub extern "C" fn web_canvas_2d_context_origin_clean(context: &InterfaceCell) -> bool {
    with_context(context, ContextState::origin_clean)
}

#[unsafe(no_mangle)]
pub extern "C" fn web_canvas_2d_context_set_size(context: &InterfaceCell, width: i32, height: i32) {
    with_context(context, |context| context.set_size(IntSize { width, height }));
}

#[unsafe(no_mangle)]
pub extern "C" fn web_canvas_2d_context_reset_to_default_state(context: &InterfaceCell) {
    with_context(context, ContextState::reset_to_default_state);
}

#[unsafe(no_mangle)]
pub extern "C" fn web_canvas_2d_context_ensure_backing_storage(context: &InterfaceCell) {
    with_context(context, ContextState::ensure_backing_storage);
}

#[unsafe(no_mangle)]
pub extern "C" fn web_canvas_2d_context_discard_backing_storage(context: &InterfaceCell) {
    with_context(context, ContextState::discard_backing_storage);
}

#[unsafe(no_mangle)]
pub extern "C" fn web_canvas_2d_context_has_backing_storage(context: &InterfaceCell) -> bool {
    with_context(context, ContextState::has_backing_storage)
}

#[unsafe(no_mangle)]
pub extern "C" fn web_canvas_2d_context_drop_cached_readback(context: &InterfaceCell) {
    with_context(context, ContextState::drop_cached_readback);
}

#[unsafe(no_mangle)]
pub extern "C" fn web_canvas_2d_context_is_lost(context: &InterfaceCell) -> bool {
    with_context(context, ContextState::context_is_lost)
}

#[unsafe(no_mangle)]
pub extern "C" fn web_canvas_2d_context_set_lost(context: &InterfaceCell, lost: bool) {
    with_context(context, |context| context.set_context_lost(lost));
}

#[unsafe(no_mangle)]
pub extern "C" fn web_canvas_2d_context_prepare_for_compositing(context: &InterfaceCell) {
    with_context(context, ContextState::prepare_for_compositing);
}

#[unsafe(no_mangle)]
pub extern "C" fn web_canvas_2d_context_canvas_id(context: &InterfaceCell, out_canvas_id: &mut u64) -> bool {
    let Some(canvas_id) = with_context(context, ContextState::canvas_id) else {
        return false;
    };
    *out_canvas_id = canvas_id.0;
    true
}

/// https://html.spec.whatwg.org/multipage/canvas.html#concept-canvas-color-space
#[unsafe(no_mangle)]
pub extern "C" fn web_canvas_2d_context_color_space(context: &InterfaceCell) -> ColorSpace {
    with_context(context, |context| context.context_attributes.color_space.into())
}

/// A Gfx::DecodedImageFrame allocated with new that the caller takes over, or null. Unpremultiplied pixels come back
/// as RGBA8888, and premultiplied pixels as BGRA8888, in the color space.
#[unsafe(no_mangle)]
pub extern "C" fn web_canvas_2d_context_read_pixels(
    context: &InterfaceCell,
    rect: IntRect,
    alpha_type: AlphaType,
    color_space: ColorSpace,
) -> *mut c_void {
    with_context(context, |context| context.read_pixels(rect, alpha_type, color_space))
        .map_or(core::ptr::null_mut(), |frame| frame.hand_over_copy())
}

/// Draws the ImageBitmap at the point as drawImage() does, and returns whether that threw nothing.
#[unsafe(no_mangle)]
pub extern "C" fn web_canvas_2d_context_draw_image_bitmap(
    context: &InterfaceCell,
    image_bitmap: &InterfaceCell,
    x: f32,
    y: f32,
) -> bool {
    let image_bitmap = image_bitmap.object::<ImageBitmap>();
    let image = CanvasImageSource::ImageBitmap(image_bitmap);
    // An ImageBitmap has a size of its own, so no default object size applies to it.
    let (width, height) = image.size(IntSize::default());
    #[allow(
        clippy::cast_precision_loss,
        reason = "a size of an image becomes a float, as the C++ had it"
    )]
    let (width, height) = (width as f32, height as f32);
    with_context(context, |context| {
        context
            .draw_image_internal(image, 0.0, 0.0, width, height, x, y, width, height)
            .is_ok()
    })
}

unsafe extern "C" {
    /// Sets the Optional<Gfx::DecodedImageFrame> to a copy of the frame, which is lent for the call.
    fn web_canvas_2d_set_video_frame_copy(out_frame: *mut c_void, frame: *const c_void);
}

/// Sets the Optional<Gfx::DecodedImageFrame> to a copy of the frame of the video at its current playback position, and
/// returns whether the video has one.
///
/// # Safety
///
/// `video` must be the start of the cell of a live HTMLVideoElement, and `out_frame` an Optional<Gfx::DecodedImageFrame>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_canvas_2d_read_back_video_frame(
    settings: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
    video: NonNull<c_void>,
    out_frame: *mut c_void,
) -> bool {
    let vm = Vm::of_this_thread();
    // NB: The video is only read through its wrapper in the principal realm of the settings object.
    let realm = CppEnvironmentSettingsObject::from_lent(settings).realm();
    // SAFETY: Guaranteed by the caller.
    let video = unsafe { CppInterface::from_wrapper(wrap_wrappable_in_realm(vm, realm, video)) };
    // NB: The colors of a video can be outside the gamut of sRGB, so the frame is read back in the widest color space of
    //     a canvas.
    let Some(frame) = read_back_current_video_frame(video, ColorSpace::DisplayP3) else {
        return false;
    };
    // SAFETY: The handle keeps the frame alive for the call, and the caller passes the optional.
    unsafe { web_canvas_2d_set_video_frame_copy(out_frame, frame.as_raw()) };
    true
}
