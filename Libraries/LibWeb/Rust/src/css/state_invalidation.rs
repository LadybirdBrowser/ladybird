/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the style engine hears as the boolean pseudo-classes of elements move: each element whose state can have moved
//! hears the state it now has.

use std::collections::HashSet;
use std::iter::once;

use crate::css::element_states::{
    ValidityState, element_matches_state, element_range_state, elements_that_have_the_focus, focus_within_chain,
    matches_focus_within, user_validity_state, validity_state,
};
use crate::css::style::arrivals::{
    queue_change_of_document, request_frame_for_first_recorded_input, waiting_element_state_change_matters,
};
use crate::css::style::boundary::StyleChange;
use crate::css::style::dom_inputs::{published_host, record_element_state_changed};
use crate::css::style::host_atoms::withholds_validity;
use crate::css::style::input_types::STYLE_REACTION_RECOMPUTE_STYLE;
use crate::css::style::input_types::StateFact;
use crate::css::style::language_inputs::invalidate_style_after_directionality_change;
use crate::css::style::presentational_hints::presentational_hint_attribute_changed;
use crate::css::style::sheet_input::flush_deferred_style_change_event;
use crate::dom::element::as_element;
use crate::dom::element_core::ELEMENT_STYLE_USES_ATTR_CSS_FUNCTION;
use crate::dom::element_steps::attribute_is_presentational_hint;
use crate::dom::inline_style::record_inline_style_changed;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::dom::pseudo_element::associated_shadow_host_pseudo_element;
use crate::dom::queries::flat_tree_parent;
use crate::dom::rooted_nodes::{RootedNodes, with_rooted_nodes};
use crate::dom::slots::is_slot;
use crate::dom::subtree_insertion_scope::{
    nearest_inclusive_fieldset_ancestor_of_parent_of_inserted_subtree, parent_of_inserted_subtree,
};
use crate::html::focus::{focused_area, should_indicate_focus};
use crate::html::form_owner::{form_owner, is_form_associated_custom_element};
use crate::html::input::InputRangeState;
use crate::html::input_state::{INPUT_FACT_CHECKED_APPLIES, INPUT_FACT_READONLY_APPLIES, facts, type_state};
use crate::html::presentational_hints::has_attribute;
use crate::stage::MainThread;
use crate::stage::MayRunScript;

crate::stage::main_thread_ffi_entries!(without_host);

/// Has the style engine hear the validity states `element` now has: `:valid`, `:invalid`, their user-interacted
/// counterparts, and for an input element, `:in-range` and `:out-of-range`.
fn record_validity_state_facts(main_thread: &mut MainThread<'_>, element: NodeRef) {
    let validity = validity_state(main_thread, element);
    record_element_state_changed(element, StateFact::Valid, validity == ValidityState::Valid);
    record_element_state_changed(element, StateFact::Invalid, validity == ValidityState::Invalid);

    let user_validity = user_validity_state(main_thread, element);
    record_element_state_changed(element, StateFact::UserValid, user_validity == ValidityState::Valid);
    record_element_state_changed(element, StateFact::UserInvalid, user_validity == ValidityState::Invalid);

    if element.class_id().is_a(NodeClassId::HTMLInputElement) {
        let range = element_range_state(main_thread, element);
        record_element_state_changed(element, StateFact::InRange, range == InputRangeState::InRange);
        record_element_state_changed(element, StateFact::OutOfRange, range == InputRangeState::OutOfRange);
    }
}

/// Has the style engine hear whether each element that has the focus while `focused_area` is the focused area of its
/// document matches `:focus`.
pub(crate) fn record_focus_of_elements_that_have_the_focus(focused_area: NodeRef, focused: bool) {
    for element in elements_that_have_the_focus(Some(focused_area)) {
        record_element_state_changed(element, StateFact::Focus, focused);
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
    fact: StateFact,
    old_state: Option<NodeRef>,
    new_state: Option<NodeRef>,
) {
    if old_state.is_none() && new_state.is_none() {
        return;
    }

    // NB: The shadow hosts whose shadow trees contain the focused area have the focus too.
    if fact == StateFact::Focus {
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

    if fact != StateFact::FocusWithin {
        let old_element = old_state.filter(|node| node.is_element());
        let new_element = new_state.filter(|node| node.is_element());
        if let Some(element) = old_element.filter(|&element| Some(element) != new_element) {
            record_element_state_changed(element, fact, false);
        }
        if let Some(element) = new_element.filter(|&element| Some(element) != old_element) {
            // `:focus-visible` is not focus. It is focus the user agent has decided to indicate, which the element
            // answers for itself, so a focus move publishes what the element says rather than the move. Publishing the
            // move lights up every element script focuses.
            let value = fact != StateFact::FocusVisible || should_indicate_focus(main_thread, element);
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
pub(crate) fn record_current_state(main_thread: &MainThread<'_>, element: NodeRef, fact: StateFact) {
    // OPTIMIZATION: No style engine tracks an element that is not connected, so there is no use for its state.
    if !element.is_connected() {
        return;
    }
    let value = element_matches_state(main_thread, element, fact);
    record_element_state_changed(element, fact, value);
}

/// Has the style engine hear whether `element` matches `:default` now, where it moved from `was_default`.
pub(crate) fn invalidate_after_default_state_change(main_thread: &MainThread<'_>, element: NodeRef, was_default: bool) {
    let is_default = element_matches_state(main_thread, element, StateFact::Default);
    if was_default == is_default {
        return;
    }
    record_element_state_changed(element, StateFact::Default, is_default);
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
    record_element_state_changed(element, StateFact::ReadOnly, !is_read_write);
    record_element_state_changed(element, StateFact::ReadWrite, is_read_write);
}

/// Has the style engine hear the states of `element` that its custom element state decides: `:defined`, and for a
/// form-associated custom element, `:enabled`, `:disabled` and the validity states.
pub(crate) fn invalidate_after_custom_element_state_change(main_thread: &mut MainThread<'_>, element: NodeRef) {
    if element.style_node_id().is_none() {
        return;
    }
    record_current_state(main_thread, element, StateFact::Defined);
    record_current_state(main_thread, element, StateFact::Enabled);
    record_current_state(main_thread, element, StateFact::Disabled);
    invalidate_after_validity_change(main_thread, element);
}

/// Whether `element` is an input element the readonly attribute applies to, or a textarea element.
fn can_be_read_write(element: NodeRef) -> bool {
    (element.class_id().is_a(NodeClassId::HTMLInputElement)
        && facts(type_state(element)) & INPUT_FACT_READONLY_APPLIES != 0)
        || element.class_id().is_a(NodeClassId::HTMLTextAreaElement)
}

/// Has the style engine hear the states of `element` that whether it is disabled decides. Answers whether it has any.
pub(crate) fn record_disabled_state(main_thread: &MainThread<'_>, element: NodeRef) -> bool {
    let matches_disabled = element_matches_state(main_thread, element, StateFact::Disabled);
    let matches_enabled = element_matches_state(main_thread, element, StateFact::Enabled);
    if !matches_disabled && !matches_enabled {
        return false;
    }
    record_element_state_changed(element, StateFact::Disabled, matches_disabled);
    record_element_state_changed(element, StateFact::Enabled, matches_enabled);
    if can_be_read_write(element) && !has_attribute(as_element(main_thread, element), ak::fly_string_raw!("readonly")) {
        let is_read_write = element_matches_state(main_thread, element, StateFact::ReadWrite);
        invalidate_after_read_write_state_change(main_thread, element, !is_read_write);
    }
    true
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
            if record_disabled_state(main_thread, descendant) {
                invalidate_after_validity_change(main_thread, descendant);
            }
        }
    } else if named(ak::fly_string_raw!("placeholder")) {
        record_current_state(main_thread, element, StateFact::PlaceholderShown);
    } else if named(ak::fly_string_raw!("checked")) {
        record_current_state(main_thread, element, StateFact::Checked);
        record_current_state(main_thread, element, StateFact::Unchecked);
        if is_input && facts(type_state(element)) & INPUT_FACT_CHECKED_APPLIES != 0 {
            invalidate_after_default_state_change(main_thread, element, had_old_value);
        }
    } else if named(ak::fly_string_raw!("required")) || named(ak::fly_string_raw!("type")) {
        record_current_state(main_thread, element, StateFact::Required);
        record_current_state(main_thread, element, StateFact::Optional);
        // Which states a control can hold is decided by what kind of control it is, so a type
        // change moves them without any of them being written: a checked radio that becomes a text
        // field is not checked, and nothing says so but the type.
        if named(ak::fly_string_raw!("type")) {
            record_current_state(main_thread, element, StateFact::Checked);
            record_current_state(main_thread, element, StateFact::Unchecked);
            record_current_state(main_thread, element, StateFact::PlaceholderShown);
            record_current_state(main_thread, element, StateFact::Indeterminate);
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
            invalidate_after_validity_change(main_thread, element);
        }
    } else if named(ak::fly_string_raw!("switch"))
        || (named(ak::fly_string_raw!("value")) && element.class_id().is_a(NodeClassId::HTMLProgressElement))
    {
        record_current_state(main_thread, element, StateFact::Indeterminate);
    } else if named(ak::fly_string_raw!("size")) || named(ak::fly_string_raw!("multiple")) {
        if element.class_id().is_a(NodeClassId::HTMLSelectElement) {
            record_current_state(main_thread, element, StateFact::LibwebListBox);
        }
    } else if named(ak::fly_string_raw!("selected")) && element.class_id().is_a(NodeClassId::HTMLOptionElement) {
        invalidate_after_default_state_change(main_thread, element, had_old_value);
    }
}

/// Unlike :focus-within, :focus follows the shadow hosts of the focused area even above a top layer element.
pub(crate) fn invalidate_shadow_host_focus_after_move(
    main_thread: &mut MainThread<'_>,
    subtree: NodeRef,
    old_root: NodeRef,
) {
    let new_root = subtree.root();
    if old_root == new_root {
        return;
    }
    let source = focused_area(subtree.document()).filter(|area| !area.class_id().is_a(NodeClassId::NavigableContainer));
    if elements_that_have_the_focus(source).any(|element| subtree.is_inclusive_ancestor_of(element)) {
        invalidate_after_pseudo_class_state_change(main_thread, StateFact::Focus, old_root.host(), new_root.host());
    }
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

/// Ask the elements on this chain for their current match. A change to a slot
/// may have taken them off the focused area's chain.
pub(crate) fn republish_focus_within(from: NodeRef) {
    for node in focus_within_chain(Some(from)) {
        if node.is_element() {
            record_element_state_changed(node, StateFact::FocusWithin, matches_focus_within(node));
        }
    }
}

/// Has the style engine hear which elements have the focus within them, after `subtree` joined a connected parent from a
/// tree of its own, before any of its nodes is connected.
pub(crate) fn invalidate_after_subtree_connecting(subtree: NodeRef) {
    let Some(source) = focused_area(subtree.document()) else {
        return;
    };
    // OPTIMIZATION: A connected source cannot be in the disconnected subtree. A slot in the subtree
    //               can only take the source if its host is outside the subtree.
    if source.is_connected() && !subtree.is_connected() && !subtree.root().is_shadow_root() {
        return;
    }
    if subtree_holds_focus_within_source(subtree, source) {
        republish_focus_within(source);
    }
}

/// Has the style engine hear which elements have the focus within them, after `subtree`, whose parent in the flat tree
/// is still the same, started or stopped being rendered in the top layer.
// A state that propagates to ancestors is a statement about the subtree below them, so moving a
// subtree that holds one moves the state: the chain above where it was stops holding it and the
// chain above where it landed starts, and no feature of any element in either chain moved to say
// so. The source has not moved relative to itself, so each element is asked its own answer rather
// than being told a transition.
pub(crate) fn invalidate_after_subtree_place_changed(subtree: NodeRef) {
    let Some(source) = focused_area(subtree.document()) else {
        return;
    };
    if !subtree_holds_focus_within_source(subtree, source) {
        return;
    }
    republish_focus_within(source);
    if let Some(parent) = flat_tree_parent(subtree) {
        republish_focus_within(parent);
    }
}

/// Has the style engine hear which elements have the focus within them, after `subtree`, which holds it, left.
// NB: A slot leaving takes the flat tree chain of the elements assigned to it along, though they stay where they are, so
//     that the source stands in no chain through the subtree by the time the subtree has left.
pub(crate) fn invalidate_after_subtree_holding_a_state_source_left(subtree: NodeRef, old_parent: NodeRef) {
    let Some(source) = focused_area(subtree.document()) else {
        return;
    };
    republish_focus_within(source);
    republish_focus_within(subtree);
    republish_focus_within(old_parent);
}

fn is_form_or_fieldset(node: NodeRef) -> bool {
    node.class_id().is_a(NodeClassId::HTMLFormElement) || node.class_id().is_a(NodeClassId::HTMLFieldSetElement)
}

/// Has the style engine hear the validity states of the forms and the fieldsets among `old_ancestor` and its ancestors,
/// after a control left them.
// NB: A control leaving the tree takes its constraints with it, so the form and the fieldsets it was under answer
//     differently for `:valid`/`:invalid` without anything about them having moved. The control is gone by the time
//     this runs, so the containers are reached from where it was.
pub(crate) fn invalidate_after_form_control_left(main_thread: &mut MainThread<'_>, old_ancestor: NodeRef) {
    for ancestor in once(old_ancestor).chain(old_ancestor.ancestors()) {
        if is_form_or_fieldset(ancestor) {
            defer_validity_states(main_thread, ancestor);
        }
    }
}

/// Whether the style engine hears of the states that `element` takes.
pub(crate) fn can_record_state_changes(element: NodeRef) -> bool {
    // An element whose initial features are pending publishes its current state when those features are recorded.
    // A state an element waiting in a display:none subtree takes matters where a `:has()` argument may reach the
    // element by a state, for record_element_state_changed() to release the children waiting with it.
    published_host(&element).is_some()
        || (element.style_node_id().is_none() && waiting_element_state_change_matters(element))
}

fn validity_is_withheld(element: NodeRef) -> bool {
    element.is_connected()
        && element
            .document_core()
            .style_engine_host()
            .is_some_and(withholds_validity)
}

/// Has the style engine hear the validity states `element` now has, where something may read them.
// A control's validity is also its form's and its ancestor fieldsets': `:invalid` on a form is a statement about the
// controls under it. Each element whose truth can have moved hears the state it now has, which is what lets a change
// that moved nothing publish nothing.
pub(crate) fn record_validity_states(main_thread: &mut MainThread<'_>, element: NodeRef) {
    // OPTIMIZATION: Checking a control's constraints is the cost of this, which a value set by script pays each time.
    if can_record_state_changes(element) && !validity_is_withheld(element) {
        record_validity_state_facts(main_thread, element);
    }
}

/// Has the style engine hear the validity states `element` has once its input is next submitted, where something may
/// read them.
///
/// A form's or fieldset's validity is a statement about each control under it, so recording it as each of its controls
/// moves would check every control of the form again for each one.
fn defer_validity_states(main_thread: &mut MainThread<'_>, element: NodeRef) {
    // An element waiting in a display:none subtree has no identity to defer under, and the state it takes may release
    // the children waiting with it.
    let Some((host, node)) = published_host(&element) else {
        record_validity_states(main_thread, element);
        return;
    };
    if withholds_validity(host) {
        return;
    }
    let memo = host.engine_memo();
    request_frame_for_first_recorded_input(host, element.document());
    memo.nodes_with_deferred_validity_states.borrow_mut().insert(node);
}

/// Has the style engine hear the validity states of `element`, whose validity may have changed, and those of its form
/// and its ancestor fieldsets.
///
/// Allocates. Runs no script, and leaves the tree as it is.
pub(crate) fn invalidate_after_validity_change(main_thread: &mut MainThread<'_>, element: NodeRef) {
    record_validity_states(main_thread, element);

    if let Some(form) = form_owner(element) {
        defer_validity_states(main_thread, form);
    }

    // OPTIMIZATION: The ancestors of an element that is not connected are not connected either, and so none of them
    //               can record a state.
    if !element.is_connected() {
        return;
    }

    // OPTIMIZATION: A connected fieldset element tells its node document that it has one as it connects, which it does
    //               before the insertion steps reach its descendants, so the ancestors of an element in a document
    //               without one hold no fieldset element.
    if !element.document_core().has_form_or_fieldset_element() {
        return;
    }

    let parent_of_inserted_subtree = parent_of_inserted_subtree(element.document());
    let mut ancestor = element.parent();
    while let Some(node) = ancestor {
        // OPTIMIZATION: The ancestors of an element in an inserted subtree end with the inclusive ancestors of the
        //               subtree's parent, whose nearest fieldset element is worked out once for the whole subtree.
        let fieldset = if Some(node) == parent_of_inserted_subtree {
            nearest_inclusive_fieldset_ancestor_of_parent_of_inserted_subtree(element.document())
        } else {
            Some(node)
        };
        let Some(node) = fieldset else {
            return;
        };
        if node.class_id().is_a(NodeClassId::HTMLFieldSetElement) {
            defer_validity_states(main_thread, node);
        }
        ancestor = node.parent();
    }
}

/// Has the style engine hear whether the focused element of `document` indicates focus, which whether it takes keyboard
/// input decides, and which then changes without focus moving.
pub(crate) fn invalidate_after_focused_element_keyboard_input_change(main_thread: &MainThread<'_>, document: NodeRef) {
    if let Some(element) = focused_area(document).filter(|area| area.is_element()) {
        record_element_state_changed(
            element,
            StateFact::FocusVisible,
            should_indicate_focus(main_thread, element),
        );
    }
}

/// Has the style of `element` follow the attribute named `name`, whose value changed.
pub(crate) fn invalidate_style_after_attribute_change(
    main_thread: &mut MayRunScript<'_>,
    element: NodeRef,
    name: usize,
    had_old_value: bool,
    has_value: bool,
) {
    if element.style_node_id().is_none() {
        return;
    }

    // An attribute that sources declarations changes what wins on this element. That is a
    // declaration input, not a selector one, and StyleEngine reaches the element from it directly.
    if name == ak::fly_string_raw!("style") {
        record_inline_style_changed(main_thread, element, had_old_value, has_value);
    } else {
        let core = element.element_core().expect("only an element has attributes");
        if core.style_flags() & ELEMENT_STYLE_USES_ATTR_CSS_FUNCTION != 0 {
            // An attr() substitutes the attribute's value, which the engine holds beside the element's
            // other facts: the element's record is driven again there, like any derived recompute. A
            // shadow host's element-backed pseudo-elements read its attributes too, and are driven
            // again with it.
            flush_deferred_style_change_event(main_thread, element.document());
            record_style_to_recompute(element);
            for shadow_element in element.shadow_root().into_iter().flat_map(NodeRef::descendants) {
                if associated_shadow_host_pseudo_element(shadow_element).is_some() {
                    record_style_to_recompute(shadow_element);
                }
            }
        }
        if attribute_is_presentational_hint(main_thread, element, name) {
            presentational_hint_attribute_changed(main_thread, element);
        }
    }

    // The pseudo-classes an attribute implies are separate facts about the element, and each is its
    // own input: `disabled` makes an element `:disabled`, `required` makes it `:required`.
    record_states_implied_by_attribute(main_thread, element, name, had_old_value);
}

pub(crate) fn record_style_to_recompute(element: NodeRef) {
    if let Some((host, style_node)) = element.document_core().style_engine_host().zip(element.style_node_id()) {
        let change = StyleChange::RecordDerivedElementStyleInput {
            node: style_node,
            reaction: STYLE_REACTION_RECOMPUTE_STYLE,
            inherited_style_groups: 0,
        };
        queue_change_of_document(host, element.document(), change);
    }
}
