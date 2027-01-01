/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The documents whose relevant agent's event loop is the main thread's.

use core::cell::{Cell, RefCell};
use core::ffi::c_void;

use crate::dom::document::is_fully_active;
use crate::dom::node_core::{DocumentLoadingFlag, DocumentReadyState};
use crate::dom::node_ref::{NodeRef, RawNodeRef};
use crate::dom::rooted_nodes::with_rooted_nodes;
use crate::dom::weak_node::WeakNode;
use crate::fast_hash::FastSet;
use crate::html::navigable_container::container_of_node_navigable;
use crate::layout::release_rendering_while_hidden;
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

#[derive(Default)]
struct Documents {
    documents: RefCell<Vec<WeakNode>>,
    needs_sort: Cell<bool>,
}

thread_local! {
    /// Every document, which its finalizer removes.
    static DOCUMENTS: Documents = Documents::default();
}

pub(crate) fn register_document(document: NodeRef) {
    DOCUMENTS.with(|list| {
        list.documents.borrow_mut().push(WeakNode::new(document));
        list.needs_sort.set(true);
    });
}

/// Removes `document`, which is being finalized, and any other that died in the same collection.
pub(crate) fn unregister_document(document: NodeRef) {
    DOCUMENTS.with(|list| {
        list.documents
            .borrow_mut()
            .retain(|entry| entry.get().is_some_and(|entry| entry != document));
    });
}

pub(crate) fn node_navigable_changed() {
    DOCUMENTS.with(|list| list.needs_sort.set(true));
}

/// Runs `steps`, which make no document and collect no garbage, for each document, in the order of docs in
/// https://html.spec.whatwg.org/multipage/webappapis.html#update-the-rendering
pub(crate) fn for_each_document(_: &MainThread<'_>, mut steps: impl FnMut(NodeRef)) {
    DOCUMENTS.with(|list| {
        if list.needs_sort.take() {
            let documents: Vec<NodeRef> = list.documents.borrow().iter().filter_map(WeakNode::get).collect();
            *list.documents.borrow_mut() = sorted(&documents).into_iter().map(WeakNode::new).collect();
        }
        for document in list.documents.borrow().iter().filter_map(WeakNode::get) {
            steps(document);
        }
    });
}

fn sorted(documents: &[NodeRef]) -> Vec<NodeRef> {
    // https://html.spec.whatwg.org/multipage/webappapis.html#update-the-rendering step 3.2:
    // - Any Document B whose container document is A must be listed after A in the list.
    // - If there are two documents A and B that both have the same non-null container document
    //   C, then the order of A and B in the list must match the shadow-including tree order
    //   of their respective navigable containers in C's node tree.
    fn visit(document: NodeRef, unvisited: &mut FastSet<NodeRef>, sorted: &mut Vec<NodeRef>) {
        if !unvisited.remove(&document) {
            return;
        }
        if let Some(container) = container_of_node_navigable(document) {
            visit(container.document(), unvisited, sorted);
        }
        sorted.push(document);
    }
    let mut unvisited = documents.iter().copied().collect();
    let mut sorted = Vec::with_capacity(documents.len());
    for &document in documents {
        visit(document, &mut unvisited, &mut sorted);
    }
    sorted
}

/// Gives `receive` each document, in order. It must make no document and collect no garbage.
///
/// # Safety
///
/// `receive` must take `context`, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_for_each_document_of_event_loop(
    context: *mut c_void,
    receive: unsafe extern "C" fn(context: *mut c_void, document: RawNodeRef),
) {
    // SAFETY: Guaranteed by the caller.
    unsafe { for_each_document(&main_thread(), |document| receive(context, document)) };
}

/// Whether tasks that take a document to DOMContentLoaded may be ahead, before which its first layout would lay out
/// content that is about to change.
///
/// # Safety
///
/// The call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_a_document_loads_before_its_first_layout() -> bool {
    let mut any = false;
    // SAFETY: Guaranteed by the caller.
    for_each_document(&unsafe { main_thread() }, |document| {
        let core = document.document_core();
        any |= core.readiness() != DocumentReadyState::Complete
            && core.load_timing_info().dom_content_loaded_event_start_time == 0.0
            && !document.cpp_flags().has_layout_box()
            && !core.has_loading_flag(DocumentLoadingFlag::IsInitialAboutBlank)
            && is_fully_active(document);
    });
    any
}

/// Lets go of what the hidden documents were laid out and painted with.
///
/// # Safety
///
/// The call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_release_rendering_of_hidden_documents() {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    with_rooted_nodes(&mut main_thread, |main_thread, hidden_documents| {
        for_each_document(main_thread, |document| {
            let core = document.document_core();
            if core.is_hidden() && !core.is_decoded_svg() {
                hidden_documents.push(document);
            }
        });
        for &document in hidden_documents.as_slice() {
            release_rendering_while_hidden(main_thread, document);
        }
    });
}
