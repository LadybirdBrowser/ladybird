/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What an assistive technology does with the nodes of the accessibility tree. The actions answer whether they went
//! ahead. They run script, unless they say otherwise.

use ak::Utf16String;

use super::accessibility_tree::{attribute_is, includes_element};
use super::focus::{
    FocusTrigger, RequestedFocusVisibility, ScrollIntoViewOnFocus, focused_area, is_focusable, is_inert,
    run_focusing_steps,
};
use super::form_controls::is_actually_disabled;
use super::html_element::input_method_context_changed;
use super::input_interaction::set_slider_value_from_user;
use super::input_state::{INPUT_FACT_SELECTION_APPLIES, type_state};
use super::key_input::replace_selected_text;
use super::scroll_into_view::{ScrollIntoViewAlignment, ScrollIntoViewMode, scroll_element_into_view};
use super::text_control::{
    SELECTION_DIRECTION_NONE, SelectionSource, is_input_without, is_text_control, relevant_value,
    relevant_value_length, set_the_selection_range, text_control_core,
};
use crate::css::style::reaction_application::{DisplayListInvalidation, request_document_repaint};
use crate::dom::document::is_fully_active;
use crate::dom::element_core::{INPUT_TYPE_STATE_EMAIL, INPUT_TYPE_STATE_PASSWORD};
use crate::dom::entry_node::EntryNode;
use crate::dom::layout_invalidation::set_needs_repaint_and_hit_test;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::{NodeRef, RawNullableNodeRef};
use crate::dom::rare_extras::{ensure_rare_extras, rare_extras};
use crate::editing::exec_command::is_mutable;
use crate::stage::MainThread;

/// The element of `document` that an assistive technology shows its focus ring on, if any.
fn focus_target(document: NodeRef) -> Option<NodeRef> {
    let target = rare_extras(document)?.rarer()?.accessibility_focus_target.get()?;
    // SAFETY: The document keeps the element alive.
    Some(unsafe { NodeRef::from_pointer(target) })
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_accessibility_focus_target(document: EntryNode<'_>) -> RawNullableNodeRef {
    let (_, document) = document.enter();
    focus_target(document).into()
}

/// Runs no script.
fn set_focus_target(main_thread: &mut MainThread<'_>, document: NodeRef, target: Option<NodeRef>) {
    let old_target = focus_target(document);
    if old_target == target {
        return;
    }
    ensure_rare_extras(main_thread, document)
        .ensure_rarer()
        .accessibility_focus_target
        .set(target.map(NodeRef::pointer));

    // The AT focus ring is a paint-time browser overlay (see outline_data_for_paint). So, moving it between elements
    // only requires a repaint — not a style recomputation. Cached paint commands capture the ring, though — so both
    // the element losing it and the element gaining it must invalidate their caches, and re-record.
    for element in old_target.into_iter().chain(target) {
        set_needs_repaint_and_hit_test(main_thread, element);
    }
    request_document_repaint(
        main_thread,
        document,
        DisplayListInvalidation::PaintCommandsAndHitTestList,
    );
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_accessibility_set_focus_target(element: EntryNode<'_>) {
    let (mut main_thread, element) = element.enter();
    set_focus_target(&mut main_thread, element.document(), Some(element));
}

/// The element that a press of `node` clicks, or null where the tree does not offer it. Runs no script.
#[unsafe(no_mangle)]
pub extern "C" fn rust_accessibility_element_to_press(node: EntryNode<'_>) -> RawNullableNodeRef {
    let (mut main_thread, node) = node.enter();
    let element = if node.is_element() {
        Some(node)
    } else {
        parent_element(node)
    };
    element
        .filter(|&element| {
            is_fully_active(element.document())
                && element.is_connected()
                && includes_element(&mut main_thread, element)
                && !is_inert(element)
                && !is_actually_disabled(&main_thread, element)
        })
        .into()
}

fn parent_element(node: NodeRef) -> Option<NodeRef> {
    node.parent().filter(|parent| parent.is_element())
}

/// Sets the value of the range input `node`, as the user does.
#[unsafe(no_mangle)]
pub extern "C" fn rust_accessibility_set_value(node: EntryNode<'_>, value: f64) -> bool {
    let (mut main_thread, node) = node.enter();
    if node.class_id() != NodeClassId::HTMLInputElement || !is_fully_active(node.document()) {
        return false;
    }
    set_slider_value_from_user(&mut main_thread, node, value, true);
    true
}

fn can_select_text_of(main_thread: &MainThread<'_>, node: NodeRef) -> bool {
    is_text_control(&node)
        && is_fully_active(node.document())
        && node.is_connected()
        && has_text_ranges(node)
        && !is_actually_disabled(main_thread, node)
        && !attribute_is(main_thread, node, ak::fly_string_raw!("aria-disabled"), "true")
}

/// Whether the tree shows the selection of `text_control`.
fn has_text_ranges(text_control: NodeRef) -> bool {
    if text_control.class_id() != NodeClassId::HTMLInputElement {
        return true;
    }
    match type_state(text_control) {
        INPUT_TYPE_STATE_EMAIL => true,
        INPUT_TYPE_STATE_PASSWORD => false,
        _ => !is_input_without(text_control, INPUT_FACT_SELECTION_APPLIES),
    }
}

fn can_edit_text_of(main_thread: &MainThread<'_>, node: NodeRef) -> bool {
    can_select_text_of(main_thread, node)
        && is_mutable(main_thread, node)
        && !attribute_is(main_thread, node, ak::fly_string_raw!("aria-readonly"), "true")
}

/// Gives `element` the focus as the Tab key does, so that :focus-visible matches and the ring is drawn. Drops any
/// browse-mode accessibility focus ring so it does not linger.
fn focus(main_thread: &mut MainThread<'_>, element: NodeRef) {
    set_focus_target(main_thread, element.document(), None);
    run_focusing_steps(
        main_thread,
        Some(element),
        None,
        FocusTrigger::Key,
        ScrollIntoViewOnFocus::Yes,
        RequestedFocusVisibility::Unspecified,
    );
}

/// Focuses the text control `node`, and answers whether it has the focus in the same document and `can_act` still
/// holds.
fn focus_text_control(
    main_thread: &mut MainThread<'_>,
    node: NodeRef,
    can_act: fn(&MainThread<'_>, NodeRef) -> bool,
) -> bool {
    if !can_act(main_thread, node) {
        return false;
    }
    let document = node.document();
    focus(main_thread, node);
    // NB: A focus handler can move the text control to a document of another page, which the action is not for.
    node.document() == document && focused_area(document) == Some(node) && can_act(main_thread, node)
}

/// Selects the text of the text control `node` from `start` to `end`.
#[unsafe(no_mangle)]
pub extern "C" fn rust_accessibility_select_text(node: EntryNode<'_>, start: u32, end: u32) -> bool {
    let (mut main_thread, node) = node.enter();
    let main_thread = &mut main_thread;
    if !focus_text_control(main_thread, node, can_select_text_of)
        || start > end
        || end as usize > relevant_value_length(main_thread, node)
    {
        return false;
    }
    set_the_selection_range(
        main_thread,
        node,
        Some(start),
        Some(end),
        SELECTION_DIRECTION_NONE,
        SelectionSource::Ui,
    );
    input_method_context_changed(node.document());
    true
}

/// Replaces the selected text of the text control `node`, or all of its text where `replaces_all` holds, with `text`,
/// a raw string that the caller keeps.
///
/// # Safety
///
/// `text` must be the raw word of a live string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_accessibility_replace_text(node: EntryNode<'_>, text: usize, replaces_all: bool) -> bool {
    // SAFETY: Guaranteed by the caller.
    let text = unsafe { Utf16String::from_raw_borrowed(text) };
    let (mut main_thread, node) = node.enter();
    let main_thread = &mut main_thread;
    if !focus_text_control(main_thread, node, can_edit_text_of) {
        return false;
    }
    let document = node.document();
    if replaces_all {
        let selection_of = |node: NodeRef| {
            let core = text_control_core(&node);
            let (start, end) = (core.selection_start(), core.selection_end());
            (start.min(end), start.max(end), core.selection_direction.get())
        };
        let select = |main_thread: &mut MainThread<'_>, (start, end, direction): (u32, u32, u8)| {
            set_the_selection_range(
                main_thread,
                node,
                Some(start),
                Some(end),
                direction,
                SelectionSource::Dom,
            );
        };
        let original_selection = selection_of(node);
        let original_value = relevant_value(main_thread, node);
        let all = (
            0,
            original_value.length_in_code_units() as u32,
            SELECTION_DIRECTION_NONE,
        );
        select(main_thread, all);
        replace_selected_text(main_thread, document, &text);
        if relevant_value(main_thread, node) == original_value && selection_of(node) == all {
            select(main_thread, original_selection);
        }
    } else {
        replace_selected_text(main_thread, document, &text);
    }
    input_method_context_changed(document);
    true
}

/// Browse-mode navigation shows a focus ring on an element without moving DOM focus. Scrolls `element` into view, and
/// marks it as the page's AT focus target — which is painted as a browser overlay (see outline_data_for_paint).
/// Keyboard activation and form state stay wherever the user last explicitly focused.
fn show_focus_ring(main_thread: &mut MainThread<'_>, element: NodeRef) {
    scroll_element_into_view(
        element,
        ScrollIntoViewAlignment::Nearest,
        ScrollIntoViewAlignment::Nearest,
        ScrollIntoViewMode::Always,
    );
    set_focus_target(main_thread, element.document(), Some(element));
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_accessibility_focus(node: EntryNode<'_>) -> bool {
    let (mut main_thread, node) = node.enter();
    let main_thread = &mut main_thread;
    // This early return prevents VoiceOver from incorrectly identifying elements with focused text nodes as "selectable
    // groups", and then unexpectedly interrupting its reading to announce them as such, and then stopping while it
    // waits for user action.
    if !node.is_element() {
        return false;
    }
    if is_focusable(main_thread, node) {
        focus(main_thread, node);
    } else {
        // A non-focusable element (heading, paragraph, etc.) cannot take DOM focus. Show the accessibility focus ring
        // instead of forcing focusability by writing a tabindex attribute, which was a permanent, web-observable
        // mutation of the page.
        show_focus_ring(main_thread, node);
    }
    true
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_accessibility_scroll_into_view(node: EntryNode<'_>) -> bool {
    let (mut main_thread, node) = node.enter();
    let element = if node.is_element() {
        Some(node)
    } else {
        parent_element(node)
    };
    if let Some(element) = element {
        show_focus_ring(&mut main_thread, element);
    }
    element.is_some()
}
