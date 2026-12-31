/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the mouse is over, and the boundary events of its moves from one node to another.

use core::ffi::c_void;
use core::ptr::NonNull;

use libcompositing_rust::css_pixels::FfiCssPixelPoint;
use libjs_rust::api::{MarkedVec, Vm};
use libweb_rust::dom::cssom_view;
use libweb_rust::html::cursor::{FfiPageCursor, StandardCursor};
use libweb_rust::html::hover_link::{HoverReport, PageHoverLink, report_hovered_node};
use libweb_rust::html::pointer_input;

use super::contact::ContentPointers;
use super::{NodeSlot, Pointers, is_connected};
use crate::bindings::dom_node::DomNode;
use crate::bindings::world::on_main_thread;
use crate::html::navigable_scrolling::for_pointers as scrolls;
use crate::pointer_lock::pointer_lock_target;
use crate::ui_events::boundary_events::{BoundaryCrossing, BoundaryEventTypes, move_mouse_boundary};
use crate::ui_events::platform_event::{PlatformPointerInput, PointerType};

/// The page that the mouse is on and the input event being handled. Laid out as MouseContext in Page/Pointers.h.
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct MouseContext<'a> {
    pub(super) page_id: u64,
    page_client: NonNull<c_void>,
    hover_link: &'a PageHoverLink,
    page_cursor: FfiPageCursor,
    /// The id of the input event being handled, or 0.
    pub(super) input_event_id: u64,
    /// How far a locked pointer moved.
    pub(super) locked_movement: FfiCssPixelPoint,
    /// Whether the event is older than a pointer move whose hover the screen showed.
    pub(super) handles_outdated_input: bool,
    /// Whether no navigable around that of the pointers is in this process.
    is_local_root: bool,
    /// Whether a scroll of the user's is in flight in the navigable.
    has_user_scroll_in_flight: bool,
}

impl MouseContext<'_> {
    /// The context of input that goes on to the content navigable of `container`, which this process hosts.
    pub(super) fn for_content(&self, vm: &Vm, container: DomNode, content: &ContentPointers) -> Self {
        Self {
            input_event_id: self.input_event_id_or_last_handled(vm, super::node_document(vm, container)),
            is_local_root: false,
            has_user_scroll_in_flight: content.has_user_scroll_in_flight,
            ..*self
        }
    }

    fn input_event_id_or_last_handled(&self, vm: &Vm, document: DomNode) -> u64 {
        match self.input_event_id {
            0 => pointer_input::last_handled_pointer_input_event(on_main_thread(vm), document.cell()),
            id => id,
        }
    }

    pub(super) fn request_cursor(&self, cursor: StandardCursor) {
        self.page_cursor.request_on_main_thread(cursor);
    }

    /// Whether a scroll of the user's in `document` is in flight, whose end then has the hover follow what is under the
    /// mouse.
    pub(super) fn leaves_hover_to_end_of_user_scroll(&self, document: DomNode) -> bool {
        self.has_user_scroll_in_flight && scrolls::leave_hover_update_to_end_of_user_scroll(document.cell())
    }

    fn report_hovered_node(&self, vm: &Vm, document: DomNode, target: Option<DomNode>, report: HoverReport) {
        let cx = on_main_thread(vm);
        let input_event_id = self.input_event_id_or_last_handled(vm, document);
        // SAFETY: C++ lends the live PageClient of the page.
        unsafe {
            report_hovered_node(
                cx,
                self.hover_link,
                self.page_client.as_ptr(),
                document.cell(),
                target.as_ref().map(DomNode::cell),
                input_event_id,
                report,
            );
        }
    }
}

impl Pointers {
    /// https://w3c.github.io/pointerevents/#tracking-the-effective-position-of-the-legacy-mouse-pointer
    ///
    /// `input` is the platform event that moved the mouse, if one did.
    pub(super) fn track_the_effective_position_of_the_legacy_mouse_pointer(
        &self,
        vm: &Vm,
        context: &MouseContext<'_>,
        target: Option<DomNode>,
        input: Option<&PlatformPointerInput>,
    ) {
        let Some(document) = self.active_document.get() else {
            return;
        };
        let mouse = &self.legacy_mouse;

        // 1. Let T be the target of the pointerdown, pointerup or pointermove event being dispatched. For the pointerleave
        //    event, unset T.

        // AD-HOC: An event older than a pointer move whose hover the screen showed leaves the pointer where that move went.
        if context.handles_outdated_input {
            return;
        }
        // The event loop records the input ID only on the local root. A forwarded mouse event has to advance the child
        // host's ID too, or a hover after dispatch still reports the ID of an earlier move.
        if context.input_event_id != 0
            && !context.is_local_root
            && pointer_input::mouse_event_is_outdated(on_main_thread(vm), document.cell(), context.input_event_id)
        {
            return;
        }
        // https://w3c.github.io/pointerlock/#dfn-pointer-lock-state
        // There will be no dispatching of events that require the concept of a mouse cursor: namely, mouseenter,
        // mouseleave, mouseover, mouseout, drag, and drop.
        if pointer_lock_target(context.page_id).is_some() {
            return;
        }
        mouse.pointer_type.set(PointerType::Mouse);

        // 2. If T and current effective legacy mouse pointer position are both unset or they are equal, terminate these
        //    steps.
        // NB: A primary touch or pen pointer can move the effective legacy mouse pointer position away from the native
        //     mouse pointer's boundary target, so the native pointer's boundary events also need to reach T.
        let old_effective_position = mouse.effective_position.get();
        let old_pointer_target = mouse.pointer_target.get();
        if old_effective_position == target && old_pointer_target == target && !self.mouse_left_a_removed_node() {
            // AD-HOC: A hover of the render clock may have told the client of the link in the frame on screen, which may
            //         not be what is under the pointer here. Nothing else would tell the client so, as the target did not
            //         change.
            context.report_hovered_node(vm, document, target, HoverReport::Link);
            return;
        }

        // NB: A listener of the pointer boundary events may remove the ancestor the mouse boundary events leave from, which
        //     the removal then moves up, see did_remove_nodes_from().
        mouse
            .boundary_ancestor_in_dispatch
            .set(mouse.removed_effective_position_ancestor.take());
        let removed_pointer_target_ancestor = mouse.removed_pointer_target_ancestor.take();

        // 4. Set effective legacy mouse pointer position to T.
        // NB: This is done before the events of step 3, so that a listener that removes T leaves the pointer over the
        //     nearest connected ancestor of T, see did_remove_nodes_from().
        mouse.effective_position.set(target);
        mouse.pointer_target.set(target);

        // 3. Dispatch mouseover, mouseout, mouseenter and mouseleave events as per [UIEVENTS] for a mouse moving from the
        //    current effective legacy mouse pointer position to T. Consider an unset value of either current effective
        //    legacy mouse pointer position or T as an out-of-window mouse position.
        let move_boundary = |old_target, removed_old_target_ancestor, types| {
            let crossing = BoundaryCrossing {
                old_target,
                target,
                removed_old_target_ancestor,
            };
            move_mouse_boundary(vm, document, &crossing, input, types);
        };
        if old_effective_position == old_pointer_target
            && mouse.boundary_ancestor_in_dispatch.get().is_none()
            && removed_pointer_target_ancestor.is_none()
        {
            move_boundary(old_effective_position, None, BoundaryEventTypes::All);
        } else {
            move_boundary(
                old_pointer_target,
                removed_pointer_target_ancestor,
                BoundaryEventTypes::Pointer,
            );
            let removed_effective_position_ancestor = mouse.boundary_ancestor_in_dispatch.take();
            move_boundary(
                old_effective_position,
                removed_effective_position_ancestor,
                BoundaryEventTypes::Mouse,
            );
        }

        context.report_hovered_node(vm, document, target, HoverReport::LinkAndAdvisoryInformation);
    }

    /// Whether what the mouse was over was removed, which leaves it over an ancestor of that.
    pub(super) fn mouse_left_a_removed_node(&self) -> bool {
        let mouse = &self.legacy_mouse;
        mouse.removed_effective_position_ancestor.get().is_some()
            || mouse.removed_pointer_target_ancestor.get().is_some()
    }

    /// Moves the effective position to `target` for a touch or a pen, with the mouse events of `input`.
    pub(super) fn move_effective_legacy_mouse_pointer_position(
        &self,
        vm: &Vm,
        document: DomNode,
        target: Option<DomNode>,
        input: &PlatformPointerInput,
    ) {
        let mouse = &self.legacy_mouse;
        let crossing = BoundaryCrossing {
            old_target: mouse.effective_position.get(),
            target,
            removed_old_target_ancestor: mouse.removed_effective_position_ancestor.take(),
        };
        mouse.effective_position.set(target);
        move_mouse_boundary(vm, document, &crossing, Some(input), BoundaryEventTypes::Mouse);
    }

    /// Takes the hover off `document` without telling its nodes, as the pointer did not move.
    pub(super) fn clear_hover_for_next_test(&self, vm: &Vm, context: &MouseContext<'_>) {
        let Some(document) = self.active_document.get() else {
            return;
        };
        // NB: This is no motion of the pointer, so it dispatches no boundary events.
        pointer_input::set_hovered_node(on_main_thread(vm), document.cell(), None);
        context.report_hovered_node(vm, document, None, HoverReport::LinkAndAdvisoryInformation);
    }

    /// Moves the pointers off the nodes that were removed from `parent`, which is connected.
    /// https://w3c.github.io/pointerevents/#firing-events-using-the-pointerevent-interface
    /// If the previousTarget at any point will no longer be connected, update the previousTarget to the nearest still
    /// connected parent following the event path corresponding to dispatching events to the previousTarget, and set the
    /// needsOverEvent flag to true.
    pub(super) fn did_remove_nodes_from(&self, vm: &Vm, parent: DomNode) {
        let cx = on_main_thread(vm);
        if self
            .resize_capture_document
            .get()
            .is_some_and(|document| cssom_view::cancel_resize_if_target_removed(cx, document.cell()))
        {
            self.resize_capture_document.set(None);
        }

        // NB: The nodes left a connected parent, so a target that is no longer connected was among them or under them.
        // NB: The event path of a child of a shadow root goes on to its host.
        let is_removed = |slot: &NodeSlot| slot.get().is_some_and(|node| !is_connected(vm, node));
        let set_to_ancestor = |slot: &NodeSlot| {
            slot.set(Some(DomNode::from(pointer_input::next_in_event_path_of_child(
                cx,
                parent.cell(),
            ))));
        };
        let move_off_removed = |node: &NodeSlot, ancestor: &NodeSlot| {
            if is_removed(node) || is_removed(ancestor) {
                node.set(None);
                set_to_ancestor(ancestor);
            }
        };
        let mouse = &self.legacy_mouse;
        move_off_removed(&mouse.effective_position, &mouse.removed_effective_position_ancestor);
        move_off_removed(&mouse.pointer_target, &mouse.removed_pointer_target_ancestor);
        if is_removed(&mouse.boundary_ancestor_in_dispatch) {
            set_to_ancestor(&mouse.boundary_ancestor_in_dispatch);
        }
        for pointer in self.contacts.borrow().values() {
            move_off_removed(&pointer.hovered_node, &pointer.removed_hovered_node_ancestor);
        }
    }

    /// Forgets what the pointers are over and are captured by in the active document, which is being replaced, and ends
    /// what input began there, without dispatching events into it.
    // NB: The pointer did not move: The document under it is going away. A capture in it ends with it.
    pub(super) fn forget_active_document(&self, vm: &Vm) {
        self.leave_document_of_drag_and_drop();
        self.end_press_elsewhere();
        self.resize_capture_document.set(None);
        self.set_keyboard_activation_target(vm, None);
        self.container_under_mouse.set(vm, None);
        self.legacy_mouse.reset();
        self.mouse.pending_capture_target.set(None);
        self.mouse.capture_target.set(None);
        self.mouse.buttons.set(0);
        self.mouse.prevents_mouse_events.set(false);
        self.mouse.kept_presses.reset();
        self.for_each_pointer(|pointer| {
            pointer.end_media_controls_slider_drag(vm);
            pointer.slider_drag.replace(None);
            pointer.list_box_with_unreported_choice.set(None);
        });
        self.contacts.borrow_mut(vm).clear();
    }
}

impl super::LegacyMouse {
    pub(super) fn reset(&self) {
        self.effective_position.set(None);
        self.pointer_type.set(PointerType::Mouse);
        self.pointer_target.set(None);
        self.removed_effective_position_ancestor.set(None);
        self.removed_pointer_target_ancestor.set(None);
    }
}

/// `node` and its shadow-including ancestors, innermost first, which the list keeps alive while listeners, which can remove
/// them, run.
pub(super) fn shadow_including_inclusive_ancestors(vm: &Vm, node: Option<DomNode>) -> MarkedVec<'_, DomNode> {
    let ancestors = MarkedVec::new(vm);
    if let Some(node) = node {
        pointer_input::for_each_shadow_including_inclusive_ancestor(on_main_thread(vm), node.cell(), |ancestor| {
            // SAFETY: The ancestors of a live node are live.
            ancestors.push(unsafe { super::dom_node(ancestor) });
        });
    }
    ancestors
}

/// How far the mouse moved since its last move, for a move to `screen_position`.
/// https://w3c.github.io/pointerlock/#dom-mouseevent-movementx
pub(super) fn movement_to(
    screen_position: FfiCssPixelPoint,
    previous_position: Option<FfiCssPixelPoint>,
) -> FfiCssPixelPoint {
    previous_position.map_or_else(FfiCssPixelPoint::default, |previous_position| {
        super::subtract(screen_position, previous_position)
    })
}
