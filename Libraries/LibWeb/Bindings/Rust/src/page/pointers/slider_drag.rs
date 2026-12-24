/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The drags of the thumbs of range inputs, and of the sliders of media controls.

use core::ptr::NonNull;

use ak::Utf16String;
use libcompositing_rust::css_pixels::CssPixelPoint;
use libjs_rust::api::{Trace, Vm};
use libweb_rust::html::{media_controls, pointer_input};

use super::mouse_input::press_opens_context_menu;
use super::{PRIMARY_BUTTON, Pointer, Pointers, dom_node, is_connected};
use crate::bindings::dom_node::DomNode;
use crate::bindings::world::on_main_thread;
use crate::ui_events::platform_event::PointerType;

/// The drag of a slider by the pointer that presses it.
#[derive(Trace)]
pub(super) enum SliderDrag {
    /// Of the thumb of a range input.
    RangeInput {
        input: DomNode,
        #[gc(untraced)]
        value_before_edit: Utf16String,
    },
    /// Of the timeline or the volume in the controls of the media element `host`.
    MediaControls { host: DomNode, slider: DomNode },
}

/// Whether a press does nothing but to start a drag, or nothing at all.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum PressIsConsumed {
    No,
    Yes,
}

/// The mouse events that a drag goes on or ends with.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum SliderMouseEvent {
    Down,
    Move,
    /// The release of a button.
    Up(u32),
}

impl Pointers {
    /// Starts to drag the slider that `pressed_node` is in, if it is in one, with `pointer`.
    // NB: Pressing a slider with the primary button starts dragging it, unless the press opens the context menu.
    pub(super) fn start_slider_drag_for_press(
        &self,
        vm: &Vm,
        pointer: &Pointer,
        pressed_node: DomNode,
        viewport_position: CssPixelPoint,
        button: u32,
        modifiers: u32,
    ) -> PressIsConsumed {
        if button != PRIMARY_BUTTON || press_opens_context_menu(button, modifiers) {
            return PressIsConsumed::No;
        }
        pointer.end_media_controls_slider_drag(vm);
        pointer.slider_drag.replace(None);
        let cx = on_main_thread(vm);
        // NB: The controls have one slider dragged at a time. Another pointer that presses them meanwhile starts nothing.
        if let Some(host) = media_controls::media_element_of_controls(cx, pressed_node.cell()) {
            let mut is_dragged = false;
            self.for_each_pointer(|other| {
                is_dragged |= other
                    .media_controls_slider_drag()
                    .is_some_and(|(dragged_host, _)| NonNull::from(dragged_host.cell()) == host);
            });
            if is_dragged {
                return PressIsConsumed::Yes;
            }
        }
        let viewport_x = viewport_position.x.to_double();
        if let Some(dragged) = media_controls::start_slider_drag(cx, pressed_node.cell(), viewport_x) {
            // SAFETY: The media element and the slider in its controls are inclusive ancestors of the live pressed node.
            let (host, slider) = unsafe { (dom_node(dragged.host), dom_node(dragged.slider)) };
            pointer
                .slider_drag
                .replace(Some(SliderDrag::MediaControls { host, slider }));
            return PressIsConsumed::Yes;
        }
        let Some(input) = pointer_input::slider_dragged_by_press(cx, pressed_node.cell()) else {
            return PressIsConsumed::No;
        };
        // SAFETY: The input is an inclusive ancestor of the live pressed node.
        let input = unsafe { dom_node(input) };
        pointer.slider_drag.replace(Some(SliderDrag::RangeInput {
            input,
            value_before_edit: pointer_input::slider_value(cx, input.cell()),
        }));
        if pointer.pointer_type() == PointerType::Mouse && pointer.pending_capture_target.get().is_none() {
            pointer.pending_capture_target.set(Some(input));
        }
        pointer_input::drag_slider_to(cx, input.cell(), viewport_position);
        PressIsConsumed::No
    }
}

impl Pointer {
    /// The media element whose controls have a slider that the pointer drags, and that slider, if there is one.
    pub(super) fn media_controls_slider_drag(&self) -> Option<(DomNode, DomNode)> {
        match *self.slider_drag.borrow() {
            Some(SliderDrag::MediaControls { host, slider }) => Some((host, slider)),
            _ => None,
        }
    }

    /// The slider of media controls that the pointer drags, if any, which the events of the pointer go to until it is
    /// released.
    // INTEROP: Other browsers show the page no capture of the pointer by the sliders of media controls, so this is none
    //          that fires events or that the page can release.
    pub(super) fn dragged_media_controls_slider(&self, vm: &Vm) -> Option<DomNode> {
        self.media_controls_slider_drag()
            .map(|(_, slider)| slider)
            .filter(|&slider| is_connected(vm, slider))
    }

    /// Ends the drag of a slider of media controls, if there is one, where it is.
    pub(super) fn end_media_controls_slider_drag(&self, vm: &Vm) {
        if let Some((host, _)) = self.media_controls_slider_drag() {
            self.slider_drag.replace(None);
            media_controls::end_slider_drag(on_main_thread(vm), host.cell());
        }
    }

    fn continue_media_controls_slider_drag(
        &self,
        vm: &Vm,
        (host, slider): (DomNode, DomNode),
        event: SliderMouseEvent,
        viewport_position: CssPixelPoint,
    ) {
        // NB: The controls may be gone, or their media element may have left the document.
        if !is_connected(vm, slider) {
            self.end_media_controls_slider_drag(vm);
            return;
        }
        // NB: The release of another button leaves the drag to the primary one, whose release would click what is under the
        //     pointer otherwise.
        let is_release = event == SliderMouseEvent::Up(PRIMARY_BUTTON);
        if event == SliderMouseEvent::Move || is_release {
            let viewport_x = viewport_position.x.to_double();
            media_controls::continue_slider_drag(on_main_thread(vm), host.cell(), viewport_x);
        }
        if is_release {
            self.end_media_controls_slider_drag(vm);
        }
    }

    /// Goes on with the drag, if there is one, or ends it, as a mouse event at `viewport_position` was fired.
    pub(super) fn continue_slider_drag(&self, vm: &Vm, event: SliderMouseEvent, viewport_position: CssPixelPoint) {
        if let Some(drag) = self.media_controls_slider_drag() {
            self.continue_media_controls_slider_drag(vm, drag, event, viewport_position);
            return;
        }
        let Some(SliderDrag::RangeInput { input, .. }) = *self.slider_drag.borrow() else {
            return;
        };
        let cx = on_main_thread(vm);
        if !pointer_input::may_drag_slider(cx, input.cell()) {
            self.slider_drag.replace(None);
            return;
        }
        match event {
            SliderMouseEvent::Down => {}
            SliderMouseEvent::Move => {
                if let Some(value) = pointer_input::committed_slider_value(cx, input.cell())
                    && let Some(SliderDrag::RangeInput { value_before_edit, .. }) =
                        self.slider_drag.borrow_mut(vm).as_mut()
                {
                    *value_before_edit = value;
                }
                pointer_input::drag_slider_to(cx, input.cell(), viewport_position);
            }
            SliderMouseEvent::Up(button) => {
                if (self.pointer_type() == PointerType::Mouse || button == PRIMARY_BUTTON)
                    && let Some(SliderDrag::RangeInput { value_before_edit, .. }) = self.slider_drag.replace(None)
                {
                    pointer_input::end_slider_drag(cx, input.cell(), &value_before_edit);
                }
            }
        }
    }
}
