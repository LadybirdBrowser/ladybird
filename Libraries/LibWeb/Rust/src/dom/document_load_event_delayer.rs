/*
 * Copyright (c) 2021, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What delays the load event of a document,
//! https://html.spec.whatwg.org/multipage/parsing.html#delay-the-load-event

use core::ptr::NonNull;

use super::bindings::{OnMainThread, node};
use super::node::NodeCell;
use super::node_core::DocumentLifecycleFlag;
use super::node_ref::{NodeRef, RawNodeRef};
use super::rendering_pending::{
    RenderingPendingReason, number_of_pending_style_sheet_requests_changed, set_rendering_pending,
};
use crate::dom::weak_node::WeakNode;
use crate::html::navigable_container;
use crate::html::script::web_dom_document_schedule_html_parser_end_check;

unsafe extern "C" {
    pub(super) fn web_dom_document_report_navigable_state_to_remote_container(document: RawNodeRef);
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

    pub fn for_style_sheet_import(cx: impl OnMainThread, document: &NodeCell) -> Self {
        Self::for_style_sheet_request(node(cx, document))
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
    set_rendering_pending(
        document,
        RenderingPendingReason::LoadEventDelayers,
        number.get() as usize,
    );
    // SAFETY: The document is live.
    unsafe {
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
    set_rendering_pending(
        document,
        RenderingPendingReason::LoadEventDelayers,
        number.get() as usize,
    );
    // SAFETY: The document is live.
    unsafe { web_dom_document_schedule_html_parser_end_check(document.cell().into()) };
}

fn increment_number_of_pending_style_sheet_requests(document: NodeRef) {
    let number = document.document_core().number_of_pending_style_sheet_requests();
    number.set(number.get() + 1);
    number_of_pending_style_sheet_requests_changed(document, number.get());
}

fn decrement_number_of_pending_style_sheet_requests(document: NodeRef) {
    let number = document.document_core().number_of_pending_style_sheet_requests();
    number.set(
        number
            .get()
            .checked_sub(1)
            .expect("the document has a pending style sheet request"),
    );
    number_of_pending_style_sheet_requests_changed(document, number.get());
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

#[cfg(test)]
mod ffi_test_stubs {
    use super::{RawNodeRef, RenderingPendingReason};

    #[unsafe(no_mangle)]
    extern "C" fn web_dom_document_set_rendering_pending(_: RawNodeRef, _: RenderingPendingReason, _: usize) {}

    #[unsafe(no_mangle)]
    extern "C" fn web_dom_document_request_rendering_update(_: RawNodeRef) {}

    #[unsafe(no_mangle)]
    extern "C" fn web_dom_document_report_navigable_state_to_remote_container(_: RawNodeRef) {}
}
