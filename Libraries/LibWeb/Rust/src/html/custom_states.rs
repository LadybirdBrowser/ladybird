/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The set entries of the CustomStateSet of an element, which the element keeps, and which the bindings crate's
//! CustomStateSet reads and writes through the functions here.
//! https://html.spec.whatwg.org/multipage/custom-elements.html#customstateset

use crate::dom::bindings::main_thread_and_node;
use core::cell::RefCell;
use libsnapshot_rust::SnapshotInParts;

use ak::Utf16FlyString;

use crate::dom::node::NodeCell;
use crate::dom::node_ref::NodeRef;
use crate::dom::rare_extras::ensure_rare_extras;
use crate::dom::rare_extras::rare_extras;
use crate::dom::view_transition_tree::with_active_view_transition_type_states;
use crate::stage::OnMainThread;

/// The set entries of the CustomStateSet of an element, in insertion order.
#[derive(Default, SnapshotInParts)]
pub(crate) struct CustomStatesField(#[snapshot(refused = "a custom element")] RefCell<Vec<Utf16FlyString>>);

/// Calls `callback` with the custom states of `element`, in insertion order.
fn with_custom_states<R>(element: NodeRef, callback: impl FnOnce(&[Utf16FlyString]) -> R) -> R {
    match rare_extras(element).and_then(|extras| extras.rarer()) {
        Some(rarer) => callback(&rarer.custom_states.0.borrow()),
        None => callback(&[]),
    }
}

/// Calls `callback` with each custom state of `element` that selectors match, which are those of its CustomStateSet and
/// those that stand for the active types of a view transition.
pub(crate) fn for_each_matched_custom_state(element: NodeRef, mut callback: impl FnMut(&Utf16FlyString)) {
    with_custom_states(element, |states| {
        // NB: No selector names a state that starts with a null, which the states of active types do.
        let is_nameable = |state: &&Utf16FlyString| state.is_empty() || state.as_units().code_unit_at(0) != 0;
        states.iter().filter(is_nameable).for_each(&mut callback);
    });
    with_active_view_transition_type_states(element, |states| {
        states.unwrap_or_default().iter().for_each(&mut callback);
    });
}

/// Whether selectors match `element` as being in the custom state whose raw identity is `state`.
pub(crate) fn matches_custom_state(element: NodeRef, state: usize) -> bool {
    let mut matches = false;
    for_each_matched_custom_state(element, |existing| matches |= existing.raw_identity() == state);
    matches
}

/// Whether the CustomStateSet of `element` has the state whose raw identity is `state`.
fn has_custom_state(element: NodeRef, state: usize) -> bool {
    with_custom_states(element, |states| {
        states.iter().any(|existing| existing.raw_identity() == state)
    })
}

/// The custom states of `element`, in insertion order.
pub fn custom_states(cx: impl OnMainThread, element: &NodeCell) -> Vec<Utf16FlyString> {
    let (_main_thread, element) = main_thread_and_node(cx, element);
    with_custom_states(element, <[Utf16FlyString]>::to_vec)
}

/// How many custom states `element` is in.
pub fn custom_state_count(cx: impl OnMainThread, element: &NodeCell) -> usize {
    let (_main_thread, element) = main_thread_and_node(cx, element);
    with_custom_states(element, <[Utf16FlyString]>::len)
}

/// Whether `element` is in the custom state `state`.
pub fn contains_custom_state(cx: impl OnMainThread, element: &NodeCell, state: &Utf16FlyString) -> bool {
    let (_main_thread, element) = main_thread_and_node(cx, element);
    has_custom_state(element, state.raw_identity())
}

/// Appends `state` to the custom states of `element` where it is not one of them, and answers whether it was appended.
pub fn add_custom_state(cx: impl OnMainThread, element: &NodeCell, state: Utf16FlyString) -> bool {
    let (mut main_thread, element) = main_thread_and_node(cx, element);
    if has_custom_state(element, state.raw_identity()) {
        return false;
    }
    let states = &ensure_rare_extras(&mut main_thread, element)
        .ensure_rarer()
        .custom_states;
    states.0.borrow_mut().push(state);
    true
}

/// Removes `state` from the custom states of `element`, and answers whether it was one of them.
pub fn remove_custom_state(cx: impl OnMainThread, element: &NodeCell, state: &Utf16FlyString) -> bool {
    let (_main_thread, element) = main_thread_and_node(cx, element);
    let Some(rarer) = rare_extras(element).and_then(|extras| extras.rarer()) else {
        return false;
    };
    let mut states = rarer.custom_states.0.borrow_mut();
    let Some(position) = states.iter().position(|existing| existing == state) else {
        return false;
    };
    states.remove(position);
    true
}

/// Removes every custom state of `element`.
pub fn clear_custom_states(cx: impl OnMainThread, element: &NodeCell) {
    let (_main_thread, element) = main_thread_and_node(cx, element);
    if let Some(rarer) = rare_extras(element).and_then(|extras| extras.rarer()) {
        rarer.custom_states.0.borrow_mut().clear();
    }
}

/// Publishes the custom states of `element` to the style engine, after script changed them.
pub fn custom_states_changed(cx: impl OnMainThread, element: &NodeCell) {
    let (mut main_thread, element) = main_thread_and_node(cx, element);
    crate::css::style::dom_inputs::record_element_custom_states_changed(&mut main_thread, element);
}
