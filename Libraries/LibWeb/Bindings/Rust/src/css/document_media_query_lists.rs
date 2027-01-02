/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The media query lists of a document, and the steps of the rendering update that evaluate them.

use core::cell::{Cell, RefCell};
use core::ptr::NonNull;

use libjs_rust::api::{EmbedderCell, EmbedderClass, EmbedderValue, Gc, GcWeak, Trace, Visitor, Vm};
use libweb_rust::dom::bindings::OnMainThread;
use libweb_rust::dom::cssom_view::{media_query_lists, set_media_query_lists, set_needs_media_query_list_evaluation};
use libweb_rust::dom::node::NodeCell;
use libweb_rust::environment_changes::{begin_evaluation_of_media_query_lists, evaluate_media_rules_if_needed};
use libweb_rust::html::html_image_element::images_did_evaluate_media_queries;

use super::media_query_list::MediaQueryList;
use crate::bindings::cpp_cell::{LentCppCell, cpp_class};
use crate::bindings::interface::{Ref, Wrapped};
use crate::bindings::world::on_main_thread;
use crate::dom::document::CppDocument;
use crate::html::favicon::{FaviconChangeCause, update_favicon};

/// The MediaQueryLists of a document, in the order they were created, as references that do not keep them alive. The
/// document holds this cell.
#[derive(Default)]
struct DocumentMediaQueryLists {
    lists: RefCell<Vec<GcWeak<EmbedderCell<Wrapped<MediaQueryList>>>>>,
    /// Whether the lists are being evaluated, which a change listener can add to but must not compact.
    is_evaluating: Cell<bool>,
}

// SAFETY: Visits the lists that must stay alive, by value, as only the weak references name them. Nothing changes the
//         lists while the collector runs.
unsafe impl Trace for DocumentMediaQueryLists {
    fn trace(&self, visitor: &mut Visitor) {
        // A MediaQueryList with change listeners must outlive its last script reference to receive change events.
        for list in self.lists.borrow().iter().filter_map(GcWeak::get) {
            if list.has_change_listener() {
                visitor.visit(list);
            }
        }
    }
}

static DOCUMENT_MEDIA_QUERY_LISTS_CLASS: EmbedderClass<DocumentMediaQueryLists> =
    // NB: Tracing the lists reads the event listener list of each, which belongs to the main thread.
    EmbedderClass::new("DocumentMediaQueryLists").traced_on_owner_thread_only();

impl EmbedderValue for DocumentMediaQueryLists {
    const CLASS: &'static EmbedderClass<Self> = &DOCUMENT_MEDIA_QUERY_LISTS_CLASS;
}

fn lists_of(cx: impl OnMainThread, document: &NodeCell) -> Option<Gc<EmbedderCell<DocumentMediaQueryLists>>> {
    // SAFETY: The document holds a live cell of the class, or none.
    media_query_lists(cx, document).map(|lists| unsafe { Gc::from_non_null(lists.cast()) })
}

pub(crate) fn has_live_media_query_list(cx: impl OnMainThread, document: &NodeCell) -> bool {
    lists_of(cx, document).is_some_and(|document_lists| {
        let lists = document_lists.lists.borrow();
        lists.iter().any(|list| list.get().is_some())
    })
}

pub(super) fn add_media_query_list(vm: &Vm, cx: impl OnMainThread, document: &NodeCell, list: Ref<MediaQueryList>) {
    let document_lists = lists_of(cx, document).unwrap_or_else(|| {
        let lists = DOCUMENT_MEDIA_QUERY_LISTS_CLASS.allocate(vm, |_| DocumentMediaQueryLists::default());
        let cell = NonNull::new(lists.as_ptr().cast()).expect("the lists have a cell");
        set_media_query_lists(cx, document, cell);
        lists
    });
    let list = GcWeak::new(vm.heap(), list);
    let mut lists = document_lists.lists.borrow_mut();
    // NB: A list that was collected leaves an entry that only the next evaluation of the lists removes, which a document
    //     that gets no rendering updates never runs. Remove them before the vector grows, and leave it at least half
    //     empty, so that this takes constant time per list on average. A change listener that runs while the lists are
    //     evaluated only appends, as the evaluation walks the vector by index.
    if !document_lists.is_evaluating.get() && lists.len() == lists.capacity() {
        lists.retain(|list| list.get().is_some());
        let length = lists.len();
        lists.reserve(length);
    }
    lists.push(list);
    set_needs_media_query_list_evaluation(cx, document);
}

// https://drafts.csswg.org/cssom-view/#evaluate-media-queries-and-report-changes
pub(crate) fn evaluate_media_queries_and_report_changes(vm: &Vm, document: &CppDocument) {
    let cx = on_main_thread(vm);
    if begin_evaluation_of_media_query_lists(cx, document.cell()) {
        update_favicon(vm, document, FaviconChangeCause::MediaQuery);
        evaluate_media_query_lists(vm, document.cell());
        images_did_evaluate_media_queries(cx, document.cell());
    }

    // Also not in the spec, but this is as good a place as any to evaluate @media rules!
    evaluate_media_rules_if_needed(cx, document.cell());
}

#[unsafe(no_mangle)]
pub extern "C" fn web_media_query_lists_evaluate_and_report_changes(document: &LentCppCell<cpp_class::Document>) {
    evaluate_media_queries_and_report_changes(document.vm(), &CppDocument::from_lent(document));
}

fn evaluate_media_query_lists(vm: &Vm, document: &NodeCell) {
    let Some(document_lists) = lists_of(on_main_thread(vm), document) else {
        return;
    };

    // NOTE: Not in the spec, but we take this opportunity to prune null WeakPtrs.
    if !document_lists.is_evaluating.get() {
        document_lists.lists.borrow_mut().retain(|list| list.get().is_some());
    }

    // 1. For each MediaQueryList object target that has doc as its document,
    //    in the order they were created, oldest first, run these substeps:
    let was_evaluating = document_lists.is_evaluating.replace(true);
    let mut index = 0;
    loop {
        // NB: A change listener can add to the lists.
        let Some(list) = document_lists.lists.borrow().get(index).cloned() else {
            break;
        };
        if let Some(list) = list.get() {
            list.evaluate_and_report_change(vm);
        }
        index += 1;
    }
    document_lists.is_evaluating.set(was_evaluating);
}
