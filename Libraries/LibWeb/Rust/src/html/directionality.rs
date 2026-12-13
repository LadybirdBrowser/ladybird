/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The directionality of elements.
//! https://html.spec.whatwg.org/multipage/dom.html#the-directionality

use crate::dom::element::as_element;
use crate::dom::element_core::INPUT_TYPE_STATE_BUTTON;
use crate::dom::element_core::INPUT_TYPE_STATE_EMAIL;
use crate::dom::element_core::INPUT_TYPE_STATE_HIDDEN;
use crate::dom::element_core::INPUT_TYPE_STATE_PASSWORD;
use crate::dom::element_core::INPUT_TYPE_STATE_RESET_BUTTON;
use crate::dom::element_core::INPUT_TYPE_STATE_SEARCH;
use crate::dom::element_core::INPUT_TYPE_STATE_SUBMIT_BUTTON;
use crate::dom::element_core::INPUT_TYPE_STATE_TELEPHONE;
use crate::dom::element_core::INPUT_TYPE_STATE_TEXT;
use crate::dom::element_core::INPUT_TYPE_STATE_URL;
use crate::dom::hooks;
use crate::dom::hooks::DIRECTIONALITY_LTR;
use crate::dom::hooks::DIRECTIONALITY_NULL;
use crate::dom::hooks::DIRECTIONALITY_RTL;
use crate::dom::hooks::DirectionalityStep;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::dom::rooted_nodes::with_rooted_node_list;
use crate::dom::slots;
use crate::dom::strings::units_equal_ascii;
use crate::html::input_state::type_state;
use crate::html::option::next_in_subtree_skipping_children;
use crate::html::presentational_hints::attribute_in_no_namespace;
use crate::html::presentational_hints::equals_ignoring_case;
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

/// A directionality, as DIRECTIONALITY_LTR or DIRECTIONALITY_RTL.
type Directionality = u8;

fn from_raw(directionality: u8) -> Option<Directionality> {
    (directionality != DIRECTIONALITY_NULL).then_some(directionality)
}

/// The dir attribute states of an element.
/// https://html.spec.whatwg.org/multipage/dom.html#the-dir-attribute
const DIR_STATE_UNDEFINED: u8 = 0;
const DIR_STATE_LTR: u8 = 1;
const DIR_STATE_RTL: u8 = 2;
const DIR_STATE_AUTO: u8 = 3;

/// The state of the dir attribute in no namespace of `element`.
/// https://html.spec.whatwg.org/multipage/dom.html#attr-dir
fn dir_state(main_thread: &MainThread<'_>, element: NodeRef) -> u8 {
    let Some(value) = attribute_in_no_namespace(as_element(main_thread, element), "dir") else {
        return DIR_STATE_UNDEFINED;
    };
    let value = value.units();
    if equals_ignoring_case(value, "ltr") {
        DIR_STATE_LTR
    } else if equals_ignoring_case(value, "rtl") {
        DIR_STATE_RTL
    } else if equals_ignoring_case(value, "auto") {
        DIR_STATE_AUTO
    } else {
        DIR_STATE_UNDEFINED
    }
}

/// Whether `element` is a bdi element whose dir attribute is in the undefined state, or its dir attribute is in the
/// auto state, as DOM::Element::has_auto_directionality() has it.
pub(crate) fn has_auto_directionality(main_thread: &MainThread<'_>, element: NodeRef) -> bool {
    let dir = dir_state(main_thread, element);
    dir == DIR_STATE_AUTO
        || (dir == DIR_STATE_UNDEFINED
            && element
                .read(main_thread)
                .as_element()
                .is_some_and(|element| units_equal_ascii(element.local_name().units(), "bdi")))
}

/// https://html.spec.whatwg.org/multipage/dom.html#the-directionality
pub(crate) fn directionality(main_thread: &mut MainThread<'_>, element: NodeRef) -> Directionality {
    if let Some(directionality) = directionality_unless_from_parent(main_thread, element) {
        return directionality;
    }

    // Otherwise:
    // Return the parent directionality of element.
    parent_directionality(main_thread, element)
}

/// NB: Every case of the directionality of an element but the last, which reads the parent's. A caller that has the
///     parent's at hand spares the walk up.
pub(crate) fn directionality_unless_from_parent(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
) -> Option<Directionality> {
    // The directionality of an element (any element, not just an HTML element) is either 'ltr' or 'rtl'.
    // To compute the directionality given an element element, switch on element's dir attribute state:
    match dir_state(main_thread, element) {
        // -> ltr
        DIR_STATE_LTR => {
            // Return 'ltr'.
            return Some(DIRECTIONALITY_LTR);
        }
        // -> rtl
        DIR_STATE_RTL => {
            // Return 'rtl'.
            return Some(DIRECTIONALITY_RTL);
        }
        // -> auto
        DIR_STATE_AUTO => {
            // 1. Let result be the auto directionality of element.
            // 2. If result is null, then return 'ltr'.
            // 3. Return result.
            return Some(auto_directionality(main_thread, element).unwrap_or(DIRECTIONALITY_LTR));
        }
        // -> undefined
        _ => {}
    }

    // If element is a bdi element:
    if has_auto_directionality(main_thread, element) {
        // 1. Let result be the auto directionality of element.
        // 2. If result is null, then return 'ltr'.
        // 3. Return result.
        return Some(auto_directionality(main_thread, element).unwrap_or(DIRECTIONALITY_LTR));
    }

    // If element is an input element whose type attribute is in the Telephone state:
    if element.class_id().is_a(NodeClassId::HTMLInputElement) && type_state(element) == INPUT_TYPE_STATE_TELEPHONE {
        // Return 'ltr'.
        return Some(DIRECTIONALITY_LTR);
    }

    None
}

/// https://html.spec.whatwg.org/multipage/dom.html#auto-directionality-form-associated-elements
pub(crate) fn is_auto_directionality_form_associated_element(element: NodeRef) -> bool {
    // The auto-directionality form-associated elements are:
    // input elements whose type attribute is in the Hidden, Text, Search, Telephone, URL, Email, Password, Submit Button, Reset Button, or Button state,
    // and textarea elements.
    element.class_id().is_a(NodeClassId::HTMLTextAreaElement)
        || (element.class_id().is_a(NodeClassId::HTMLInputElement)
            && matches!(
                type_state(element),
                INPUT_TYPE_STATE_HIDDEN
                    | INPUT_TYPE_STATE_TEXT
                    | INPUT_TYPE_STATE_SEARCH
                    | INPUT_TYPE_STATE_TELEPHONE
                    | INPUT_TYPE_STATE_URL
                    | INPUT_TYPE_STATE_EMAIL
                    | INPUT_TYPE_STATE_PASSWORD
                    | INPUT_TYPE_STATE_SUBMIT_BUTTON
                    | INPUT_TYPE_STATE_RESET_BUTTON
                    | INPUT_TYPE_STATE_BUTTON
            ))
}

/// https://html.spec.whatwg.org/multipage/dom.html#text-node-directionality
fn text_node_directionality(main_thread: &mut MainThread<'_>, text: NodeRef) -> Option<Directionality> {
    from_raw(hooks::directionality_step(
        main_thread,
        text,
        DirectionalityStep::TextNodeDirectionality,
    ))
}

/// https://html.spec.whatwg.org/multipage/dom.html#auto-directionality
fn auto_directionality(main_thread: &mut MainThread<'_>, element: NodeRef) -> Option<Directionality> {
    // 1. If element is an auto-directionality form-associated element:
    if is_auto_directionality_form_associated_element(element) {
        // NB: C++ reads the value, see DirectionalityStep::ValueDirectionality.
        return from_raw(hooks::directionality_step(
            main_thread,
            element,
            DirectionalityStep::ValueDirectionality,
        ));
    }

    // 2. If element is a slot element whose root is a shadow root and element's assigned nodes are not empty:
    if element.class_id().is_a(NodeClassId::HTMLSlotElement) {
        let root = element.root();
        if root.is_shadow_root() {
            slots::assign_slottables_if_needed(main_thread, root);
        }
        // NB: Finding the directionality of a child can bring the assigned nodes of slots up to date, so this holds them.
        // SAFETY: The call is made on the main thread.
        let result = unsafe {
            with_rooted_node_list(|assigned_nodes| {
                for index in 0..slots::assigned_node_count(element) {
                    assigned_nodes.push(slots::assigned_node(element, index));
                }
                if !root.is_shadow_root() || assigned_nodes.is_empty() {
                    return None;
                }
                // 1 . For each node child of element's assigned nodes:
                for index in 0..assigned_nodes.len() {
                    let child = assigned_nodes.get(index);
                    // 1. Let childDirection be null.
                    // 2. If child is a Text node, then set childDirection to the text node directionality of child.
                    let child_direction = if child.class_id().is_a(NodeClassId::Text) {
                        text_node_directionality(main_thread, child)
                    }
                    // 3. Otherwise:
                    else {
                        // 1. Assert: child is an Element node.
                        assert!(child.is_element());

                        // 2. Set childDirection to the contained text auto directionality of child with canExcludeRoot set to true.
                        contained_text_auto_directionality(main_thread, child, true)
                    };

                    // 4. If childDirection is not null, then return childDirection.
                    if child_direction.is_some() {
                        return Some(child_direction);
                    }
                }

                // 2. Return null.
                Some(None)
            })
        };
        if let Some(result) = result {
            return result;
        }
    }

    // 3. Return the contained text auto directionality of element with canExcludeRoot set to false.
    contained_text_auto_directionality(main_thread, element, false)
}

fn is_bdi_element(main_thread: &mut MainThread<'_>, node: NodeRef) -> bool {
    node.class_id().is_a(NodeClassId::HTMLElement)
        && node
            .read(main_thread)
            .as_element()
            .is_some_and(|element| units_equal_ascii(element.local_name().units(), "bdi"))
}

fn is_one_of_the_filtered_elements(main_thread: &mut MainThread<'_>, node: NodeRef) -> bool {
    is_bdi_element(main_thread, node)
        || node.class_id().is_a(NodeClassId::HTMLScriptElement)
        || node.class_id().is_a(NodeClassId::HTMLStyleElement)
        || node.class_id().is_a(NodeClassId::HTMLTextAreaElement)
        || (node.is_element() && dir_state(main_thread, node) != DIR_STATE_UNDEFINED)
}

/// https://html.spec.whatwg.org/multipage/dom.html#contained-text-auto-directionality
fn contained_text_auto_directionality(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    can_exclude_root: bool,
) -> Option<Directionality> {
    // To compute the contained text auto directionality of an element element with a boolean canExcludeRoot:

    // 1. For each node descendant of element's descendants, in tree order:
    let root_is_filtered = can_exclude_root && is_one_of_the_filtered_elements(main_thread, element);
    let mut next = element.first_child();
    while let Some(descendant) = next {
        // 1. If any of
        //    - descendant
        //    - any ancestor element of descendant that is a descendant of element
        //    - if canExcludeRoot is true, element
        //    is one of
        //    - a bdi element
        //    - a script element
        //    - a style element
        //    - a textarea element
        //    - an element whose dir attribute is not in the undefined state
        //    then continue.
        // NOTE: "any ancestor element of descendant that is a descendant of element" will be iterated already.
        if is_one_of_the_filtered_elements(main_thread, descendant) || root_is_filtered {
            next = next_in_subtree_skipping_children(descendant, element);
            continue;
        }

        // 2. If descendant is a slot element whose root is a shadow root, then return the directionality of that shadow root's host.
        if descendant.class_id().is_a(NodeClassId::HTMLSlotElement) {
            let root = descendant.root();
            if root.is_shadow_root() {
                let host = root.host().expect("a shadow root has a host");
                return Some(directionality(main_thread, host));
            }
        }

        // 3. If descendant is not a Text node, then continue.
        // 4. Let result be the text node directionality of descendant.
        // 5. If result is not null, then return result.
        if descendant.class_id().is_a(NodeClassId::Text)
            && let Some(result) = text_node_directionality(main_thread, descendant)
        {
            return Some(result);
        }

        next = descendant.next_in_subtree(element);
    }

    // 2. Return null.
    None
}

/// https://html.spec.whatwg.org/multipage/dom.html#parent-directionality
fn parent_directionality(main_thread: &mut MainThread<'_>, element: NodeRef) -> Directionality {
    // 1. Let parentNode be element's parent node.
    let Some(parent_node) = element.parent() else {
        // 4. Return 'ltr'.
        return DIRECTIONALITY_LTR;
    };

    // 2. If parentNode is a shadow root, then return the directionality of parentNode's host.
    if parent_node.is_shadow_root() {
        let host = parent_node.host().expect("a shadow root has a host");
        return directionality(main_thread, host);
    }

    // 3. If parentNode is an element, then return the directionality of parentNode.
    if parent_node.is_element() {
        return directionality(main_thread, parent_node);
    }

    // 4. Return 'ltr'.
    DIRECTIONALITY_LTR
}

/// The directionality of the element, as DIRECTIONALITY_LTR or DIRECTIONALITY_RTL.
/// https://html.spec.whatwg.org/multipage/dom.html#the-directionality
///
/// # Safety
///
/// The element must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_directionality(element: &NodeCell) -> u8 {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, element) = unsafe { main_thread_and_node(element) };
    directionality(&mut main_thread, element)
}

/// The directionality of the element unless it is its parent's, as DIRECTIONALITY_LTR or DIRECTIONALITY_RTL, or
/// DIRECTIONALITY_NULL where it is.
///
/// # Safety
///
/// The element must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_directionality_unless_from_parent(element: &NodeCell) -> u8 {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, element) = unsafe { main_thread_and_node(element) };
    directionality_unless_from_parent(&mut main_thread, element).unwrap_or(DIRECTIONALITY_NULL)
}
