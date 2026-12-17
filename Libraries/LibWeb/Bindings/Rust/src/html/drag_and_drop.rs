/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The drag-and-drop processing model, https://html.spec.whatwg.org/multipage/dnd.html#drag-and-drop-processing-model
//!
//! A drag-and-drop operation lives in a cell that the event handler of the navigable it started in holds from the
//! moment the user agent initiates it until it ends, which C++ also takes as the sign to suppress device input events.
//! The event handler hit tests the pointer and computes the coordinates of the DND events; this runs the steps.

use crate::bindings::world::on_main_thread;
use core::cell::{Cell, RefCell};
use core::ffi::c_void;
use core::ptr::NonNull;
use libweb_rust::dom::bindings::OnMainThread;
use std::rc::Rc;

use ak::{Utf16FlyString, Utf16String};
use libjs_rust::api::{EmbedderCell, EmbedderClass, EmbedderValue, Gc, Trace, Vm};
use libweb_rust::dom::bindings as dom_bindings;
use libweb_rust::dom::node_class::NodeClassId;
use libweb_rust::html::drag_and_drop as dom_steps;

use super::drag_data_store::{DragDataStore, FileBytes, NativeDragImage, NativeFileBytes};
use super::drag_event::DragEvent;
use crate::bindings::cpp_cell::{LentCppCell, cpp_class};
use crate::bindings::dom_node::DomNode;
use crate::bindings::event_target::{
    CppEvent, UIEventKind, current_high_resolution_time_of_node_document, web_bindings_dispatch_event,
};
use crate::bindings::interface::Ref;
use crate::bindings::lent_string::LentUtf16String;
use crate::bindings::services::web_bindings_node_document;
use crate::ui_events::mouse_event::{MODIFIER_ALT, MODIFIER_CTRL, MODIFIER_META, MODIFIER_SHIFT, MouseEventData};

unsafe extern "C" {
    /// The WindowProxy of the relevant Window of the node, which it writes to `window` if that is not null.
    fn web_html_relevant_window_proxy(node: *mut c_void, window: *mut *mut c_void) -> *mut c_void;
    /// The drag data store default feedback for a drag of the element that started at the point, in the coordinates of
    /// the viewport: an image that LibWeb allocates with new, and the point in it under the drag origin. Null if the
    /// element has no rendering.
    fn web_drag_data_store_generate_default_feedback(
        element: *mut c_void,
        drag_origin_x: f64,
        drag_origin_y: f64,
        hot_spot_x: &mut f64,
        hot_spot_y: &mut f64,
    ) -> *mut NativeDragImage;
    /// Has the compositor show the image over the page as the image of a drag that started in the document, with the
    /// hot spot at the point in the viewport, which the input event with the ID moved the pointer to, or show none if
    /// the image is null.
    fn web_drag_data_store_show_drag_image(
        document: *mut c_void,
        image: *const NativeDragImage,
        hot_spot_x: f64,
        hot_spot_y: f64,
        x: f64,
        y: f64,
        input_event_id: u64,
    );
}

/// The UIEvents::KeyModifier flags that the event handler passes.
const KEY_MODIFIER_ALT: u32 = 1 << 0;
const KEY_MODIFIER_CTRL: u32 = 1 << 1;
const KEY_MODIFIER_SHIFT: u32 = 1 << 2;
const KEY_MODIFIER_SUPER: u32 = 1 << 3;

/// The state of the input devices that the DND events of one iteration of the drag-and-drop operation report, with the
/// coordinates the event handler computed for them, as Page/EventHandler.cpp passes it.
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct DragAndDropInput {
    screen_x: f64,
    screen_y: f64,
    page_x: f64,
    page_y: f64,
    client_x: f64,
    client_y: f64,
    offset_x: f64,
    offset_y: f64,
    button: u32,
    buttons: u32,
    modifiers: u32,
    /// The input event the iteration runs for, or 0 for input that did not come through the compositor.
    input_event_id: u64,
}

impl DragAndDropInput {
    fn mouse_event_data(&self) -> MouseEventData {
        let modifiers = [
            (KEY_MODIFIER_CTRL, MODIFIER_CTRL),
            (KEY_MODIFIER_SHIFT, MODIFIER_SHIFT),
            (KEY_MODIFIER_ALT, MODIFIER_ALT),
            (KEY_MODIFIER_SUPER, MODIFIER_META),
        ]
        .iter()
        .filter(|(key_modifier, _)| self.modifiers & key_modifier != 0)
        .fold(0, |modifiers, (_, modifier)| modifiers | modifier);
        // NB: The button is the event handler's UIEvents::MouseButton, as the C++ code that this replaces passed it.
        MouseEventData::of_user_interaction(
            (self.screen_x, self.screen_y),
            (self.page_x, self.page_y),
            (self.client_x, self.client_y),
            (self.offset_x, self.offset_y),
            self.button as i16,
            self.buttons as u16,
            modifiers,
        )
    }
}

/// A file that the user drags into the page from outside it: its contents, whose ownership passes to the operation, and
/// its name, which the event handler lends for the call.
#[repr(C)]
pub(crate) struct DraggedFile<'a> {
    contents: NativeFileBytes,
    name: LentUtf16String<'a>,
}

/// What an iteration of the drag-and-drop operation answers to the event handler, as Page/EventHandler.cpp's
/// DragAndDropResult, which this type is laid out as.
#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum DragAndDropResult {
    /// The operation goes on.
    Handled,
    /// The operation was canceled or ended without a drop, or never started.
    Cancelled,
    /// The input arrived while an iteration of the operation was running, which skips a move and defers an end until
    /// after that iteration. Nothing changed.
    Skipped,
    /// An end that arrived while the iteration was running ended the operation after it, which the event handler
    /// finishes as it would have finished that end.
    Ended,
}

/// Whether the user ended the drag-and-drop operation by canceling it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Cancelled {
    No,
    Yes,
}

/// An end of the drag-and-drop operation that arrived while an iteration was running, which runs the last iteration
/// once that iteration has finished.
struct DeferredEnd {
    cancelled: Cancelled,
    input: DragAndDropInput,
}

/// Marks an iteration of the drag-and-drop operation as running until it is dropped.
struct RunningIteration<'a>(&'a Cell<bool>);

impl Drop for RunningIteration<'_> {
    fn drop(&mut self) {
        self.0.set(false);
    }
}

/// A drag-and-drop operation that is in progress.
#[derive(Trace)]
pub(crate) struct DragAndDropOperation {
    /// The drag data store of the operation, until it ends.
    #[gc(untraced = "the drag data store holds no GC cells")]
    drag_data_store: RefCell<Option<Rc<DragDataStore>>>,
    /// The document that shows the drag feedback, the node document of the source node.
    feedback_document: Option<DomNode>,
    /// https://html.spec.whatwg.org/multipage/dnd.html#source-node
    source_node: Option<DomNode>,
    /// https://html.spec.whatwg.org/multipage/dnd.html#immediate-user-selection
    immediate_user_selection: Cell<Option<DomNode>>,
    /// https://html.spec.whatwg.org/multipage/dnd.html#current-target-element
    current_target_element: Cell<Option<DomNode>>,
    /// https://html.spec.whatwg.org/multipage/dnd.html#current-drag-operation
    #[gc(untraced)]
    current_drag_operation: RefCell<Utf16FlyString>,
    /// Whether an iteration of the operation is running, which fires events whose listeners can send input.
    #[gc(untraced = "a flag holds no GC cells")]
    iteration_running: Cell<bool>,
    /// The first end that arrived while an iteration was running.
    #[gc(untraced = "the input holds no GC cells")]
    deferred_end: Cell<Option<DeferredEnd>>,
}

static DRAG_AND_DROP_OPERATION_CLASS: EmbedderClass<DragAndDropOperation> = EmbedderClass::new("DragAndDropOperation");

impl EmbedderValue for DragAndDropOperation {
    const CLASS: &'static EmbedderClass<Self> = &DRAG_AND_DROP_OPERATION_CLASS;
}

type DragAndDropOperationRef = Gc<EmbedderCell<DragAndDropOperation>>;

/// The node whose cell starts at `node`, if it is not null.
fn dom_node(node: *mut c_void) -> Option<DomNode> {
    // SAFETY: The callers pass null or the start of a live node.
    unsafe { DomNode::from_ptr(node) }
}

/// The node of the document that C++ lends.
fn document_node(document: &LentCppCell<cpp_class::Document>) -> DomNode {
    dom_node(core::ptr::from_ref(document).cast_mut().cast()).expect("a lent document is not null")
}

/// The node `cell` is the cell of.
fn dom_node_of_cell(cell: &libweb_rust::dom::node::NodeCell) -> DomNode {
    // SAFETY: The cell is the cell of a live node.
    unsafe { DomNode::from_cell(cell) }
}

/// Whether the node is an element.
fn is_element(node: DomNode) -> bool {
    // SAFETY: The cell of a live node is its wrappable.
    unsafe { dom_bindings::node_class_id_of_wrappable(NonNull::new(node.as_ptr()).expect("a node is not null")) }
        .is_a(NodeClassId::Element)
}

fn none() -> Utf16FlyString {
    Utf16FlyString::from_utf8("none")
}

impl DragAndDropOperation {
    /// https://html.spec.whatwg.org/multipage/dnd.html#fire-a-dnd-event
    fn fire_a_drag_and_drop_event(
        &self,
        vm: &Vm,
        document: DomNode,
        target: Option<DomNode>,
        name: &str,
        input: &DragAndDropInput,
        related_target: Option<DomNode>,
    ) -> Ref<DragEvent> {
        // NOTE: When the source node is determined above, the spec indicates we must follow platform-specific
        //       conventions for dispatching events at the source node if the source node is an out-of-document object.
        //       We currently handle this by allowing callers to pass a null `target` node. This allows us to execute
        //       all state-change operations in the fire-a-DND-event AO, and simply skip event dispatching for now if
        //       the target is null.

        // 2. If no specific related target was provided, set related target to null.

        // 3. Let window be the relevant global object of the Document object of the specified target element.
        // NB: The view is the WindowProxy of that Window, and none where there is no target.
        // SAFETY: The target is a live node.
        let view = target.map_or(core::ptr::null_mut(), |target| unsafe {
            web_html_relevant_window_proxy(target.as_ptr(), core::ptr::null_mut())
        });

        // 9. Let event be the result of creating an event using DragEvent.
        // 10. Initialize event's type attribute to e, its bubbles attribute to true, its view attribute to window, its
        //     relatedTarget attribute to related target, and its dataTransfer attribute to dataTransfer.
        //     If e is not dragleave or dragend, then initialize event's cancelable attribute to true.
        // NB: The event is composed, as the "create an event" AO in step 9 should make it.
        // SAFETY: The document is live.
        let time_stamp = unsafe { current_high_resolution_time_of_node_document(document.as_ptr()) };
        let r#type = Utf16String::from_utf8(name);
        let cancelable = name != "dragleave" && name != "dragend";
        // SAFETY: The view is null or the relevant WindowProxy of a live node, which LibWeb returns live.
        let event = unsafe {
            CppEvent::create_ui_event_for_owner_at(
                time_stamp,
                &r#type,
                true,
                cancelable,
                true,
                view,
                0,
                UIEventKind::MouseEvent,
            )
        };
        // SAFETY: The related target is a live node.
        unsafe { event.set_related_target_raw(related_target.map_or(core::ptr::null_mut(), |node| node.as_ptr())) };

        // 11. Initialize event's mouse and key attributes according to the state of the input devices as they would be
        //     for user interaction events.
        let drag_event = DragEvent::create_for_drag_data_store(
            vm,
            event.clone(),
            input.mouse_event_data(),
            &self.drag_data_store(),
            &self.current_drag_operation.borrow(),
        );

        // 12. Dispatch event at the specified target element.
        if let Some(target) = target {
            // SAFETY: The target and the event are live.
            unsafe { web_bindings_dispatch_event(target.as_ptr(), event.as_ptr()) };
        }

        drag_event.finish(vm);
        drag_event
    }

    /// The drag data store of the operation, which only iterations use, all of which run before it ends.
    fn drag_data_store(&self) -> Rc<DragDataStore> {
        self.drag_data_store
            .borrow()
            .clone()
            .expect("the operation has not ended")
    }

    /// Starts an iteration of the operation, unless one is running already.
    fn start_iteration(&self) -> Option<RunningIteration<'_>> {
        (!self.iteration_running.replace(true)).then(|| RunningIteration(&self.iteration_running))
    }

    /// Runs the last iteration for an end that arrived while the iteration that answered `result` was running, unless
    /// that iteration ended the operation itself. Answers what the event handler goes on with.
    fn run_deferred_end(&self, vm: &Vm, document: DomNode, result: DragAndDropResult) -> DragAndDropResult {
        let Some(deferred_end) = self.deferred_end.take() else {
            return result;
        };
        if !self.has_ended() {
            self.stop(vm, document, deferred_end.cancelled, &deferred_end.input);
            // NB: Ends that arrived while the last iteration was running have nothing left to end.
            self.deferred_end.take();
        }
        DragAndDropResult::Ended
    }

    /// Whether the operation has ended, which released its drag data store.
    fn has_ended(&self) -> bool {
        self.drag_data_store.borrow().is_none()
    }

    /// Whether the node is a text control or an editing host or editable element, and the drag data store item list has
    /// an item with the drag data item type string "text/plain" and the drag data item kind text.
    fn allow_text_drop(&self, cx: impl OnMainThread, node: DomNode) -> bool {
        self.drag_data_store().has_text_item() && dom_steps::is_text_drop_target(cx, node.cell())
    }

    fn show_drag_feedback(&self, input: &DragAndDropInput) {
        let Some(document) = self.feedback_document else {
            return;
        };
        self.drag_data_store().with_feedback(|feedback| {
            let Some(feedback) = feedback else {
                return;
            };
            // SAFETY: The document and the image are live.
            unsafe {
                web_drag_data_store_show_drag_image(
                    document.as_ptr(),
                    feedback.image.as_ptr(),
                    feedback.hot_spot.0,
                    feedback.hot_spot.1,
                    input.client_x,
                    input.client_y,
                    input.input_event_id,
                );
            }
        });
    }

    /// When the drag-and-drop operation has completed, we no longer need the drag data store and its related fields.
    /// The cell goes along with them, and with it what suppresses other input events. What remains is the feedback.
    fn reset(&self) {
        self.drop_feedback();
        self.drag_data_store.take();
        self.immediate_user_selection.set(None);
        self.current_target_element.set(None);
    }

    /// Hides the drag image, and has the compositor forget it without waiting for the operation to be collected.
    fn drop_feedback(&self) {
        if let Some(drag_data_store) = self.drag_data_store.borrow().as_ref() {
            drag_data_store.drop_feedback();
        }
        if let Some(document) = self.feedback_document {
            // SAFETY: The document is live.
            unsafe {
                web_drag_data_store_show_drag_image(document.as_ptr(), core::ptr::null(), 0.0, 0.0, 0.0, 0.0, 0);
            }
        }
    }

    /// https://html.spec.whatwg.org/multipage/dnd.html#drag-and-drop-processing-model:queue-a-task
    fn handle_drag_move(
        &self,
        vm: &Vm,
        document: DomNode,
        node: DomNode,
        input: &DragAndDropInput,
    ) -> DragAndDropResult {
        // 1. If the user agent is still performing the previous iteration of the sequence (if any) when the next
        //    iteration becomes due, return for this iteration (effectively "skipping missed frames" of the
        //    drag-and-drop operation).
        let Some(_iteration) = self.start_iteration() else {
            return DragAndDropResult::Skipped;
        };

        self.show_drag_feedback(input);
        let result = self.run_a_move_iteration(vm, document, node, input);
        self.run_deferred_end(vm, document, result)
    }

    /// Steps 2 to 4 of an iteration of the drag-and-drop operation as the pointer moves over `node`.
    fn run_a_move_iteration(
        &self,
        vm: &Vm,
        document: DomNode,
        node: DomNode,
        input: &DragAndDropInput,
    ) -> DragAndDropResult {
        let fire = |target: Option<DomNode>, name: &str, related_target: Option<DomNode>| {
            self.fire_a_drag_and_drop_event(vm, document, target, name, input, related_target)
        };

        // 2. Fire a DND event named drag at the source node. If this event is canceled, the user agent must set the
        //    current drag operation to "none" (no drag operation).
        let drag_event = fire(self.source_node, "drag", None);
        let drag_event_cancelled = drag_event.event().canceled();
        if drag_event_cancelled {
            *self.current_drag_operation.borrow_mut() = none();
        }

        // 3. If the drag event was not canceled and the user has not ended the drag-and-drop operation, check the state
        //    of the drag-and-drop operation, as follows:
        if !drag_event_cancelled {
            let previous_target_element = self.current_target_element.get();

            // 1. If the user is indicating a different immediate user selection than during the last iteration (or if
            //    this is the first iteration), and if this immediate user selection is not the same as the current
            //    target element, then update the current target element as follows:
            if self.immediate_user_selection.get() != Some(node) && Some(node) != self.current_target_element.get() {
                self.immediate_user_selection.set(Some(node));

                // -> If the new immediate user selection is null
                //        Set the current target element to null also.
                // FIXME: -> If the new immediate user selection is in a non-DOM document or application
                //               Set the current target element to the immediate user selection.
                // NB: The immediate user selection is never null here, nor in a non-DOM document.

                // -> Otherwise
                //        Fire a DND event named dragenter at the immediate user selection.
                fire(Some(node), "dragenter", None);

                //        If the event is canceled, then set the current target element to the immediate user
                //        selection. Otherwise, run the appropriate step from the following list:
                //        -> If the immediate user selection is a text control (e.g., textarea, or an input element
                //           whose type attribute is in the Text state) or an editing host or editable element, and the
                //           drag data store item list has an item with the drag data item type string "text/plain" and
                //           the drag data item kind text
                //               Set the current target element to the immediate user selection anyway.
                //        -> If the immediate user selection is the body element
                //               Leave the current target element unchanged.
                //        -> Otherwise
                //               Fire a DND event named dragenter at the body element, if there is one, or at the
                //               Document object, if not. Then, set the current target element to the body element,
                //               regardless of whether that event was canceled or not.

                // FIXME: Spec isue: Contrary to the spec, all browsers do not require the user script to cancel the
                //        dragenter event. See: https://github.com/whatwg/html/issues/11608
                let immediate_user_selection = self.immediate_user_selection.get().expect("it was set above");
                // SAFETY: The node is wrapped before anything calls into C++.
                let element = unsafe {
                    dom_steps::inclusive_ancestor_element(on_main_thread(vm), immediate_user_selection.cell())
                };
                self.current_target_element.set(element.map(dom_node_of_cell));
            }

            // 2. If the previous step caused the current target element to change, and if the previous target element
            //    was not null or a part of a non-DOM document, then fire a DND event named dragleave at the previous
            //    target element, with the new current target element as the specific related target.
            if previous_target_element.is_some() && previous_target_element != self.current_target_element.get() {
                fire(previous_target_element, "dragleave", self.current_target_element.get());
            }

            // 3. If the current target element is a DOM element, then fire a DND event named dragover at this current
            //    target element.
            if let Some(current_target_element) = self.current_target_element.get()
                && is_element(current_target_element)
            {
                let drag_event = fire(Some(current_target_element), "dragover", None);

                // If the dragover event is not canceled, run the appropriate step from the following list:
                let operation = if !drag_event.event().canceled() {
                    // -> If the current target element is a text control (e.g., textarea, or an input element whose
                    //    type attribute is in the Text state) or an editing host or editable element, and the drag
                    //    data store item list has an item with the drag data item type string "text/plain" and the drag
                    //    data item kind text.
                    if self.allow_text_drop(on_main_thread(vm), current_target_element) {
                        // Set the current drag operation to either "copy" or "move", as appropriate given the platform
                        // conventions.
                        Utf16FlyString::from_utf8("copy")
                    }
                    // -> Otherwise
                    else {
                        // Reset the current drag operation to "none".
                        none()
                    }
                }
                // Otherwise (if the dragover event is canceled), set the current drag operation based on the values of
                // the effectAllowed and dropEffect attributes of the DragEvent object's dataTransfer object as they
                // stood after the event dispatch finished.
                else {
                    drag_event.operation()
                };
                *self.current_drag_operation.borrow_mut() = operation;
            }
        }

        // Step 4 continues in stop().
        if drag_event_cancelled {
            return self.stop(vm, document, Cancelled::Yes, input);
        }

        DragAndDropResult::Handled
    }

    /// The user ends the drag-and-drop operation by dropping what they drag, or by canceling it.
    fn handle_drag_end(
        &self,
        vm: &Vm,
        document: DomNode,
        cancelled: Cancelled,
        input: &DragAndDropInput,
    ) -> DragAndDropResult {
        // NB: An end that arrives while an iteration is running ends the operation after it.
        let Some(_iteration) = self.start_iteration() else {
            let earlier_end = self.deferred_end.take();
            self.deferred_end.set(Some(earlier_end.unwrap_or(DeferredEnd {
                cancelled,
                input: *input,
            })));
            return DragAndDropResult::Skipped;
        };
        let result = self.stop(vm, document, cancelled, input);
        // NB: Ends that arrived while the last iteration was running have nothing left to end.
        self.deferred_end.take();
        result
    }

    /// Runs the last iteration, then stops the drag-and-drop operation.
    /// https://html.spec.whatwg.org/multipage/dnd.html#drag-and-drop-processing-model:event-dnd-drag-3
    fn stop(&self, vm: &Vm, document: DomNode, cancelled: Cancelled, input: &DragAndDropInput) -> DragAndDropResult {
        let fire = |target: Option<DomNode>, name: &str| {
            self.fire_a_drag_and_drop_event(vm, document, target, name, input, None)
        };
        let result = self.run_the_last_iteration(vm, cancelled, fire);
        self.reset();
        result
    }

    /// Step 4 of the drag-and-drop processing model, which ends the operation.
    fn run_the_last_iteration(
        &self,
        vm: &Vm,
        cancelled: Cancelled,
        fire: impl Fn(Option<DomNode>, &str) -> Ref<DragEvent>,
    ) -> DragAndDropResult {
        // 4. Otherwise, if the user ended the drag-and-drop operation (e.g. by releasing the mouse button in a
        //    mouse-driven drag-and-drop interface), or if the drag event was canceled, then this will be the last
        //    iteration. Run the following steps, then stop the drag-and-drop operation:
        let current_target_element = self.current_target_element.get();
        let is_element = |node: Option<DomNode>| node.is_some_and(is_element);

        // 1. If the current drag operation is "none" (no drag operation), or if the user ended the drag-and-drop
        //    operation by canceling it (e.g. by hitting the Escape key), or if the current target element is null,
        //    then the drag operation failed. Run these substeps:
        let dropped = if *self.current_drag_operation.borrow() == none()
            || cancelled == Cancelled::Yes
            || current_target_element.is_none()
        {
            // 1. Let dropped be false.

            // 2. If the current target element is a DOM element, fire a DND event named dragleave at it; otherwise, if
            //    it is not null, use platform-specific conventions for drag cancelation.
            if is_element(current_target_element) {
                fire(current_target_element, "dragleave");
            } else if current_target_element.is_some() {
                // FIXME: "use platform-specific conventions for drag cancelation"
            }

            // 3. Set the current drag operation to "none".
            *self.current_drag_operation.borrow_mut() = none();
            false
        }
        // Otherwise, the drag operation might be a success; run these substeps:
        else {
            let Some(current_target) = current_target_element else {
                unreachable!("the current target element is not null");
            };

            // 1. Let dropped be true.

            // 2. If the current target element is a DOM element, fire a DND event named drop at it; otherwise, use
            //    platform-specific conventions for indicating a drop.
            let drag_event = if is_element(current_target_element) {
                Some(fire(current_target_element, "drop"))
            } else {
                // FIXME: "use platform-specific conventions for indicating a drop"
                None
            };

            // 3. If the event is canceled, set the current drag operation to the value of the dropEffect attribute of
            //    the DragEvent object's dataTransfer object as it stood after the event dispatch finished.
            if let Some(drag_event) = drag_event.filter(|drag_event| drag_event.event().canceled()) {
                *self.current_drag_operation.borrow_mut() = drag_event.drop_effect();
            }
            // Otherwise, the event is not canceled; perform the event's default action, which depends on the exact
            // target as follows:
            else {
                // -> If the current target element is a text control (e.g., textarea, or an input element whose type
                //    attribute is in the Text state) or an editing host or editable element, and the drag data store
                //    item list has an item with the drag data item type string "text/plain" and the drag data item
                //    kind text
                if self.allow_text_drop(on_main_thread(vm), current_target) {
                    // FIXME: Insert the actual data of the first item in the drag data store item list to have a drag
                    //        data item type string of "text/plain" and a drag data item kind that is text into the
                    //        text control or editing host or editable element in a manner consistent with
                    //        platform-specific conventions (e.g. inserting it at the current mouse cursor position, or
                    //        inserting it at the end of the field).
                }
                // -> Otherwise
                else {
                    // Reset the current drag operation to "none".
                    *self.current_drag_operation.borrow_mut() = none();
                }
            }
            true
        };

        // 2. Fire a DND event named dragend at the source node.
        fire(self.source_node, "dragend");

        // 3. Run the appropriate steps from the following list as the default action of the dragend event:

        // -> If dropped is true, the current target element is a text control (see below), the current drag operation
        //    is "move", and the source of the drag-and-drop operation is a selection in the DOM that is entirely
        //    contained within an editing host
        //        FIXME: Delete the selection.
        // -> If dropped is true, the current target element is a text control (see below), the current drag operation
        //    is "move", and the source of the drag-and-drop operation is a selection in a text control
        //        FIXME: The user agent should delete the dragged selection from the relevant text control.
        // -> If dropped is false or if the current drag operation is "none"
        if !dropped || *self.current_drag_operation.borrow() == none() {
            // The drag was canceled. If the platform conventions dictate that this be represented to the user (e.g. by
            // animating the dragged selection going back to the source of the drag-and-drop operation), then do so.
            return DragAndDropResult::Cancelled;
        }
        // -> Otherwise
        //        The event has no default action.
        DragAndDropResult::Handled
    }
}

/// Steps 1 to 8 of the drag-and-drop processing model, as the user starts to drag `drag_target`, or something from
/// outside the page if it is null. Answers the operation, which web_html_fire_drag_start() goes on with, or null if
/// nothing is being dragged.
/// https://html.spec.whatwg.org/multipage/dnd.html#drag-and-drop-processing-model
///
/// # Safety
///
/// `drag_target` must be null or a live node, and `files` must point to `file_count` files, whose contents pass to the
/// call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_start_drag_and_drop(
    document: &LentCppCell<cpp_class::Document>,
    drag_target: *mut c_void,
    drag_origin_x: f64,
    drag_origin_y: f64,
    files: *mut DraggedFile<'_>,
    file_count: usize,
) -> *mut c_void {
    let vm = document.vm();
    let cx = on_main_thread(vm);
    // SAFETY: The caller passes `file_count` files, whose contents pass to the call.
    let files: Vec<DraggedFile<'_>> = (0..file_count)
        .map(|index| unsafe { core::ptr::read(files.add(index)) })
        .collect();

    // 1. Determine what is being dragged, as follows:
    //    FIXME: If the drag operation was invoked on a selection, then it is the selection that is being dragged.
    //    Otherwise, if the drag operation was invoked on a Document, it is the first element, going up the ancestor
    //    chain, starting at the node that the user tried to drag, that has the IDL attribute draggable set to true. If
    //    there is no such element, then nothing is being dragged; return, the drag-and-drop operation is never started.
    //    Otherwise, the drag operation was invoked outside the user agent's purview. What is being dragged is defined by
    //    the document or application where the drag was started.
    let dragged_node = match dom_node(drag_target) {
        Some(drag_target) => {
            // SAFETY: Nothing calls into C++ before the element is wrapped.
            let element = unsafe { dom_steps::draggable_inclusive_ancestor(cx, drag_target.cell()) };
            match element {
                Some(element) => Some(dom_node_of_cell(element)),
                None => return core::ptr::null_mut(),
            }
        }
        None => None,
    };

    // 2. Create a drag data store. All the DND events fired subsequently by the steps in this section must use this drag
    //    data store.
    let drag_data_store = DragDataStore::create();

    // 3. Establish which DOM node is the source node, as follows:
    //    FIXME: If it is a selection that is being dragged, then the source node is the Text node that the user started
    //           the drag on (typically the Text node that the user originally clicked). If the user did not specify a
    //           particular node, for example if the user just told the user agent to begin a drag of "the selection",
    //           then the source node is the first Text node containing a part of the selection.
    //    Otherwise, if it is an element that is being dragged, then the source node is the element that is being
    //    dragged.
    //    Otherwise, the source node is part of another document or application. When this specification requires that
    //    an event be dispatched at the source node in this case, the user agent must instead follow the
    //    platform-specific conventions relevant to that situation.
    let source_node = dragged_node;

    // FIXME: 4. Determine the list of dragged nodes, as follows:
    //    If it is a selection that is being dragged, then the list of dragged nodes contains, in tree order, every node
    //    that is partially or completely included in the selection (including all their ancestors).
    //    Otherwise, the list of dragged nodes contains only the source node, if any.

    // 5. If it is a selection that is being dragged, then add an item to the drag data store item list, with its
    //    properties set as follows:
    //    The drag data item type string
    //        "text/plain"
    //    The drag data item kind
    //        Text
    //    The actual data
    //        The text of the selection
    //    Otherwise, if any files are being dragged, then add one item per file to the drag data store item list, with
    //    their properties set as follows:
    //    The drag data item type string
    //        The MIME type of the file, if known, or "application/octet-stream" otherwise.
    //    The drag data item kind
    //        File
    //    The actual data
    //        The file's contents and name.
    // AD-HOC: A dropped file's type is the one its name stands for, as for a file picked in a file input, and empty
    //         rather than application/octet-stream when the name doesn't say, since sites check it against the name.
    for file in files {
        let mime_type = crate::file_system::entry::type_of_file_name(&String::from_utf16_lossy(
            &file.name.to_utf16_string().to_utf16(),
        ));
        drag_data_store.add_file_data(
            Utf16FlyString::from_utf8(&mime_type),
            FileBytes::Native(file.contents),
            file.name.to_utf16_string(),
            None,
        );
    }

    // FIXME: 6. If the list of dragged nodes is not empty, then extract the microdata from those nodes into a JSON form,
    //           and add one item to the drag data store item list, with its properties set as follows:
    //    The drag data item type string
    //        application/microdata+json
    //    The drag data item kind
    //        Text
    //    The actual data
    //        The resulting JSON string.

    // 7. Run the following substeps:
    {
        // 1. Let urls be « ».
        // 2. For each node in the list of dragged nodes:
        let urls = source_node.map_or(Vec::new(), |node| dom_steps::urls_of_dragged_node(cx, node.cell()));

        // 3. If urls is still empty, then return.
        if !urls.is_empty() {
            // 4. Let url string be the result of concatenating the strings in urls, in the order they were added,
            //    separated by a U+000D CARRIAGE RETURN U+000A LINE FEED character pair (CRLF).
            let separator = Utf16String::from_utf8("\r\n");
            let url = Utf16String::from_units_concatenation(urls.iter().enumerate().flat_map(|(index, url)| {
                (index != 0)
                    .then(|| separator.as_units())
                    .into_iter()
                    .chain(core::iter::once(url.as_units()))
            }));

            // 5. Add one item to the drag data store item list, with its properties set as follows:
            //    The drag data item type string
            //        text/uri-list
            //    The drag data item kind
            //        Text
            //    The actual data
            //        url string
            drag_data_store.add_text(Utf16FlyString::from_utf8("text/uri-list"), url);
        }
    }

    // 8. Update the drag data store default feedback as appropriate for the user agent (if the user is dragging the
    //    selection, then the selection would likely be the basis for this feedback; if the user is dragging an element,
    //    then that element's rendering would be used; if the drag began outside the user agent, then the platform
    //    conventions for determining the drag feedback should be used).
    if let Some(element) = source_node {
        let (mut hot_spot_x, mut hot_spot_y) = (0.0, 0.0);
        // SAFETY: The element is live, and LibWeb hands over an image that it allocated with new, or null.
        let image = unsafe {
            super::drag_data_store::DragImage::adopt(web_drag_data_store_generate_default_feedback(
                element.as_ptr(),
                drag_origin_x,
                drag_origin_y,
                &mut hot_spot_x,
                &mut hot_spot_y,
            ))
        };
        if let Some(image) = image {
            drag_data_store.set_default_feedback(image, (hot_spot_x, hot_spot_y));
        }
    }
    // SAFETY: The source node is live, and LibWeb returns its live node document.
    let feedback_document = source_node.and_then(|node| dom_node(unsafe { web_bindings_node_document(node.as_ptr()) }));

    let operation = DRAG_AND_DROP_OPERATION_CLASS.allocate(vm, |_| DragAndDropOperation {
        drag_data_store: RefCell::new(Some(drag_data_store)),
        feedback_document,
        source_node,
        immediate_user_selection: Cell::new(None),
        current_target_element: Cell::new(None),
        current_drag_operation: RefCell::new(none()),
        iteration_running: Cell::new(false),
        deferred_end: Cell::new(None),
    });
    operation.as_ptr().cast()
}

/// Steps 9 to 11 of the drag-and-drop processing model, for the operation that web_html_start_drag_and_drop() made,
/// which the event handler holds while the dragstart event is dispatched, so that input that arrives meanwhile goes to
/// it. The operation goes on if this answers Handled; otherwise it ended.
/// https://html.spec.whatwg.org/multipage/dnd.html#drag-and-drop-processing-model
///
/// # Safety
///
/// `operation` must be a live cell of the class.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_fire_drag_start(
    operation: NonNull<c_void>,
    document: &LentCppCell<cpp_class::Document>,
    input: &DragAndDropInput,
) -> DragAndDropResult {
    let vm = document.vm();
    let document = document_node(document);
    // SAFETY: Guaranteed by the caller.
    let operation = unsafe { operation_from_abi(operation) };
    let _iteration = operation
        .start_iteration()
        .expect("no iteration of a new operation is running");
    let result = fire_drag_start(&operation, vm, document, input);
    operation.run_deferred_end(vm, document, result)
}

/// Steps 9 to 11 of the drag-and-drop processing model.
fn fire_drag_start(
    operation: &DragAndDropOperation,
    vm: &Vm,
    document: DomNode,
    input: &DragAndDropInput,
) -> DragAndDropResult {
    // 9. Fire a DND event named dragstart at the source node.
    let drag_event =
        operation.fire_a_drag_and_drop_event(vm, document, operation.source_node, "dragstart", input, None);

    // If the event is canceled, then the drag-and-drop operation should not occur; return.
    if drag_event.event().canceled() {
        operation.reset();
        return DragAndDropResult::Cancelled;
    }

    // FIXME: 10. Fire a pointer event at the source node named pointercancel, and fire any other follow-up events as
    //            required by Pointer Events.

    // 11. Initiate the drag-and-drop operation in a manner consistent with platform conventions, and as described below.
    //     The drag-and-drop feedback must be generated from the first of the following sources that is available:
    //         1. The drag data store bitmap, if any. In this case, the drag data store hot spot coordinate should be
    //            used as hints for where to put the cursor relative to the resulting image. The values are expressed
    //            as distances in CSS pixels from the left side and from the top side of the image respectively.
    //         2. The drag data store default feedback.
    operation.show_drag_feedback(input);

    DragAndDropResult::Handled
}

/// The operation whose cell the event handler holds.
///
/// # Safety
///
/// `operation` must be a live cell of the class.
unsafe fn operation_from_abi(operation: NonNull<c_void>) -> DragAndDropOperationRef {
    // SAFETY: Guaranteed by the caller.
    unsafe { Gc::from_non_null(operation.cast()) }
}

/// An iteration of the drag-and-drop operation as the pointer moves over `node`. The operation goes on if this answers
/// Handled; otherwise it ended. https://html.spec.whatwg.org/multipage/dnd.html#drag-and-drop-processing-model
///
/// # Safety
///
/// `operation` must be a live cell of the class, and `node` a live node.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_continue_drag_and_drop(
    operation: NonNull<c_void>,
    document: &LentCppCell<cpp_class::Document>,
    node: NonNull<c_void>,
    input: &DragAndDropInput,
) -> DragAndDropResult {
    let vm = document.vm();
    let document = document_node(document);
    let node = dom_node(node.as_ptr()).expect("the node is not null");
    // SAFETY: Guaranteed by the caller.
    let operation = unsafe { operation_from_abi(operation) };
    operation.handle_drag_move(vm, document, node, input)
}

/// The last iteration of the drag-and-drop operation, as the user drops what they drag, or cancels the operation, after
/// which it has ended. https://html.spec.whatwg.org/multipage/dnd.html#drag-and-drop-processing-model
///
/// # Safety
///
/// `operation` must be a live cell of the class.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_end_drag_and_drop(
    operation: NonNull<c_void>,
    document: &LentCppCell<cpp_class::Document>,
    dropped: bool,
    input: &DragAndDropInput,
) -> DragAndDropResult {
    let vm = document.vm();
    let document = document_node(document);
    // SAFETY: Guaranteed by the caller.
    let operation = unsafe { operation_from_abi(operation) };
    let cancelled = if dropped { Cancelled::No } else { Cancelled::Yes };
    operation.handle_drag_end(vm, document, cancelled, input)
}

/// Ends the drag-and-drop operation without firing any events, as a test starts afresh.
///
/// # Safety
///
/// `operation` must be a live cell of the class.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_abandon_drag_and_drop(operation: NonNull<c_void>) {
    // SAFETY: Guaranteed by the caller.
    unsafe { operation_from_abi(operation) }.reset();
}

/// The document that the drag-and-drop operation started in is gone from its navigable, and with it the drag image.
///
/// # Safety
///
/// `operation` must be a live cell of the class.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_drop_drag_feedback(operation: NonNull<c_void>) {
    // SAFETY: Guaranteed by the caller.
    unsafe { operation_from_abi(operation) }.drop_feedback();
}
