/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The edits that the user makes to the value of a text control, an input or textarea element: inserting text and
//! deleting it, as typing, pasting, cutting and the input method do, and as execCommand() does in a focused text
//! control. Each edit is recorded on the editing history of the document, see editing/history.rs, so the user can undo
//! it. C++ runs what the edit does to the page beyond the element and its input event: the style, the spellchecker and
//! the writing suggestions, and the cursor, see hooks::text_control_will_fire_user_edit_input_event() and
//! hooks::text_control_did_fire_user_edit_input_event().
//!
//! The moves of the selection end of a text control that the user makes with the keyboard and the mouse live here too,
//! but for the page that a move by a page goes, which C++ works out.

use crate::css::css_pixels::CssPixels;
use crate::dom::character_data::units_of_view;
use crate::dom::cssom_view::{self, host_of};
use crate::dom::dispatch;
use crate::dom::hooks;
use crate::dom::hooks::TextControlStep;
use crate::dom::hooks::TextSegmenterGranularity;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_core::DOCUMENT_EDITING_INSIDE_SCRIPT_EDIT_ON_ITS_OWN;
use crate::dom::node_ref::NodeRef;
use crate::dom::strings::units_equal;
use crate::dom::strings::units_equal_ascii;
use crate::dom::strings::units_slice;
use crate::editing::command_table::EditingCommand;
use crate::editing::deletion::backspace_start;
use crate::editing::exec_command::is_mutable;
use crate::editing::history;
use crate::editing::history::UndoStepCategory;
use crate::html::autocomplete::credential_type_is_webauthn;
use crate::html::input_shadow_tree;
use crate::html::key_input::InputEventsTargetMovement;
use crate::html::text_area;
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
use crate::html::text_control::relevant_value;
use crate::html::text_control::set_value_was_last_changed_by_user_edit;
use crate::html::text_control::text_control_core;
use crate::html::text_control::text_node;
use crate::painting::ffi::{TextCaretMovement, text_caret_move};
use crate::selection::caret_navigation::CachedSegmenter;
use crate::selection::caret_navigation::grapheme_boundary;
use crate::selection::caret_navigation::should_continue_beyond_word;
use crate::selection::caret_navigation::{SelectionDirection, text_location_after_character_step};
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

/// The text node that shows the value of `control`, which an input element that makes it only when it is needed makes
/// here.
fn ensure_text_node(main_thread: &mut MainThread<'_>, control: NodeRef) -> Option<NodeRef> {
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
    hooks::text_control_step(
        main_thread,
        control,
        TextControlStep::DidFocusWebAuthenticationField,
        false,
        SelectionSource::Ui,
    );
}

/// Notes that `control`, an input or textarea element, got the focus, which the user gave with the pointer or the
/// keyboard where `given_by_user` holds, for C++.
///
/// # Safety
///
/// The element must be a live input or textarea element, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_web_authentication_field_received_focus(control: &NodeCell, given_by_user: bool) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, control) = unsafe { main_thread_and_node(control) };
    text_control_core(&control).set(TEXT_CONTROL_USER_INTERACTED_SINCE_FOCUS, false);
    // NB: Only on focus that the user gave with the pointer or the keyboard. A page can focus a control in many ways
    //     without the user, such as with autofocus, with a fragment or with the activation of a label.
    if given_by_user {
        user_interacted_with_web_authentication_field(&mut main_thread, control);
    }
}

/// Notes that a request with conditional mediation started while `control`, an input or textarea element, has the
/// focus, for C++.
///
/// # Safety
///
/// The element must be a live input or textarea element, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_conditional_web_authentication_request_started(control: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, control) = unsafe { main_thread_and_node(control) };
    // NB: A page can start its request when the user is already in the control, such as from the focus event. The
    //     browser process heard of the focus before it had a request to offer credentials for, so it hears again.
    if text_control_core(&control).has(TEXT_CONTROL_USER_INTERACTED_SINCE_FOCUS) {
        user_interacted_with_web_authentication_field(&mut main_thread, control);
    }
}

/// Inserts `data` in place of the selection of `control`, as the user does, with the input type `input_type`.
pub(crate) fn handle_insert(
    main_thread: &mut MainThread<'_>,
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
fn handle_insert_of_units(
    main_thread: &mut MainThread<'_>,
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

    // NB: A script can insert text on its own, such as with execCommand(), and that is not the user typing.
    if !control
        .document()
        .document_core()
        .has_editing_flag(DOCUMENT_EDITING_INSIDE_SCRIPT_EDIT_ON_ITS_OWN)
    {
        user_typed_in_web_authentication_field(main_thread, control);
    }

    let remaining_length = text_node
        .text_max_length()
        .map(|max_length| (max_length as usize).wrapping_sub(text_node.read(main_thread).data().units().len()));
    let data_for_insertion = match data_string {
        Some(data_string) if remaining_length.is_none_or(|remaining_length| remaining_length >= data.len()) => {
            data_string.clone()
        }
        _ => ak::Utf16String::from_units_concatenation([units_slice(data, 0, remaining_length.unwrap_or(usize::MAX))]),
    };

    let core = text_control_core(&control);
    let selection_start = core.selection_start();
    let selection_end = core.selection_end();

    // Record the edit on the document's editing history so the user can undo it. Pastes never
    // coalesce with typing, like in the editing host path.
    let is_input_type = |name: &str| units_equal_ascii(input_type.as_units(), name);
    let category = if is_input_type("insertFromPaste") || is_input_type("insertReplacementText") {
        UndoStepCategory::Other
    } else {
        UndoStepCategory::Insertion
    };
    let old_value = relevant_value(main_thread, control);
    let old_text_node_data = text_node.read(main_thread).data().to_utf16_string();
    // INTEROP: Chromium's text controls end a typing unit one character into a new line, so a line break closes the
    //          undo step after the next action that merges into it.
    let closes_after_next_merge = is_input_type("insertLineBreak") || is_input_type("insertParagraph");
    history::replace_text_control_range(
        main_thread,
        control,
        &data_for_insertion,
        selection_start,
        selection_end,
        category,
        closes_after_next_merge,
    );

    // The input event's data attribute is only set for certain input types according to:
    // https://w3c.github.io/input-events/#overview
    let data_for_input_event = (is_input_type("insertText")
        || is_input_type("insertCompositionText")
        || is_input_type("insertFromPaste")
        || is_input_type("insertReplacementText"))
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
    main_thread: &mut MainThread<'_>,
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
        let is_input_type = |name: &str| units_equal_ascii(input_type.as_units(), name);
        if is_input_type("deleteContentBackward") {
            start = grapheme_boundary(main_thread, text, start, false).unwrap_or(start);
            start = backspace_start(main_thread, text, start, end);
        } else if is_input_type("deleteContentForward") {
            end = grapheme_boundary(main_thread, text, end, true).unwrap_or(end);
        } else if is_input_type("deleteWordBackward") {
            let segmenter = hooks::cached_text_segmenter(main_thread, text, TextSegmenterGranularity::Word);
            // SAFETY: The segmenter is the one the text node keeps, which is live.
            let segmenter = unsafe { CachedSegmenter::new(segmenter, main_thread) };
            let data = text.read(main_thread).data();
            while let Some(boundary) = segmenter.previous_boundary(start, false) {
                let word = units_slice(data.units(), boundary, start);
                start = boundary;
                if !should_continue_beyond_word(word) {
                    break;
                }
            }
        } else if is_input_type("deleteWordForward") {
            let segmenter = hooks::cached_text_segmenter(main_thread, text, TextSegmenterGranularity::Word);
            // SAFETY: The segmenter is the one the text node keeps, which is live.
            let segmenter = unsafe { CachedSegmenter::new(segmenter, main_thread) };
            let data = text.read(main_thread).data();
            while let Some(boundary) = segmenter.next_boundary(end, false) {
                let word = units_slice(data.units(), end, boundary);
                end = boundary;
                if !should_continue_beyond_word(word) {
                    break;
                }
            }
        } else if is_input_type("deleteHardLineForward") {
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
pub(crate) fn handle_delete(main_thread: &mut MainThread<'_>, control: NodeRef, input_type: &ak::Utf16FlyString) {
    let Some(text_node) = text_node(&control) else {
        return;
    };
    let Some((selection_start, selection_end)) = deletion_target_range(main_thread, control, input_type) else {
        return;
    };

    // Record the edit on the document's editing history so the user can undo it. Backward and
    // forward deletion runs coalesce separately, and cuts never coalesce, like in the editing
    // host path.
    let category = if units_equal_ascii(input_type.as_units(), "deleteContentBackward") {
        UndoStepCategory::BackwardDeletion
    } else if units_equal_ascii(input_type.as_units(), "deleteContentForward") {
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
    main_thread: &mut MainThread<'_>,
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
        text_area::set_raw_value_to_edited_data(main_thread, control, data);
        text_area::record_user_edit(control, previous_value);

        // A textarea element's dirty value flag must be set to true whenever the user interacts with the control in a way that changes the raw value.
        core.set(TEXT_CONTROL_DIRTY_VALUE, true);
        if text_area::api_value(control) != *previous_value {
            set_value_was_last_changed_by_user_edit(main_thread, control, true);
        }

        // AD-HOC: Editing the value may change which validity pseudo-classes match.
        // NB: The hook restyles the element.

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
    hooks::text_control_will_fire_user_edit_input_event(main_thread, control, data_changed);
    // https://html.spec.whatwg.org/multipage/input.html#common-input-element-events
    // INTEROP: HTML queues this event, but other browsers dispatch it synchronously. Controlled form controls rely on
    //          observing each edit before rendering can restore an older value.
    dispatch::fire_input_event(main_thread, control, input_type.raw_identity(), data);
    if control.class_id() == NodeClassId::HTMLTextAreaElement {
        text_area::update_placeholder_visibility(main_thread, control);
    }
    hooks::text_control_did_fire_user_edit_input_event(main_thread, control);
}

/// Applies `command`, one that makes sense for plain text, with `value`, to the text control `control`, as
/// execCommand() does where a text control has the focus.
pub(crate) fn edit_text_control(
    main_thread: &mut MainThread<'_>,
    control: NodeRef,
    command: EditingCommand,
    value: &ak::Utf16String,
) {
    // NB: See the note at reveal_cursor_if_pending() in HTML/FormAssociatedElement.h.
    text_control_core(&control).set(TEXT_CONTROL_CURSOR_REVEAL_IN_NEXT_RENDERING_UPDATE, true);

    let input_type = |name: &str| ak::Utf16FlyString::from_utf8(name);
    match command {
        EditingCommand::Delete => handle_delete(main_thread, control, &input_type("deleteContentBackward")),
        EditingCommand::ForwardDelete => handle_delete(main_thread, control, &input_type("deleteContentForward")),
        EditingCommand::InsertText => handle_insert(main_thread, control, &input_type("insertText"), value),
        EditingCommand::InsertHTML => {
            // NB: A text control can only contain text, so insert the text of the HTML. Parse it with a div as the
            //     context element, since a textarea as the context element would parse it as text.
            let text = hooks::text_content_of_html_fragment(main_thread, control.document(), value);
            handle_insert(main_thread, control, &input_type("insertText"), &text);
        }
        EditingCommand::InsertLineBreak => handle_insert(
            main_thread,
            control,
            &input_type("insertLineBreak"),
            &ak::Utf16String::from_ascii(b"\n"),
        ),
        EditingCommand::InsertParagraph => handle_insert(
            main_thread,
            control,
            &input_type("insertParagraph"),
            &ak::Utf16String::from_ascii(b"\n"),
        ),
        EditingCommand::SelectAll => hooks::text_control_step(
            main_thread,
            control,
            TextControlStep::SelectAll,
            false,
            SelectionSource::Ui,
        ),
        _ => unreachable!("only the commands that make sense for plain text apply to a text control"),
    }

    text_control_core(&control).set(TEXT_CONTROL_CURSOR_REVEAL_IN_NEXT_RENDERING_UPDATE, false);
}

/// Inserts the code units of a view, `length` Latin-1 code units at `latin1` where it is not null, or UTF-16 code units
/// at `utf16`, in place of the selection of `control`, as the user does, with the input type whose raw word is
/// `input_type`, for C++.
///
/// # Safety
///
/// The element must be a live input or textarea element, the word must be that of a live string, the code units live
/// for the call, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_text_control_handle_insert(
    control: &NodeCell,
    input_type: usize,
    latin1: *const u8,
    utf16: *const u16,
    length: usize,
) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, control) = unsafe { main_thread_and_node(control) };
    // SAFETY: Guaranteed by the caller.
    let (input_type, data) = unsafe {
        (
            ak::Utf16FlyString::from_raw_borrowed(input_type),
            units_of_view(latin1, utf16, length),
        )
    };
    handle_insert_of_units(&mut main_thread, control, &input_type, data, None);
}

/// Deletes the part of the value of `control` that deleting with the input type whose raw word is `input_type` removes,
/// as the user does, for C++.
///
/// # Safety
///
/// The element must be a live input or textarea element, the word must be that of a live string, and the call must be
/// made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_text_control_handle_delete(control: &NodeCell, input_type: usize) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, control) = unsafe { main_thread_and_node(control) };
    // SAFETY: Guaranteed by the caller.
    let input_type = unsafe { ak::Utf16FlyString::from_raw_borrowed(input_type) };
    handle_delete(&mut main_thread, control, &input_type);
}

/// Writes the offsets of the data of the text node of `control` that deleting with the input type whose raw word is
/// `input_type` removes to `start` and `end`, and answers whether there is anything to delete, for C++.
///
/// # Safety
///
/// The element must be a live input or textarea element, the word must be that of a live string, and the call must be
/// made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_text_control_deletion_target_range(
    control: &NodeCell,
    input_type: usize,
    start: &mut usize,
    end: &mut usize,
) -> bool {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, control) = unsafe { main_thread_and_node(control) };
    // SAFETY: Guaranteed by the caller.
    let input_type = unsafe { ak::Utf16FlyString::from_raw_borrowed(input_type) };
    let Some(range) = deletion_target_range(&mut main_thread, control, &input_type) else {
        return false;
    };
    (*start, *end) = range;
    true
}

/// The affinity of a selection end that renders on the edge of the text that comes before it, as C++'s TextAffinity
/// has it.
const TEXT_AFFINITY_UPSTREAM: u8 = 1;

/// Moves the selection end of `control` to `offset`, with the affinity `affinity`, a TEXT_AFFINITY_*, and its start
/// along with it where `collapse` says so.
fn move_selection_end_to(
    main_thread: &mut MainThread<'_>,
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
    main_thread: &mut MainThread<'_>,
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
                    let segmenter = hooks::cached_text_segmenter(main_thread, text, TextSegmenterGranularity::Word);
                    // SAFETY: The segmenter is the one the text node keeps, which is live.
                    let segmenter = unsafe { CachedSegmenter::new(segmenter, main_thread) };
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
fn selection_was_changed_by_user(main_thread: &mut MainThread<'_>, control: NodeRef) {
    hooks::text_control_step(
        main_thread,
        control,
        TextControlStep::SelectionWasChangedBySource,
        false,
        SelectionSource::Ui,
    );
}

/// Moves the selection end of `control` as `movement` says, along the lines of its text as the layout has them, to at
/// most `page_distance` away for a move by a page, and its start along with it where `collapse` says so.
fn move_cursor_on_lines(
    main_thread: &mut MainThread<'_>,
    control: NodeRef,
    movement: TextCaretMovement,
    collapse: bool,
    page_distance: CssPixels,
) {
    let Some(text) = text_node(&control) else {
        return;
    };
    hooks::update_layout_for_caret_navigation(main_thread, text);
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
    main_thread: &mut MainThread<'_>,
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
    main_thread: &mut MainThread<'_>,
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
            let step = if movement == Movement::NextPage {
                TextControlStep::MoveCursorToNextPage
            } else {
                TextControlStep::MoveCursorToPreviousPage
            };
            return hooks::text_control_step(main_thread, control, step, collapse, SelectionSource::Ui);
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
    main_thread: &mut MainThread<'_>,
    control: NodeRef,
    movement: TextControlCaretMovement,
    collapse: bool,
) {
    if move_cursor(main_thread, control, movement, collapse) {
        selection_was_changed_by_user(main_thread, control);
    }
}

/// Moves the selection end of `control` by a page of `page_distance` raw CSS pixels, forward where `forward` says so,
/// and its start along with it where `collapse` says so, for C++, which works out the page and scrolls by it.
///
/// # Safety
///
/// The element must be a live input or textarea element, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_text_control_move_cursor_by_page(
    control: &NodeCell,
    forward: bool,
    collapse: bool,
    page_distance: i32,
) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, control) = unsafe { main_thread_and_node(control) };
    let movement = if forward {
        TextCaretMovement::NextPage
    } else {
        TextCaretMovement::PreviousPage
    };
    move_cursor_on_lines(
        &mut main_thread,
        control,
        movement,
        collapse,
        CssPixels::from_raw(page_distance),
    );
}

/// Moves the selection end of `control` to `offset`, with the affinity downstream or upstream as `downstream` says, and
/// its start along with it where `collapse` says so, for C++, which moves it where the layout says.
///
/// # Safety
///
/// The element must be a live input or textarea element, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_text_control_move_selection_end_to(
    control: &NodeCell,
    offset: u32,
    downstream: bool,
    collapse: bool,
) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, control) = unsafe { main_thread_and_node(control) };
    move_selection_end_to(&mut main_thread, control, offset, affinity_of(downstream), collapse);
}
