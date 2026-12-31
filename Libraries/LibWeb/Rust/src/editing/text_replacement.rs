/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The replacements of words with the user's: of a word the user finished typing, as the UI process answers it, and of a
//! misspelled word, as the user picks it from the context menu.

use core::ptr::NonNull;

use ak::Utf16String;

use crate::dom::bindings::main_thread_and_node;
use crate::dom::bindings::{OnMainThread, may_run_script_and_node};
use crate::dom::node::NodeCell;
use crate::dom::node_ref::NodeRef;
use crate::dom::strings::{units_equal, units_slice};
use crate::editing::algorithms::{is_html_element, is_text};
use crate::editing::document_editing::host_outside_user_agent_shadow_trees;
use crate::html::html_element::{AutocorrectionState, used_autocorrection_state};
use crate::html::key_input::{InputEventsTarget, active_input_events_target, ends_a_word};
use crate::html::text_control;
use crate::selection::core::get_selection;
use crate::stage::MainThread;
use crate::stage::MayRunScript;

const CONTEXT_SIZE: usize = 512;

/// A word that the user finished typing, and the text up to its end, which the UI process looks for a replacement in.
pub struct TypedWord {
    pub text: NonNull<NodeCell>,
    pub context_start: usize,
    pub sent_text: Utf16String,
    pub word_ender: u16,
}

/// The text and the offset of the caret in `target`, the node of the active InputEventsTarget of its document.
fn caret_in(main_thread: &MainThread<'_>, target: NodeRef) -> Option<(NodeRef, usize)> {
    if text_control::is_text_control(&target) {
        let core = text_control::text_control_core(&target);
        let text = text_control::text_node(&target)?;
        return (core.selection_start() == core.selection_end()).then(|| (text, core.selection_end() as usize));
    }
    let selection = get_selection(target.document()).filter(|selection| selection.is_collapsed_steps(main_thread))?;
    let (node, offset) = selection.focus_point(main_thread)?;
    is_text(node).then_some((node, offset as usize))
}

/// Whether the word at `text` may be corrected: A replacement is an autocorrection, so it stays out of password fields and
/// of whatever the page turned it off for.
fn may_be_autocorrected(main_thread: &MainThread<'_>, text: NodeRef) -> bool {
    // The text control the text is in, for text in its user-agent shadow tree, or else the element the text is in.
    let node = host_outside_user_agent_shadow_trees(text);
    let element = Some(node)
        .filter(|&node| is_html_element(node))
        .or_else(|| node.parent().filter(|&parent| is_html_element(parent)));
    element.is_some_and(|element| used_autocorrection_state(main_thread, element) == AutocorrectionState::On)
}

fn is_word_code_unit(code_unit: u16) -> bool {
    !ends_a_word(code_unit.into()) && code_unit != u16::from(b'\r')
}

/// The word that typing `typed_code_point` into `typed_into`, the node of the active InputEventsTarget of its document,
/// ended, if it did.
pub fn typed_word(cx: impl OnMainThread, typed_into: &NodeCell, typed_code_point: u32) -> Option<TypedWord> {
    let (main_thread, typed_into) = main_thread_and_node(cx, typed_into);
    if !ends_a_word(typed_code_point) {
        return None;
    }
    let (text, offset) = caret_in(&main_thread, typed_into)?;
    if !may_be_autocorrected(&main_thread, text) {
        return None;
    }

    // A space typed in an editing host can go in as a no-break space.
    let data = text.read(&main_thread).data().units();
    if offset < 2 || offset > data.len() {
        return None;
    }
    let word_ender = data.code_unit_at(offset - 1);
    let is_no_break_space = typed_code_point == 0x20 && word_ender == 0xa0;
    if u32::from(word_ender) != typed_code_point && !is_no_break_space {
        return None;
    }
    let word_end = offset - 1;
    if !is_word_code_unit(data.code_unit_at(word_end - 1)) {
        return None;
    }
    let context_start = word_end.saturating_sub(CONTEXT_SIZE);
    Some(TypedWord {
        text: NonNull::from(text.cell()),
        context_start,
        sent_text: Utf16String::from_units_concatenation([units_slice(data, context_start, word_end)]),
        word_ender,
    })
}

fn select(main_thread: &mut MayRunScript<'_>, target: InputEventsTarget, text: NodeRef, start: usize, end: usize) {
    let offset = |offset| u32::try_from(offset).expect("an offset in a text fits");
    target.set_selection_anchor(main_thread, text, offset(start), false);
    target.set_selection_focus(main_thread, text, offset(end), false);
}

/// Replaces the last `word_length` code units of the text that was sent for `word`, which is in `text`, with what `insert`
/// inserts over the selection, if the word is still there, where an earlier replacement moved it by `shift`. `insert`
/// answers whether it did. Answers where the word ended if it was replaced. Runs script.
pub fn replace_typed_word(
    cx: impl OnMainThread,
    text: &NodeCell,
    word: &TypedWord,
    word_length: usize,
    shift: i64,
    insert: impl FnOnce() -> bool,
) -> Option<usize> {
    let (mut main_thread, text) = may_run_script_and_node(cx, text);
    let main_thread = &mut main_thread;

    // The user may have typed on meanwhile, but a replacement never takes a selection or the focus from them.
    let document = text.document();
    let target = active_input_events_target(main_thread, document, None)?;
    let (_, caret) = caret_in(main_thread, target.node).filter(|&(node, _)| node == text)?;
    if !may_be_autocorrected(main_thread, text) {
        return None;
    }

    let sent_text = word.sent_text.as_units();
    let typed_word_end = word.context_start + sent_text.len();
    let word_end = usize::try_from(i64::try_from(typed_word_end).ok()? + shift).ok()?;
    let data = text.read(main_thread).data().units();
    if word_end < word_length || word_end >= caret || word_end >= data.len() {
        return None;
    }
    let word_start = word_end - word_length;
    if data.code_unit_at(word_end) != word.word_ender
        || !units_equal(
            units_slice(data, word_start, word_end),
            units_slice(sent_text, sent_text.len() - word_length, sent_text.len()),
        )
        || (word_start > 0 && is_word_code_unit(data.code_unit_at(word_start - 1)))
    {
        return None;
    }

    // The caret stays where it was in the text after the word, which is the only text the edit doesn't move.
    let caret_after_word = caret - word_end;
    select(main_thread, target, text, word_start, word_end);
    if !insert() {
        let caret = caret.min(text.read(main_thread).length());
        select(main_thread, target, text, caret, caret);
        return None;
    }

    // NB: The input events of the replacement can have moved the focus.
    if let Some(target) = active_input_events_target(main_thread, document, None)
        && let Some((node, caret)) = caret_in(main_thread, target.node)
        && node == text
    {
        let caret = (caret + caret_after_word).min(text.read(main_thread).length());
        select(main_thread, target, text, caret, caret);
    }
    Some(word_end)
}

/// Selects the word from `start` to `end` of `text`, if it is still `word`, for a replacement of it. Runs script.
pub fn select_word(cx: impl OnMainThread, text: &NodeCell, start: usize, end: usize, word: &Utf16String) -> bool {
    let (mut main_thread, text) = may_run_script_and_node(cx, text);
    let data = text.read(&main_thread).data().units();
    if end > data.len() || !units_equal(units_slice(data, start, end), word.as_units()) {
        return false;
    }
    let Some(target) = active_input_events_target(&main_thread, text.document(), Some(text)) else {
        return false;
    };
    select(&mut main_thread, target, text, start, end);
    true
}
