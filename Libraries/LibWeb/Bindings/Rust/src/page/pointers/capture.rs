/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Pointer capture, https://w3c.github.io/pointerevents/#pointer-capture

use ak::{Utf16String, fly_string_raw};
use libcompositing_rust::css_pixels::FfiCssPixelPoint;
use libjs_rust::api::Vm;
use libweb_rust::html::pointer_input;

use super::{
    MouseEventCoordinates, NO_BUTTON, Pointer, Pointers, dispatch, is_connected, node_document, pointers_of_document,
    pointers_of_page,
};
use crate::bindings::dom_node::DomNode;
use crate::bindings::world::on_main_thread;
use crate::bindings::{Exception, WebIdlResult};
use crate::pointer_lock::{page_id_of_document, pointer_lock_target};
use crate::ui_events::platform_event::{PointerType, create_platform_pointer_event};
use crate::ui_events::pointer_event::MOUSE_POINTER_ID;

/// Whether processing the pending pointer capture of a pointer fired events, which may have disturbed the world.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum PointerCaptureEventsFired {
    No,
    Yes,
}

impl Pointers {
    /// https://w3c.github.io/pointerevents/#process-pending-pointer-capture
    pub(super) fn process_pending_pointer_capture(&self, vm: &Vm, pointer: &Pointer) -> PointerCaptureEventsFired {
        let is_removed = |node: Option<DomNode>| node.is_some_and(|node| !is_connected(vm, node));

        // https://w3c.github.io/pointerevents/#implicit-release-of-pointer-capture
        // When the pointer capture target override is no longer connected, the pointer capture target override SHOULD be
        // set to the document. When the pending pointer capture target override is no longer connected, the pending
        // pointer capture target override node SHOULD be cleared.
        if is_removed(pointer.pending_capture_target.get()) {
            pointer.pending_capture_target.set(None);
        }
        if let Some(capture_target) = pointer.capture_target.get().filter(|&node| is_removed(Some(node))) {
            pointer.capture_target.set(Some(node_document(vm, capture_target)));
        }

        let pointer_capture_target_override = pointer.capture_target.get();
        let mut pending_pointer_capture_target_override = pointer.pending_capture_target.get();
        let mut events_fired = PointerCaptureEventsFired::No;

        // 1. If the pointer capture target override for this pointer is set and is not equal to the pending pointer
        //    capture target override, then fire a pointer event named lostpointercapture at the pointer capture target
        //    override node.
        if let Some(target) = pointer_capture_target_override
            && pointer_capture_target_override != pending_pointer_capture_target_override
        {
            self.fire_pointer_capture_event(vm, pointer, fly_string_raw!("lostpointercapture"), target);
            events_fired = PointerCaptureEventsFired::Yes;

            // NB: A listener of the event may have removed the pending pointer capture target override, which is then
            //     cleared, as above.
            if is_removed(pending_pointer_capture_target_override) {
                if pointer.pending_capture_target.get() == pending_pointer_capture_target_override {
                    pointer.pending_capture_target.set(None);
                }
                pending_pointer_capture_target_override = None;
            }
        }

        // 2. If the pending pointer capture target override for this pointer is set and is not equal to the pointer
        //    capture target override, then fire a pointer event named gotpointercapture at the pending pointer capture
        //    target override.
        if let Some(target) = pending_pointer_capture_target_override
            && pending_pointer_capture_target_override != pointer_capture_target_override
        {
            self.fire_pointer_capture_event(vm, pointer, fly_string_raw!("gotpointercapture"), target);
            events_fired = PointerCaptureEventsFired::Yes;
        }

        // 3. Set the pointer capture target override to the pending pointer capture target override, if set. Otherwise,
        //    clear the pointer capture target override.
        // NB: A listener of the events above may have set or released the capture again, which the override follows.
        pointer.capture_target.set(pointer.pending_capture_target.get());

        // NB: A listener of the events above may have removed the capturing element as well. Its document then holds the
        //     capture, and loses it before the pointer event these steps precede rather than at the one after.
        if let Some(capture_target) = pointer.capture_target.get().filter(|&node| is_removed(Some(node))) {
            pointer.pending_capture_target.set(None);
            pointer.capture_target.set(None);
            let document = node_document(vm, capture_target);
            self.fire_pointer_capture_event(vm, pointer, fly_string_raw!("lostpointercapture"), document);
            events_fired = PointerCaptureEventsFired::Yes;
        }
        events_fired
    }

    /// Fires a pointer capture event at `target`, whose type is the interned string with the raw word `event_type`.
    ///
    /// https://w3c.github.io/pointerevents/#the-gotpointercapture-event
    /// https://w3c.github.io/pointerevents/#the-lostpointercapture-event
    pub(super) fn fire_pointer_capture_event(&self, vm: &Vm, pointer: &Pointer, event_type: usize, target: DomNode) {
        let document = node_document(vm, target);
        // The event tells where the pointer is, which is where its last pointer event went.
        let (mut coordinates, mut screen_position) = (MouseEventCoordinates::default(), FfiCssPixelPoint::default());
        if let Some(last_position) = pointer.last_position.get() {
            // NB: The listeners of the events fired before this one may have invalidated layout.
            pointer_input::update_layout(on_main_thread(vm), document.cell());
            coordinates = last_position.coordinates.relative_to(vm, document, target);
            screen_position = last_position.screen;
        }
        let event = if pointer.pointer_type() == PointerType::Mouse {
            let input = coordinates.input(
                screen_position,
                NO_BUTTON,
                pointer.buttons.get(),
                pointer.modifiers.get(),
            );
            create_platform_pointer_event(vm, document, event_type, &input, None)
        } else {
            pointer.create_event(
                vm,
                document,
                target,
                event_type,
                coordinates,
                screen_position,
                NO_BUTTON,
            )
        };
        // Bubbles: Yes. Cancelable: No. Composed: Yes.
        event.core().set_cancelable(false);
        dispatch(target, &event);
    }

    /// https://w3c.github.io/pointerevents/#implicit-release-of-pointer-capture
    pub(super) fn release_pointer_capture_implicitly(&self, vm: &Vm, pointer: &Pointer) {
        // Immediately after firing the pointerup or pointercancel events, the user agent MUST clear the pending pointer
        // capture target override for the pointerId of the pointerup or pointercancel event that was just dispatched, and
        // then run process pending pointer capture steps to fire lostpointercapture if necessary.
        pointer.pending_capture_target.set(None);
        self.process_pending_pointer_capture(vm, pointer);
    }
}

/// https://w3c.github.io/pointerevents/#dfn-active-pointer
fn pointer_id_names_an_active_pointer(vm: &Vm, document: DomNode, pointer_id: i32) -> bool {
    pointer_id == MOUSE_POINTER_ID
        || pointers_of_page(vm, document).values().iter().any(|pointers| {
            pointers
                .with_pointer(pointer_id, Pointer::is_active_pointer)
                .unwrap_or(false)
        })
}

fn no_active_pointer() -> Exception {
    Exception::Dom(
        "NotFoundError",
        Utf16String::from_utf8("No active pointer has the given pointerId"),
    )
}

/// https://w3c.github.io/pointerevents/#setting-pointer-capture
pub(crate) fn set_pointer_capture(vm: &Vm, element: DomNode, pointer_id: i32) -> WebIdlResult<()> {
    let document = node_document(vm, element);

    // 1. If the pointerId provided as the method's argument does not match any of the active pointers, then throw a
    //    "NotFoundError" DOMException.
    if !pointer_id_names_an_active_pointer(vm, document, pointer_id) {
        return Err(no_active_pointer());
    }

    // 2. Let the pointer be the active pointer specified by the given pointerId.
    // 3. If the element is not connected, throw an "InvalidStateError" DOMException.
    if !is_connected(vm, element) {
        return Err(Exception::Dom(
            "InvalidStateError",
            Utf16String::from_utf8("Cannot set pointer capture on an element that is not connected"),
        ));
    }

    // 4. If this method is invoked while the element's node document has a locked element, throw an "InvalidStateError"
    //    DOMException.
    if pointer_lock_target(page_id_of_document(document)).is_some_and(|locked| node_document(vm, locked) == document) {
        return Err(Exception::Dom(
            "InvalidStateError",
            Utf16String::from_utf8("Cannot set pointer capture while the pointer is locked"),
        ));
    }

    // 5. If the pointer is not in the active buttons state or the element's node document is not the active document
    //    of the pointer, then terminate these steps.
    // 6. For the specified pointerId, set the pending pointer capture target override to the Element on which this
    //    method was invoked.
    if let Some(pointers) = pointers_of_document(document) {
        pointers.with_pointer(pointer_id, |pointer| {
            if pointer.is_active_pointer() && pointer.buttons.get() != 0 {
                pointer.pending_capture_target.set(Some(element));
            }
        });
    }
    Ok(())
}

/// https://w3c.github.io/pointerevents/#releasing-pointer-capture
pub(crate) fn release_pointer_capture(vm: &Vm, element: DomNode, pointer_id: i32) -> WebIdlResult<()> {
    // 1. If the pointerId provided as the method's argument does not match any of the active pointers and these steps
    //    are not being invoked as a result of the implicit release of pointer capture, then throw a "NotFoundError"
    //    DOMException.
    let document = node_document(vm, element);
    if !pointer_id_names_an_active_pointer(vm, document, pointer_id) {
        return Err(no_active_pointer());
    }

    // 2. If hasPointerCapture is false for the Element with the specified pointerId, then terminate these steps.
    // 3. For the specified pointerId, clear the pending pointer capture target override, if set.
    if let Some(pointers) = pointers_of_document(document) {
        pointers.with_pointer(pointer_id, |pointer| {
            if pointer.pending_capture_target.get() == Some(element) {
                pointer.pending_capture_target.set(None);
            }
        });
    }
    Ok(())
}

/// https://w3c.github.io/pointerevents/#dom-element-haspointercapture
pub(crate) fn has_pointer_capture(vm: &Vm, element: DomNode, pointer_id: i32) -> bool {
    // Indicates whether the element on which this method is invoked has pointer capture for the pointer identified by
    // the argument pointerId. In particular, returns true if the pending pointer capture target override for pointerId
    // is set to the element on which this method is invoked, and false otherwise.
    pointers_of_document(node_document(vm, element))
        .and_then(|pointers| {
            pointers.with_pointer(pointer_id, |pointer| {
                pointer.pending_capture_target.get() == Some(element)
            })
        })
        .unwrap_or(false)
}
