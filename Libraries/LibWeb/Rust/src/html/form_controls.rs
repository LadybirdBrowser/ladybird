/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The steps that form controls share: their reset algorithms, which each resettable class defines, and whether they
//! are disabled.
//! https://html.spec.whatwg.org/multipage/form-control-infrastructure.html

use ak::Utf16StringUnits;

use crate::dom::element_core::BUTTON_TYPE_STATE_AUTO;
use crate::dom::element_core::BUTTON_TYPE_STATE_SUBMIT;
use crate::dom::element_core::INPUT_TYPE_STATE_IMAGE_BUTTON;
use crate::dom::element_core::INPUT_TYPE_STATE_SUBMIT_BUTTON;
use crate::dom::element_kind_facts::HTML_ELEMENT_IS_RESETTABLE;
use crate::dom::element_kind_facts::ladybird_html_element_categories;
use crate::dom::element_steps;
use crate::dom::hooks;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NODE_CLASS_HAS_RESET_ALGORITHM;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::dom::rooted_nodes::with_rooted_node_list;
use crate::html::form_owner::associated_elements;
use crate::html::form_owner::face_disabled_state;
use crate::html::form_owner::form_attribute_changed;
use crate::html::form_owner::is_form_associated_custom_element;
use crate::html::form_owner::is_form_associated_element;
use crate::html::form_owner::set_face_disabled_state;
use crate::html::input_state;
use crate::html::option;
use crate::html::option::nearest_ancestor_select;
use crate::html::presentational_hints::has_attribute;
use crate::html::radio_button_group;
use crate::painting::host::FfiFormControlPaintFacts;
use crate::painting::paint_changes::set_form_control_paint_facts;
use crate::render_state::DocumentHost;
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

/// Whether `element`, a form-associated element, is resettable.
/// https://html.spec.whatwg.org/multipage/forms.html#category-reset
#[inline(always)]
pub(crate) fn is_resettable(element: NodeRef) -> bool {
    ladybird_html_element_categories[element.class_id().index()] & HTML_ELEMENT_IS_RESETTABLE != 0
        || is_form_associated_custom_element(element)
}

/// Invokes the reset algorithm of `element`, a resettable element, which its class defines, in Rust or in C++.
/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#concept-form-reset-control
pub(crate) fn reset_algorithm(main_thread: &mut MainThread<'_>, element: NodeRef) {
    let class = element.class_id();
    if let Some(reset_algorithm) = element_steps::reset_algorithm(class) {
        reset_algorithm(main_thread, element);
        return;
    }
    if class.steps() & NODE_CLASS_HAS_RESET_ALGORITHM != 0 {
        hooks::run_reset_algorithm(main_thread, element);
        return;
    }
    if is_form_associated_custom_element(element) {
        // https://html.spec.whatwg.org/multipage/custom-elements.html#custom-elements-core-concepts:concept-form-reset-control
        // The reset algorithm for form-associated custom elements is to enqueue a custom element callback reaction with
        // the element, callback name "formResetCallback", and « ».
        hooks::enqueue_form_reset_callback_reaction(main_thread, element);
    }
}

/// Step 2 of resetting `form`, once the reset event it fired was not canceled.
/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#concept-form-reset
pub(crate) fn reset_resettable_elements(main_thread: &mut MainThread<'_>, form: NodeRef) {
    // 2. If reset is true, then invoke the reset algorithm of each resettable element whose form owner is form.
    // NB: Whether an element is resettable depends on its class and on whether it is a form-associated custom element,
    //     which no reset algorithm changes, so the elements are picked out before any of them runs. A reset algorithm
    //     can remove elements from the tree, which the list keeps alive.
    let Some(elements) = associated_elements(form) else {
        return;
    };
    // SAFETY: The call is made on the main thread.
    unsafe {
        with_rooted_node_list(|resettable_elements| {
            for index in 0..elements.len() {
                let element = elements.get(index);
                if is_resettable(element) {
                    resettable_elements.push(element);
                }
            }
            for index in 0..resettable_elements.len() {
                reset_algorithm(main_thread, resettable_elements.get(index));
            }
        });
    }
}

/// The raw word of a reference to the optional value of `element`, a form-associated element whose class has its value
/// in Rust, which passes to the caller, or 0 where the optional value is null or the class has none in Rust, for C++.
/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#concept-fe-optional-value
///
/// # Safety
///
/// The element must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_optional_value(element: &NodeCell) -> usize {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The element is live.
    let element = unsafe { NodeRef::from_cell(element, &main_thread) };
    element_steps::form_value(element.class_id())
        .and_then(|form_value| form_value(&mut main_thread, element))
        .map_or(0, ak::Utf16String::into_raw)
}

/// Invokes the reset algorithm of `element`, a resettable element that the fragment parser just made and has not
/// inserted yet, for the parser, which only takes the Text and Checkbox states of an input element.
///
/// The element must be new, not connected and without style.
pub(crate) fn run_reset_algorithm_of_new_element(main_thread: &mut MainThread<'_>, element: NodeRef) {
    if element.class_id() == NodeClassId::HTMLInputElement {
        input_state::reset_algorithm_of_new_input(main_thread, element);
        return;
    }
    reset_algorithm(main_thread, element);
}

/// Invokes the clear algorithm of `element`, a resettable element whose C++ class has none, which its class has in
/// Rust, or else its reset algorithm, for C++.
/// https://w3c.github.io/webdriver/#dfn-clear-algorithm
///
/// # Safety
///
/// The element must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_run_clear_algorithm(element: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The element is live.
    let element = unsafe { NodeRef::from_cell(element, &main_thread) };
    if let Some(clear_algorithm) = element_steps::clear_algorithm(element.class_id()) {
        clear_algorithm(&mut main_thread, element);
        return;
    }
    // When the clear algorithm is invoked for an element that does not define its own clear algorithm, its reset
    // algorithm must be invoked instead.
    reset_algorithm(&mut main_thread, element);
}

/// The attribute change steps of `element`, a form-associated element, for a change to its attribute without a namespace
/// whose local name is `local_name`, which had a value before where `had_value` is set.
pub(crate) fn attribute_change_steps(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    local_name: Utf16StringUnits<'_>,
    had_value: bool,
) {
    match local_name {
        Utf16StringUnits::Ascii(b"form") => form_attribute_changed(main_thread, element, had_value),
        Utf16StringUnits::Ascii(b"disabled") => {
            update_face_disabled_state(main_thread, element);
            hooks::disabled_state_may_have_changed(main_thread, element);
        }
        _ => {}
    }
}

/// https://html.spec.whatwg.org/multipage/forms.html#concept-submit-button
pub(crate) fn is_submit_button(main_thread: &MainThread<'_>, element: NodeRef) -> bool {
    let Some(core) = element.element_core() else {
        return false;
    };
    match element.class_id() {
        // https://html.spec.whatwg.org/multipage/input.html#submit-button-state-(type=submit):concept-submit-button
        // https://html.spec.whatwg.org/multipage/input.html#image-button-state-(type=image):concept-submit-button
        NodeClassId::HTMLInputElement => matches!(
            core.class_state(),
            INPUT_TYPE_STATE_SUBMIT_BUTTON | INPUT_TYPE_STATE_IMAGE_BUTTON
        ),
        // https://html.spec.whatwg.org/multipage/form-elements.html#the-button-element:concept-submit-button
        NodeClassId::HTMLButtonElement => {
            // A button element is said to be a submit button if any of the following are true:
            match core.class_state() {
                // - the type attribute is in the Auto state, both the command and commandfor content attributes are not
                //   present, and the parent node is not a select element; or
                // FIXME: Check that the parent node is not a select element.
                BUTTON_TYPE_STATE_AUTO => {
                    let button = element
                        .read(main_thread)
                        .as_element()
                        .expect("a button element is an element");
                    !has_attribute(button, "command") && !has_attribute(button, "commandfor")
                }
                // - the type attribute is in the Submit Button state.
                BUTTON_TYPE_STATE_SUBMIT => true,
                _ => false,
            }
        }
        _ => false,
    }
}

/// Whether `element`, a form-associated element, is a submit button, for C++.
/// https://html.spec.whatwg.org/multipage/forms.html#concept-submit-button
///
/// # Safety
///
/// The element must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_is_submit_button(element: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The element is live.
    let element = unsafe { NodeRef::from_cell(element, &main_thread) };
    is_submit_button(&main_thread, element)
}

/// Whether `element` has a disabled attribute.
#[inline(always)]
fn has_disabled_attribute(main_thread: &MainThread<'_>, element: NodeRef) -> bool {
    element
        .read(main_thread)
        .as_element()
        .is_some_and(|element| has_attribute(element, "disabled"))
}

/// Whether `element` is a descendant of a fieldset element whose disabled attribute is specified, and is not a
/// descendant of that fieldset element's first legend element child, if any, as both a disabled form control and a
/// disabled fieldset are.
fn is_in_disabled_field_set(main_thread: &MainThread<'_>, element: NodeRef) -> bool {
    // NB: The walk up remembers the child of each ancestor that it came from, which is the first legend element child
    //     of a fieldset ancestor exactly where the element is a descendant of that legend.
    let mut child = element;
    while let Some(ancestor) = child.parent() {
        if ancestor.class_id() == NodeClassId::HTMLFieldSetElement && has_disabled_attribute(main_thread, ancestor) {
            let first_legend_element_child = core::iter::successors(ancestor.first_child(), |node| node.next_sibling())
                .find(|node| node.class_id() == NodeClassId::HTMLLegendElement);
            if child == element || first_legend_element_child != Some(child) {
                return true;
            }
        }
        child = ancestor;
    }
    false
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#concept-fe-disabled
pub(crate) fn is_disabled_form_control(main_thread: &MainThread<'_>, element: NodeRef) -> bool {
    // A form control is disabled if any of the following are true:

    // - the element is a button, input, select, textarea, or form-associated custom element, and the disabled attribute
    //   is specified on this element (regardless of its value); or
    let class = element.class_id();
    if (class == NodeClassId::HTMLButtonElement
        || class == NodeClassId::HTMLInputElement
        || class == NodeClassId::HTMLSelectElement
        || class == NodeClassId::HTMLTextAreaElement
        || is_form_associated_custom_element(element))
        && has_disabled_attribute(main_thread, element)
    {
        return true;
    }

    // - the element is a descendant of a fieldset element whose disabled attribute is specified, and the element is
    //   not a descendant of that fieldset element's first legend element child, if any.
    is_in_disabled_field_set(main_thread, element)
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#concept-fieldset-disabled
pub(crate) fn is_disabled_field_set(main_thread: &MainThread<'_>, field_set: NodeRef) -> bool {
    // A fieldset element is a disabled fieldset if it matches any of the following conditions:

    // - Its disabled attribute is specified.
    if has_disabled_attribute(main_thread, field_set) {
        return true;
    }

    // - It is a descendant of another fieldset element whose disabled attribute is specified, and it is not a
    //   descendant of that fieldset element's first legend element child, if any.
    is_in_disabled_field_set(main_thread, field_set)
}

/// https://html.spec.whatwg.org/multipage/semantics-other.html#concept-element-disabled
pub(crate) fn is_actually_disabled(main_thread: &MainThread<'_>, element: NodeRef) -> bool {
    // An element is said to be actually disabled if it is one of the following:
    // - a button element that is disabled
    // - an input element that is disabled
    // - a select element that is disabled
    // - a textarea element that is disabled
    let class = element.class_id();
    if class == NodeClassId::HTMLButtonElement
        || class == NodeClassId::HTMLInputElement
        || class == NodeClassId::HTMLSelectElement
        || class == NodeClassId::HTMLTextAreaElement
    {
        return is_disabled_form_control(main_thread, element);
    }

    let nearest_ancestor_select_is_disabled =
        || nearest_ancestor_select(element).is_some_and(|select| has_disabled_attribute(main_thread, select));

    // - an optgroup element that has a disabled attribute or whose nearest ancestor select is disabled
    if class == NodeClassId::HTMLOptGroupElement {
        return has_disabled_attribute(main_thread, element) || nearest_ancestor_select_is_disabled();
    }

    // - an option element that is disabled or whose nearest ancestor select is disabled
    if class == NodeClassId::HTMLOptionElement {
        return option::is_disabled(main_thread, element) || nearest_ancestor_select_is_disabled();
    }

    // - a fieldset element that is a disabled fieldset
    if class == NodeClassId::HTMLFieldSetElement {
        return is_disabled_field_set(main_thread, element);
    }

    // - a form-associated custom element that is disabled
    is_form_associated_custom_element(element) && is_disabled_form_control(main_thread, element)
}

/// Whether `element` is actually disabled, for C++.
///
/// # Safety
///
/// The element must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_is_actually_disabled(element: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The element is live.
    let element = unsafe { NodeRef::from_cell(element, &main_thread) };
    is_actually_disabled(&main_thread, element)
}

/// Enqueues the formDisabledCallback of `element`, where it is a form-associated custom element whose disabled state
/// changed since its callback was last enqueued.
// AD-HOC: The specification states that when the disabled state of a form-associated custom element is changed, its
//         formDisabledCallback should be enqueued. However, there are no explicit algorithmic steps for this outside of
//         "upgrade an element". We track the disabled state and enqueue the callback when it changes.
//         See: https://github.com/whatwg/html/issues/12169
// OPTIMIZATION: Every form-associated element runs this as it is inserted, removed or moved, and as the disabled state
//               of a fieldset ancestor changes, and few are form-associated custom elements, which is checked inline.
#[inline(always)]
pub(crate) fn update_face_disabled_state(main_thread: &mut MainThread<'_>, element: NodeRef) {
    if is_form_associated_custom_element(element) {
        update_disabled_state_of_form_associated_custom_element(main_thread, element);
    }
}

/// See [`update_face_disabled_state`], for `element`, a form-associated custom element.
#[inline(never)]
fn update_disabled_state_of_form_associated_custom_element(main_thread: &mut MainThread<'_>, element: NodeRef) {
    let is_disabled = is_disabled_form_control(main_thread, element);
    if is_disabled == face_disabled_state(element) {
        return;
    }
    set_face_disabled_state(main_thread, element, is_disabled);
    hooks::enqueue_form_disabled_callback_reaction(main_thread, element, is_disabled);
}

/// Has the form-associated elements among the descendants of `field_set`, a fieldset element, refresh their disabled
/// state, which its disabled attribute and its first legend element child decide.
pub(crate) fn refresh_disabled_state_of_descendant_form_controls(main_thread: &mut MainThread<'_>, field_set: NodeRef) {
    // NB: Neither step below changes the tree.
    let mut current = field_set.next_in_subtree(field_set);
    while let Some(node) = current {
        current = node.next_in_subtree(field_set);
        if node.class_id().is_a(NodeClassId::HTMLElement) && is_form_associated_element(node) {
            update_face_disabled_state(main_thread, node);
            hooks::disabled_state_may_have_changed(main_thread, node);
        }
    }
}

/// Whether `element`, a form-associated element, is disabled, for C++.
/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#concept-fe-disabled
///
/// # Safety
///
/// The element must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_is_disabled_form_control(element: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The element is live.
    let element = unsafe { NodeRef::from_cell(element, &main_thread) };
    is_disabled_form_control(&main_thread, element)
}

/// The checkbox or radio button `input`, with `input_style_node`, paints as it is enabled, checked and indeterminate
/// now, and as being activated where `being_activated` says so.
///
/// # Safety
///
/// `host` must be the live host of the document of `input`, a live input element, and the call must be made on the main
/// thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_push_form_control_paint_facts(
    host: &DocumentHost,
    input_style_node: u32,
    input: &NodeCell,
    being_activated: bool,
) {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The input is live.
    let input = unsafe { NodeRef::from_cell(input, &main_thread) };
    let facts = FfiFormControlPaintFacts {
        enabled: !is_disabled_form_control(&main_thread, input),
        checked: radio_button_group::is_checked(input),
        indeterminate: radio_button_group::is_indeterminate(input),
        being_activated,
    };
    set_form_control_paint_facts(host, input_style_node, facts);
}

/// Enqueues the formDisabledCallback of `element`, where it is a form-associated custom element whose disabled state
/// changed since its callback was last enqueued, for C++.
///
/// # Safety
///
/// The element must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_update_face_disabled_state(element: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The element is live.
    let element = unsafe { NodeRef::from_cell(element, &main_thread) };
    update_face_disabled_state(&mut main_thread, element);
}
