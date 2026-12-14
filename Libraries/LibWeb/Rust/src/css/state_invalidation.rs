/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the style engine hears as the boolean pseudo-classes of elements move: each element whose state can have moved
//! hears the state it now has.

use std::collections::HashSet;

use crate::css::element_states::{
    ValidityState, element_range_state, elements_that_have_the_focus, indicates_focus, user_validity_state,
    validity_state,
};
use crate::css::style::bridge::FfiStateFact;
use crate::css::style::dom_inputs::record_element_state_changed;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::dom::queries::flat_tree_parent;
use crate::dom::rooted_nodes::{RootedNodes, with_rooted_nodes};
use crate::dom::top_layer::rendered_in_top_layer;
use crate::html::input::InputRangeState;
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

/// Has the style engine hear the validity states `element` now has: `:valid`, `:invalid`, their user-interacted
/// counterparts, and for an input element, `:in-range` and `:out-of-range`.
pub(crate) fn record_validity_state_facts(main_thread: &mut MainThread<'_>, element: NodeRef) {
    let validity = validity_state(main_thread, element);
    record_element_state_changed(element, FfiStateFact::Valid, validity == ValidityState::Valid);
    record_element_state_changed(element, FfiStateFact::Invalid, validity == ValidityState::Invalid);

    let user_validity = user_validity_state(main_thread, element);
    record_element_state_changed(element, FfiStateFact::UserValid, user_validity == ValidityState::Valid);
    record_element_state_changed(
        element,
        FfiStateFact::UserInvalid,
        user_validity == ValidityState::Invalid,
    );

    if element.class_id().is_a(NodeClassId::HTMLInputElement) {
        let range = element_range_state(main_thread, element);
        record_element_state_changed(element, FfiStateFact::InRange, range == InputRangeState::InRange);
        record_element_state_changed(element, FfiStateFact::OutOfRange, range == InputRangeState::OutOfRange);
    }
}

/// Has the style engine hear whether each element that has the focus while `focused_area` is the focused area of its
/// document matches `:focus`.
pub(crate) fn record_focus_of_elements_that_have_the_focus(focused_area: NodeRef, focused: bool) {
    for element in elements_that_have_the_focus(Some(focused_area)) {
        record_element_state_changed(element, FfiStateFact::Focus, focused);
    }
}

/// Pushes the elements `:focus-within` holds on while `start` is the focused area: `start` and its flat tree ancestors
/// that are elements, up to and including the first one rendered in the top layer.
fn push_focus_within_chain(start: Option<NodeRef>, chain: &mut RootedNodes<'_>) {
    let mut node = start;
    while let Some(current) = node {
        if current.is_element() {
            chain.push(current);
            if rendered_in_top_layer(current) {
                return;
            }
        }
        node = flat_tree_parent(current);
    }
}

/// Has the style engine hear the state `fact` of each element whose state moved as the node it is about moved from
/// `old_state` to `new_state`: the focused area for `:focus`, `:focus-within` and `:focus-visible`, the target element
/// for `:target`.
pub(crate) fn invalidate_after_pseudo_class_state_change(
    main_thread: &mut MainThread<'_>,
    fact: FfiStateFact,
    old_state: Option<NodeRef>,
    new_state: Option<NodeRef>,
) {
    if old_state.is_none() && new_state.is_none() {
        return;
    }

    // NB: The shadow hosts whose shadow trees contain the focused area have the focus too.
    if fact == FfiStateFact::Focus {
        for element in elements_that_have_the_focus(old_state) {
            if !elements_that_have_the_focus(new_state).any(|other| other == element) {
                record_element_state_changed(element, fact, false);
            }
        }
        for element in elements_that_have_the_focus(new_state) {
            if !elements_that_have_the_focus(old_state).any(|other| other == element) {
                record_element_state_changed(element, fact, true);
            }
        }
        return;
    }

    // `:focus-visible` is not focus. It is focus the user agent has decided to indicate, which the element answers for
    // itself, so a focus move publishes what the element says rather than the move. Publishing the move lights up every
    // element script focuses.
    let visit = |element: NodeRef, value: bool| {
        let value = value && (fact != FfiStateFact::FocusVisible || indicates_focus(element));
        record_element_state_changed(element, fact, value);
    };

    if fact != FfiStateFact::FocusWithin {
        let old_element = old_state.filter(|node| node.is_element());
        let new_element = new_state.filter(|node| node.is_element());
        if let Some(element) = old_element.filter(|&element| Some(element) != new_element) {
            visit(element, false);
        }
        if let Some(element) = new_element.filter(|&element| Some(element) != old_element) {
            visit(element, true);
        }
        return;
    }

    // The elements in both chains keep their state, and once one is reached, so are all further ancestors.
    with_rooted_nodes(main_thread, |main_thread, old_chain| {
        push_focus_within_chain(old_state, old_chain);
        with_rooted_nodes(main_thread, |_, new_chain| {
            push_focus_within_chain(new_state, new_chain);
            let old_set: HashSet<NodeRef> = old_chain.as_slice().iter().copied().collect();
            let new_set: HashSet<NodeRef> = new_chain.as_slice().iter().copied().collect();
            for &element in old_chain.as_slice() {
                if new_set.contains(&element) {
                    break;
                }
                visit(element, false);
            }
            for &element in new_chain.as_slice() {
                if old_set.contains(&element) {
                    break;
                }
                visit(element, true);
            }
        });
    });
}

/// Has the style engine hear the validity states `element` now has, for C++.
///
/// # Safety
///
/// The element must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn style_engine_record_validity_state_facts(element: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, element) = unsafe { main_thread_and_node(element) };
    record_validity_state_facts(&mut main_thread, element);
}

/// Has the style engine hear whether each element that has the focus while `focused_area` is the focused area matches
/// `:focus`, for C++.
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn style_engine_record_focus_of_elements_that_have_the_focus(
    focused_area: &NodeCell,
    focused: bool,
) {
    // SAFETY: Guaranteed by the caller.
    let (_, focused_area) = unsafe { main_thread_and_node(focused_area) };
    record_focus_of_elements_that_have_the_focus(focused_area, focused);
}

/// Has the style engine hear the state `fact` of each element whose state moved as the node it is about moved from
/// `old_state` to `new_state`, either of which may be null, for C++.
///
/// # Safety
///
/// The nodes must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn style_engine_invalidate_after_pseudo_class_state_change(
    fact: FfiStateFact,
    old_state: Option<&NodeCell>,
    new_state: Option<&NodeCell>,
) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The nodes are live.
    let node = |cell: &NodeCell| unsafe { NodeRef::from_cell(cell, &main_thread) };
    let (old_state, new_state) = (old_state.map(node), new_state.map(node));
    invalidate_after_pseudo_class_state_change(&mut main_thread, fact, old_state, new_state);
}
