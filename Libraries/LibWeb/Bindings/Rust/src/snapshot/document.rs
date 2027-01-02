/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The document of a page. The navigation has made the one that the page is loaded into.

use core::ffi::{CStr, c_char, c_void};
use core::ptr::NonNull;

use libcompositing_rust::css_pixels::{CssPixels, FfiCssPixelSize};
use libjs_rust::api::snapshot::header;
use libsnapshot_rust::{AnyCell, Kind, Loader, Refusal, Snapshot, SnapshotInParts, Writer};
use libweb_rust::dom::bindings as dom_bindings;
use libweb_rust::dom::node_ref::NodeRef;
use libweb_rust::dom::page_snapshot::refuse_what_files_lack_of_node;
use libweb_rust::dom::page_snapshot::saved_document::{
    DocumentHead, DocumentTimes, MonotonicClock, has_box_at_fallback_position, has_last_remembered_size,
    has_random_style, is_scrolled, lay_out_loaded_page,
};
use libweb_rust::dom::page_snapshot::saved_style_element::refuse_style_sheets_without_their_text;
use libweb_rust::html::meta::referrer_policy_follows_from_meta_elements;

use super::listeners::SavedListeners;
use super::nodes::{self, SavedTree};
use super::{PageLoader, PageWriter, SavedCell, Stage, kind_of};
use crate::bindings::world::on_main_thread;
use crate::content_security_policy::policy::document_has_policies;
use crate::css::document_media_query_lists::has_live_media_query_list;
use crate::html::custom_element_registry::registry_of;
use crate::html::preload_entry::refuse_preloaded_resources;
use crate::html::shared_responses::refuse_responses_that_requests_wait_for;
use crate::html::timers::unsafe_shared_current_time;
use crate::navigation_timing::performance_timing::estimated_monotonic_time_of_the_unix_epoch;
use crate::page::unfinished_work::refuse_unfinished_work;

unsafe extern "C" {
    fn web_dom_document_what_no_file_has(document: *mut c_void) -> *const c_char;
    /// Gives the window of the document the size, and writes the size that it had.
    fn web_html_exchange_viewport_size(document: *mut c_void, size: &mut FfiCssPixelSize);
}

pub(super) static DOCUMENT: Kind = kind_of::<SavedDocument>();

#[derive(Snapshot)]
struct SavedDocument {
    #[snapshot("document")]
    head: DocumentHead,
    #[snapshot("times")]
    times: DocumentTimes,
    /// The page hears if this has changed while it was in its file.
    #[snapshot("had system focus")]
    had_system_focus: bool,
    #[snapshot("tree")]
    tree: SavedTree,
    #[snapshot("listeners")]
    listeners: SavedListeners,
}

fn clock() -> MonotonicClock {
    MonotonicClock {
        now: unsafe_shared_current_time(),
        unix_epoch: estimated_monotonic_time_of_the_unix_epoch(),
    }
}

impl SavedCell for SavedDocument {
    const NAME: &'static str = "Document";
    type Cell = NodeRef;

    fn cell_from(cell: AnyCell) -> NodeRef {
        nodes::as_node(header(cell)).expect("rule_of() gives this kind to the document")
    }

    fn refuse_what_files_lack(document: NodeRef, page: &PageWriter<'_>, writer: &mut Writer<'_>) {
        let cx = on_main_thread(page.vm);
        refuse_unfinished_work(page.vm, writer, &page.document);
        refuse_what_files_lack_of_node(document, writer);
        // SAFETY: The document is live, and the answer is a literal.
        unsafe {
            let refused = web_dom_document_what_no_file_has(page.document.as_ptr());
            if !refused.is_null() {
                writer.refuse(CStr::from_ptr(refused).to_string_lossy());
            }
        }
        if document_has_policies(&page.document) {
            writer.refuse("a Content Security Policy");
        }
        let referrer_policy = page.document.policy_container().referrer_policy();
        if !referrer_policy_follows_from_meta_elements(cx, document.cell(), referrer_policy) {
            writer.refuse("a referrer policy that the meta elements don't give again");
        }
        if is_scrolled(cx, document.cell()) {
            writer.refuse("a page that is scrolled");
        }
        if has_random_style(cx, document.cell()) {
            writer.refuse("a value of random() in a style");
        }
        if has_last_remembered_size(cx, document.cell()) {
            writer.refuse("a size that an element remembers for contain-intrinsic-size: auto");
        }
        if has_box_at_fallback_position(cx, document.cell()) {
            writer.refuse("a box at a fallback position of position-try-fallbacks");
        }
        if has_live_media_query_list(cx, document.cell()) {
            writer.refuse("a MediaQueryList");
        }
        refuse_style_sheets_without_their_text(cx, document.cell(), writer);
        page.document.font_computer().refuse_what_files_lack(writer);
        page.document.history_if_any().refuse_what_files_lack(writer);
        refuse_preloaded_resources(&page.document, writer);
        refuse_responses_that_requests_wait_for(&page.document, writer);
        let registry = dom_bindings::look_up_a_custom_element_registry(on_main_thread(page.vm), document.cell());
        if let Some(registry) = registry {
            registry_of(registry).refuse_what_files_lack(writer);
        }
    }

    fn of(document: NodeRef, page: &PageWriter<'_>) -> Self {
        Self {
            head: DocumentHead::of(on_main_thread(page.vm), document.cell()),
            times: DocumentTimes::of(on_main_thread(page.vm), document.cell(), clock()),
            had_system_focus: page.document.page().had_system_focus_when_frozen(),
            tree: SavedTree::of(document),
            listeners: SavedListeners::of(NonNull::from(document.cell()).cast()),
        }
    }

    fn make(loader: &mut Loader<'_>) -> Result<AnyCell, Refusal> {
        let document = nodes::cell_of(PageLoader::of(loader).document.cell());
        Ok(document.as_non_null().cast())
    }

    fn restore(self, document: NodeRef, page: &PageLoader<'_>) -> Result<(), Refusal> {
        let Self { head, times, .. } = self;
        let (width, height) = head.viewport_size;
        page.viewport_size_of_styles.set(FfiCssPixelSize {
            width: CssPixels::from_raw(width),
            height: CssPixels::from_raw(height),
        });
        page.document
            .page()
            .set_had_system_focus_when_frozen(self.had_system_focus);
        page.in_stage(Stage::BeforeInsertion, move |page| {
            let (cx, document) = (on_main_thread(page.vm), page.document.cell());
            head.restore(cx, document)?;
            times.restore(cx, document, clock())?;
            // NB: The elements give the document its style sheets in the same stage, so this waits until they are done.
            page.in_stage(Stage::StyleSheets, |page| {
                page.in_stage(Stage::StyleSheets, |page| {
                    head.restore_preferred_css_style_sheet_set_name(on_main_thread(page.vm), page.document.cell());
                    Ok(())
                });
                Ok(())
            });
            Ok(())
        });
        self.tree.restore(page, document);
        self.listeners.restore(page, NonNull::from(document.cell()).cast());
        Ok(())
    }
}

/// Gives the elements of the loaded page the styles and the boxes that they had. If the window has another size by now,
/// they change from these as they do in any window that is resized.
pub(super) fn lay_out(page: &PageLoader<'_>) {
    let mut size = page.viewport_size_of_styles.get();
    // SAFETY: The document is live and the active one of its navigable.
    unsafe { web_html_exchange_viewport_size(page.document.as_ptr(), &mut size) };
    lay_out_loaded_page(on_main_thread(page.vm), page.document.cell());
    // SAFETY: As above.
    unsafe { web_html_exchange_viewport_size(page.document.as_ptr(), &mut size) };
}
