/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the style engine hears as the boolean pseudo-classes of elements move: each element whose state can have moved
//! hears the state it now has.

use crate::dom::entry_node::EntryNode;
use crate::dom::entry_node::LentNode;
use std::collections::HashSet;

use crate::css::element_states::{
    ValidityState, element_matches_state, element_range_state, elements_that_have_the_focus, focus_within_chain,
    matches_focus_within, user_validity_state, validity_state,
};
use crate::css::style::bridge::FfiStateFact;
use crate::css::style::dom_inputs::record_element_state_changed;
use crate::css::style::input_types::StateFact;
use crate::css::style::language_inputs::invalidate_style_after_directionality_change;
use crate::dom::element::as_element;
use crate::dom::hooks;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::dom::rooted_nodes::{RootedNodes, with_rooted_nodes};
use crate::dom::slots::is_slot;
use crate::html::focus::{focused_area, should_indicate_focus};
use crate::html::form_owner::is_form_associated_custom_element;
use crate::html::input::InputRangeState;
use crate::html::input_state::{INPUT_FACT_CHECKED_APPLIES, INPUT_FACT_READONLY_APPLIES, facts, type_state};
use crate::html::presentational_hints::has_attribute;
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
pub(crate) fn push_focus_within_chain(start: Option<NodeRef>, chain: &mut RootedNodes<'_>) {
    for node in focus_within_chain(start) {
        if node.is_element() {
            chain.push(node);
        }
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

    if fact != FfiStateFact::FocusWithin {
        let old_element = old_state.filter(|node| node.is_element());
        let new_element = new_state.filter(|node| node.is_element());
        if let Some(element) = old_element.filter(|&element| Some(element) != new_element) {
            record_element_state_changed(element, fact, false);
        }
        if let Some(element) = new_element.filter(|&element| Some(element) != old_element) {
            // `:focus-visible` is not focus. It is focus the user agent has decided to indicate, which the element
            // answers for itself, so a focus move publishes what the element says rather than the move. Publishing the
            // move lights up every element script focuses.
            let value = fact != FfiStateFact::FocusVisible || should_indicate_focus(main_thread, element);
            record_element_state_changed(element, fact, value);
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
                record_element_state_changed(element, fact, false);
            }
            for &element in new_chain.as_slice() {
                if old_set.contains(&element) {
                    break;
                }
                record_element_state_changed(element, fact, true);
            }
        });
    });
}

/// Has the style engine hear whether `element` is in the state `fact` now.
pub(crate) fn record_current_state(main_thread: &MainThread<'_>, element: NodeRef, fact: FfiStateFact) {
    let value = element_matches_state(main_thread, element, StateFact::ALL[fact as usize]);
    record_element_state_changed(element, fact, value);
}

/// Has the style engine hear whether `element` matches `:default` now, where it moved from `was_default`.
pub(crate) fn invalidate_after_default_state_change(main_thread: &MainThread<'_>, element: NodeRef, was_default: bool) {
    let is_default = element_matches_state(main_thread, element, StateFact::Default);
    if was_default == is_default {
        return;
    }
    record_element_state_changed(element, FfiStateFact::Default, is_default);
}

/// Has the style engine hear whether `element` matches `:read-write` and `:read-only` now, where `:read-write` moved
/// from `was_read_write`.
pub(crate) fn invalidate_after_read_write_state_change(
    main_thread: &MainThread<'_>,
    element: NodeRef,
    was_read_write: bool,
) {
    let is_read_write = element_matches_state(main_thread, element, StateFact::ReadWrite);
    if was_read_write == is_read_write {
        return;
    }
    record_element_state_changed(element, FfiStateFact::ReadOnly, !is_read_write);
    record_element_state_changed(element, FfiStateFact::ReadWrite, is_read_write);
}

/// Has the style engine hear the states of `element` that its custom element state decides: `:defined`, and for a
/// form-associated custom element, `:enabled`, `:disabled` and the validity states.
pub(crate) fn invalidate_after_custom_element_state_change(main_thread: &mut MainThread<'_>, element: NodeRef) {
    if element.style_node_id().is_none() {
        return;
    }
    record_current_state(main_thread, element, FfiStateFact::Defined);
    record_current_state(main_thread, element, FfiStateFact::Enabled);
    record_current_state(main_thread, element, FfiStateFact::Disabled);
    hooks::invalidate_style_after_validity_change(main_thread, element);
}

/// Whether `element` is an input element the readonly attribute applies to, or a textarea element.
fn can_be_read_write(element: NodeRef) -> bool {
    (element.class_id().is_a(NodeClassId::HTMLInputElement)
        && facts(type_state(element)) & INPUT_FACT_READONLY_APPLIES != 0)
        || element.class_id().is_a(NodeClassId::HTMLTextAreaElement)
}

// An attribute is not only something selectors test by name: some of them decide a pseudo-class,
// and the engine that owns state invalidation has to hear that as a state fact rather than infer it
// from an attribute name. Each fact is published as the truth the element now has.
//
// `disabled` is not element-local. A disabled fieldset or optgroup disables the controls under it,
// so the fact has to be published for the subtree and not only for the element the attribute was
// written on.
fn record_states_implied_by_attribute(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    name: usize,
    had_old_value: bool,
) {
    let is_input = element.class_id().is_a(NodeClassId::HTMLInputElement);
    let named = |candidate: usize| name == candidate;
    if named(ak::fly_string_raw!("disabled")) {
        for descendant in std::iter::once(element).chain(element.descendants()) {
            if !descendant.is_element() {
                continue;
            }
            let matches_disabled = element_matches_state(main_thread, descendant, StateFact::Disabled);
            let matches_enabled = element_matches_state(main_thread, descendant, StateFact::Enabled);
            if !matches_disabled && !matches_enabled {
                continue;
            }
            record_element_state_changed(descendant, FfiStateFact::Disabled, matches_disabled);
            record_element_state_changed(descendant, FfiStateFact::Enabled, matches_enabled);
            if can_be_read_write(descendant)
                && !has_attribute(as_element(main_thread, descendant), ak::fly_string_raw!("readonly"))
            {
                let is_read_write = element_matches_state(main_thread, descendant, StateFact::ReadWrite);
                invalidate_after_read_write_state_change(main_thread, descendant, !is_read_write);
            }
            hooks::invalidate_style_after_validity_change(main_thread, descendant);
        }
    } else if named(ak::fly_string_raw!("placeholder")) {
        record_current_state(main_thread, element, FfiStateFact::PlaceholderShown);
    } else if named(ak::fly_string_raw!("checked")) {
        record_current_state(main_thread, element, FfiStateFact::Checked);
        record_current_state(main_thread, element, FfiStateFact::Unchecked);
        if is_input && facts(type_state(element)) & INPUT_FACT_CHECKED_APPLIES != 0 {
            invalidate_after_default_state_change(main_thread, element, had_old_value);
        }
    } else if named(ak::fly_string_raw!("required")) || named(ak::fly_string_raw!("type")) {
        record_current_state(main_thread, element, FfiStateFact::Required);
        record_current_state(main_thread, element, FfiStateFact::Optional);
        // Which states a control can hold is decided by what kind of control it is, so a type
        // change moves them without any of them being written: a checked radio that becomes a text
        // field is not checked, and nothing says so but the type.
        if named(ak::fly_string_raw!("type")) {
            record_current_state(main_thread, element, FfiStateFact::Checked);
            record_current_state(main_thread, element, FfiStateFact::Unchecked);
            record_current_state(main_thread, element, FfiStateFact::PlaceholderShown);
            record_current_state(main_thread, element, FfiStateFact::Indeterminate);
            if is_input {
                invalidate_style_after_directionality_change(main_thread, element);
            }
        }
    } else if named(ak::fly_string_raw!("readonly")) {
        let can_be_read_write = can_be_read_write(element);
        if can_be_read_write && element_matches_state(main_thread, element, StateFact::Enabled) {
            let is_read_write = element_matches_state(main_thread, element, StateFact::ReadWrite);
            invalidate_after_read_write_state_change(main_thread, element, !is_read_write);
        }
        // NB: The readonly attribute bars an input element from constraint validation even where it does not apply.
        if can_be_read_write || is_input || is_form_associated_custom_element(element) {
            hooks::invalidate_style_after_validity_change(main_thread, element);
        }
    } else if named(ak::fly_string_raw!("switch"))
        || (named(ak::fly_string_raw!("value")) && element.class_id().is_a(NodeClassId::HTMLProgressElement))
    {
        record_current_state(main_thread, element, FfiStateFact::Indeterminate);
    } else if named(ak::fly_string_raw!("size")) || named(ak::fly_string_raw!("multiple")) {
        if element.class_id().is_a(NodeClassId::HTMLSelectElement) {
            record_current_state(main_thread, element, FfiStateFact::LibwebListBox);
        }
    } else if named(ak::fly_string_raw!("selected")) && element.class_id().is_a(NodeClassId::HTMLOptionElement) {
        invalidate_after_default_state_change(main_thread, element, had_old_value);
    }
}

/// See [`subtree_holds_focus_within_source`], for C++.
#[unsafe(no_mangle)]
pub extern "C" fn style_engine_subtree_holds_focus_within_source(subtree: EntryNode<'_>, source: &LentNode) -> bool {
    let (main_thread, subtree) = subtree.enter();
    let source = source.hold(&main_thread);
    subtree_holds_focus_within_source(subtree, source)
}

/// Whether moving `subtree` would move the `:focus-within` chain of `source`.
/// A shadow root does not itself occur on the path from its children to its host.
pub(crate) fn subtree_holds_focus_within_source(subtree: NodeRef, source: NodeRef) -> bool {
    // A slot can acquire assigned nodes and a host can take the children of its shadow root.
    // No other childless node can be above the source in the flat tree.
    if subtree.first_child().is_none() && subtree.shadow_root().is_none() && !is_slot(subtree) {
        return subtree == source;
    }
    let shadow_root = subtree.is_shadow_root();
    focus_within_chain(Some(source)).any(|node| node == subtree || (shadow_root && node.parent() == Some(subtree)))
}

/// Has the style engine hear whether each element `:focus-within` would hold on with `from` as the focused area matches
/// `:focus-within` now, for C++.
#[unsafe(no_mangle)]
pub extern "C" fn style_engine_republish_focus_within_chain(from: EntryNode<'_>) {
    let (_, from) = from.enter();
    republish_focus_within(from);
}

/// Ask the elements on this chain for their current match. A change to a slot
/// may have taken them off the focused area's chain.
pub(crate) fn republish_focus_within(from: NodeRef) {
    for node in focus_within_chain(Some(from)) {
        if node.is_element() {
            record_element_state_changed(node, FfiStateFact::FocusWithin, matches_focus_within(node));
        }
    }
}

/// Has the style engine hear whether `element` is in the state `fact` now, for C++.
#[unsafe(no_mangle)]
pub extern "C" fn style_engine_record_element_state(element: EntryNode<'_>, fact: FfiStateFact) {
    let (main_thread, element) = element.enter();
    record_current_state(&main_thread, element, fact);
}

/// Has the style engine hear whether the focused element of `document` indicates focus, which whether it takes keyboard
/// input decides, and which then changes without focus moving.
pub(crate) fn invalidate_after_focused_element_keyboard_input_change(main_thread: &MainThread<'_>, document: NodeRef) {
    if let Some(element) = focused_area(document).filter(|area| area.is_element()) {
        record_element_state_changed(
            element,
            FfiStateFact::FocusVisible,
            should_indicate_focus(main_thread, element),
        );
    }
}

/// As for [`invalidate_after_focused_element_keyboard_input_change`], for C++.
#[unsafe(no_mangle)]
pub extern "C" fn style_engine_invalidate_after_focused_element_keyboard_input_change(document: EntryNode<'_>) {
    let (main_thread, document) = document.enter();
    invalidate_after_focused_element_keyboard_input_change(&main_thread, document);
}

/// Has the style engine hear whether `element` is in the state `fact` now, `:default` or `:read-write`, where it moved
/// from `was`, for C++. With `:read-write` goes `:read-only`.
#[unsafe(no_mangle)]
pub extern "C" fn style_engine_record_element_state_moved(element: EntryNode<'_>, fact: FfiStateFact, was: bool) {
    let (main_thread, element) = element.enter();
    match fact {
        FfiStateFact::Default => invalidate_after_default_state_change(&main_thread, element, was),
        FfiStateFact::ReadWrite => invalidate_after_read_write_state_change(&main_thread, element, was),
        _ => unreachable!("only :default and :read-write move from a known state"),
    }
}

/// Has the style engine hear the states of `element` that the attribute named `local_name`, which had a value before
/// it changed as `had_old_value` says, decides, for C++.
///
/// # Safety
///
/// The element must be live, `local_name` the raw word of a live AK::Utf16FlyString, and the call must be made on the
/// main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn style_engine_record_states_implied_by_attribute(
    element: EntryNode<'_>,
    local_name: usize,
    had_old_value: bool,
) {
    let (mut main_thread, element) = element.enter();
    record_states_implied_by_attribute(&mut main_thread, element, local_name, had_old_value);
}

/// Has the style engine hear the validity states `element` now has, for C++.
#[unsafe(no_mangle)]
pub extern "C" fn style_engine_record_validity_state_facts(element: EntryNode<'_>) {
    let (mut main_thread, element) = element.enter();
    record_validity_state_facts(&mut main_thread, element);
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
    let node = |cell: &NodeCell| NodeRef::from_cell(cell, &main_thread);
    let (old_state, new_state) = (old_state.map(node), new_state.map(node));
    invalidate_after_pseudo_class_state_change(&mut main_thread, fact, old_state, new_state);
}
