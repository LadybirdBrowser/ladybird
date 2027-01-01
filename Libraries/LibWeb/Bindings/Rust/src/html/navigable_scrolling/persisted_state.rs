/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Restoring the scroll position that a session history entry keeps.

use ak::Utf16String;
use libweb_rust::dom::bindings as dom_bindings;
use libweb_rust::dom::cssom_view;
use libweb_rust::dom::node::NodeCell;
use libweb_rust::dom::node_core::DocumentReadyState;
use libweb_rust::html::session_history_entry::{ScrollRestorationMode, SessionHistoryEntry};
use libwebcommon_rust::html::cross_process_id::CrossProcessId;

use super::{CompositorScrollRequest, NavigableScrolling, on_main_thread, scrolling_of_document};
use crate::html::navigable::CppNavigable;
use crate::html::navigation::navigation_of_node;

/// The entry whose persisted state is restored again once its document has loaded, as the document may not have been
/// tall enough before.
pub(super) struct PendingRestoration {
    document_id: i64,
    document_state_id: CrossProcessId,
    navigation_api_key: Utf16String,
}

/// https://html.spec.whatwg.org/multipage/browsing-the-web.html#restore-persisted-user-state
/// https://wicg.github.io/scroll-to-text-fragment/#restricting-scroll-on-load
pub(crate) fn restore_persisted_state(document: &NodeCell, entry: &SessionHistoryEntry, suppress_scrolling: bool) {
    // OPTIMIZATION: Without a scroll position there is nothing to restore, so this makes no cell for the scrolls.
    //               Another entry that still waits for its document stays so, and is only restored if it is the
    //               active entry again by then.
    if entry.viewport_scroll_position().is_none() {
        return;
    }
    if let Some(scrolling) = scrolling_of_document(document) {
        let _call_in = scrolling.call_in();
        scrolling.restore_persisted_state(entry, suppress_scrolling);
    }
}

/// Has the persisted state of `entry`, whose document is `document`, restored again once the document has loaded.
pub(crate) fn restore_persisted_state_again_after_load(document: &NodeCell, entry: &SessionHistoryEntry) {
    if dom_bindings::document_ready_state(on_main_thread(), document) == DocumentReadyState::Complete
        || entry.scroll_restoration_mode() != ScrollRestorationMode::Auto
        || entry.viewport_scroll_position().is_none()
    {
        return;
    }
    if let Some(document_state) = entry.document_state()
        && let Some(scrolling) = scrolling_of_document(document)
    {
        scrolling.state.borrow_mut().pending_restoration = Some(PendingRestoration {
            document_id: cssom_view::unique_id_of(on_main_thread(), document),
            document_state_id: document_state.cross_process_id(),
            navigation_api_key: entry.navigation_api_key(),
        });
    }
}

/// https://html.spec.whatwg.org/multipage/browsing-the-web.html#restore-scroll-position-data
pub(crate) fn restore_scroll_position_data(document: &NodeCell, entry: &SessionHistoryEntry) {
    if let Some(scrolling) = scrolling_of_document(document) {
        let _call_in = scrolling.call_in();
        scrolling.restore_scroll_position_data(entry);
    }
}

impl NavigableScrolling {
    fn restore_persisted_state(&self, entry: &SessionHistoryEntry, suppress_scrolling: bool) {
        self.state.borrow_mut().pending_restoration = None;

        // 1. If entry's scroll restoration mode is "auto", suppressScrolling is false, and entry's
        //    document's relevant global object's navigation API's suppress normal scroll restoration
        //    during ongoing navigation is false, then restore scroll position data given entry.
        if entry.scroll_restoration_mode() == ScrollRestorationMode::Auto
            && !suppress_scrolling
            && let Some(document) = self.active_document()
            && !navigation_of_node(self.vm(), document.node())
                .suppress_normal_scroll_restoration_during_ongoing_navigation()
        {
            self.restore_scroll_position_data(entry);
        }

        // FIXME: 2. Optionally, update other aspects of entry's document and its rendering, for instance values of form
        //        fields, that the user agent had previously recorded in entry's persisted user state.
    }

    fn restore_scroll_position_data(&self, entry: &SessionHistoryEntry) {
        let (Some(offset), Some(document)) = (entry.viewport_scroll_position(), self.active_document()) else {
            return;
        };

        // FIXME: If the document has been scrolled by the user, return.
        let offset = cssom_view::clamp_to_viewport_scroll_range(on_main_thread(), document.node(), offset.into());
        self.store_scroll_offset(
            document.viewport_id(),
            offset,
            CompositorScrollRequest::ProgrammaticJumpEvenIfUnmoved,
        );
    }

    /// Restores the persisted state that waited for `document` to load, if its entry still is the active one.
    pub(super) fn restore_pending_persisted_state(&self, document: &NodeCell) {
        let document_id = cssom_view::unique_id_of(on_main_thread(), document);
        let Some(pending) =
            (self.state.borrow_mut().pending_restoration).take_if(|pending| pending.document_id == document_id)
        else {
            return;
        };
        // SAFETY: The navigable is live.
        let navigable = unsafe { CppNavigable::from_raw(self.navigable()) };
        let Some(entry) = navigable.active_session_history_entry() else {
            return;
        };
        if entry.navigation_api_key() == pending.navigation_api_key
            && entry
                .document_state()
                .is_some_and(|document_state| document_state.cross_process_id() == pending.document_state_id)
        {
            self.restore_persisted_state(&entry, false);
        }
    }
}
