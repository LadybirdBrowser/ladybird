/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What Page/EventHandler.cpp and HTML/LocalNavigable.cpp ask of the pointers of a navigable, see Page/Pointers.h.

use core::ffi::c_void;
use core::ptr::NonNull;

use libcompositing_rust::css_pixels::{CssPixels, FfiCssPixelPoint, FfiCssPixelRect};
use libjs_rust::api::{EmbedderCell, Vm};
use libweb_rust::dom::node::NodeCell;
use libweb_rust::html::drag_and_drop::draggable_inclusive_ancestor;
use libweb_rust::html::key_input::EventResult;

use super::contact::{PointerInput, PointerInputOutcome};
use super::context_menu::{ContextMenu, ContextMenuTarget, ContextMenuText};
use super::dragging::DragInputType;
use super::hover::HoverUpdate;
use super::legacy_mouse::MouseContext;
use super::mouse_input::MouseInput;
use super::wheel::WheelInput;
use super::{POINTERS_CLASS, Pointers};
use crate::bindings::dom_node::DomNode;
use crate::bindings::world::on_main_thread;
use crate::html::drag_and_drop::DraggedFile;
use crate::html::navigable_scrolling::for_pointers::{self as scrolls, AsyncScrollOperation};

pub(super) type LentPointers = EmbedderCell<Pointers>;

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
    let document = unsafe { DomNode::from_ptr(active_document) };
    if pointers.active_document.get() != document {
        pointers.context_menu_target.clear();
        pointers.context_menu_target_id.set(0);
    }
    pointers.active_document.set(document);
}

/// See [`Pointers::handle_mouse_input`].
///
/// # Safety
///
/// The nodes of the input must be live. Runs script.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn web_page_pointers_handle_mouse_input(
    pointers: &LentPointers,
    context: &MouseContext<'_>,
    input: &MouseInput,
    outcome: &mut PointerInputOutcome,
) -> EventResult {
    pointers.handle_mouse_input(Vm::of_this_thread(), context, input, outcome)
}

/// See [`Pointers::handle_wheel`].
///
/// # Safety
///
/// Runs script.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn web_page_pointers_handle_wheel(
    pointers: &LentPointers,
    context: &MouseContext<'_>,
    input: &WheelInput,
    operation: Option<&mut AsyncScrollOperation>,
    outcome: Option<&mut PointerInputOutcome>,
) -> EventResult {
    pointers.handle_wheel(Vm::of_this_thread(), context, input, operation, outcome)
}

/// See [`Pointers::handle_pinch`].
///
/// # Safety
///
/// Runs script.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn web_page_pointers_handle_pinch(
    pointers: &LentPointers,
    context: &MouseContext<'_>,
    input: &WheelInput,
    outcome: &mut PointerInputOutcome,
) -> EventResult {
    pointers.handle_pinch(Vm::of_this_thread(), context, input, outcome)
}

/// See [`Pointers::update_hover`].
///
/// # Safety
///
/// The nodes of the update must be live. Runs script.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn web_page_pointers_update_hover(
    pointers: &LentPointers,
    context: &MouseContext<'_>,
    update: &HoverUpdate,
) {
    pointers.update_hover(Vm::of_this_thread(), context, update);
}

/// See [`Pointers::handle_drag_and_drop`].
///
/// # Safety
///
/// `files` must point to `file_count` files, whose contents pass to the call. Runs script.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn web_page_pointers_handle_drag_and_drop(
    pointers: &LentPointers,
    context: &MouseContext<'_>,
    input_type: DragInputType,
    input: &MouseInput,
    files: *mut DraggedFile<'_>,
    file_count: usize,
) -> EventResult {
    // SAFETY: Guaranteed by the caller.
    let files = (0..file_count)
        .map(|index| unsafe { files.add(index).read() })
        .collect();
    pointers.handle_drag_and_drop(Vm::of_this_thread(), context, input_type, input, files)
}

/// Records where the mouse is, which input that is not handled here tells of.
#[unsafe(no_mangle)]
pub(crate) extern "C" fn web_page_pointers_record_mouse_position(
    pointers: &LentPointers,
    input: &MouseInput,
    handles_outdated_input: bool,
) {
    pointers.record_mouse_position(handles_outdated_input, input);
}

/// What C++ asks of the mouse. Laid out as MouseState in Page/Pointers.h.
#[repr(C)]
pub(crate) struct MouseState {
    /// Where the mouse was seen last, in the visual viewport.
    position: FfiCssPixelPoint,
    screen_position: FfiCssPixelPoint,
    /// Whether the mouse is over the navigable.
    has_position: bool,
    is_selecting: bool,
    is_dragging_and_dropping: bool,
    /// Whether the press that is going on may start, or started, a drag and drop.
    press_is_drag_candidate: bool,
}

#[unsafe(no_mangle)]
pub(crate) extern "C" fn web_page_pointers_mouse_state(pointers: &LentPointers, state: &mut MouseState) {
    let mouse = &pointers.mouse_position;
    *state = MouseState {
        position: mouse.last.get().unwrap_or_default(),
        screen_position: mouse.screen.get(),
        has_position: mouse.last.get().is_some(),
        is_selecting: pointers.selection.is_going_on(),
        is_dragging_and_dropping: pointers.is_dragging_and_dropping(),
        press_is_drag_candidate: pointers.press.is_drag_candidate.get(),
    };
}

pub(super) fn as_ptr(node: Option<DomNode>) -> *mut c_void {
    node.map_or(core::ptr::null_mut(), |node| node.as_ptr())
}

/// See [`Pointers::node_at`].
#[unsafe(no_mangle)]
pub(crate) extern "C" fn web_page_pointers_node_at(pointers: &LentPointers, position: FfiCssPixelPoint) -> *mut c_void {
    as_ptr(pointers.node_at(Vm::of_this_thread(), position.into()))
}

/// See [`Pointers::dictionary_lookup_range_at`].
#[unsafe(no_mangle)]
pub(crate) extern "C" fn web_page_pointers_dictionary_lookup_range_at(
    pointers: &LentPointers,
    position: FfiCssPixelPoint,
) -> Option<NonNull<c_void>> {
    pointers.dictionary_lookup_range_at(Vm::of_this_thread(), position.into())
}

/// Writes what `menu` is about to `target`, see [`ContextMenu::find_target`]. Answers whether there is anything.
///
/// # Safety
///
/// The document and the target of the menu must be live.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn web_page_find_context_menu_target(
    menu: &ContextMenu,
    target: &mut ContextMenuTarget,
) -> bool {
    match menu.find_target(Vm::of_this_thread()) {
        Some(found) => {
            *target = found;
            true
        }
        None => false,
    }
}

/// See [`Pointers::select_text_for_context_menu`].
///
/// # Safety
///
/// `link` must be a live node or null. Runs script.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn web_page_pointers_select_text_for_context_menu(
    pointers: &LentPointers,
    menu: &ContextMenu,
    link: Option<&NodeCell>,
    text: &mut ContextMenuText,
) {
    *text = pointers.select_text_for_context_menu(Vm::of_this_thread(), menu, link);
}

/// See [`Pointers::open_keyboard_context_menu`].
///
/// # Safety
///
/// Runs script.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn web_page_pointers_open_keyboard_context_menu(
    pointers: &LentPointers,
    modifiers: u32,
    outcome: &mut PointerInputOutcome,
) {
    pointers.open_keyboard_context_menu(Vm::of_this_thread(), modifiers, outcome);
}

/// Runs a tick of the auto scrolls of the navigable, and has the selection that the mouse makes follow.
///
/// # Safety
///
/// Runs script.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn web_page_pointers_run_auto_scrolls(pointers: &LentPointers, frame_timestamp: f64) {
    if let Some(document) = pointers.active_document.get()
        && let Some(point) =
            scrolls::run_auto_scrolls(document.cell(), frame_timestamp, pointers.selection.is_going_on())
    {
        pointers.extend_selection(Vm::of_this_thread(), document, point);
    }
}

/// What a clock lane reads of a drag selecting the page's text by characters, which it shows beside a task. Laid out as
/// SelectionDragForLanes in Page/Pointers.h.
#[repr(C)]
pub(crate) struct SelectionDragForLanes {
    /// See [`libweb_rust::html::mouse_selection::SelectionDrag`]. No drag has an anchor of 0.
    anchor: u32,
    anchor_offset: u32,
    anchor_child: u32,
    /// The scrollport that an auto scroll keeps the mouse in, or an empty one.
    scrollport: FfiCssPixelRect,
}

/// Writes the drag to `lanes_drag`, if there is one.
#[unsafe(no_mangle)]
pub(crate) extern "C" fn web_page_pointers_selection_drag_for_lanes(
    pointers: &LentPointers,
    lanes_drag: &mut SelectionDragForLanes,
) {
    let vm = Vm::of_this_thread();
    let Some(document) = pointers.active_document.get() else {
        return;
    };
    // NB: A press on something draggable drags it once the pointer leaves the drag threshold, which ends the selection.
    let drags_something_else = || {
        pointers.press.is_drag_candidate.get()
            && pointers
                .press
                .target
                .get()
                .is_some_and(|target| draggable_inclusive_ancestor(on_main_thread(vm), target.cell()).is_some())
    };
    let Some(drag) = pointers
        .selection
        .drag_for_lanes(on_main_thread(vm), document.cell())
        .filter(|_| !drags_something_else())
    else {
        return;
    };
    let scrollport = pointers
        .has_started_auto_scroll
        .get()
        .then(|| scrolls::auto_scroll_scrollport(document.cell()))
        .flatten();
    *lanes_drag = SelectionDragForLanes {
        anchor: drag.anchor,
        anchor_offset: drag.anchor_offset,
        anchor_child: drag.anchor_child,
        scrollport: scrollport.map(Into::into).unwrap_or_default(),
    };
}

/// Why the mouse loses what it holds without an event of its own. Laid out as MouseRelease in Page/Pointers.h.
#[repr(u8)]
#[allow(dead_code, reason = "C++ passes the variants")]
#[derive(Clone, Copy)]
pub(crate) enum MouseRelease {
    /// The pointer is locked, which releases the capture with the next event.
    PointerLock,
    /// The press ended in another document, so no pointerup here releases a capture it set, and the mouse holds no button
    /// that a capture needs.
    PressEndedElsewhere,
    /// The primary button was released during a press of several buttons, maybe where its mouseup could not reach this
    /// document. What only the primary button does ends, while the press goes on for the buttons still held.
    PrimaryButtonReleasedElsewhere,
    /// A press anywhere ends a middle button scroll, which keeps the count of the clicks.
    MiddleButtonScrollEnds,
    /// The navigable is gone, and with it the image of what is dragged.
    NavigableDestroyed,
    /// A test starts afresh.
    TestEnded,
}

/// # Safety
///
/// Runs script.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn web_page_pointers_release_mouse(pointers: &LentPointers, release: MouseRelease) {
    let mouse = &pointers.mouse;
    match release {
        MouseRelease::PointerLock => {
            mouse.end_media_controls_slider_drag(Vm::of_this_thread());
            mouse.slider_drag.replace(None);
            mouse.pending_capture_target.set(None);
        }
        MouseRelease::PressEndedElsewhere => {
            pointers.wheel_latch.clear();
            pointers.end_press_elsewhere();
            mouse.slider_drag.replace(None);
            mouse.buttons.set(0);
            if mouse.is_captured() && pointers.active_document.get().is_some() {
                pointers.release_pointer_capture_implicitly(Vm::of_this_thread(), mouse);
            }
            // NB: The mouseup event may have gone to another document, but the choice stays, so the page hears of it.
            mouse.end_list_box_press(Vm::of_this_thread(), false);
        }
        MouseRelease::PrimaryButtonReleasedElsewhere => {
            pointers.press.is_drag_candidate.set(false);
            pointers.stop_selection();
            mouse.end_media_controls_slider_drag(Vm::of_this_thread());
            mouse.end_list_box_press(Vm::of_this_thread(), false);
        }
        MouseRelease::MiddleButtonScrollEnds => pointers.clear_press(pointers.press.click_count.get()),
        MouseRelease::NavigableDestroyed => pointers.drop_drag_feedback(),
        MouseRelease::TestEnded => {
            pointers.clear_press(0);
            pointers.stop_selection();
            pointers.abandon_drag_and_drop();
        }
    }
}

/// See [`Pointers::forget_active_document`].
#[unsafe(no_mangle)]
pub(crate) extern "C" fn web_page_pointers_forget_active_document(pointers: &LentPointers) {
    pointers.wheel_latch.clear();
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

/// Has the movement of the next move of each pointer start from the same place on the screen, and the mouse rest where it
/// is on it, as the zoom of the browser changes how many device pixels a CSS pixel is.
#[unsafe(no_mangle)]
pub(crate) extern "C" fn web_page_pointers_did_change_browser_zoom(
    pointers: &LentPointers,
    previous_device_pixels_per_css_pixel: f64,
    device_pixels_per_css_pixel: f64,
    is_top_level_traversable: bool,
) {
    let rescale_coordinate = |coordinate: CssPixels| {
        let device_coordinate = ((coordinate.to_double() * previous_device_pixels_per_css_pixel) as f32).round();
        CssPixels::nearest_value_for(f64::from(device_coordinate) / device_pixels_per_css_pixel)
    };
    let rescale = |position: FfiCssPixelPoint| FfiCssPixelPoint {
        x: rescale_coordinate(position.x),
        y: rescale_coordinate(position.y),
    };
    pointers.for_each_pointer(|pointer| {
        let position = &pointer.previous_screen_position;
        position.set(position.get().map(rescale));
    });
    let mouse = &pointers.mouse_position;
    mouse.screen.set(rescale(mouse.screen.get()));
    mouse
        .last
        .set(mouse.last.get().filter(|_| is_top_level_traversable).map(rescale));
    pointers.note_hover_may_be_stale();
}

/// See [`Pointers::did_remove_nodes_from`].
///
/// # Safety
///
/// `parent` must be a live node.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn web_page_pointers_did_remove_nodes_from(pointers: &LentPointers, parent: &NodeCell) {
    pointers.did_remove_nodes_from(Vm::of_this_thread(), DomNode::from(parent));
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
