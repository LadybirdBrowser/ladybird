/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The C ABI that Libraries/LibWeb/HTML/Canvas/Canvas2DContextBase.cpp declares, and calls with the cell of a context
//! of either kind.

use core::ffi::c_void;

use libcompositing_rust::display_list::canvas_2d_recorder::{AlphaType, ColorSpace};
use libgfx_rust::{IntRect, IntSize};
use libjs_rust::api::Vm;

use super::canvas::Canvas;
use super::context::{ContextParameters, ContextState, Offscreen, OnScreen, RenderingContext2D};
use crate::bindings::event_target::CppEvent;
use crate::bindings::interface::{InterfaceCell, Ref, allocate};
use crate::bindings::promise::{TaskSource, queue_a_global_task};
use crate::html::canvas_draw_image::CanvasImageSource;
use crate::html::canvas_rendering_context2d_settings::CanvasRenderingContext2DSettings;
use crate::html::image_bitmap::ImageBitmap;

fn with_context<R>(context: &InterfaceCell, function: impl FnOnce(&ContextState) -> R) -> R {
    if let Some(context) = context.object_if::<RenderingContext2D<OnScreen>>() {
        return function(&context);
    }
    function(&context.object::<RenderingContext2D<Offscreen>>())
}

/// Creates the CanvasRenderingContext2D of a canvas element, whose bitmap has the size.
pub(crate) fn create_on_screen_context(
    vm: &Vm,
    canvas: Canvas,
    context_attributes: CanvasRenderingContext2DSettings,
    size: IntSize,
) -> Ref<RenderingContext2D<OnScreen>> {
    let parameters = ContextParameters {
        canvas,
        context_attributes,
        size,
    };
    allocate(vm, |defer_gc| {
        RenderingContext2D::<OnScreen>::new(defer_gc, ContextState::new(defer_gc, parameters))
    })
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

/// https://html.spec.whatwg.org/multipage/canvas.html#concept-canvas-context-lost
#[unsafe(no_mangle)]
pub extern "C" fn web_canvas_2d_context_notify_backing_storage_lost(context: &InterfaceCell) {
    let context = context.object::<RenderingContext2D<OnScreen>>();
    if !context.has_backing_storage() {
        return;
    }
    context.drop_cached_readback();

    // When the user agent detects that the backing storage associated with a canvas context has been lost, then it
    // must queue a global task on the DOM manipulation task source given canvas's relevant global object to run these
    // steps:
    let canvas = context.canvas_handle();
    let Some(realm) = canvas.relevant_realm() else {
        return;
    };
    let vm = Vm::of_this_thread();
    queue_a_global_task(
        vm,
        realm.global_object(),
        TaskSource::DOMManipulation,
        context,
        |_, context| {
            // 1. Let canvas be context's canvas element.
            let canvas = context.canvas_handle();

            // 2. If context's context lost is true, then abort these steps.
            if context.context_is_lost() {
                return;
            }

            // 3. Set context's context lost to true.
            context.set_context_lost(true);

            // AD-HOC: Release the remote context backing the lost storage.
            context.discard_backing_storage();

            // 4. Reset the rendering context to its default state given context.
            context.reset_to_default_state();

            // 5. Let shouldRestore be the result of firing an event named contextlost at canvas, with the cancelable
            //    attribute initialized to true.
            let Some(realm) = canvas.relevant_realm() else {
                return;
            };
            let event = CppEvent::create(realm, "contextlost", false, true, false);
            let should_restore = canvas.event_target().dispatch_event(&event);

            // 6. If shouldRestore is false, then abort these steps.
            if !should_restore {
                return;
            }

            // 7. Attempt to restore context by creating a backing storage using context's attributes and associating them
            //    with context. If this fails, then abort these steps.
            context.ensure_backing_storage();
            if !context.has_backing_storage() {
                return;
            }

            // 8. Set context's context lost to false.
            context.set_context_lost(false);

            // 9. Fire an event named contextrestored at canvas.
            // NB: A contextlost listener can move the canvas to another document, so look its realm up again.
            let Some(realm) = canvas.relevant_realm() else {
                return;
            };
            let event = CppEvent::create(realm, "contextrestored", false, false, false);
            canvas.event_target().dispatch_event(&event);
        },
    );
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
