/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The value of the input element, the modes of its value IDL attribute, and what applies to it in each of its type
//! attribute states, https://html.spec.whatwg.org/multipage/input.html
//!
//! An input element keeps its value and its flags in the TextControlCore of html/text_control.rs, and what applies to
//! it in each type attribute state is ladybird_input_type_facts, which C++ reads too.

use crate::css::style::bridge::FfiStateFact;
use crate::css::style::dom_inputs::record_element_state_changed;
use crate::dom::clone::CloneError;
use crate::dom::clone::Cloning;
use crate::dom::element::as_element;
use crate::dom::element_core::INPUT_TYPE_STATE_CHECKBOX;
use crate::dom::element_core::INPUT_TYPE_STATE_COLOR;
use crate::dom::element_core::INPUT_TYPE_STATE_FILE_UPLOAD;
use crate::dom::element_core::INPUT_TYPE_STATE_HIDDEN;
use crate::dom::element_core::INPUT_TYPE_STATE_NUMBER;
use crate::dom::element_core::INPUT_TYPE_STATE_PASSWORD;
use crate::dom::element_core::INPUT_TYPE_STATE_RADIO_BUTTON;
use crate::dom::element_core::INPUT_TYPE_STATE_SEARCH;
use crate::dom::element_core::INPUT_TYPE_STATE_SUBMIT_BUTTON;
use crate::dom::element_core::INPUT_TYPE_STATE_TELEPHONE;
use crate::dom::element_core::INPUT_TYPE_STATE_TEXT;
use crate::dom::entry_node::EntryNode;
use crate::dom::hooks;
use crate::dom::hooks::FocusStep;
use crate::dom::node_ref::NodeRef;
use crate::dom::rooted_nodes::RootedNodes;
use crate::dom::strings::BorrowedString;
use crate::dom::strings::StringField;
use crate::editing::history::forget_steps_for;
use crate::html::color_well;
use crate::html::constraint_validation::VALIDITY_STOP_AT_FIRST;
use crate::html::constraint_validation::VALIDITY_TOO_LONG;
use crate::html::constraint_validation::VALIDITY_TOO_SHORT;
use crate::html::constraint_validation::VALIDITY_VALUE_MISSING;
use crate::html::date_time_fields;
use crate::html::document_accessibility;
use crate::html::file_input;
use crate::html::form_controls::is_disabled_form_control;
use crate::html::form_controls::non_negative_attribute;
use crate::html::form_owner::form_owner;
use crate::html::input;
use crate::html::input::InputException;
use crate::html::input_attributes::TYPE_KEYWORDS;
use crate::html::input_interaction;
use crate::html::input_interaction::UserInputValue;
use crate::html::input_shadow_tree;
use crate::html::microsyntaxes::parse_floating_point_number;
use crate::html::presentational_hints::attribute;
use crate::html::presentational_hints::attribute_in_no_namespace;
use crate::html::presentational_hints::has_attribute;
use crate::html::radio_button_group;
use crate::html::text_control::INPUT_CHECKED;
use crate::html::text_control::INPUT_DIRTY_CHECKEDNESS;
use crate::html::text_control::INPUT_INDETERMINATE;
use crate::html::text_control::INPUT_PICKER_IS_OPEN;
use crate::html::text_control::TEXT_CONTROL_DIRTY_VALUE;
use crate::html::text_control::TEXT_CONTROL_USER_VALIDITY;
use crate::html::text_control::TEXT_CONTROL_VALUE_WAS_LAST_CHANGED_BY_USER_EDIT;
use crate::html::text_control::relevant_value_was_changed;
use crate::html::text_control::set_text_node_data;
use crate::html::text_control::set_value_was_last_changed_by_user_edit;
use crate::html::text_control::text_control_core;
use crate::html::text_control::text_node;
use crate::stage::MainThread;

/// The number of type attribute states of an input element, see INPUT_TYPE_STATE_*.
pub const INPUT_TYPE_STATE_COUNT: usize = 22;

// What applies to an input element in a type attribute state, as the bits of ladybird_input_type_facts.

/// The value IDL attribute is in mode value.
/// https://html.spec.whatwg.org/multipage/input.html#dom-input-value-value
pub const INPUT_FACT_VALUE_MODE_VALUE: u32 = 1 << 0;
/// The value IDL attribute is in mode default.
/// https://html.spec.whatwg.org/multipage/input.html#dom-input-value-default
pub const INPUT_FACT_VALUE_MODE_DEFAULT: u32 = 1 << 1;
/// The value IDL attribute is in mode default/on.
/// https://html.spec.whatwg.org/multipage/input.html#dom-input-value-default-on
pub const INPUT_FACT_VALUE_MODE_DEFAULT_ON: u32 = 1 << 2;
/// The value IDL attribute is in mode filename.
/// https://html.spec.whatwg.org/multipage/input.html#dom-input-value-filename
pub const INPUT_FACT_VALUE_MODE_FILENAME: u32 = 1 << 3;
/// The select() method applies.
/// https://html.spec.whatwg.org/multipage/input.html#do-not-apply
pub const INPUT_FACT_SELECT_APPLIES: u32 = 1 << 4;
/// The selectionStart and selectionEnd IDL attributes and the setRangeText() and setSelectionRange() methods apply.
pub const INPUT_FACT_SELECTION_APPLIES: u32 = 1 << 5;
/// The selectionDirection IDL attribute applies.
pub const INPUT_FACT_SELECTION_DIRECTION_APPLIES: u32 = 1 << 6;
/// The pattern content attribute applies.
pub const INPUT_FACT_PATTERN_APPLIES: u32 = 1 << 7;
/// The multiple content attribute applies.
pub const INPUT_FACT_MULTIPLE_APPLIES: u32 = 1 << 8;
/// The required content attribute applies.
pub const INPUT_FACT_REQUIRED_APPLIES: u32 = 1 << 9;
/// The checked content attribute and IDL attribute apply.
pub const INPUT_FACT_CHECKED_APPLIES: u32 = 1 << 10;
/// The readonly content attribute applies.
/// https://html.spec.whatwg.org/multipage/input.html#the-input-element:attr-input-readonly-3
pub const INPUT_FACT_READONLY_APPLIES: u32 = 1 << 11;
/// The placeholder content attribute applies.
/// https://html.spec.whatwg.org/multipage/input.html#the-input-element:attr-input-placeholder-3
pub const INPUT_FACT_PLACEHOLDER_APPLIES: u32 = 1 << 12;
/// The maxlength and minlength content attributes apply.
/// https://html.spec.whatwg.org/multipage/input.html#the-input-element:attr-input-maxlength-3
pub const INPUT_FACT_MAXLENGTH_APPLIES: u32 = 1 << 13;
/// The change event applies.
/// https://html.spec.whatwg.org/multipage/input.html#the-input-element:event-change-2
pub const INPUT_FACT_CHANGE_EVENT_APPLIES: u32 = 1 << 14;
/// The element has input activation behavior.
/// https://html.spec.whatwg.org/multipage/input.html#input-activation-behavior
pub const INPUT_FACT_HAS_INPUT_ACTIVATION_BEHAVIOR: u32 = 1 << 15;
/// The control has text the user can select.
pub const INPUT_FACT_HAS_SELECTABLE_TEXT: u32 = 1 << 16;
/// The control is a one line plain text edit control.
/// https://html.spec.whatwg.org/multipage/input.html#text-(type=text)-state-and-search-state-(type=search)
pub const INPUT_FACT_IS_SINGLE_LINE: u32 = 1 << 17;
/// The element uses button layout, when it generates a CSS box.
/// https://html.spec.whatwg.org/multipage/rendering.html#button-layout
pub const INPUT_FACT_USES_BUTTON_LAYOUT: u32 = 1 << 18;
/// The element shows a picker for a date or a time.
pub const INPUT_FACT_HAS_DATE_PICKER: u32 = 1 << 19;
/// The element supports a picker.
/// https://html.spec.whatwg.org/multipage/input.html#input-support-picker
pub const INPUT_FACT_SUPPORTS_A_PICKER: u32 = 1 << 20;
/// The element is a submit button.
/// https://html.spec.whatwg.org/multipage/forms.html#concept-submit-button
pub const INPUT_FACT_IS_SUBMIT_BUTTON: u32 = 1 << 21;
/// The control can have a text editing cursor.
pub const INPUT_FACT_CAN_HAVE_TEXT_EDITING_CURSOR: u32 = 1 << 22;
pub const INPUT_FACT_DATA_LIST_SUGGESTIONS: u32 = 1 << 23;

/// What applies to the states that edit text on one line: the Text, Search, Telephone and Password states.
/// NB: For web compatibility, the Email and Number states are one line plain text edit controls as well, which the URL
///     state is not.
const TEXT_EDIT: u32 = INPUT_FACT_VALUE_MODE_VALUE
    | INPUT_FACT_SELECT_APPLIES
    | INPUT_FACT_SELECTION_APPLIES
    | INPUT_FACT_SELECTION_DIRECTION_APPLIES
    | INPUT_FACT_PATTERN_APPLIES
    | INPUT_FACT_REQUIRED_APPLIES
    | INPUT_FACT_READONLY_APPLIES
    | INPUT_FACT_PLACEHOLDER_APPLIES
    | INPUT_FACT_MAXLENGTH_APPLIES
    | INPUT_FACT_CHANGE_EVENT_APPLIES
    | INPUT_FACT_HAS_SELECTABLE_TEXT
    | INPUT_FACT_IS_SINGLE_LINE
    | INPUT_FACT_CAN_HAVE_TEXT_EDITING_CURSOR;

/// What applies to the dates and times states: the Date, Month, Week, Time and Local Date and Time states.
/// NB: These are edited one field at a time, and hold no text to select.
const DATE_AND_TIME: u32 = INPUT_FACT_VALUE_MODE_VALUE
    | INPUT_FACT_SELECT_APPLIES
    | INPUT_FACT_REQUIRED_APPLIES
    | INPUT_FACT_READONLY_APPLIES
    | INPUT_FACT_CHANGE_EVENT_APPLIES
    | INPUT_FACT_HAS_DATE_PICKER
    | INPUT_FACT_SUPPORTS_A_PICKER
    | INPUT_FACT_CAN_HAVE_TEXT_EDITING_CURSOR;

/// What applies to the Checkbox and Radio Button states.
const CHECKABLE: u32 = INPUT_FACT_VALUE_MODE_DEFAULT_ON
    | INPUT_FACT_REQUIRED_APPLIES
    | INPUT_FACT_CHECKED_APPLIES
    | INPUT_FACT_CHANGE_EVENT_APPLIES
    | INPUT_FACT_HAS_INPUT_ACTIVATION_BEHAVIOR
    | INPUT_FACT_CAN_HAVE_TEXT_EDITING_CURSOR;

/// What applies to an input element in each type attribute state, as INPUT_FACT_* bits, by INPUT_TYPE_STATE_*.
/// https://html.spec.whatwg.org/multipage/input.html#do-not-apply
#[unsafe(no_mangle)]
pub static ladybird_input_type_facts: [u32; INPUT_TYPE_STATE_COUNT] = [
    // Hidden
    INPUT_FACT_VALUE_MODE_DEFAULT | INPUT_FACT_CAN_HAVE_TEXT_EDITING_CURSOR,
    // Text
    TEXT_EDIT | INPUT_FACT_DATA_LIST_SUGGESTIONS,
    // Search
    TEXT_EDIT | INPUT_FACT_DATA_LIST_SUGGESTIONS,
    // Telephone
    TEXT_EDIT | INPUT_FACT_DATA_LIST_SUGGESTIONS,
    // URL
    (TEXT_EDIT & !INPUT_FACT_IS_SINGLE_LINE) | INPUT_FACT_DATA_LIST_SUGGESTIONS,
    // Email
    (TEXT_EDIT & !(INPUT_FACT_SELECTION_APPLIES | INPUT_FACT_SELECTION_DIRECTION_APPLIES))
        | INPUT_FACT_MULTIPLE_APPLIES
        | INPUT_FACT_DATA_LIST_SUGGESTIONS,
    // Password
    TEXT_EDIT,
    // Date
    DATE_AND_TIME,
    // Month
    DATE_AND_TIME,
    // Week
    DATE_AND_TIME,
    // Time
    DATE_AND_TIME,
    // Local Date and Time
    DATE_AND_TIME,
    // Number
    INPUT_FACT_VALUE_MODE_VALUE
        | INPUT_FACT_SELECT_APPLIES
        | INPUT_FACT_REQUIRED_APPLIES
        | INPUT_FACT_READONLY_APPLIES
        | INPUT_FACT_PLACEHOLDER_APPLIES
        | INPUT_FACT_CHANGE_EVENT_APPLIES
        | INPUT_FACT_HAS_SELECTABLE_TEXT
        | INPUT_FACT_IS_SINGLE_LINE
        | INPUT_FACT_CAN_HAVE_TEXT_EDITING_CURSOR,
    // Range
    INPUT_FACT_VALUE_MODE_VALUE | INPUT_FACT_CHANGE_EVENT_APPLIES | INPUT_FACT_CAN_HAVE_TEXT_EDITING_CURSOR,
    // Color
    INPUT_FACT_VALUE_MODE_VALUE
        | INPUT_FACT_SELECT_APPLIES
        | INPUT_FACT_CHANGE_EVENT_APPLIES
        | INPUT_FACT_HAS_INPUT_ACTIVATION_BEHAVIOR
        | INPUT_FACT_USES_BUTTON_LAYOUT
        | INPUT_FACT_SUPPORTS_A_PICKER
        | INPUT_FACT_CAN_HAVE_TEXT_EDITING_CURSOR,
    // Checkbox
    CHECKABLE,
    // Radio Button
    CHECKABLE,
    // File Upload
    INPUT_FACT_VALUE_MODE_FILENAME
        | INPUT_FACT_SELECT_APPLIES
        | INPUT_FACT_MULTIPLE_APPLIES
        | INPUT_FACT_REQUIRED_APPLIES
        | INPUT_FACT_CHANGE_EVENT_APPLIES
        | INPUT_FACT_HAS_INPUT_ACTIVATION_BEHAVIOR
        | INPUT_FACT_USES_BUTTON_LAYOUT
        | INPUT_FACT_SUPPORTS_A_PICKER
        | INPUT_FACT_CAN_HAVE_TEXT_EDITING_CURSOR,
    // Submit Button
    INPUT_FACT_VALUE_MODE_DEFAULT
        | INPUT_FACT_HAS_INPUT_ACTIVATION_BEHAVIOR
        | INPUT_FACT_USES_BUTTON_LAYOUT
        | INPUT_FACT_IS_SUBMIT_BUTTON,
    // Image Button
    // NB: Although the Image Button state is a submit button, it does not use button layout.
    INPUT_FACT_VALUE_MODE_DEFAULT
        | INPUT_FACT_HAS_INPUT_ACTIVATION_BEHAVIOR
        | INPUT_FACT_IS_SUBMIT_BUTTON
        | INPUT_FACT_CAN_HAVE_TEXT_EDITING_CURSOR,
    // Reset Button
    INPUT_FACT_VALUE_MODE_DEFAULT | INPUT_FACT_HAS_INPUT_ACTIVATION_BEHAVIOR | INPUT_FACT_USES_BUTTON_LAYOUT,
    // Button
    INPUT_FACT_VALUE_MODE_DEFAULT | INPUT_FACT_USES_BUTTON_LAYOUT,
];

/// The type attribute state of `input`, an input element.
#[inline(always)]
pub(crate) fn type_state(input: NodeRef) -> u8 {
    input
        .element_core()
        .expect("an input element is an element")
        .class_state()
}

/// What applies to an input element in the type attribute state `type_state`, as INPUT_FACT_* bits.
#[inline(always)]
pub(crate) fn facts(type_state: u8) -> u32 {
    ladybird_input_type_facts[usize::from(type_state)]
}

pub(crate) fn supports_a_picker(main_thread: &MainThread<'_>, input: NodeRef) -> bool {
    let facts = facts(type_state(input));
    facts & INPUT_FACT_SUPPORTS_A_PICKER != 0 || supports_data_list_suggestions(main_thread, input)
}

pub(crate) fn supports_data_list_suggestions(main_thread: &MainThread<'_>, input: NodeRef) -> bool {
    facts(type_state(input)) & INPUT_FACT_DATA_LIST_SUGGESTIONS != 0
        && has_attribute(as_element(main_thread, input), ak::fly_string_raw!("list"))
}

/// Whether the picker or the drop-down box of `input` is open.
pub(crate) fn is_open(input: NodeRef) -> bool {
    text_control_core(&input).has(INPUT_PICKER_IS_OPEN)
}

pub(crate) fn set_is_open(input: NodeRef, open: bool) {
    if open == is_open(input) {
        return;
    }
    text_control_core(&input).set(INPUT_PICKER_IS_OPEN, open);
    record_element_state_changed(input, FfiStateFact::Open, open);
}

/// The value of the value content attribute of `input` in no namespace, or the empty string where it has none.
fn value_attribute(main_thread: &MainThread<'_>, input: NodeRef) -> ak::Utf16String {
    attribute_in_no_namespace(as_element(main_thread, input), ak::fly_string_raw!("value"))
        .map_or_else(ak::Utf16String::default, StringField::to_utf16_string)
}

/// The value of the value content attribute of `input` in no namespace, or the empty string where it has none, as
/// value_attribute() finds it, and whether it has a checked content attribute, as has_attribute() finds it.
fn value_and_checked_attributes(main_thread: &MainThread<'_>, input: NodeRef) -> (ak::Utf16String, bool) {
    // OPTIMIZATION: Both are found in one walk over the attributes, each as the first attribute that matches.
    let mut value = None;
    let mut has_checked_attribute = false;
    for attribute in as_element(main_thread, input).attributes() {
        let name = attribute.name();
        if value.is_none()
            && name.namespace().is_none()
            && name.local_name().raw_identity() == ak::fly_string_raw!("value")
        {
            value = Some(attribute.value());
        }
        if !has_checked_attribute && name.as_string().raw_identity() == ak::fly_string_raw!("checked") {
            has_checked_attribute = true;
        }
    }
    (
        value.map_or_else(ak::Utf16String::default, StringField::to_utf16_string),
        has_checked_attribute,
    )
}

/// https://html.spec.whatwg.org/multipage/input.html#dom-input-value
pub(crate) fn value(main_thread: &mut MainThread<'_>, input: NodeRef) -> ak::Utf16String {
    let facts = facts(type_state(input));

    // https://html.spec.whatwg.org/multipage/input.html#dom-input-value-value
    if facts & INPUT_FACT_VALUE_MODE_VALUE != 0 {
        // Return the current value of the element.
        return text_control_core(&input).value();
    }

    // https://html.spec.whatwg.org/multipage/input.html#dom-input-value-filename
    if facts & INPUT_FACT_VALUE_MODE_FILENAME != 0 {
        // On getting, return the string "C:\fakepath\" followed by the name of the first file in the list of selected
        // files, if any, or the empty string if the list is empty.
        let Some(file_name) = file_input::first_selected_file_name(input) else {
            return ak::Utf16String::default();
        };
        let mut value: Vec<u16> = r"C:\fakepath\".encode_utf16().collect();
        value.extend_from_slice(&file_name.to_utf16());
        return ak::Utf16String::from_utf16(&value);
    }

    // https://html.spec.whatwg.org/multipage/input.html#dom-input-value-default
    // On getting, if the element has a value content attribute, return that attribute's value; otherwise, return the
    // empty string.
    // https://html.spec.whatwg.org/multipage/input.html#dom-input-value-default-on
    // On getting, if the element has a value content attribute, return that attribute's value; otherwise, return the
    // string "on".
    // NB: The default mode gets the attribute by namespace and local name, and the default/on mode by name.
    if facts & INPUT_FACT_VALUE_MODE_DEFAULT_ON == 0 {
        return value_attribute(main_thread, input);
    }
    attribute(as_element(main_thread, input), ak::fly_string_raw!("value"))
        .map_or_else(|| ak::Utf16String::from_ascii(b"on"), StringField::to_utf16_string)
}

/// The result of invoking the value sanitization algorithm of the type attribute's current state of `input` on
/// `value`, which is `value` itself where the state defines none.
/// https://html.spec.whatwg.org/multipage/input.html#value-sanitization-algorithm
pub(crate) fn sanitize_value(
    main_thread: &mut MainThread<'_>,
    input: NodeRef,
    value: ak::Utf16String,
) -> ak::Utf16String {
    let type_state = type_state(input);

    // OPTIMIZATION: The states whose value IDL attribute is in another mode than value define no value sanitization
    //               algorithm, and a value without newlines is what the algorithm of the states that only strip them
    //               makes, both of which then need no copy of the value.
    if facts(type_state) & INPUT_FACT_VALUE_MODE_VALUE == 0
        || (matches!(
            type_state,
            INPUT_TYPE_STATE_TEXT | INPUT_TYPE_STATE_SEARCH | INPUT_TYPE_STATE_TELEPHONE | INPUT_TYPE_STATE_PASSWORD
        ) && !input::has_newline(value.as_units()))
    {
        return value;
    }

    // https://html.spec.whatwg.org/multipage/input.html#color-state-(type=color):value-sanitization-algorithm
    if type_state == INPUT_TYPE_STATE_COLOR {
        // Run update a color well control color for the element.
        return color_well::update_a_color_well_control_color(main_thread, input, value);
    }

    let dirty_value = text_control_core(&input).has(TEXT_CONTROL_DIRTY_VALUE);
    let units = value.to_utf16();
    let sanitized = input::value_sanitization_algorithm(main_thread, input, &units, dirty_value);
    let is_unchanged = sanitized.as_slice() == &*units;
    drop(units);
    if is_unchanged {
        return value;
    }
    ak::Utf16String::from_utf16(&sanitized)
}

/// https://infra.spec.whatwg.org/#strip-newlines
fn strip_newlines(value: ak::Utf16String) -> ak::Utf16String {
    if !input::has_newline(value.as_units()) {
        return value;
    }
    let stripped: Vec<u16> = value
        .to_utf16()
        .iter()
        .copied()
        .filter(|&unit| unit != u16::from(b'\r') && unit != u16::from(b'\n'))
        .collect();
    ak::Utf16String::from_utf16(&stripped)
}

/// Sets the relevant value of `input` to `raw_value`, as the steps that edit it do.
/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#concept-textarea/input-relevant-value
pub(crate) fn set_relevant_value(main_thread: &mut MainThread<'_>, input: NodeRef, raw_value: ak::Utf16String) {
    // AD-HOC: A single-line text control can not hold line breaks, so strip them from the raw text buffer as well.
    //         Otherwise, offsets into the relevant value would count line breaks that the value does not have.
    let value = strip_newlines(raw_value);

    // NB: An input makes the text node of its editor only once it has text to show. The node holds the raw text, which
    //     sanitization below may change, so it is made before that text is written.
    if text_node(&input).is_none() && !value.is_empty() {
        input_shadow_tree::ensure_text_node(main_thread, input);
    }
    if let Some(text_node) = text_node(&input) {
        set_text_node_data(main_thread, text_node, &value);
    }

    // https://html.spec.whatwg.org/multipage/input.html#number-state-(type=number)
    // If the user agent provides a user interface for selecting a number, then the value must be set to the best
    // representation of the number representing the user's selection as a floating-point number.
    let core = text_control_core(&input);
    let old_value = core.replace_value(ak::Utf16String::default());
    let type_state = type_state(input);
    let new_value = if type_state == INPUT_TYPE_STATE_NUMBER {
        match parse_floating_point_number(&value.to_utf16()) {
            Some(parsed) if parsed.is_finite() => {
                ak::Utf16String::from_ascii(input::convert_number_to_string(type_state, parsed).as_bytes())
            }
            _ => ak::Utf16String::default(),
        }
    } else {
        sanitize_value(main_thread, input, value)
    };
    core.replace_value(new_value);

    // AD-HOC: Changing the value may change which validity pseudo-classes match.
    if core.value != old_value {
        hooks::invalidate_style_after_validity_change(main_thread, input);
    }

    input_shadow_tree::update_text_input_decorations(main_thread, input);
}

enum ValueSetter {
    Internal,
    Binding,
}

/// Sets the value of `input` to `value`, as the setter of its value IDL attribute does.
/// https://html.spec.whatwg.org/multipage/input.html#dom-input-value
pub(crate) fn set_value(
    main_thread: &mut MainThread<'_>,
    input: NodeRef,
    value: ak::Utf16String,
) -> Result<(), InputException> {
    set_value_impl(main_thread, input, value, ValueSetter::Internal)
}

/// https://html.spec.whatwg.org/multipage/input.html#dom-input-value
fn set_value_impl(
    main_thread: &mut MainThread<'_>,
    input: NodeRef,
    value: ak::Utf16String,
    setter: ValueSetter,
) -> Result<(), InputException> {
    let facts = facts(type_state(input));

    // https://html.spec.whatwg.org/multipage/input.html#dom-input-value-value
    if facts & INPUT_FACT_VALUE_MODE_VALUE != 0 {
        let core = text_control_core(&input);

        // 1. Let oldValue be the element's value.
        // 2. Set the element's value to the new value.
        // NB: The value is set to the result of step 4 instead.

        // 3. Set the element's dirty value flag to true.
        core.set(TEXT_CONTROL_DIRTY_VALUE, true);
        set_value_was_last_changed_by_user_edit(main_thread, input, false);

        // 4. Invoke the value sanitization algorithm, if the element's type attribute's current state defines one.
        let sanitized_value = sanitize_value(main_thread, input, value);
        let old_value = core.replace_value(sanitized_value);

        // 5. If the element's value (after applying the value sanitization algorithm) is different from oldValue, and
        //    the element has a text entry cursor position, move the text entry cursor position to the end of the text
        //    control, unselecting any selected text and resetting the selection direction to "none".
        // NB: The cursor moves as the new value shows, see html/input_shadow_tree.rs.
        let changed = core.value != old_value;
        drop(old_value);
        // INTEROP: Browsers forget the undo history of a text control when a script changes its value.
        if changed && matches!(setter, ValueSetter::Binding) {
            forget_steps_for(main_thread, input);
        }
        if !changed && date_time_fields::has_fields(input) {
            // NB: Setting the value replaces what the user typed into the date and time fields, even when the value
            //     stays the same, as it does for fields that do not yet make a value.
            date_time_fields::forget_shown_value(input);
            input_shadow_tree::update_shadow_tree(main_thread, input);
            hooks::invalidate_style_after_validity_change(main_thread, input);
            return Ok(());
        }
        input_shadow_tree::show_value_set_by_script(main_thread, input, changed);
        return Ok(());
    }

    // https://html.spec.whatwg.org/multipage/input.html#dom-input-value-filename
    if facts & INPUT_FACT_VALUE_MODE_FILENAME != 0 {
        // On setting, if the new value is the empty string, empty the list of selected files; otherwise, throw an
        // "InvalidStateError" DOMException.
        if !value.is_empty() {
            return Err(InputException::InvalidState(
                "Setting value of input type file to non-empty string",
            ));
        }
        file_input::clear_selected_files(input);
        input_shadow_tree::update_file_input_shadow_tree(main_thread, input);
        return Ok(());
    }

    // https://html.spec.whatwg.org/multipage/input.html#dom-input-value-default
    // https://html.spec.whatwg.org/multipage/input.html#dom-input-value-default-on
    // On setting, set the value of the element's value content attribute to the new value.
    let local_name = ak::fly_string!("value");
    crate::dom::attributes::set_an_attribute_value(
        main_thread,
        input,
        BorrowedString::of(&local_name),
        value,
        None,
        None,
    );
    Ok(())
}

/// The setter of the value IDL attribute of `input`.
/// https://html.spec.whatwg.org/multipage/input.html#dom-input-value
pub(crate) fn set_value_binding(
    main_thread: &mut MainThread<'_>,
    input: NodeRef,
    value: ak::Utf16String,
) -> Result<(), InputException> {
    set_value_impl(main_thread, input, value, ValueSetter::Binding)
}

/// Sets the checkedness of `input` to that of its checked content attribute, and its dirty checkedness flag back to
/// false, as the reset and clear algorithms do.
fn reset_checkedness(main_thread: &mut MainThread<'_>, input: NodeRef) {
    // set the checkedness of the element to true if the element has a checked content attribute and false if it does
    // not,
    let checked = has_attribute(as_element(main_thread, input), ak::fly_string_raw!("checked"));
    set_checkedness_to_attribute(main_thread, input, checked);
}

/// Sets the checkedness of `input` to `has_checked_attribute`, which says whether it has a checked content attribute,
/// and its dirty checkedness flag back to false.
fn set_checkedness_to_attribute(main_thread: &mut MainThread<'_>, input: NodeRef, has_checked_attribute: bool) {
    radio_button_group::set_checkedness(main_thread, input, has_checked_attribute);
    text_control_core(&input).set(INPUT_DIRTY_CHECKEDNESS, false);
}

/// set_checkedness_to_attribute() for `input`, an input element in the Text or the Checkbox state that the fragment
/// parser just made and has not inserted yet, see reset_algorithm_of_new_input().
///
/// NB: Only a radio button joins a radio button group, so changing the checkedness of the element changes that of no
///     other element. The element is not connected and has no style and no box, so of what shows its checkedness, only
///     its accessibility data can change. The dirty checkedness flag, which radio_button_group::set_checkedness() sets
///     and set_checkedness_to_attribute() sets back to false, is set to false once.
fn set_checkedness_of_new_input(main_thread: &mut MainThread<'_>, input: NodeRef, has_checked_attribute: bool) {
    let core = text_control_core(&input);
    core.set(INPUT_DIRTY_CHECKEDNESS, false);
    if core.has(INPUT_CHECKED) == has_checked_attribute {
        return;
    }
    core.set(INPUT_CHECKED, has_checked_attribute);
    document_accessibility::invalidate_node(main_thread, input);
}

/// https://html.spec.whatwg.org/multipage/input.html#the-input-element:concept-form-reset-control
pub(crate) fn reset_algorithm(main_thread: &mut MainThread<'_>, input: NodeRef) {
    reset_algorithm_of(main_thread, input, ResetInput::Any);
}

/// The input element whose reset algorithm runs, which tells reset_algorithm_of() which of its steps can do anything.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ResetInput {
    /// Any input element.
    Any,
    /// An input element that the fragment parser just made, see reset_algorithm_of_new_input().
    New,
}

/// The reset algorithm of `input`, an input element that the fragment parser just made and has not inserted yet, for
/// the parser.
/// https://html.spec.whatwg.org/multipage/input.html#the-input-element:concept-form-reset-control
///
/// NB: The element is not connected and has no style, so it has no shadow tree, which C++ only makes for an element
///     that is styled or that changes its type while it has one. The parser only takes the Text and Checkbox states,
///     and the element was in no other state before. In those states, without a shadow tree, the steps that C++ takes
///     for the reset do nothing but tell the element that its relevant value changed, where it did:
///     - Emptying the list of selected files, which an element only has after it was in the File Upload state.
///     - Showing the reset value in the text node and the decorations of the shadow tree, and in its date and time
///       fields, none of which the element has. Telling the style engine whether the placeholder shows, which only
///       hears of a connected element, and updating the shadow tree, which in these states only updates the
///       decorations and the date and time fields.
pub(crate) fn reset_algorithm_of_new_input(main_thread: &mut MainThread<'_>, input: NodeRef) {
    // OPTIMIZATION: Without either attribute a new Text or Checkbox input already has its reset value, checkedness
    //               and flags. Neither state changes the empty string on sanitization.
    if !as_element(main_thread, input)
        .core()
        .may_have_value_or_checked_attribute()
    {
        return;
    }
    reset_algorithm_of(main_thread, input, ResetInput::New);
}

#[inline(always)]
fn reset_algorithm_of(main_thread: &mut MainThread<'_>, input: NodeRef, reset_input: ResetInput) {
    let core = text_control_core(&input);
    // NB: Where this is set, the C++ steps of the reset do nothing but what is done here, see
    //     reset_algorithm_of_new_input().
    let without_user_interface = reset_input == ResetInput::New
        && matches!(type_state(input), INPUT_TYPE_STATE_TEXT | INPUT_TYPE_STATE_CHECKBOX);

    // The reset algorithm for input elements is to set its user validity, dirty value flag, and dirty checkedness flag
    // back to false,
    // NB: The dirty checkedness flag is set back to false as the checkedness is set below.
    core.set(TEXT_CONTROL_USER_VALIDITY, false);
    core.set(TEXT_CONTROL_DIRTY_VALUE, false);
    set_value_was_last_changed_by_user_edit(main_thread, input, false);

    // NB: Nothing changes the attributes between the steps that read them, so they are read together.
    let (attribute_value, has_checked_attribute) = value_and_checked_attributes(main_thread, input);

    // set the value of the element to the value of the value content attribute, if there is one, or the empty string
    // otherwise,
    let old_value = core.replace_value(attribute_value);

    // set the checkedness of the element to true if the element has a checked content attribute and false if it does
    // not,
    if without_user_interface {
        set_checkedness_of_new_input(main_thread, input, has_checked_attribute);
    } else {
        set_checkedness_to_attribute(main_thread, input, has_checked_attribute);
    }

    // empty the list of selected files,
    if !without_user_interface {
        file_input::empty_selected_files(input);
    }

    // and then invoke the value sanitization algorithm, if the type attribute's current state defines one.
    let sanitized_value = sanitize_value(main_thread, input, core.value());
    core.replace_value(sanitized_value);

    let changed = core.value != old_value;
    if !without_user_interface {
        // NB: Resetting the value also forgets what the user typed into the date and time fields.
        date_time_fields::forget_shown_value(input);
        input_shadow_tree::show_reset_value(main_thread, input, changed);
    } else if changed {
        relevant_value_was_changed(main_thread, input);
    }

    // AD-HOC: Resetting may change the value and the user validity, affecting which validity pseudo-classes match.
    // NB: This follows showing the value, as the date and time fields that it refreshes decide whether the element
    //     suffers from bad input.
    // OPTIMIZATION: Only a connected element records a state for the style engine, so the invalidation does nothing
    //               for an element that is not connected and has no form owner, such as one the parser just made.
    if input.is_connected() || form_owner(input).is_some() {
        hooks::invalidate_style_after_validity_change(main_thread, input);
    }
}

/// https://w3c.github.io/webdriver/#dfn-clear-algorithm
pub(crate) fn clear_algorithm(main_thread: &mut MainThread<'_>, input: NodeRef) {
    let core = text_control_core(&input);

    // The clear algorithm for input elements is to set the dirty value flag and dirty checkedness flag back to false,
    // NB: The dirty checkedness flag is set back to false as the checkedness is set below.
    core.set(TEXT_CONTROL_DIRTY_VALUE, false);

    // set the value of the element to an empty string,
    let old_value = core.replace_value(ak::Utf16String::default());

    // set the checkedness of the element to true if the element has a checked content attribute and false if it does
    // not,
    reset_checkedness(main_thread, input);

    // empty the list of selected files,
    file_input::empty_selected_files(input);

    // and then invoke the value sanitization algorithm iff the type attribute's current state defines one.
    let sanitized_value = sanitize_value(main_thread, input, core.value());
    core.replace_value(sanitized_value);

    // Unlike their associated reset algorithms, changes made to form controls as part of these algorithms do count as
    // changes caused by the user (and thus, e.g. do cause input events to fire).
    input_interaction::user_interaction_did_change_input_value(main_thread, input, UserInputValue::NotTyped);

    let changed = core.value != old_value;
    // NB: Clearing the value also forgets what the user typed into the date and time fields.
    date_time_fields::forget_shown_value(input);
    input_shadow_tree::show_reset_value(main_thread, input, changed);
}

/// The cloning steps of an input element.
/// https://html.spec.whatwg.org/multipage/input.html#the-input-element%3Aconcept-node-clone-ext
#[expect(
    clippy::unnecessary_wraps,
    reason = "the element steps table takes cloning steps that can fail"
)]
pub(crate) fn cloning_steps(
    _: &mut MainThread<'_>,
    _: &mut Cloning<'_>,
    node: NodeRef,
    copy: NodeRef,
    _: bool,
    _: &mut RootedNodes<'_>,
) -> Result<(), CloneError> {
    // The cloning steps for input elements given node, copy, and subtree are to propagate the value, dirty value flag,
    // checkedness, dirty checkedness flag, and indeterminateness from node to copy.
    // NB: Whether a user edit changed the value last goes along with the dirty value flag.
    const PROPAGATED_FLAGS: u16 = TEXT_CONTROL_DIRTY_VALUE
        | TEXT_CONTROL_VALUE_WAS_LAST_CHANGED_BY_USER_EDIT
        | INPUT_CHECKED
        | INPUT_DIRTY_CHECKEDNESS
        | INPUT_INDETERMINATE;
    let node_core = text_control_core(&node);
    let copy_core = text_control_core(&copy);
    copy_core.replace_value(node_core.value());
    copy_core
        .flags
        .set((copy_core.flags.get() & !PROPAGATED_FLAGS) | (node_core.flags.get() & PROPAGATED_FLAGS));
    Ok(())
}

/// The value of `input`, which is what its value IDL attribute returns.
/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#concept-fe-value
#[expect(
    clippy::unnecessary_wraps,
    reason = "the element steps table takes form values that can be null"
)]
pub(crate) fn form_value(main_thread: &mut MainThread<'_>, input: NodeRef) -> Option<ak::Utf16String> {
    Some(value(main_thread, input))
}

/// The optional value of `input`, a submit button, or none for a null optional value.
/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#concept-fe-optional-value
pub(crate) fn optional_value(main_thread: &MainThread<'_>, input: NodeRef) -> Option<ak::Utf16String> {
    debug_assert_eq!(type_state(input), INPUT_TYPE_STATE_SUBMIT_BUTTON);
    // https://html.spec.whatwg.org/multipage/input.html#submit-button-state-(type=submit):concept-fe-optional-value
    // The element's optional value is the value of the element's value attribute, if there is one; otherwise null.
    attribute(as_element(main_thread, input), ak::fly_string_raw!("value")).map(StringField::to_utf16_string)
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#mutability
pub(crate) fn is_mutable(main_thread: &MainThread<'_>, input: NodeRef, facts: u32) -> bool {
    // https://html.spec.whatwg.org/multipage/input.html#the-input-element:concept-fe-mutable-3
    // An input element that is not disabled is mutable.
    // https://html.spec.whatwg.org/multipage/input.html#the-readonly-attribute:concept-fe-mutable
    // The readonly attribute is a boolean attribute that controls whether or not the user can edit the form control.
    // When specified, the element is not mutable.
    !is_disabled_form_control(main_thread, input)
        && !(facts & INPUT_FACT_READONLY_APPLIES != 0
            && has_attribute(as_element(main_thread, input), ak::fly_string_raw!("readonly")))
}

/// https://html.spec.whatwg.org/multipage/interaction.html#focusable-area
pub(crate) fn is_focusable(main_thread: &mut MainThread<'_>, input: NodeRef) -> bool {
    type_state(input) != INPUT_TYPE_STATE_HIDDEN
        && !is_disabled_form_control(main_thread, input)
        && hooks::focus_step(main_thread, input, FocusStep::MeetsFocusableAreaRenderingRequirements).0
}

/// https://html.spec.whatwg.org/multipage/input.html#file-upload-state-(type%3Dfile)%3Asuffering-from-being-missing
/// Whether `input`, in the File Upload state, is suffering from being missing.
pub(crate) fn file_upload_suffering_from_being_missing(main_thread: &mut MainThread<'_>, input: NodeRef) -> bool {
    // If the element is required and the list of selected files is empty, then the element is suffering from being
    // missing.
    type_state(input) == INPUT_TYPE_STATE_FILE_UPLOAD
        && has_attribute(as_element(main_thread, input), ak::fly_string_raw!("required"))
        && file_input::selected_file_count(input) == 0
}

/// What `input` is suffering from among being missing, being too long and being too short, as the VALIDITY_* bits of
/// html/constraint_validation.rs, but for being missing in the File Upload state, see
/// [`file_upload_suffering_from_being_missing`].
/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#definitions
pub(crate) fn validity_flags(main_thread: &MainThread<'_>, input: NodeRef, wanted: u16) -> u16 {
    let type_state = type_state(input);
    let facts = facts(type_state);
    let core = text_control_core(&input);
    let element = as_element(main_thread, input);
    let mut flags = 0;

    if wanted & VALIDITY_VALUE_MISSING != 0
        && type_state == INPUT_TYPE_STATE_RADIO_BUTTON
        && radio_button_group::suffering_from_being_missing(main_thread, input)
    {
        flags |= VALIDITY_VALUE_MISSING;
    }

    if wanted & VALIDITY_VALUE_MISSING != 0 && has_attribute(element, ak::fly_string_raw!("required")) {
        // https://html.spec.whatwg.org/multipage/input.html#checkbox-state-(type%3Dcheckbox)%3Asuffering-from-being-missing
        // If the element is required and its checkedness is false, then the element is suffering from being missing.
        if type_state == INPUT_TYPE_STATE_CHECKBOX && !core.has(INPUT_CHECKED) {
            flags |= VALIDITY_VALUE_MISSING;
        }

        // https://html.spec.whatwg.org/multipage/input.html#the-required-attribute%3Asuffering-from-being-missing
        // If the element is required, and its value IDL attribute applies and is in the mode value, and the element is
        // mutable, and the element's value is the empty string, then the element is suffering from being missing.
        if facts & INPUT_FACT_VALUE_MODE_VALUE != 0 && core.value.is_empty() && is_mutable(main_thread, input, facts) {
            flags |= VALIDITY_VALUE_MISSING;
        }
    }

    // https://html.spec.whatwg.org/multipage/input.html#do-not-apply
    if wanted & (VALIDITY_TOO_LONG | VALIDITY_TOO_SHORT) == 0
        || (wanted & VALIDITY_STOP_AT_FIRST != 0 && flags != 0)
        || facts & INPUT_FACT_MAXLENGTH_APPLIES == 0
        || !core.has(TEXT_CONTROL_DIRTY_VALUE)
        || !core.has(TEXT_CONTROL_VALUE_WAS_LAST_CHANGED_BY_USER_EDIT)
    {
        return flags;
    }
    let length = i64::try_from(core.value().length_in_code_units()).unwrap_or(i64::MAX);

    // https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#limiting-user-input-length:-the-maxlength-attribute
    // Constraint validation: If an element has a maximum allowed value length, its dirty value flag is true, its value
    // was last changed by a user edit (as opposed to a change made by a script), and the length of the element's API
    // value is greater than the element's maximum allowed value length, then the element is suffering from being too
    // long.
    if wanted & VALIDITY_TOO_LONG != 0 {
        let maximum_length = non_negative_attribute(element, ak::fly_string_raw!("maxlength"));
        if maximum_length >= 0 && length > maximum_length {
            flags |= VALIDITY_TOO_LONG;
        }
    }

    // https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#setting-minimum-input-length-requirements:-the-minlength-attribute
    // Constraint validation: If an element has a minimum allowed value length, its dirty value flag is true, its value
    // was last changed by a user edit (as opposed to a change made by a script), its value is not the empty string, and
    // the length of the element's API value is less than the element's minimum allowed value length, then the element
    // is suffering from being too short.
    if wanted & VALIDITY_TOO_SHORT != 0 && !(wanted & VALIDITY_STOP_AT_FIRST != 0 && flags != 0) {
        let minimum_length = non_negative_attribute(element, ak::fly_string_raw!("minlength"));
        if minimum_length >= 0 && length != 0 && length < minimum_length {
            flags |= VALIDITY_TOO_SHORT;
        }
    }
    flags
}

/// The keyword of the type attribute state of `input`.
pub(crate) fn type_keyword(input: NodeRef) -> ak::Utf16FlyString {
    ak::Utf16FlyString::from_utf8(TYPE_KEYWORDS[usize::from(type_state(input))])
}

/// See [`type_keyword`], whose string passes to the caller as a raw reference, for C++.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_input_type_keyword(input: EntryNode<'_>) -> usize {
    let (_, input) = input.enter();
    type_keyword(input).into_raw()
}

/// The value of `input`, an input element, as the value IDL attribute returns it, which passes to the caller as a raw
/// reference, for C++.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_input_value(input: EntryNode<'_>) -> usize {
    let (mut main_thread, input) = input.enter();
    value(&mut main_thread, input).into_raw()
}

/// Sets the value of `input`, an input element, to the string whose raw reference `value` passes in, as the setter of
/// the value IDL attribute does but for forgetting the undo history, for C++. Answers false where that throws an
/// "InvalidStateError" DOMException, as setting a non-empty value in the filename mode does.
///
/// # Safety
///
/// The element must be live, `value` must be a raw reference to a string, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_input_set_value(input: EntryNode<'_>, value: usize) -> bool {
    let (mut main_thread, input) = input.enter();
    // SAFETY: The caller passes one reference to the string.
    let value = unsafe { ak::Utf16String::from_raw_owned(value) };
    set_value(&mut main_thread, input, value).is_ok()
}
