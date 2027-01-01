/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The edits that the user makes to the value of a text control, an input or textarea element: inserting text and
//! deleting it, as typing, pasting, cutting and the input method do, and as execCommand() does in a focused text
//! control. Each edit is recorded on the editing history of the document, see editing/history.rs, so the user can undo
//! it.
//!
//! The moves of the selection end of a text control that the user makes with the keyboard and the mouse live here too.

use crate::css::css_pixels::CssPixels;
use crate::css::state_invalidation::invalidate_after_validity_change;
use crate::dom::bindings::{OnMainThread, OnMainThreadByContract, main_thread_and_node};
use crate::dom::character_data::word_segmenter;
use crate::dom::cssom_view::{self, LayoutMetric, ScrollBox, host_of};
use crate::dom::dispatch;
use crate::dom::document::{UpdateLayoutReason, update_layout_if_needed_for_node};
use crate::dom::element_factory::create_element_in_html_namespace;
use crate::dom::hooks;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_core::DOCUMENT_EDITING_INSIDE_SCRIPT_EDIT_ON_ITS_OWN;
use crate::dom::node_object_hooks::with_temporary_execution_context;
use crate::dom::node_ref::NodeRef;
use crate::dom::queries::descendant_text_content;
use crate::dom::strings::units_equal;
use crate::dom::strings::units_slice;
use crate::editing::command_table::EditingCommand;
use crate::editing::deletion::backspace_start;
use crate::editing::document_editing::{
    EDITING_SERVICE_SPELL_CHECKING, EDITING_SERVICE_WRITING_SUGGESTIONS, did_make_user_edit, did_user_edit,
};
use crate::editing::exec_command::is_mutable;
use crate::editing::history;
use crate::editing::history::UndoStepCategory;
use crate::html::autocomplete::credential_type_is_webauthn;
use crate::html::data_list_suggestions::show_data_list_suggestions;
use crate::html::focus::focused_area;
use crate::html::html_text_area_element;
use crate::html::input::has_newline;
use crate::html::input_shadow_tree;
use crate::html::key_input::{InputEventsTarget, InputEventsTargetMovement};
use crate::html::parser::{ParserScriptingMode, parse_html_fragment};
use crate::html::text_control::INPUT_HAS_UNCOMMITTED_CHANGES;
use crate::html::text_control::SELECTION_DIRECTION_BACKWARD;
use crate::html::text_control::SELECTION_DIRECTION_FORWARD;
use crate::html::text_control::SELECTION_DIRECTION_NONE;
use crate::html::text_control::SelectionSource;
use crate::html::text_control::TEXT_AFFINITY_DOWNSTREAM;
use crate::html::text_control::TEXT_CONTROL_CURSOR_REVEAL_IN_NEXT_RENDERING_UPDATE;
use crate::html::text_control::TEXT_CONTROL_DIRTY_VALUE;
use crate::html::text_control::TEXT_CONTROL_HAS_LINE_MOVE_INLINE_COORDINATE;
use crate::html::text_control::TEXT_CONTROL_USER_INTERACTED_SINCE_FOCUS;
use crate::html::text_control::is_text_control;
use crate::html::text_control::relevant_value;
use crate::html::text_control::reveal_cursor_after_edit;
use crate::html::text_control::selection_was_changed;
use crate::html::text_control::set_value_was_last_changed_by_user_edit;
use crate::html::text_control::text_control_core;
use crate::html::text_control::text_node;
use crate::html::window_hooks::window_inner_height;
use crate::page;
use crate::painting::ffi::{TextCaretMovement, text_caret_move};
use crate::selection::caret_navigation::SelectionAlteration;
use crate::selection::caret_navigation::SelectionGranularity;
use crate::selection::caret_navigation::grapheme_boundary;
use crate::selection::caret_navigation::move_caret_for_editing;
use crate::selection::caret_navigation::should_continue_beyond_word;
use crate::selection::caret_navigation::{SelectionDirection, text_location_after_character_step};
use crate::stage::MainThread;
use crate::stage::MayRunScript;
use libwebcommon_rust::infra::strings::normalize_newlines;

/// The text node that shows the value of `control`, which an input element that makes it only when it is needed makes
/// here.
fn ensure_text_node(main_thread: &mut MayRunScript<'_>, control: NodeRef) -> Option<NodeRef> {
    if control.class_id() == NodeClassId::HTMLInputElement {
        return input_shadow_tree::ensure_text_node(main_thread, control);
    }
    text_node(&control)
}

/// Says to the page that the user typed in `control`, unless it did already since the control got the focus, as far
/// as conditional mediation of Web Authentication goes.
/// https://w3c.github.io/webauthn/#GetAssn-ConditionalMediation-Interact-FormControl
fn user_typed_in_web_authentication_field(main_thread: &mut MainThread<'_>, control: NodeRef) {
    // NB: Input also says so, once, for a control that has the focus without the user giving it, such as with
    //     autofocus.
    if text_control_core(&control).has(TEXT_CONTROL_USER_INTERACTED_SINCE_FOCUS) {
        return;
    }
    user_interacted_with_web_authentication_field(main_thread, control);
}

/// https://w3c.github.io/webauthn/#GetAssn-ConditionalMediation-Interact-FormControl
/// Says to the page that the user interacted with `control`, an input or textarea element, where it has the "webauthn"
/// token. NB: The browser process holds the request with conditional mediation, if the document has one, and offers
/// the credentials for it when the user interacts with a form control that has the "webauthn" token.
pub(crate) fn user_interacted_with_web_authentication_field(main_thread: &mut MainThread<'_>, control: NodeRef) {
    text_control_core(&control).set(TEXT_CONTROL_USER_INTERACTED_SINCE_FOCUS, true);
    if !credential_type_is_webauthn(main_thread, control) {
        return;
    }
    hooks::did_focus_web_authentication_field(main_thread, control.document());
}

/// Notes that `control` got the focus, and whether the user gave it with the pointer or the keyboard.
pub(crate) fn web_authentication_field_received_focus(
    main_thread: &mut MainThread<'_>,
    control: NodeRef,
    given_by_user: bool,
) {
    text_control_core(&control).set(TEXT_CONTROL_USER_INTERACTED_SINCE_FOCUS, false);
    // NB: A page can focus a control without the user, such as with autofocus.
    if given_by_user {
        user_interacted_with_web_authentication_field(main_thread, control);
    }
}

/// Notes that a request with conditional mediation started in `document`.
pub fn conditional_web_authentication_request_started(cx: impl OnMainThread, document: &NodeCell) {
    let (mut main_thread, document) = main_thread_and_node(cx, document);
    // NB: A page can start its request when the user is already in the control, such as from the focus event. The
    //     browser process heard of the focus before it had a request to offer credentials for, so it hears again.
    if let Some(control) = focused_area(document).filter(is_text_control)
        && text_control_core(&control).has(TEXT_CONTROL_USER_INTERACTED_SINCE_FOCUS)
    {
        user_interacted_with_web_authentication_field(&mut main_thread, control);
    }
}

/// The text to insert into `control` for `data`, where its line breaks can't stay as they are.
fn text_with_normalized_line_breaks(control: NodeRef, data: ak::Utf16StringUnits<'_>) -> Option<ak::Utf16String> {
    if !has_newline(data) {
        return None;
    }
    let text: Vec<u16> = (0..data.len()).map(|i| data.code_unit_at(i)).collect();
    let mut units = normalize_newlines(&text).to_utf16().into_owned();
    // INTEROP: The line breaks within text inserted into an input become spaces, and those at its end are dropped.
    if control.class_id() == NodeClassId::HTMLInputElement {
        while units.last() == Some(&u16::from(b'\n')) {
            units.pop();
        }
        for unit in &mut units {
            if *unit == u16::from(b'\n') {
                *unit = u16::from(b' ');
            }
        }
    }
    Some(ak::Utf16String::from_utf16(&units))
}

/// Inserts `data` in place of the selection of `control`, as the user does, with the input type `input_type`.
pub(crate) fn handle_insert(
    main_thread: &mut MayRunScript<'_>,
    control: NodeRef,
    input_type: &ak::Utf16FlyString,
    data: &ak::Utf16String,
) {
    handle_insert_of_units(main_thread, control, input_type, data.as_units(), Some(data));
}

/// Inserts the code units `data` in place of the selection of `control`, as the user does, with the input type
/// `input_type`. `data_string` is the string with those code units, where the caller has one.
// OPTIMIZATION: Only the part of `data` that fits the maximum length is copied, and nothing where it all fits in a
//               string the caller has.
pub(crate) fn handle_insert_of_units(
    main_thread: &mut MayRunScript<'_>,
    control: NodeRef,
    input_type: &ak::Utf16FlyString,
    data: ak::Utf16StringUnits<'_>,
    data_string: Option<&ak::Utf16String>,
) {
    let Some(text_node) = ensure_text_node(main_thread, control) else {
        return;
    };
    if !is_mutable(main_thread, control) {
        return;
    }
    let normalized = text_with_normalized_line_breaks(control, data);
    let (data, data_string) = match &normalized {
        Some(normalized) => (normalized.as_units(), Some(normalized)),
        None => (data, data_string),
    };

    // NB: A script can insert text on its own, such as with execCommand(), and that is not the user typing.
    if !control
        .document()
        .document_core()
        .has_editing_flag(DOCUMENT_EDITING_INSIDE_SCRIPT_EDIT_ON_ITS_OWN)
    {
        user_typed_in_web_authentication_field(main_thread, control);
    }

    let core = text_control_core(&control);
    let selection_start = core.selection_start();
    let selection_end = core.selection_end();
    if normalized.is_some() && data.is_empty() && selection_start == selection_end {
        return;
    }
    let mut insertion_length = data.len();
    if let Some(max_length) = text_node.text_max_length() {
        let length = text_node.read(main_thread).data().units().len();
        let selected = (selection_end - selection_start) as usize;
        let remaining = (max_length as usize).saturating_sub(length.saturating_sub(selected));
        if remaining < insertion_length {
            insertion_length = remaining;
            if remaining > 0
                && (0xd800..0xdc00).contains(&data.code_unit_at(remaining - 1))
                && (0xdc00..0xe000).contains(&data.code_unit_at(remaining))
            {
                insertion_length -= 1;
            }
            if insertion_length == 0 {
                return;
            }
        }
    }
    let data_for_insertion = match data_string {
        Some(data_string) if insertion_length == data.len() => data_string.clone(),
        _ => ak::Utf16String::from_units_concatenation([units_slice(data, 0, insertion_length)]),
    };

    // Record the edit on the document's editing history so the user can undo it. Pastes never
    // coalesce with typing, like in the editing host path.
    let is_input_type = |name: usize| input_type.raw_identity() == name;
    let category = if is_input_type(ak::fly_string_raw!("insertFromPaste"))
        || is_input_type(ak::fly_string_raw!("insertReplacementText"))
    {
        UndoStepCategory::Other
    } else {
        UndoStepCategory::Insertion
    };
    let old_value = relevant_value(main_thread, control);
    let old_text_node_data = text_node.read(main_thread).data().to_utf16_string();
    // INTEROP: Chromium's text controls end a typing unit one character into a new line, so a line break closes the
    //          undo step after the next action that merges into it.
    let closes_after_next_merge =
        is_input_type(ak::fly_string_raw!("insertLineBreak")) || is_input_type(ak::fly_string_raw!("insertParagraph"));
    history::replace_text_control_range(
        main_thread,
        control,
        &data_for_insertion,
        selection_start,
        selection_end,
        category,
        closes_after_next_merge,
    );
    if is_input_type(ak::fly_string_raw!("insertCompositionText")) {
        if insertion_length > 0 {
            crate::editing::composition::did_insert_composition_text(
                main_thread,
                (text_node, selection_start),
                (text_node, selection_start + insertion_length as u32),
            );
        } else {
            crate::editing::composition::forget_marked_text(control.document());
        }
    }

    // The input event's data attribute is only set for certain input types according to:
    // https://w3c.github.io/input-events/#overview
    let data_for_input_event = (is_input_type(ak::fly_string_raw!("insertText"))
        || is_input_type(ak::fly_string_raw!("insertCompositionText"))
        || is_input_type(ak::fly_string_raw!("insertFromPaste"))
        || is_input_type(ak::fly_string_raw!("insertReplacementText")))
    .then_some(data_for_insertion);

    did_edit_text_node(
        main_thread,
        control,
        text_node,
        input_type,
        data_for_input_event.as_ref(),
        &old_value,
        &old_text_node_data,
    );
}

/// The offsets of the data of the text node of `control` that deleting with the input type `input_type` removes: the
/// selection, or where it is collapsed, the grapheme cluster, the word or the rest of the line next to it that the
/// input type names. None where there is nothing to delete.
pub(crate) fn deletion_target_range(
    main_thread: &mut MayRunScript<'_>,
    control: NodeRef,
    input_type: &ak::Utf16FlyString,
) -> Option<(usize, usize)> {
    let text = text_node(&control)?;
    if !is_mutable(main_thread, control) {
        return None;
    }
    let length = text.read(main_thread).data().units().len();
    let core = text_control_core(&control);
    let mut start = (core.selection_start() as usize).min(length);
    let mut end = (core.selection_end() as usize).min(length);
    if start == end {
        let is_input_type = |name: usize| input_type.raw_identity() == name;
        if is_input_type(ak::fly_string_raw!("deleteContentBackward")) {
            start = grapheme_boundary(main_thread, text, start, false).unwrap_or(start);
            start = backspace_start(main_thread, text, start, end);
        } else if is_input_type(ak::fly_string_raw!("deleteContentForward")) {
            end = grapheme_boundary(main_thread, text, end, true).unwrap_or(end);
        } else if is_input_type(ak::fly_string_raw!("deleteWordBackward")) {
            let segmenter = word_segmenter(main_thread, text);
            let data = text.read(main_thread).data();
            while let Some(boundary) = segmenter.previous_boundary(start, false) {
                let word = units_slice(data.units(), boundary, start);
                start = boundary;
                if !should_continue_beyond_word(word) {
                    break;
                }
            }
        } else if is_input_type(ak::fly_string_raw!("deleteWordForward")) {
            let segmenter = word_segmenter(main_thread, text);
            let data = text.read(main_thread).data();
            while let Some(boundary) = segmenter.next_boundary(end, false) {
                let word = units_slice(data.units(), end, boundary);
                end = boundary;
                if !should_continue_beyond_word(word) {
                    break;
                }
            }
        } else if is_input_type(ak::fly_string_raw!("deleteSoftLineBackward")) {
            if start > 0 && text.read(main_thread).data().units().code_unit_at(start - 1) == u16::from(b'\n') {
                start -= 1;
            } else if control.class_id() == NodeClassId::HTMLInputElement {
                start = 0;
            } else {
                let downstream = core.selection_end_affinity.get() == TEXT_AFFINITY_DOWNSTREAM;
                let (node, offset, _) = move_caret_for_editing(
                    main_thread,
                    control.document(),
                    (text, start, downstream),
                    SelectionAlteration::Extend,
                    SelectionDirection::Backward,
                    SelectionGranularity::LineBoundary,
                    None,
                    0,
                )?;
                if node != text || offset > start {
                    return None;
                }
                start = if offset == start {
                    grapheme_boundary(main_thread, text, start, false).unwrap_or(start)
                } else {
                    offset
                };
            }
        } else if is_input_type(ak::fly_string_raw!("deleteHardLineForward")) {
            end = end_of_line(text.read(main_thread).data().units(), end);
            if start == end && end < length {
                end += 1;
            }
        }
    }
    (start != end).then_some((start, end))
}

/// The offset of the first line feed at or after `offset` in `value`, or its length where there is none.
fn end_of_line(value: ak::Utf16StringUnits<'_>, offset: usize) -> usize {
    (offset..value.len())
        .find(|&index| value.code_unit_at(index) == u16::from(b'\n'))
        .unwrap_or(value.len())
}

/// Deletes the part of the value of `control` that deleting with the input type `input_type` removes, as the user
/// does.
pub(crate) fn handle_delete(main_thread: &mut MayRunScript<'_>, control: NodeRef, input_type: &ak::Utf16FlyString) {
    let Some(text_node) = text_node(&control) else {
        return;
    };
    let Some((selection_start, selection_end)) = deletion_target_range(main_thread, control, input_type) else {
        return;
    };

    // Record the edit on the document's editing history so the user can undo it. Backward and
    // forward deletion runs coalesce separately, and cuts never coalesce, like in the editing
    // host path.
    let category = if input_type.raw_identity() == ak::fly_string_raw!("deleteContentBackward") {
        UndoStepCategory::BackwardDeletion
    } else if input_type.raw_identity() == ak::fly_string_raw!("deleteContentForward") {
        UndoStepCategory::ForwardDeletion
    } else {
        UndoStepCategory::Other
    };
    let old_value = relevant_value(main_thread, control);
    let old_text_node_data = text_node.read(main_thread).data().to_utf16_string();
    history::replace_text_control_range(
        main_thread,
        control,
        &ak::Utf16String::default(),
        to_offset(selection_start),
        to_offset(selection_end),
        category,
        false,
    );
    did_edit_text_node(
        main_thread,
        control,
        text_node,
        input_type,
        None,
        &old_value,
        &old_text_node_data,
    );
}

/// What a user edit with the input type `input_type` and the data `data` did to `control`, whose relevant value was
/// `previous_value` and the data of whose text node `text_node` was `previous_data` before it.
fn did_edit_text_node(
    main_thread: &mut MayRunScript<'_>,
    control: NodeRef,
    text_node: NodeRef,
    input_type: &ak::Utf16FlyString,
    data: Option<&ak::Utf16String>,
    previous_value: &ak::Utf16String,
    previous_data: &ak::Utf16String,
) {
    // NB: Typing into a control that is at its maximum length, or deleting at its start or end, changes nothing. A
    //     listener for the input event may undo the edit, so this checks before it runs.
    // OPTIMIZATION: Only a document that has not recorded a user edit records one for a change, so the data is not
    //               compared for one that has.
    let data_changed = !control.document().document_core().had_user_edits()
        && !units_equal(text_node.read(main_thread).data().units(), previous_data.as_units());
    let core = text_control_core(&control);
    if control.class_id() == NodeClassId::HTMLTextAreaElement {
        let data = text_node.read(main_thread).data().to_utf16_string();
        html_text_area_element::set_raw_value_to_edited_data(main_thread, control, data);
        html_text_area_element::record_user_edit(control, previous_value);

        // A textarea element's dirty value flag must be set to true whenever the user interacts with the control in a way that changes the raw value.
        core.set(TEXT_CONTROL_DIRTY_VALUE, true);
        if html_text_area_element::api_value(control) != *previous_value {
            set_value_was_last_changed_by_user_edit(main_thread, control, true);
        }

        // Any time the user causes the element's raw value to change, the user agent must queue an element task on the
        // user interaction task source given the textarea element to fire an event named input at the textarea
        // element, with the bubbles and composed attributes initialized to true.
        // NB: The input event fires below.
    } else {
        core.set(TEXT_CONTROL_DIRTY_VALUE, true);
        if relevant_value(main_thread, control) != *previous_value {
            set_value_was_last_changed_by_user_edit(main_thread, control, true);
        }
        core.set(INPUT_HAS_UNCOMMITTED_CHANGES, true);
        // NB: The input event fires below.
    }
    will_fire_user_edit_input_event(main_thread, control, data_changed);
    // https://html.spec.whatwg.org/multipage/input.html#common-input-element-events
    // INTEROP: HTML queues this event, but other browsers dispatch it synchronously. Controlled form controls rely on
    //          observing each edit before rendering can restore an older value.
    dispatch::fire_input_event(main_thread, control, input_type.raw_identity(), data);
    if control.class_id() == NodeClassId::HTMLTextAreaElement {
        html_text_area_element::update_placeholder_visibility(main_thread, control);
    }
    did_fire_user_edit_input_event(main_thread, control);
}

/// Runs the steps of a user edit of the text control `control`, which changed the data of its text node where
/// `data_changed` says so, that come before its input event fires.
pub(crate) fn will_fire_user_edit_input_event(main_thread: &mut MainThread<'_>, control: NodeRef, data_changed: bool) {
    if data_changed {
        did_make_user_edit(main_thread, control.document());
    }

    // AD-HOC: Editing the value may change which validity pseudo-classes match.
    invalidate_after_validity_change(main_thread, control);
}

/// Finishes a user edit of the text control `control` after its input event fired.
fn did_fire_user_edit_input_event(main_thread: &mut MayRunScript<'_>, control: NodeRef) {
    let document = control.document();
    let services = page::editing_services(document);
    // OPTIMIZATION: Neither service does anything while the page can neither check spelling nor suggest text.
    if services & (EDITING_SERVICE_SPELL_CHECKING | EDITING_SERVICE_WRITING_SUGGESTIONS) != 0 {
        let tasks = did_user_edit(main_thread, document, control, services);
        page::queue_editing_tasks(document, tasks);
    }
    reveal_cursor_after_edit(main_thread, control);
    if control.class_id() == NodeClassId::HTMLInputElement {
        show_data_list_suggestions(main_thread, control);
    }
}

/// Applies `command`, one that makes sense for plain text, with `value`, to the text control `control`, as
/// execCommand() does where a text control has the focus.
pub(crate) fn edit_text_control(
    main_thread: &mut MayRunScript<'_>,
    control: NodeRef,
    command: EditingCommand,
    value: &ak::Utf16String,
) {
    // NB: See the note at reveal_cursor_if_pending() in html/text_control.rs.
    text_control_core(&control).set(TEXT_CONTROL_CURSOR_REVEAL_IN_NEXT_RENDERING_UPDATE, true);

    match command {
        EditingCommand::Delete => handle_delete(main_thread, control, &ak::fly_string!("deleteContentBackward")),
        EditingCommand::ForwardDelete => handle_delete(main_thread, control, &ak::fly_string!("deleteContentForward")),
        EditingCommand::InsertText => handle_insert(main_thread, control, &ak::fly_string!("insertText"), value),
        EditingCommand::InsertHTML => {
            // NB: A text control can only contain text, so insert the text of the HTML. Parse it with a div as the
            //     context element, since a textarea as the context element would parse it as text.
            let context = create_element_in_html_namespace(main_thread, control.document(), &ak::fly_string!("div"));
            let fragment = parse_html_fragment(
                main_thread,
                context,
                value.as_units().into(),
                false,
                ParserScriptingMode::Inert,
                true,
                None,
            );
            let text = descendant_text_content(main_thread, fragment);
            handle_insert(main_thread, control, &ak::fly_string!("insertText"), &text);
        }
        EditingCommand::InsertLineBreak => handle_insert(
            main_thread,
            control,
            &ak::fly_string!("insertLineBreak"),
            &ak::Utf16String::from_ascii(b"\n"),
        ),
        EditingCommand::InsertParagraph => handle_insert(
            main_thread,
            control,
            &ak::fly_string!("insertParagraph"),
            &ak::Utf16String::from_ascii(b"\n"),
        ),
        EditingCommand::SelectAll => InputEventsTarget::of_node(control).select_all(main_thread),
        _ => unreachable!("only the commands that make sense for plain text apply to a text control"),
    }

    text_control_core(&control).set(TEXT_CONTROL_CURSOR_REVEAL_IN_NEXT_RENDERING_UPDATE, false);
}

/// The affinity of a selection end that renders on the edge of the text that comes before it.
const TEXT_AFFINITY_UPSTREAM: u8 = 1;

/// Moves the selection end of `control` to `offset`, with the affinity `affinity`, a TEXT_AFFINITY_*, and its start
/// along with it where `collapse` says so.
pub(crate) fn move_selection_end_to(
    main_thread: &mut MayRunScript<'_>,
    control: NodeRef,
    offset: u32,
    affinity: u8,
    collapse: bool,
) {
    let core = text_control_core(&control);
    if core.selection_end.get() != offset
        || core.selection_end_affinity.get() != affinity
        || (collapse && core.selection_start.get() != offset)
    {
        core.set(TEXT_CONTROL_HAS_LINE_MOVE_INLINE_COORDINATE, false);
        core.line_move_inline_coordinate.set(0);
    }
    if collapse {
        core.selection_start.set(offset);
    }
    core.selection_end.set(offset);
    core.selection_end_affinity.set(affinity);
    let (start, end) = (core.selection_start.get(), core.selection_end.get());
    core.selection_direction.set(if collapse || start == end {
        SELECTION_DIRECTION_NONE
    } else if end < start {
        SELECTION_DIRECTION_BACKWARD
    } else {
        SELECTION_DIRECTION_FORWARD
    });

    // NB: Caret movement ends typing coalescence in the editing history.
    history::selection_changed(main_thread, control.document());
}

/// A move of the selection end of a text control that reads no layout.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TextControlCaretMovement {
    Start,
    End,
    StartOfParagraph,
    EndOfParagraph,
    NextWord,
    PreviousWord,
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "the offsets are those of the data of the text node, whose length fits the 32-bit offsets of the selection"
)]
fn to_offset(offset: usize) -> u32 {
    offset as u32
}

/// Moves the selection end of `control` as `movement` says, and its start along with it where `collapse` says so, and
/// answers whether the control has a text node to move it in.
fn move_cursor(
    main_thread: &mut MayRunScript<'_>,
    control: NodeRef,
    movement: TextControlCaretMovement,
    collapse: bool,
) -> bool {
    let Some(text) = text_node(&control) else {
        return false;
    };
    let core = text_control_core(&control);
    let value = text.read(main_thread).data().units();
    let length = value.len();
    let end = (core.selection_end.get() as usize).min(length);
    let offset = match movement {
        TextControlCaretMovement::Start => 0,
        TextControlCaretMovement::End => length,
        TextControlCaretMovement::StartOfParagraph => (0..end)
            .rfind(|&index| value.code_unit_at(index) == u16::from(b'\n'))
            .map_or(0, |index| index + 1),
        TextControlCaretMovement::EndOfParagraph => end_of_line(value, end),
        TextControlCaretMovement::NextWord | TextControlCaretMovement::PreviousWord => {
            let forward = movement == TextControlCaretMovement::NextWord;
            loop {
                let end = core.selection_end.get() as usize;
                let boundary = {
                    let segmenter = word_segmenter(main_thread, text);
                    if forward {
                        segmenter.next_boundary(end, false)
                    } else {
                        segmenter.previous_boundary(end, false)
                    }
                };
                let Some(boundary) = boundary else {
                    break;
                };
                let data = text.read(main_thread).data();
                let continues = should_continue_beyond_word(if forward {
                    units_slice(data.units(), end, boundary)
                } else {
                    units_slice(data.units(), boundary, end)
                });
                move_selection_end_to(
                    main_thread,
                    control,
                    to_offset(boundary),
                    TEXT_AFFINITY_DOWNSTREAM,
                    collapse,
                );
                if !continues {
                    break;
                }
            }
            return true;
        }
    };
    move_selection_end_to(
        main_thread,
        control,
        to_offset(offset),
        TEXT_AFFINITY_DOWNSTREAM,
        collapse,
    );
    true
}

/// Responds to a change of the selection of `control` that the user made.
pub(crate) fn selection_was_changed_by_user(main_thread: &mut MayRunScript<'_>, control: NodeRef) {
    selection_was_changed(main_thread, control, SelectionSource::Ui);
}

/// Moves the selection end of `control` as `movement` says, along the lines of its text as the layout has them, to at
/// most `page_distance` away for a move by a page, and its start along with it where `collapse` says so.
fn move_cursor_on_lines(
    main_thread: &mut MayRunScript<'_>,
    control: NodeRef,
    movement: TextCaretMovement,
    collapse: bool,
    page_distance: CssPixels,
) {
    let Some(text) = text_node(&control) else {
        return;
    };
    update_layout_if_needed_for_node(main_thread, text, UpdateLayoutReason::CursorLineNavigation);
    let core = text_control_core(&control);
    let moved = {
        let Some(host) = host_of(main_thread, text) else {
            return;
        };
        let Some(row) = cssom_view::layout_node(main_thread, host, text) else {
            return;
        };
        let inline_coordinate = core
            .has(TEXT_CONTROL_HAS_LINE_MOVE_INLINE_COORDINATE)
            .then(|| CssPixels::from_raw(core.line_move_inline_coordinate.get()));
        text_caret_move(
            host,
            row,
            core.selection_end.get() as usize,
            core.selection_end_affinity.get() == TEXT_AFFINITY_DOWNSTREAM,
            text.read(main_thread).length(),
            movement,
            inline_coordinate,
            page_distance,
        )
    };
    let Some(moved) = moved else {
        return;
    };
    move_selection_end_to(
        main_thread,
        control,
        to_offset(moved.offset),
        affinity_of(moved.downstream),
        collapse,
    );
    if let Some(inline_coordinate) = moved.inline_coordinate {
        core.set(TEXT_CONTROL_HAS_LINE_MOVE_INLINE_COORDINATE, true);
        core.line_move_inline_coordinate.set(inline_coordinate.raw_value());
    }
    selection_was_changed_by_user(main_thread, control);
}

fn affinity_of(downstream: bool) -> u8 {
    if downstream {
        TEXT_AFFINITY_DOWNSTREAM
    } else {
        TEXT_AFFINITY_UPSTREAM
    }
}

/// Moves the selection end of `control` by a grapheme in `direction`, or collapses a selection that is not collapsed
/// to its edge in `direction` where `collapse` says so.
fn move_cursor_by_character(
    main_thread: &mut MayRunScript<'_>,
    control: NodeRef,
    direction: SelectionDirection,
    collapse: bool,
) {
    let Some(text) = text_node(&control) else {
        return;
    };
    let core = text_control_core(&control);
    let (start, end) = (core.selection_start.get(), core.selection_end.get());
    let forward = direction == SelectionDirection::Forward;
    if collapse && start != end {
        let offset = if forward { start.max(end) } else { start.min(end) };
        move_selection_end_to(main_thread, control, offset, TEXT_AFFINITY_DOWNSTREAM, true);
    } else if let Some((offset, downstream)) = text_location_after_character_step(
        main_thread,
        text,
        end as usize,
        core.selection_end_affinity.get() == TEXT_AFFINITY_DOWNSTREAM,
        direction,
    ) {
        move_selection_end_to(
            main_thread,
            control,
            to_offset(offset),
            affinity_of(downstream),
            collapse,
        );
    }
    selection_was_changed_by_user(main_thread, control);
}

/// Moves the selection end of `control` as the user moves its cursor with `movement`, and its start along with it
/// where `collapse` says so.
pub(crate) fn move_cursor_for_user(
    main_thread: &mut MayRunScript<'_>,
    control: NodeRef,
    movement: InputEventsTargetMovement,
    collapse: bool,
) {
    use InputEventsTargetMovement as Movement;
    let on_lines = |movement| (movement, CssPixels::from_raw(0));
    let (lines_movement, page_distance) = match movement {
        Movement::Start | Movement::StartOfDocument => {
            return move_cursor_without_layout(main_thread, control, TextControlCaretMovement::Start, collapse);
        }
        Movement::End | Movement::EndOfDocument => {
            return move_cursor_without_layout(main_thread, control, TextControlCaretMovement::End, collapse);
        }
        Movement::StartOfParagraph => {
            return move_cursor_without_layout(
                main_thread,
                control,
                TextControlCaretMovement::StartOfParagraph,
                collapse,
            );
        }
        Movement::EndOfParagraph => {
            return move_cursor_without_layout(
                main_thread,
                control,
                TextControlCaretMovement::EndOfParagraph,
                collapse,
            );
        }
        Movement::NextWord => {
            return move_cursor_without_layout(main_thread, control, TextControlCaretMovement::NextWord, collapse);
        }
        Movement::PreviousWord => {
            return move_cursor_without_layout(main_thread, control, TextControlCaretMovement::PreviousWord, collapse);
        }
        Movement::NextCharacter => {
            return move_cursor_by_character(main_thread, control, SelectionDirection::Forward, collapse);
        }
        Movement::PreviousCharacter => {
            return move_cursor_by_character(main_thread, control, SelectionDirection::Backward, collapse);
        }
        Movement::PreviousPage | Movement::NextPage => {
            return move_cursor_by_page(main_thread, control, movement == Movement::NextPage, collapse);
        }
        Movement::StartOfCurrentLine => on_lines(TextCaretMovement::LineStart),
        Movement::EndOfCurrentLine => on_lines(TextCaretMovement::LineEnd),
        Movement::LeftEndOfLine => on_lines(TextCaretMovement::LineLeft),
        Movement::RightEndOfLine => on_lines(TextCaretMovement::LineRight),
        Movement::NextLine => on_lines(TextCaretMovement::NextLine),
        Movement::PreviousLine => on_lines(TextCaretMovement::PreviousLine),
    };
    move_cursor_on_lines(main_thread, control, lines_movement, collapse, page_distance);
}

fn move_cursor_without_layout(
    main_thread: &mut MayRunScript<'_>,
    control: NodeRef,
    movement: TextControlCaretMovement,
    collapse: bool,
) {
    if move_cursor(main_thread, control, movement, collapse) {
        selection_was_changed_by_user(main_thread, control);
    }
}

/// Moves the selection end of `control` by a page, forward where `forward` says so, and its start along with it where
/// `collapse` says so, as the user does.
fn move_cursor_by_page(main_thread: &mut MayRunScript<'_>, control: NodeRef, forward: bool, collapse: bool) {
    with_temporary_execution_context(main_thread, control, |main_thread| {
        update_layout_if_needed_for_node(main_thread, control, UpdateLayoutReason::CursorLineNavigation);
        let document = control.document();
        // SAFETY: The main thread token proves that this runs on the main thread.
        let cx = unsafe { OnMainThreadByContract::new() };
        let Some(layout_box) = ScrollBox::of_node(cx, document.cell(), control.cell()) else {
            return;
        };
        let page_height = layout_box
            .page_padding_box_rect()
            .height()
            .to_int()
            .min(window_inner_height(main_thread, document));
        if page_height <= 0 {
            return;
        }
        let mut distance = (f64::from(page_height) * 0.875) as i32;
        if cfg!(target_os = "macos") {
            distance = distance.max(page_height - 40);
        }
        let distance = distance.max(1);

        // NB: Moving the cursor by a page scrolls the text control by the same page, so the cursor keeps its place in
        //     the view. Extending the selection by a page only reveals its end, as any selection change does.
        if collapse {
            let scroll_top = cssom_view::scroll_position(main_thread, control, LayoutMetric::ScrollTop);
            let step = f64::from(if forward { distance } else { -distance });
            cssom_view::set_scroll_position(main_thread, control, LayoutMetric::ScrollTop, scroll_top + step);
        }

        let movement = if forward {
            TextCaretMovement::NextPage
        } else {
            TextCaretMovement::PreviousPage
        };
        move_cursor_on_lines(
            main_thread,
            control,
            movement,
            collapse,
            CssPixels::from_integer(i64::from(distance)),
        );
    });
}
