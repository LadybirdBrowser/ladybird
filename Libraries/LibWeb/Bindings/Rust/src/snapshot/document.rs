/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The document of a page. The navigation has made the one that the page is loaded into.

use core::ptr::NonNull;

use libjs_rust::api::snapshot::header;
use libsnapshot_rust::{AnyCell, Kind, Loader, Refusal, Snapshot, SnapshotInParts, Writer};
use libweb_rust::dom::bindings as dom_bindings;
use libweb_rust::dom::node_ref::NodeRef;
use libweb_rust::dom::page_snapshot::refuse_what_files_lack_of_node;
use libweb_rust::dom::page_snapshot::saved_document::DocumentHead;

use super::listeners::SavedListeners;
use super::nodes::{self, SavedTree};
use super::style_sheets::SavedStyleSheets;
use super::{PageLoader, PageWriter, SavedCell, Stage, kind_of};
use crate::bindings::world::on_main_thread;
use crate::content_security_policy::policy::document_has_policies;
use crate::html::custom_element_registry::registry_of;

pub(super) static DOCUMENT: Kind = kind_of::<SavedDocument>();

#[derive(Snapshot)]
struct SavedDocument {
    #[snapshot("document")]
    head: DocumentHead,
    #[snapshot("tree")]
    tree: SavedTree,
    #[snapshot("style sheets")]
    style_sheets: SavedStyleSheets,
    #[snapshot("listeners")]
    listeners: SavedListeners,
}

impl SavedCell for SavedDocument {
    const NAME: &'static str = "Document";
    type Cell = NodeRef;

    fn cell_from(cell: AnyCell) -> NodeRef {
        nodes::as_node(header(cell)).expect("rule_of() gives this kind to the document")
    }

    /// FIXME: The members that a DOM::Document has in C++ say nothing of themselves. Refuse those that script can tell.
    fn refuse_what_files_lack(document: NodeRef, page: &PageWriter<'_>, writer: &mut Writer<'_>) {
        refuse_what_files_lack_of_node(document, writer);
        if document_has_policies(&page.document) {
            writer.refuse("a Content Security Policy");
        }
        page.document.history_if_any().refuse_what_files_lack(writer);
        let registry = dom_bindings::look_up_a_custom_element_registry(on_main_thread(page.vm), document.cell());
        if let Some(registry) = registry {
            registry_of(registry).refuse_what_files_lack(writer);
        }
    }

    fn of(document: NodeRef, page: &PageWriter<'_>) -> Self {
        Self {
            head: DocumentHead::of(on_main_thread(page.vm), document.cell()),
            tree: SavedTree::of(document),
            style_sheets: SavedStyleSheets::of(page),
            listeners: SavedListeners::of(NonNull::from(document.cell()).cast()),
        }
    }

    fn make(loader: &mut Loader<'_>) -> Result<AnyCell, Refusal> {
        let document = nodes::cell_of(PageLoader::of(loader).document.cell());
        Ok(document.as_non_null().cast())
    }

    fn restore(self, document: NodeRef, page: &PageLoader<'_>) -> Result<(), Refusal> {
        let head = self.head;
        page.in_stage(Stage::BeforeInsertion, move |page| {
            head.restore(on_main_thread(page.vm), page.document.cell())
        });
        self.tree.restore(page, document);
        self.style_sheets.restore(page);
        self.listeners.restore(page, NonNull::from(document.cell()).cast());
        Ok(())
    }
}
