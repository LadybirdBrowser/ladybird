/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The drags of the thumbs of range inputs.

use ak::Utf16String;
use libcompositing_rust::css_pixels::CssPixelPoint;
use libjs_rust::api::{Trace, Vm};
use libweb_rust::html::pointer_input;

use super::{PRIMARY_BUTTON, Pointer, SECONDARY_BUTTON, dom_node};
use crate::bindings::dom_node::DomNode;
use crate::bindings::world::on_main_thread;
use crate::ui_events::platform_event::{KEY_MODIFIER_CTRL, PointerType};

/// The drag of the thumb of a range input by the pointer that presses it.
#[derive(Trace)]
pub(super) struct SliderDrag {
    input: DomNode,
    #[gc(untraced)]
    value_before_edit: Utf16String,
}

/// The mouse events that a drag goes on or ends with.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum SliderMouseEvent {
    Down,
    Move,
    /// The release of a button.
    Up(u32),
}

fn press_opens_context_menu(button: u32, modifiers: u32) -> bool {
    button == SECONDARY_BUTTON
        || (cfg!(target_os = "macos") && button == PRIMARY_BUTTON && modifiers & KEY_MODIFIER_CTRL != 0)
}

impl Pointer {
    /// Starts to drag the thumb of the range input that `pressed_node` is in, if it is in one.
    // NB: Pressing a range input with the primary button starts dragging its thumb, unless the press opens the context
    //     menu.
    pub(super) fn start_slider_drag_for_press(
        &self,
        vm: &Vm,
        pressed_node: DomNode,
        viewport_position: CssPixelPoint,
        button: u32,
        modifiers: u32,
    ) {
        if button != PRIMARY_BUTTON || press_opens_context_menu(button, modifiers) {
            return;
        }
        self.slider_drag.replace(None);
        let cx = on_main_thread(vm);
        let Some(input) = pointer_input::slider_dragged_by_press(cx, pressed_node.cell()) else {
            return;
        };
        // SAFETY: The input is an inclusive ancestor of the live pressed node.
        let input = unsafe { dom_node(input) };
        self.slider_drag.replace(Some(SliderDrag {
            input,
            value_before_edit: pointer_input::slider_value(cx, input.cell()),
        }));
        if self.pointer_type() == PointerType::Mouse && self.pending_capture_target.get().is_none() {
            self.pending_capture_target.set(Some(input));
        }
        pointer_input::drag_slider_to(cx, input.cell(), viewport_position);
    }

    /// Goes on with the drag, if there is one, or ends it, as a mouse event at `viewport_position` was fired.
    pub(super) fn continue_slider_drag(&self, vm: &Vm, event: SliderMouseEvent, viewport_position: CssPixelPoint) {
        let Some(input) = self.slider_drag.borrow().as_ref().map(|drag| drag.input) else {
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
                    && let Some(drag) = self.slider_drag.borrow_mut(vm).as_mut()
                {
                    drag.value_before_edit = value;
                }
                pointer_input::drag_slider_to(cx, input.cell(), viewport_position);
            }
            SliderMouseEvent::Up(button) => {
                if (self.pointer_type() == PointerType::Mouse || button == PRIMARY_BUTTON)
                    && let Some(drag) = self.slider_drag.replace(None)
                {
                    pointer_input::end_slider_drag(cx, input.cell(), &drag.value_before_edit);
                }
            }
        }
    }
}
