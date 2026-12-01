/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The form element, https://html.spec.whatwg.org/multipage/forms.html#the-form-element
//!
//! A form element keeps its relList, its elements collection, the registry of the radio button groups of its
//! controls, its past names map and its planned navigation in its payload, and the flags of form submission and
//! resetting in its class state. The steps here run form submission up to working out the action, and
//! form_submission.rs constructs the entry list and takes the remaining steps.

use core::cell::Cell;
use core::ffi::c_void;
use core::ptr::NonNull;
use std::time::Instant;

use libgc_api::Trace;
use libgc_api::WeakImpl;

use crate::dom::attributes::set_an_attribute_value;
use crate::dom::element::Element;
use crate::dom::element_core::FORM_CONSTRUCTING_ENTRY_LIST;
use crate::dom::element_core::FORM_FIRING_SUBMISSION_EVENTS;
use crate::dom::element_core::FORM_LOCKED_FOR_RESET;
use crate::dom::element_core::INPUT_TYPE_STATE_DATE;
use crate::dom::element_core::INPUT_TYPE_STATE_EMAIL;
use crate::dom::element_core::INPUT_TYPE_STATE_IMAGE_BUTTON;
use crate::dom::element_core::INPUT_TYPE_STATE_LOCAL_DATE_AND_TIME;
use crate::dom::element_core::INPUT_TYPE_STATE_MONTH;
use crate::dom::element_core::INPUT_TYPE_STATE_NUMBER;
use crate::dom::element_core::INPUT_TYPE_STATE_PASSWORD;
use crate::dom::element_core::INPUT_TYPE_STATE_SEARCH;
use crate::dom::element_core::INPUT_TYPE_STATE_TELEPHONE;
use crate::dom::element_core::INPUT_TYPE_STATE_TEXT;
use crate::dom::element_core::INPUT_TYPE_STATE_TIME;
use crate::dom::element_core::INPUT_TYPE_STATE_URL;
use crate::dom::element_core::INPUT_TYPE_STATE_WEEK;
use crate::dom::element_kind_facts::HTML_ELEMENT_IS_SUBMITTABLE;
use crate::dom::element_kind_facts::ladybird_html_element_categories;
use crate::dom::element_objects::PayloadClass;
use crate::dom::element_objects::RustPayload;
use crate::dom::element_objects::payload_class;
use crate::dom::element_steps;
use crate::dom::event::EventRef;
use crate::dom::hooks;
use crate::dom::hooks::FormStep;
use crate::dom::hooks::FormString;
use crate::dom::hooks::TokenListAttribute;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::dom::qualified_name::QualifiedNameImpl;
use crate::dom::rooted_nodes::RootedNodes;
use crate::dom::rooted_nodes::with_rooted_node_list;
use crate::dom::slots::NodeListField;
use crate::dom::strings::BorrowedString;
use crate::dom::strings::StringField;
use crate::dom::strings::units_equal;
use crate::dom::strings::units_equal_ascii;
use crate::dom::trace::WrappableMember;
use crate::html::constraint_validation::is_candidate_for_constraint_validation;
use crate::html::constraint_validation::satisfies_its_constraints;
use crate::html::dialog;
use crate::html::form_controls::is_disabled_form_control;
use crate::html::form_controls::is_submit_button;
use crate::html::form_controls::reset_resettable_elements;
use crate::html::form_owner::associated_elements;
use crate::html::form_owner::default_button;
use crate::html::form_owner::form_owner;
use crate::html::form_owner::is_form_associated_custom_element;
use crate::html::form_owner::is_listed;
use crate::html::form_submission;
use crate::html::option::first_ancestor_of_class;
use crate::html::presentational_hints::attribute_in_no_namespace;
use crate::html::presentational_hints::equals_ignoring_case;
use crate::html::presentational_hints::has_attribute;
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

/// The user navigation involvement "activation", as HTML::UserNavigationInvolvement numbers it.
/// https://html.spec.whatwg.org/multipage/browsing-the-web.html#uni-activation
pub(crate) const USER_NAVIGATION_INVOLVEMENT_ACTIVATION: u8 = 1;

/// The user navigation involvement "none", as HTML::UserNavigationInvolvement numbers it.
/// https://html.spec.whatwg.org/multipage/browsing-the-web.html#uni-none
pub(crate) const USER_NAVIGATION_INVOLVEMENT_NONE: u8 = 2;

/// The states of the method attribute, as FormControlInfrastructure.h numbers them.
/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#attr-fs-method
pub const FORM_METHOD_GET: u8 = 0;
pub const FORM_METHOD_POST: u8 = 1;
pub const FORM_METHOD_DIALOG: u8 = 2;

/// The states of the enctype attribute, as FormControlInfrastructure.h numbers them.
/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#attr-fs-enctype
pub const FORM_ENCTYPE_URLENCODED: u8 = 0;
pub const FORM_ENCTYPE_FORM_DATA: u8 = 1;
pub const FORM_ENCTYPE_TEXT_PLAIN: u8 = 2;

/// The entries of the past names map of a form element.
/// https://html.spec.whatwg.org/multipage/forms.html#past-names-map
struct PastNames {
    /// The name of each entry, with the time it was added to the map.
    names: Vec<(ak::Utf16FlyString, Instant)>,
    /// The element of each entry, at the index of its name.
    elements: NodeListField,
}

/// A field that points at the past names map of a form element, which is allocated as it gets its first entry.
struct PastNamesField(Cell<*mut PastNames>);

// SAFETY: Visits the elements of the map in place, in memory that the form owns, which only the steps of this module
//         grow, write and free while it lives, never a finalizer or sweep callback.
unsafe impl Trace for PastNamesField {
    #[inline(always)]
    fn trace<'c>(&'c self, visitor: &mut libgc_api::Visitor<'c>) {
        if let Some(past_names) = self.get() {
            past_names.elements.trace(visitor);
        }
    }
}

impl PastNamesField {
    #[inline(always)]
    fn get<'a>(&self) -> Option<&'a mut PastNames> {
        // SAFETY: Only this module allocates and frees the map, which lives as long as the form, and no two of its
        //         steps borrow it at once.
        unsafe { self.0.get().as_mut() }
    }

    fn ensure<'a>(&self) -> &'a mut PastNames {
        if self.0.get().is_null() {
            self.0.set(Box::into_raw(Box::new(PastNames {
                names: Vec::new(),
                elements: NodeListField::new(),
            })));
        }
        self.get().expect("the map was allocated")
    }

    fn free(&self) {
        let past_names = self.0.replace(core::ptr::null_mut());
        if !past_names.is_null() {
            // SAFETY: The map was allocated as a Box, and nothing reads it anymore.
            let past_names = unsafe { Box::from_raw(past_names) };
            past_names.elements.free();
        }
    }
}

/// The state of a form element.
#[derive(Trace)]
#[repr(C)]
pub struct FormCore {
    /// The DOMTokenList of the relList IDL attribute, from the first time it is read.
    rel_list: WrappableMember,
    /// The HTMLFormControlsCollection of the elements IDL attribute, from the first time it is read.
    elements: WrappableMember,
    /// The RadioButtonGroupRegistry of the radio buttons whose form owner is the form, which C++ allocates.
    radio_button_group_registry: WrappableMember,
    /// Whether default_button_for_style was set yet.
    #[gc(untraced = "a flag holds no cells")]
    default_button_for_style_initialized: Cell<bool>,
    /// https://html.spec.whatwg.org/multipage/forms.html#past-names-map
    past_names: PastNamesField,
    /// The default button whose :default style is current, so that the old one is restyled once it changes.
    #[gc(untraced = "a weak reference keeps no cell alive")]
    default_button_for_style: Cell<Option<WeakImpl>>,
    /// The task of the planned navigation, as the id of the task in its task queue, or 0 where it is null.
    /// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#planned-navigation
    #[gc(untraced = "a task id holds no cells")]
    planned_navigation: Cell<u64>,
}

impl RustPayload for FormCore {
    const NAME: &'static str = "HTMLFormElement";

    #[inline(always)]
    fn new() -> Self {
        Self {
            rel_list: WrappableMember::null(),
            elements: WrappableMember::null(),
            radio_button_group_registry: WrappableMember::null(),
            default_button_for_style_initialized: Cell::new(false),
            past_names: PastNamesField(Cell::new(core::ptr::null_mut())),
            default_button_for_style: Cell::new(None),
            // Each form element has a planned navigation, which is either null or a task; when the form is first
            // created, its planned navigation must be set to null.
            planned_navigation: Cell::new(0),
        }
    }

    fn release(&self) {
        self.past_names.free();
        drop(self.default_button_for_style.take());
    }
}

const _: () = assert!(size_of::<FormCore>() == 40);

/// The class of the form elements, whose state is a FormCore.
pub(crate) static PAYLOAD: PayloadClass = payload_class::<FormCore>();

/// The core of `form`, a form element.
#[inline(always)]
fn form_core<'a>(form: NodeRef) -> &'a FormCore {
    assert!(form.class_id() == NodeClassId::HTMLFormElement);
    // SAFETY: The payload of a form element is a FormCore, which lives as long as the form.
    unsafe { &*core::ptr::from_ref(form.payload::<FormCore>()) }
}

#[inline(always)]
pub(super) fn has_flag(form: NodeRef, flag: u8) -> bool {
    form.element_core().is_some_and(|core| core.class_state() & flag != 0)
}

#[inline(always)]
pub(super) fn set_flag(form: NodeRef, flag: u8, value: bool) {
    let core = form.element_core().expect("a form element is an element");
    let state = core.class_state();
    core.set_class_state(if value { state | flag } else { state & !flag });
}

/// The id of the task of the planned navigation of `form`, or 0 where it is null.
/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#planned-navigation
pub(super) fn planned_navigation(form: NodeRef) -> u64 {
    form_core(form).planned_navigation.get()
}

/// Sets the planned navigation of `form` to the task whose id is `task_id`, or to null where it is 0.
/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#planned-navigation
pub(super) fn set_planned_navigation(form: NodeRef, task_id: u64) {
    form_core(form).planned_navigation.set(task_id);
}

/// `element` as an element, to read its attributes, for as long as `main_thread` is borrowed.
pub(super) fn as_element<'a>(main_thread: &'a MainThread<'_>, element: NodeRef) -> Element<'a> {
    element.read(main_thread).as_element().expect("the node is an element")
}

/// Whether `element` is an input element whose type attribute is in the Image Button state.
fn is_image_button(element: NodeRef) -> bool {
    element.class_id() == NodeClassId::HTMLInputElement
        && element
            .element_core()
            .is_some_and(|core| core.class_state() == INPUT_TYPE_STATE_IMAGE_BUTTON)
}

/// Whether `element` is submittable.
/// https://html.spec.whatwg.org/multipage/forms.html#category-submit
fn is_submittable(element: NodeRef) -> bool {
    ladybird_html_element_categories[element.class_id().index()] & HTML_ELEMENT_IS_SUBMITTABLE != 0
        || is_form_associated_custom_element(element)
}

/// Whether `element` cannot navigate, `element` being no a element.
/// https://html.spec.whatwg.org/multipage/links.html#cannot-navigate
fn cannot_navigate(main_thread: &mut MainThread<'_>, element: NodeRef) -> bool {
    // An element element cannot navigate if one of the following is true:
    // - element's node document is not fully active
    // - element is not an a element and is not connected.
    !hooks::is_fully_active(main_thread, element.document()) || !element.is_connected()
}

/// Pushes the submittable elements whose form owner is `form`, in tree order, to `list`.
pub(super) fn collect_submittable_elements(form: NodeRef, list: &mut RootedNodes<'_>) {
    let Some(elements) = associated_elements(form) else {
        return;
    };
    for index in 0..elements.len() {
        let element = elements.get(index);
        if is_submittable(element) {
            list.push(element);
        }
    }
}

/// Whether `element` is one of the form controls that the elements collection of `form` has: a listed element whose
/// form owner is `form`, but for input elements in the Image Button state.
/// https://html.spec.whatwg.org/multipage/forms.html#dom-form-elements
fn is_form_control(form: NodeRef, element: NodeRef) -> bool {
    // The elements IDL attribute must return an HTMLFormControlsCollection rooted at the form element's root, whose
    // filter matches listed elements whose form owner is the form element, with the exception of input elements whose
    // type attribute is in the Image Button state, which must, for historical reasons, be excluded from this particular
    // collection.
    !is_image_button(element) && is_listed(element) && form_owner(element) == Some(form)
}

/// The insertion steps of form elements.
pub(crate) fn insertion_steps(main_thread: &mut MainThread<'_>, form: NodeRef) {
    if form.is_connected() {
        hooks::set_has_form_or_fieldset_element(main_thread, form.document());
    }
    let core = form_core(form);
    set_default_button_for_style(core, default_button(form));
    core.default_button_for_style_initialized.set(true);
}

/// The attribute change steps of form elements.
pub(crate) fn attribute_change_steps(
    main_thread: &mut MainThread<'_>,
    form: NodeRef,
    name: &QualifiedNameImpl,
    _old_value: Option<BorrowedString>,
    _value_changed: bool,
) {
    if name.namespace().is_none()
        && units_equal_ascii(name.local_name().units(), "rel")
        && let Some(list) = form_core(form).rel_list.get()
    {
        let value = attribute_in_no_namespace(as_element(main_thread, form), "rel").map(StringField::to_utf16_string);
        hooks::dom_token_list_attribute_changed(main_thread, list, value.as_ref());
    }
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#implicit-submission
pub(crate) fn implicitly_submit_form(main_thread: &mut MainThread<'_>, form: NodeRef) {
    // If the user agent supports letting the user submit a form implicitly (for example, on some platforms hitting the
    // "enter" key while a text control is focused implicitly submits the form), then doing so for a form, whose default
    // button has activation behavior and is not disabled, must cause the user agent to fire a click event at that
    // default button.
    if let Some(default_button) = default_button(form) {
        if hooks::form_step(
            main_thread,
            default_button,
            FormStep::HasActivationBehavior,
            None,
            false,
        ) && !is_disabled_form_control(main_thread, default_button)
        {
            hooks::form_step(main_thread, default_button, FormStep::Click, None, false);
        }
        return;
    }

    // If the form has no submit button, then the implicit submission mechanism must perform the following steps:

    // 1. If the form has more than one field that blocks implicit submission, then return.
    if number_of_fields_blocking_implicit_submission(form) > 1 {
        return;
    }

    // 2. Submit the form element from the form element itself with userInvolvement set to "activation".
    submit_form(main_thread, form, form, false, USER_NAVIGATION_INVOLVEMENT_ACTIVATION);
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#field-that-blocks-implicit-submission
fn number_of_fields_blocking_implicit_submission(form: NodeRef) -> usize {
    // For the purpose of the previous paragraph, an element is a field that blocks implicit submission of a form
    // element if it is an input element whose form owner is that form element and whose type attribute is in one of
    // the following states: Text, Search, Telephone, URL, Email, Password, Date, Month, Week, Time,
    // Local Date and Time, Number.
    let Some(elements) = associated_elements(form) else {
        return 0;
    };
    (0..elements.len())
        .map(|index| elements.get(index))
        .filter(|element| {
            element.class_id() == NodeClassId::HTMLInputElement
                && element.element_core().is_some_and(|core| {
                    matches!(
                        core.class_state(),
                        INPUT_TYPE_STATE_TEXT
                            | INPUT_TYPE_STATE_SEARCH
                            | INPUT_TYPE_STATE_TELEPHONE
                            | INPUT_TYPE_STATE_URL
                            | INPUT_TYPE_STATE_EMAIL
                            | INPUT_TYPE_STATE_PASSWORD
                            | INPUT_TYPE_STATE_DATE
                            | INPUT_TYPE_STATE_MONTH
                            | INPUT_TYPE_STATE_WEEK
                            | INPUT_TYPE_STATE_TIME
                            | INPUT_TYPE_STATE_LOCAL_DATE_AND_TIME
                            | INPUT_TYPE_STATE_NUMBER
                    )
                })
        })
        .count()
}

/// The user navigation involvement of `event`, as HTML::UserNavigationInvolvement numbers it.
/// https://html.spec.whatwg.org/multipage/browsing-the-web.html#event-uni
pub(crate) fn user_navigation_involvement(event: EventRef) -> u8 {
    // For convenience at certain call sites, the user navigation involvement for an Event event is defined as follows:
    // 1. Assert: this algorithm is being called as part of an activation behavior definition.
    // 2. Assert: event's type is "click".
    // 3. If event's isTrusted is initialized to true, then return "activation".
    // 4. Return "none".
    if event.is_trusted() {
        USER_NAVIGATION_INVOLVEMENT_ACTIVATION
    } else {
        USER_NAVIGATION_INVOLVEMENT_NONE
    }
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#concept-fs-novalidate
fn no_validate_state(main_thread: &MainThread<'_>, element: NodeRef) -> bool {
    // The no-validate state of an element is true if the element is a submit button ...
    if !is_submit_button(main_thread, element) {
        return false;
    }

    // ..., and the element's formnovalidate attribute is present, ...
    if has_attribute(as_element(main_thread, element), "formnovalidate") {
        return true;
    }

    // ... or if the element's form owner's novalidate attribute is present, ...
    // ... and false otherwise.
    form_owner(element).is_some_and(|form| has_attribute(as_element(main_thread, form), "novalidate"))
}

/// The value of the attribute of `element` whose qualified name is `name`, where `element` is a submit button that has
/// it, as the formaction, formmethod and formenctype attributes override those of the form owner.
fn submit_button_override<'a>(
    main_thread: &'a MainThread<'_>,
    element: NodeRef,
    name: &str,
) -> Option<&'a StringField> {
    if !is_submit_button(main_thread, element) {
        return None;
    }
    crate::html::presentational_hints::attribute(as_element(main_thread, element), name)
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#concept-fs-action
fn action_of(main_thread: &MainThread<'_>, form: NodeRef, element: NodeRef) -> ak::Utf16String {
    // The action of an element is the value of the element's formaction attribute, if the element is a submit button
    // and has such an attribute, or the value of its form owner's action attribute, if it has one, or else the empty
    // string.
    if is_submit_button(main_thread, element)
        && let Some(action) = attribute_in_no_namespace(as_element(main_thread, element), "formaction")
    {
        return action.to_utf16_string();
    }
    attribute_in_no_namespace(as_element(main_thread, form), "action")
        .map(StringField::to_utf16_string)
        .unwrap_or_default()
}

/// The state of the method attribute whose value is `method`.
/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#form-submission-attributes:attr-fs-method-2
fn method_attribute_to_method_state(method: &StringField) -> u8 {
    let method = method.units();
    if equals_ignoring_case(method, "get") {
        return FORM_METHOD_GET;
    }
    if equals_ignoring_case(method, "post") {
        return FORM_METHOD_POST;
    }
    if equals_ignoring_case(method, "dialog") {
        return FORM_METHOD_DIALOG;
    }
    // The method attribute's invalid value default and missing value default are both the GET state.
    FORM_METHOD_GET
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#concept-fs-method
fn method_of(main_thread: &MainThread<'_>, form: NodeRef, element: NodeRef) -> u8 {
    // If the element is a submit button and has a formmethod attribute, then the element's method is that attribute's
    // state; otherwise, it is the form owner's method attribute's state.
    // NB: formmethod is the same as method, except that it has no missing value default, which is why its state is
    //     only taken where it is present.
    if let Some(method) = submit_button_override(main_thread, element, "formmethod") {
        return method_attribute_to_method_state(method);
    }
    crate::html::presentational_hints::attribute(as_element(main_thread, form), "method")
        .map_or(FORM_METHOD_GET, method_attribute_to_method_state)
}

/// The state of the enctype attribute whose value is `encoding_type`.
/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#form-submission-attributes:attr-fs-enctype-2
fn encoding_type_attribute_to_encoding_type_state(encoding_type: &StringField) -> u8 {
    let encoding_type = encoding_type.units();
    if equals_ignoring_case(encoding_type, "application/x-www-form-urlencoded") {
        return FORM_ENCTYPE_URLENCODED;
    }
    if equals_ignoring_case(encoding_type, "multipart/form-data") {
        return FORM_ENCTYPE_FORM_DATA;
    }
    if equals_ignoring_case(encoding_type, "text/plain") {
        return FORM_ENCTYPE_TEXT_PLAIN;
    }
    // The enctype attribute's invalid value default and missing value default are both the
    // application/x-www-form-urlencoded state.
    FORM_ENCTYPE_URLENCODED
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#concept-fs-enctype
fn encoding_type_of(main_thread: &MainThread<'_>, form: NodeRef, element: NodeRef) -> u8 {
    // If the element is a submit button and has a formenctype attribute, then the element's enctype is that
    // attribute's state; otherwise, it is the form owner's enctype attribute's state.
    // NB: formenctype is the same as enctype, except that it has no missing value default, which is why its state is
    //     only taken where it is present.
    if let Some(encoding_type) = submit_button_override(main_thread, element, "formenctype") {
        return encoding_type_attribute_to_encoding_type_state(encoding_type);
    }
    crate::html::presentational_hints::attribute(as_element(main_thread, form), "enctype")
        .map_or(FORM_ENCTYPE_URLENCODED, encoding_type_attribute_to_encoding_type_state)
}

/// Submits `form` from `submitter`, with the submitted from submit() method flag set where `from_submit_binding` is
/// true, and with userInvolvement set to `user_involvement`.
/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#concept-form-submit
pub(crate) fn submit_form(
    main_thread: &mut MainThread<'_>,
    form: NodeRef,
    submitter: NodeRef,
    from_submit_binding: bool,
    user_involvement: u8,
) {
    // 1. If form cannot navigate, then return.
    if cannot_navigate(main_thread, form) {
        return;
    }

    // 2. If form's constructing entry list is true, then return.
    if has_flag(form, FORM_CONSTRUCTING_ENTRY_LIST) {
        return;
    }

    // 3. Let form document be form's node document.
    let form_document = form.document();

    // 4. If form document's active sandboxing flag set has its sandboxed forms browsing context flag set, then return.
    if hooks::form_step(main_thread, form_document, FormStep::IsSandboxedForms, None, false) {
        return;
    }

    // 5. If the submitted from submit() method flag is not set, then:
    if !from_submit_binding {
        // 1. If form's firing submission events is true, then return.
        if has_flag(form, FORM_FIRING_SUBMISSION_EVENTS) {
            return;
        }

        // 2. Set form's firing submission events to true.
        set_flag(form, FORM_FIRING_SUBMISSION_EVENTS, true);

        // 3. For each element field in the list of submittable elements whose form owner is form, set field's user
        //    validity to true.
        // NB: Setting the user validity runs no script, but restyles the field.
        // SAFETY: The call is made on the main thread.
        unsafe {
            with_rooted_node_list(|fields| {
                collect_submittable_elements(form, fields);
                for index in 0..fields.len() {
                    hooks::form_step(main_thread, fields.get(index), FormStep::SetUserValidity, None, true);
                }
            });
        }

        // 4. If the submitter element's no-validate state is false, then interactively validate the constraints of
        //    form and examine the result. If the result is negative (i.e., the constraint validation concluded that
        //    there were invalid fields and probably informed the user of this), then:
        if !no_validate_state(main_thread, submitter) && !interactively_validate_constraints(main_thread, form) {
            // 1. Set form's firing submission events to false.
            set_flag(form, FORM_FIRING_SUBMISSION_EVENTS, false);

            // 2. Return.
            return;
        }

        // 5. Let submitterButton be null if submitter is form. Otherwise, let submitterButton be submitter.
        let submitter_button = (submitter != form).then_some(submitter);

        // 6. Let shouldContinue be the result of firing an event named submit at form using SubmitEvent, with the
        //    submitter attribute initialized to submitterButton, the bubbles attribute initialized to true, and the
        //    cancelable attribute initialized to true.
        let should_continue = hooks::form_step(main_thread, form, FormStep::FireSubmitEvent, submitter_button, false);

        // 7. Set form's firing submission events to false.
        set_flag(form, FORM_FIRING_SUBMISSION_EVENTS, false);

        // 8. If shouldContinue is false, then return.
        if !should_continue {
            return;
        }

        // 9. If form cannot navigate, then return.
        // NOTE: Cannot navigate is run again as dispatching the submit event could have changed the outcome.
        if cannot_navigate(main_thread, form) {
            return;
        }
    }

    // 6. Let encoding be the result of picking an encoding for the form.
    let encoding = form_submission::pick_an_encoding(main_thread, form);

    // 7. Let entry list be the result of constructing the entry list with form, submitter, and encoding.
    // 8. Assert: entry list is not null.
    let entry_list = form_submission::construct_entry_list(main_thread, form, Some(submitter), Some(&encoding))
        .expect("the form is not constructing an entry list");

    // 9. If form cannot navigate, then return.
    // NOTE: Cannot navigate is run again as dispatching the formdata event in constructing the entry list could have
    //       changed the outcome.
    if cannot_navigate(main_thread, form) {
        return;
    }

    // 10. Let method be the submitter element's method.
    let method = method_of(main_thread, form, submitter);

    // 11. If method is dialog, then:
    if method == FORM_METHOD_DIALOG {
        drop(entry_list);

        // 1. If form does not have an ancestor dialog element, then return.
        // 2. Let subject be form's nearest ancestor dialog element.
        let Some(subject) = first_ancestor_of_class(form, NodeClassId::HTMLDialogElement) else {
            return;
        };

        // 3. Let result be null.
        // 4. If submitter is an input element whose type attribute is in the Image Button state, then:
        //    1. Let (x, y) be the selected coordinate.
        //    2. Set result to the concatenation of x, ",", and y.
        // 5. Otherwise, if submitter is a submit button, then set result to submitter's optional value.
        let result = if is_image_button(submitter) {
            hooks::form_string(main_thread, submitter, FormString::SelectedCoordinate)
        } else if is_submit_button(main_thread, submitter) {
            optional_value(main_thread, submitter)
        } else {
            None
        };

        // 6. Close the dialog subject with result and null.
        dialog::close_the_dialog(main_thread, subject, result, None);

        // 7. Return.
        return;
    }

    // 12. Let action be the submitter element's action.
    let mut action = action_of(main_thread, form, submitter);

    // 13. If action is the empty string, let action be the URL of the form document.
    if action.is_empty() {
        action = hooks::form_string(main_thread, form_document, FormString::DocumentUrl).unwrap_or_default();
    }

    let encoding_type = encoding_type_of(main_thread, form, submitter);
    form_submission::submit_entry_list(
        main_thread,
        form,
        form_document,
        submitter,
        entry_list,
        &action,
        method,
        encoding_type,
        &encoding,
        user_involvement,
    );
}

/// The optional value of `element`, a submit button.
/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#concept-fe-optional-value
fn optional_value(main_thread: &mut MainThread<'_>, element: NodeRef) -> Option<ak::Utf16String> {
    if let Some(form_value) = element_steps::form_value(element.class_id()) {
        return form_value(main_thread, element);
    }
    hooks::form_string(main_thread, element, FormString::OptionalValue)
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#concept-form-reset
pub(crate) fn reset_form(main_thread: &mut MainThread<'_>, form: NodeRef) {
    // 1. Let reset be the result of firing an event named reset at form, with the bubbles and cancelable attributes
    //    initialized to true.
    let reset = hooks::form_step(main_thread, form, FormStep::FireResetEvent, None, false);

    // 2. If reset is true, then invoke the reset algorithm of each resettable element whose form owner is form.
    if reset {
        reset_resettable_elements(main_thread, form);
    }
}

/// https://html.spec.whatwg.org/multipage/forms.html#dom-form-submit
pub(crate) fn submit(main_thread: &mut MainThread<'_>, form: NodeRef) {
    // The submit() method steps are to submit this from this, with submitted from submit() method set to true.
    submit_form(main_thread, form, form, true, USER_NAVIGATION_INVOLVEMENT_NONE);
}

/// Why requestSubmit() threw.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RequestSubmitError {
    /// The submitter is not a submit button, a TypeError.
    NotASubmitButton,
    /// The form owner of the submitter is not the form, a "NotFoundError" DOMException.
    NotOwnedByForm,
}

/// https://html.spec.whatwg.org/multipage/forms.html#dom-form-requestsubmit
pub(crate) fn request_submit(
    main_thread: &mut MainThread<'_>,
    form: NodeRef,
    submitter: Option<NodeRef>,
) -> Result<(), RequestSubmitError> {
    // 1. If submitter is not null, then:
    let submitter = if let Some(submitter) = submitter {
        // 1. If submitter is not a submit button, then throw a TypeError.
        if !is_submit_button(main_thread, submitter) {
            return Err(RequestSubmitError::NotASubmitButton);
        }

        // 2. If submitter's form owner is not this form element, then throw a "NotFoundError" DOMException.
        if form_owner(submitter) != Some(form) {
            return Err(RequestSubmitError::NotOwnedByForm);
        }
        submitter
    }
    // 2. Otherwise, set submitter to this form element.
    else {
        form
    };

    // 3. Submit this form element, from submitter.
    submit_form(main_thread, form, submitter, false, USER_NAVIGATION_INVOLVEMENT_NONE);
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/forms.html#dom-form-reset
pub(crate) fn reset(main_thread: &mut MainThread<'_>, form: NodeRef) {
    // 1. If the form element is marked as locked for reset, then return.
    if has_flag(form, FORM_LOCKED_FOR_RESET) {
        return;
    }

    // 2. Mark the form element as locked for reset.
    set_flag(form, FORM_LOCKED_FOR_RESET, true);

    // 3. Reset the form element.
    reset_form(main_thread, form);

    // 4. Unmark the form element as locked for reset.
    set_flag(form, FORM_LOCKED_FOR_RESET, false);
}

/// Statically validates the constraints of `form`, and pushes the unhandled invalid controls to `unhandled` where the
/// result is negative.
/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#statically-validate-the-constraints
fn statically_validate_constraints(
    main_thread: &mut MainThread<'_>,
    form: NodeRef,
    unhandled_invalid_controls: &mut RootedNodes<'_>,
) -> bool {
    // SAFETY: The call is made on the main thread.
    unsafe {
        with_rooted_node_list(|controls| {
            // 1. Let controls be a list of all the submittable elements whose form owner is form, in tree order.
            collect_submittable_elements(form, controls);

            // 2. Let invalid controls be an initially empty list of elements.
            with_rooted_node_list(|invalid_controls| {
                // 3. For each element field in controls, in tree order:
                for index in 0..controls.len() {
                    let field = controls.get(index);
                    // 1. If field is not a candidate for constraint validation, then move on to the next element.
                    if !is_candidate_for_constraint_validation(main_thread, field) {
                        continue;
                    }
                    // 2. Otherwise, if field satisfies its constraints, then move on to the next element.
                    if satisfies_its_constraints(main_thread, field) {
                        continue;
                    }
                    // 3. Otherwise, add field to invalid controls.
                    invalid_controls.push(field);
                }

                // 4. If invalid controls is empty, then return a positive result.
                if invalid_controls.is_empty() {
                    return true;
                }

                // 5. Let unhandled invalid controls be an initially empty list of elements.
                // 6. For each element field in invalid controls, if any, in tree order:
                for index in 0..invalid_controls.len() {
                    let field = invalid_controls.get(index);
                    // 1. Let notCanceled be the result of firing an event named invalid at field, with the cancelable
                    //    attribute initialized to true.
                    let not_canceled = hooks::form_step(main_thread, field, FormStep::FireInvalidEvent, None, false);
                    // 2. If notCanceled is true, then add field to unhandled invalid controls.
                    if not_canceled {
                        unhandled_invalid_controls.push(field);
                    }
                }

                // 7. Return a negative result with the list of elements in the unhandled invalid controls list.
                false
            })
        })
    }
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#interactively-validate-the-constraints
fn interactively_validate_constraints(main_thread: &mut MainThread<'_>, form: NodeRef) -> bool {
    // SAFETY: The call is made on the main thread.
    unsafe {
        with_rooted_node_list(|unhandled_invalid_controls| {
            // 1. Statically validate the constraints of form, and let unhandled invalid controls be the list of
            //    elements returned if the result was negative.
            // 2. If the result was positive, then return that result.
            if statically_validate_constraints(main_thread, form, unhandled_invalid_controls) {
                return true;
            }

            // 3. Report the problems with the constraints of at least one of the elements given in unhandled invalid
            //    controls to the user.
            //    - User agents may focus one of those elements in the process, by running the focusing steps for that
            //      element, and may change the scrolling position of the document, or perform some other action that
            //      brings the element to the user's attention. For elements that are form-associated custom elements,
            //      user agents should use their validation anchor instead, for the purposes of these actions.
            //    - User agents may report more than one constraint violation.
            //    - User agents may coalesce related constraint violation reports if appropriate (e.g. if multiple
            //      radio buttons in a group are marked as required, only one error need be reported).
            //    - If one of the controls is not being rendered (e.g. it has the hidden attribute set), then user
            //      agents may report a script error.
            for index in 0..unhandled_invalid_controls.len() {
                let control = unhandled_invalid_controls.get(index);
                if hooks::form_step(main_thread, control, FormStep::ShowValidationMessage, None, false) {
                    break;
                }
            }

            // 4. Return a negative result.
            false
        })
    }
}

/// https://html.spec.whatwg.org/multipage/forms.html#dom-form-checkvalidity
pub(crate) fn check_validity(main_thread: &mut MainThread<'_>, form: NodeRef) -> bool {
    // The checkValidity() method, when invoked, must run the statically validate the constraints algorithm on the form
    // element, and return true if the constraint validation return a positive result, and false if it returned a
    // negative result.
    // SAFETY: The call is made on the main thread.
    unsafe { with_rooted_node_list(|unhandled| statically_validate_constraints(main_thread, form, unhandled)) }
}

/// https://html.spec.whatwg.org/multipage/forms.html#dom-form-reportvalidity
pub(crate) fn report_validity(main_thread: &mut MainThread<'_>, form: NodeRef) -> bool {
    // The reportValidity() method, when invoked, must run the interactively validate the constraints algorithm on the
    // form element, and return true if the constraint validation return a positive result, and false if it returned a
    // negative result.
    interactively_validate_constraints(main_thread, form)
}

/// https://html.spec.whatwg.org/multipage/forms.html#dom-form-rellist
pub(crate) fn rel_list(main_thread: &mut MainThread<'_>, form: NodeRef) -> NonNull<c_void> {
    // The relList IDL attribute must reflect the rel content attribute.
    if let Some(list) = form_core(form).rel_list.get() {
        return list;
    }
    let list = hooks::create_dom_token_list(main_thread, form, TokenListAttribute::Rel);
    form_core(form).rel_list.set(list);
    list
}

/// https://html.spec.whatwg.org/multipage/forms.html#dom-form-elements
pub(crate) fn elements(main_thread: &mut MainThread<'_>, form: NodeRef) -> NonNull<c_void> {
    if let Some(collection) = form_core(form).elements.get() {
        return collection;
    }
    let collection = hooks::create_form_controls_collection(main_thread, form);
    form_core(form).elements.set(collection);
    collection
}

/// https://html.spec.whatwg.org/multipage/forms.html#dom-form-length
pub(crate) fn length(main_thread: &mut MainThread<'_>, form: NodeRef) -> u32 {
    // The length IDL attribute must return the number of nodes represented by the elements collection.
    // NB: The collection keeps its elements until the tree or the form controls change.
    let collection = elements(main_thread, form);
    hooks::form_controls_collection_length(main_thread, collection)
}

/// https://html.spec.whatwg.org/multipage/forms.html#dom-form-item
pub(crate) fn item(main_thread: &mut MainThread<'_>, form: NodeRef, index: u32) -> Option<NodeRef> {
    // To determine the value of an indexed property for a form element, the user agent must return the value returned
    // by the item method on the elements collection, when invoked with the given index as its argument.
    let collection = elements(main_thread, form);
    hooks::form_controls_collection_item(main_thread, collection, index)
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-fs-action
pub(crate) fn action(main_thread: &mut MainThread<'_>, form: NodeRef) -> ak::Utf16String {
    // The action IDL attribute must reflect the content attribute of the same name, except that on getting, when the
    // content attribute is missing or its value is the empty string, the element's node document's URL must be
    // returned instead.
    let action = attribute_in_no_namespace(as_element(main_thread, form), "action")
        .filter(|action| !action.is_empty())
        .map(StringField::to_utf16_string);
    let Some(action) = action else {
        return hooks::form_string(main_thread, form.document(), FormString::DocumentUrl).unwrap_or_default();
    };
    hooks::encoding_parse_and_serialize_url(main_thread, form, &action).unwrap_or_default()
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-fs-action
pub(crate) fn set_action(main_thread: &mut MainThread<'_>, form: NodeRef, value: ak::Utf16String) {
    let local_name = ak::Utf16FlyString::from_utf8("action");
    set_an_attribute_value(main_thread, form, local_name.raw_identity(), value, 0, 0);
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-fs-formaction
pub(crate) fn form_action(main_thread: &mut MainThread<'_>, element: NodeRef) -> ak::Utf16String {
    // The formAction IDL attribute must reflect the formaction content attribute, except that on getting, when the
    // content attribute is missing or its value is the empty string, the element's node document's URL must be
    // returned instead.
    let form_action = crate::html::presentational_hints::attribute(as_element(main_thread, element), "formaction")
        .filter(|form_action| !form_action.is_empty())
        .map(StringField::to_utf16_string);
    let Some(form_action) = form_action else {
        return hooks::form_string(main_thread, element.document(), FormString::DocumentUrl).unwrap_or_default();
    };
    hooks::encoding_parse_and_serialize_url(main_thread, element, &form_action).unwrap_or_default()
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-fs-formaction
pub(crate) fn set_form_action(main_thread: &mut MainThread<'_>, element: NodeRef, value: ak::Utf16String) {
    let local_name = ak::Utf16FlyString::from_utf8("formaction");
    set_an_attribute_value(main_thread, element, local_name.raw_identity(), value, 0, 0);
}

/// The value of the name attribute of `element`, which Element::name() caches in C++.
pub(super) fn name_attribute<'a>(main_thread: &'a MainThread<'_>, element: NodeRef) -> Option<&'a StringField> {
    attribute_in_no_namespace(as_element(main_thread, element), "name")
}

/// Whether `element` has an id attribute or a name attribute equal to `name`.
fn id_or_name_is(main_thread: &MainThread<'_>, element: NodeRef, name: ak::Utf16StringUnits<'_>) -> bool {
    as_element(main_thread, element)
        .id()
        .is_some_and(|id| units_equal(id.units(), name))
        || name_attribute(main_thread, element).is_some_and(|value| units_equal(value.units(), name))
}

/// Whether `element` is a candidate of the named property `name` of `form`: a form control, or where `images` is true,
/// an img element whose form owner is `form`, that has an id or name attribute equal to `name`.
/// https://html.spec.whatwg.org/multipage/forms.html#dom-form-nameditem
fn is_named_item_candidate(
    main_thread: &MainThread<'_>,
    form: NodeRef,
    element: NodeRef,
    name: ak::Utf16StringUnits<'_>,
    images: bool,
) -> bool {
    let matches_kind = if images {
        element.class_id() == NodeClassId::HTMLImageElement && form_owner(element) == Some(form)
    } else {
        is_form_control(form, element)
    };
    matches_kind && id_or_name_is(main_thread, element, name)
}

/// The named property `name` of `form`: its candidate where it has one, or its entry in the past names map where it has
/// none, or what NamedItem::Many says to build where it has more than one.
pub(crate) enum NamedItem {
    None,
    One(NodeRef),
    /// A live RadioNodeList of the candidates, the img elements where `images` is true.
    Many {
        images: bool,
    },
}

/// https://html.spec.whatwg.org/multipage/forms.html#dom-form-nameditem
pub(crate) fn named_item(main_thread: &MainThread<'_>, form: NodeRef, name: &ak::Utf16FlyString) -> NamedItem {
    // To determine the value of a named property name for a form element, the user agent must run the following steps:
    let name_units = name.as_units();

    // 1. Let candidates be a live RadioNodeList object containing all the listed elements, whose form owner is the
    //    form element, that have either an id attribute or a name attribute equal to name, with the exception of input
    //    elements whose type attribute is in the Image Button state, in tree order.
    // 2. If candidates is empty, let candidates be a live RadioNodeList object containing all the img elements, whose
    //    form owner is the form element, that have either an id attribute or a name attribute equal to name, in tree
    //    order.
    // OPTIMIZATION: The associated elements are in tree order, so the candidates are found by walking them instead of
    //               by building a live list over the whole tree. Only step 4 hands a list to the caller, so that is the
    //               only place one is built.
    let mut first_candidate = None;
    let mut candidate_count = 0;
    let mut images = false;
    if let Some(elements) = associated_elements(form) {
        for candidate_images in [false, true] {
            images = candidate_images;
            for index in 0..elements.len() {
                let element = elements.get(index);
                if is_named_item_candidate(main_thread, form, element, name_units, images) {
                    first_candidate.get_or_insert(element);
                    candidate_count += 1;
                }
            }
            if candidate_count != 0 {
                break;
            }
        }
    }

    let past_names = &form_core(form).past_names;

    // 3. If candidates is empty, name is the name of one of the entries in the form element's past names map: return
    //    the object associated with name in that map.
    let Some(first_candidate) = first_candidate else {
        return past_names
            .get()
            .and_then(|past_names| {
                past_names
                    .names
                    .iter()
                    .position(|(past_name, _)| past_name == name)
                    .map(|index| past_names.elements.get(index))
            })
            .map_or(NamedItem::None, NamedItem::One);
    };

    // 4. If candidates contains more than one node, return candidates.
    if candidate_count > 1 {
        return NamedItem::Many { images };
    }

    // 5. Otherwise, candidates contains exactly one node. Add a mapping from name to the node in candidates in the form
    //    element's past names map, replacing the previous entry with the same name, if any.
    let past_names = past_names.ensure();
    if let Some(index) = past_names.names.iter().position(|(past_name, _)| past_name == name) {
        past_names.names.remove(index);
        past_names.elements.remove(index);
    }
    past_names.names.push((name.clone(), Instant::now()));
    past_names.elements.push(first_candidate);

    // 6. Return the node in candidates.
    NamedItem::One(first_candidate)
}

/// Removes the entries of `element` from the past names map of `form`, whose form owner `element` was.
pub(crate) fn remove_past_names_of_associated_element(form: NodeRef, element: NodeRef) {
    // If an element listed in a form element's past names map changes form owner, then its entries must be removed from
    // that map.
    let Some(past_names) = form_core(form).past_names.get() else {
        return;
    };
    let mut index = 0;
    while index < past_names.names.len() {
        if past_names.elements.get(index) == element {
            past_names.names.remove(index);
            past_names.elements.remove(index);
        } else {
            index += 1;
        }
    }
}

/// Whether `name` is a supported property name of `form`.
fn is_supported_property_name(main_thread: &MainThread<'_>, form: NodeRef, name: ak::Utf16StringUnits<'_>) -> bool {
    // OPTIMIZATION: This finds whether supported_property_names() has the name without sorting or allocating.
    if let Some(elements) = associated_elements(form) {
        for index in 0..elements.len() {
            let candidate = elements.get(index);
            if (is_form_control(form, candidate) || candidate.class_id() == NodeClassId::HTMLImageElement)
                && id_or_name_is(main_thread, candidate, name)
            {
                return true;
            }
        }
    }
    form_core(form).past_names.get().is_some_and(|past_names| {
        past_names
            .names
            .iter()
            .any(|(past_name, _)| units_equal(past_name.as_units(), name))
    })
}

/// https://html.spec.whatwg.org/multipage/forms.html#the-form-element:supported-property-names
fn supported_property_names(main_thread: &MainThread<'_>, form: NodeRef) -> Vec<ak::Utf16FlyString> {
    // The supported property names consist of the names obtained from the following algorithm, in the order obtained
    // from this algorithm:

    // 1. Let sourced names be an initially empty ordered list of tuples consisting of a string, an element, a source,
    //    where the source is either id, name, or past, and, if the source is past, an age.
    // NB: The associated elements are in tree order, so the index of an element among them stands in for its tree
    //     position. The sources are 0 for id, 1 for name and 2 for past, and the age is the time an entry was added,
    //     so that the oldest entry has the earliest time.
    struct SourcedName {
        name: ak::Utf16FlyString,
        element_index: usize,
        source: u8,
        added: Option<Instant>,
    }
    let mut sourced_names = Vec::new();

    let elements = associated_elements(form);
    let element_count = elements.map_or(0, NodeListField::len);
    let element_at = |index| elements.expect("the form has associated elements").get(index);
    let add_id_and_name = |sourced_names: &mut Vec<SourcedName>, element_index: usize, candidate: NodeRef| {
        // 1. If candidate has an id attribute, add an entry to sourced names with that id attribute's value as the
        //    string, candidate as the element, and id as the source.
        if let Some(id) = as_element(main_thread, candidate).id() {
            sourced_names.push(SourcedName {
                name: id.to_fly_string(),
                element_index,
                source: 0,
                added: None,
            });
        }
        // 2. If candidate has a name attribute, add an entry to sourced names with that name attribute's value as the
        //    string, candidate as the element, and name as the source.
        if let Some(name) = name_attribute(main_thread, candidate) {
            sourced_names.push(SourcedName {
                name: ak::Utf16FlyString::from_utf16_string(&name.to_utf16_string()),
                element_index,
                source: 1,
                added: None,
            });
        }
    };

    // 2. For each listed element candidate whose form owner is the form element, with the exception of any input
    //    elements whose type attribute is in the Image Button state:
    for element_index in 0..element_count {
        let candidate = element_at(element_index);
        if is_form_control(form, candidate) {
            add_id_and_name(&mut sourced_names, element_index, candidate);
        }
    }

    // 3. For each img element candidate whose form owner is the form element:
    // NB: Every associated element of the form has the form as its form owner.
    for element_index in 0..element_count {
        let candidate = element_at(element_index);
        if candidate.class_id() == NodeClassId::HTMLImageElement {
            add_id_and_name(&mut sourced_names, element_index, candidate);
        }
    }

    // 4. For each entry past entry in the past names map add an entry to sourced names with the past entry's name as
    //    the string, past entry's element as the element, past as the source, and the length of time past entry has
    //    been in the past names map as the age.
    if let Some(past_names) = form_core(form).past_names.get() {
        for (index, (name, added)) in past_names.names.iter().enumerate() {
            let element = past_names.elements.get(index);
            let element_index = (0..element_count)
                .find(|candidate_index| element_at(*candidate_index) == element)
                .expect("the element of a past name is an associated element of the form");
            sourced_names.push(SourcedName {
                name: name.clone(),
                element_index,
                source: 2,
                added: Some(*added),
            });
        }
    }

    // 5. Sort sourced names by tree order of the element entry of each tuple, sorting entries with the same element by
    //    putting entries whose source is id first, then entries whose source is name, and finally entries whose source
    //    is past, and sorting entries with the same element and source by their age, oldest first.
    sourced_names.sort_by(|lhs, rhs| {
        lhs.element_index
            .cmp(&rhs.element_index)
            .then(lhs.source.cmp(&rhs.source))
            .then(lhs.added.cmp(&rhs.added))
    });

    // 6. Remove any entries in sourced names that have the empty string as their name.
    // 7. Remove any entries in sourced names that have the same name as an earlier entry in the map.
    // 8. Return the list of names from sourced names, maintaining their relative order.
    let mut names: Vec<ak::Utf16FlyString> = Vec::with_capacity(sourced_names.len());
    let mut seen = hashbrown::HashSet::with_capacity(sourced_names.len());
    for sourced_name in sourced_names {
        if sourced_name.name.is_empty() {
            continue;
        }
        if seen.insert(sourced_name.name.raw_identity()) {
            names.push(sourced_name.name);
        }
    }
    names
}

/// Sets the default button whose :default style is current to `button`.
fn set_default_button_for_style(core: &FormCore, button: Option<NodeRef>) {
    // SAFETY: The button is a live cell, and the caller is on the main thread, which owns the heap.
    let weak = button.map(|button| unsafe { WeakImpl::for_cell(NonNull::from(button.cell()).cast()) });
    drop(core.default_button_for_style.replace(weak));
}

/// The default button whose :default style is current, or none where it has none or it died.
fn default_button_for_style(core: &FormCore) -> Option<NodeRef> {
    // SAFETY: Only this module writes the field, never while it is read, and on the main thread.
    let weak = unsafe { &*core.default_button_for_style.as_ptr() };
    // SAFETY: The cell of a live weak reference is a live element.
    weak.as_ref()?
        .cell()
        .map(|cell| unsafe { NodeRef::from_cell_unchecked(cell.cast()) })
}

/// Restyles the old and the new default button of `form`, where its default button may have changed, and
/// `element_with_known_previous_state`, whose :default state was `previous_state`, where it is given.
pub(crate) fn default_button_state_maybe_changed(
    main_thread: &mut MainThread<'_>,
    form: NodeRef,
    element_with_known_previous_state: Option<NodeRef>,
    previous_state: bool,
) {
    let core = form_core(form);
    let new_default_button = default_button(form);
    let mut invalidate = |element: NodeRef, previous_state: bool| {
        hooks::form_step(
            main_thread,
            element,
            FormStep::InvalidateStyleAfterDefaultStateChange,
            None,
            previous_state,
        );
    };

    if !core.default_button_for_style_initialized.get() {
        set_default_button_for_style(core, new_default_button);
        core.default_button_for_style_initialized.set(true);
        if let Some(element) = element_with_known_previous_state {
            invalidate(element, previous_state);
        }
        return;
    }

    let old_default_button = default_button_for_style(core);
    if let Some(element) = element_with_known_previous_state {
        invalidate(element, previous_state);
    }
    if let Some(old_default_button) = old_default_button
        && Some(old_default_button) != element_with_known_previous_state
    {
        invalidate(old_default_button, true);
    }
    if let Some(new_default_button) = new_default_button
        && Some(new_default_button) != old_default_button
        && Some(new_default_button) != element_with_known_previous_state
    {
        invalidate(new_default_button, false);
    }

    set_default_button_for_style(core, new_default_button);
}

/// The form element `form` as a NodeRef, for the entry points below.
///
/// # Safety
///
/// `form` must be a live form element, and the call must be made on the main thread.
unsafe fn form_ref(form: &NodeCell, main_thread: &MainThread<'_>) -> NodeRef {
    // SAFETY: Guaranteed by the caller.
    let form = unsafe { NodeRef::from_cell(form, main_thread) };
    assert!(form.class_id() == NodeClassId::HTMLFormElement);
    form
}

/// Submits `form` from `submitter`, with userInvolvement set to `user_involvement`, as HTML::UserNavigationInvolvement
/// numbers it, for C++.
/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#concept-form-submit
///
/// # Safety
///
/// The form and the submitter must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_submit_form(form: &NodeCell, submitter: &NodeCell, user_involvement: u8) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The form is live.
    let form = unsafe { form_ref(form, &main_thread) };
    // SAFETY: The submitter is live.
    let submitter = unsafe { NodeRef::from_cell(submitter, &main_thread) };
    submit_form(&mut main_thread, form, submitter, false, user_involvement);
}

/// Submits `form` implicitly, for C++.
/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#implicit-submission
///
/// # Safety
///
/// The form must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_implicitly_submit_form(form: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The form is live.
    let form = unsafe { form_ref(form, &main_thread) };
    implicitly_submit_form(&mut main_thread, form);
}

/// Resets `form`, for C++.
/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#concept-form-reset
///
/// # Safety
///
/// The form must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_reset_form(form: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The form is live.
    let form = unsafe { form_ref(form, &main_thread) };
    reset_form(&mut main_thread, form);
}

/// Restyles the old and the new default button of `form` and `element`, an input element whose :default state was
/// `was_default` and whose type changed, for C++.
///
/// # Safety
///
/// The form and the element must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_form_default_button_state_maybe_changed(
    form: &NodeCell,
    element: &NodeCell,
    was_default: bool,
) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The form is live.
    let form = unsafe { form_ref(form, &main_thread) };
    // SAFETY: The element is live.
    let element = unsafe { NodeRef::from_cell(element, &main_thread) };
    default_button_state_maybe_changed(&mut main_thread, form, Some(element), was_default);
}

/// The RadioButtonGroupRegistry of `form`, as the start of its cell, or null where it has none yet, for C++.
///
/// # Safety
///
/// The form must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_form_radio_button_group_registry(form: &NodeCell) -> *mut c_void {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The form is live.
    let form = unsafe { form_ref(form, &main_thread) };
    form_core(form)
        .radio_button_group_registry
        .get()
        .map_or(core::ptr::null_mut(), NonNull::as_ptr)
}

/// Gives `form` the RadioButtonGroupRegistry whose cell starts at `registry`, which C++ allocated for it.
///
/// # Safety
///
/// The form and the registry must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_form_set_radio_button_group_registry(form: &NodeCell, registry: NonNull<c_void>) {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The form is live.
    let form = unsafe { form_ref(form, &main_thread) };
    form_core(form).radio_button_group_registry.set(registry);
}

/// Sets the planned navigation of `form` to the task whose id is `task_id`, or to null where it is 0, for C++.
/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#planned-navigation
///
/// # Safety
///
/// The form must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_form_set_planned_navigation(form: &NodeCell, task_id: u64) {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The form is live.
    let form = unsafe { form_ref(form, &main_thread) };
    set_planned_navigation(form, task_id);
}

/// Whether `element` is in the elements collection of `form`, for the filter of that collection in C++.
/// https://html.spec.whatwg.org/multipage/forms.html#dom-form-elements
///
/// # Safety
///
/// The form and the element must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_form_is_form_control(form: &NodeCell, element: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The form is live.
    let form = unsafe { form_ref(form, &main_thread) };
    // SAFETY: The element is live.
    let element = unsafe { NodeRef::from_cell(element, &main_thread) };
    is_form_control(form, element)
}

/// The indexed property `index` of `form`, or null where it has none, for the bindings in C++.
/// https://html.spec.whatwg.org/multipage/forms.html#dom-form-item
///
/// # Safety
///
/// The form must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_form_item(form: &NodeCell, index: u32) -> *const NodeCell {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The form is live.
    let form = unsafe { form_ref(form, &main_thread) };
    item(&mut main_thread, form, index).map_or(core::ptr::null(), |element| element.cell() as *const NodeCell)
}

/// The named property of `form` whose name is the fly string whose raw word is `name`, for the bindings in C++: the node
/// to return, or null, with `many` set to 1 where a RadioNodeList of the form controls that are its candidates is to be
/// returned instead, and to 2 where one of the img elements that are is.
/// https://html.spec.whatwg.org/multipage/forms.html#dom-form-nameditem
///
/// # Safety
///
/// The form and the string must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_form_named_item(form: &NodeCell, name: usize, many: &mut u8) -> *const NodeCell {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The form is live.
    let form = unsafe { form_ref(form, &main_thread) };
    // SAFETY: The caller lends the string for the call.
    let name = unsafe { ak::Utf16FlyString::from_raw_borrowed(name) };
    *many = 0;
    match named_item(&main_thread, form, &name) {
        NamedItem::None => core::ptr::null(),
        NamedItem::One(node) => node.cell() as *const NodeCell,
        NamedItem::Many { images } => {
            *many = if images { 2 } else { 1 };
            core::ptr::null()
        }
    }
}

/// Whether `element` is in the RadioNodeList that the named property of `form` whose name is the string whose raw word
/// is `name` returns, of img elements where `images` is true, for the filter of that list in C++.
/// https://html.spec.whatwg.org/multipage/forms.html#dom-form-nameditem
///
/// # Safety
///
/// The form, the element and the string must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_form_is_named_item_candidate(
    form: &NodeCell,
    element: &NodeCell,
    name: usize,
    images: bool,
) -> bool {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The form is live.
    let form = unsafe { form_ref(form, &main_thread) };
    // SAFETY: The element is live.
    let element = unsafe { NodeRef::from_cell(element, &main_thread) };
    if element.element_core().is_none() {
        return false;
    }
    // SAFETY: The caller lends the string for the call.
    let name = unsafe { ak::Utf16String::from_raw_borrowed(name) };
    is_named_item_candidate(&main_thread, form, element, name.as_units(), images)
}

/// Whether the fly string whose raw word is `name` is a supported property name of `node`, a node of a shell class with
/// named properties, for its Bindings::Wrappable override.
///
/// # Safety
///
/// The node and the string must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_is_supported_property_name(node: &NodeCell, name: usize) -> bool {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The node is a live form element, the only shell class with named properties.
    let form = unsafe { form_ref(node, &main_thread) };
    // SAFETY: The caller lends the string for the call.
    let name = unsafe { ak::Utf16FlyString::from_raw_borrowed(name) };
    is_supported_property_name(&main_thread, form, name.as_units())
}

/// Calls `append` with `names` and the raw word of each supported property name of `node`, a node of a shell class
/// with named properties, in order, for its Bindings::Wrappable override, which takes a reference to each.
///
/// # Safety
///
/// The node must be live, `append` must be callable with `names`, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_supported_property_names(
    node: &NodeCell,
    names: *mut c_void,
    append: unsafe extern "C" fn(names: *mut c_void, name: usize),
) {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The node is a live form element, the only shell class with named properties.
    let form = unsafe { form_ref(node, &main_thread) };
    for name in supported_property_names(&main_thread, form) {
        // SAFETY: Guaranteed by the caller, and the string lives for the call.
        unsafe { append(names, name.raw_identity()) };
    }
}
