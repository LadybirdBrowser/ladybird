/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What Page/EventHandler.cpp and HTML/LocalNavigable.cpp ask of the pointers of a navigable, see Page/Pointers.h.

use core::ffi::c_void;
use core::ptr::NonNull;

use libcompositing_rust::css_pixels::{CssPixels, FfiCssPixelPoint};
use libjs_rust::api::{EmbedderCell, Vm};
use libweb_rust::dom::node::NodeCell;
use libweb_rust::html::key_input::EventResult;

use super::contact::{PointerInput, PointerInputOutcome};
use super::legacy_mouse::MouseContext;
use super::mouse::{DispatchedPointerEvent, MousePointerEvent};
use super::{POINTERS_CLASS, Pointers, dom_node};
use crate::bindings::dom_node::DomNode;
use crate::ui_events::platform_event::{PlatformPointerInput, PointerType};

type LentPointers = EmbedderCell<Pointers>;

/// Makes the cell of the pointers of a navigable, which its event handler traces.
///
/// # Safety
///
/// `active_document` must be the active document of the navigable or null.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn web_page_pointers_create(active_document: *mut c_void) -> NonNull<c_void> {
    // SAFETY: Guaranteed by the caller.
    let active_document = unsafe { DomNode::from_ptr(active_document) };
    POINTERS_CLASS
        .allocate(Vm::of_this_thread(), |_| Pointers::new(active_document))
        .as_non_null()
        .cast()
}

/// # Safety
///
/// `active_document` must be the new active document of the navigable or null.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn web_page_pointers_set_active_document(
    pointers: &LentPointers,
    active_document: *mut c_void,
) {
    // SAFETY: Guaranteed by the caller.
    pointers
        .active_document
        .set(unsafe { DomNode::from_ptr(active_document) });
}

/// See [`Pointers::dispatch_a_pointer_event_for_a_device_that_supports_hover`].
///
/// # Safety
///
/// The nodes of the event must be live. Runs script.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn web_page_pointers_dispatch_mouse_event(
    pointers: &LentPointers,
    context: &MouseContext<'_>,
    event: &MousePointerEvent,
) -> DispatchedPointerEvent {
    pointers.dispatch_a_pointer_event_for_a_device_that_supports_hover(Vm::of_this_thread(), context, event)
}

/// See [`Pointers::track_the_effective_position_of_the_legacy_mouse_pointer`].
///
/// # Safety
///
/// `target` must be a live node or null. Runs script.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn web_page_pointers_track_mouse(
    pointers: &LentPointers,
    context: &MouseContext<'_>,
    target: *mut c_void,
    input: Option<&PlatformPointerInput>,
) {
    // SAFETY: Guaranteed by the caller.
    let target = unsafe { DomNode::from_ptr(target) };
    pointers.track_the_effective_position_of_the_legacy_mouse_pointer(Vm::of_this_thread(), context, target, input);
}

/// See [`Pointers::cancel_mouse`].
///
/// # Safety
///
/// `mousedown_target` must be a live node or null. Runs script.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn web_page_pointers_cancel_mouse(
    pointers: &LentPointers,
    context: &MouseContext<'_>,
    mousedown_target: *mut c_void,
) -> bool {
    pointers.cancel_mouse(Vm::of_this_thread(), context, mousedown_target)
}

/// What the hover of the mouse depends on. Laid out as MouseHoverState in Page/Pointers.h.
#[repr(C)]
pub(crate) struct MouseHoverState {
    /// Whether the mouse, rather than a touch or a pen, moved the effective legacy mouse pointer position last.
    follows_mouse: bool,
    is_captured: bool,
    /// Whether what the mouse was over was removed, which leaves it over an ancestor of that.
    left_a_removed_node: bool,
}

#[unsafe(no_mangle)]
pub(crate) extern "C" fn web_page_pointers_mouse_hover_state(pointers: &LentPointers) -> MouseHoverState {
    MouseHoverState {
        follows_mouse: pointers.legacy_mouse.pointer_type.get() == PointerType::Mouse,
        is_captured: pointers.mouse.is_captured(),
        left_a_removed_node: pointers.mouse_left_a_removed_node(),
    }
}

/// Whether both the pointer events and the mouse events of the mouse went to `node` last.
#[unsafe(no_mangle)]
pub(crate) extern "C" fn web_page_pointers_mouse_is_over(pointers: &LentPointers, node: &NodeCell) -> bool {
    let is_node = |target: Option<DomNode>| target.is_some_and(|target| core::ptr::eq(target.cell(), node));
    is_node(pointers.legacy_mouse.effective_position.get()) && is_node(pointers.legacy_mouse.pointer_target.get())
}

/// See [`Pointers::next_mouse_event_is_captured`].
#[unsafe(no_mangle)]
pub(crate) extern "C" fn web_page_pointers_next_mouse_event_is_captured(pointers: &LentPointers, page_id: u64) -> bool {
    pointers.next_mouse_event_is_captured(Vm::of_this_thread(), page_id)
}

/// See `Pointer::start_slider_drag_for_press`.
///
/// # Safety
///
/// Runs script.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn web_page_pointers_start_slider_drag_for_mouse_press(
    pointers: &LentPointers,
    pressed_node: NonNull<NodeCell>,
    viewport_position: FfiCssPixelPoint,
    button: u32,
    modifiers: u32,
) {
    // SAFETY: C++ lends a live node.
    let pressed_node = unsafe { dom_node(pressed_node) };
    pointers.mouse.start_slider_drag_for_press(
        Vm::of_this_thread(),
        pressed_node,
        viewport_position.into(),
        button,
        modifiers,
    );
}

/// Why the mouse loses its capture and the drag of a slider without an event of its own. Laid out as MouseRelease in
/// Page/Pointers.h.
#[repr(u8)]
#[allow(dead_code, reason = "C++ passes the variants")]
#[derive(Clone, Copy)]
pub(crate) enum MouseRelease {
    /// The pointer is locked, which releases the capture with the next event.
    PointerLock,
    /// The press ended in another document, so no pointerup here releases a capture it set, and the mouse holds no button
    /// that a capture needs.
    PressEndedElsewhere,
}

/// # Safety
///
/// Runs script.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn web_page_pointers_release_mouse(pointers: &LentPointers, release: MouseRelease) {
    let mouse = &pointers.mouse;
    mouse.slider_drag.replace(None);
    match release {
        MouseRelease::PointerLock => mouse.pending_capture_target.set(None),
        MouseRelease::PressEndedElsewhere => {
            mouse.buttons.set(0);
            if mouse.is_captured() && pointers.active_document.get().is_some() {
                pointers.release_pointer_capture_implicitly(Vm::of_this_thread(), mouse);
            }
        }
    }
}

/// See [`Pointers::forget_active_document`].
#[unsafe(no_mangle)]
pub(crate) extern "C" fn web_page_pointers_forget_active_document(pointers: &LentPointers) {
    pointers.forget_active_document(Vm::of_this_thread());
}

/// See [`Pointers::clear_hover_for_next_test`].
#[unsafe(no_mangle)]
pub(crate) extern "C" fn web_page_pointers_clear_hover_for_next_test(
    pointers: &LentPointers,
    context: &MouseContext<'_>,
) {
    pointers.clear_hover_for_next_test(Vm::of_this_thread(), context);
}

/// Has the movement of the next move of each pointer start from the same place on the screen, as the zoom of the browser
/// changes how many device pixels a CSS pixel is.
#[unsafe(no_mangle)]
pub(crate) extern "C" fn web_page_pointers_did_change_browser_zoom(
    pointers: &LentPointers,
    previous_device_pixels_per_css_pixel: f64,
    device_pixels_per_css_pixel: f64,
) {
    let rescale = |coordinate: CssPixels| {
        let device_coordinate = ((coordinate.to_double() * previous_device_pixels_per_css_pixel) as f32).round();
        CssPixels::nearest_value_for(f64::from(device_coordinate) / device_pixels_per_css_pixel)
    };
    pointers.for_each_pointer(|pointer| {
        let position = pointer.previous_screen_position.get().map(|position| FfiCssPixelPoint {
            x: rescale(position.x),
            y: rescale(position.y),
        });
        pointer.previous_screen_position.set(position);
    });
}

/// See [`Pointers::did_remove_nodes_from`].
///
/// # Safety
///
/// `parent` must be a live node.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn web_page_pointers_did_remove_nodes_from(pointers: &LentPointers, parent: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    pointers.did_remove_nodes_from(Vm::of_this_thread(), unsafe { DomNode::from_cell(parent) });
}

/// See [`Pointers::handle_pointer_input`].
///
/// # Safety
///
/// Runs script.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn web_page_pointers_handle_input(
    pointers: &LentPointers,
    input: &PointerInput<'_>,
    outcome: &mut PointerInputOutcome,
) -> EventResult {
    pointers.handle_pointer_input(Vm::of_this_thread(), input, Some(outcome))
}
