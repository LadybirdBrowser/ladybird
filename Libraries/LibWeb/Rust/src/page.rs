/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the page, which the Rust bindings implement, does for its documents and their nodes.

use ak::Utf16String;

use crate::bindings_hooks::bindings_hooks;
use crate::dom::node::NodeCell;
use crate::dom::node_ref::NodeRef;
use crate::stage::MayRunScript;
use crate::stage::ScriptHook;

/// A picker that the page shows for an input element.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputPicker {
    File,
    Color,
    Date,
}

/// What an item of the drop-down box of a select or an input element is.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelectPickerItemKind {
    /// An option, whose id is one past its index in the picker options of its select element.
    Option,
    /// The start of a group of options, which the items up to the matching end belong to.
    GroupStart,
    /// The end of a group of options.
    GroupEnd,
    /// A separator.
    Separator,
    /// A suggestion of an input element, which is selected where it is highlighted.
    DataListSuggestion,
}

/// An item of the drop-down box of a select or an input element.
#[repr(C)]
pub struct SelectPickerItem {
    pub kind: SelectPickerItemKind,
    pub selected: bool,
    pub disabled: bool,
    pub id: u32,
    /// The label of an option or a group, stripped and with its whitespace collapsed for an option.
    pub label: Utf16String,
    /// The value of an option.
    pub value: Utf16String,
}

// NB: None of these run script or change the tree.
/// Only a ScriptHook can run script, or update style or layout.
pub struct PageHooks {
    /// https://w3c.github.io/webdriver/#dfn-webdriver-active-flag
    pub is_webdriver_active: fn(document: &NodeCell) -> bool,
    /// Shows the picker for the input element. Answers whether it shows, which it does not while another picker does.
    pub show_picker: ScriptHook<fn(input: &NodeCell, InputPicker) -> bool>,
    /// Closes the color or date picker that shows for the input element, if any, without an answer, and also a file
    /// picker if `even_a_file_picker` says so.
    pub close_input_picker: fn(input: &NodeCell, even_a_file_picker: bool),
    /// Shows the drop-down box of a select or an input element with the items, below the element. Answers whether the
    /// page took the request, which it refuses while another picker or dialog shows, and where the node document of the
    /// element has no navigable.
    pub request_select_dropdown: fn(element: &NodeCell, Vec<SelectPickerItem>) -> bool,
    /// Closes the drop-down box of a select or an input element, where one shows, without a choice.
    pub close_select_dropdown: fn(element: &NodeCell),
    /// Makes the element fullscreen without a promise.
    pub request_fullscreen: ScriptHook<fn(element: &NodeCell)>,
    /// Runs the steps of exiting fullscreen that run in parallel, without a promise.
    pub run_remaining_exit_fullscreen_steps: ScriptHook<fn(document: &NodeCell, resize: bool)>,
    /// Runs the exit Picture-in-Picture algorithm for the document.
    /// https://w3c.github.io/picture-in-picture/#exit-pip
    pub exit_picture_in_picture: ScriptHook<fn(document: &NodeCell)>,
    /// Tells the Picture-in-Picture window that shows the video element, if any, that the size of the video changed.
    pub video_size_did_change: fn(video: &NodeCell, width: u32, height: u32),
    /// See [`clear_active_find_in_page_match`].
    pub clear_active_find_in_page_match: ScriptHook<fn(document: &NodeCell)>,
    /// See [`did_drop_highlighted_find_in_page_matches`].
    pub did_drop_highlighted_find_in_page_matches: fn(document: &NodeCell),
    /// See [`queue_editing_tasks`].
    pub queue_editing_tasks: fn(document: &NodeCell, tasks: u8),
    /// Asks the user interface to check the spelling of the text, and to hand the misspellings it finds to
    /// spelling::did_receive_spelling_errors() with the ID, unless the document is gone by then.
    pub request_spell_check: fn(document: &NodeCell, request_id: u64, text: &Utf16String),
    /// Whether the user told the spellchecker to ignore or learn the word.
    pub is_accepted_spelling_word: fn(document: &NodeCell, word: &Utf16String) -> bool,
    /// Asks the user interface to predict how the text continues at the offset, and to hand the answer to
    /// writing_suggestions::did_receive_writing_suggestion() with the ID, unless the document is gone by then.
    pub request_writing_suggestion: fn(document: &NodeCell, request_id: u64, text: &Utf16String, caret_offset: u32),
    /// Asks for a replacement of the word that typing the code point ended in the InputEventsTarget whose node this is,
    /// the active one of its document, if it ended one.
    pub replace_word_after_typing: ScriptHook<fn(typed_into: &NodeCell, typed_code_point: u32)>,
    /// Queues a global task on the DOM manipulation task source, given the relevant global object of the document, that
    /// calls translation::rescan() and then sends what is waiting to be translated.
    pub schedule_translation_rescan: fn(document: &NodeCell),
    /// The editing services of the document, as EDITING_SERVICE_* flags.
    pub editing_services: fn(document: &NodeCell) -> u8,
}

pub(crate) fn hooks() -> &'static PageHooks {
    &bindings_hooks().page
}

/// Has the search of the page of `document`, if there is one, have no active match.
pub(crate) fn clear_active_find_in_page_match(main_thread: &mut MayRunScript<'_>, document: NodeRef) {
    (hooks().clear_active_find_in_page_match.get(main_thread))(document.cell());
}

/// Tells the page that `document` stopped highlighting the last of its find-in-page matches, which ends the dim of the
/// page once no document highlights any.
pub(crate) fn did_drop_highlighted_find_in_page_matches(document: NodeRef) {
    (hooks().did_drop_highlighted_find_in_page_matches)(document.cell());
}

/// The editing services of `document`, as the EDITING_SERVICE_* flags of editing/document_editing.rs say them.
pub(crate) fn editing_services(document: NodeRef) -> u8 {
    (hooks().editing_services)(document.cell())
}

/// Queues the global tasks (see EDITING_TASK_*) that the spellchecker and the writing suggestions of the document want.
#[inline]
pub(crate) fn queue_editing_tasks(document: NodeRef, tasks: u8) {
    if tasks != 0 {
        (hooks().queue_editing_tasks)(document.cell(), tasks);
    }
}
