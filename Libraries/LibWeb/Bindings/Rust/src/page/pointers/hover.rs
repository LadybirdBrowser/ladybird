/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the mouse hovers as something moves under it, or as the compositor tells where it is, and the cursor it shows.

use core::ffi::c_void;

use libcompositing_rust::css_pixels::{CssPixelPoint, FfiCssPixelPoint};
use libjs_rust::api::Vm;
use libweb_rust::html::cursor::StandardCursor;
use libweb_rust::html::cursor::{CursorTarget, cursor_over};
use libweb_rust::html::pointer_input;

use super::contact::{ContentPointers, HitTarget, coordinates_at};
use super::legacy_mouse::MouseContext;
use super::mouse_input::MouseInput;
use super::{NO_BUTTON, Pointers, add, subtract};
use crate::bindings::dom_node::DomNode;
use crate::bindings::world::on_main_thread;
use crate::ui_events::platform_event::PointerType;

/// Laid out as HoverUpdate::Cause in Page/Pointers.h.
#[repr(u8)]
#[allow(dead_code, reason = "C++ passes the variants")]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum HoverUpdateCause {
    /// The compositor saw the mouse at another position.
    PointerMoved,
    /// What is under the mouse may have moved, or changed its cursor, while the mouse rests.
    PointerRests,
    /// Something moved under the mouse that rests, which its boundary events tell of.
    ContentMoved,
}

/// Laid out as HoverUpdate in Page/Pointers.h.
#[repr(C)]
pub(crate) struct HoverUpdate {
    cause: HoverUpdateCause,
    /// Where the compositor saw the mouse, for [`HoverUpdateCause::PointerMoved`].
    position: FfiCssPixelPoint,
    /// The element the render clock's lane hovered at the position, which the screen shows, or null: the hover goes to it,
    /// where a hit test of the host's layout, which has not moved with the lane's hover, could find another.
    hover_target: *mut c_void,
    /// The hovered node of the document, or null.
    hovered_node: *mut c_void,
    has_visual_animation_sample_time: bool,
    /// The time of the frame whose animations moved what is under the mouse, which the hover samples them at.
    visual_animation_sample_time_ns: i64,
}

unsafe extern "C" {
    /// Tells the process that hosts the content navigable of `container` where in it the mouse is, or that it left it.
    fn web_page_forward_hover_to_remote_content(
        container: *mut c_void,
        position: Option<&FfiCssPixelPoint>,
        screen_position: FfiCssPixelPoint,
        buttons: u32,
        modifiers: u32,
    );
}

/// Why the hover of the mouse is updated.
#[derive(Clone, Copy, PartialEq, Eq)]
enum MouseIs {
    Moving,
    Resting,
}

impl HitTarget {
    /// What is under the mouse at `position`: `hover_target`, where that is given and has a box, or what a hit test finds.
    pub(super) fn find_or_hovered(
        vm: &Vm,
        document: DomNode,
        position: CssPixelPoint,
        hover_target: Option<DomNode>,
        visual_animation_sample_time_ns: Option<i64>,
    ) -> Option<Self> {
        let hit = Self::find(vm, document, position, visual_animation_sample_time_ns)?;
        Some(match hover_target {
            Some(target) if hit.node.is_some_and(|node| node != target) => {
                let target = Self::of_node(vm, target);
                if target.slot.is_some() { target } else { hit }
            }
            _ => hit,
        })
    }
}

impl Pointers {
    /// The nested navigable the mouse was over last hears that it left, as the mouse moves elsewhere, or to the content of
    /// `container`: its document hovers nothing more, and fires the boundary events of that. Runs script.
    pub(super) fn enter_content(&self, vm: &Vm, context: &MouseContext<'_>, container: Option<DomNode>) {
        let previous = self.container_under_mouse.get();
        self.container_under_mouse.set(vm, container);
        let Some(previous) = previous.filter(|&previous| Some(previous) != container) else {
            return;
        };
        let content = ContentPointers::of(previous);
        if let Some(child) = content.local() {
            child.handle_mouse_leave(vm, &context.for_content(vm, previous, &content));
        } else if content.is_in_another_process() {
            // SAFETY: The container is live.
            unsafe {
                web_page_forward_hover_to_remote_content(previous.as_ptr(), None, FfiCssPixelPoint::default(), 0, 0);
            }
        }
    }

    /// The nested navigable the mouse leaves for `position` hears of it before anything here does, as its events may disturb
    /// the world: the mouse is hit tested here after them. Answers whether `document` is still there to do so in.
    pub(super) fn leave_content_not_under_mouse(
        &self,
        vm: &Vm,
        context: &MouseContext<'_>,
        document: DomNode,
        position: CssPixelPoint,
        hover_target: Option<DomNode>,
        visual_animation_sample_time_ns: Option<i64>,
    ) -> bool {
        let Some(container) = self.container_under_mouse.get() else {
            return true;
        };
        let target = hover_target
            .map(|target| HitTarget::of_node(vm, target))
            .filter(|target| target.slot.is_some())
            .or_else(|| HitTarget::find(vm, document, position, visual_animation_sample_time_ns));
        let container_under_mouse = target.and_then(|target| target.content(vm, document, position));
        if container_under_mouse.is_some_and(|(under_mouse, _)| under_mouse == container) {
            return true;
        }
        self.enter_content(vm, context, None);
        self.fully_active_document() == Some(document)
            && pointer_input::update_layout(on_main_thread(vm), document.cell())
    }

    // AD-HOC: Update the cursor image based on the CSS rules before the steps terminate if the target hasn't changed.
    /// Shows the cursor of `hit`, whose events go to `event_target`.
    pub(super) fn update_cursor(
        &self,
        vm: &Vm,
        context: &MouseContext<'_>,
        document: DomNode,
        hit: &HitTarget,
        event_target: &HitTarget,
    ) {
        let (Some(slot), Some(node), Some(node_slot)) = (hit.slot, event_target.node, event_target.slot) else {
            return context.request_cursor(StandardCursor::Arrow);
        };
        let target = CursorTarget {
            slot,
            resize_handle: hit.resize_handle,
            is_text_fragment: hit.is_text_fragment,
            node: node.cell(),
            node_slot,
        };
        if let Some(cursor) = cursor_over(on_main_thread(vm), document.cell(), &target) {
            context.request_cursor(cursor);
        }
    }

    /// Has the hover follow the mouse. Runs script.
    pub(super) fn update_hover(&self, vm: &Vm, context: &MouseContext<'_>, update: &HoverUpdate) {
        // SAFETY: C++ lends live nodes or null.
        let (hover_target, hovered_node) = unsafe {
            (
                DomNode::from_ptr(update.hover_target),
                DomNode::from_ptr(update.hovered_node),
            )
        };
        let sample_time = update
            .has_visual_animation_sample_time
            .then_some(update.visual_animation_sample_time_ns);
        match update.cause {
            HoverUpdateCause::PointerMoved => {
                self.move_hover_to(vm, context, update.position, hover_target, sample_time);
            }
            HoverUpdateCause::PointerRests => self.hover_where_mouse_rests(vm, context, hovered_node, sample_time),
            HoverUpdateCause::ContentMoved => self.hover_at_last_position(vm, context, sample_time),
        }
    }

    fn move_hover_to(
        &self,
        vm: &Vm,
        context: &MouseContext<'_>,
        position: FfiCssPixelPoint,
        hover_target: Option<DomNode>,
        visual_animation_sample_time_ns: Option<i64>,
    ) {
        // https://w3c.github.io/pointerevents/#pointer-capture
        // NB: While the mouse pointer is captured, its boundary events and hover follow the capture target rather than
        //     what is under the pointer.
        if !self.hover_follows_mouse() || self.mouse.is_captured() {
            return;
        }
        // NB: A press that began in a nested document keeps the mouse events there until it ends, so this document's hover
        //     waits for it to end too.
        let is_pressed = self.press.target.get().is_some();
        if !is_pressed && self.mouse_press_began_in_subtree() {
            return;
        }
        // NB: The compositor can report the position we already handled. With no target from a lane to honor,
        //     let the usual check for a stationary pointer follow the next layout.
        let last_position = self.mouse_position.last.get();
        if hover_target.is_none() && !is_pressed && last_position == Some(position) {
            self.note_hover_may_be_stale();
            return;
        }
        let mut input = MouseInput::hover(position, &self.mouse_position);
        // The pointer is where the compositor saw it last, which is as far from where the host last heard of it on screen.
        input.screen_position = match last_position {
            Some(last_position) => add(input.screen_position.into(), subtract(position, last_position).into()).into(),
            None => position,
        };
        self.record_mouse_position(context.handles_outdated_input, &input);
        self.hover(
            vm,
            context,
            MouseIs::Moving,
            &input,
            hover_target,
            visual_animation_sample_time_ns,
        );
    }

    fn hover_follows_mouse(&self) -> bool {
        self.legacy_mouse.pointer_type.get() == PointerType::Mouse
    }

    fn hover_at_last_position(
        &self,
        vm: &Vm,
        context: &MouseContext<'_>,
        visual_animation_sample_time_ns: Option<i64>,
    ) {
        let Some(position) = self.mouse_position.last.get() else {
            return;
        };
        // NB: While the mouse pointer is captured, its boundary events and hover follow the capture target rather than
        //     what is under the pointer. A press keeps them where it began, also when it began in a nested document.
        if self.mouse_press_began_in_subtree() || self.mouse.is_captured() {
            return;
        }
        let input = MouseInput::hover(position, &self.mouse_position);
        self.hover(
            vm,
            context,
            MouseIs::Resting,
            &input,
            None,
            visual_animation_sample_time_ns,
        );
    }

    /// The hover moves where another node is under the mouse. Where the same node is, only its cursor may have changed, which
    /// is shown without the boundary events and the style work of a hover.
    fn hover_where_mouse_rests(
        &self,
        vm: &Vm,
        context: &MouseContext<'_>,
        hovered_node: Option<DomNode>,
        visual_animation_sample_time_ns: Option<i64>,
    ) {
        let (Some(document), Some(position)) = (self.active_document.get(), self.mouse_position.last.get()) else {
            return;
        };
        if self.is_dragging_and_dropping() {
            return;
        }
        if self.container_under_mouse.get().is_none() {
            let position = CssPixelPoint::from(position);
            let hit = HitTarget::find(vm, document, position, visual_animation_sample_time_ns).unwrap_or_default();
            let is_in_document =
                hit.node.is_some() && hit.slot.is_some() && hit.content(vm, document, position).is_none();
            // NB: Removing and reinserting a hovered node clears the pointer's boundary targets. The pointer
            //     has to enter it again even if the same node is still hovered.
            if is_in_document && !self.mouse_left_a_removed_node() {
                let event_target = hit.for_event_dispatch(vm);
                let node = event_target.node;
                if hit.node == hovered_node {
                    if node.is_some() {
                        self.update_cursor(vm, context, document, &hit, &event_target);
                    }
                    return;
                }
                let full_update_would_hit_test_and_find_what_the_mouse_hovers_again = node.is_some()
                    && self.hover_follows_mouse()
                    && self.legacy_mouse.effective_position.get() == node
                    && self.legacy_mouse.pointer_target.get() == node
                    && self.press.target.get().is_none();
                if full_update_would_hit_test_and_find_what_the_mouse_hovers_again {
                    if !context.leaves_hover_to_end_of_user_scroll(document) {
                        self.update_cursor(vm, context, document, &hit, &event_target);
                        // NB: The mouse does not move, so this only tells the client of the link under it.
                        self.track_the_effective_position_of_the_legacy_mouse_pointer(vm, context, node, None);
                    }
                    return;
                }
            }
        }
        self.hover_at_last_position(vm, context, visual_animation_sample_time_ns);
    }

    fn hover(
        &self,
        vm: &Vm,
        context: &MouseContext<'_>,
        mouse_is: MouseIs,
        input: &MouseInput,
        hover_target: Option<DomNode>,
        visual_animation_sample_time_ns: Option<i64>,
    ) {
        if !self.hover_follows_mouse() || self.is_dragging_and_dropping() {
            return;
        }
        // https://w3c.github.io/pointerlock/#dfn-pointer-lock-state
        // There will be no dispatching of events that require the concept of a mouse cursor: namely, mouseenter,
        // mouseleave, mouseover, mouseout, drag, and drop.
        if crate::pointer_lock::pointer_lock_target(context.page_id).is_some() {
            return;
        }
        let Some(document) = self.active_document.get() else {
            return;
        };
        // NB: A pointer at rest waits for a scroll of the user's to stop moving, here or in the frame the update reached.
        //     The update then starts from this position, of which a nested navigable hears nothing else.
        if mouse_is == MouseIs::Resting && context.leaves_hover_to_end_of_user_scroll(document) {
            self.record_mouse_position(context.handles_outdated_input, input);
            return;
        }
        if self.fully_active_document().is_none() {
            return;
        }

        let cx = on_main_thread(vm);
        let position = CssPixelPoint::from(input.position);
        let viewport_position = pointer_input::map_to_layout_viewport(cx, document.cell(), position);
        if !pointer_input::update_layout(cx, document.cell())
            || !self.leave_content_not_under_mouse(
                vm,
                context,
                document,
                position,
                hover_target,
                visual_animation_sample_time_ns,
            )
        {
            return;
        }

        let target = HitTarget::find_or_hovered(vm, document, position, hover_target, visual_animation_sample_time_ns)
            .filter(|target| target.node.is_some() && target.slot.is_some());
        let content = target.and_then(|target| target.content(vm, document, position));
        if hover_target.is_none()
            && let Some((container, position)) = content
        {
            let input = input.moved_to(position);
            let content = ContentPointers::of(container);
            if let Some(child) = content.local() {
                let context = context.for_content(vm, container, &content);
                child.record_mouse_position(context.handles_outdated_input, &input);
                child.hover(vm, &context, mouse_is, &input, None, None);
            } else if content.is_in_another_process() && mouse_is == MouseIs::Resting {
                // SAFETY: The container is live.
                unsafe {
                    web_page_forward_hover_to_remote_content(
                        container.as_ptr(),
                        Some(&input.position),
                        input.screen_position,
                        input.buttons,
                        input.modifiers,
                    );
                }
            }
            self.enter_content(vm, context, Some(container));
            return;
        }

        let event_target = target.map(|target| {
            // A hover target of a lane's keeps the hover in this document, where it may be the element of the nested
            // navigable the mouse is over.
            // NB: The nested navigable the pointer left heard of it before the hit test.
            self.container_under_mouse
                .set(vm, content.map(|(container, _)| container));
            let event_target = target.for_event_dispatch(vm);
            self.update_cursor(vm, context, document, &target, &event_target);
            event_target
        });
        let Some((node, slot)) = event_target.and_then(|target| Some((target.node?, target.slot))) else {
            context.request_cursor(StandardCursor::Arrow);
            self.track_the_effective_position_of_the_legacy_mouse_pointer(vm, context, None, None);
            return;
        };
        let input = coordinates_at(vm, document, position, viewport_position, slot).input(
            input.screen_position,
            NO_BUTTON,
            input.buttons,
            input.modifiers,
        );
        self.track_the_effective_position_of_the_legacy_mouse_pointer(vm, context, Some(node), Some(&input));
    }
}
