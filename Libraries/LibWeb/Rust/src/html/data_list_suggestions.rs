/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The suggestions that an input element shows from its suggestions source element in a drop-down box below it,
//! https://html.spec.whatwg.org/multipage/input.html#the-list-attribute

use core::cell::Cell;
use core::cell::RefCell;
use core::ops::Range;

use super::input_extras::{ensure_input_extras, input_extras};
use super::input_interaction::{commit_pending_changes, set_has_uncommitted_changes};
use super::input_shadow_tree::suggestions_source_element;
use super::input_state::{
    self, INPUT_FACT_SUPPORTS_A_PICKER, facts, is_focusable, is_mutable, is_open, sanitize_value, set_is_open,
    supports_data_list_suggestions, type_state,
};
use super::key_input::{InputType, TargetRange};
use super::option;
use super::presentational_hints::has_attribute;
use super::text_control::{
    SELECTION_DIRECTION_NONE, SelectionSource, TEXT_CONTROL_VALUE_WAS_LAST_CHANGED_BY_USER_EDIT, relevant_value,
    set_the_selection_range, set_user_validity, text_control_core,
};
use crate::dom::dispatch::{PlatformInputEvent, create_beforeinput_event, fire_input_event, fire_user_input_event};
use crate::dom::element::as_element;
use crate::dom::element_core::INPUT_TYPE_STATE_EMAIL;
use crate::dom::entry_node::EntryNode;
use crate::dom::hooks::{self, InputStep, SelectPickerItem, SelectPickerItemKind, TextControlStep};
use crate::dom::node_ref::NodeRef;
use crate::editing::history::forget_steps_for;
use crate::html::focus::focused_area;
use crate::stage::MainThread;

unsafe extern "C" {
    /// The case folding of the string whose raw word is `string`, whose reference passes to C++, as a raw word whose
    /// reference passes to the caller.
    fn web_html_to_casefold(string: usize) -> usize;
}

fn to_casefold(string: &ak::Utf16String) -> ak::Utf16String {
    // SAFETY: Each side hands over a reference to its string.
    unsafe { ak::Utf16String::from_raw_owned(web_html_to_casefold(string.clone().into_raw())) }
}

struct Suggestion {
    /// Tells the suggestion apart from all others that the element showed before.
    id: u32,
    value: ak::Utf16String,
    /// The label, or the empty string where it is the value.
    label: ak::Utf16String,
}

/// The suggestions in the drop-down box of an input element.
#[derive(Default)]
pub(crate) struct ShownSuggestions {
    suggestions: RefCell<Vec<Suggestion>>,
    highlighted_index: Cell<Option<usize>>,
    last_id: Cell<u32>,
}

impl ShownSuggestions {
    fn clear(&self) {
        self.suggestions.take();
        self.highlighted_index.set(None);
    }
}

fn accepts_multiple_email_addresses(main_thread: &MainThread<'_>, input: NodeRef) -> bool {
    type_state(input) == INPUT_TYPE_STATE_EMAIL
        && has_attribute(as_element(main_thread, input), ak::fly_string_raw!("multiple"))
}

fn sanitized_length(main_thread: &mut MainThread<'_>, input: NodeRef, prefix: &[u16]) -> usize {
    sanitize_value(main_thread, input, ak::Utf16String::from_utf16(prefix)).length_in_code_units()
}

/// Where `value`, the value of `input`, has the email address that the caret is in, if `input` accepts multiple ones.
fn email_address_at_caret(
    main_thread: &mut MainThread<'_>,
    input: NodeRef,
    value: &ak::Utf16String,
) -> Option<Range<usize>> {
    if !accepts_multiple_email_addresses(main_thread, input) {
        return None;
    }

    const COMMA: u16 = b',' as u16;
    let value = value.to_utf16();
    let editor_text = relevant_value(main_thread, input);
    let editor_text = editor_text.to_utf16();
    let caret = editor_text
        .len()
        .min(text_control_core(&input).selection_end.get() as usize);
    let mut start = editor_text[..caret]
        .iter()
        .rposition(|&unit| unit == COMMA)
        .map_or(0, |comma| comma + 1);
    // NB: The text that the user edits keeps the whitespace that the value sanitization algorithm strips.
    if start != 0 && editor_text.len() != value.len() {
        start = sanitized_length(main_thread, input, &editor_text[..start]);
    }
    let end = value[start..]
        .iter()
        .position(|&unit| unit == COMMA)
        .map_or(value.len(), |comma| start + comma);
    Some(start..end)
}

/// The suggestions for what the user typed into `input`, the ones whose value starts with it first.
fn matching_suggestions(main_thread: &mut MainThread<'_>, input: NodeRef) -> Vec<(ak::Utf16String, ak::Utf16String)> {
    if !input.is_connected()
        || !hooks::is_fully_active(main_thread, input.document())
        || focused_area(input.document()) != Some(input)
        || !is_mutable(main_thread, input, facts(type_state(input)))
        || !is_focusable(main_thread, input)
    {
        return Vec::new();
    }

    let mut query = input_state::value(main_thread, input);
    if let Some(address) = email_address_at_caret(main_thread, input, &query) {
        query = ak::Utf16String::from_utf16(&query.to_utf16()[address]);
    }
    let query = to_casefold(&query);
    let query = query.to_utf16();
    let offset_of_query = |string: &ak::Utf16String| {
        if query.is_empty() {
            return Some(0);
        }
        to_casefold(string)
            .to_utf16()
            .windows(query.len())
            .position(|window| *window == *query)
    };

    let mut suggestions = Vec::new();
    let mut other_matches = Vec::new();
    let Some(list) = suggestions_source_element(main_thread, input) else {
        return suggestions;
    };
    let mut current = list.next_in_subtree(list);
    while let Some(node) = current {
        current = node.next_in_subtree(list);
        if !option::is_option(node) || option::is_disabled(main_thread, node) {
            continue;
        }
        let value = option::value(main_thread, node);
        if value.is_empty() {
            continue;
        }
        let mut label = option::display_label(main_thread, node);
        if label == value {
            label = ak::Utf16String::default();
        }
        match offset_of_query(&value) {
            Some(0) => suggestions.push((value, label)),
            Some(_) => other_matches.push((value, label)),
            None if offset_of_query(&label).is_some() => other_matches.push((value, label)),
            None => {}
        }
    }
    suggestions.append(&mut other_matches);
    suggestions
}

/// Has the page show `suggestions` below `input`, and answers whether it took the request.
fn request_drop_down_box(
    main_thread: &mut MainThread<'_>,
    input: NodeRef,
    suggestions: &[Suggestion],
    highlighted_index: Option<usize>,
) -> bool {
    let items: Vec<_> = suggestions
        .iter()
        .enumerate()
        .map(|(index, suggestion)| SelectPickerItem {
            kind: SelectPickerItemKind::DataListSuggestion,
            selected: highlighted_index == Some(index),
            disabled: false,
            id: suggestion.id,
            label: suggestion.label.clone().into_raw(),
            value: suggestion.value.clone().into_raw(),
        })
        .collect();
    hooks::request_select_dropdown(main_thread, input, &items)
}

/// Shows the suggestions that match the value of `input`, or closes its drop-down box if there are none. Answers
/// whether it shows any.
pub(crate) fn show_data_list_suggestions(main_thread: &mut MainThread<'_>, input: NodeRef) -> bool {
    if !supports_data_list_suggestions(main_thread, input) {
        return false;
    }

    let matches = matching_suggestions(main_thread, input);
    if matches.is_empty() {
        close_data_list_suggestions(main_thread, input);
        return false;
    }

    let shown = &ensure_input_extras(main_thread, input).shown_suggestions;
    let suggestions: Vec<_> = matches
        .into_iter()
        .map(|(value, label)| {
            shown.last_id.set(shown.last_id.get().wrapping_add(1));
            Suggestion {
                id: shown.last_id.get(),
                value,
                label,
            }
        })
        .collect();
    if !request_drop_down_box(main_thread, input, &suggestions, None) {
        return false;
    }
    shown.suggestions.replace(suggestions);
    shown.highlighted_index.set(None);
    set_is_open(input, true);
    true
}

/// Closes the drop-down box of `input`, and answers whether it was open.
pub(crate) fn close_data_list_suggestions(main_thread: &mut MainThread<'_>, input: NodeRef) -> bool {
    if !is_open(input) || facts(type_state(input)) & INPUT_FACT_SUPPORTS_A_PICKER != 0 {
        return false;
    }
    hooks::input_step(main_thread, input, InputStep::CloseDataListSuggestions, false);
    did_close(input);
    true
}

fn did_close(input: NodeRef) {
    set_is_open(input, false);
    if let Some(extras) = input_extras(input) {
        extras.shown_suggestions.clear();
    }
}

/// Highlights the next suggestion of `input`, or the previous one if `down` is false, and answers whether it did.
pub(crate) fn move_highlight(main_thread: &mut MainThread<'_>, input: NodeRef, down: bool) -> bool {
    if !is_open(input) {
        return down && show_data_list_suggestions(main_thread, input);
    }
    if !supports_data_list_suggestions(main_thread, input) {
        return false;
    }

    let Some(shown) = input_extras(input).map(|extras| &extras.shown_suggestions) else {
        return false;
    };
    let suggestions = shown.suggestions.borrow();
    let Some(last) = suggestions.len().checked_sub(1) else {
        return false;
    };
    let index = match shown.highlighted_index.get() {
        Some(index) if down => last.min(index + 1),
        Some(index) => index.saturating_sub(1),
        None if down => 0,
        None => last,
    };
    if !request_drop_down_box(main_thread, input, &suggestions, Some(index)) {
        return false;
    }
    shown.highlighted_index.set(Some(index));
    true
}

/// Chooses the highlighted suggestion of `input`, and answers whether that used up the key press that asked for it.
pub(crate) fn accept_highlighted_suggestion(main_thread: &mut MainThread<'_>, input: NodeRef) -> bool {
    if !is_open(input) || !supports_data_list_suggestions(main_thread, input) {
        return false;
    }
    if is_input_method_composing(main_thread, input) {
        return true;
    }

    let choice = input_extras(input).and_then(|extras| {
        let shown = &extras.shown_suggestions;
        let suggestions = shown.suggestions.borrow();
        Some(suggestions.get(shown.highlighted_index.get()?)?.value.clone())
    });
    close_data_list_suggestions(main_thread, input);
    let Some(choice) = choice else {
        return false;
    };
    did_choose(main_thread, input, &choice);
    true
}

fn is_input_method_composing(main_thread: &mut MainThread<'_>, input: NodeRef) -> bool {
    hooks::input_step(main_thread, input, InputStep::IsInputMethodComposing, false)
}

fn is_available(main_thread: &mut MainThread<'_>, input: NodeRef, choice: &ak::Utf16String) -> bool {
    supports_data_list_suggestions(main_thread, input)
        && !is_input_method_composing(main_thread, input)
        && matching_suggestions(main_thread, input)
            .iter()
            .any(|(value, _)| value == choice)
}

/// Replaces the value of `input` with `choice`, a suggestion that the user chose, or only the email address that the
/// caret is in if `input` accepts multiple ones.
fn did_choose(main_thread: &mut MainThread<'_>, input: NodeRef, choice: &ak::Utf16String) {
    if !is_available(main_thread, input, choice) {
        return;
    }

    let previous_value = input_state::value(main_thread, input);
    let previous_type = type_state(input);
    let previous_caret = text_control_core(&input).selection_end.get();
    let address = email_address_at_caret(main_thread, input, &previous_value);
    let (replacement, caret) = match &address {
        Some(address) => {
            let value = previous_value.to_utf16();
            let mut replacement = value[..address.start].to_vec();
            replacement.extend_from_slice(&choice.to_utf16());
            let caret = sanitized_length(main_thread, input, &replacement);
            replacement.extend_from_slice(&value[address.end..]);
            (ak::Utf16String::from_utf16(&replacement), caret)
        }
        None => (choice.clone(), choice.length_in_code_units()),
    };

    let mut beforeinput_event = PlatformInputEvent {
        input_type: InputType::InsertReplacementText,
        data: choice.raw_identity(),
        has_data: true,
        target_range: TargetRange::none(),
        input_type_name: 0,
    };
    // NB: The event stays on the stack while listeners run, which keeps it alive.
    let event = create_beforeinput_event(main_thread, input, &mut beforeinput_event);
    if !fire_user_input_event(main_thread, event, input).not_canceled {
        return;
    }
    if type_state(input) != previous_type
        || input_state::value(main_thread, input) != previous_value
        || !is_available(main_thread, input, choice)
        || accepts_multiple_email_addresses(main_thread, input) != address.is_some()
        || (address.is_some() && text_control_core(&input).selection_end.get() != previous_caret)
    {
        return;
    }

    input_state::set_value(main_thread, input, replacement)
        .ok()
        .expect("the value of a text field can be set");
    let value_changed = input_state::value(main_thread, input) != previous_value;
    if value_changed {
        forget_steps_for(main_thread, input);
    }
    let caret = Some(u32::try_from(caret).unwrap_or(u32::MAX));
    set_the_selection_range(
        main_thread,
        input,
        caret,
        caret,
        SELECTION_DIRECTION_NONE,
        SelectionSource::Ui,
    );
    text_control_core(&input).set(TEXT_CONTROL_VALUE_WAS_LAST_CHANGED_BY_USER_EDIT, true);
    set_has_uncommitted_changes(input, true);
    set_user_validity(main_thread, input, true);
    hooks::text_control_will_fire_user_edit_input_event(main_thread, input, value_changed);
    fire_input_event(main_thread, input, beforeinput_event.input_type_name, Some(choice));
    hooks::text_control_step(
        main_thread,
        input,
        TextControlStep::RevealCursorAfterEdit,
        false,
        SelectionSource::Ui,
    );
    commit_pending_changes(main_thread, input);
}

/// See [`show_data_list_suggestions`], for C++.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_input_show_data_list_suggestions(input: EntryNode<'_>) {
    let (mut main_thread, input) = input.enter();
    show_data_list_suggestions(&mut main_thread, input);
}

/// See [`close_data_list_suggestions`], for C++.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_input_close_data_list_suggestions(input: EntryNode<'_>) {
    let (mut main_thread, input) = input.enter();
    close_data_list_suggestions(&mut main_thread, input);
}

/// Runs the steps for the user closing the drop-down box of `input`, having chosen the suggestion `chosen_id` if
/// `has_choice` is true.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_input_data_list_suggestions_closed(input: EntryNode<'_>, has_choice: bool, chosen_id: u32) {
    let (mut main_thread, input) = input.enter();
    let choice = input_extras(input).and_then(|extras| {
        let suggestions = extras.shown_suggestions.suggestions.borrow();
        let chosen = suggestions
            .iter()
            .find(|suggestion| has_choice && suggestion.id == chosen_id)?;
        Some(chosen.value.clone())
    });
    did_close(input);
    if let Some(choice) = choice {
        did_choose(&mut main_thread, input, &choice);
    }
}
