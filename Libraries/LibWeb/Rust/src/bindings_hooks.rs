/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the Rust bindings do for this crate. The bindings depend on this crate, so this crate calls them through a
//! table of functions that they register.

use std::sync::OnceLock;

use crate::dom::dispatch::EventHooks;
use crate::dom::document_highlights::HighlightRegistryOps;
use crate::dom::mutation_observers::MutationObserverHooks;
use crate::dom::node_object_hooks::NodeObjectHooks;
use crate::dom::promise::PromiseHooks;
use crate::dom::scroll_hooks::ScrollHooks;
use crate::html::close_watcher::CloseWatcherScriptOps;
use crate::html::custom_element_registry::CustomElementHooks;
use crate::html::file_input::FileListOps;
use crate::html::form_submission::EntryListOps;
use crate::html::image_hooks::ImageHooks;
use crate::html::media_data::MediaElementOps;
use crate::html::navigation_hooks::NavigationHooks;
use crate::page::PageHooks;

pub struct BindingsHooks {
    pub close_watchers: CloseWatcherScriptOps,
    pub custom_elements: CustomElementHooks,
    pub events: EventHooks,
    pub file_lists: FileListOps,
    pub form_submission: EntryListOps,
    pub highlight_registries: HighlightRegistryOps,
    pub images: ImageHooks,
    pub media_elements: MediaElementOps,
    pub mutation_observers: MutationObserverHooks,
    pub navigation: NavigationHooks,
    pub node_objects: NodeObjectHooks,
    pub page: PageHooks,
    pub promises: PromiseHooks,
    pub scrolling: ScrollHooks,
}

static HOOKS: OnceLock<BindingsHooks> = OnceLock::new();

#[inline]
pub(crate) fn bindings_hooks() -> &'static BindingsHooks {
    HOOKS
        .get()
        .expect("the bindings register their hooks before any node exists")
}

/// Registers what the bindings do, which each agent does as it starts. All of them register the same hooks, of which
/// the first stay.
pub fn register_bindings_hooks(hooks: BindingsHooks) {
    HOOKS.get_or_init(|| hooks);
}
