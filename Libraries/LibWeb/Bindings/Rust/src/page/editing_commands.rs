/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The commands of the Browser and of the input method of the platform that edit the document the user is in.

use core::ffi::c_void;
use core::ptr;

use ak::Utf16String;
use libgfx_rust::IntRect;
use libjs_rust::api::Vm;
use libweb_rust::dom::node::NodeCell;
use libweb_rust::editing::clipboard;
use libweb_rust::editing::composition::{self, InputMethodState};
use libweb_rust::editing::history::{self, HistoryAction};
use libweb_rust::html::key_input::{self, ClipboardAction};
use libwebcommon_rust::html::cross_process_id::CrossProcessId;

use super::find_in_page::document_or_none;
use super::state::{PageState, PageStateRef};
use crate::bindings::cpp_cell::CppCell;
use crate::bindings::world::on_main_thread;
use crate::clipboard::clipboard_actions::{self, ContentToPaste};
use crate::dom::document::{CppDocument, document_of};

unsafe extern "C" {
    fn web_page_focused_document(page: *mut c_void, only_document: *const CrossProcessId) -> *mut c_void;
    fn web_page_enables_primary_paste(page: *mut c_void) -> bool;
    /// Brings layout up to date, and answers whether there is a caret.
    fn web_page_caret_rect(page: *mut c_void, document: *mut c_void, rect: &mut IntRect) -> bool;
}

/// The active document of the navigable that keyboard input goes to, if this process hosts it. None if that is not the
/// only document that a command is for.
pub(super) fn focused_document(page: &CppCell, only_document: Option<CrossProcessId>) -> Option<CppDocument> {
    let only_document = only_document.as_ref().map_or(ptr::null(), ptr::from_ref);
    // SAFETY: The page is live, and the ID outlives the call.
    document_or_none(unsafe { web_page_focused_document(page.as_ptr(), only_document) })
}

pub(super) fn copy_or_cut(page: PageStateRef, only_document: Option<CrossProcessId>, action: ClipboardAction) {
    if let Some(document) = focused_document(&page.page, only_document) {
        key_input::copy_or_cut_selection(on_main_thread(Vm::of_this_thread()), document.cell(), action);
    }
    page.client.did_run_clipboard_command();
}

/// The text selected in the document that keyboard input goes to, as it is copied.
pub(crate) fn selected_text(page: PageStateRef) -> Utf16String {
    focused_document(&page.page, None).map_or_else(Utf16String::default, |document| {
        clipboard::selected_text_of_document(on_main_thread(Vm::of_this_thread()), document.cell())
    })
}

/// Has the primary selection of the platform follow what the user selects in the page of `document`.
pub(crate) fn update_primary_selection(document: &NodeCell) {
    let page = PageState::of_document(&document_of(Vm::of_this_thread(), document));
    // SAFETY: The page is live.
    if !unsafe { web_page_enables_primary_paste(page.page()) } {
        return;
    }
    let text = selected_text(page);
    if !text.is_empty() {
        page.client.did_update_primary_selection(&text);
    }
}

pub(super) fn select_all(page: PageStateRef, only_document: Option<CrossProcessId>) {
    if let Some(document) = focused_document(&page.page, only_document) {
        key_input::select_all(on_main_thread(Vm::of_this_thread()), document.cell());
    }
}

pub(super) fn undo_or_redo(page: PageStateRef, only_document: Option<CrossProcessId>, action: HistoryAction) {
    if let Some(document) = focused_document(&page.page, only_document) {
        history::undo_or_redo(on_main_thread(Vm::of_this_thread()), document.cell(), action);
    }
}

/// Runs the paste action with content from the UI process: The system clipboard's contents for chrome-initiated paste, or
/// the primary selection's text for middle-click paste. So the paste clipboard event fires, and canceling suppresses the
/// insertion (as for a paste initiated with keyboard shortcut).
// INTEROP: For middle-click paste, Gecko and Blink also fire the paste event — with the event's clipboard data
//          reading from the primary selection.
pub(crate) fn paste(page: PageStateRef, only_document: Option<CrossProcessId>, content: ContentToPaste) {
    if let Some(document) = focused_document(&page.page, only_document) {
        clipboard_actions::paste(&document, content);
    }
}

pub(crate) fn set_marked_text(page: PageStateRef, text: &Utf16String) {
    if let Some(document) = focused_document(&page.page, None) {
        composition::set_marked_text(on_main_thread(Vm::of_this_thread()), document.cell(), text);
    }
}

pub(crate) fn commit_text(page: PageStateRef, text: &Utf16String, replacement_start: i32, replacement_length: i32) {
    if let Some(document) = focused_document(&page.page, None) {
        let cx = on_main_thread(Vm::of_this_thread());
        composition::commit_text(cx, document.cell(), text, replacement_start, replacement_length);
    }
}

pub(crate) fn unmark_text(page: PageStateRef) {
    if let Some(document) = focused_document(&page.page, None) {
        composition::finish(on_main_thread(Vm::of_this_thread()), document.cell());
    }
}

/// Tells the Browser what the input method needs to know now, so that the platform can place its overlays.
///
/// This is posted rather than an answer to a synchronous request from inside a text input callback of the UI. Blocking
/// there re-enters the run loop and can deadlock the message flow between input method server, UI and WebContent.
#[unsafe(no_mangle)]
pub extern "C" fn web_page_update_input_method_state(page: PageStateRef) {
    let Some(document) = focused_document(&page.page, None) else {
        page.client
            .did_update_input_method_state(None, InputMethodState::default());
        return;
    };
    let mut caret_rect = IntRect::default();
    // SAFETY: The page and the document are live.
    let has_caret = unsafe { web_page_caret_rect(page.page(), document.as_ptr(), &mut caret_rect) };
    let state = composition::input_method_state(on_main_thread(Vm::of_this_thread()), document.cell());
    page.client
        .did_update_input_method_state(has_caret.then_some(caret_rect), state);
}
