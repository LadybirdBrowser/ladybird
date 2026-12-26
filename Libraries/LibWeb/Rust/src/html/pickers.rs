/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the page, which shows the pickers of input and select elements, asks of the elements and tells them.

use crate::dom::bindings::{OnMainThread, main_thread_and_node};
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::html::{
    color_well, data_list_suggestions, date_time_fields, input_interaction, input_state, select_rendering,
};

/// The value of the input element as a color, or opaque black where it does not parse as one, as Color::from_bgra()
/// takes it.
pub fn color(cx: impl OnMainThread, input: &NodeCell) -> u32 {
    let (_, input) = main_thread_and_node(cx, input);
    let [red, green, blue, alpha] = color_well::value_as_color(input);
    u32::from_be_bytes([alpha, red, green, blue])
}

/// The keyword of the type attribute state of the input element.
pub fn type_keyword(cx: impl OnMainThread, input: &NodeCell) -> ak::Utf16FlyString {
    input_state::type_keyword(main_thread_and_node(cx, input).1)
}

/// The user picked the color, a simple color, and closed the picker if `closed` says so. Runs script.
pub fn did_pick_color(cx: impl OnMainThread, input: &NodeCell, color: ak::Utf16String, closed: bool) {
    let (mut main_thread, input) = main_thread_and_node(cx, input);
    input_interaction::did_pick_color(&mut main_thread, input, color, closed);
}

/// The user dismissed the color picker, which was opened when the input element had the value. Runs script.
pub fn did_dismiss_color_picker(cx: impl OnMainThread, input: &NodeCell, value_before: ak::Utf16String) {
    let (mut main_thread, input) = main_thread_and_node(cx, input);
    input_interaction::did_dismiss_color_picker(&mut main_thread, input, value_before);
}

/// The user closed the date picker, having picked the value, if any. Runs script.
pub fn date_picker_closed(cx: impl OnMainThread, input: &NodeCell, value: Option<ak::Utf16String>) {
    let (mut main_thread, input) = main_thread_and_node(cx, input);
    date_time_fields::date_picker_closed(&mut main_thread, input, value);
}

/// The picker of the input element closed without an answer, along with the document that opened it.
pub fn picker_withdrawn(cx: impl OnMainThread, input: &NodeCell) {
    input_state::set_is_open(main_thread_and_node(cx, input).1, false);
}

/// The user closed the drop-down box of the select or input element, having chosen the item with the ID, if any. Runs
/// script.
pub fn select_dropdown_closed(cx: impl OnMainThread, element: &NodeCell, chosen_id: Option<u32>) {
    let (mut main_thread, element) = main_thread_and_node(cx, element);
    if element.class_id() == NodeClassId::HTMLInputElement {
        data_list_suggestions::data_list_suggestions_closed(&mut main_thread, element, chosen_id);
    } else {
        select_rendering::did_select_item(&mut main_thread, element, chosen_id);
    }
}
