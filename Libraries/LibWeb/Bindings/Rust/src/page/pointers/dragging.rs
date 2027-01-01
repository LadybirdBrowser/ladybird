/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The drag and drop that the mouse does, or that enters the page from outside of it.

use libjs_rust::api::Vm;
use libweb_rust::dom::bindings as dom_bindings;
use libweb_rust::html::cursor::StandardCursor;
use libweb_rust::html::key_input::EventResult;
use libweb_rust::html::pointer_input;

use super::Pointers;
use super::contact::{ContentPointers, HitTarget, coordinates_at};
use super::legacy_mouse::MouseContext;
use super::mouse_input::MouseInput;
use crate::bindings::world::on_main_thread;
use crate::html::drag_and_drop::{
    Cancelled, DragAndDropInput, DragAndDropOperationRef, DragAndDropResult, DraggedFile, start_drag_and_drop,
};

/// Laid out as DragEvent::Type.
#[repr(u8)]
#[allow(dead_code, reason = "C++ passes the variants")]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum DragInputType {
    Start,
    Move,
    End,
    Drop,
}

impl Pointers {
    /// From the moment that the user agent is to initiate the drag-and-drop operation, until the end of the drag-and-drop
    /// operation, device input events (e.g. mouse and keyboard events) must be suppressed.
    pub(super) fn is_dragging_and_dropping(&self) -> bool {
        self.drag_and_drop.borrow().is_some()
    }

    /// Handles the input of a drag and drop, whose contents from outside the page are `files`. Runs script.
    pub(super) fn handle_drag_and_drop(
        &self,
        vm: &Vm,
        context: &MouseContext<'_>,
        input_type: DragInputType,
        input: &MouseInput,
        files: Vec<DraggedFile<'_>>,
    ) -> EventResult {
        let cx = on_main_thread(vm);
        let Some(document) = self.fully_active_document() else {
            return EventResult::Dropped;
        };
        let position = input.position.into();
        let viewport_position = pointer_input::map_to_layout_viewport(cx, document.cell(), position);
        if !pointer_input::update_layout(cx, document.cell()) {
            return EventResult::Dropped;
        }
        let hit = HitTarget::at(vm, document, position);
        let (Some(node), Some(_)) = (hit.node, hit.slot) else {
            return EventResult::Dropped;
        };

        // NB: A drag starts from the press in this document, even when the pointer has since moved over a nested navigable.
        //     A drag that enters from outside the page has no press here, and starts where it enters.
        let operation = *self.drag_and_drop.borrow();
        let press_target = self.press.target.get();
        let starts_from_press_here = input_type == DragInputType::Start && press_target.is_some();
        if operation.is_none()
            && !starts_from_press_here
            && let Some((container, position)) = hit.content(vm, document, position)
        {
            let content = ContentPointers::of(container);
            let Some(child) = content.local() else {
                return EventResult::Dropped;
            };
            let input = input.moved_to(position);
            let context = context.for_content(vm, container, &content);
            return child.handle_drag_and_drop(vm, &context, input_type, &input, files);
        }

        let coordinates = coordinates_at(vm, document, position, viewport_position, hit.slot);
        let input = DragAndDropInput::new(
            coordinates.input(input.screen_position, input.button, input.buttons, input.modifiers),
            context.input_event_id,
        );
        let result = match (input_type, operation) {
            // NB: A drag that starts while another one goes on would replace it.
            (DragInputType::Start, Some(_)) => return EventResult::Dropped,
            (DragInputType::Start, None) => {
                let origin = self.press.position.get().map_or(position, Into::into);
                let origin = pointer_input::map_to_layout_viewport(cx, document.cell(), origin);
                let Some(operation) = start_drag_and_drop(vm, press_target, origin, files) else {
                    return EventResult::Cancelled;
                };
                // NB: The operation is that of the pointers while the dragstart event is dispatched, so that the input that
                //     arrives meanwhile goes to it.
                self.drag_and_drop.replace(Some(operation));
                self.finish_iteration(context, operation, operation.fire_drag_start(vm, &input))
            }
            (_, None) => return EventResult::Cancelled,
            (DragInputType::Move, Some(operation)) => {
                self.finish_iteration(context, operation, operation.handle_drag_move(vm, node, &input))
            }
            (DragInputType::End | DragInputType::Drop, Some(operation)) => {
                let cancelled = if input_type == DragInputType::Drop {
                    Cancelled::No
                } else {
                    Cancelled::Yes
                };
                let result = operation.handle_drag_end(vm, cancelled, &input);
                if result != DragAndDropResult::Skipped {
                    self.forget_operation(operation);
                }
                match result {
                    DragAndDropResult::Skipped | DragAndDropResult::Handled => EventResult::Handled,
                    DragAndDropResult::Cancelled | DragAndDropResult::Ended => EventResult::Cancelled,
                }
            }
        };
        if operation.is_some() != self.is_dragging_and_dropping() {
            dom_bindings::invalidate_keyboard_scroll_state(document.on_main_thread(), document.cell());
        }
        result
    }

    // NB: Input that arrives while an iteration of the operation is running is skipped, or deferred until after it, and
    //     changes nothing here.
    fn finish_iteration(
        &self,
        context: &MouseContext<'_>,
        operation: DragAndDropOperationRef,
        result: DragAndDropResult,
    ) -> EventResult {
        match result {
            DragAndDropResult::Handled | DragAndDropResult::Skipped => EventResult::Handled,
            DragAndDropResult::Cancelled => {
                self.forget_operation(operation);
                EventResult::Cancelled
            }
            DragAndDropResult::Ended => {
                // NB: An end that arrived while the iteration was running ended the operation after it, which finishes here
                //     as that end would have finished.
                if self.forget_operation(operation) {
                    self.finish_drag(context);
                }
                EventResult::Cancelled
            }
        }
    }

    fn finish_drag(&self, context: &MouseContext<'_>) {
        context.request_cursor(StandardCursor::Arrow);
        self.clear_press(0);
        self.stop_selection();
    }

    /// Cancels the drag and drop that goes on, if one does. Runs script.
    pub(super) fn cancel_drag_and_drop(&self, vm: &Vm, context: &MouseContext<'_>, input: &MouseInput) -> EventResult {
        let Some(document) = self.fully_active_document() else {
            return EventResult::Dropped;
        };
        let operation = *self.drag_and_drop.borrow();
        let mut result = EventResult::Cancelled;
        if let Some(operation) = operation {
            let position = input.position.into();
            let viewport_position =
                pointer_input::map_to_layout_viewport(on_main_thread(vm), document.cell(), position);
            let coordinates = coordinates_at(vm, document, position, viewport_position, None);
            let input = DragAndDropInput::new(
                coordinates.input(input.screen_position, input.button, input.buttons, input.modifiers),
                context.input_event_id,
            );
            match operation.handle_drag_end(vm, Cancelled::Yes, &input) {
                // NB: A cancelation that arrives while an iteration of the operation is running ends it after that
                //     iteration, and changes nothing here.
                DragAndDropResult::Skipped => return EventResult::Handled,
                DragAndDropResult::Handled => result = EventResult::Handled,
                DragAndDropResult::Cancelled | DragAndDropResult::Ended => {}
            }
            if !self.forget_operation(operation) {
                return result;
            }
            dom_bindings::invalidate_keyboard_scroll_state(document.on_main_thread(), document.cell());
        }
        self.finish_drag(context);
        result
    }

    /// Forgets `operation`, which ended, and answers whether it was still that of the pointers. The document it started
    /// in can be replaced while its events are dispatched, which abandons it.
    fn forget_operation(&self, operation: DragAndDropOperationRef) -> bool {
        let is_current = *self.drag_and_drop.borrow() == Some(operation);
        if is_current {
            self.drag_and_drop.replace(None);
        }
        is_current
    }

    /// Has the drag and drop go on without the active document, which is being replaced, or ends it.
    pub(super) fn leave_document_of_drag_and_drop(&self) {
        let operation = *self.drag_and_drop.borrow();
        if operation.is_some_and(|operation| !operation.leave_document()) {
            self.abandon_drag_and_drop();
        }
    }

    /// Ends the drag and drop without starting to fire any more events.
    pub(super) fn abandon_drag_and_drop(&self) {
        if let Some(operation) = self.drag_and_drop.replace(None) {
            operation.abandon();
        }
    }
}
