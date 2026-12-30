/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the Rust bindings do for navigables and their containers. The bindings depend on this crate, and so register
//! it.

use core::ptr::NonNull;
use std::sync::OnceLock;

use liburl_rust::Url;

use super::navigable::LocalNavigableRef;
use crate::dom::node::NodeCell;
use crate::stage::MainThread;

pub struct NavigationHooks {
    /// Creates a new browsing context and document given the node document of the embedder, the embedder and the group
    /// of its top-level browsing context. Returns the document, which keeps the browsing context.
    pub create_a_new_browsing_context_and_document: fn(embedder: &NodeCell) -> NonNull<NodeCell>,
    /// Can run script.
    /// https://html.spec.whatwg.org/multipage/nav-history-apis.html#inform-the-navigation-api-about-aborting-navigation
    pub inform_the_navigation_api_about_aborting_navigation: fn(LocalNavigableRef),
    /// Performs the URL and history update steps for a document whose container was just inserted.
    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#url-and-history-update-steps
    pub perform_url_and_history_update_steps_of_creation: fn(document: &NodeCell, &Url),
    /// Can run script.
    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#reload
    pub reload: fn(LocalNavigableRef),
    /// Whether the navigable has an active window, and that has transient activation.
    /// https://html.spec.whatwg.org/multipage/interaction.html#transient-activation
    pub active_window_has_transient_activation: fn(LocalNavigableRef) -> bool,
    /// https://html.spec.whatwg.org/multipage/interaction.html#consume-user-activation
    pub consume_user_activation_of_active_window: fn(LocalNavigableRef),
}

static HOOKS: OnceLock<NavigationHooks> = OnceLock::new();

/// What the bindings do for navigables. Some of the hooks can run script, so nothing borrowed from the tree may be held
/// across a call.
pub(crate) fn hooks(_main_thread: &mut MainThread<'_>) -> &'static NavigationHooks {
    HOOKS
        .get()
        .expect("the bindings register the navigation hooks before any navigable exists")
}

/// Registers what the bindings do for navigables, which each agent does as it starts. All of them register the same
/// hooks, of which the first stay.
pub fn register_navigation_hooks(hooks: NavigationHooks) {
    HOOKS.get_or_init(|| hooks);
}
