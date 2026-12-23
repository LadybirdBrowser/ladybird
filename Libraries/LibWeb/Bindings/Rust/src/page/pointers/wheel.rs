/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The wheel events of the mouse, and those that a pinch of a touchpad fires. Page/EventHandler.cpp latches the wheel to its
//! target, and scrolls by it.

use libcompositing_rust::css_pixels::{CssPixelPoint, FfiCssPixelPoint};
use libcompositing_rust::node_slot_id::NodeSlotId;
use libjs_rust::api::Vm;
use libweb_rust::html::key_input::EventResult;
use libweb_rust::html::pointer_input;

use super::contact::{ContentPointers, HitTarget, PointerInputOutcome, coordinates_at};
use super::legacy_mouse::MouseContext;
use super::{Pointers, dispatch, dom_node};
use crate::bindings::world::on_main_thread;
use crate::ui_events::platform_event::{KEY_MODIFIER_CTRL, create_platform_wheel_event};

/// Laid out as WheelInput in Page/Pointers.h.
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct WheelInput {
    /// Where the mouse is in the visual viewport of the document that the input is for.
    position: FfiCssPixelPoint,
    screen_position: FfiCssPixelPoint,
    /// A UIEvents::MouseButton.
    button: u32,
    /// UIEvents::MouseButton flags.
    buttons: u32,
    /// UIEvents::KeyModifier flags.
    modifiers: u32,
    is_cancelable: bool,
    delta_x: f64,
    delta_y: f64,
    tick_120ths_x: f64,
    tick_120ths_y: f64,
}

impl Pointers {
    /// Dispatches the wheel event of the input, which goes to the box in `hit`. Runs script.
    pub(super) fn dispatch_wheel_event(
        &self,
        vm: &Vm,
        page_id: u64,
        hit: NodeSlotId,
        input: &WheelInput,
    ) -> EventResult {
        let cx = on_main_thread(vm);
        let Some(document) = self.fully_active_document() else {
            return EventResult::Dropped;
        };
        let Some((node, slot)) = pointer_input::wheel_event_target_of_box(cx, document.cell(), hit) else {
            return EventResult::Dropped;
        };
        // NB: The pointer-lock target gets the wheel events of a locked pointer, also when it has no box that the event
        //     could be aimed at, see EventHandler::handle_mousewheel().
        let target = self
            .pointer_lock_target(vm, page_id)
            // SAFETY: The target of a hit is live.
            .unwrap_or_else(|| unsafe { dom_node(node) });

        let position = CssPixelPoint::from(input.position);
        let viewport_position = pointer_input::map_to_layout_viewport(cx, document.cell(), position);
        let coordinates = coordinates_at(vm, document, position, viewport_position, Some(slot));
        let event = create_platform_wheel_event(
            vm,
            document,
            &coordinates.input(input.screen_position, input.button, input.buttons, input.modifiers),
            (input.delta_x, input.delta_y),
            (input.tick_120ths_x, input.tick_120ths_y),
            input.is_cancelable,
        );
        if dispatch(target, &event) {
            EventResult::Accepted
        } else {
            EventResult::Cancelled
        }
    }

    /// Dispatches the wheel event of a pinch of a touchpad to what is under the mouse. Runs script.
    pub(super) fn handle_pinch(
        &self,
        vm: &Vm,
        context: &MouseContext<'_>,
        input: &WheelInput,
        outcome: &mut PointerInputOutcome,
    ) -> EventResult {
        let Some(document) = self.fully_active_document() else {
            return EventResult::Dropped;
        };
        if !pointer_input::update_layout(on_main_thread(vm), document.cell()) {
            return EventResult::Dropped;
        }
        let position = input.position.into();
        let hit = HitTarget::at(vm, document, position);
        let (Some(_), Some(slot)) = (hit.node, hit.slot) else {
            return EventResult::Dropped;
        };
        // A wheel event belongs to the nested document's event path. It does not bubble through the iframe element
        // into this document, and an uncanceled child event must not give the parent another chance to cancel it.
        if let Some((container, position)) = hit.content(vm, document, position) {
            let content = ContentPointers::of(container);
            let Some(child) = content.local() else {
                return content.leave_to_another_process(container, position.into(), Some(outcome));
            };
            let input = WheelInput {
                position: position.into(),
                ..*input
            };
            return child.handle_pinch(vm, &context.for_content(vm, container, &content), &input, outcome);
        }
        let input = WheelInput {
            modifiers: input.modifiers | KEY_MODIFIER_CTRL,
            ..*input
        };
        self.dispatch_wheel_event(vm, context.page_id, slot, &input)
    }
}
