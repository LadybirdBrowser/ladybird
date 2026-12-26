/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The choices that the presses of a pointer make in list boxes, the select elements that show their options in place.

use libjs_rust::api::Vm;
use libweb_rust::html::pointer_input;

use super::mouse_input::press_opens_context_menu;
use super::{PRIMARY_BUTTON, Pointer, dom_node};
use crate::bindings::dom_node::DomNode;
use crate::bindings::world::on_main_thread;

impl Pointer {
    /// Chooses the option of a list box that `pressed_node` is in, if it is in one, as a default action of the mousedown
    /// event of `button`.
    // INTEROP: HTML does not say which event picks an option. Other browsers choose it as the button goes down, and fire
    //          the input and change events once it is released, between the mouseup and the click event.
    pub(super) fn choose_pressed_list_box_option(&self, vm: &Vm, pressed_node: DomNode, button: u32) {
        let modifiers = self.modifiers.get();
        if button != PRIMARY_BUTTON || press_opens_context_menu(button, modifiers) {
            return;
        }
        let select = pointer_input::choose_pressed_list_box_option(on_main_thread(vm), pressed_node.cell(), modifiers);
        self.list_box_with_unreported_choice
            // SAFETY: The select element of a live option is live.
            .set(select.map(|select| unsafe { dom_node(select) }));
    }

    /// Ends the press of the primary button in a list box, if there is one, and fires the input and change events of the
    /// choice it made.
    // INTEROP: In other browsers, canceling the mouseup event leaves the option chosen but keeps the events from firing.
    pub(super) fn end_list_box_press(&self, vm: &Vm, mouseup_was_canceled: bool) {
        if let Some(select) = self.list_box_with_unreported_choice.take()
            && !mouseup_was_canceled
        {
            pointer_input::report_list_box_choice(on_main_thread(vm), select.cell());
        }
    }
}
