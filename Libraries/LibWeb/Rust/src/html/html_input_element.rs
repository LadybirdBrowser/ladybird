/*
 * Copyright (c) 2018-2025, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2022, Adam Hodgen <ant1441@gmail.com>
 * Copyright (c) 2022, Andrew Kaster <akaster@serenityos.org>
 * Copyright (c) 2023-2026, Shannon Booth <shannon@serenityos.org>
 * Copyright (c) 2023, Bastiaan van der Plaat <bastiaan.v.d.plaat@gmail.com>
 * Copyright (c) 2024-2026, Jelle Raaijmakers <jelle@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The state of an input element, and the steps that keep it as the element is made, moves through trees, and gets and
//! loses the focus. The state that only inputs of some types keep is in html/input_extras.rs.

use core::mem::offset_of;

use libgc_api::Trace;

use crate::css::state_invalidation::record_current_state;
use crate::css::style::input_types::StateFact;
use crate::dom::element_core::INPUT_TYPE_STATE_RANGE;
use crate::dom::element_core::INPUT_TYPE_STATE_TEXT;
use crate::dom::element_objects::HTML_ELEMENT_PAYLOAD_OFFSET;
use crate::dom::element_objects::PayloadClass;
use crate::dom::element_objects::RustPayload;
use crate::dom::element_objects::payload_class;
use crate::dom::hooks::IsSubtreeRoot;
use crate::dom::layout_invalidation::set_needs_repaint;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_core::NodeMember;
use crate::dom::node_ref::NodeRef;
use crate::html::data_list_suggestions::close_data_list_suggestions;
use crate::html::date_time_fields;
use crate::html::focus::{FocusChange, FocusTrigger, last_focus_trigger};
use crate::html::input_interaction::commit_changes_that_lost_focus;
use crate::html::input_shadow_tree::ensure_text_node;
use crate::html::input_shadow_tree::suggestions_source_element_did_change;
use crate::html::input_shadow_tree::update_text_overflow;
use crate::html::input_state;
use crate::html::input_state::INPUT_FACT_HAS_DATE_PICKER;
use crate::html::input_state::INPUT_FACT_HAS_SELECTABLE_TEXT;
use crate::html::input_state::facts;
use crate::html::input_state::type_state;
use crate::html::pickers::close_picker_of_removed_input;
use crate::html::radio_button_group::RadioButtonGroupMembership;
use crate::html::radio_button_group::update_radio_button_group_registration_if_needed;
use crate::html::text_control::SELECTION_DIRECTION_NONE;
use crate::html::text_control::SelectionSource;
use crate::html::text_control::TEXT_CONTROL_CORE_OFFSET;
use crate::html::text_control::TextControlCore;
use crate::html::text_control::reveal_cursor_in_control_if_pending;
use crate::html::text_control::set_the_selection_range;
use crate::html::text_control::text_node;
use crate::html::text_control_editing::web_authentication_field_received_focus;
use crate::selection::core::remove_all_ranges_of;
use crate::stage::MainThread;
use crate::stage::MayRunScript;
use crate::stage::TreeChange;

#[derive(Trace)]
#[repr(C)]
pub(crate) struct InputPayload {
    control: TextControlCore,
    pub(crate) radio_button_group_membership: RadioButtonGroupMembership,
    pub(crate) text_input_parts: TextInputParts,
}

const _: () = assert!(HTML_ELEMENT_PAYLOAD_OFFSET + offset_of!(InputPayload, control) == TEXT_CONTROL_CORE_OFFSET);

/// The parts of the shadow tree of a text input, which are null for the other types of inputs.
#[derive(Default, Trace)]
pub(crate) struct TextInputParts {
    pub(crate) inner_text_element: NodeMember,
    pub(crate) placeholder_element: NodeMember,
    pub(crate) placeholder_text_node: NodeMember,
}

impl RustPayload for InputPayload {
    const NAME: &'static str = "HTMLInputElement";

    #[inline(always)]
    fn new() -> Self {
        Self {
            control: TextControlCore::new(),
            radio_button_group_membership: RadioButtonGroupMembership::new(),
            text_input_parts: TextInputParts::default(),
        }
    }

    fn release(&self) {
        // SAFETY: Nothing reads the strings of an element that is being destroyed.
        unsafe {
            drop(self.control.value.take());
            self.radio_button_group_membership.release();
        }
    }
}

pub(crate) static PAYLOAD: PayloadClass = payload_class::<InputPayload>();

#[inline(always)]
pub(crate) fn input_payload(input: &NodeRef) -> &InputPayload {
    assert_eq!(input.class_id(), NodeClassId::HTMLInputElement);
    // SAFETY: The payload of an input element is an InputPayload.
    unsafe { input.payload::<InputPayload>() }
}

/// The creation steps of input elements, which start out with their type attribute in the Text state.
pub(crate) fn creation_steps(_main_thread: &mut MainThread<'_>, input: NodeRef) {
    input
        .element_core()
        .expect("an input element is an element")
        .set_class_state(INPUT_TYPE_STATE_TEXT);
}

/// The insertion steps of input elements.
pub(crate) fn insertion_steps(main_thread: &mut MayRunScript<'_>, input: NodeRef) {
    // NB: The user-agent shadow tree is rendering state. It is created when a style update installs a style that gives
    //     the connected control a box, see html/input_shadow_tree.rs. Creating it in the insertion steps would also
    //     materialize controls in detached and short-lived trees, and in display:none ones.

    // https://html.spec.whatwg.org/multipage/input.html#radio-button-state-(type=radio)
    // When any of the following phenomena occur, if the element's checkedness state is true after the occurrence,
    // the checkedness state of all the other elements in the same radio button group must be set to false:
    // ...
    // - The element becomes connected.
    // NB: Registering the element with its radio button group sets the checkedness of the other elements in the
    //     group to false.
    update_radio_button_group_registration_if_needed(main_thread, input);

    // NB: Whether the placeholder shows can have changed while the element was inserted.
    record_current_state(main_thread, input, StateFact::PlaceholderShown);
}

/// The removing steps of input elements.
pub(crate) fn removing_steps(
    tree: &mut TreeChange<'_, '_>,
    input: NodeRef,
    _is_subtree_root: IsSubtreeRoot,
    _old_ancestor: NodeRef,
    _old_root: NodeRef,
) {
    close_data_list_suggestions(input);
    close_picker_of_removed_input(input);
    update_radio_button_group_registration_if_needed(tree, input);
}

/// The moving steps of input elements.
pub(crate) fn moving_steps(
    tree: &mut TreeChange<'_, '_>,
    input: NodeRef,
    _is_subtree_root: IsSubtreeRoot,
    _old_ancestor: NodeRef,
) {
    update_radio_button_group_registration_if_needed(tree, input);

    // NB: Moving to a different tree can change which datalist supplies the tick marks.
    if type_state(input) == INPUT_TYPE_STATE_RANGE {
        tree.owe(suggestions_source_element_did_change, input);
    }
}

pub(crate) fn focus_change_steps(main_thread: &mut MayRunScript<'_>, input: NodeRef, change: FocusChange) {
    match change {
        FocusChange::Received => did_receive_focus(main_thread, input),
        FocusChange::Lost => did_lose_focus(main_thread, input),
    }
}

fn did_receive_focus(main_thread: &mut MayRunScript<'_>, input: NodeRef) {
    let document = input.document();
    let given_by_pointer = last_focus_trigger(document) == FocusTrigger::Click;
    let given_by_keyboard = last_focus_trigger(document) == FocusTrigger::Key;
    web_authentication_field_received_focus(main_thread, input, given_by_pointer || given_by_keyboard);

    let facts = facts(type_state(input));
    if facts & INPUT_FACT_HAS_DATE_PICKER != 0 {
        date_time_fields::focus_changed(main_thread, input, true, given_by_pointer);
    }

    update_text_overflow(main_thread, input, true);

    // NB: The caret of a focused input is painted in its text node, which an input with no value has not made yet.
    if ensure_text_node(main_thread, input).is_none() {
        return;
    }
    repaint_text(main_thread, input);

    if facts & INPUT_FACT_HAS_SELECTABLE_TEXT != 0 {
        if given_by_keyboard {
            set_the_selection_range(
                main_thread,
                input,
                Some(0),
                Some(u32::MAX),
                SELECTION_DIRECTION_NONE,
                SelectionSource::Dom,
            );
        } else {
            remove_all_ranges_of(main_thread, document);
        }
    }
}

fn did_lose_focus(main_thread: &mut MayRunScript<'_>, input: NodeRef) {
    close_data_list_suggestions(input);
    reveal_cursor_in_control_if_pending(main_thread, input);
    if facts(type_state(input)) & INPUT_FACT_HAS_DATE_PICKER != 0 {
        date_time_fields::focus_changed(main_thread, input, false, false);
    }
    update_text_overflow(main_thread, input, false);
    repaint_text(main_thread, input);
    commit_changes_that_lost_focus(main_thread, input);
}

fn repaint_text(main_thread: &mut MainThread<'_>, input: NodeRef) {
    // SAFETY: The input traces the parts of its shadow tree, which keeps them alive.
    let placeholder_text_node =
        unsafe { NodeRef::from_member(&input_payload(&input).text_input_parts.placeholder_text_node) };
    for node in [text_node(&input), placeholder_text_node].into_iter().flatten() {
        set_needs_repaint(main_thread, node);
    }
}

pub(crate) fn is_mutable(main_thread: &MainThread<'_>, input: NodeRef) -> bool {
    input_state::is_mutable(main_thread, input, facts(type_state(input)))
}
