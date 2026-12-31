/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the Rust bindings do for navigables and their containers.

use core::ptr::NonNull;
use std::rc::Rc;

use ak::Utf16String;
use liburl_rust::Url;
use libwebcommon_rust::html::cross_process_id::CrossProcessId;

use super::navigable::{LocalNavigableRef, UserNavigationInvolvement};
use super::session_history_entry::SessionHistoryEntry;
use crate::bindings_hooks::bindings_hooks;
use crate::dom::node::NodeCell;
use crate::stage::{MainThread, ScriptHook};

type FireATraverseNavigateEvent =
    fn(document: &NodeCell, Rc<SessionHistoryEntry>, UserNavigationInvolvement, CrossProcessId) -> bool;
type FireADownloadRequestNavigateEvent =
    fn(source_element: &NodeCell, destination_url: &Url, UserNavigationInvolvement, filename: Utf16String) -> bool;

/// Only a ScriptHook can run script, or update style or layout.
pub struct NavigationHooks {
    /// Creates a new browsing context and document given the node document of the embedder, the embedder and the group
    /// of its top-level browsing context. Returns the document, which keeps the browsing context.
    pub create_a_new_browsing_context_and_document: ScriptHook<fn(embedder: &NodeCell) -> NonNull<NodeCell>>,
    /// Can run script.
    /// https://html.spec.whatwg.org/multipage/nav-history-apis.html#inform-the-navigation-api-about-aborting-navigation
    pub inform_the_navigation_api_about_aborting_navigation: ScriptHook<fn(LocalNavigableRef)>,
    /// Performs the URL and history update steps for a document whose container was just inserted.
    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#url-and-history-update-steps
    pub perform_url_and_history_update_steps_of_creation: ScriptHook<fn(document: &NodeCell, &Url)>,
    /// Fires a traverse navigate event at the navigation API of the window of a document, for the check with the ID.
    /// Can run script.
    /// https://html.spec.whatwg.org/multipage/nav-history-apis.html#fire-a-traverse-navigate-event
    pub fire_a_traverse_navigate_event: ScriptHook<FireATraverseNavigateEvent>,
    /// Fires a download request navigate event at the navigation API of the relevant global object of an element, and
    /// answers whether to continue. Can run script.
    /// https://html.spec.whatwg.org/multipage/nav-history-apis.html#fire-a-download-request-navigate-event
    pub fire_a_download_request_navigate_event: ScriptHook<FireADownloadRequestNavigateEvent>,
    /// Sets the focus changed during ongoing navigation flag of the navigation API of the relevant global object of a
    /// node.
    /// https://html.spec.whatwg.org/multipage/nav-history-apis.html#focus-changed-during-ongoing-navigation
    pub set_focus_changed_during_ongoing_navigation: fn(node: &NodeCell, value: bool),
    /// Can run script.
    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#reload
    pub reload: ScriptHook<fn(LocalNavigableRef)>,
}

/// What the bindings do for navigables. Some of the hooks can run script, so nothing borrowed from the tree may be held
/// across a call.
pub(crate) fn hooks(_main_thread: &mut MainThread<'_>) -> &'static NavigationHooks {
    &bindings_hooks().navigation
}
