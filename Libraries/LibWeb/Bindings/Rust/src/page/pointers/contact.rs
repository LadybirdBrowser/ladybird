/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The input of the touches and the pens, with the pointer events, the touch events and the mouse events it fires.
//! https://w3c.github.io/pointerevents/#firing-events-using-the-pointerevent-interface

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::fly_string_raw;
use libcompositing_rust::css_pixels::{CssPixelPoint, FfiCssPixelPoint};
use libcompositing_rust::node_slot_id::NodeSlotId;
use libjs_rust::api::{EmbedderCell, Gc, MarkedVec, Vm};
use libweb_rust::dom::cssom_view::{ContentNavigablePointer, PositionInEventTarget, with_mouse_event_geometry};
use libweb_rust::html::key_input::EventResult;
use libweb_rust::html::pointer_input;

use super::context_menu::ContextMenu;
use super::legacy_mouse::{movement_to, shadow_including_inclusive_ancestors};
use super::slider_drag::{PressIsConsumed, SliderMouseEvent};
use super::{
    FiredPointerEvent, MouseEventCoordinates, NO_BUTTON, POINTER_CLASS, PRIMARY_BUTTON, Pointer, PointerEventPosition,
    Pointers, PointersRef, add, dispatch, dispatch_to_window, dom_node, is_connected, pointers_of_page,
};
use crate::bindings::dom_node::DomNode;
use crate::bindings::world::on_main_thread;
use crate::dom::document::CppDocument;
use crate::dom::event::AnyEvent;
use crate::ui_events::boundary_events::{BoundaryCrossing, BoundaryEventTypes, move_mouse_boundary};
use crate::ui_events::platform_event::{
    ContactEventSource, PlatformPointerInput, PointerProperties, PointerType, create_platform_mouse_event,
    create_platform_pointer_event, create_platform_touch, fire_touch_event,
};

/// Laid out as Web::MouseEvent::Type.
#[repr(u8)]
#[allow(dead_code, reason = "C++ passes the variants")]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum PointerInputType {
    Down,
    Up,
    Move,
    Leave,
    Cancel,
    Wheel,
}

/// The input of a touch or a pen. Laid out as PointerInput in Page/Pointers.h.
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct PointerInput<'a> {
    properties: &'a PointerProperties,
    /// Where the pointer is in the visual viewport of the document that the input is for.
    position: FfiCssPixelPoint,
    screen_position: FfiCssPixelPoint,
    /// A UIEvents::MouseButton.
    button: u32,
    /// UIEvents::MouseButton flags.
    buttons: u32,
    /// UIEvents::KeyModifier flags.
    modifiers: u32,
    input_type: PointerInputType,
}

/// What input leaves its caller to do. Laid out as PointerInputOutcome in Page/Pointers.h.
#[repr(C)]
pub(crate) struct PointerInputOutcome {
    /// The navigable container whose content navigable, which is in another process, the input is for, or null.
    remote_container: *mut c_void,
    /// Where the pointer is in the viewport of that navigable.
    position_in_remote_container: FfiCssPixelPoint,
    /// The link that a click activates, or null.
    pub(super) activated_link: *mut c_void,
    pub(super) context_menu: ContextMenu,
    /// The document in which a press started a middle button scroll, or null.
    pub(super) middle_button_scroll_document: *mut c_void,
    /// Whether a click pastes the primary selection.
    pub(super) requests_primary_paste: bool,
}

/// The content navigable of a navigable container. Laid out as ContentPointers in Page/Pointers.h.
#[repr(C)]
pub(super) struct ContentPointers {
    /// The cell of the pointers of the navigable, or null if this process does not host it.
    pointers: *mut c_void,
    /// Whether a scroll of the user's is in flight in the navigable, if this process hosts it.
    pub(super) has_user_scroll_in_flight: bool,
    is_in_another_process: bool,
}

unsafe extern "C" {
    /// The content navigable of `node`, if it is a navigable container that has one.
    fn web_page_content_pointers(node: *mut c_void, content: &mut ContentPointers);
}

impl ContentPointers {
    pub(super) fn of(container: DomNode) -> Self {
        let mut content = Self {
            pointers: core::ptr::null_mut(),
            has_user_scroll_in_flight: false,
            is_in_another_process: false,
        };
        // SAFETY: The node is live.
        unsafe { web_page_content_pointers(container.as_ptr(), &mut content) };
        content
    }

    pub(super) fn local(&self) -> Option<PointersRef> {
        // SAFETY: LibWeb answers the live cell of the pointers of the navigable.
        NonNull::new(self.pointers).map(|pointers| unsafe { Gc::from_non_null(pointers.cast()) })
    }

    /// Handles input for the navigable of `container`, whose content is not in this process where `outcome` is none.
    fn handle(
        &self,
        vm: &Vm,
        container: DomNode,
        input: &PointerInput<'_>,
        outcome: Option<&mut PointerInputOutcome>,
    ) -> EventResult {
        if let Some(pointers) = self.local() {
            return pointers.handle_pointer_input(vm, input, outcome);
        }
        self.leave_to_another_process(vm, container, input.position, outcome)
    }

    pub(super) fn is_in_another_process(&self) -> bool {
        self.is_in_another_process
    }

    /// Has the caller of the input forward it to the process that hosts the content of `container`, if one does.
    pub(super) fn leave_to_another_process(
        &self,
        vm: &Vm,
        container: DomNode,
        position: FfiCssPixelPoint,
        outcome: Option<&mut PointerInputOutcome>,
    ) -> EventResult {
        match outcome {
            Some(outcome) if self.is_in_another_process => {
                pointer_input::report_viewport_ahead_of_input(on_main_thread(vm), container.cell());
                outcome.remote_container = container.as_ptr();
                outcome.position_in_remote_container = position;
                EventResult::Handled
            }
            _ => EventResult::Dropped,
        }
    }
}

/// What a hit test found under a pointer.
#[derive(Clone, Copy, Default)]
pub(super) struct HitTarget {
    pub(super) node: Option<DomNode>,
    pub(super) slot: Option<NodeSlotId>,
    /// The box whose resize handle was hit, if one was.
    pub(super) resize_handle: Option<NodeSlotId>,
    pub(super) is_scrollbar: bool,
    pub(super) is_text_fragment: bool,
}

impl HitTarget {
    /// What a hit test finds at `position`, if it hits anything, with the animations that the compositor runs as they were at
    /// the time, if one is given.
    pub(super) fn find(
        vm: &Vm,
        document: DomNode,
        position: CssPixelPoint,
        visual_animation_sample_time_ns: Option<i64>,
    ) -> Option<Self> {
        let cx = on_main_thread(vm);
        let hit = pointer_input::hit_test(cx, document.cell(), position, visual_animation_sample_time_ns)?;
        Some(Self {
            // SAFETY: The hit test answers a live node.
            node: hit.node.map(|node| unsafe { dom_node(node) }),
            slot: hit.slot,
            resize_handle: hit.resize_handle,
            is_scrollbar: hit.is_scrollbar,
            is_text_fragment: hit.is_text_fragment,
        })
    }

    pub(super) fn at(vm: &Vm, document: DomNode, position: CssPixelPoint) -> Self {
        Self::find(vm, document, position, None).unwrap_or_default()
    }

    /// The box of the element `node`, as if it was hit.
    pub(super) fn of_node(vm: &Vm, node: DomNode) -> Self {
        Self {
            node: Some(node),
            slot: pointer_input::box_of_element(on_main_thread(vm), node.cell()),
            ..Self::default()
        }
    }

    /// The target that events are dispatched to, with the box that their coordinates are relative to.
    pub(super) fn for_event_dispatch(self, vm: &Vm) -> Self {
        let (Some(node), Some(slot)) = (self.node, self.slot) else {
            return self;
        };
        match pointer_input::event_dispatch_target_of_hit(on_main_thread(vm), node.cell(), slot) {
            Some((node, slot)) => Self {
                // SAFETY: The target of a live node is live.
                node: Some(unsafe { dom_node(node) }),
                slot: Some(slot),
                ..self
            },
            None => Self { node: None, ..self },
        }
    }

    /// The navigable container whose content was hit, with the position in the viewport of the content.
    pub(super) fn content(
        self,
        vm: &Vm,
        document: DomNode,
        position: CssPixelPoint,
    ) -> Option<(DomNode, CssPixelPoint)> {
        self.content_with_pointer(vm, document, position, ContentNavigablePointer::Hits)
    }

    /// The navigable container, with the position in the viewport of its content, which already has the pointer.
    pub(super) fn content_holding_pointer(
        self,
        vm: &Vm,
        document: DomNode,
        position: CssPixelPoint,
    ) -> Option<(DomNode, CssPixelPoint)> {
        self.content_with_pointer(vm, document, position, ContentNavigablePointer::IsHeld)
    }

    fn content_with_pointer(
        self,
        vm: &Vm,
        document: DomNode,
        position: CssPixelPoint,
        pointer: ContentNavigablePointer,
    ) -> Option<(DomNode, CssPixelPoint)> {
        let position = pointer_input::position_in_content_navigable(
            on_main_thread(vm),
            document.cell(),
            self.slot?,
            position,
            pointer,
        )?;
        Some((self.node?, position))
    }
}

pub(super) fn coordinates_at(
    vm: &Vm,
    document: DomNode,
    position: CssPixelPoint,
    viewport_position: CssPixelPoint,
    slot: Option<NodeSlotId>,
) -> MouseEventCoordinates {
    with_mouse_event_geometry(on_main_thread(vm), document.cell(), |geometry| {
        let page = add(viewport_position, geometry.scroll_offset);
        let position_in_target = slot.map_or(
            PositionInEventTarget {
                offset: CssPixelPoint::default(),
                layer: page,
            },
            |slot| geometry.position_in_box(slot, viewport_position),
        );
        MouseEventCoordinates {
            page: page.into(),
            visual_viewport: position.into(),
            viewport: viewport_position.into(),
            offset: position_in_target.offset.into(),
            layer: position_in_target.layer.into(),
        }
    })
}

impl Pointer {
    /// A pointer event of the touch or the pen at `target`, whose type is the interned string with the raw word
    /// `event_type`.
    #[allow(clippy::too_many_arguments, reason = "the attributes of the event")]
    pub(super) fn create_event(
        &self,
        vm: &Vm,
        document: DomNode,
        target: DomNode,
        event_type: usize,
        coordinates: MouseEventCoordinates,
        screen_position: FfiCssPixelPoint,
        button: u32,
    ) -> AnyEvent {
        let input = coordinates.input(screen_position, button, self.buttons.get(), self.modifiers.get());
        self.create_event_of_input(vm, document, target, event_type, coordinates, &input)
    }

    fn create_event_of_input(
        &self,
        vm: &Vm,
        document: DomNode,
        target: DomNode,
        event_type: usize,
        coordinates: MouseEventCoordinates,
        input: &PlatformPointerInput,
    ) -> AnyEvent {
        let properties = self.properties.get();
        let is_primary = self.is_primary.get();
        let source = ContactEventSource {
            properties: &properties,
            is_primary,
        };
        let event = create_platform_pointer_event(vm, document, event_type, input, Some(source));
        self.last_event.set(Some(FiredPointerEvent {
            position: PointerEventPosition {
                coordinates,
                screen: input.screen,
            },
            properties,
            is_primary,
        }));
        self.last_event_target.set(Some(target));
        event
    }

    /// Moves the pointer to `target`, with the pointer events of that.
    ///
    /// https://w3c.github.io/pointerevents/#the-pointerover-event
    /// https://w3c.github.io/pointerevents/#the-pointerout-event
    fn update_hover(
        &self,
        vm: &Vm,
        document: DomNode,
        target: Option<DomNode>,
        coordinates: MouseEventCoordinates,
        screen_position: FfiCssPixelPoint,
    ) {
        let old_target = self.hovered_node.get();
        // NB: A removed hovered node leaves the pointer over its nearest connected ancestor, which gets no out event, and
        //     whose ancestors get no enter events, see did_remove_nodes_from().
        let removed_old_target_ancestor = self.removed_hovered_node_ancestor.get();
        if old_target == target && removed_old_target_ancestor.is_none() {
            return;
        }
        // NB: The target of a hit test from before the listeners of the pointer event removed it is gone.
        if target.is_some_and(|target| !is_connected(vm, target)) {
            return;
        }
        self.hovered_node.set(target);
        self.removed_hovered_node_ancestor.set(None);
        if target.is_some() {
            pointer_input::note_pointer_boundary_target(on_main_thread(vm), document.cell());
        }

        let viewport_position = CssPixelPoint::from(coordinates.viewport);
        let page = coordinates_at(
            vm,
            document,
            coordinates.visual_viewport.into(),
            viewport_position,
            None,
        )
        .page;
        let crossing = BoundaryCrossing {
            old_target,
            target,
            removed_old_target_ancestor,
        };
        crossing.dispatch_events(
            vm,
            document,
            Some(viewport_position),
            BoundaryEventTypes::Pointer,
            |event| {
                let is_first_or_last_event_of_touch = self.pointer_type() == PointerType::Touch
                    && (self.last_position.get().is_none() || self.buttons.get() == 0);
                let coordinates = event
                    .position_in_target
                    .map_or(coordinates, |position| MouseEventCoordinates {
                        page,
                        offset: position.offset.into(),
                        layer: position.layer.into(),
                        ..coordinates
                    });
                let button = if is_first_or_last_event_of_touch {
                    PRIMARY_BUTTON
                } else {
                    NO_BUTTON
                };
                let pointer_event = self.create_event(
                    vm,
                    document,
                    event.target,
                    event.event_type,
                    coordinates,
                    screen_position,
                    button,
                );
                pointer_event.core().set_bubbles(event.is_over_or_out);
                pointer_event.core().set_cancelable(event.is_over_or_out);
                pointer_event.core().set_composed(event.is_over_or_out);
                pointer_event
            },
        );
    }
}

/// The mouse events that a touch or a pen makes for pages that listen for no pointer events.
/// https://w3c.github.io/pointerevents/#compatibility-mapping-with-mouse-events
struct CompatibilityMouseEvents<'a> {
    pointers: &'a Pointers,
    pointer: &'a Pointer,
    document: DomNode,
    target: Option<DomNode>,
    /// Relative to the target.
    coordinates: MouseEventCoordinates,
    position: CssPixelPoint,
    viewport_position: CssPixelPoint,
    screen_position: FfiCssPixelPoint,
    button: u32,
}

impl CompatibilityMouseEvents<'_> {
    fn input(&self, button: u32, buttons: u32) -> PlatformPointerInput {
        let modifiers = self.pointer.modifiers.get();
        self.coordinates.input(self.screen_position, button, buttons, modifiers)
    }

    /// Fires a mouse event, whose type is the interned string with the raw word `event_type`, and answers whether it was
    /// not canceled.
    fn fire(&mut self, vm: &Vm, event_type: usize, slider_event: SliderMouseEvent, buttons: u32, detail: i32) -> bool {
        // NB: A removed target leaves the mouse event to its nearest connected ancestor, as it does for the mouse, which the
        //     mouse moves over first. The listeners of those boundary events may remove the ancestor as well, so this goes
        //     up until it settles, a few times at most.
        const MAX_REMOVED_MOUSE_TARGET_FALLBACKS: usize = 4;
        let legacy_mouse = &self.pointers.legacy_mouse;
        for _ in 0..MAX_REMOVED_MOUSE_TARGET_FALLBACKS {
            if self.target.is_none_or(|target| is_connected(vm, target)) {
                break;
            }
            // NB: The legacy mouse pointer may have been over the removed target, or the pointer's own boundary events may
            //     have moved it to the ancestor already.
            let Some(ancestor) = legacy_mouse
                .removed_effective_position_ancestor
                .get()
                .or_else(|| self.pointer.removed_hovered_node_ancestor.get())
            else {
                break;
            };
            // NB: The rest of the sequence goes there as well.
            self.target = Some(ancestor);
            // NB: The offsets of a mouse event are relative to its target.
            pointer_input::update_layout(on_main_thread(vm), self.document.cell());
            self.coordinates = MouseEventCoordinates {
                visual_viewport: self.position.into(),
                viewport: self.viewport_position.into(),
                ..self.coordinates
            }
            .relative_to(vm, self.document, ancestor);
            if legacy_mouse.effective_position.get() == self.target {
                continue;
            }
            let input = self.input(NO_BUTTON, buttons);
            self.pointers
                .move_effective_legacy_mouse_pointer_position(vm, self.document, self.target, &input);
            if !self.pointers.is_active_document(self.document) {
                return false;
            }
        }
        let Some(target) = self.target else {
            return false;
        };
        let input = PlatformPointerInput {
            detail,
            ..self.input(self.button, buttons)
        };
        let kept_presses = &self.pointer.kept_presses;
        let event_target = match slider_event {
            SliderMouseEvent::Down => {
                kept_presses.note_mouse_down(vm, self.button, target);
                target
            }
            SliderMouseEvent::Move => target,
            SliderMouseEvent::Up(button) => kept_presses.target_of_mouse_up(vm, button, target),
        };
        let is_allowed = dispatch(
            event_target,
            &create_platform_mouse_event(vm, self.document, event_type, &input),
        );
        if self.pointers.is_active_document(self.document) {
            self.pointer
                .continue_slider_drag(vm, slider_event, self.coordinates.viewport.into());
            if slider_event == SliderMouseEvent::Up(PRIMARY_BUTTON) {
                self.pointer.end_list_box_press(vm, !is_allowed);
            }
        }
        is_allowed
    }

    /// Runs the default actions of a press.
    fn press(&self, vm: &Vm, button: u32) {
        let Some(target) = self.target else {
            return;
        };
        let press_is_consumed = self.pointers.start_slider_drag_for_press(
            vm,
            self.pointer,
            target,
            self.coordinates.viewport.into(),
            button,
            self.pointer.modifiers.get(),
        );
        if press_is_consumed == PressIsConsumed::No && self.pointers.is_active_document(self.document) {
            pointer_input::focus_for_press(on_main_thread(vm), self.document.cell(), self.position);
            // NB: The focusing steps run script, which may have disturbed the world.
            if self.pointers.is_active_document(self.document) {
                self.pointer.choose_pressed_list_box_option(vm, target, button);
            }
        }
    }
}

impl Pointers {
    /// Whether a touch or a pen other than that with the id is active in the page of `document` and is one that
    /// `is_contact` accepts.
    fn page_has_another_active_contact(
        vm: &Vm,
        document: DomNode,
        pointer_id: i32,
        mut is_contact: impl FnMut(&Pointer) -> bool,
    ) -> bool {
        pointers_of_page(vm, document).values().iter().any(|pointers| {
            pointers
                .contacts
                .borrow()
                .iter()
                .any(|(&id, pointer)| id != pointer_id && pointer.is_active.get() && is_contact(pointer))
        })
    }

    /// Fires a touch event of the touch at `target`, and answers whether it was not canceled.
    /// https://w3c.github.io/touch-events/#touchevent-interface
    #[allow(clippy::too_many_arguments, reason = "the attributes of the event")]
    fn dispatch_touch_event(
        &self,
        vm: &Vm,
        document: DomNode,
        pointer: &Pointer,
        target: DomNode,
        event_type: usize,
        coordinates: &MouseEventCoordinates,
        screen_position: FfiCssPixelPoint,
    ) -> bool {
        let input = coordinates.input(
            screen_position,
            NO_BUTTON,
            pointer.buttons.get(),
            pointer.modifiers.get(),
        );
        let previous = *pointer.touch.borrow();
        let changed_touch = create_platform_touch(vm, target, event_type, &input, &pointer.properties.get(), previous);
        pointer.touch.replace(Some(changed_touch));
        let touches = MarkedVec::new(vm);
        for contact in self.contacts.borrow().values() {
            if let Some(touch) = *contact.touch.borrow()
                && contact.buttons.get() != 0
            {
                touches.push(touch);
            }
        }
        fire_touch_event(vm, document, target, event_type, &input, &touches, changed_touch)
    }

    /// Handles the input of a touch or a pen, and answers what the UI process is to do with it. The content of a navigable
    /// that this process does not host takes no input where `outcome` is none.
    pub(super) fn handle_pointer_input(
        &self,
        vm: &Vm,
        input: &PointerInput<'_>,
        mut outcome: Option<&mut PointerInputOutcome>,
    ) -> EventResult {
        let cx = on_main_thread(vm);
        let pointer_id = input.properties.pointer_id;
        if self.is_dragging_and_dropping() {
            return EventResult::Dropped;
        }
        let Some(document) = self.fully_active_document() else {
            return EventResult::Dropped;
        };

        // NB: Event listeners can replace the document and forget the contacts while this input is being dispatched.
        let pointer = match self.contact(pointer_id) {
            Some(pointer) => pointer,
            None => {
                let starts_contact = input.input_type == PointerInputType::Down
                    || (input.properties.pointer_type == PointerType::Pen
                        && input.input_type == PointerInputType::Move);
                if !starts_contact {
                    return EventResult::Handled;
                }
                let pointer: Gc<EmbedderCell<Pointer>> =
                    POINTER_CLASS.allocate(vm, |_| Pointer::new(*input.properties));
                self.contacts.borrow_mut(vm).insert(pointer_id, pointer);
                pointer
            }
        };
        let pointer = &*pointer;
        // NB: Retain the touch's original target before listeners can forget the contacts.
        let original_touch = *pointer.touch.borrow();
        // SAFETY: The target of a platform touch is a live node.
        let mut original_touch_target =
            original_touch.and_then(|touch| unsafe { DomNode::from_ptr(touch.target_cell().as_ptr()) });
        if !pointer.is_active.get() {
            pointer.is_primary.set(!Self::page_has_another_active_contact(
                vm,
                document,
                pointer_id,
                |other| other.pointer_type() == input.properties.pointer_type,
            ));
        }
        let previous_buttons = pointer.buttons.get();
        let previous_position = pointer.last_position.get();
        let is_canceled = input.input_type == PointerInputType::Cancel;
        if !is_canceled {
            pointer.properties.set(*input.properties);
        }
        pointer.modifiers.set(input.modifiers);
        pointer.buttons.set(match input.input_type {
            PointerInputType::Cancel => 0,
            PointerInputType::Leave => previous_buttons,
            _ => input.buttons,
        });
        pointer.is_active.set(true);
        let is_release = input.input_type == PointerInputType::Up && pointer.buttons.get() == 0;
        if is_release {
            let mut properties = pointer.properties.get();
            properties.pressure = 0.0;
            pointer.properties.set(properties);
        }
        let ends_contact = is_canceled || is_release;
        // The contact is in a nested document, or in none that it can reach.
        let leave_to_another_document = || {
            pointer.is_active.set(false);
            if ends_contact {
                pointer.end_media_controls_slider_drag(vm);
                self.contacts.borrow_mut(vm).remove(&pointer_id);
                pointer.end_list_box_press(vm, false);
            }
        };

        let is_touch = pointer.pointer_type() == PointerType::Touch;
        if is_touch && previous_buttons == 0 && pointer.buttons.get() == 0 {
            return EventResult::Handled;
        }

        if !pointer_input::update_layout(cx, document.cell()) && !(is_touch && is_canceled) {
            return EventResult::Dropped;
        }
        let position = CssPixelPoint::from(input.position);
        let mut viewport_position = pointer_input::map_to_layout_viewport(cx, document.cell(), position);
        let mut hit = HitTarget::at(vm, document, position);

        // FIXME: Route capture acquired in another navigable outside this local descendant chain, including capture
        //        held in another WebContent process, to its owning EventHandler.
        if let Some(container) = pointer.nested_target.get() {
            let content = ContentPointers::of(container);
            if let Some(child) = content.local()
                && (is_touch || child.has_pointer_capture_in_subtree(pointer_id))
            {
                let container_box = HitTarget::of_node(vm, container);
                if container_box.slot.is_some() {
                    if let Some((_, position)) = container_box.content_holding_pointer(vm, document, position) {
                        let input = PointerInput {
                            position: position.into(),
                            ..*input
                        };
                        let result = content.handle(vm, container, &input, outcome);
                        leave_to_another_document();
                        return result;
                    }
                } else if is_touch {
                    // NB: An unrendered frame can no longer map input into its document. Cancel its existing contact
                    //     at the last delivered position, then suppress the parent proxy until the physical release.
                    pointer.nested_target.set(None);
                    let cleanup = PointerInput {
                        position: FfiCssPixelPoint::default(),
                        input_type: PointerInputType::Cancel,
                        ..*input
                    };
                    content.handle(vm, container, &cleanup, None);
                    leave_to_another_document();
                    return EventResult::Handled;
                }
            }
        }
        // NB: A touch forwarded to a child belongs to that document until it ends. If that document is no longer
        //     reachable, do not start a continuation in this document.
        if is_touch && original_touch_target.is_none() && previous_buttons != 0 {
            leave_to_another_document();
            return EventResult::Handled;
        }
        let hit_content = |hit: HitTarget| {
            if pointer.pending_capture_target.get().is_some() || pointer.dragged_media_controls_slider(vm).is_some() {
                return None;
            }
            hit.content(vm, document, position)
        };
        let nested_target = hit_content(hit).map(|(container, _)| container);
        if let Some(previous_nested_target) = pointer.nested_target.get()
            && Some(previous_nested_target) != nested_target
        {
            pointer.nested_target.set(None);
            let container_box = HitTarget::of_node(vm, previous_nested_target);
            if container_box.slot.is_some() {
                if let Some((container, position)) = container_box.content_holding_pointer(vm, document, position) {
                    let content = ContentPointers::of(container);
                    if let Some(child_pointer) = content.local().and_then(|child| child.contact(pointer_id)) {
                        let cleanup = PointerInput {
                            position: position.into(),
                            // NB: The parent has already updated its buttons for this event, but the child may still hold
                            //     a press.
                            input_type: if child_pointer.buttons.get() != 0 {
                                PointerInputType::Cancel
                            } else {
                                PointerInputType::Leave
                            },
                            ..*input
                        };
                        content.handle(vm, container, &cleanup, None);
                    }
                }
                if !self.is_active_document(document) {
                    return EventResult::Handled;
                }
                if !pointer_input::update_layout(cx, document.cell()) {
                    return EventResult::Dropped;
                }
                viewport_position = pointer_input::map_to_layout_viewport(cx, document.cell(), position);
                hit = HitTarget::at(vm, document, position);
            }
        }
        if (!is_touch || (input.input_type == PointerInputType::Down && previous_buttons == 0))
            && let Some((container, position)) = hit_content(hit)
        {
            let input = PointerInput {
                position: position.into(),
                ..*input
            };
            let result = ContentPointers::of(container).handle(vm, container, &input, outcome);
            pointer.nested_target.set(Some(container));
            leave_to_another_document();
            return result;
        }
        let hit = hit.for_event_dispatch(vm);
        let mut coordinates = coordinates_at(vm, document, position, viewport_position, hit.slot);
        let mut screen_position = input.screen_position;
        if is_canceled && let Some(previous_position) = previous_position {
            coordinates = previous_position.coordinates;
            screen_position = previous_position.screen;
        }

        self.process_pending_pointer_capture(vm, pointer);
        if !self.is_active_document(document) {
            return EventResult::Handled;
        }
        pointer_input::update_layout(cx, document.cell());
        let capture_target = pointer
            .capture_target
            .get()
            .or_else(|| pointer.dragged_media_controls_slider(vm));
        let mut target = capture_target.or(if is_canceled {
            // NB: Once the hovered node is removed, the pointer is over its nearest connected ancestor.
            pointer
                .hovered_node
                .get()
                .or_else(|| pointer.removed_hovered_node_ancestor.get())
        } else {
            hit.node
        });
        if input.input_type == PointerInputType::Leave && capture_target.is_none() {
            target = None;
        }
        if let Some(target) = target.filter(|_| !is_canceled) {
            coordinates = coordinates.relative_to(vm, document, target);
        }
        original_touch_target = original_touch_target.or(target);
        if pointer.is_event_stream_suppressed.get() {
            target = None;
        }
        if is_touch
            && target.is_none()
            && pointer.touch.borrow().is_some()
            && !pointer.is_event_stream_suppressed.get()
            && let Some(last_event) = pointer.last_event.get()
        {
            // https://www.w3.org/TR/pointerevents3/#suppressing-a-pointer-event-stream
            // NB: Touch events keep their starting document, but uncaptured PointerEvents cannot continue outside it.
            //     End that stream before its exit events, while retaining the independent Touch contact until release.
            let cancel_target = pointer
                .last_event_target
                .get()
                .filter(|&target| is_connected(vm, target))
                .unwrap_or(document);
            pointer.is_event_stream_suppressed.set(true);
            pointer.suppress_mouse_events_and_click();
            let last_position = last_event.position;
            let source = ContactEventSource {
                properties: &last_event.properties,
                is_primary: last_event.is_primary,
            };
            let event = create_platform_pointer_event(
                vm,
                document,
                fly_string_raw!("pointercancel"),
                &last_position
                    .coordinates
                    .input(last_position.screen, NO_BUTTON, 0, pointer.modifiers.get()),
                Some(source),
            );
            event.core().set_cancelable(false);
            if !pointer.kept_presses.keep_pointer_cancel() {
                dispatch(pointer.kept_presses.target_of_pointer_up(vm, cancel_target), &event);
            }
            // SAFETY: The node is a live document.
            let is_fully_active = unsafe { CppDocument::from_raw(document.as_ptr()) }.is_fully_active();
            if !self.is_active_document(document) || !is_fully_active {
                return EventResult::Handled;
            }
            pointer.update_hover(vm, document, None, coordinates, screen_position);
            if !self.is_active_document(document) {
                return EventResult::Handled;
            }
            self.release_pointer_capture_implicitly(vm, pointer);
        } else {
            pointer.update_hover(vm, document, target, coordinates, screen_position);
        }
        if !self.is_active_document(document) {
            return EventResult::Handled;
        }

        let Some(target) = target.filter(|_| input.input_type != PointerInputType::Leave) else {
            if target.is_none() && pointer.is_primary.get() && pointer.pointer_type() == PointerType::Pen {
                let hover_input = coordinates.input(
                    screen_position,
                    NO_BUTTON,
                    pointer.buttons.get(),
                    pointer.modifiers.get(),
                );
                self.legacy_mouse.pointer_type.set(PointerType::Pen);
                self.move_effective_legacy_mouse_pointer_position(vm, document, None, &hover_input);
                if !self.is_active_document(document) {
                    return EventResult::Handled;
                }
            }
            if let Some(touch_target) = original_touch_target
                && is_touch
                && input.input_type != PointerInputType::Leave
            {
                let event_type = if is_canceled {
                    fly_string_raw!("touchcancel")
                } else if is_release {
                    fly_string_raw!("touchend")
                } else {
                    fly_string_raw!("touchmove")
                };
                if !self.dispatch_touch_event(
                    vm,
                    document,
                    pointer,
                    touch_target,
                    event_type,
                    &coordinates,
                    screen_position,
                ) {
                    pointer.suppress_mouse_events_and_click();
                }
                if !self.is_active_document(document) {
                    return EventResult::Handled;
                }
            }
            if ends_contact {
                pointer.end_media_controls_slider_drag(vm);
                self.release_pointer_capture_implicitly(vm, pointer);
                pointer.is_active.set(false);
                self.contacts.borrow_mut(vm).remove(&pointer_id);
                pointer.end_list_box_press(vm, false);
            } else if target.is_none() {
                pointer.is_active.set(pointer.buttons.get() != 0);
            }
            return EventResult::Handled;
        };

        // https://w3c.github.io/pointerevents/#the-pointerdown-event
        // The user agent MUST fire a pointer event named pointerdown when a pointer enters the active buttons state.
        let is_press = input.input_type == PointerInputType::Down && previous_buttons == 0;
        let event_type = if is_canceled {
            fly_string_raw!("pointercancel")
        } else if is_press {
            fly_string_raw!("pointerdown")
        } else if is_release {
            fly_string_raw!("pointerup")
        } else {
            fly_string_raw!("pointermove")
        };
        let previous_screen_position = pointer.previous_screen_position.replace(Some(screen_position));
        let movement = if is_canceled || is_press || is_release {
            FfiCssPixelPoint::default()
        } else {
            movement_to(screen_position, previous_screen_position)
        };
        pointer.last_position.set(Some(PointerEventPosition {
            coordinates,
            screen: screen_position,
        }));
        if is_press {
            pointer.down_target.set(Some(target));
            if is_touch {
                if pointer_input::is_element(cx, target.cell()) {
                    pointer.pending_capture_target.set(Some(target));
                }
                // NB: A gesture of several touches suppresses the mouse events and the click of each of them.
                Self::suppress_mouse_events_of_other_touches(vm, document, pointer_id, pointer);
            }
        }
        if pointer.is_primary.get() && !is_canceled && !is_touch {
            let hover_input = coordinates.input(
                screen_position,
                NO_BUTTON,
                pointer.buttons.get(),
                pointer.modifiers.get(),
            );
            self.legacy_mouse.pointer_type.set(pointer.pointer_type());
            // NB: A listener of the boundary events may have removed the target, which leaves the pointer over the ancestor
            //     it was removed from, see did_remove_nodes_from().
            let mouse_target = pointer
                .removed_hovered_node_ancestor
                .get()
                .filter(|_| !is_connected(vm, target))
                .unwrap_or(target);
            self.move_effective_legacy_mouse_pointer_position(vm, document, Some(mouse_target), &hover_input);
            if !self.is_active_document(document) {
                return EventResult::Handled;
            }
        }
        let event_button = if input.input_type == PointerInputType::Move {
            NO_BUTTON
        } else {
            input.button
        };
        let event = pointer.create_event_of_input(
            vm,
            document,
            target,
            event_type,
            coordinates,
            &PlatformPointerInput {
                movement,
                ..coordinates.input(
                    screen_position,
                    event_button,
                    pointer.buttons.get(),
                    pointer.modifiers.get(),
                )
            },
        );
        if is_canceled {
            event.core().set_cancelable(false);
        }
        let kept_presses = &pointer.kept_presses;
        let event_target = if is_press {
            kept_presses.note_pointer_down(vm, target);
            Some(target)
        } else if is_canceled && kept_presses.keep_pointer_cancel() {
            None
        } else if ends_contact {
            Some(kept_presses.target_of_pointer_up(vm, target))
        } else {
            Some(target)
        };
        let is_event_canceled = event_target.is_some_and(|target| !dispatch(target, &event));
        if is_press && is_event_canceled {
            pointer.prevents_mouse_events.set(true);
        }
        if !self.is_active_document(document) {
            return EventResult::Handled;
        }

        if ends_contact {
            // https://w3c.github.io/pointerevents/#implicit-release-of-pointer-capture
            self.release_pointer_capture_implicitly(vm, pointer);
            if !self.is_active_document(document) {
                return EventResult::Handled;
            }
            pointer_input::update_layout(cx, document.cell());
            let hover_target = hit.node.filter(|_| !is_touch && !is_canceled);
            pointer.update_hover(vm, document, hover_target, coordinates, screen_position);
            if !self.is_active_document(document) {
                return EventResult::Handled;
            }
        }

        // https://w3c.github.io/pointerevents/#mapping-for-devices-that-support-hover
        // pointercancel, then fire a mouseup event at the window.
        if is_canceled
            && pointer.is_primary.get()
            && pointer.pointer_type() == PointerType::Pen
            && !pointer.prevents_mouse_events.get()
        {
            let input = PlatformPointerInput {
                detail: 1,
                ..coordinates.input(screen_position, PRIMARY_BUTTON, 0, pointer.modifiers.get())
            };
            let mouse_event = create_platform_mouse_event(vm, document, fly_string_raw!("mouseup"), &input);
            let is_allowed =
                kept_presses.keep_mouse_up_of_cancel(previous_buttons) || dispatch_to_window(document, &mouse_event);
            if !self.is_active_document(document) {
                return EventResult::Handled;
            }
            let slider_event = SliderMouseEvent::Up(PRIMARY_BUTTON);
            pointer.continue_slider_drag(vm, slider_event, coordinates.viewport.into());
            pointer.end_list_box_press(vm, !is_allowed);
            if !self.is_active_document(document) {
                return EventResult::Handled;
            }
        }

        if is_touch {
            let touch_event_type = if is_canceled {
                fly_string_raw!("touchcancel")
            } else if is_press {
                fly_string_raw!("touchstart")
            } else if is_release {
                fly_string_raw!("touchend")
            } else {
                fly_string_raw!("touchmove")
            };
            let is_allowed = self.dispatch_touch_event(
                vm,
                document,
                pointer,
                original_touch_target.unwrap_or(target),
                touch_event_type,
                &coordinates,
                screen_position,
            );
            if !is_allowed && !is_canceled {
                pointer.suppress_mouse_events_and_click();
            }
            if !self.is_active_document(document) {
                return EventResult::Handled;
            }
        }

        if pointer.is_primary.get() && !is_canceled {
            let mut mouse = CompatibilityMouseEvents {
                pointers: self,
                pointer,
                document,
                target: Some(target),
                coordinates,
                position,
                viewport_position,
                screen_position,
                button: input.button,
            };
            if !self.fire_compatibility_mouse_events(vm, &mut mouse, input, is_release) {
                return EventResult::Handled;
            }
            if is_release && input.button == PRIMARY_BUTTON && !pointer.suppresses_click.get() {
                let link = self.fire_click_event(vm, &mouse, target, capture_target);
                if let (Some(link), Some(outcome)) = (link, outcome.as_mut()) {
                    outcome.activated_link = link.as_ptr();
                }
            }
        }
        if !self.is_active_document(document) {
            return EventResult::Handled;
        }
        if ends_contact {
            pointer.end_media_controls_slider_drag(vm);
            pointer.down_target.set(None);
            kept_presses.reset();
            pointer.prevents_mouse_events.set(false);
            if is_touch || is_canceled {
                pointer.is_active.set(false);
                self.contacts.borrow_mut(vm).remove(&pointer_id);
            }
        }
        EventResult::Handled
    }

    fn suppress_mouse_events_of_other_touches(vm: &Vm, document: DomNode, pointer_id: i32, pointer: &Pointer) {
        Self::page_has_another_active_contact(vm, document, pointer_id, |other| {
            if other.buttons.get() != 0 && other.pointer_type() == PointerType::Touch {
                pointer.suppress_mouse_events_and_click();
                other.suppress_mouse_events_and_click();
            }
            false
        });
    }

    /// Fires the mouse events of the input, and answers whether the document is still active.
    /// https://w3c.github.io/pointerevents/#compatibility-mapping-with-mouse-events
    fn fire_compatibility_mouse_events(
        &self,
        vm: &Vm,
        mouse: &mut CompatibilityMouseEvents<'_>,
        input: &PointerInput<'_>,
        is_release: bool,
    ) -> bool {
        let (pointer, document) = (mouse.pointer, mouse.document);
        if pointer.pointer_type() != PointerType::Touch {
            if pointer.prevents_mouse_events.get() {
                return true;
            }
            let buttons = pointer.buttons.get();
            match input.input_type {
                PointerInputType::Down => {
                    let event_type = fly_string_raw!("mousedown");
                    let is_allowed = mouse.fire(vm, event_type, SliderMouseEvent::Down, buttons, 1);
                    if is_allowed && self.is_active_document(document) {
                        mouse.press(vm, input.button);
                    }
                }
                PointerInputType::Up => {
                    let slider_event = SliderMouseEvent::Up(input.button);
                    mouse.fire(vm, fly_string_raw!("mouseup"), slider_event, buttons, 1);
                }
                _ => {
                    mouse.fire(vm, fly_string_raw!("mousemove"), SliderMouseEvent::Move, buttons, 0);
                }
            }
            return self.is_active_document(document);
        }

        // https://w3c.github.io/touch-events/#mouse-events
        // INTEROP: Defer a touch's compatibility mouse events until touchend, as other browsers do, so that canceling
        //          touchstart, touchmove or touchend can suppress the whole fallback sequence.
        if !is_release || pointer.suppresses_click.get() {
            return true;
        }
        // INTEROP: Touch compatibility mouse events use the element at the contact position, independent of pointer
        //          capture. The PointerEvent click still follows the captured pointerup target.
        pointer_input::update_layout(on_main_thread(vm), document.cell());
        let hit = HitTarget::at(vm, document, mouse.position);
        mouse.target = hit.node;
        if hit.slot.is_some() {
            let hit = hit.for_event_dispatch(vm);
            mouse.target = hit.node;
            if hit.node.is_some() {
                mouse.coordinates = coordinates_at(vm, document, mouse.position, mouse.viewport_position, hit.slot);
            }
        }
        if mouse.target.is_none() {
            return true;
        }
        self.legacy_mouse.pointer_type.set(PointerType::Touch);
        let hover_input = mouse.input(NO_BUTTON, 0);
        self.move_effective_legacy_mouse_pointer_position(vm, document, mouse.target, &hover_input);
        if !self.is_active_document(document) {
            return false;
        }
        if pointer.prevents_mouse_events.get() {
            return true;
        }
        mouse.fire(vm, fly_string_raw!("mousemove"), SliderMouseEvent::Move, 0, 0);
        if !self.is_active_document(document) {
            return false;
        }
        let event_type = fly_string_raw!("mousedown");
        let is_allowed = mouse.fire(vm, event_type, SliderMouseEvent::Down, PRIMARY_BUTTON, 1);
        if is_allowed && self.is_active_document(document) {
            mouse.press(vm, PRIMARY_BUTTON);
        }
        if !self.is_active_document(document) {
            return false;
        }
        let slider_event = SliderMouseEvent::Up(input.button);
        mouse.fire(vm, fly_string_raw!("mouseup"), slider_event, 0, 1);
        self.is_active_document(document)
    }

    /// Fires the click event that a release at `target` makes, and answers the link that it activates, if any.
    fn fire_click_event(
        &self,
        vm: &Vm,
        mouse: &CompatibilityMouseEvents<'_>,
        target: DomNode,
        capture_target: Option<DomNode>,
    ) -> Option<DomNode> {
        let cx = on_main_thread(vm);
        let (pointer, document) = (mouse.pointer, mouse.document);
        let is_touch = pointer.pointer_type() == PointerType::Touch;
        let down_target = pointer.down_target.get();
        let click_target = pointer_input::target_for_click_event(
            cx,
            down_target.as_ref().map(DomNode::cell),
            target.cell(),
            capture_target.as_ref().map(DomNode::cell),
        )?;
        // SAFETY: The target of the click is live.
        let click_target = unsafe { dom_node(click_target) };
        pointer_input::update_layout(cx, document.cell());
        let coordinates = pointer
            .last_position
            .get()
            .map_or(mouse.coordinates, |last_position| last_position.coordinates)
            .relative_to(vm, document, click_target);
        let touch_hover_ancestors = shadow_including_inclusive_ancestors(vm, mouse.target.filter(|_| is_touch));
        // NB: The link a click can activate is decided before its listeners run, as the click's path is.
        // SAFETY: The link of a live node is live.
        let link = pointer_input::link_reached_by_click(cx, click_target.cell()).map(|link| unsafe { dom_node(link) });
        let input = PlatformPointerInput {
            detail: 1,
            ..coordinates.input(
                mouse.screen_position,
                PRIMARY_BUTTON,
                pointer.buttons.get(),
                pointer.modifiers.get(),
            )
        };
        let event_type = fly_string_raw!("click");
        let click = pointer.create_event_of_input(vm, document, click_target, event_type, coordinates, &input);
        let is_allowed = dispatch(click_target, &click);
        if !self.is_active_document(document) {
            return None;
        }
        if is_touch && mouse.target.is_some_and(|target| !is_connected(vm, target)) {
            let ancestor = touch_hover_ancestors
                .values()
                .iter()
                .copied()
                .find(|&ancestor| is_connected(vm, ancestor));
            if let Some(ancestor) = ancestor {
                let crossing = BoundaryCrossing {
                    old_target: Some(ancestor),
                    target: Some(ancestor),
                    removed_old_target_ancestor: None,
                };
                move_mouse_boundary(vm, document, &crossing, None, BoundaryEventTypes::Mouse);
                self.legacy_mouse.effective_position.set(Some(ancestor));
                self.legacy_mouse.removed_effective_position_ancestor.set(None);
            }
        }
        link.filter(|_| is_allowed)
    }

    /// Whether the pointer with the id is captured in the active document or in one nested in it that the pointer is in.
    fn has_pointer_capture_in_subtree(&self, pointer_id: i32) -> bool {
        let Some(pointer) = self.contact(pointer_id) else {
            return false;
        };
        pointer.is_captured()
            || pointer
                .nested_target
                .get()
                .and_then(|container| ContentPointers::of(container).local())
                .is_some_and(|child| child.has_pointer_capture_in_subtree(pointer_id))
    }
}
