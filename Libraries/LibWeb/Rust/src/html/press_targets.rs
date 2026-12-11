/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the default actions of a press of a pointer button, and of the click it makes, ask of the node it lands on.

use std::collections::HashSet;

use crate::dom::editability::is_editable_or_editing_host;
use crate::dom::element_core::INPUT_TYPE_STATE_FILE_UPLOAD;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::{NodeRef, RawNullableNodeRef};
use crate::dom::queries::flat_tree_parent;
use crate::html::drag_and_drop::first_draggable_inclusive_ancestor;
use crate::html::form_controls::is_actually_disabled;
use crate::html::hyperlink::creates_a_hyperlink;
use crate::html::input_state;
use crate::html::input_state::{INPUT_FACT_HAS_SELECTABLE_TEXT, INPUT_FACT_USES_BUTTON_LAYOUT};
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

/// The parent of `node`, or the host of `node` where it is a shadow root.
fn parent_or_shadow_host(node: NodeRef) -> Option<NodeRef> {
    node.parent()
        .or_else(|| node.is_shadow_root().then(|| node.host()).flatten())
}

/// `node` and its shadow-including ancestors.
fn shadow_including_inclusive_ancestors(node: NodeRef) -> impl Iterator<Item = NodeRef> {
    core::iter::successors(Some(node), |node| parent_or_shadow_host(*node))
}

/// Whether `node` is an input element whose type attribute state has `fact`, one of the INPUT_FACT_* bits.
fn is_input_with(node: NodeRef, fact: u32) -> bool {
    node.class_id() == NodeClassId::HTMLInputElement && input_state::facts(input_state::type_state(node)) & fact != 0
}

/// Whether `node` is an input or a textarea element, a text control whose text the user can edit and select.
fn is_text_control_element(node: NodeRef) -> bool {
    matches!(
        node.class_id(),
        NodeClassId::HTMLInputElement | NodeClassId::HTMLTextAreaElement
    )
}

/// Whether `node` is a form control that is disabled, as Element::is_disabled_form_control() tells it.
fn is_disabled_form_control(main_thread: &MainThread<'_>, node: NodeRef) -> bool {
    node.is_element()
        && !matches!(
            node.class_id(),
            NodeClassId::HTMLOptGroupElement | NodeClassId::HTMLOptionElement | NodeClassId::HTMLFieldSetElement
        )
        && is_actually_disabled(main_thread, node)
}

/// Whether `node` is inside an element that is laid out as a button, which a press activates rather than selects.
fn is_inside_button(node: NodeRef) -> bool {
    shadow_including_inclusive_ancestors(node).any(|node| {
        node.class_id() == NodeClassId::HTMLButtonElement || is_input_with(node, INPUT_FACT_USES_BUTTON_LAYOUT)
    })
}

/// Whether `node` is inside a draggable element that is not editable, where a press starts a drag rather than a
/// selection.
fn is_inside_non_editable_draggable_element(main_thread: &MainThread<'_>, node: NodeRef) -> bool {
    if is_editable_or_editing_host(main_thread, node)
        || node.class_id() == NodeClassId::HTMLTextAreaElement
        || is_input_with(node, INPUT_FACT_HAS_SELECTABLE_TEXT)
    {
        return false;
    }
    first_draggable_inclusive_ancestor(main_thread, node)
        .is_some_and(|draggable_element| !is_editable_or_editing_host(main_thread, draggable_element))
}

/// Whether the text at `node` has words that a dictionary lookup can select: whether `node` is outside buttons and file
/// upload controls, which have only labels.
fn has_words_to_look_up(node: NodeRef) -> bool {
    !shadow_including_inclusive_ancestors(node).any(|node| {
        node.class_id() == NodeClassId::HTMLInputElement
            && input_state::type_state(node) == INPUT_TYPE_STATE_FILE_UPLOAD
    }) && !is_inside_button(node)
}

/// Whether a press of the middle button on `node` may start a middle button scroll: whether `node` is outside editable
/// content, text controls and links, which the middle button pastes into or opens.
fn middle_press_may_scroll(main_thread: &MainThread<'_>, node: NodeRef) -> bool {
    !shadow_including_inclusive_ancestors(node).any(|node| {
        is_editable_or_editing_host(main_thread, node)
            || is_text_control_element(node)
            || (node.is_element() && creates_a_hyperlink(main_thread, node))
    })
}

/// Whether a click of the middle button on `node` pastes the primary selection into it.
fn is_middle_click_paste_target(main_thread: &MainThread<'_>, node: NodeRef) -> bool {
    // NB: A disabled input or textarea takes no paste, not even into the editable text inside it.
    if shadow_including_inclusive_ancestors(node)
        .find(|node| is_text_control_element(*node))
        .is_some_and(|text_control| is_disabled_form_control(main_thread, text_control))
    {
        return false;
    }

    if is_editable_or_editing_host(main_thread, node) {
        return true;
    }

    shadow_including_inclusive_ancestors(node).any(|node| {
        node.class_id() == NodeClassId::HTMLTextAreaElement || is_input_with(node, INPUT_FACT_HAS_SELECTABLE_TEXT)
    })
}

/// The link that a click on `click_target` activates, if any.
fn link_reached_by_click(main_thread: &MainThread<'_>, click_target: NodeRef) -> Option<NodeRef> {
    // A click goes no further than the first disabled form control on its path, so it activates a link inside that
    // control, but not a link the control is in. The walk follows the flat tree, as the click's path and the link lookup
    // do.
    // NB: The enclosing link follows the flat tree too, so a link covers the content of a shadow tree inside it, and a
    //     slot's enclosing link covers the content assigned to that slot.
    for ancestor in core::iter::successors(Some(click_target), |node| flat_tree_parent(*node)) {
        if !ancestor.is_element() {
            continue;
        }
        if creates_a_hyperlink(main_thread, ancestor) {
            return Some(ancestor);
        }
        if is_disabled_form_control(main_thread, ancestor) {
            return None;
        }
    }
    None
}

/// A question that the default actions of a press or a click ask of the node they land on, see press_target_query().
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[expect(dead_code, reason = "C++ constructs the variants")]
pub enum PressTargetQuery {
    /// Whether the node is inside an element that is laid out as a button.
    IsInsideButton,
    /// Whether the node is inside a draggable element that is not editable.
    IsInsideNonEditableDraggableElement,
    /// Whether the text at the node has words that a dictionary lookup can select.
    HasWordsToLookUp,
    /// Whether a press of the middle button on the node may start a middle button scroll.
    MiddlePressMayScroll,
    /// Whether a click of the middle button on the node pastes the primary selection into it.
    IsMiddleClickPasteTarget,
}

/// The answer to `query` for `node`.
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_press_target_query(node: &NodeCell, query: PressTargetQuery) -> bool {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let node = unsafe { NodeRef::from_cell(node, &main_thread) };
    match query {
        PressTargetQuery::IsInsideButton => is_inside_button(node),
        PressTargetQuery::IsInsideNonEditableDraggableElement => {
            is_inside_non_editable_draggable_element(&main_thread, node)
        }
        PressTargetQuery::HasWordsToLookUp => has_words_to_look_up(node),
        PressTargetQuery::MiddlePressMayScroll => middle_press_may_scroll(&main_thread, node),
        PressTargetQuery::IsMiddleClickPasteTarget => is_middle_click_paste_target(&main_thread, node),
    }
}

/// The link that a click on `click_target` activates, or null.
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_link_reached_by_click(click_target: &NodeCell) -> *const NodeCell {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let click_target = unsafe { NodeRef::from_cell(click_target, &main_thread) };
    link_reached_by_click(&main_thread, click_target).map_or(core::ptr::null(), |link| core::ptr::from_ref(link.cell()))
}

/// The target of the click that a press on `mouse_down_target` and a release on `mouse_up_target` make, where the
/// pointer was captured by `pointer_capture_target` as the pointerup event fired, if it was.
fn target_for_click_event(
    mouse_down_target: Option<NodeRef>,
    mouse_up_target: NodeRef,
    pointer_capture_target: Option<NodeRef>,
) -> Option<NodeRef> {
    // INTEROP: Blink and Gecko fire no click once the mousedown target has been removed, not even at the pointer
    //          capture target.
    let mouse_down_target = mouse_down_target.filter(|target| target.is_connected())?;

    // https://w3c.github.io/pointerevents/#the-click-auxclick-and-contextmenu-events
    // The target of click and auxclick events is the pointer capture target override of the pointerup event, if the
    // pointer was captured as it fired, even though lostpointercapture has fired by now.
    if pointer_capture_target.is_some() {
        return pointer_capture_target;
    }

    if mouse_down_target.document() != mouse_up_target.document() {
        return None;
    }

    if mouse_down_target == mouse_up_target {
        return Some(mouse_down_target);
    }

    // https://www.w3.org/TR/pointerevents3/#event-dispatch
    // INTEROP: Blink, WebKit, and Gecko find the nearest common inclusive ancestor in the flat tree.
    let ancestors: HashSet<NodeRef> =
        core::iter::successors(Some(mouse_down_target), |node| flat_tree_parent(*node)).collect();
    core::iter::successors(Some(mouse_up_target), |node| flat_tree_parent(*node))
        .find(|ancestor| ancestors.contains(ancestor))
}

/// See [`target_for_click_event`], for C++, which answers null for none.
///
/// # Safety
///
/// The nodes must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_target_for_click_event(
    mouse_down_target: Option<&NodeCell>,
    mouse_up_target: &NodeCell,
    pointer_capture_target: Option<&NodeCell>,
) -> RawNullableNodeRef {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The nodes are live.
    let node = |cell: &NodeCell| unsafe { NodeRef::from_cell(cell, &main_thread) };
    target_for_click_event(
        mouse_down_target.map(node),
        node(mouse_up_target),
        pointer_capture_target.map(node),
    )
    .into()
}

/// The URL-like token around `offset` in the data of the Text node `text`, which a context menu press selects as a
/// whole, as the offsets of its start and end, or none.
fn context_menu_url_token(main_thread: &MainThread<'_>, text: NodeRef, offset: usize) -> Option<(usize, usize)> {
    let text = text.read(main_thread);
    if text.core().is_password_input_text() {
        return None;
    }

    let data = text.data().units();
    let length = data.len();
    let hit_index = offset.min(length);

    let is_url_code_unit = |code_unit: u16| {
        code_unit <= 0x7f
            && !matches!(code_unit as u8, b'\t' | b'\n' | 0x0b | 0x0c | b'\r' | b' ')
            && !matches!(code_unit as u8, b'"' | b'\'' | b'`' | b'<' | b'>')
    };
    let is_url_leading_punctuation =
        |code_unit: u16| matches!(code_unit, 0x22 | 0x27 | 0x60 | 0x28 | 0x5b | 0x7b | 0x3c);
    let is_url_trailing_punctuation = |code_unit: u16| {
        code_unit <= 0x7f
            && matches!(
                code_unit as u8,
                b'"' | b'\'' | b'`' | b'.' | b',' | b';' | b':' | b'!' | b'?' | b')' | b']' | b'}' | b'>'
            )
    };

    let mut token_start = hit_index;
    while token_start > 0 && is_url_code_unit(data.code_unit_at(token_start - 1)) {
        token_start -= 1;
    }
    let mut token_end = hit_index;
    while token_end < length && is_url_code_unit(data.code_unit_at(token_end)) {
        token_end += 1;
    }

    while token_start < token_end && is_url_leading_punctuation(data.code_unit_at(token_start)) {
        token_start += 1;
    }
    while token_end > token_start && is_url_trailing_punctuation(data.code_unit_at(token_end - 1)) {
        token_end -= 1;
    }

    if token_start == token_end {
        return None;
    }

    (token_start..token_end)
        .any(|index| matches!(data.code_unit_at(index), 0x2e | 0x3a | 0x2f | 0x40))
        .then_some((token_start, token_end))
}

/// Whether a context menu press selects the text under it, which only one on macOS does.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_context_menu_press_selects_text() -> bool {
    cfg!(target_os = "macos")
}

/// See context_menu_url_token(). Answers false where there is no token.
///
/// # Safety
///
/// The node must be a live Text node, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_context_menu_url_token(
    text: &NodeCell,
    offset: usize,
    start: &mut usize,
    end: &mut usize,
) -> bool {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let text = unsafe { NodeRef::from_cell(text, &main_thread) };
    let Some((token_start, token_end)) = context_menu_url_token(&main_thread, text, offset) else {
        return false;
    };
    *start = token_start;
    *end = token_end;
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dom::node_core::NodeType;
    use crate::dom::test_tree::character_data;

    fn token(data: &str, offset: usize) -> Option<(usize, usize)> {
        let main_thread = MainThread::for_test();
        let text = character_data(&main_thread, NodeType::TEXT_NODE, data);
        context_menu_url_token(&main_thread, NodeRef::from(text), offset)
    }

    #[test]
    fn context_menu_url_token_trims_punctuation_around_the_url() {
        assert_eq!(token("see (https://example.com/a).", 10), Some((5, 26)));
        assert_eq!(token("mail me@example.org, now", 5), Some((5, 19)));
        assert_eq!(token("\"example.com\"", 5), Some((1, 12)));
    }

    #[test]
    fn context_menu_url_token_needs_url_punctuation() {
        assert_eq!(token("just words here", 6), None);
        assert_eq!(token("a  b", 2), None);
        assert_eq!(token("caf\u{e9}.example", 1), None);
    }
}
