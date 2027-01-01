/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The input of the mouse, from the position that the platform tells of it to the events and the default actions.

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::fly_string_raw;
use libcompositing_rust::css_pixels::{CssPixelPoint, CssPixels, FfiCssPixelPoint, FfiCssPixelRect};
use libcompositing_rust::node_slot_id::NodeSlotId;
use libjs_rust::api::Vm;
use libweb_rust::dom::bindings as dom_bindings;
use libweb_rust::dom::node::NodeCell;
use libweb_rust::html::cursor::StandardCursor;
use libweb_rust::html::key_input::EventResult;
use libweb_rust::html::mouse_selection::{self, MouseSelectionInput, MouseSelectionStep, PressedPosition};
use libweb_rust::html::pointer_input;

use super::contact::{ContentPointers, HitTarget, PointerInputOutcome, coordinates_at};
use super::context_menu::ContextMenu;
use super::dragging::DragInputType;
use super::legacy_mouse::MouseContext;
use super::mouse::{DispatchedPointerEvent, MousePointerEvent, PointerEventDispatchResult, PointerEventType};
use super::press::{PressEvent, notify};
use super::slider_drag::PressIsConsumed;
use super::{MIDDLE_BUTTON, MouseEventCoordinates, NO_BUTTON, PRIMARY_BUTTON, Pointers, SECONDARY_BUTTON};
use super::{dispatch, dom_node, is_connected, node_document};
use crate::bindings::dom_node::DomNode;
use crate::bindings::world::on_main_thread;
use crate::html::navigable_scrolling::for_pointers as scrolls;
use crate::ui_events::platform_event::{
    KEY_MODIFIER_ALT, KEY_MODIFIER_CTRL, KEY_MODIFIER_SHIFT, create_platform_pointer_event, fire_click_events,
};

/// Laid out as MouseInput::Type in Page/Pointers.h.
#[repr(u8)]
#[allow(dead_code, reason = "C++ passes the variants")]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum MouseInputType {
    Down,
    Up,
    Move,
    /// The mouse left the page, which tells of no position.
    Leave,
    /// The browser took over the press of the mouse.
    Cancel,
}

/// The input of the mouse. Laid out as MouseInput in Page/Pointers.h.
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct MouseInput {
    /// Where the mouse is in the visual viewport of the document that the input is for.
    pub(super) position: FfiCssPixelPoint,
    pub(super) screen_position: FfiCssPixelPoint,
    /// A UIEvents::MouseButton.
    pub(super) button: u32,
    /// UIEvents::MouseButton flags.
    pub(super) buttons: u32,
    /// UIEvents::KeyModifier flags.
    pub(super) modifiers: u32,
    click_count: i32,
    /// The document that shows the scrollbar which the compositor drags for a press, or null if this process has none
    /// that does.
    scrollbar_document: *mut c_void,
    /// The element that scrollbar scrolls, or null if it is gone.
    scrollbar_scroller: *mut c_void,
    pub(super) input_type: MouseInputType,
    /// Whether the compositor drags a scrollbar for a press.
    is_on_dragged_scrollbar: bool,
    /// Whether a press ended a middle button scroll, wherever that was.
    ends_middle_button_scroll: bool,
    /// Whether a middle button scroll goes on in the page.
    page_has_middle_button_scroll: bool,
    page_enables_middle_button_scroll: bool,
    page_enables_primary_paste: bool,
    page_shows_caret_hit_test_overlay: bool,
}

unsafe extern "C" {
    /// Shows the rect of the caret that a hit test finds in `document`, for debugging, or none.
    fn web_page_set_caret_hit_test_debug_rect(document: &NodeCell, rect: Option<&FfiCssPixelRect>);
}

pub(super) fn press_opens_context_menu(button: u32, modifiers: u32) -> bool {
    button == SECONDARY_BUTTON
        || (cfg!(target_os = "macos") && button == PRIMARY_BUTTON && modifiers & KEY_MODIFIER_CTRL != 0)
}

impl MouseInput {
    /// The same input at `position`.
    pub(super) fn moved_to(&self, position: CssPixelPoint) -> Self {
        Self {
            position: position.into(),
            ..*self
        }
    }

    /// Whether a button other than that of the input is held as well.
    fn is_chorded(&self) -> bool {
        self.buttons & !self.button != 0
    }

    fn selection_input(&self) -> MouseSelectionInput<'static> {
        MouseSelectionInput {
            point: self.position.into(),
            ..MouseSelectionInput::default()
        }
    }
}

/// Where the input of the mouse is in the active document, which was laid out for it.
struct Position<'a> {
    document: DomNode,
    /// The position in the layout viewport.
    viewport: CssPixelPoint,
    input: &'a MouseInput,
}

impl Position<'_> {
    fn coordinates(&self, vm: &Vm, slot: Option<NodeSlotId>) -> MouseEventCoordinates {
        coordinates_at(vm, self.document, self.input.position.into(), self.viewport, slot)
    }

    /// The document element, which the mouse events of a press go to while the mouse is outside of the document, with the
    /// coordinates of them.
    fn document_element(&self, vm: &Vm) -> Option<(HitTarget, MouseEventCoordinates)> {
        let element = pointer_input::document_element(on_main_thread(vm), self.document.cell())?;
        let viewport_box = pointer_input::box_of_viewport(on_main_thread(vm), self.document.cell());
        let target = HitTarget {
            // SAFETY: The document element of a live document is live.
            node: Some(unsafe { dom_node(element) }),
            ..HitTarget::default()
        };
        Some((target, self.coordinates(vm, viewport_box)))
    }
}

impl Pointers {
    /// Handles the input of the mouse, and answers what the UI process is to do with it. Runs script.
    pub(super) fn handle_mouse_input(
        &self,
        vm: &Vm,
        context: &MouseContext<'_>,
        input: &MouseInput,
        outcome: &mut PointerInputOutcome,
    ) -> EventResult {
        match input.input_type {
            MouseInputType::Down => self.handle_mouse_press(vm, context, input, outcome),
            MouseInputType::Up => self.handle_mouse_release(vm, context, input, outcome),
            MouseInputType::Move => self.handle_mouse_move(vm, context, input, outcome),
            MouseInputType::Leave => self.handle_mouse_leave(vm, context),
            MouseInputType::Cancel => self.handle_mouse_cancel(vm, context),
        }
    }

    /// The active document, if it is fully active.
    pub(super) fn fully_active_document(&self) -> Option<DomNode> {
        self.active_document
            .get()
            .filter(|&document| super::is_fully_active(document))
    }

    /// The position of the input in the active document, once that is laid out, if it is fully active and rendered.
    fn position_in_document<'a>(&self, vm: &Vm, input: &'a MouseInput) -> Option<Position<'a>> {
        let cx = on_main_thread(vm);
        let document = self.fully_active_document()?;
        let viewport = pointer_input::map_to_layout_viewport(cx, document.cell(), input.position.into());
        pointer_input::update_layout(cx, document.cell()).then_some(Position {
            document,
            viewport,
            input,
        })
    }

    /// Whether `document` is still the active document, and is rendered as it is laid out again.
    fn is_still_rendered(&self, vm: &Vm, document: DomNode) -> bool {
        self.is_active_document(document) && pointer_input::update_layout(on_main_thread(vm), document.cell())
    }

    /// Handles the input in the content navigable of `container`, where it is at `position`.
    fn send_to_content(
        vm: &Vm,
        context: &MouseContext<'_>,
        container: DomNode,
        position: CssPixelPoint,
        input: &MouseInput,
        outcome: &mut PointerInputOutcome,
    ) -> EventResult {
        let content = ContentPointers::of(container);
        if let Some(child) = content.local() {
            let input = input.moved_to(position);
            return child.handle_mouse_input(vm, &context.for_content(vm, container, &content), &input, outcome);
        }
        // NB: An event over content another process hosts is that process's to handle.
        content.leave_to_another_process(vm, container, position.into(), Some(outcome))
    }

    /// Handles the input in the document nested in this one that a press began in, while that holds the mouse, also where the
    /// mouse is outside of it.
    fn send_to_captured_child(
        &self,
        vm: &Vm,
        context: &MouseContext<'_>,
        position: &Position<'_>,
        outcome: &mut PointerInputOutcome,
    ) -> Option<EventResult> {
        // NB: A locked pointer goes to the pointer-lock target, not to a captured child.
        if self.pointer_lock_target(vm, context.page_id).is_some() {
            return None;
        }
        let container = self.press.container.get()?;
        if !ContentPointers::of(container)
            .local()
            .is_some_and(|child| child.mouse_is_held_in_subtree())
        {
            return None;
        }
        let (container, position_in_content) = HitTarget::of_node(vm, container).content_holding_pointer(
            vm,
            position.document,
            position.input.position.into(),
        )?;
        Some(Self::send_to_content(
            vm,
            context,
            container,
            position_in_content,
            position.input,
            outcome,
        ))
    }

    /// Dispatches the events of the mouse to a target, with the coordinates of them.
    fn dispatch_mouse_event(
        &self,
        vm: &Vm,
        context: &MouseContext<'_>,
        event_type: PointerEventType,
        (target, coordinates): (HitTarget, MouseEventCoordinates),
        input: &MouseInput,
        click_count: i32,
    ) -> DispatchedPointerEvent {
        let node = target.node.expect("an event has a target");
        let dispatched = self.dispatch_a_pointer_event_for_a_device_that_supports_hover(
            vm,
            context,
            &MousePointerEvent {
                hit_test_target: node,
                // NB: The press may end while its events are being dispatched.
                mousedown_target: self.press.target.get(),
                coordinates,
                screen_position: input.screen_position,
                resize_handle: target.resize_handle.unwrap_or(NodeSlotId::INVALID),
                button: input.button,
                buttons: input.buttons,
                modifiers: input.modifiers,
                click_count,
                event_type,
            },
        );
        if dispatched.ended_resize {
            self.record_mouse_position(context.handles_outdated_input, input);
            self.note_hover_may_be_stale();
        }
        dispatched
    }

    fn handle_mouse_press(
        &self,
        vm: &Vm,
        context: &MouseContext<'_>,
        input: &MouseInput,
        outcome: &mut PointerInputOutcome,
    ) -> EventResult {
        // NB: A press tells where the pointer is as a move does, also to a lock that its listeners ask for.
        self.record_mouse_position(context.handles_outdated_input, input);
        if self.is_dragging_and_dropping() {
            return EventResult::Dropped;
        }
        let Some(position) = self.position_in_document(vm, input) else {
            return EventResult::Dropped;
        };
        let document = position.document;
        let cx = on_main_thread(vm);
        let MouseInput {
            button,
            modifiers,
            click_count,
            ends_middle_button_scroll,
            ..
        } = *input;
        let press = &self.press;

        if ends_middle_button_scroll {
            self.clear_press(0);
            press.container.set(vm, None);
        } else if input.is_chorded()
            // NB: Another button pressed during a press that began in a child goes to that child, as its release will.
            && let Some(result) = self.send_to_captured_child(
                vm,
                context,
                &Position {
                    input: &MouseInput {
                        scrollbar_document: core::ptr::null_mut(),
                        is_on_dragged_scrollbar: false,
                        ..*input
                    },
                    ..position
                },
                outcome,
            )
        {
            return result;
        }

        let Some(mut target) = HitTarget::find(vm, document, input.position.into(), None) else {
            // NB: Another button pressed during a press here while the pointer is outside of this document fires its events
            //     at the document element, as the release of that press does.
            if input.is_chorded()
                && press.target.get().is_some()
                && let Some(target) = position.document_element(vm)
            {
                let event_type = PointerEventType::Down;
                self.dispatch_mouse_event(vm, context, event_type, target, input, click_count);
                return EventResult::Handled;
            }
            return EventResult::Dropped;
        };
        if target.slot.is_none() || target.node.is_none() {
            return EventResult::Dropped;
        }

        // The compositor already scrolls for this press, so its scrollbar takes it whatever is hit here by now. A scrollbar
        // of a document nested in this one takes it there, and only the process that owns that document's context can tell
        // which scroller the compositor names.
        let scrollbar_is_in_this_document =
            input.is_on_dragged_scrollbar && core::ptr::eq(input.scrollbar_document, document.as_ptr());
        if scrollbar_is_in_this_document {
            // SAFETY: C++ lends a live element or null.
            let Some(scroller) = (unsafe { DomNode::from_ptr(input.scrollbar_scroller) }) else {
                return EventResult::Dropped;
            };
            // The scrollbar the compositor presents grows wider than the one hit tested here, so the press goes to the
            // scroller whatever is under the pointer.
            if let Some(slot) = pointer_input::box_of_element(cx, scroller.cell()) {
                target.node = Some(scroller);
                target.slot = Some(slot);
            }
        }
        let pressed_on_chrome = target.resize_handle.is_some() || target.is_scrollbar || scrollbar_is_in_this_document;

        press.press_to_release.set(None);
        let continues_press = button != PRIMARY_BUTTON && input.is_chorded() && press.target.get().is_some();
        let content = target.content(vm, document, input.position.into());
        if !ends_middle_button_scroll {
            let container_of_press = content
                .filter(|_| !self.next_mouse_event_is_captured(vm, context.page_id))
                .map(|(container, _)| container)
                .filter(|&container| ContentPointers::of(container).local().is_some());
            if !pressed_on_chrome && !input.is_on_dragged_scrollbar && container_of_press.is_none() {
                notify(document, PressEvent::GoesToContent);
            }

            // NB: Another button pressed during a press continues that press, whose target clicks are fired at. A primary
            //     press starts its own, as it is what drags, activates and selects from where it is pressed.
            if button == PRIMARY_BUTTON {
                self.clear_press(0);
                press.container.set(vm, container_of_press);
                notify(document, PressEvent::IsTracked);
            }
        }

        if !continues_press {
            press.click_count.set(click_count);
        }

        if !scrollbar_is_in_this_document
            && (input.is_on_dragged_scrollbar || !self.next_mouse_event_is_captured(vm, context.page_id))
        {
            if let Some((container, position)) = content {
                return Self::send_to_content(vm, context, container, position, input, outcome);
            }
            if input.is_on_dragged_scrollbar {
                return EventResult::Dropped;
            }
        }

        // A press that ends a scroll needs the count for pointerup and mouseup, but no mousedown target to click.
        if ends_middle_button_scroll {
            notify(document, PressEvent::IsTracked);
            if press_opens_context_menu(button, modifiers) && self.pointer_lock_target(vm, context.page_id).is_none() {
                let target = target.for_event_dispatch(vm);
                if let Some(node) = target.node {
                    let coordinates = position.coordinates(vm, target.slot);
                    self.maybe_show_context_menu(vm, document, node, coordinates, input, outcome);
                }
            }
            return EventResult::Handled;
        }

        notify(document, PressEvent::TakesFocus);

        // NB: Search for the first parent of the hit target that's an element.
        //
        // https://www.w3.org/TR/uievents/#event-type-click
        // The click event type MUST be dispatched on the topmost event target indicated by the pointer.
        //
        // https://www.w3.org/TR/uievents/#topmost-event-target
        // The topmost event target MUST be the element highest in the rendering order which is capable of being an
        // event target.
        let target = target.for_event_dispatch(vm);
        let Some(mut node) = target.node else {
            return EventResult::Dropped;
        };

        // NB: The press of a locked pointer goes to the pointer-lock target, not to what is under where it was locked. It
        //     stays a press of the locked pointer, also if a listener ends the lock.
        let pointer_lock_target = self.pointer_lock_target(vm, context.page_id);
        let press_is_locked = pointer_lock_target.is_some();
        press.was_locked.set(press_is_locked);
        if !continues_press {
            press.target.set(vm, Some(pointer_lock_target.unwrap_or(node)));
            press.position.set(Some(input.position));
        }
        if press.last_target.get() != Some(node) && pointer_input::focused_area_of(cx, document.cell()).is_none() {
            dom_bindings::invalidate_keyboard_scroll_state(document.on_main_thread(), document.cell());
        }
        press.last_target.set(vm, Some(node));

        let mut coordinates = position.coordinates(vm, target.slot);

        // https://w3c.github.io/pointerevents/#handle-native-mouse-down
        // 4. Let target be hit test with viewport-relative coordinates from native.
        // NB: The default actions of the press are for what it hits now, whatever the listeners put under the pointer.
        let pressed_position = if button == PRIMARY_BUTTON && !pressed_on_chrome && !press_is_locked {
            mouse_selection::pressed_position(cx, document.cell(), input.position.into())
        } else {
            None
        };

        let dispatched = self.dispatch_mouse_event(
            vm,
            context,
            PointerEventType::Down,
            (target, coordinates),
            input,
            click_count,
        );
        let runs_default_actions = dispatched.result == PointerEventDispatchResult::RunDefaultActions;

        // NB: A press of a locked pointer opens no context menu, as there is no cursor to open it at. Nor does it move the
        //     focus or the caret for one, to what is under where the pointer was locked.
        let opens_context_menu = press_opens_context_menu(button, modifiers) && !press_is_locked;
        if button == PRIMARY_BUTTON {
            press.opened_context_menu.set(opens_context_menu);
        }

        if opens_context_menu && runs_default_actions && !pressed_on_chrome {
            if !self.is_active_document(document) {
                return EventResult::Accepted;
            }
            let step = MouseSelectionStep::ContextMenuPress;
            if !self
                .take_selection_step(vm, document, step, &input.selection_input())
                .answer
            {
                return EventResult::Accepted;
            }
        }

        // FIXME: The spec allows this to be fired following mousedown or mouseup. The native behavior on Windows is to
        //        do so in mouseup, so we should make this configurable by the UI.
        // NB: The contextmenu event is dispatched even if the page cancelled the pointerdown or mousedown event,
        //     matching other engines. The page can still suppress the native context menu by cancelling the
        //     contextmenu event itself.
        if opens_context_menu {
            // NB: A listener may have taken the pressed node out of the document, so the event goes to what is under the
            //     pointer by now.
            if !is_connected(vm, node) {
                if !self.is_still_rendered(vm, document) {
                    return EventResult::Accepted;
                }
                let target = HitTarget::at(vm, document, input.position.into());
                let target = target.for_event_dispatch(vm);
                let (Some(current_node), Some(_)) = (target.node, target.slot) else {
                    return EventResult::Accepted;
                };
                node = current_node;
                coordinates = position.coordinates(vm, target.slot);
            }
            self.maybe_show_context_menu(vm, document, node, coordinates, input, outcome);
        }

        if !runs_default_actions {
            return EventResult::Cancelled;
        }

        if !opens_context_menu {
            press.is_drag_candidate.set(
                button == PRIMARY_BUTTON
                    && !(modifiers & KEY_MODIFIER_ALT != 0 && pointer_input::is_in_link(cx, node.cell())),
            );
        }

        // NB: Dispatching an event may have disturbed the world.
        if !self.is_active_document(document) {
            return EventResult::Accepted;
        }

        let pressed_node = dispatched.pointer_capture_target.unwrap_or(node);
        // NB: A press of a locked pointer starts no slider drag either.
        if !pressed_on_chrome
            && !press_is_locked
            && self.start_slider_drag_for_press(
                vm,
                &self.mouse,
                pressed_node,
                coordinates.viewport.into(),
                button,
                modifiers,
            ) == PressIsConsumed::Yes
        {
            // NB: Moving on drags the slider, rather than an element around it that is draggable.
            press.is_drag_candidate.set(false);
            return EventResult::Handled;
        }

        if !self.is_still_rendered(vm, document) {
            return EventResult::Accepted;
        }
        // NB: A press of a locked pointer scrolls, focuses and selects nothing, as it is not a press of what is under
        //     where the pointer was locked.
        if !pressed_on_chrome && !press_is_locked {
            self.run_default_actions_of_press(vm, document, pressed_node, pressed_position, input, outcome);
        }
        EventResult::Handled
    }

    fn run_default_actions_of_press(
        &self,
        vm: &Vm,
        document: DomNode,
        pressed_node: DomNode,
        pressed_position: Option<PressedPosition>,
        input: &MouseInput,
        outcome: &mut PointerInputOutcome,
    ) {
        if input.button == MIDDLE_BUTTON {
            if !input.page_enables_middle_button_scroll {
                return;
            }
            let hit = HitTarget::at(vm, document, input.position.into());
            if hit
                .node
                .is_some_and(|node| !pointer_input::middle_press_may_scroll(on_main_thread(vm), node.cell()))
            {
                return;
            }
            if let Some(slot) = hit.slot
                && scrolls::start_middle_button_scroll(
                    document.cell(),
                    slot,
                    input.position.into(),
                    input.screen_position.into(),
                )
            {
                outcome.middle_button_scroll_document = document.as_ptr();
            }
            return;
        }

        if input.button != PRIMARY_BUTTON || (cfg!(target_os = "macos") && input.modifiers & KEY_MODIFIER_CTRL != 0) {
            return;
        }
        let selection_input = MouseSelectionInput {
            click_count: input.click_count,
            modifiers: input.modifiers,
            pressed_node: Some(pressed_node.cell()),
            pressed_position,
            press_is_drag_candidate: self.press.is_drag_candidate.get(),
            ..input.selection_input()
        };
        let pressed = self.take_selection_step(vm, document, MouseSelectionStep::Press, &selection_input);
        if cfg!(target_os = "macos") && pressed.preserved {
            self.press.preserved_selection.set(true);
        }

        // NB: The focusing steps run script, which may have disturbed the world.
        if self.is_active_document(document) {
            self.mouse
                .choose_pressed_list_box_option(vm, pressed_node, input.button);
        }
    }

    /// https://w3c.github.io/pointerevents/#maybe-show-context-menu
    fn maybe_show_context_menu(
        &self,
        vm: &Vm,
        document: DomNode,
        node: DomNode,
        coordinates: MouseEventCoordinates,
        input: &MouseInput,
        outcome: &mut PointerInputOutcome,
    ) {
        // AD-HOC: Allow the user to bypass custom context menus by holding shift, as other browsers do.
        let mut options = None;
        if input.modifiers & KEY_MODIFIER_SHIFT == 0 {
            // 1. Let menuevent = create a PointerEvent with "contextmenu", target
            // 2. If native is valid, then set MouseEvent attributes from native.
            let event = create_platform_pointer_event(
                vm,
                super::node_document(vm, node),
                ak::fly_string_raw!("contextmenu"),
                &coordinates.input(input.screen_position, SECONDARY_BUTTON, input.buttons, input.modifiers),
                None,
            );

            // 3. Let result = dispatch menuevent at target.
            let (show, menu_options) = self.dispatch_context_menu(|| dispatch(node, &event));
            // 4. If result is true, then show the UA context menu.
            if !show {
                return;
            }
            options = menu_options;
        }

        // AD-HOC: The context menu will consume our mouseup on macOS, as it does in other browsers. Doing this
        //         prevents us from ignoring the cursor leaving the window when the context menu is open.
        if self.press.target.get().is_some() {
            let click_count = self.press.click_count.get();
            self.clear_press(0);
            self.press.press_to_release.set(Some((input.button, click_count)));
        }

        if self.is_active_document(document) {
            outcome.context_menu = ContextMenu {
                is_opened_by_mouse: true,
                extension_options: options.map_or(0, |json| json.into_raw()),
                document: document.as_ptr(),
                target: node.as_ptr(),
                position: coordinates.visual_viewport,
                viewport_position: coordinates.viewport,
            };
        }
    }

    /// Has the element that captured the mouse hear that it lost the capture if that was released, as the next event of
    /// the mouse can go to a nested navigable, which knows nothing of the capture. Returns whether the active document is
    /// still the same.
    fn lose_released_pointer_capture(&self, vm: &Vm, input: &MouseInput) -> bool {
        let document = self.active_document.get();
        if let Some(target) = self.mouse.capture_target.get()
            && self.mouse.pending_capture_target.get().is_none()
        {
            self.mouse.modifiers.set(input.modifiers);
            // NB: A listener can set the capture again, whose gotpointercapture comes as the next event is dispatched.
            self.mouse.capture_target.set(None);
            let target = if is_connected(vm, target) {
                target
            } else {
                node_document(vm, target)
            };
            self.fire_pointer_capture_event(vm, &self.mouse, fly_string_raw!("lostpointercapture"), target);
        }
        self.active_document.get() == document
    }

    fn handle_mouse_move(
        &self,
        vm: &Vm,
        context: &MouseContext<'_>,
        input: &MouseInput,
        outcome: &mut PointerInputOutcome,
    ) -> EventResult {
        // NB: The events of a move tell of the primary button.
        let input = &MouseInput {
            button: PRIMARY_BUTTON,
            ..*input
        };
        self.record_mouse_position(context.handles_outdated_input, input);
        if self.is_dragging_and_dropping() {
            if self.press.is_drag_candidate.get() {
                return self.handle_drag_and_drop(vm, context, DragInputType::Move, input, Vec::new());
            }
            return EventResult::Dropped;
        }
        if !self.lose_released_pointer_capture(vm, input) {
            return EventResult::Accepted;
        }
        let Some(position) = self.position_in_document(vm, input) else {
            return EventResult::Dropped;
        };
        if let Some(result) = self.send_to_captured_child(vm, context, &position, outcome) {
            return result;
        }

        let result = self.move_mouse_in_document(vm, context, &position, outcome);

        let document = position.document;
        if input.page_shows_caret_hit_test_overlay && self.fully_active_document() == Some(document) {
            let step = MouseSelectionStep::CaretHitTestOverlay;
            let caret = self.take_selection_step(vm, document, step, &input.selection_input());
            let rect = caret.debug_rect.as_ref().filter(|_| caret.answer);
            // SAFETY: The document is live.
            unsafe { web_page_set_caret_hit_test_debug_rect(document.cell(), rect) };
        }
        result
    }

    /// Starts to drag what the primary button pressed once the mouse moved far enough from there, and answers what the
    /// move is done with, if it is.
    fn start_drag_past_threshold(
        &self,
        vm: &Vm,
        context: &MouseContext<'_>,
        position: &Position<'_>,
    ) -> Option<EventResult> {
        let press = &self.press;
        let input = position.input;
        let threshold = CssPixels::from_integer(5);
        let press_position = press.position.get().filter(|_| press.is_drag_candidate.get())?;
        let delta = super::subtract(input.position, press_position);
        let is_past_threshold = |delta: CssPixels| delta >= threshold || delta <= -threshold;
        if !is_past_threshold(delta.x) && !is_past_threshold(delta.y) {
            return None;
        }

        let result = self.handle_drag_and_drop(vm, context, DragInputType::Start, input, Vec::new());
        if result == EventResult::Handled {
            context.request_cursor(StandardCursor::Drag);
            self.stop_selection();
            return Some(result);
        }
        // NB: Only macOS keeps the selection that a press lands in.
        let selects_from_press = press.preserved_selection.get();
        if result == EventResult::Cancelled {
            press.is_drag_candidate.set(false);
        }

        // NB: Dispatching an event may have disturbed the world.
        if !self.is_still_rendered(vm, position.document) {
            return Some(EventResult::Accepted);
        }
        if selects_from_press {
            press.preserved_selection.set(false);
            if let Some(press_position) = press.position.get() {
                let selection_input = MouseSelectionInput {
                    point: press_position.into(),
                    ..MouseSelectionInput::default()
                };
                let step = MouseSelectionStep::PreservedPressDragged;
                self.take_selection_step(vm, position.document, step, &selection_input);
            }
            // NB: Starting a selection fires selectstart, which may have disturbed the world.
            if !self.is_still_rendered(vm, position.document) {
                return Some(EventResult::Accepted);
            }
        }
        None
    }

    fn move_mouse_in_document(
        &self,
        vm: &Vm,
        context: &MouseContext<'_>,
        position: &Position<'_>,
        outcome: &mut PointerInputOutcome,
    ) -> EventResult {
        if let Some(result) = self.start_drag_past_threshold(vm, context, position) {
            return result;
        }
        let input = position.input;
        let document = position.document;
        let point = CssPixelPoint::from(input.position);

        // AD-HOC: A tick of the render clock's lane that took this move hovered an element there, which the screen shows:
        //         the move's events go to it, where a hit test of the host's layout, which has not moved with the lane's
        //         hover, could find another.
        let lane_hover_target = (context.input_event_id != 0 && self.press.target.get().is_none())
            .then(|| pointer_input::lane_hover_target(on_main_thread(vm), document.cell(), context.input_event_id))
            .flatten()
            // SAFETY: The lane hovers a live element of the document.
            .map(|node| unsafe { dom_node(node) });

        if !self.leave_content_not_under_mouse(vm, context, document, point, lane_hover_target, None) {
            return EventResult::Accepted;
        }

        let mut dispatched = None;
        if let Some(target) = HitTarget::find_or_hovered(vm, document, point, lane_hover_target, None) {
            if target.node.is_none() || target.slot.is_none() {
                context.request_cursor(StandardCursor::Arrow);
                return EventResult::Dropped;
            }

            // A move the lanes handed to a same-process iframe goes to it, whose lanes hovered what is under the pointer
            // there.
            if let Some((container, position)) = target.content(vm, document, point)
                && !self.next_mouse_event_is_captured(vm, context.page_id)
            {
                let result = Self::send_to_content(vm, context, container, position, input, outcome);
                self.enter_content(vm, context, Some(container));
                return result;
            }
            // NB: The nested navigable the pointer left heard of it before the hit test.
            self.container_under_mouse.set(vm, None);

            // NB: Search for the first parent of the hit target that's an element.
            //
            // https://www.w3.org/TR/uievents/#event-type-click
            // The click event type MUST be dispatched on the topmost event target indicated by the pointer.
            //
            // https://www.w3.org/TR/uievents/#topmost-event-target
            // The topmost event target MUST be the element highest in the rendering order which is capable of being an
            // event target.
            let event_target = target.for_event_dispatch(vm);
            if event_target.node.is_some() {
                self.update_cursor(vm, context, document, &target, &event_target);
                let coordinates = position.coordinates(vm, event_target.slot);
                dispatched = Some((event_target, coordinates));
            } else {
                context.request_cursor(StandardCursor::Arrow);
            }
        } else {
            // NOTE: In some implementation environments, such as a browser, mousemove events can continue to fire if the
            //       user began a drag operation (e.g., a mouse button is pressed) and the pointing device has left the
            //       boundary of the user agent.
            if self.press.target.get().is_some() {
                dispatched = position.document_element(vm);
            }
            context.request_cursor(StandardCursor::Arrow);
        }

        let page_cancelled_move = dispatched.is_some_and(|target| {
            self.dispatch_mouse_event(vm, context, PointerEventType::Move, target, input, 0)
                .result
                != PointerEventDispatchResult::RunDefaultActions
        });
        let result_of_move = |result| {
            if page_cancelled_move {
                EventResult::Cancelled
            } else {
                result
            }
        };

        // NB: Dispatching an event may have disturbed the world.
        if !self.is_active_document(document) {
            return result_of_move(EventResult::Accepted);
        }
        if !self.selection.is_going_on() {
            return result_of_move(EventResult::Handled);
        }
        if !self.is_still_rendered(vm, document) {
            return result_of_move(EventResult::Accepted);
        }

        // https://w3c.github.io/uievents/#event-type-mousemove
        // NB: The event has no default action, so a page that cancels it leaves a drag going.
        let point = if self.has_started_auto_scroll.get() {
            scrolls::move_auto_scroll_pointer(document.cell(), point)
        } else {
            point
        };
        self.extend_selection(vm, document, point);
        result_of_move(EventResult::Handled)
    }

    pub(super) fn extend_selection(&self, vm: &Vm, document: DomNode, point: CssPixelPoint) {
        let input = MouseSelectionInput {
            point,
            ..MouseSelectionInput::default()
        };
        self.take_selection_step(vm, document, MouseSelectionStep::Extend, &input);
    }

    fn handle_mouse_release(
        &self,
        vm: &Vm,
        context: &MouseContext<'_>,
        input: &MouseInput,
        outcome: &mut PointerInputOutcome,
    ) -> EventResult {
        let press = &self.press;
        let result = if !self.is_dragging_and_dropping() {
            self.release_mouse_in_document(vm, context, input, outcome)
        } else if press.is_drag_candidate.get() {
            let mut result = self.handle_drag_and_drop(vm, context, DragInputType::Drop, input, Vec::new());
            if result == EventResult::Dropped && self.is_dragging_and_dropping() {
                result = self.cancel_drag_and_drop(vm, context, input);
            }
            // NB: A release that arrives while an iteration of the operation is running ends it after that iteration,
            //     and the press goes on until then.
            if self.is_dragging_and_dropping() {
                return result;
            }
            context.request_cursor(StandardCursor::Arrow);
            result
        } else {
            EventResult::Dropped
        };

        // NB: A release while another button stays pressed leaves the press going, whose last release ends it. A
        //     selection ends with the release of the primary button that makes it.
        if input.buttons == 0 {
            self.clear_press(0);
        } else if input.button == PRIMARY_BUTTON {
            press.is_drag_candidate.set(false);
        }
        if input.buttons == 0 || input.button == PRIMARY_BUTTON {
            self.stop_selection();
        }
        result
    }

    fn release_mouse_in_document(
        &self,
        vm: &Vm,
        context: &MouseContext<'_>,
        input: &MouseInput,
        outcome: &mut PointerInputOutcome,
    ) -> EventResult {
        if !self.lose_released_pointer_capture(vm, input) {
            return EventResult::Accepted;
        }
        let Some(position) = self.position_in_document(vm, input) else {
            return EventResult::Dropped;
        };
        if let Some(result) = self.send_to_captured_child(vm, context, &position, outcome) {
            return result;
        }
        let cx = on_main_thread(vm);
        let document = position.document;
        let press = &self.press;
        let button = input.button;
        let hit = HitTarget::find(vm, document, input.position.into(), None);

        // NB: A nested navigable gets the release ahead of the check for a press below, as it can know of a press that this
        //     navigable never heard of: the press of a pointer that was locked in it, whose release comes once the lock
        //     ended. It drops a release without a press itself.
        if let Some((container, position)) = hit.and_then(|hit| hit.content(vm, document, input.position.into()))
            && !self.next_mouse_event_is_captured(vm, context.page_id)
        {
            // NB: The release of a press that began in this document goes to the page under the mouse, though that never
            //     heard of the press.
            let press_to_release = match press.click_count.get() {
                click_count if click_count > 0 => Some((button, click_count)),
                _ => press
                    .press_to_release
                    .get()
                    .filter(|&(pressed_button, _)| pressed_button == button)
                    .inspect(|_| press.press_to_release.set(None)),
            };
            if press_to_release.is_some()
                && let Some(child) = ContentPointers::of(container).local()
            {
                child.press.press_to_release.set(press_to_release);
            }
            return Self::send_to_content(vm, context, container, position, input, outcome);
        }

        let click_count = press.click_count.get();
        if click_count <= 0 {
            // NB: A release that the context menu left to the page, as automated input does, still ends the press of the
            //     pointer, though it clicks nothing. So does one whose press began in the page around this one.
            if let Some((pressed_button, pressed_click_count)) = press.press_to_release.get()
                && pressed_button == button
            {
                press.press_to_release.set(None);
                if let Some(hit) = hit {
                    let target = hit.for_event_dispatch(vm);
                    if target.node.is_some() && target.slot.is_some() {
                        let coordinates = position.coordinates(vm, target.slot);
                        let target = (target, coordinates);
                        self.dispatch_mouse_event(
                            vm,
                            context,
                            PointerEventType::Up,
                            target,
                            input,
                            pressed_click_count,
                        );
                        return EventResult::Handled;
                    }
                }
            }
            return EventResult::Dropped;
        }
        let event_type = PointerEventType::Up;
        let Some(hit) = hit else {
            // NB: Always fire a mouseup event if we've fired a mousedown event. Otherwise, web pages will not have a
            //     chance to end a drag that went outside the window.
            if press.target.get().is_some()
                && let Some(target) = position.document_element(vm)
            {
                self.dispatch_mouse_event(vm, context, event_type, target, input, click_count);
                return EventResult::Handled;
            }
            return EventResult::Dropped;
        };

        // NB: Search for the first parent of the hit target that's an element.
        //
        // https://www.w3.org/TR/uievents/#event-type-click
        // The click event type MUST be dispatched on the topmost event target indicated by the pointer.
        //
        // https://www.w3.org/TR/uievents/#topmost-event-target
        // The topmost event target MUST be the element highest in the rendering order which is capable of being an
        // event target.
        let target = hit.for_event_dispatch(vm);
        let (Some(node), Some(_)) = (target.node, target.slot) else {
            return EventResult::Dropped;
        };

        // NB: A release of a locked pointer stays one, also if a listener ends the lock, and so does the release of a press
        //     of one.
        let is_locked = self.pointer_lock_target(vm, context.page_id).is_some() || press.was_locked.get();
        let mut coordinates = position.coordinates(vm, target.slot);
        let dispatched = self.dispatch_mouse_event(vm, context, event_type, (target, coordinates), input, click_count);
        let result = if dispatched.result == PointerEventDispatchResult::CancelledByPage {
            EventResult::Cancelled
        } else {
            EventResult::Handled
        };

        // INTEROP: Other browsers defer changing a selection clicked for a possible drag until an uncancelled mouseup. Some
        //          clear non-editable selections then, and others collapse them to a caret.
        // NB: Only macOS keeps the selection that a press lands in.
        if press.preserved_selection.get() && dispatched.result == PointerEventDispatchResult::RunDefaultActions {
            press.preserved_selection.set(false);
            if press.position.get() == Some(input.position) && pointer_input::update_layout(cx, document.cell()) {
                let step = MouseSelectionStep::PreservedPressReleased;
                self.take_selection_step(vm, document, step, &input.selection_input());
            }
        }

        // INTEROP: Ctrl+click on macOS opens the context menu instead of clicking, even if the page shows its own menu.
        //          Other browsers fire no click event for it either.
        if button == PRIMARY_BUTTON && press.opened_context_menu.get() {
            return result;
        }

        // NB: If the middle button was used to scroll, suppress click and activation behavior.
        if button == MIDDLE_BUTTON && input.page_has_middle_button_scroll {
            return result;
        }
        let Some(click_target) = pointer_input::target_for_click_event(
            cx,
            press.target.get().as_ref().map(DomNode::cell),
            node.cell(),
            dispatched.pointer_capture_target.as_ref().map(DomNode::cell),
        ) else {
            return result;
        };
        // SAFETY: The target is one of the live nodes above, or an ancestor of them.
        let click_target = unsafe { dom_node(click_target) };
        // NB: Mouseup listeners may have invalidated layout. Click offsets are relative to the click target,
        //     which may differ from the mouseup target.
        pointer_input::update_layout(cx, document.cell());
        let click_box = HitTarget::of_node(vm, click_target);
        if click_box.slot.is_some() {
            coordinates = position.coordinates(vm, click_box.slot);
        }

        // NB: The link a click can activate is decided before its listeners run, as the click's path is.
        // SAFETY: The link is an ancestor of the live target.
        let link = pointer_input::link_reached_by_click(cx, click_target.cell()).map(|link| unsafe { dom_node(link) });

        // https://www.w3.org/TR/pointerevents3/#event-dispatch
        // Dispatch event to target following the [UIEVENTS] spec.
        let mut click = coordinates.input(input.screen_position, button, input.buttons, input.modifiers);
        click.detail = click_count;
        if !fire_click_events(vm, click_target, &click) || hit.resize_handle.is_some() || hit.is_scrollbar {
            return result;
        }

        if button == MIDDLE_BUTTON && !is_locked && input.page_enables_primary_paste {
            // NB: Event dispatches above may have run JS that invalidated layout.
            pointer_input::update_layout(cx, document.cell());
            let step = MouseSelectionStep::PasteForMiddleClick;
            if self
                .take_selection_step(vm, document, step, &input.selection_input())
                .answer
            {
                outcome.requests_primary_paste = true;
                return EventResult::Handled;
            }
        }

        // FIXME: Currently cannot spawn a new top-level browsing context for new tab operations, because the
        //        new top-level browsing context would be in another process. To fix this, there needs to be
        //        some way to be able to communicate with browsing contexts in remote WebContent processes, and
        //        then step 8 of this algorithm needs to be implemented in LocalNavigableRef::choose_a_navigable:
        //        https://html.spec.whatwg.org/multipage/document-sequences.html#the-rules-for-choosing-a-navigable
        if let Some(link) = link {
            outcome.activated_link = link.as_ptr();
        }
        result
    }

    pub(super) fn handle_mouse_leave(&self, vm: &Vm, context: &MouseContext<'_>) -> EventResult {
        if self.is_dragging_and_dropping() {
            return self.cancel_drag_as_mouse_is_gone(vm, context);
        }
        let Some(document) = self.fully_active_document() else {
            return EventResult::Dropped;
        };
        if !pointer_input::update_layout(on_main_thread(vm), document.cell()) {
            return EventResult::Dropped;
        }

        context.request_cursor(StandardCursor::Arrow);
        self.mouse_position.last.set(None);
        self.enter_content(vm, context, None);
        if self.press.target.get().is_none() {
            self.track_the_effective_position_of_the_legacy_mouse_pointer(vm, context, None, None);
        }
        // NB: Once the mouse has left a frame of another process, its embedder gets the release, and nothing tells of it
        //     here.
        self.mouse.end_list_box_press(vm, false);
        EventResult::Handled
    }

    /// https://w3c.github.io/pointerevents/#dfn-suppress-a-pointer-event-stream
    fn handle_mouse_cancel(&self, vm: &Vm, context: &MouseContext<'_>) -> EventResult {
        if self.is_dragging_and_dropping() {
            return self.cancel_drag_as_mouse_is_gone(vm, context);
        }
        // NB: The browser cancels the pointer that presses, so there is a stream to suppress only while a press lasts, which
        //     is released as this returns.
        let is_canceled = self.fully_active_document().is_some_and(|document| {
            pointer_input::update_layout(on_main_thread(vm), document.cell())
                && self
                    .press
                    .target
                    .get()
                    .is_some_and(|target| self.cancel_mouse(vm, context, target))
        });
        self.clear_press(0);
        self.stop_selection();
        if is_canceled {
            EventResult::Handled
        } else {
            EventResult::Dropped
        }
    }

    fn cancel_drag_as_mouse_is_gone(&self, vm: &Vm, context: &MouseContext<'_>) -> EventResult {
        if !self.press.is_drag_candidate.get() {
            return EventResult::Dropped;
        }
        let position = &self.mouse_position;
        self.cancel_drag_and_drop(
            vm,
            context,
            &MouseInput::at(
                position.last.get().unwrap_or_default(),
                position.screen.get(),
                PRIMARY_BUTTON,
                PRIMARY_BUTTON,
                0,
            ),
        )
    }

    /// The node at `position` in the visual viewport, in the content of a navigable of this process where that is there.
    pub(super) fn node_at(&self, vm: &Vm, position: CssPixelPoint) -> Option<DomNode> {
        let document = self.active_document.get()?;
        // NB: A hit test records the document again where its display list isn't current, and recording reads layout, so
        //     bring layout up to date first, as the mouse handlers do.
        if !pointer_input::update_layout(on_main_thread(vm), document.cell()) {
            return None;
        }
        let hit = HitTarget::at(vm, document, position);
        // Content that another process hosts isn't here, so its container stays the node.
        hit.content(vm, document, position)
            .and_then(|(container, position)| ContentPointers::of(container).local()?.node_at(vm, position))
            .or(hit.node)
    }

    /// The range of the words that a dictionary lookup finds at `position` in the visual viewport.
    pub(super) fn dictionary_lookup_range_at(&self, vm: &Vm, position: CssPixelPoint) -> Option<NonNull<c_void>> {
        let cx = on_main_thread(vm);
        let document = self.active_document.get()?;
        if !pointer_input::update_layout(cx, document.cell()) {
            return None;
        }
        let hit = HitTarget::at(vm, document, position);
        hit.slot?;
        if let Some((container, position)) = hit.content(vm, document, position) {
            return ContentPointers::of(container)
                .local()?
                .dictionary_lookup_range_at(vm, position);
        }
        if hit
            .node
            .is_some_and(|node| !pointer_input::has_words_to_look_up(cx, node.cell()))
        {
            return None;
        }
        let input = MouseSelectionInput {
            point: position,
            viewport_point: pointer_input::map_to_layout_viewport(cx, document.cell(), position),
            ..MouseSelectionInput::default()
        };
        self.take_selection_step(vm, document, MouseSelectionStep::DictionaryLookup, &input)
            .lookup_range
            .map(NonNull::cast)
    }
}

impl MouseInput {
    /// The mouse at a position that no input told of just now.
    pub(super) fn at(
        position: FfiCssPixelPoint,
        screen_position: FfiCssPixelPoint,
        button: u32,
        buttons: u32,
        modifiers: u32,
    ) -> Self {
        Self {
            position,
            screen_position,
            button,
            buttons,
            modifiers,
            click_count: 0,
            scrollbar_document: core::ptr::null_mut(),
            scrollbar_scroller: core::ptr::null_mut(),
            input_type: MouseInputType::Move,
            is_on_dragged_scrollbar: false,
            ends_middle_button_scroll: false,
            page_has_middle_button_scroll: false,
            page_enables_middle_button_scroll: false,
            page_enables_primary_paste: false,
            page_shows_caret_hit_test_overlay: false,
        }
    }

    /// The mouse where it rests, with what it holds.
    pub(super) fn hover(position: FfiCssPixelPoint, mouse: &super::press::MousePosition) -> Self {
        Self::at(
            position,
            mouse.screen.get(),
            NO_BUTTON,
            mouse.buttons.get(),
            mouse.modifiers.get(),
        )
    }
}
