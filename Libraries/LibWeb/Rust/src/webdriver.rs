/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the commands of WebDriver ask of elements, https://w3c.github.io/webdriver/#elements

use core::ptr::NonNull;

use libcompositing_rust::css_pixels::CssPixelPoint;

use crate::css::css_enums::{pointer_events, visibility};
use crate::dom::bindings::{OnMainThread, main_thread_and_node, node};
use crate::dom::cssom_view::{forced_read, host_of, layout_node};
use crate::dom::editability;
use crate::dom::element_core::{
    INPUT_TYPE_STATE_BUTTON, INPUT_TYPE_STATE_CHECKBOX, INPUT_TYPE_STATE_COLOR, INPUT_TYPE_STATE_FILE_UPLOAD,
    INPUT_TYPE_STATE_HIDDEN, INPUT_TYPE_STATE_IMAGE_BUTTON, INPUT_TYPE_STATE_RADIO_BUTTON, INPUT_TYPE_STATE_RANGE,
    INPUT_TYPE_STATE_RESET_BUTTON, INPUT_TYPE_STATE_SUBMIT_BUTTON,
};
use crate::dom::element_steps;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::html::text_control::{self, SELECTION_DIRECTION_NONE, SelectionSource};
use crate::html::{
    focus, form_controls, html_input_element, input_state, option, pointer_input, radio_button_group, select_rendering,
};
use crate::painting::paint_read::{GeometryRead as _, PaintRead as _};

fn is_input_in_state(element: NodeRef, states: &[u8]) -> bool {
    element.class_id() == NodeClassId::HTMLInputElement && states.contains(&input_state::type_state(element))
}

// NB: Not in the generic function that asks, which would have libweb_bindings_rust read the table by its C name.
fn selection_applies_to_input(input: NodeRef) -> bool {
    input_state::facts(input_state::type_state(input)) & input_state::INPUT_FACT_SELECTION_APPLIES != 0
}

/// Whether the element is an input element in the File Upload state.
pub fn is_file_input(cx: impl OnMainThread, element: &NodeCell) -> bool {
    is_input_in_state(node(cx, element), &[INPUT_TYPE_STATE_FILE_UPLOAD])
}

/// Step 4 of https://w3c.github.io/webdriver/#dfn-is-element-selected
pub fn is_element_selected(cx: impl OnMainThread, element: &NodeCell) -> bool {
    // 4. Let selected be the value corresponding to the first matching statement:
    let element = node(cx, element);

    // element is an input element with a type attribute in the Checkbox- or Radio Button state
    if is_input_in_state(element, &[INPUT_TYPE_STATE_CHECKBOX, INPUT_TYPE_STATE_RADIO_BUTTON]) {
        // -> The result of element’s checkedness.
        return radio_button_group::is_checked(element);
    }
    // element is an option element
    if element.class_id() == NodeClassId::HTMLOptionElement {
        // -> The result of element’s selectedness.
        return option::selectedness(element);
    }
    // Otherwise
    //   -> False.
    false
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#concept-fe-disabled
pub fn is_disabled_form_control(cx: impl OnMainThread, element: &NodeCell) -> bool {
    let (main_thread, element) = main_thread_and_node(cx, element);
    element.class_id().is_a(NodeClassId::HTMLElement) && form_controls::is_disabled_form_control(&main_thread, element)
}

/// https://w3c.github.io/webdriver/#dfn-pointer-interactable, given the in-view center point of the element
pub fn is_element_pointer_interactable(
    cx: impl OnMainThread,
    document: &NodeCell,
    element: &NodeCell,
    center_point: CssPixelPoint,
) -> bool {
    // A pointer-interactable element is defined to be the first element, defined by the paint order found at the center
    // point of its rectangle that is inside the viewport, excluding the size of any rendered scrollbars.
    pointer_input::hit_test(cx, document, center_point, None)
        .is_some_and(|hit| hit.node == Some(NonNull::from(element)))
}

/// https://w3c.github.io/webdriver/#dfn-keyboard-interactable
pub fn is_element_keyboard_interactable(cx: impl OnMainThread, element: &NodeCell) -> bool {
    // A keyboard-interactable element is any element that has a focusable area, is a body element, or is the document
    // element.
    let (mut main_thread, element) = main_thread_and_node(cx, element);
    focus::is_focusable(&mut main_thread, element)
        || element.class_id() == NodeClassId::HTMLBodyElement
        || element.parent().is_some_and(NodeRef::is_document)
}

/// https://w3c.github.io/webdriver/#dfn-mutable-element
pub fn is_element_mutable(cx: impl OnMainThread, element: &NodeCell) -> bool {
    // Denotes elements that are editing hosts or content editable.
    let (main_thread, element) = main_thread_and_node(cx, element);
    editability::is_editable_or_editing_host(&main_thread, element)
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#concept-fe-mutable
pub fn is_input_mutable(cx: impl OnMainThread, input: &NodeCell) -> bool {
    let (main_thread, input) = main_thread_and_node(cx, input);
    html_input_element::is_mutable(&main_thread, input)
}

/// https://w3c.github.io/webdriver/#dfn-mutable-form-control-element
pub fn is_element_mutable_form_control(cx: impl OnMainThread, element: &NodeCell) -> bool {
    let (main_thread, element) = main_thread_and_node(cx, element);
    match element.class_id() {
        // Denotes input elements that are mutable (e.g. that are not read only or disabled) and whose type attribute is
        // in one of the following states:
        // Text and Search, URL, Telephone, Email, Password, Date, Month, Week, Time, Local Date and Time, Number,
        // Range, Color, File Upload
        // NB: Those are all states but the ones below.
        NodeClassId::HTMLInputElement => {
            html_input_element::is_mutable(&main_thread, element)
                && !form_controls::is_disabled_form_control(&main_thread, element)
                && !is_input_in_state(
                    element,
                    &[
                        INPUT_TYPE_STATE_HIDDEN,
                        INPUT_TYPE_STATE_CHECKBOX,
                        INPUT_TYPE_STATE_RADIO_BUTTON,
                        INPUT_TYPE_STATE_SUBMIT_BUTTON,
                        INPUT_TYPE_STATE_IMAGE_BUTTON,
                        INPUT_TYPE_STATE_RESET_BUTTON,
                        INPUT_TYPE_STATE_BUTTON,
                    ],
                )
        }
        // And the textarea element.
        NodeClassId::HTMLTextAreaElement => !form_controls::is_disabled_form_control(&main_thread, element),
        _ => false,
    }
}

/// https://w3c.github.io/webdriver/#dfn-non-typeable-form-control
pub fn is_element_non_typeable_form_control(cx: impl OnMainThread, element: &NodeCell) -> bool {
    // A non-typeable form control is an input element whose type attribute state causes the primary input mechanism not
    // to be through means of a keyboard, whether virtual or physical.
    let states = [
        INPUT_TYPE_STATE_HIDDEN,
        INPUT_TYPE_STATE_RANGE,
        INPUT_TYPE_STATE_COLOR,
        INPUT_TYPE_STATE_CHECKBOX,
        INPUT_TYPE_STATE_RADIO_BUTTON,
        INPUT_TYPE_STATE_FILE_UPLOAD,
        INPUT_TYPE_STATE_SUBMIT_BUTTON,
        INPUT_TYPE_STATE_IMAGE_BUTTON,
        INPUT_TYPE_STATE_RESET_BUTTON,
        INPUT_TYPE_STATE_BUTTON,
    ];
    is_input_in_state(node(cx, element), &states)
}

/// Whether the element has a box that is laid out, that shows, and that a pointer can hit.
pub fn is_visible_for_hit_testing(cx: impl OnMainThread, element: &NodeCell) -> bool {
    let (main_thread, element) = main_thread_and_node(cx, element);
    let Some(host) = host_of(&main_thread, element) else {
        return false;
    };
    let Some(slot) = layout_node(&main_thread, host, element) else {
        return false;
    };
    !focus::is_inert(element)
        && host.read_rows(forced_read(), false, |rows| {
            rows.paintable_row_is_populated(slot)
                && rows.node_style_if_live(slot).is_some_and(|style| {
                    style.visibility() == visibility::VISIBLE
                        && style.effects().opacity != 0.0
                        && style.pointer_events() != pointer_events::NONE
                })
        })
}

/// https://w3c.github.io/webdriver/#dfn-container
pub fn container_for_element(cx: impl OnMainThread, element: &NodeCell) -> Option<NodeRef> {
    let (_, element) = main_thread_and_node(cx, element);
    // NB: The context of an option or an optgroup is valid as a descendant of its select or datalist element only, so
    //     the elements that come before it without holding it are no containers of it.
    let first_element_reached_by_traversing_the_tree_in_reverse_order =
        |class| element.ancestors().find(|node| node.class_id() == class);

    // An element’s container is:
    // -> option element in a valid element context
    // -> optgroup element in a valid element context
    if matches!(
        element.class_id(),
        NodeClassId::HTMLOptionElement | NodeClassId::HTMLOptGroupElement
    ) {
        // The element’s element context, which is determined by:
        // 1. Let datalist parent be the first datalist element reached by traversing the tree in reverse order from
        //    element, or undefined if the root of the tree is reached.
        let datalist_parent =
            first_element_reached_by_traversing_the_tree_in_reverse_order(NodeClassId::HTMLDataListElement);

        // 2. Let select parent be the first select element reached by traversing the tree in reverse order from
        //    element, or undefined if the root of the tree is reached.
        // 3. If datalist parent is undefined, the element context is select parent. Otherwise, the element context is
        //    datalist parent.
        return datalist_parent
            .or_else(|| first_element_reached_by_traversing_the_tree_in_reverse_order(NodeClassId::HTMLSelectElement));
    }
    // -> option element in an invalid element context
    //    The element does not have a container.
    // -> Otherwise
    //    The container is the element itself.
    Some(element)
}

/// https://html.spec.whatwg.org/multipage/interaction.html#focusing-steps
pub fn run_the_focusing_steps(cx: impl OnMainThread, element: &NodeCell) {
    let (mut main_thread, element) = main_thread_and_node(cx, element);
    focus::run_focusing_steps_for(&mut main_thread, element);
}

/// https://html.spec.whatwg.org/multipage/interaction.html#unfocusing-steps
pub fn run_the_unfocusing_steps(cx: impl OnMainThread, element: &NodeCell) {
    let (mut main_thread, element) = main_thread_and_node(cx, element);
    focus::run_unfocusing_steps(&mut main_thread, element);
}

/// Toggles the selectedness of the option element if its container has the multiple attribute, and selects it otherwise,
/// and answers its previous selectedness. https://w3c.github.io/webdriver/#dfn-element-click
pub fn select_option(cx: impl OnMainThread, option: &NodeCell, container_has_multiple: bool) -> bool {
    let (mut main_thread, option) = main_thread_and_node(cx, option);

    // 2. Let previous selectedness be equal to element selectedness.
    let previous_selectedness = option::selectedness(option);

    // 3. If element’s container has the multiple attribute, toggle the element’s selectedness state by setting it to the
    //    opposite value of its current selectedness.
    //    Otherwise, set the element’s selectedness state to true.
    let selectedness = !container_has_multiple || !previous_selectedness;
    option::set_selected(&mut main_thread, option, selectedness);

    // NB: Picking an option closes the drop-down box that a click on the select opened before.
    if let Some(select) = option::nearest_ancestor_select(option) {
        select_rendering::close_the_picker(&mut main_thread, select);
    }

    previous_selectedness
}

/// https://html.spec.whatwg.org/multipage/semantics-other.html#concept-element-disabled
pub fn is_actually_disabled(cx: impl OnMainThread, element: &NodeCell) -> bool {
    let (main_thread, element) = main_thread_and_node(cx, element);
    form_controls::is_actually_disabled(&main_thread, element)
}

/// https://w3c.github.io/webdriver/#dfn-clear-a-resettable-element
pub fn clear_a_resettable_element(cx: impl OnMainThread, element: &NodeCell) {
    let (mut main_thread, element) = main_thread_and_node(cx, element);

    // 1. Let empty be the result of the first matching condition:
    // -> element is an input element whose type attribute is in the File Upload state
    //    True if the list of selected files has a length of 0, and false otherwise
    // NB: The value of a file input names its first selected file.
    // -> otherwise
    //    True if its value IDL attribute is an empty string, and false otherwise.
    let empty = if is_input_in_state(element, &[INPUT_TYPE_STATE_FILE_UPLOAD]) {
        input_state::value(&mut main_thread, element).is_empty()
    } else {
        element_steps::form_value(element.class_id())
            .and_then(|form_value| form_value(&mut main_thread, element))
            .is_none_or(|value| value.is_empty())
    };

    // 2. If element is a candidate for constraint validation it satisfies its constraints, and empty is true, abort these
    //    substeps.
    // FIXME: Implement constraint validation.
    if empty {
        return;
    }

    // 3. Invoke the focusing steps for element.
    focus::run_focusing_steps_for(&mut main_thread, element);

    // 4. Invoke the clear algorithm for element.
    form_controls::run_clear_algorithm(&mut main_thread, element);

    // 5. Invoke the unfocusing steps for the element.
    focus::run_unfocusing_steps(&mut main_thread, element);
}

/// Whether the element is the focused area of its document. Unlike the active element, which falls back to the body,
/// this is only an element that has focus.
pub fn has_focus(cx: impl OnMainThread, element: &NodeCell) -> bool {
    let (_, element) = main_thread_and_node(cx, element);
    focus::focused_area(element.document()) == Some(element)
}

/// Sets the text insertion caret of the element, whose text the keys that follow are for, when it did not have focus
/// before Element Send Keys focused it. An element that had focus keeps its caret and selection.
/// https://w3c.github.io/webdriver/#dfn-element-send-keys
pub fn set_the_text_insertion_caret(cx: impl OnMainThread, element: &NodeCell) {
    let (mut main_thread, element) = main_thread_and_node(cx, element);
    let class = element.class_id();

    // -> element is content editable
    if class.is_a(NodeClassId::HTMLElement) && editability::is_editable_or_editing_host(&main_thread, element) {
        // If element does not currently have focus, set the text insertion caret after any child content.
        focus::set_focused_area(&mut main_thread, element.document(), Some(element), true);
        return;
    }

    // -> otherwise
    // NOTE: The spec doesn't dictate this, but these steps only make sense for form-associated text elements.
    if !matches!(class, NodeClassId::HTMLInputElement | NodeClassId::HTMLTextAreaElement) {
        return;
    }

    // 1. If element does not currently have focus, let current text length be the length of element's API value.
    let length = text_control::relevant_value_length(&mut main_thread, element);
    let current_text_length = Some(u32::try_from(length).unwrap_or(u32::MAX));

    // 2. Set the text insertion caret using set selection range using current text length for both the start and end
    //    parameters.
    if class == NodeClassId::HTMLTextAreaElement || selection_applies_to_input(element) {
        text_control::set_the_selection_range(
            &mut main_thread,
            element,
            current_text_length,
            current_text_length,
            SELECTION_DIRECTION_NONE,
            SelectionSource::Dom,
        );
    }
}
