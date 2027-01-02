/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What a page waits for, or is in the middle of, that no object of it leads to. The page would never hear of it after it
//! was saved and loaded, so it is not saved.

use core::ffi::c_void;

use ak::Span;
use libjs_rust::api::Vm;
use libsnapshot_rust::Writer;
use libweb_rust::dom::bindings as dom_bindings;

use crate::bindings::global_object::CppWindow;
use crate::bindings::realm_data::realm_data;
use crate::bindings::world::on_main_thread;
use crate::dom::document::CppDocument;
use crate::html::animation_frame_callbacks::has_animation_frame_callbacks;
use crate::page::state::PageState;
use crate::request_idle_callback::idle_callbacks::has_idle_callbacks;

/// Takes what is under way, which is lent for the call.
type OnUnfinishedWork = unsafe extern "C" fn(context: *mut c_void, what: Span<'_, u8>, is_over_soon: bool);

unsafe extern "C" {
    /// Calls back with what only C++ knows of. Defined in Page/PageSnapshot.cpp.
    fn web_page_for_each_unfinished_work(document: *mut c_void, context: *mut c_void, callback: OnUnfinishedWork);
}

fn refuse_unfinished_work_of_window(vm: &Vm, writer: &mut Writer<'_>, window: &CppWindow) {
    // NB: The page was frozen before any of these could run, and goes on for them only if it is not saved.
    if has_animation_frame_callbacks(window) {
        writer.refuse("an animation frame callback");
    }
    if has_idle_callbacks(vm, window) {
        writer.refuse("an idle callback");
    }

    let data = realm_data(vm, window.realm());
    if !data.about_to_be_notified_rejected_promises.borrow().is_empty() {
        writer.refuse_for_now("a rejected promise that is still to be reported");
    }
    let has_reported_promises = data
        .outstanding_rejected_promises_weak_set
        .borrow()
        .iter()
        .any(|promise| promise.get().is_some());
    if has_reported_promises {
        writer.refuse("a rejected promise that script can still handle");
    }
}

/// Refuses the page of the document for everything of this sort.
pub(crate) fn refuse_unfinished_work(vm: &Vm, writer: &mut Writer<'_>, document: &CppDocument) {
    unsafe extern "C" fn refuse(writer: *mut c_void, what: Span<'_, u8>, is_over_soon: bool) {
        // SAFETY: LibWeb passes the writer below on.
        let writer = unsafe { &mut *writer.cast::<Writer<'_>>() };
        let what = String::from_utf8_lossy(what.as_slice());
        match is_over_soon {
            true => writer.refuse_for_now(what),
            false => writer.refuse(what),
        }
    }
    // SAFETY: The document is live, and the writer outlives the call.
    unsafe { web_page_for_each_unfinished_work(document.as_ptr(), core::ptr::from_mut(writer).cast(), refuse) };

    PageState::of_document(document).refuse_what_files_lack(writer);
    if document.active_view_transition().is_some() {
        writer.refuse("a view transition");
    }
    if dom_bindings::document_has_scheduled_refresh(on_main_thread(vm), document.cell()) {
        writer.refuse("a refresh of the page that is still to come");
    }
    if let Some(window) = document.window() {
        refuse_unfinished_work_of_window(vm, writer, &window);
    }
}
