/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The activation behavior of the input element, and its input activation behavior in each type attribute state.
//! https://html.spec.whatwg.org/multipage/input.html#the-input-element:activation-behaviour
//!
//! The legacy-pre-activation and legacy-canceled-activation behaviors are in radio_button_group.rs. Firing events and
//! asking the page to show pickers stay in C++, which the steps here reach through hooks::input_step().

use crate::dom::dispatch::{CHANGE, EVENT_INIT_BUBBLES, EVENT_INIT_COMPOSED, INPUT, fire_an_event};
use crate::dom::element::as_element;
use crate::dom::element_core::INPUT_TYPE_STATE_BUTTON;
use crate::dom::element_core::INPUT_TYPE_STATE_CHECKBOX;
use crate::dom::element_core::INPUT_TYPE_STATE_COLOR;
use crate::dom::element_core::INPUT_TYPE_STATE_FILE_UPLOAD;
use crate::dom::element_core::INPUT_TYPE_STATE_IMAGE_BUTTON;
use crate::dom::element_core::INPUT_TYPE_STATE_RADIO_BUTTON;
use crate::dom::element_core::INPUT_TYPE_STATE_RESET_BUTTON;
use crate::dom::element_core::INPUT_TYPE_STATE_SUBMIT_BUTTON;
use crate::dom::entry_node::EntryNode;
use crate::dom::event::EventRef;
use crate::dom::hooks;
use crate::dom::hooks::InputStep;
use crate::dom::hooks::SelectStep;
use crate::dom::node_ref::NodeRef;
use crate::dom::strings::equals_ignoring_ascii_case;
use crate::html::button::popover_target_attribute_activation_behavior;
use crate::html::button::popover_target_element;
use crate::html::data_list_suggestions::show_data_list_suggestions;
use crate::html::focus::RequestedFocusVisibility;
use crate::html::focus::ScrollIntoViewOnFocus;
use crate::html::focus::focus;
use crate::html::form::reset_form;
use crate::html::form::submit_form;
use crate::html::form::user_navigation_involvement;
use crate::html::form_controls::is_disabled_form_control;
use crate::html::form_owner::form_owner;
use crate::html::input_extras::ensure_input_extras;
use crate::html::input_shadow_tree::suggestions_source_element;
use crate::html::input_state::INPUT_FACT_DATA_LIST_SUGGESTIONS;
use crate::html::input_state::INPUT_FACT_HAS_DATE_PICKER;
use crate::html::input_state::facts;
use crate::html::input_state::is_mutable;
use crate::html::input_state::set_is_open;
use crate::html::input_state::supports_a_picker;
use crate::html::input_state::type_state;
use crate::html::presentational_hints::attribute;
use crate::html::radio_button_group::forget_legacy_pre_activation_state;
use crate::html::select_rendering::ShowPickerException;
use crate::html::text_control::INPUT_CHECKED_BEFORE_LEGACY_PRE_ACTIVATION_BEHAVIOR;
use crate::html::text_control::set_user_validity;
use crate::html::text_control::text_control_core;
use crate::stage::MainThread;
use ak::Utf16StringUnits;
use core::ffi::c_void;
use libwebcommon_rust::infra::strings::split_on_commas;
use libwebcommon_rust::mime_sniff::mime_type::MimeType;

/// Whether `input`, an input element, has activation behavior.
pub(crate) fn has_activation_behavior(main_thread: &MainThread<'_>, input: NodeRef) -> bool {
    // https://html.spec.whatwg.org/multipage/input.html#the-input-element:activation-behaviour
    // Input activation runs this element's input activation behavior, if any,
    // and then popover target activation.
    // https://html.spec.whatwg.org/multipage/input.html#button-state-(type=button)
    // Button-state inputs have no input activation behavior.
    //
    // NB: Per spec, input elements have activation behavior even when those
    //     steps are a no-op. However, making a no-op input button the
    //     activation target prevents activation behavior on ancestor anchors.
    //     For compatibility with other browsers, let plain input buttons yield
    //     to ancestors.
    !(type_state(input) == INPUT_TYPE_STATE_BUTTON && popover_target_element(main_thread, input).is_none())
}

/// The activation behavior of input elements, after which what the legacy-pre-activation behavior saved is forgotten,
/// as its legacy-canceled-activation behavior does not run.
pub(crate) fn activation_behavior(main_thread: &mut MainThread<'_>, input: NodeRef, event: EventRef, _: bool) {
    run_activation_behavior(main_thread, input, event);
    forget_legacy_pre_activation_state(input);
}

/// https://html.spec.whatwg.org/multipage/input.html#the-input-element:activation-behaviour
fn run_activation_behavior(main_thread: &mut MainThread<'_>, input: NodeRef, event: EventRef) {
    // The activation behavior for input elements are these steps:

    // 1. If element is not mutable, and element's type attribute is neither in the Checkbox nor in the Radio state, then
    //    return.
    let state = type_state(input);
    if !is_mutable(main_thread, input, facts(state))
        && state != INPUT_TYPE_STATE_CHECKBOX
        && state != INPUT_TYPE_STATE_RADIO_BUTTON
    {
        return;
    }

    // 2. Run element's input activation behavior, if any, and do nothing otherwise.
    run_input_activation_behavior(main_thread, input, event);

    // 3. If element has a form owner and element's type attribute is not in the Button state, then return.
    if form_owner(input).is_some() && type_state(input) != INPUT_TYPE_STATE_BUTTON {
        return;
    }

    // 4. Run the popover target attribute activation behavior given element and event's target.
    if let Some(target) = event.target_node() {
        popover_target_attribute_activation_behavior(main_thread, input, target);
    }
}

/// https://html.spec.whatwg.org/multipage/input.html#input-activation-behavior
fn run_input_activation_behavior(main_thread: &mut MainThread<'_>, input: NodeRef, event: EventRef) {
    match type_state(input) {
        INPUT_TYPE_STATE_CHECKBOX | INPUT_TYPE_STATE_RADIO_BUTTON => {
            // 1. If the element is not connected, then return.
            if !input.is_connected() {
                return;
            }

            // INTEROP: Browsers do not fire input and change events at a radio button that was already checked before
            //          it was activated.
            if type_state(input) == INPUT_TYPE_STATE_RADIO_BUTTON
                && text_control_core(&input).has(INPUT_CHECKED_BEFORE_LEGACY_PRE_ACTIVATION_BEHAVIOR)
            {
                return;
            }

            // INTEROP: The spec doesn't set user validity here, but other engines count a user's click on a checkbox or
            //          radio button as interaction with it.
            if event.is_trusted() {
                set_user_validity(main_thread, input, true);
            }

            // 2. Fire an event named input at the element with the bubbles and composed attributes initialized to true.
            fire_an_event(main_thread, input, INPUT, EVENT_INIT_BUBBLES | EVENT_INIT_COMPOSED);

            // 3. Fire an event named change at the element with the bubbles attribute initialized to true.
            fire_an_event(main_thread, input, CHANGE, EVENT_INIT_BUBBLES);
        }
        // https://html.spec.whatwg.org/multipage/input.html#submit-button-state-(type=submit)
        INPUT_TYPE_STATE_SUBMIT_BUTTON => {
            // The input element represents a button that, when activated, submits the form.
            if is_disabled_form_control(main_thread, input) {
                return;
            }

            // 1. If the element does not have a form owner, then return.
            let Some(form) = form_owner(input) else {
                return;
            };

            // 2. If the element's node document is not fully active, then return.
            if !hooks::is_fully_active(main_thread, input.document()) {
                return;
            }

            // 3. Submit the element's form owner from the element with userInvolvement set to event's user navigation
            //    involvement.
            submit_form(main_thread, form, input, false, user_navigation_involvement(event));
        }
        INPUT_TYPE_STATE_FILE_UPLOAD | INPUT_TYPE_STATE_COLOR => {
            show_the_picker_if_applicable(main_thread, input);
        }
        // https://html.spec.whatwg.org/multipage/input.html#image-button-state-(type=image):input-activation-behavior
        INPUT_TYPE_STATE_IMAGE_BUTTON => {
            // 1. If the element does not have a form owner, then return.
            let Some(form) = form_owner(input) else {
                return;
            };

            // 2. If the element's node document is not fully active, then return.
            if !hooks::is_fully_active(main_thread, input.document()) {
                return;
            }

            // 3. If the user activated the control while explicitly selecting a coordinate, then set the element's
            //    selected coordinate to that coordinate.
            if event.is_trusted() {
                let facts = hooks::hyperlink_activation_facts(main_thread, input, event);
                if facts.is_mouse_event {
                    // NB: The offsets are CSS pixels in fixed point, which are truncated to integers.
                    let coordinate = (facts.offset_x / 64, facts.offset_y / 64);
                    ensure_input_extras(main_thread, input)
                        .selected_coordinate
                        .set(coordinate);
                }
            }

            // 4. Submit the element's form owner from the element with userInvolvement set to event's user navigation
            //    involvement.
            submit_form(main_thread, form, input, false, user_navigation_involvement(event));
        }
        // https://html.spec.whatwg.org/multipage/input.html#reset-button-state-(type=reset)
        INPUT_TYPE_STATE_RESET_BUTTON => {
            // The input element represents a button that, when activated, resets the form.
            if is_disabled_form_control(main_thread, input) {
                return;
            }

            // 1. If the element does not have a form owner, then return.
            let Some(form) = form_owner(input) else {
                return;
            };

            // 2. If the element's node document is not fully active, then return.
            if !hooks::is_fully_active(main_thread, input.document()) {
                return;
            }

            // 3. Reset the form owner from the element.
            reset_form(main_thread, form);
        }
        _ if event.is_trusted() => {
            show_data_list_suggestions(main_thread, input);
        }
        _ => {}
    }
}

/// https://html.spec.whatwg.org/multipage/input.html#show-the-picker,-if-applicable
pub(crate) fn show_the_picker_if_applicable(main_thread: &mut MainThread<'_>, input: NodeRef) {
    // To show the picker, if applicable for an input element element:

    // 1. If element's relevant global object does not have transient activation, then return.
    if !hooks::select_step(main_thread, input, SelectStep::HasTransientActivation, None) {
        return;
    }

    // 2. If element is not mutable, then return.
    let facts = facts(type_state(input));
    if !is_mutable(main_thread, input, facts) {
        return;
    }

    // 3. Consume user activation given element's relevant global object.
    hooks::select_step(main_thread, input, SelectStep::ConsumeUserActivation, None);

    // 4. If element does not support a picker, then return.
    if !supports_a_picker(main_thread, input) {
        return;
    }
    if facts & INPUT_FACT_DATA_LIST_SUGGESTIONS != 0 && suggestions_source_element(main_thread, input).is_none() {
        return;
    }

    // 5. If element is an input element and element's type attribute is in the File Upload state, then run these steps in parallel:
    if type_state(input) == INPUT_TYPE_STATE_FILE_UPLOAD {
        // 1. Optionally, wait until any prior execution of this algorithm has terminated.
        // FIXME: 2. Let dismissed be the result of WebDriver BiDi file dialog opened with element.

        // 3. If dismissed is false:
        //    1. Display a prompt to the user requesting that the user specify some files.
        //       If the multiple attribute is not set on element, there must be no more than one file selected;
        //       otherwise, any number may be selected.
        //       Files can be from the filesystem or created on the fly, e.g., a picture taken from a camera connected
        //       to the user's device.
        //    2. Wait for the user to have made their selection.
        // 4. If dismissed is true or if the user dismissed the prompt without changing their selection,
        //    then queue an element task on the user interaction task source given element to fire an event named cancel at element,
        //    with the bubbles attribute initialized to true.
        // 5. Otherwise, update the file selection for element.
        // NB: The page runs the steps after the prompt once it closes, see HTML::did_select_files().
        set_is_open(input, true);
        hooks::input_step(main_thread, input, InputStep::ShowFilePicker, false);
    }
    // 6. Otherwise, the user agent should show the relevant user interface for selecting a value for element, in the
    //    way it normally would when the user interacts with the control.
    //    When showing such a user interface, it must respect the requirements stated in the relevant parts of the
    //    specification for how element behaves given its type attribute state. (For example, various sections describe
    //    restrictions on the resulting value string.)
    //    This step can have side effects, such as closing other pickers that were previously shown by this algorithm.
    //    (If this closes a file selection picker, then per the above that will lead to firing either input and change
    //    events, or a cancel event.)
    else if type_state(input) == INPUT_TYPE_STATE_COLOR {
        let shows = hooks::input_step(main_thread, input, InputStep::ShowColorPicker, false);
        set_is_open(input, shows);
    } else if facts & INPUT_FACT_HAS_DATE_PICKER != 0 {
        let shows = hooks::input_step(main_thread, input, InputStep::ShowDatePicker, false);
        set_is_open(input, shows);
    } else {
        focus(
            main_thread,
            input,
            ScrollIntoViewOnFocus::Yes,
            RequestedFocusVisibility::Unspecified,
        );
        show_data_list_suggestions(main_thread, input);
    }
}

/// https://html.spec.whatwg.org/multipage/input.html#dom-input-showpicker
pub(crate) fn show_picker(main_thread: &mut MainThread<'_>, input: NodeRef) -> Result<(), ShowPickerException> {
    // The showPicker() method steps are:

    // 1. If this is not mutable, then throw an "InvalidStateError" DOMException.
    let type_state = type_state(input);
    if !is_mutable(main_thread, input, facts(type_state)) {
        return Err(ShowPickerException {
            name: "InvalidStateError",
            message: "Element is not mutable",
        });
    }

    // 2. If this's relevant settings object's origin is not same origin with this's relevant settings object's
    //    top-level origin, and this's type attribute is not in the File Upload state or Color state, then throw a
    //    "SecurityError" DOMException.
    // NOTE: File and Color inputs are exempted from this check for historical reason: their input activation behavior
    //       also shows their pickers, and has never been guarded by an origin check.
    if type_state != INPUT_TYPE_STATE_FILE_UPLOAD
        && type_state != INPUT_TYPE_STATE_COLOR
        && !hooks::select_step(main_thread, input, SelectStep::IsSameOriginWithTopLevelOrigin, None)
    {
        return Err(ShowPickerException {
            name: "SecurityError",
            message: "Cross origin pickers are not allowed",
        });
    }

    // 3. If this's relevant global object does not have transient activation, then throw a "NotAllowedError"
    //    DOMException.
    if !hooks::select_step(main_thread, input, SelectStep::HasTransientActivation, None) {
        return Err(ShowPickerException {
            name: "NotAllowedError",
            message: "Too long since user activation to show picker",
        });
    }

    // 4. Show the picker, if applicable, for this.
    show_the_picker_if_applicable(main_thread, input);
    Ok(())
}

/// Shows the picker of `input`, an input element, if applicable, for C++.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_input_show_the_picker_if_applicable(input: EntryNode<'_>) {
    let (mut main_thread, input) = input.enter();
    show_the_picker_if_applicable(&mut main_thread, input);
}

/// A token of the accept attribute of an input element, which says which files the file picker of the element offers.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AcceptedFileType {
    /// Sound files.
    Audio,
    /// Image files.
    Image,
    /// Video files.
    Video,
    /// Files of the MIME type that the string is the essence of.
    MimeType,
    /// Files with the file extension that the string is.
    Extension,
}

/// https://html.spec.whatwg.org/multipage/input.html#attr-input-accept
/// Hands `push` each token of the accept attribute of `input` that says which files are accepted, in order, with the
/// string of a MIME type or of a file extension.
fn for_each_accepted_file_type(
    main_thread: &MainThread<'_>,
    input: NodeRef,
    mut push: impl FnMut(AcceptedFileType, Option<ak::Utf16String>),
) {
    let Some(accept) =
        attribute(as_element(main_thread, input), ak::fly_string_raw!("accept")).map(|accept| accept.to_utf16_string())
    else {
        return;
    };

    // To obtain the list of tokens from the attribute, the user agent must split the attribute value on commas.
    for value in split_on_commas(&accept.to_utf16()) {
        // If specified, the attribute must consist of a set of comma-separated tokens, each of which must be an ASCII
        // case-insensitive match for one of the following:
        let equals =
            |string: &[u8]| equals_ignoring_ascii_case(Utf16StringUnits::Utf16(value), Utf16StringUnits::Ascii(string));

        // The string "audio/*"
        //     Indicates that sound files are accepted.
        if equals(b"audio/*") {
            push(AcceptedFileType::Audio, None);
        }
        // The string "video/*"
        //     Indicates that video files are accepted.
        else if equals(b"video/*") {
            push(AcceptedFileType::Video, None);
        }
        // The string "image/*"
        //     Indicates that image files are accepted.
        else if equals(b"image/*") {
            push(AcceptedFileType::Image, None);
        }
        // A valid MIME type string with no parameters
        //     Indicates that files of the specified type are accepted.
        else if let Some(mime_type) = MimeType::parse(
            &char::decode_utf16(value.iter().copied())
                .map(|code_point| code_point.unwrap_or(char::REPLACEMENT_CHARACTER))
                .collect::<Vec<_>>(),
        ) && mime_type.parameters().next().is_none()
        {
            let essence = mime_type.essence();
            let essence = format!("{}/{}", essence.type_, essence.subtype);
            push(
                AcceptedFileType::MimeType,
                Some(ak::Utf16String::from_ascii(essence.as_bytes())),
            );
        }
        // A string whose first character is a U+002E FULL STOP character (.)
        //     Indicates that files with the specified file extension are accepted.
        else if value.first() == Some(&u16::from(b'.')) {
            push(
                AcceptedFileType::Extension,
                Some(ak::Utf16String::from_utf16(&value[1..])),
            );
        }
    }
}

/// Hands `push` each token of the accept attribute of `input`, an input element, that says which files are accepted,
/// in order, with the raw word of a reference to the string of a MIME type or of a file extension, which passes to
/// `push`, or 0, for C++, which asks the page to show the file picker.
///
/// # Safety
///
/// The element must be a live input element, the call must be made on the main thread, and the callback must be sound
/// to call with `context`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_input_accepted_file_types(
    input: EntryNode<'_>,
    context: *mut c_void,
    push: unsafe extern "C" fn(*mut c_void, AcceptedFileType, usize),
) {
    let (main_thread, input) = input.enter();
    for_each_accepted_file_type(&main_thread, input, |file_type, value| {
        // SAFETY: Guaranteed by the caller.
        unsafe { push(context, file_type, value.map_or(0, ak::Utf16String::into_raw)) };
    });
}
