/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the page, which shows the pickers of input and select elements, asks of the elements and tells them.

use crate::css::css_pixels::CssPixels;
use crate::css::style::style_computer::DEFAULT_USER_FONT_SIZE;
use crate::dom::bindings::{OnMainThread, main_thread_and_node, may_run_script_and_node};
use crate::dom::element::as_element;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::html::{
    color_well, data_list_suggestions, date_time_fields, input_interaction, input_state, select_rendering,
};
use crate::page;

/// The value of the input element as a color, or opaque black where it does not parse as one, as Color::from_bgra()
/// takes it.
pub fn color(cx: impl OnMainThread, input: &NodeCell) -> u32 {
    let (_, input) = main_thread_and_node(cx, input);
    let [red, green, blue, alpha] = color_well::value_as_color(input);
    u32::from_be_bytes([alpha, red, green, blue])
}

/// The font size that a picker below the element shows its items in.
pub fn font_size(cx: impl OnMainThread, element: &NodeCell) -> CssPixels {
    let (main_thread, element) = main_thread_and_node(cx, element);
    as_element(&main_thread, element)
        .installed_style()
        .map_or(DEFAULT_USER_FONT_SIZE, |style| style.computed_values().font().font_size)
}

/// The keyword of the type attribute state of the input element.
pub fn type_keyword(cx: impl OnMainThread, input: &NodeCell) -> ak::Utf16FlyString {
    input_state::type_keyword(main_thread_and_node(cx, input).1)
}

/// The user picked the color, a simple color, and closed the picker if `closed` says so. Runs script.
pub fn did_pick_color(cx: impl OnMainThread, input: &NodeCell, color: ak::Utf16String, closed: bool) {
    let (mut main_thread, input) = may_run_script_and_node(cx, input);
    input_interaction::did_pick_color(&mut main_thread, input, color, closed);
}

/// The user dismissed the color picker, which was opened when the input element had the value. Runs script.
pub fn did_dismiss_color_picker(cx: impl OnMainThread, input: &NodeCell, value_before: ak::Utf16String) {
    let (mut main_thread, input) = may_run_script_and_node(cx, input);
    input_interaction::did_dismiss_color_picker(&mut main_thread, input, value_before);
}

/// The user closed the date picker, having picked the value, if any. Runs script.
pub fn date_picker_closed(cx: impl OnMainThread, input: &NodeCell, value: Option<ak::Utf16String>) {
    let (mut main_thread, input) = may_run_script_and_node(cx, input);
    date_time_fields::date_picker_closed(&mut main_thread, input, value);
}

/// The picker of the input element closed without an answer.
pub fn picker_withdrawn(cx: impl OnMainThread, input: &NodeCell) {
    input_state::set_is_open(main_thread_and_node(cx, input).1, false);
}

/// Closes the color or date picker of `input`, which is being removed, without an answer. A file picker stays open,
/// since many pages remove a file input as soon as its picker opens, and still expect the files.
pub(crate) fn close_picker_of_removed_input(input: NodeRef) {
    if input_state::is_open(input) {
        (page::hooks().close_input_picker)(input.cell(), false);
    }
}

/// Closes the color, date, or file picker of `input`, whose type changes, without an answer.
pub(crate) fn close_picker_of_previous_type(input: NodeRef) {
    if input_state::is_open(input) {
        (page::hooks().close_input_picker)(input.cell(), true);
    }
}

/// The user closed the drop-down box of the select or input element, having chosen the item with the ID, if any. Runs
/// script.
pub fn select_dropdown_closed(cx: impl OnMainThread, element: &NodeCell, chosen_id: Option<u32>) {
    let (mut main_thread, element) = may_run_script_and_node(cx, element);
    if element.class_id() == NodeClassId::HTMLInputElement {
        data_list_suggestions::data_list_suggestions_closed(&mut main_thread, element, chosen_id);
    } else {
        select_rendering::did_select_item(&mut main_thread, element, chosen_id);
    }
}
