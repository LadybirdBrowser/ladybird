/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The button element, https://html.spec.whatwg.org/multipage/form-elements.html#the-button-element, and the popover
//! target attributes of buttons, https://html.spec.whatwg.org/multipage/popover.html#the-popover-target-attributes
//!
//! A button element keeps its type attribute state as the class state of its core, see dom/element_core.rs, and its
//! explicitly set attr-elements in its rare extras, see attr_associated.rs. The popover algorithms are in popover.rs.

use ak::Utf16StringUnits;

use crate::css::state_invalidation::invalidate_after_validity_change;
use crate::dom::attributes::set_an_attribute_value;
use crate::dom::dispatch::fire_command_event;
use crate::dom::document::is_fully_active;
use crate::dom::element::as_element;
use crate::dom::element_core::BUTTON_TYPE_STATE_AUTO;
use crate::dom::element_core::BUTTON_TYPE_STATE_BUTTON;
use crate::dom::element_core::BUTTON_TYPE_STATE_RESET;
use crate::dom::element_core::BUTTON_TYPE_STATE_SUBMIT;
use crate::dom::element_core::INPUT_TYPE_STATE_BUTTON;
use crate::dom::element_core::INPUT_TYPE_STATE_IMAGE_BUTTON;
use crate::dom::element_core::INPUT_TYPE_STATE_RESET_BUTTON;
use crate::dom::element_core::INPUT_TYPE_STATE_SUBMIT_BUTTON;
use crate::dom::element_steps::ActivationEventTarget;
use crate::dom::event::EventRef;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::dom::qualified_name::QualifiedNameImpl;
use crate::dom::queries::is_shadow_including_inclusive_descendant_of;
use crate::dom::strings::units_equal_ascii;
use crate::dom::strings::{BorrowedString, units_start_with_ascii};
use crate::html::attr_associated::ReflectedElementAttribute;
use crate::html::attr_associated::ReflectedTarget;
use crate::html::attr_associated::clear_explicitly_set_attr_element;
use crate::html::attr_associated::get_the_attr_associated_element;
use crate::html::dialog;
use crate::html::form_controls::is_disabled_form_control;
use crate::html::form_controls::is_submit_button;
use crate::html::form_owner::form_owner;
use crate::html::form_owner::submit_button_state_changed;
use crate::html::popover;
use crate::html::presentational_hints::attribute;
use crate::stage::MainThread;
use crate::stage::MayRunScript;

/// The type attribute state of `button`, a button element.
fn type_state(button: NodeRef) -> u8 {
    button
        .element_core()
        .expect("a button element is an element")
        .class_state()
}

/// The creation steps of button elements, which start out with their type attribute in the Auto state.
pub(crate) fn creation_steps(_main_thread: &mut MainThread<'_>, button: NodeRef) {
    button
        .element_core()
        .expect("a button element is an element")
        .set_class_state(BUTTON_TYPE_STATE_AUTO);
}

/// The state of the type attribute of a button element whose value is `value`.
/// https://html.spec.whatwg.org/multipage/form-elements.html#attr-button-type
fn parse_type_attribute(value: Option<Utf16StringUnits<'_>>) -> u8 {
    let Some(value) = value else {
        // The attribute's missing value default and invalid value default are both the Auto state.
        return BUTTON_TYPE_STATE_AUTO;
    };
    if value.eq_ignore_ascii_case("submit") {
        BUTTON_TYPE_STATE_SUBMIT
    } else if value.eq_ignore_ascii_case("reset") {
        BUTTON_TYPE_STATE_RESET
    } else if value.eq_ignore_ascii_case("button") {
        BUTTON_TYPE_STATE_BUTTON
    } else {
        BUTTON_TYPE_STATE_AUTO
    }
}

/// The attribute change steps of button elements.
pub(crate) fn attribute_change_steps(
    main_thread: &mut MayRunScript<'_>,
    button: NodeRef,
    name: &QualifiedNameImpl,
    _old_value: Option<BorrowedString>,
    _value_changed: bool,
) {
    if name.namespace().is_some() {
        return;
    }
    let Utf16StringUnits::Ascii(local_name) = name.local_name().units() else {
        return;
    };
    match local_name {
        b"type" => {
            let state = parse_type_attribute(
                attribute(as_element(main_thread, button), ak::fly_string_raw!("type")).map(|value| value.units()),
            );
            button
                .element_core()
                .expect("a button element is an element")
                .set_class_state(state);
            // NB: The type decides whether the button is a candidate for constraint validation.
            invalidate_after_validity_change(main_thread, button);
        }
        b"popovertarget" => {
            // https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#reflecting-content-attributes-in-idl-attributes:concept-element-attributes-change-ext
            // 1. If localName is not attr or namespace is not null, then return.
            // 2. Set element's explicitly set attr-element to null.
            clear_explicitly_set_attr_element(
                main_thread,
                button,
                ReflectedTarget::Element,
                ReflectedElementAttribute::PopoverTarget,
            );
            return;
        }
        b"commandfor" => {
            // https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#reflecting-content-attributes-in-idl-attributes:concept-element-attributes-change-ext
            // 1. If localName is not attr or namespace is not null, then return.
            // 2. Set element's explicitly set attr-element to null.
            clear_explicitly_set_attr_element(
                main_thread,
                button,
                ReflectedTarget::Element,
                ReflectedElementAttribute::CommandFor,
            );
        }
        b"command" => {}
        _ => return,
    }

    // NB: The type, command and commandfor attributes decide whether the button is a submit button.
    submit_button_state_changed(main_thread, button);
    if let Some(form) = form_owner(button) {
        crate::html::form::default_button_state_maybe_changed(main_thread, form, None, false);
    }
}

/// The value of `button`, a button element, if it has one, which is also its optional value, and otherwise none, for
/// which its value is the empty string and its optional value null.
/// https://html.spec.whatwg.org/multipage/form-elements.html#the-button-element:concept-fe-value
pub(crate) fn optional_value(main_thread: &mut MayRunScript<'_>, button: NodeRef) -> Option<ak::Utf16String> {
    // The element's value is the value of the element's value attribute, if there is one; otherwise the empty string.
    // The element's optional value is the value of the element's value attribute, if there is one; otherwise null.
    attribute(as_element(main_thread, button), ak::fly_string_raw!("value")).map(|value| value.to_utf16_string())
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-button-type
pub(crate) fn type_for_bindings(main_thread: &MainThread<'_>, button: NodeRef) -> &'static str {
    // The type getter steps are:
    // 1. If this is a submit button, then return "submit".
    if is_submit_button(main_thread, button) {
        return "submit";
    }

    // 2. Let state be this's type attribute.
    let state = type_state(button);

    // 3. Assert: state is not in the Submit Button state.
    assert_ne!(state, BUTTON_TYPE_STATE_SUBMIT);

    // 4. If state is in the Auto state, then return "button".
    // 5. Return the keyword value corresponding to state.
    match state {
        BUTTON_TYPE_STATE_RESET => "reset",
        _ => "button",
    }
}

/// A member of HTMLButtonElement that reads or writes a content attribute of the element.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ButtonMember {
    /// https://html.spec.whatwg.org/multipage/form-elements.html#dom-button-type
    Type,
    /// https://html.spec.whatwg.org/multipage/form-elements.html#dom-button-command
    Command,
}

impl ButtonMember {
    /// The raw word of the interned local name of the content attribute that the member writes.
    const fn local_name(self) -> BorrowedString<'static> {
        match self {
            Self::Type => const { BorrowedString::constant("type") },
            Self::Command => const { BorrowedString::constant("command") },
        }
    }
}

/// The getter steps of `member` of `button`, a button element.
pub(crate) fn member(main_thread: &MainThread<'_>, button: NodeRef, member: ButtonMember) -> ak::Utf16String {
    match member {
        ButtonMember::Type => ak::Utf16String::from_ascii(type_for_bindings(main_thread, button).as_bytes()),
        ButtonMember::Command => command(main_thread, button),
    }
}

/// The setter steps of `member` of `button`, a button element, given `value`.
/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#xattr-reflectsetter
pub(crate) fn set_member(
    main_thread: &mut MayRunScript<'_>,
    button: NodeRef,
    member: ButtonMember,
    value: ak::Utf16String,
) {
    // NB: Both members are [ReflectSetter], whose setter steps set the content attribute to the given value.
    set_an_attribute_value(main_thread, button, member.local_name(), value, None, None);
}

/// The keywords of the command attribute, and the states they map to, but for the Custom state.
/// https://html.spec.whatwg.org/multipage/form-elements.html#attr-button-command
const COMMAND_KEYWORDS: [&str; 6] = [
    "toggle-popover",
    "show-popover",
    "hide-popover",
    "close",
    "request-close",
    "show-modal",
];

/// Whether `value` is a custom command keyword: a string that starts with "--".
/// https://html.spec.whatwg.org/multipage/form-elements.html#attr-button-command-custom
fn is_custom_command_keyword(value: Utf16StringUnits<'_>) -> bool {
    units_start_with_ascii(value, "--")
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-button-command
pub(crate) fn command(main_thread: &MainThread<'_>, button: NodeRef) -> ak::Utf16String {
    // The command getter steps are:
    // 1. Let command be this's command attribute.
    let Some(command) = attribute(as_element(main_thread, button), ak::fly_string_raw!("command")) else {
        // 3. If command is in the Unknown state, then return the empty string.
        // NB: The attribute's missing value default is the Unknown state.
        return ak::Utf16String::default();
    };

    // 2. If command is in the Custom state, then return command's value.
    if is_custom_command_keyword(command.units()) {
        return command.to_utf16_string();
    }

    // 4. Return the keyword corresponding to the value of command.
    // NB: The attribute's invalid value default is the Unknown state, for which step 3 returns the empty string.
    COMMAND_KEYWORDS
        .iter()
        .find(|keyword| command.units().eq_ignore_ascii_case(keyword))
        .map_or_else(ak::Utf16String::default, |keyword| {
            ak::Utf16String::from_ascii(keyword.as_bytes())
        })
}

/// Whether `command`, the value the command getter returns, is in the state whose keyword is `keyword`.
pub(crate) fn command_is(command: &ak::Utf16String, keyword: &str) -> bool {
    units_equal_ascii(command.as_units(), keyword)
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#determine-if-command-is-valid
fn determine_if_a_command_is_valid_for_a_target(command: &ak::Utf16String, target: NodeRef) -> bool {
    // 1. If command is in the Unknown state, then return false.
    if command.is_empty() {
        return false;
    }

    // 2. If command is in the Custom state, then return true.
    if is_custom_command_keyword(command.as_units()) {
        return true;
    }

    // 3. If target is not an HTML element, then return false.
    if !target.class_id().is_a(NodeClassId::HTMLElement) {
        return false;
    }

    // 4. If command is in any of the following states:
    //    - Toggle Popover
    //    - Show Popover
    //    - Hide Popover
    //    then return true.
    if command_is(command, "toggle-popover")
        || command_is(command, "show-popover")
        || command_is(command, "hide-popover")
    {
        return true;
    }

    // 5. If this standard does not define is valid command steps for target's local name, then return false.
    // 6. Otherwise, return the result of running target's corresponding is valid command steps given command.
    // NB: Only dialog elements have is valid command steps.
    target.class_id() == NodeClassId::HTMLDialogElement && dialog::is_valid_command(command)
}

/// The activation behavior of button elements.
/// https://html.spec.whatwg.org/multipage/form-elements.html#the-button-element:activation-behaviour
pub(crate) fn activation_behavior(
    main_thread: &mut MayRunScript<'_>,
    element: NodeRef,
    event: EventRef,
    event_target: ActivationEventTarget,
) {
    // A button element element's activation behavior given event is:

    // 1. If element is disabled, then return.
    if is_disabled_form_control(main_thread, element) {
        return;
    }

    // 2. If element's node document is not fully active, then return.
    if !is_fully_active(element.document()) {
        return;
    }

    // AD-HOC: The cancel button of a search input element, a button element in its shadow tree, clears the input.
    if crate::html::input_interaction::clear_search_input_of_cancel_button(main_thread, element) {
        return;
    }

    // 3. If element has a form owner:
    if let Some(form) = form_owner(element) {
        // 1. If element is a submit button, then submit element's form owner from element with userInvolvement set to
        //    event's user navigation involvement, and return.
        if is_submit_button(main_thread, element) {
            crate::html::form::submit_form(
                main_thread,
                form,
                element,
                false,
                crate::html::form::user_navigation_involvement(event),
            );
            return;
        }

        // 2. If element's type attribute is in the Reset Button state, then reset element's form owner, and return.
        if type_state(element) == BUTTON_TYPE_STATE_RESET {
            crate::html::form::reset_form(main_thread, form);
            return;
        }

        // 3. If element's type attribute is in the Auto state, then return.
        if type_state(element) == BUTTON_TYPE_STATE_AUTO {
            return;
        }
    }

    // 4. Let target be the result of running element's get the commandfor-associated element.
    let target = get_the_attr_associated_element(
        main_thread,
        element,
        ReflectedTarget::Element,
        ReflectedElementAttribute::CommandFor,
    );

    // 5. If target is not null:
    if let Some(target) = target {
        // 1. Let command be element's command attribute.
        let command = command(main_thread, element);

        // 2. If the result of determining if a command is valid for a target given command and target is false, then
        //    return.
        if !determine_if_a_command_is_valid_for_a_target(&command, target) {
            return;
        }

        // 3. Let continue be the result of firing an event named command at target, using CommandEvent, with its
        //    command attribute initialized to command, its source attribute initialized to element, and its cancelable
        //    attribute initialized to true.
        // NOTE: DOM standard issue #1328 tracks how to better standardize associated event data in a way which makes
        //       sense on Events. Currently an event attribute initialized to a value cannot also have a getter, and so
        //       an internal slot (or map of additional fields) is required to properly specify this.
        let continue_ = fire_command_event(main_thread, target, element, command.clone());

        // 4. If continue is false, then return.
        if !continue_ {
            return;
        }

        // 5. If target is not connected, then return.
        if !target.is_connected() {
            return;
        }

        // 6. If command is in the Custom state, then return.
        if is_custom_command_keyword(command.as_units()) {
            return;
        }

        // 7. If command is in the Hide Popover state:
        if command_is(&command, "hide-popover") {
            // 1. Let validity be the result of running check popover validity given target, true, and null. If this
            //    throws an exception, catch it, and let validity be false.
            let validity = popover::is_valid_popover(main_thread, target, true);

            // 2. If validity is true, then run the hide popover algorithm given target, true, true, false, and
            //    element.
            if validity {
                popover::hide_popover_from(main_thread, target, element);
            }
        }
        // 8. Otherwise, if command is in the Toggle Popover state:
        else if command_is(&command, "toggle-popover") {
            // 1. Let validity be the result of running check popover validity given target, false, and null. If this
            //    throws an exception, catch it, and let validity be false.
            let validity = popover::is_valid_popover(main_thread, target, false);

            // 2. If validity is true, then run the show popover algorithm given target, false, and element.
            if validity {
                popover::show_popover_from(main_thread, target, element);
            }
            // 3. Otherwise:
            else {
                // 1. Let validity be the result of running check popover validity given target, true, and null. If
                //    this throws an exception, catch it, and let validity be false.
                let validity = popover::is_valid_popover(main_thread, target, true);

                // 2. If validity is true, then run the hide popover algorithm given target, true, true, false, and
                //    element.
                if validity {
                    popover::hide_popover_from(main_thread, target, element);
                }
            }
        }
        // 9. Otherwise, if command is in the Show Popover state:
        else if command_is(&command, "show-popover") {
            // 1. Let validity be the result of running check popover validity given target, false, and null. If this
            //    throws an exception, catch it, and let validity be false.
            let validity = popover::is_valid_popover(main_thread, target, false);

            // 2. If validity is true, then run the show popover algorithm given target, false, and element.
            if validity {
                popover::show_popover_from(main_thread, target, element);
            }
        }
        // 10. Otherwise, if this standard defines command steps for target's local name, then run the corresponding
        //     command steps given target, element, and command.
        // NB: Only dialog elements have command steps.
        else if target.class_id() == NodeClassId::HTMLDialogElement {
            dialog::command_steps(main_thread, target, element, &command);
        }
    }
    // 6. Otherwise, run the popover target attribute activation behavior given element and event's target.
    else if let Some(event_target) = event_target.node {
        popover_target_attribute_activation_behavior(main_thread, element, event_target);
    }
}

/// Whether `node` is a button.
/// https://html.spec.whatwg.org/multipage/forms.html#concept-button
pub(crate) fn is_button(node: NodeRef) -> bool {
    match node.class_id() {
        // https://html.spec.whatwg.org/multipage/form-elements.html#the-button-element:concept-button
        NodeClassId::HTMLButtonElement => true,
        // https://html.spec.whatwg.org/multipage/input.html#submit-button-state-(type=submit):concept-button
        // https://html.spec.whatwg.org/multipage/input.html#image-button-state-(type=image):concept-button
        // https://html.spec.whatwg.org/multipage/input.html#reset-button-state-(type=reset):concept-button
        // https://html.spec.whatwg.org/multipage/input.html#button-state-(type=button):concept-button
        NodeClassId::HTMLInputElement => matches!(
            node.element_core()
                .expect("an input element is an element")
                .class_state(),
            INPUT_TYPE_STATE_SUBMIT_BUTTON
                | INPUT_TYPE_STATE_IMAGE_BUTTON
                | INPUT_TYPE_STATE_RESET_BUTTON
                | INPUT_TYPE_STATE_BUTTON
        ),
        _ => false,
    }
}

/// https://html.spec.whatwg.org/multipage/popover.html#target-popover
pub(crate) fn target_popover(main_thread: &MainThread<'_>, node: NodeRef) -> Option<NodeRef> {
    // To get the target popover given a Node node, perform the following steps. They return an HTML element or null.

    // 1. If node is not a button element, then return node's popover target element.
    if node.class_id() != NodeClassId::HTMLButtonElement {
        return popover_target_element(main_thread, node);
    }

    // 2. If node is disabled, then return null.
    if is_disabled_form_control(main_thread, node) {
        return None;
    }

    // 3. Let target be the result of running node's get the commandfor-associated element.
    // 4. If target is null, then return node's popover target element.
    let Some(target) = get_the_attr_associated_element(
        main_thread,
        node,
        ReflectedTarget::Element,
        ReflectedElementAttribute::CommandFor,
    ) else {
        return popover_target_element(main_thread, node);
    };

    // 5. If node has a form owner:
    //    1. If element is a submit button, then return null.
    //    2. If element's type attribute is in the Reset Button state, then return null.
    //    3. If element's type attribute is in the Auto state, then return null.
    if form_owner(node).is_some() && type_state(node) != BUTTON_TYPE_STATE_BUTTON {
        return None;
    }

    // 6. Let command be node's command attribute.
    // 7. If command is not in the Toggle Popover, Hide Popover, or Show Popover states, then return null.
    let command = attribute(as_element(main_thread, node), ak::fly_string_raw!("command"))?.units();
    if !["toggle-popover", "hide-popover", "show-popover"]
        .iter()
        .any(|state| command.eq_ignore_ascii_case(state))
    {
        return None;
    }

    // 8. If target's popover attribute is in the No Popover state, then return null.
    // NB: The attribute is in the No Popover state exactly where it is missing.
    attribute(as_element(main_thread, target), ak::fly_string_raw!("popover"))?;

    // 9. Return target.
    Some(target)
}

/// https://html.spec.whatwg.org/multipage/popover.html#popover-target-element
pub(crate) fn popover_target_element(main_thread: &MainThread<'_>, node: NodeRef) -> Option<NodeRef> {
    // To get the popover target element given a Node node, perform the following steps. They return an HTML element or
    // null.

    // 1. If node is not a button, then return null.
    if !is_button(node) {
        return None;
    }

    // 2. If node is disabled, then return null.
    if is_disabled_form_control(main_thread, node) {
        return None;
    }

    // 3. If node has a form owner and node is a submit button, then return null.
    if form_owner(node).is_some() && is_submit_button(main_thread, node) {
        return None;
    }

    // 4. Let popoverElement be the result of running node's get the popovertarget-associated element.
    let popover_element = get_the_attr_associated_element(
        main_thread,
        node,
        ReflectedTarget::Element,
        ReflectedElementAttribute::PopoverTarget,
    )
    .filter(|element| element.class_id().is_a(NodeClassId::HTMLElement));

    // 5. If popoverElement is null, then return null.
    let popover_element = popover_element?;

    // 6. If popoverElement's popover attribute is in the No Popover state, then return null.
    // NB: The attribute is in the No Popover state exactly where it is missing.
    attribute(as_element(main_thread, popover_element), ak::fly_string_raw!("popover"))?;

    // 7. Return popoverElement.
    Some(popover_element)
}

/// https://html.spec.whatwg.org/multipage/popover.html#popover-target-attribute-activation-behavior
pub(crate) fn popover_target_attribute_activation_behavior(
    main_thread: &mut MayRunScript<'_>,
    node: NodeRef,
    event_target: NodeRef,
) {
    // To run the popover target attribute activation behavior given a Node node and a Node eventTarget:

    // 1. Let popover be node's popover target element.
    // 2. If popover is null, then return.
    let Some(popover) = popover_target_element(main_thread, node) else {
        return;
    };

    // 3. If eventTarget is a shadow-including inclusive descendant of popover and popover is a shadow-including
    //    descendant of node, then return.
    if is_shadow_including_inclusive_descendant_of(event_target, popover)
        && popover != node
        && is_shadow_including_inclusive_descendant_of(popover, node)
    {
        return;
    }

    // 4. If node's popovertargetaction attribute is in the show state and popover's popover visibility state is
    //    showing, then return.
    // 5. If node's popovertargetaction attribute is in the hide state and popover's popover visibility state is hidden,
    //    then return.
    // NB: The attribute's missing value default and invalid value default are both the toggle state.
    let action = attribute(
        as_element(main_thread, node),
        ak::fly_string_raw!("popovertargetaction"),
    )
    .map(|value| value.units());
    let is_show_action = action.is_some_and(|action| action.eq_ignore_ascii_case("show"));
    let is_hide_action = action.is_some_and(|action| action.eq_ignore_ascii_case("hide"));
    let is_showing = popover::is_showing(popover);
    if is_show_action && is_showing {
        return;
    }
    if is_hide_action && !is_showing {
        return;
    }

    // 6. If popover's popover visibility state is showing, then run the hide popover algorithm given popover, true,
    //    true, false, and node.
    if is_showing {
        popover::hide_popover_from(main_thread, popover, node);
    }
    // 7. Otherwise:
    else {
        // 1. Let validity be the result of running check popover validity given popover, false, and null. If this
        //    throws an exception, catch it, and let validity be false.
        let validity = popover::is_valid_popover(main_thread, popover, false);

        // 2. If validity is true, then run show popover given popover, false, and node.
        if validity {
            popover::show_popover_from(main_thread, popover, node);
        }
    }
}
