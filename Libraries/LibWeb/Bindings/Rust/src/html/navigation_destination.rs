/*
 * Copyright (c) 2023, Andrew Kaster <akaster@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! NavigationDestination, https://html.spec.whatwg.org/multipage/nav-history-apis.html#navigationdestination

use core::cell::{Cell, RefCell};

use ak::Utf16String;
use libjs_rust::api::{Trace, Vm};
use liburl_rust::Url;
use liburl_rust::url::ExcludeFragment;

use crate::bindings::WebIdlResult;
use crate::bindings::conversions::UsvString;
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::world::{self, BrandedCallContext, ToWorldValue};
use crate::html::navigation_history_entry::NavigationHistoryEntry;
use crate::html::structured_serialize::structured_deserialize_for_storage;

// https://html.spec.whatwg.org/multipage/nav-history-apis.html#navigationdestination
#[derive(Trace)]
pub(crate) struct NavigationDestination {
    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#concept-navigationdestination-url
    #[gc(untraced = "a URL holds no cells")]
    url: RefCell<Url>,

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#concept-navigationdestination-entry
    entry: Option<Ref<NavigationHistoryEntry>>,

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#concept-navigationdestination-state
    #[gc(untraced = "serialized state holds no cells")]
    state: RefCell<Vec<u8>>,

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#concept-navigationdestination-samedocument
    #[gc(untraced)]
    is_same_document: Cell<bool>,
}

impl Wrappable for NavigationDestination {}

impl NavigationDestination {
    /// A new NavigationDestination with the URL, entry, state and is same document.
    pub(crate) fn create(
        vm: &Vm,
        url: Url,
        entry: Option<Ref<NavigationHistoryEntry>>,
        state: Vec<u8>,
        is_same_document: bool,
    ) -> Ref<Self> {
        allocate(vm, |_| Self {
            url: RefCell::new(url),
            entry,
            state: RefCell::new(state),
            is_same_document: Cell::new(is_same_document),
        })
    }

    pub(crate) fn raw_url(&self) -> Url {
        self.url.borrow().clone()
    }

    pub(crate) fn set_url(&self, url: Url) {
        *self.url.borrow_mut() = url;
    }

    pub(crate) fn set_state(&self, state: Vec<u8>) {
        *self.state.borrow_mut() = state;
    }

    pub(crate) fn navigation_history_entry(&self) -> Option<Ref<NavigationHistoryEntry>> {
        self.entry
    }

    pub(crate) fn is_same_document(&self) -> bool {
        self.is_same_document.get()
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-navigationdestination-url
    pub(crate) fn url(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<UsvString> {
        // The url getter steps are to return this's URL, serialized.
        Ok(UsvString::from_utf8(self.url.borrow().serialize(ExcludeFragment::No)))
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-navigationdestination-key
    pub(crate) fn key(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        // The key getter steps are:
        // 1. If this's entry is null, then return the empty string.
        // 2. Return this's entry's key.
        Ok(self.entry.map(|entry| entry.key_of()).unwrap_or_default())
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-navigationdestination-id
    pub(crate) fn id(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        // The id getter steps are:
        // 1. If this's entry is null, then return the empty string.
        // 2. Return this's entry's ID.
        Ok(self.entry.map(|entry| entry.id_of()).unwrap_or_default())
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-navigationdestination-index
    pub(crate) fn index(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<i64> {
        // The index getter steps are:
        // 1. If this's entry is null, then return -1.
        // 2. Return this's entry's index.
        Ok(self.entry.map_or(-1, |entry| entry.index_of(cx.vm())))
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-navigationdestination-samedocument
    pub(crate) fn same_document(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        // The sameDocument getter steps are to return this's is same document.
        Ok(self.is_same_document.get())
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-navigationdestination-getstate
    pub(crate) fn get_state<'w>(&self, cx: &mut BrandedCallContext<'w>) -> WebIdlResult<world::Value<'w>> {
        // The getState() method steps are to return StructuredDeserialize(this's state).
        let state = self.state.borrow().clone();
        Ok(structured_deserialize_for_storage(cx, &state)?.to_world_value(cx))
    }
}
