/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The pointer events of the mouse, and the mouse events that go with them.
//! https://w3c.github.io/pointerevents/#mapping-for-devices-that-support-hover

use core::ffi::c_void;

use ak::fly_string_raw;
use libcompositing_rust::css_pixels::{CssPixelPoint, FfiCssPixelPoint};
use libcompositing_rust::node_slot_id::NodeSlotId;
use libjs_rust::api::Vm;
use libweb_rust::dom::cssom_view::{self, ResizerPointerEvent};
use libweb_rust::html::pointer_input::{self, LightDismissEventType, run_light_dismiss_activities};

use super::capture::PointerCaptureEventsFired;
use super::legacy_mouse::{MouseContext, movement_to};
use super::slider_drag::SliderMouseEvent;
use super::{
    MouseEventCoordinates, NO_BUTTON, PRIMARY_BUTTON, PointerEventPosition, Pointers, dispatch, dispatch_to_window,
    is_connected, node_document,
};
use crate::bindings::dom_node::DomNode;
use crate::bindings::world::on_main_thread;
use crate::pointer_lock::pointer_lock_target;
use crate::ui_events::platform_event::{
    PlatformPointerInput, create_platform_mouse_event, create_platform_pointer_event,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum PointerEventType {
    Down,
    Up,
    Move,
    Cancel,
}

/// What the page let the mouse event of a pointer event do.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum PointerEventDispatchResult {
    RunDefaultActions,
    CancelledByPage,
    MouseEventPrevented,
}

/// An event of the mouse, with what a hit test found under it.
pub(crate) struct MousePointerEvent {
    pub(super) hit_test_target: DomNode,
    /// The node that the press that is going on began at, if one is.
    pub(super) mousedown_target: Option<DomNode>,
    pub(super) coordinates: MouseEventCoordinates,
    pub(super) screen_position: FfiCssPixelPoint,
    /// The box whose resize handle is under the mouse, or the invalid slot.
    pub(super) resize_handle: NodeSlotId,
    pub(super) button: u32,
    pub(super) buttons: u32,
    pub(super) modifiers: u32,
    pub(super) click_count: i32,
    pub(super) event_type: PointerEventType,
}

pub(crate) struct DispatchedPointerEvent {
    /// The node that captured the pointer as the event fired, which the event went to instead of the hit test target,
    /// if any.
    pub(super) pointer_capture_target: Option<DomNode>,
    pub(super) result: PointerEventDispatchResult,
    /// Whether the event ended a resize, which leaves the hover where the resize began.
    pub(super) ended_resize: bool,
}

impl DispatchedPointerEvent {
    const DOCUMENT_REPLACED: Self = Self {
        pointer_capture_target: None,
        result: PointerEventDispatchResult::CancelledByPage,
        ended_resize: false,
    };
}

unsafe extern "C" {
    /// Marks `node` and its ancestors in the flat tree as being activated, up to the first in the top layer, or not.
    /// https://drafts.csswg.org/selectors-4/#useraction-pseudos
    pub(super) fn web_page_set_node_and_ancestors_being_activated(node: *mut c_void, activated: bool);
}

impl Pointers {
    /// https://w3c.github.io/pointerlock/#dfn-pointer-lock-target, if it is in the active document. The events of the
    /// locked pointer go to it, as those of a captured pointer go to the pointer capture target override.
    pub(super) fn pointer_lock_target(&self, vm: &Vm, page_id: u64) -> Option<DomNode> {
        pointer_lock_target(page_id).filter(|&target| self.is_active_document(node_document(vm, target)))
    }

    /// Whether the next pointer event of the mouse goes to a capturing element or a resize drag rather than to the hit
    /// test target.
    pub(super) fn next_mouse_event_is_captured(&self, vm: &Vm, page_id: u64) -> bool {
        // Processing the pending pointer capture before the event makes the pending override the override, or clears the
        // override, and drops a pending override that is no longer connected.
        self.resize_capture_document.get().is_some()
            || self
                .mouse
                .pending_capture_target
                .get()
                .is_some_and(|target| is_connected(vm, target))
            || self.mouse.dragged_media_controls_slider(vm).is_some()
            || self.pointer_lock_target(vm, page_id).is_some()
    }

    /// https://w3c.github.io/pointerevents/#mapping-for-devices-that-support-hover
    pub(super) fn dispatch_a_pointer_event_for_a_device_that_supports_hover(
        &self,
        vm: &Vm,
        context: &MouseContext<'_>,
        event: &MousePointerEvent,
    ) -> DispatchedPointerEvent {
        let Some(document) = self.active_document.get() else {
            return DispatchedPointerEvent::DOCUMENT_REPLACED;
        };
        let mouse = &self.mouse;
        let MousePointerEvent {
            hit_test_target,
            event_type,
            screen_position,
            button,
            buttons,
            modifiers,
            ..
        } = *event;
        let input_at = |coordinates: &MouseEventCoordinates, button| {
            coordinates.input(screen_position, button, buttons, modifiers)
        };

        let movement = if event_type == PointerEventType::Move {
            let previous_screen_position = mouse.previous_screen_position.replace(Some(screen_position));
            // https://w3c.github.io/pointerlock/#dom-mouseevent-movementx
            // But movementX and movementY must continue to provide the change in position of the pointer as when the
            // pointer is unlocked.
            if pointer_lock_target(context.page_id).is_some() {
                context.locked_movement
            } else {
                movement_to(screen_position, previous_screen_position)
            }
        } else {
            FfiCssPixelPoint::default()
        };

        // The capture events that no input makes tell of the modifiers of the last one.
        mouse.modifiers.set(modifiers);

        // INTEROP: Other engines fire lostpointercapture at an element that loses the capture to another before the pointer
        //          moves onto the other, so a listener of the event can still take the capture away from it.
        if let Some(capture_target) = mouse.capture_target.get()
            && is_connected(vm, capture_target)
            && mouse.pending_capture_target.get() != Some(capture_target)
        {
            mouse.capture_target.set(None);
            self.fire_pointer_capture_event(vm, mouse, fly_string_raw!("lostpointercapture"), capture_target);
            if !self.is_active_document(document) {
                return DispatchedPointerEvent::DOCUMENT_REPLACED;
            }
        }

        // INTEROP: Other engines move the pointer onto an element that is about to capture it before the element gets the
        //          capture, so the boundary events toward it come before gotpointercapture.
        // NB: A boundary event listener can redirect the capture, so this follows the pending capture target until it
        //     settles, a few times at most, so listeners that keep redirecting can't keep it going forever.
        const MAX_CAPTURE_TARGET_HOVER_MOVES: usize = 4;
        let mut hovered_capture_target = None;
        for _ in 0..MAX_CAPTURE_TARGET_HOVER_MOVES {
            let pending = mouse.pending_capture_target.get();
            let Some(pending_capture_target) = pending.filter(|&target| is_connected(vm, target)) else {
                break;
            };
            if pending == mouse.capture_target.get() || pending == hovered_capture_target {
                break;
            }
            hovered_capture_target = pending;
            let coordinates = event.coordinates.relative_to(vm, document, pending_capture_target);
            let input = input_at(&coordinates, NO_BUTTON);
            self.track_the_effective_position_of_the_legacy_mouse_pointer(vm, context, pending, Some(&input));
            if !self.is_active_document(document) {
                return DispatchedPointerEvent::DOCUMENT_REPLACED;
            }
        }

        // https://w3c.github.io/pointerevents/#firing-events-using-the-pointerevent-interface
        // 1. If the event is not a gotpointercapture, lostpointercapture, click, auxclick or contextmenu event, run the
        //    process pending pointer capture steps for this PointerEvent.
        if self.process_pending_pointer_capture(vm, mouse) == PointerCaptureEventsFired::Yes {
            if !self.is_active_document(document) {
                return DispatchedPointerEvent::DOCUMENT_REPLACED;
            }
            pointer_input::update_layout(on_main_thread(vm), document.cell());
        }

        // 2. Determine the target at which the event is fired as follows:
        //    - If the pointer capture target override has been set for the pointer, set the target to pointer capture
        //      target override object.
        //    - Otherwise, set the target to the object returned by normal hit test mechanisms.
        // https://w3c.github.io/pointerlock/#dfn-pointer-lock-state
        // The pointer-lock target receives all relevant user generated MouseEvent events: namely, all user-generated
        // mousemove, mousedown, mouseup, click, dblclick, auxclick, and wheel [POINTEREVENTS]. No other elements receive
        // these events while in pointer lock state.
        let pointer_capture_target = self
            .pointer_lock_target(vm, context.page_id)
            .or_else(|| mouse.capture_target.get())
            .or_else(|| mouse.dragged_media_controls_slider(vm));
        let node = pointer_capture_target.unwrap_or(hit_test_target);
        // NB: A chrome widget under the pointer, such as a resize handle, is a hit test result as well.
        let (coordinates, resize_handle) = match pointer_capture_target {
            Some(target) => (event.coordinates.relative_to(vm, document, target), NodeSlotId::INVALID),
            None => (event.coordinates, event.resize_handle),
        };
        // https://w3c.github.io/pointerevents/#chorded-button-interactions
        // A press while another button is already pressed, or a release while another stays pressed, fires a pointermove
        // rather than a pointerdown or pointerup. Its compatibility mouse event is still a mousedown or mouseup.
        let is_chorded = match event_type {
            PointerEventType::Down => buttons & !button != 0,
            PointerEventType::Up => buttons != 0,
            PointerEventType::Move | PointerEventType::Cancel => false,
        };
        let pointer_event_type = if is_chorded { PointerEventType::Move } else { event_type };
        let pointer_event_name = match pointer_event_type {
            PointerEventType::Down => fly_string_raw!("pointerdown"),
            PointerEventType::Up => fly_string_raw!("pointerup"),
            PointerEventType::Move => fly_string_raw!("pointermove"),
            PointerEventType::Cancel => fly_string_raw!("pointercancel"),
        };
        // https://w3c.github.io/pointerevents/#the-button-property
        // Neither buttons nor touch/pen contact changed since last event
        let pointer_button = if event_type == PointerEventType::Move {
            NO_BUTTON
        } else {
            button
        };
        let pointer_event = create_platform_pointer_event(
            vm,
            document,
            pointer_event_name,
            &PlatformPointerInput {
                movement,
                ..input_at(&coordinates, pointer_button)
            },
            None,
        );

        // https://w3c.github.io/pointerevents/#dfn-pointercancel
        // The event's cancelable attribute MUST be false.
        if event_type == PointerEventType::Cancel {
            pointer_event.core().set_cancelable(false);
        }

        // FIXME: 1. If the isPrimary property for the pointer event to be dispatched is false then dispatch the
        //           pointer event and terminate these steps.

        // 2. If the pointer event to be dispatched is a pointerdown, pointerup or pointermove event, or a
        //    pointerleave event at the window, dispatch compatibility mouse transition events as described in
        //    "Tracking the effective position of the legacy mouse pointer".
        if event_type != PointerEventType::Cancel {
            let input = input_at(&coordinates, button);
            self.track_the_effective_position_of_the_legacy_mouse_pointer(vm, context, Some(node), Some(&input));
        }

        // AD-HOC: Update the activated state for the pointed-to element.
        if button == PRIMARY_BUTTON && event_type != PointerEventType::Move {
            let is_down = event_type == PointerEventType::Down;
            let activated_node = if is_down { Some(node) } else { event.mousedown_target };
            if let Some(activated_node) = activated_node {
                // SAFETY: The node is live.
                unsafe { web_page_set_node_and_ancestors_being_activated(activated_node.as_ptr(), is_down) };
            }
        }

        let resize_capture_document = self.resize_capture_document.get();
        // The events above may have changed layout, and chrome widgets are very likely to touch committed boxes.
        if resize_handle != NodeSlotId::INVALID || resize_capture_document.is_some() {
            pointer_input::update_layout(on_main_thread(vm), document.cell());
        }
        let ended_resize =
            resize_capture_document.is_some() && event_type == PointerEventType::Up && button == PRIMARY_BUTTON;
        // NB: Chrome widgets such as resize handles follow the primary button's own presses and releases, chorded or not.
        self.dispatch_chrome_widget_pointer_event(
            vm,
            resize_handle,
            event_type,
            button,
            coordinates.visual_viewport.into(),
        );

        // FIXME: This will be moved to the click event and need to track the targets of the pointerdown and pointerup events.
        //        https://github.com/w3c/pointerevents/pull/460
        // NB: The clientX and clientY of a trusted pointer event are its client coordinates.
        run_light_dismiss_activities(
            on_main_thread(vm),
            node.cell(),
            match pointer_event_type {
                PointerEventType::Down => LightDismissEventType::PointerDown,
                PointerEventType::Up => LightDismissEventType::PointerUp,
                PointerEventType::Move | PointerEventType::Cancel => LightDismissEventType::Other,
            },
            coordinates.viewport.into(),
        );

        // 3. Dispatch the pointer event.
        mouse.last_position.set(Some(PointerEventPosition {
            coordinates,
            screen: screen_position,
        }));
        mouse.buttons.set(if event_type == PointerEventType::Cancel {
            0
        } else {
            buttons
        });
        let kept_presses = &mouse.kept_presses;
        let pointer_event_target = match pointer_event_type {
            PointerEventType::Down => {
                kept_presses.note_pointer_down(vm, node);
                Some(node)
            }
            PointerEventType::Move => Some(node),
            PointerEventType::Cancel if kept_presses.keep_pointer_cancel() => None,
            PointerEventType::Up | PointerEventType::Cancel => Some(kept_presses.target_of_pointer_up(vm, node)),
        };
        let pointer_event_canceled = pointer_event_target.is_some_and(|target| !dispatch(target, &pointer_event));

        // 4. If the pointer event dispatched was pointerdown and event's canceled flag is set, then set the PREVENT MOUSE
        //    EVENT flag for this pointerType.
        if pointer_event_type == PointerEventType::Down && pointer_event_canceled {
            mouse.prevents_mouse_events.set(true);
        }

        // https://w3c.github.io/pointerevents/#implicit-release-of-pointer-capture
        let ends_press = matches!(pointer_event_type, PointerEventType::Up | PointerEventType::Cancel);
        if ends_press {
            self.release_pointer_capture_implicitly(vm, mouse);

            // After running process pending pointer capture steps, if the pointer supports hover, user agent MUST also
            // send corresponding boundary events necessary to reflect the current position of the pointer with no capture.
            // NB: A cancelled pointer leaves the window, which its caller moves it out of.
            if pointer_event_type == PointerEventType::Up
                && pointer_capture_target.is_some()
                && self.is_active_document(document)
            {
                // NB: The listeners of the events above may have invalidated layout.
                pointer_input::update_layout(on_main_thread(vm), document.cell());
                let input = input_at(&event.coordinates, button);
                self.track_the_effective_position_of_the_legacy_mouse_pointer(
                    vm,
                    context,
                    Some(hit_test_target),
                    Some(&input),
                );
            }
        }

        // 5. If the PREVENT MOUSE EVENT flag is not set for this pointerType and the pointer event dispatched was:
        let mut result = PointerEventDispatchResult::MouseEventPrevented;
        if !mouse.prevents_mouse_events.get() {
            let node_document = node_document(vm, node);
            // https://w3c.github.io/pointerevents/#compatibility-mapping-with-mouse-events
            // [T]he target of any mapped mouse event SHOULD be the same target as the respective pointer event unless the
            // target is no longer participating in its ownerDocument's tree. In this case, the mouse event should be fired
            // at the original target's nearest ancestor node (at the time it was removed from the tree) that still
            // participates in its ownerDocument's tree.
            let removed_target_ancestor = self
                .legacy_mouse
                .removed_effective_position_ancestor
                .get()
                .filter(|_| pointer_capture_target.is_none() && !is_connected(vm, node));
            let mut mouse_coordinates = coordinates;
            if let Some(ancestor) = removed_target_ancestor {
                // NB: The offsets of a mouse event are relative to its target.
                pointer_input::update_layout(on_main_thread(vm), node_document.cell());
                mouse_coordinates = coordinates.relative_to(vm, node_document, ancestor);
            }
            let (mouse_event_name, slider_event) = match event_type {
                // - pointerdown, then fire a mousedown event.
                PointerEventType::Down => (fly_string_raw!("mousedown"), SliderMouseEvent::Down),
                // - pointermove, then fire a mousemove event.
                PointerEventType::Move => (fly_string_raw!("mousemove"), SliderMouseEvent::Move),
                // - pointerup, then fire a mouseup event.
                // - pointercancel, then fire a mouseup event at the window.
                PointerEventType::Up | PointerEventType::Cancel => {
                    (fly_string_raw!("mouseup"), SliderMouseEvent::Up(button))
                }
            };
            let mouse_event = create_platform_mouse_event(
                vm,
                document,
                mouse_event_name,
                &PlatformPointerInput {
                    movement,
                    detail: event.click_count,
                    ..input_at(&mouse_coordinates, button)
                },
            );
            let mouse_event_target = removed_target_ancestor.unwrap_or(node);
            let runs_default_actions = match event_type {
                PointerEventType::Down => {
                    kept_presses.note_mouse_down(vm, button, mouse_event_target);
                    dispatch(mouse_event_target, &mouse_event)
                }
                PointerEventType::Move => dispatch(mouse_event_target, &mouse_event),
                PointerEventType::Up => dispatch(
                    kept_presses.target_of_mouse_up(vm, button, mouse_event_target),
                    &mouse_event,
                ),
                PointerEventType::Cancel => {
                    kept_presses.keep_mouse_up_of_cancel(buttons) || dispatch_to_window(node_document, &mouse_event)
                }
            };
            mouse.continue_slider_drag(vm, slider_event, mouse_coordinates.viewport.into());
            result = if runs_default_actions {
                PointerEventDispatchResult::RunDefaultActions
            } else {
                PointerEventDispatchResult::CancelledByPage
            };
        }

        // 6. If the pointer event dispatched was pointerup or pointercancel, clear the PREVENT MOUSE EVENT flag for this
        //    pointerType.
        if ends_press {
            mouse.prevents_mouse_events.set(false);
            kept_presses.reset();
        }

        DispatchedPointerEvent {
            pointer_capture_target,
            result,
            ended_resize,
        }
    }

    fn dispatch_chrome_widget_pointer_event(
        &self,
        vm: &Vm,
        resize_handle: NodeSlotId,
        event_type: PointerEventType,
        button: u32,
        visual_viewport_position: CssPixelPoint,
    ) {
        let captures = |document: DomNode, slot| {
            let event = match event_type {
                PointerEventType::Down => ResizerPointerEvent::Down,
                PointerEventType::Up => ResizerPointerEvent::Up,
                PointerEventType::Move => ResizerPointerEvent::Move,
                PointerEventType::Cancel => ResizerPointerEvent::Cancel,
            };
            cssom_view::resizer_pointer_event(
                on_main_thread(vm),
                document.cell(),
                slot,
                event,
                button == PRIMARY_BUTTON,
                visual_viewport_position,
            )
        };
        if let Some(document) = self.resize_capture_document.get() {
            if captures(document, NodeSlotId::INVALID) {
                return;
            }
            self.resize_capture_document.set(None);
        }

        if resize_handle != NodeSlotId::INVALID
            && let Some(document) = self.active_document.get()
            && captures(document, resize_handle)
        {
            self.resize_capture_document.set(Some(document));
        }
    }

    /// Suppresses the pointer event stream of the mouse, whose press the browser takes over, and answers whether there was
    /// one to suppress. https://w3c.github.io/pointerevents/#dfn-suppress-a-pointer-event-stream
    pub(super) fn cancel_mouse(&self, vm: &Vm, context: &MouseContext<'_>, mousedown_target: DomNode) -> bool {
        // NB: The last pointer event's target is the effective position of the legacy mouse pointer. Once that target is
        //     removed, the pointer is over its nearest connected ancestor.
        let legacy_mouse = &self.legacy_mouse;
        let target = legacy_mouse
            .effective_position
            .get()
            .or_else(|| legacy_mouse.removed_effective_position_ancestor.get());
        let (Some(document), Some(target), Some(last_position)) =
            (self.active_document.get(), target, self.mouse.last_position.get())
        else {
            return false;
        };

        // 1. Fire a pointercancel event.
        // https://w3c.github.io/pointerevents/#dfn-pointercancel
        // The values of the following properties of the pointercancel event MUST match the values of the last dispatched
        // pointer event with the same pointerId: [...] and the coordinates inherited from Mouse Events.
        self.dispatch_a_pointer_event_for_a_device_that_supports_hover(
            vm,
            context,
            &MousePointerEvent {
                hit_test_target: target,
                mousedown_target: Some(mousedown_target),
                coordinates: last_position.coordinates,
                screen_position: last_position.screen,
                resize_handle: NodeSlotId::INVALID,
                button: PRIMARY_BUTTON,
                buttons: self.mouse.buttons.get(),
                modifiers: self.mouse_position.modifiers.get(),
                click_count: 0,
                event_type: PointerEventType::Cancel,
            },
        );

        // NB: Dispatching an event may have disturbed the world.
        if self.is_active_document(document) {
            // 2. Fire a pointerout event.
            // 3. Fire a pointerleave event.
            // NB: Moving the legacy mouse pointer out of the window fires both, along with the compatibility mouse events
            //     of a pointerleave event at the window.
            self.track_the_effective_position_of_the_legacy_mouse_pointer(vm, context, None, None);
        }

        // 4. Implicitly release the pointer capture if the pointer is currently captured.
        // NB: Firing the pointercancel event released the capture, and the caller releases the press.
        true
    }
}
