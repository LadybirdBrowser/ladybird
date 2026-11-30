/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The steps that form controls share: their reset algorithms, which each resettable class defines.
//! https://html.spec.whatwg.org/multipage/form-control-infrastructure.html

use super::form_owner::associated_elements;
use super::form_owner::is_form_associated_custom_element;
use crate::dom::element_kind_facts::HTML_ELEMENT_IS_RESETTABLE;
use crate::dom::element_kind_facts::ladybird_html_element_categories;
use crate::dom::element_steps;
use crate::dom::hooks;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NODE_CLASS_HAS_RESET_ALGORITHM;
use crate::dom::node_ref::NodeRef;
use crate::dom::rooted_nodes::with_rooted_node_list;
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

/// Whether `element`, a form-associated element, is resettable.
/// https://html.spec.whatwg.org/multipage/forms.html#category-reset
#[inline(always)]
fn is_resettable(element: NodeRef) -> bool {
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
fn reset_resettable_elements(main_thread: &mut MainThread<'_>, form: NodeRef) {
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

/// Invokes the reset algorithm of each resettable element whose form owner is `form`, for C++, which fired the reset
/// event at it that was not canceled.
/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#concept-form-reset
///
/// # Safety
///
/// The form must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_reset_resettable_elements(form: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The form is live.
    let form = unsafe { NodeRef::from_cell(form, &main_thread) };
    reset_resettable_elements(&mut main_thread, form);
}

/// Invokes the reset algorithm of `element`, a resettable element, for C++.
///
/// # Safety
///
/// The element must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_run_reset_algorithm(element: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The element is live.
    let element = unsafe { NodeRef::from_cell(element, &main_thread) };
    reset_algorithm(&mut main_thread, element);
}
