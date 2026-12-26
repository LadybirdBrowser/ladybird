/*
 * Copyright (c) 2021, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What delays the load event of a document,
//! https://html.spec.whatwg.org/multipage/parsing.html#delay-the-load-event

use crate::dom::entry_node::EntryNode;
use core::ptr::NonNull;

use super::node::NodeCell;
use super::node_core::DocumentLifecycleFlag;
use super::node_ref::{NodeRef, RawNodeRef};
use crate::editing::document_editing::WeakNode;
use crate::html::navigable_container;
use crate::html::script::web_dom_document_schedule_html_parser_end_check;

unsafe extern "C" {
    fn web_dom_document_did_change_number_of_things_delaying_the_load_event(document: RawNodeRef, number: usize);
    pub(super) fn web_dom_document_report_navigable_state_to_remote_container(document: RawNodeRef);
    fn web_dom_document_did_change_number_of_pending_style_sheet_requests(document: RawNodeRef);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DocumentLoadEventDelayerReason {
    Other,
    StyleSheetRequest,
}

/// Delays the load event of a document for as long as it lives.
pub struct DocumentLoadEventDelayer {
    document: WeakNode,
    reason: DocumentLoadEventDelayerReason,
}

impl DocumentLoadEventDelayer {
    pub(crate) fn new(document: NodeRef) -> Self {
        start_delaying_the_load_event(document);
        Self {
            document: WeakNode::new(document),
            reason: DocumentLoadEventDelayerReason::Other,
        }
    }

    pub(crate) fn for_style_sheet_request(document: NodeRef) -> Self {
        start_delaying_the_load_event(document);
        increment_number_of_pending_style_sheet_requests(document);
        Self {
            document: WeakNode::new(document),
            reason: DocumentLoadEventDelayerReason::StyleSheetRequest,
        }
    }

    /// # Safety
    ///
    /// `document` must be a live document, and the call must be made on the main thread.
    pub unsafe fn for_document_cell(document: NonNull<NodeCell>) -> Self {
        // SAFETY: Guaranteed by the caller.
        Self::new(unsafe { NodeRef::from_cell_unchecked(document) })
    }
}

impl Drop for DocumentLoadEventDelayer {
    fn drop(&mut self) {
        if let Some(document) = self.document.get()
            && !document
                .document_core()
                .has_lifecycle_flag(DocumentLifecycleFlag::HasBeenDestroyed)
        {
            if self.reason == DocumentLoadEventDelayerReason::StyleSheetRequest {
                decrement_number_of_pending_style_sheet_requests(document);
            }
            stop_delaying_the_load_event(document);
        }
    }
}

fn start_delaying_the_load_event(document: NodeRef) {
    let number = document.document_core().number_of_things_delaying_the_load_event();
    number.set(number.get() + 1);
    // SAFETY: The document is live.
    unsafe {
        web_dom_document_did_change_number_of_things_delaying_the_load_event(document, number.get() as usize);

        // NB: The container of this document, which can live in another process, may have to wait again.
        web_dom_document_report_navigable_state_to_remote_container(document);
        web_dom_document_schedule_html_parser_end_check(document.cell().into());
    }
}

fn stop_delaying_the_load_event(document: NodeRef) {
    let number = document.document_core().number_of_things_delaying_the_load_event();
    number.set(
        number
            .get()
            .checked_sub(1)
            .expect("something delays the load event of the document"),
    );
    // SAFETY: The document is live.
    unsafe {
        web_dom_document_did_change_number_of_things_delaying_the_load_event(document, number.get() as usize);
        web_dom_document_schedule_html_parser_end_check(document.cell().into());
    }
}

fn increment_number_of_pending_style_sheet_requests(document: NodeRef) {
    let number = document.document_core().number_of_pending_style_sheet_requests();
    number.set(number.get() + 1);
    // SAFETY: The document is live.
    unsafe { web_dom_document_did_change_number_of_pending_style_sheet_requests(document) };
}

fn decrement_number_of_pending_style_sheet_requests(document: NodeRef) {
    let number = document.document_core().number_of_pending_style_sheet_requests();
    number.set(
        number
            .get()
            .checked_sub(1)
            .expect("the document has a pending style sheet request"),
    );
    // SAFETY: The document is live.
    unsafe { web_dom_document_did_change_number_of_pending_style_sheet_requests(document) };
}

/// https://html.spec.whatwg.org/multipage/parsing.html#delay-the-load-event
pub(crate) fn anything_is_delaying_the_load_event(document: NodeRef) -> bool {
    if document
        .document_core()
        .number_of_things_delaying_the_load_event()
        .get()
        > 0
    {
        return true;
    }

    // NB: The containers of a remote navigable's descendants live in its process.
    if navigable_container::any_navigable_container(|container| {
        container.document() == document
            && container.is_connected()
            && navigable_container::currently_delays_the_load_event(container)
    }) {
        return true;
    }

    // FIXME: Track down anything else that is supposed to delay the load event.

    false
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_document_start_delaying_the_load_event(document: EntryNode<'_>) {
    let (_, document) = document.enter();
    start_delaying_the_load_event(document);
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_document_stop_delaying_the_load_event(document: EntryNode<'_>) {
    let (_, document) = document.enter();
    stop_delaying_the_load_event(document);
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_document_increment_number_of_pending_style_sheet_requests(document: EntryNode<'_>) {
    let (_, document) = document.enter();
    increment_number_of_pending_style_sheet_requests(document);
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_document_decrement_number_of_pending_style_sheet_requests(document: EntryNode<'_>) {
    let (_, document) = document.enter();
    decrement_number_of_pending_style_sheet_requests(document);
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_document_anything_is_delaying_the_load_event(document: EntryNode<'_>) -> bool {
    let (_, document) = document.enter();
    anything_is_delaying_the_load_event(document)
}

#[cfg(test)]
mod ffi_test_stubs {
    use super::RawNodeRef;

    #[unsafe(no_mangle)]
    extern "C" fn web_dom_document_did_change_number_of_things_delaying_the_load_event(_: RawNodeRef, _: usize) {}

    #[unsafe(no_mangle)]
    extern "C" fn web_dom_document_report_navigable_state_to_remote_container(_: RawNodeRef) {}

    #[unsafe(no_mangle)]
    extern "C" fn web_dom_document_did_change_number_of_pending_style_sheet_requests(_: RawNodeRef) {}
}
