/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The attribute change steps of the input element, and its type change steps.
//! https://html.spec.whatwg.org/multipage/input.html
//!
//! The steps that change what the element shows are in html/input_shadow_tree.rs.

use ak::Utf16StringUnits;

use crate::css::element_states::element_matches_state;
use crate::css::state_invalidation::can_record_state_changes as element_can_record_state_changes;
use crate::css::state_invalidation::invalidate_after_default_state_change;
use crate::css::state_invalidation::invalidate_after_read_write_state_change;
use crate::css::state_invalidation::invalidate_after_validity_change;
use crate::css::state_invalidation::record_current_state;
use crate::css::style::dom_inputs::record_element_state_changed;
use crate::css::style::input_types::StateFact;
use crate::css::style::presentational_hints::republish_presentational_hints;
use crate::css::style::sheet_input::flush_deferred_style_change_event;
use crate::dom::attributes::set_an_attribute_value;
use crate::dom::element::as_element;
use crate::dom::element_core::ElementCore;
use crate::dom::element_core::INPUT_TYPE_STATE_BUTTON;
use crate::dom::element_core::INPUT_TYPE_STATE_CHECKBOX;
use crate::dom::element_core::INPUT_TYPE_STATE_COLOR;
use crate::dom::element_core::INPUT_TYPE_STATE_EMAIL;
use crate::dom::element_core::INPUT_TYPE_STATE_IMAGE_BUTTON;
use crate::dom::element_core::INPUT_TYPE_STATE_NUMBER;
use crate::dom::element_core::INPUT_TYPE_STATE_RANGE;
use crate::dom::element_core::INPUT_TYPE_STATE_RESET_BUTTON;
use crate::dom::element_core::INPUT_TYPE_STATE_SUBMIT_BUTTON;
use crate::dom::element_core::INPUT_TYPE_STATE_TEXT;
use crate::dom::layout_invalidation::LayoutTreeUpdateReason;
use crate::dom::layout_invalidation::LayoutUpdateReason;
use crate::dom::layout_invalidation::publish_dom_paint_facts;
use crate::dom::layout_invalidation::set_needs_layout_tree_update;
use crate::dom::layout_invalidation::set_needs_layout_update;
use crate::dom::node_ref::NodeRef;
use crate::dom::pseudo_element::clear_element_reference_pseudo_elements;
use crate::dom::qualified_name::QualifiedNameImpl;
use crate::dom::strings::BorrowedString;
use crate::dom::strings::StringField;
use crate::html::attr_associated::ReflectedElementAttribute;
use crate::html::attr_associated::ReflectedTarget;
use crate::html::attr_associated::clear_explicitly_set_attr_element;
use crate::html::color_well;
use crate::html::data_list_suggestions::close_data_list_suggestions;
use crate::html::date_time_fields;
use crate::html::focus::{focused_area, should_indicate_focus};
use crate::html::form::default_button_state_maybe_changed;
use crate::html::form_owner::form_owner;
use crate::html::form_owner::submit_button_state_changed;
use crate::html::html_element::input_method_context_changed;
use crate::html::image_button;
use crate::html::input_shadow_tree;
use crate::html::input_state::INPUT_FACT_CHECKED_APPLIES;
use crate::html::input_state::INPUT_FACT_HAS_DATE_PICKER;
use crate::html::input_state::INPUT_FACT_IS_SUBMIT_BUTTON;
use crate::html::input_state::INPUT_FACT_SELECTION_APPLIES;
use crate::html::input_state::INPUT_FACT_VALUE_MODE_DEFAULT;
use crate::html::input_state::INPUT_FACT_VALUE_MODE_DEFAULT_ON;
use crate::html::input_state::INPUT_FACT_VALUE_MODE_FILENAME;
use crate::html::input_state::INPUT_FACT_VALUE_MODE_VALUE;
use crate::html::input_state::facts;
use crate::html::input_state::sanitize_value;
use crate::html::input_state::type_state;
use crate::html::pickers::close_picker_of_previous_type;
use crate::html::presentational_hints::attribute_in_no_namespace;
use crate::html::presentational_hints::has_attribute;
use crate::html::radio_button_group;
use crate::html::text_control::INPUT_DIRTY_CHECKEDNESS;
use crate::html::text_control::INPUT_PARSER_IS_APPENDING_ATTRIBUTES;
use crate::html::text_control::SELECTION_DIRECTION_NONE;
use crate::html::text_control::SelectionSource;
use crate::html::text_control::TEXT_CONTROL_DIRTY_VALUE;
use crate::html::text_control::relevant_value_was_changed;
use crate::html::text_control::set_text_node_data;
use crate::html::text_control::set_the_selection_range;
use crate::html::text_control::set_value_was_last_changed_by_user_edit;
use crate::html::text_control::text_control_core;
use crate::html::text_control::text_node;
use crate::stage::MainThread;
use crate::stage::MayRunScript;

/// The keywords of the type attribute, in the order of the states they map to.
/// https://html.spec.whatwg.org/multipage/input.html#attr-input-type
pub(crate) const TYPE_KEYWORDS: [&str; 22] = [
    "hidden",
    "text",
    "search",
    "tel",
    "url",
    "email",
    "password",
    "date",
    "month",
    "week",
    "time",
    "datetime-local",
    "number",
    "range",
    "color",
    "checkbox",
    "radio",
    "file",
    "submit",
    "image",
    "reset",
    "button",
];

/// The state of the type attribute of an input element whose value is `value`.
/// https://html.spec.whatwg.org/multipage/input.html#attr-input-type
fn parse_type_attribute(value: Option<Utf16StringUnits<'_>>) -> u8 {
    if let Some(value) = value {
        // OPTIMIZATION: Only a keyword of the same length can match, which rules out most keywords without a
        //               comparison.
        let length = value.len();
        for (state, keyword) in TYPE_KEYWORDS.iter().enumerate() {
            if keyword.len() == length && value.eq_ignore_ascii_case(keyword) {
                return u8::try_from(state).expect("there are fewer than 256 states");
            }
        }
    }

    // The missing value default and the invalid value default are the Text state.
    // https://html.spec.whatwg.org/multipage/input.html#the-input-element:missing-value-default
    // https://html.spec.whatwg.org/multipage/input.html#the-input-element:invalid-value-default
    INPUT_TYPE_STATE_TEXT
}

fn attribute_value(main_thread: &MainThread<'_>, input: NodeRef, name: usize) -> Option<ak::Utf16String> {
    let element = as_element(main_thread, input);
    attribute_in_no_namespace(element, name).map(StringField::to_utf16_string)
}

fn input_has_attribute(main_thread: &MainThread<'_>, input: NodeRef, name: usize) -> bool {
    has_attribute(as_element(main_thread, input), name)
}

/// The state a repeated type attribute gives a new input in the fragment parser, where the type change
/// only sets the state. If value or checked came first, the steps must still apply them before changing
/// the type, which can copy a nonempty sanitized value back to the attribute.
pub(crate) fn repeated_type_attribute(input: &ElementCore) -> Option<u8> {
    let (last, preceding) = input.attributes().split_last()?;
    if last.name().namespace().is_some()
        || !matches!(last.name().local_name().units(), Utf16StringUnits::Ascii(b"type"))
        || preceding.iter().any(|attribute| {
            matches!(
                attribute.name().local_name().units(),
                Utf16StringUnits::Ascii(b"value" | b"checked")
            )
        })
    {
        return None;
    }
    initial_type(last.value().units())
}

/// With no earlier value or checked attribute there is nothing to copy back on a type change.
/// Only the fragment parser leaves later attributes to reset, see type_attribute_changed().
pub(crate) fn initial_parser_type(input: NodeRef, value: Utf16StringUnits<'_>) -> Option<u8> {
    if !text_control_core(&input).has(INPUT_PARSER_IS_APPENDING_ATTRIBUTES) {
        return None;
    }
    initial_type(value)
}

fn initial_type(value: Utf16StringUnits<'_>) -> Option<u8> {
    let state = parse_type_attribute(Some(value));
    matches!(state, INPUT_TYPE_STATE_TEXT | INPUT_TYPE_STATE_CHECKBOX).then_some(state)
}

/// Whether the parser leaves the steps for this attribute of an input element to its reset algorithm.
#[inline]
pub(crate) fn waits_for_parser_reset(input: NodeRef, local_name: &[u8]) -> bool {
    matches!(local_name, b"checked" | b"value") && text_control_core(&input).has(INPUT_PARSER_IS_APPENDING_ATTRIBUTES)
}

/// The attribute change steps of input elements.
pub(crate) fn attribute_change_steps(
    main_thread: &mut MayRunScript<'_>,
    input: NodeRef,
    name: &QualifiedNameImpl,
    old_value: Option<BorrowedString>,
    value_changed: bool,
) {
    if name.namespace().is_some() {
        return;
    }
    let Utf16StringUnits::Ascii(local_name) = name.local_name().units() else {
        return;
    };
    let core = text_control_core(&input);

    // https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#reflecting-content-attributes-in-idl-attributes:concept-element-attributes-change-ext
    // 1. If localName is not attr or namespace is not null, then return.
    // 2. Set element's explicitly set attr-element to null.
    if local_name == b"popovertarget" {
        clear_explicitly_set_attr_element(
            main_thread,
            input,
            ReflectedTarget::Element,
            ReflectedElementAttribute::PopoverTarget,
        );
        return;
    }

    // OPTIMIZATION: While the fragment parser appends the attributes of an element it made, the steps for the checked
    //               and value attributes are left to the reset algorithm that it runs right after, which sets the
    //               checkedness and the value from those attributes once more, see
    //               run_attribute_change_steps_left_to_reset().
    if waits_for_parser_reset(input, local_name) {
        return;
    }

    // NB: Set by the branches below for the attributes that can change whether the element satisfies its constraints.
    let mut may_change_validity = false;

    match local_name {
        b"checked" => {
            let has_checked_attribute = input_has_attribute(main_thread, input, ak::fly_string_raw!("checked"));
            checked_attribute_changed(main_thread, input, has_checked_attribute);
        }
        b"type" => {
            may_change_validity = true;
            let new_type_state = parse_type_attribute(
                input
                    .read(main_thread)
                    .as_element()
                    .and_then(|element| attribute_in_no_namespace(element, ak::fly_string_raw!("type")))
                    .map(StringField::units),
            );
            // NB: The type change steps read the value and the checkedness, so the steps that were left to the reset
            //     algorithm run first for the attributes appended so far, as they would have when those were appended.
            if core.has(INPUT_PARSER_IS_APPENDING_ATTRIBUTES) && new_type_state != type_state(input) {
                run_attribute_change_steps_left_to_reset(main_thread, input);
            }
            type_attribute_changed(main_thread, input, type_state(input), new_type_state);

            if type_state(input) == INPUT_TYPE_STATE_IMAGE_BUTTON {
                image_button::type_attribute_changed_to_image_button(main_thread, input);
            }
        }
        b"value" => {
            may_change_validity = true;
            // NB: The steps for the value update the shadow tree where they show the value, which shows the alternative
            //     text of an image button as well.
            if !value_attribute_changed(main_thread, input) {
                match type_state(input) {
                    INPUT_TYPE_STATE_IMAGE_BUTTON => input_shadow_tree::update_shadow_tree(main_thread, input),
                    // NB: The value attribute of a slider can also be its step base, which its ticks follow.
                    INPUT_TYPE_STATE_RANGE => input_shadow_tree::update_slider_ticks(main_thread, input),
                    _ => {}
                }
            }
        }
        b"disabled" | b"readonly" | b"hidden" => {
            close_data_list_suggestions(input);
        }
        b"list" => {
            input_shadow_tree::suggestions_source_element_did_change(main_thread, input);
        }
        b"alpha" | b"colorspace" => {
            // https://html.spec.whatwg.org/multipage/input.html#color-state-(type=color)
            // Whenever the element's alpha or colorspace attributes are changed, the user agent must run update a color
            // well control color given the element.
            if type_state(input) == INPUT_TYPE_STATE_COLOR {
                let old_value = core.value();
                let new_value = color_well::update_a_color_well_control_color(main_thread, input, old_value.clone());
                let changed = new_value != old_value;
                core.replace_value(new_value);
                if changed {
                    relevant_value_was_changed(main_thread, input);
                    input_shadow_tree::update_shadow_tree(main_thread, input);
                }
            }
        }
        b"placeholder" => {
            input_shadow_tree::placeholder_attribute_changed(main_thread, input);
        }
        b"src" => {
            image_button::src_attribute_changed(main_thread, input);
        }
        b"alt" | b"title" => {
            if type_state(input) == INPUT_TYPE_STATE_IMAGE_BUTTON {
                input_shadow_tree::update_shadow_tree(main_thread, input);
            }
        }
        b"maxlength" => {
            may_change_validity = true;
            input_shadow_tree::handle_maxlength_attribute(main_thread, input);
        }
        b"multiple" => {
            may_change_validity = true;
            let email_mode_changed = type_state(input) == INPUT_TYPE_STATE_EMAIL
                && old_value.is_some() != input_has_attribute(main_thread, input, ak::fly_string_raw!("multiple"));
            if email_mode_changed {
                let value = core.replace_value(ak::Utf16String::default());
                let value = sanitize_value(main_thread, input, value);
                core.replace_value(value);
            }
            input_shadow_tree::update_shadow_tree(main_thread, input);
            if email_mode_changed {
                input_shadow_tree::suggestions_source_element_did_change(main_thread, input);
            }
        }
        b"min" | b"max" | b"step" => {
            may_change_validity = true;
            if type_state(input) == INPUT_TYPE_STATE_NUMBER && value_changed {
                set_needs_layout_update(
                    main_thread,
                    input,
                    LayoutUpdateReason::DefaultPreferredSizeAttributeChange,
                );
            }
            if type_state(input) == INPUT_TYPE_STATE_RANGE {
                let value = core.replace_value(ak::Utf16String::default());
                let value = sanitize_value(main_thread, input, value);
                core.replace_value(value);
                input_shadow_tree::update_shadow_tree(main_thread, input);
            }
            if local_name == b"step" && facts(type_state(input)) & INPUT_FACT_HAS_DATE_PICKER != 0 {
                date_time_fields::update_for_step(main_thread, input);
            }
        }
        b"size" => {
            // size feeds the element's default preferred width, which reaches layout only
            // through the replaced-content facts; nothing else schedules a relayout.
            if value_changed {
                set_needs_layout_update(
                    main_thread,
                    input,
                    LayoutUpdateReason::DefaultPreferredSizeAttributeChange,
                );
            }
        }
        b"name" => {
            radio_button_group::update_radio_button_group_registration_if_needed(main_thread, input);
        }
        b"required" => {
            may_change_validity = true;
            if old_value.is_some() != input_has_attribute(main_thread, input, ak::fly_string_raw!("required")) {
                radio_button_group::required_attribute_changed(main_thread, input);
            }
        }
        b"pattern" | b"minlength" => {
            may_change_validity = true;
        }
        _ => {}
    }

    // AD-HOC: A change to the type, value, required, pattern, min, max, step, maxlength, minlength or multiple
    //         attribute can change whether the element satisfies its constraints, and therefore which validity
    //         pseudo-classes match. Re-setting an attribute to its current value cannot change validity, so skip the
    //         invalidation in that case.
    // OPTIMIZATION: The branches above already told these attributes apart, which spares comparing the name again.
    if may_change_validity && value_changed {
        invalidate_after_validity_change(main_thread, input);
    }
}

fn checked_attribute_changed(main_thread: &mut MainThread<'_>, input: NodeRef, has_checked_attribute: bool) {
    // https://html.spec.whatwg.org/multipage/input.html#the-input-element:concept-input-checked-dirty-2
    // When the checked content attribute is added, if the control does not have dirty checkedness, the user agent must
    // set the checkedness of the element to true; when the checked content attribute is removed, if the control does
    // not have dirty checkedness, the user agent must set the checkedness of the element to false.
    if !text_control_core(&input).has(INPUT_DIRTY_CHECKEDNESS) {
        radio_button_group::set_checkedness(main_thread, input, has_checked_attribute);
        // set_checkedness() sets the dirty checkedness flag. We reset it here since it shouldn't be set when updating
        // the attribute value
        text_control_core(&input).set(INPUT_DIRTY_CHECKEDNESS, false);
    }
}

/// Answers whether the steps showed the value, and with it updated the shadow tree, which they leave alone for a value
/// that is dirty.
fn value_attribute_changed(main_thread: &mut MayRunScript<'_>, input: NodeRef) -> bool {
    let core = text_control_core(&input);
    if core.has(TEXT_CONTROL_DIRTY_VALUE) {
        return false;
    }

    let old_value = core.replace_value(ak::Utf16String::default());
    set_value_was_last_changed_by_user_edit(main_thread, input, false);

    if let Some(value) = attribute_value(main_thread, input, ak::fly_string_raw!("value")) {
        let value = sanitize_value(main_thread, input, value);
        core.replace_value(value);
    }

    // NB: C++ shows the value in the text node, has the relevant value change where the value did, which reads the
    //     text node, and updates the shadow tree, in one step.
    let changed = core.value != old_value;
    drop(old_value);
    input_shadow_tree::show_reset_value(main_thread, input, changed);
    true
}

// NB: The fragment parser appends the attributes of an element that it made, which is new and not connected, so no
//     script, observer or style can see the element until the parser inserts it. Only the attribute change steps of
//     the element itself could tell that the steps for the checked and value attributes did not run yet:
//     - The type change steps read the value and the checkedness, and run the steps left to the reset algorithm first.
//       When they then set the value attribute to the value, the steps they skip for it would only sanitize that value
//       once more.
//     - The steps for the value and checked attributes do not read each other's results.
//     - The steps for the other attributes only read the value or the checkedness in other states than the Text and
//       Checkbox states, which are the only ones the fragment parser makes. For example, the multiple attribute does
//       in the Email state and the min, max and step attributes do in the Range state.
//     The reset algorithm then sets the value, the checkedness, their dirty flags and the user validity as the steps it
//     replaces would have, which only ever leave those flags false on a new element.
fn run_attribute_change_steps_left_to_reset(main_thread: &mut MayRunScript<'_>, input: NodeRef) {
    if !as_element(main_thread, input)
        .core()
        .may_have_value_or_checked_attribute()
    {
        return;
    }
    if input_has_attribute(main_thread, input, ak::fly_string_raw!("value")) {
        value_attribute_changed(main_thread, input);
    }
    if input_has_attribute(main_thread, input, ak::fly_string_raw!("checked")) {
        checked_attribute_changed(main_thread, input, true);
    }
}

/// Sets the type attribute state of `input` to `new_state`, and has its style, its box, its radio button group and its
/// form owner follow.
fn update_rendering_and_behavior_to_type_state(
    main_thread: &mut MayRunScript<'_>,
    input: NodeRef,
    old_state: u8,
    new_state: u8,
) {
    close_data_list_suggestions(input);
    close_picker_of_previous_type(input);

    // NB: A focused input changing type can change whether it is sensitive, such as a password field.
    let focused_area = focused_area(input.document());
    if focused_area == Some(input) {
        input_method_context_changed(input.document());
    }

    // OPTIMIZATION: An element that cannot record a state change, such as one that is not connected, has no use for
    //               the states it matched before the change, nor for the ones it matches after it. Only a form owner,
    //               which restyles its default button as well, takes the :default state the element had.
    let form = form_owner(input);
    let can_record_state_changes = element_can_record_state_changes(input);
    let was_default =
        (can_record_state_changes || form.is_some()) && element_matches_state(main_thread, input, StateFact::Default);
    let was_read_write = can_record_state_changes && element_matches_state(main_thread, input, StateFact::ReadWrite);

    let changed_facts = facts(old_state) ^ facts(new_state);
    if can_record_state_changes && changed_facts & INPUT_FACT_CHECKED_APPLIES != 0 {
        record_current_state(main_thread, input, StateFact::Checked);
        record_current_state(main_thread, input, StateFact::Unchecked);
    }

    input
        .element_core()
        .expect("an input element is an element")
        .set_class_state(new_state);
    // NB: Which box the element gets depends on its state.
    set_needs_layout_tree_update(main_thread, input, LayoutTreeUpdateReason::StyleChange);
    // NB: Only the Image Button state maps align, border, width, height, hspace and vspace to hints, so entering or
    //     leaving it changes the element's hints without any attribute changing.
    let presentational_hints_changed =
        (old_state == INPUT_TYPE_STATE_IMAGE_BUTTON) != (new_state == INPUT_TYPE_STATE_IMAGE_BUTTON);
    // NB: Whether the element is a devolvable widget depends on its state.
    publish_dom_paint_facts(main_thread, input);
    if presentational_hints_changed {
        flush_deferred_style_change_event(main_thread, input.document());
        republish_presentational_hints(main_thread, input);
    }
    clear_element_reference_pseudo_elements(input);

    radio_button_group::update_radio_button_group_registration_if_needed(main_thread, input);

    if let Some(form) = form
        && (facts(old_state) | facts(new_state)) & INPUT_FACT_IS_SUBMIT_BUTTON != 0
    {
        submit_button_state_changed(main_thread, input);
        default_button_state_maybe_changed(main_thread, form, Some(input), was_default);
    } else if can_record_state_changes {
        invalidate_after_default_state_change(main_thread, input, was_default);
    }
    if can_record_state_changes {
        invalidate_after_read_write_state_change(main_thread, input, was_read_write);
    }
    // NB: Only the element and the elements in its shadow tree can stop or start supporting keyboard input here, and
    //     none of them can record a state change while the element is not connected.
    if input.is_connected()
        && let Some(focused_element) = focused_area.filter(|area| area.is_element())
    {
        record_element_state_changed(
            focused_element,
            StateFact::FocusVisible,
            should_indicate_focus(main_thread, focused_element),
        );
    }
}

/// https://html.spec.whatwg.org/multipage/input.html#input-type-change
fn type_attribute_changed(main_thread: &mut MayRunScript<'_>, input: NodeRef, old_state: u8, new_state: u8) {
    // NB: The steps below apply when the type attribute changes state. Re-setting the attribute to a value that
    //     parses to the same state must not reset the element's internals; some sites re-set type="file" on a
    //     hidden upload input on every keystroke, and rebuilding the internal shadow tree each time is wasteful.
    if old_state == new_state {
        return;
    }

    let core = text_control_core(&input);
    let old_facts = facts(old_state);
    let new_facts = facts(new_state);
    let was_in_value_mode = old_facts & INPUT_FACT_VALUE_MODE_VALUE != 0;
    let is_in_value_mode = new_facts & INPUT_FACT_VALUE_MODE_VALUE != 0;

    // 1. If the previous state of the element's type attribute put the value IDL attribute in the value mode, and the
    //    element's value is not the empty string, and the new state of the element's type attribute puts the value IDL
    //    attribute in either the default mode or the default/on mode, then set the element's value content attribute to
    //    the element's value.
    if was_in_value_mode
        && !core.value().is_empty()
        && new_facts & (INPUT_FACT_VALUE_MODE_DEFAULT | INPUT_FACT_VALUE_MODE_DEFAULT_ON) != 0
    {
        let local_name = ak::fly_string!("value");
        set_an_attribute_value(
            main_thread,
            input,
            BorrowedString::of(&local_name),
            core.value(),
            None,
            None,
        );
    }
    // 2. Otherwise, if the previous state of the element's type attribute put the value IDL attribute in any mode other
    //    than the value mode, and the new state of the element's type attribute puts the value IDL attribute in the value
    //    mode, then set the value of the element to the value of the value content attribute, if there is one, or the
    //    empty string otherwise, and then set the control's dirty value flag to false.
    else if !was_in_value_mode && is_in_value_mode {
        core.replace_value(attribute_value(main_thread, input, ak::fly_string_raw!("value")).unwrap_or_default());
        core.set(TEXT_CONTROL_DIRTY_VALUE, false);
        set_value_was_last_changed_by_user_edit(main_thread, input, false);
    }
    // 3. Otherwise, if the previous state of the element's type attribute put the value IDL attribute in any mode other
    //    than the filename mode, and the new state of the element's type attribute puts the value IDL attribute in the
    //    filename mode, then set the value of the element to the empty string.
    else if old_facts & INPUT_FACT_VALUE_MODE_FILENAME == 0 && new_facts & INPUT_FACT_VALUE_MODE_FILENAME != 0 {
        core.replace_value(ak::Utf16String::default());
    }

    // 4. Update the element's rendering and behavior to the new state's.
    // OPTIMIZATION: The fragment parser changes a new input from Text to Checkbox before it has a
    //               parent, form owner, style or shadow tree. Only the state itself needs updating.
    //               A checkbox has no radio group, value sanitization or text selection. Step 1
    //               above still copies any nonempty text value back to the value attribute.
    if core.has(INPUT_PARSER_IS_APPENDING_ATTRIBUTES) && new_state == INPUT_TYPE_STATE_CHECKBOX {
        debug_assert_eq!(old_state, INPUT_TYPE_STATE_TEXT);
        input
            .element_core()
            .expect("an input element is an element")
            .set_class_state(new_state);
        return;
    }

    update_rendering_and_behavior_to_type_state(main_thread, input, old_state, new_state);
    let should_materialize_shadow_tree =
        input.shadow_root().is_some() || input_shadow_tree::installed_style_needs_shadow_tree(main_thread, input);
    image_button::update_image_client(input);
    input_shadow_tree::type_changed(main_thread, input, old_state, should_materialize_shadow_tree);

    // 5. Signal a type change for the element. (The Radio Button state uses this, in particular.)
    radio_button_group::signal_a_type_change(main_thread, input);

    // 6. Invoke the value sanitization algorithm, if one is defined for the type attribute's new state.
    // Only the value mode has sanitization algorithms. Leave the stored value in place for the other modes.
    let value_changed = if facts(type_state(input)) & INPUT_FACT_VALUE_MODE_VALUE != 0 {
        let unsanitized_value = core.replace_value(ak::Utf16String::default());
        let value = sanitize_value(main_thread, input, unsanitized_value.clone());
        let changed = value != unsanitized_value;
        core.replace_value(value);
        changed
    } else {
        false
    };
    // NB: The text node of the editor, made again with the shadow tree above, holds the value from before it was
    //     sanitized. The text node of the button states holds their label instead, and is the only other one.
    if !matches!(
        new_state,
        INPUT_TYPE_STATE_SUBMIT_BUTTON | INPUT_TYPE_STATE_RESET_BUTTON | INPUT_TYPE_STATE_BUTTON
    ) && let Some(text_node) = text_node(&input)
    {
        set_text_node_data(main_thread, text_node, &core.value());
    }
    // NB: A value the sanitization shortened leaves the selection past its end, which the change of the relevant value
    //     clamps to it.
    if value_changed {
        relevant_value_was_changed(main_thread, input);
    }

    // 7. Let previouslySelectable be true if setRangeText() previously applied to the element, and false otherwise.
    let previously_selectable = old_facts & INPUT_FACT_SELECTION_APPLIES != 0;

    // 8. Let nowSelectable be true if setRangeText() now applies to the element, and false otherwise.
    let now_selectable = new_facts & INPUT_FACT_SELECTION_APPLIES != 0;

    // 9. If previouslySelectable is false and nowSelectable is true, set the element's text entry cursor position to the
    //    beginning of the text control, and set its selection direction to "none".
    if !previously_selectable && now_selectable {
        set_the_selection_range(
            main_thread,
            input,
            Some(0),
            Some(0),
            SELECTION_DIRECTION_NONE,
            SelectionSource::Dom,
        );
        core.selection_direction.set(SELECTION_DIRECTION_NONE);
    }
}
