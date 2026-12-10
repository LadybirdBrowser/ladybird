/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The edits that the user makes to the value of a text control, an input or textarea element: inserting text and
//! deleting it, as typing, pasting, cutting and the input method do, and as execCommand() does in a focused text
//! control. Each edit is recorded on the editing history of the document, see editing/history.rs, so the user can undo
//! it. C++ runs what the edit does to the page beyond the element: the input event, the style, the spellchecker and the
//! writing suggestions, and the cursor, see hooks::text_control_did_user_edit().

use crate::dom::character_data::units_of_view;
use crate::dom::hooks;
use crate::dom::hooks::InputStep;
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
use crate::editing::history;
use crate::editing::history::UndoStepCategory;
use crate::html::input_state;
use crate::html::text_area;
use crate::html::text_control::INPUT_HAS_UNCOMMITTED_CHANGES;
use crate::html::text_control::SelectionSource;
use crate::html::text_control::TEXT_CONTROL_CURSOR_REVEAL_IN_NEXT_RENDERING_UPDATE;
use crate::html::text_control::TEXT_CONTROL_DIRTY_VALUE;
use crate::html::text_control::TEXT_CONTROL_USER_INTERACTED_SINCE_FOCUS;
use crate::html::text_control::relevant_value;
use crate::html::text_control::set_value_was_last_changed_by_user_edit;
use crate::html::text_control::text_control_core;
use crate::html::text_control::text_node;
use crate::selection::caret_navigation::CachedSegmenter;
use crate::selection::caret_navigation::grapheme_boundary;
use crate::selection::caret_navigation::should_continue_beyond_word;
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

/// Whether `control`, an input or textarea element, is mutable.
/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#concept-fe-mutable
fn is_mutable(main_thread: &MainThread<'_>, control: NodeRef) -> bool {
    if control.class_id() == NodeClassId::HTMLTextAreaElement {
        return text_area::is_mutable(main_thread, control);
    }
    input_state::is_mutable(
        main_thread,
        control,
        input_state::facts(input_state::type_state(control)),
    )
}

/// The text node that shows the value of `control`, which an input element that makes it only when it is needed makes
/// here.
fn ensure_text_node(main_thread: &mut MainThread<'_>, control: NodeRef) -> Option<NodeRef> {
    if let Some(text_node) = text_node(&control) {
        return Some(text_node);
    }
    if control.class_id() == NodeClassId::HTMLInputElement {
        hooks::input_step(main_thread, control, InputStep::EnsureTextNode, false);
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
    hooks::text_control_step(
        main_thread,
        control,
        TextControlStep::UserInteractedWithWebAuthenticationField,
        false,
        SelectionSource::Ui,
    );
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

    let mut units_for_insertion = data;
    let mut data_string = data_string;
    if let Some(max_length) = text_node.text_max_length() {
        let length = text_node.read(main_thread).data().units().len();
        let remaining_length = (max_length as usize).wrapping_sub(length);
        if remaining_length < units_for_insertion.len() {
            units_for_insertion = units_slice(units_for_insertion, 0, remaining_length);
            data_string = None;
        }
    }
    let data_for_insertion = match data_string {
        Some(data_string) => data_string.clone(),
        None => ak::Utf16String::from_units_concatenation([units_for_insertion]),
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

    // NB: Typing into a control that is at its maximum length changes nothing. A listener for the input event may undo
    //     the edit, so this checks before it runs.
    // OPTIMIZATION: Only a document that has not recorded a user edit records one for a change, so the data is not
    //               compared for one that has.
    let data_changed = !control.document().document_core().had_user_edits()
        && !units_equal(
            text_node.read(main_thread).data().units(),
            old_text_node_data.as_units(),
        );
    did_edit_text_node(
        main_thread,
        control,
        input_type,
        data_for_input_event.as_ref(),
        &old_value,
        data_changed,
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
            let value = text.read(main_thread).data().units();
            while end < length && value.code_unit_at(end) != u16::from(b'\n') {
                end += 1;
            }
            if start == end && end < length {
                end += 1;
            }
        }
    }
    (start != end).then_some((start, end))
}

/// Deletes the part of the value of `control` that deleting with the input type `input_type` removes, as the user
/// does.
pub(crate) fn handle_delete(main_thread: &mut MainThread<'_>, control: NodeRef, input_type: &ak::Utf16FlyString) {
    let Some(text_node) = text_node(&control) else {
        return;
    };
    if !is_mutable(main_thread, control) {
        return;
    }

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
    // NB: The offsets are those of the data of the text node, whose length fits the 32-bit offsets of the selection.
    #[expect(
        clippy::cast_possible_truncation,
        reason = "the offsets of the selection are 32 bits wide"
    )]
    history::replace_text_control_range(
        main_thread,
        control,
        &ak::Utf16String::default(),
        selection_start as u32,
        selection_end as u32,
        category,
        false,
    );

    // NB: Deleting at the start or end of a control changes nothing. A listener for the input event may undo the edit,
    //     so this checks before it runs.
    // OPTIMIZATION: See handle_insert_of_units().
    let data_changed = !control.document().document_core().had_user_edits()
        && !units_equal(
            text_node.read(main_thread).data().units(),
            old_text_node_data.as_units(),
        );
    did_edit_text_node(main_thread, control, input_type, None, &old_value, data_changed);
}

/// What a user edit with the input type `input_type` and the data `data` did to `control`, whose relevant value was
/// `previous_value` before it, and which changed the data of its text node in a document that has not recorded a user
/// edit where `data_changed` says so.
fn did_edit_text_node(
    main_thread: &mut MainThread<'_>,
    control: NodeRef,
    input_type: &ak::Utf16FlyString,
    data: Option<&ak::Utf16String>,
    previous_value: &ak::Utf16String,
    data_changed: bool,
) {
    let core = text_control_core(&control);
    if control.class_id() == NodeClassId::HTMLTextAreaElement {
        let text_node = text_node(&control).expect("an edited textarea element has a text node");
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
        // NB: The hook fires the input event, and shows the placeholder where the edit emptied the value.
    } else {
        core.set(TEXT_CONTROL_DIRTY_VALUE, true);
        if relevant_value(main_thread, control) != *previous_value {
            set_value_was_last_changed_by_user_edit(main_thread, control, true);
        }
        core.set(INPUT_HAS_UNCOMMITTED_CHANGES, true);
        // NB: The hook restyles the element, and fires the input event.
    }
    hooks::text_control_did_user_edit(main_thread, control, input_type, data, data_changed);
}

/// Applies `command`, one that makes sense for plain text, with `value`, to the text control `control`, as
/// execCommand() does where a text control has the focus.
pub(crate) fn edit_text_control(
    main_thread: &mut MainThread<'_>,
    control: NodeRef,
    command: EditingCommand,
    value: &ak::Utf16String,
) {
    // NB: See the note at CursorRevealAfterEdit in HTML/FormAssociatedElement.h.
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
        EditingCommand::SelectAll => {
            hooks::text_control_step(
                main_thread,
                control,
                TextControlStep::SelectAll,
                false,
                SelectionSource::Ui,
            );
        }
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
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The element is live.
    let control = unsafe { NodeRef::from_cell(control, &main_thread) };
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
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The element is live.
    let control = unsafe { NodeRef::from_cell(control, &main_thread) };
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
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The element is live.
    let control = unsafe { NodeRef::from_cell(control, &main_thread) };
    // SAFETY: Guaranteed by the caller.
    let input_type = unsafe { ak::Utf16FlyString::from_raw_borrowed(input_type) };
    let Some(range) = deletion_target_range(&mut main_thread, control, &input_type) else {
        return false;
    };
    (*start, *end) = range;
    true
}
