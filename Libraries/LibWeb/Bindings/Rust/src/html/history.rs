/*
 * Copyright (c) 2021, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2025, Sam Atkins <sam@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! History, https://html.spec.whatwg.org/multipage/nav-history-apis.html#the-history-interface

use core::cell::Cell;
use core::ffi::c_void;

use ak::Utf16String;
use libjs_rust::api::{Trace, Value, Vm};
use libwebcommon_rust::html::url_length::is_url_too_long_to_navigate_to;

use crate::bindings::WebIdlResult;
use crate::bindings::conversions::UsvString;
use crate::bindings::cpp_cell::{LentCppCell, cpp_class};
use crate::bindings::environment_settings_object::{CppEnvironmentSettingsObject, relevant_settings_object};
use crate::bindings::global_object::CppWindow;
use crate::bindings::interface::{
    InterfaceCell, Ref, Wrappable, allocate, cell_into_abi, with_temporary_execution_context,
};
use crate::bindings::world::with_call_context;
use crate::bindings::world::{self, BrandedCallContext, StoredValue};
use crate::dom::document::CppDocument;
use crate::html::navigate_event::dom_exception;
use crate::html::navigation::{
    UserNavigationInvolvement, can_have_its_url_rewritten, navigation_of_window, perform_url_and_history_update_steps,
    structured_serialize_session_history_state,
};
use crate::html::navigation_type::NavigationType;
use crate::html::structured_serialize::exports::structured_deserialize_storage_bytes;

unsafe extern "C" {
    fn web_html_history_document_window(document: *mut c_void) -> *mut c_void;
    fn web_html_history_navigation_or_history_update_is_blocked(document: *mut c_void) -> bool;
    fn web_html_history_reload(document: *mut c_void);
    fn web_html_history_traverse_the_history_by_delta(document: *mut c_void, delta: i32);
    fn web_html_history_scroll_restoration_is_auto(document: *mut c_void) -> bool;
    fn web_html_history_set_scroll_restoration(document: *mut c_void, is_auto: bool);
}

// https://html.spec.whatwg.org/multipage/nav-history-apis.html#scrollrestoration
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ScrollRestoration {
    Auto,
    Manual,
}

// https://html.spec.whatwg.org/multipage/history.html#history-handling-behavior
#[derive(Clone, Copy, PartialEq, Eq)]
enum HistoryHandlingBehavior {
    Push,
    Replace,
}

// https://html.spec.whatwg.org/multipage/nav-history-apis.html#the-history-interface
#[derive(Trace)]
pub(crate) struct History {
    document: CppDocument,

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#concept-history-index
    #[gc(untraced)]
    index: Cell<u64>,

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#concept-history-length
    #[gc(untraced)]
    length: Cell<u64>,

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#concept-history-state
    state: Cell<StoredValue>,
}

impl Wrappable for History {}

impl History {
    fn create(vm: &Vm, document: CppDocument) -> Ref<Self> {
        allocate(vm, |_| Self {
            document,
            index: Cell::new(0),
            length: Cell::new(0),
            state: Cell::new(StoredValue::NULL),
        })
    }

    fn navigation_or_history_update_is_blocked(&self) -> bool {
        // SAFETY: The Document is live.
        unsafe { web_html_history_navigation_or_history_update_is_blocked(self.document.as_ptr()) }
    }

    // https://html.spec.whatwg.org/multipage/history.html#dom-history-length
    pub(crate) fn length(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
        // 1. If this's relevant global object's associated Document is not fully active, then throw a "SecurityError" DOMException.
        if !self.document.is_fully_active() {
            return Err(dom_exception(
                "SecurityError",
                "Cannot perform length on a document that isn't fully active.",
            ));
        }

        // 2. Return this's length.
        Ok(u32::try_from(self.length.get()).unwrap_or(u32::MAX))
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-history-state
    pub(crate) fn state<'w>(&self, cx: &mut BrandedCallContext<'w>) -> WebIdlResult<world::Value<'w>> {
        // 1. If this's relevant global object's associated Document is not fully active, then throw a "SecurityError" DOMException.
        if !self.document.is_fully_active() {
            return Err(dom_exception(
                "SecurityError",
                "Cannot perform state on a document that isn't fully active.",
            ));
        }

        // 2. Return this's state.
        // NB: Script of another world than the main one sees the state in its own realm.
        Ok(self.state.get().load(cx))
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#delta-traverse
    fn delta_traverse(&self, delta: i32) -> WebIdlResult<()> {
        // 1. Let document be history's relevant global object's associated Document.
        let document = &self.document;

        // 2. If document is not fully active, then throw a "SecurityError" DOMException.
        if !document.is_fully_active() {
            return Err(dom_exception(
                "SecurityError",
                "Cannot perform go on a document that isn't fully active.",
            ));
        }

        // 3. If history's relevant global object's navigable's allowed to perform a navigation or history update returns
        //    blocked, then return.
        if self.navigation_or_history_update_is_blocked() {
            return Ok(());
        }

        // 4. If delta is 0, then reload document's node navigable, and return.
        if delta == 0 {
            // SAFETY: The Document is live.
            unsafe { web_html_history_reload(document.as_ptr()) };
            return Ok(());
        }

        // 5. Traverse the history by a delta given document's node navigable's traversable navigable, delta, and with
        //    sourceDocument set to document.
        // NB: The UI process queues the operation on the traversable that hosts this page.
        // SAFETY: The Document is live.
        unsafe { web_html_history_traverse_the_history_by_delta(document.as_ptr(), delta) };

        Ok(())
    }

    // https://html.spec.whatwg.org/multipage/history.html#dom-history-go
    pub(crate) fn go(&self, _: &BrandedCallContext<'_>, delta: i32) -> WebIdlResult<()> {
        // The go(delta) method steps are to delta traverse this given delta.
        self.delta_traverse(delta)
    }

    // https://html.spec.whatwg.org/multipage/history.html#dom-history-back
    pub(crate) fn back(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        // The back() method steps are to delta traverse this given −1.
        self.delta_traverse(-1)
    }

    // https://html.spec.whatwg.org/multipage/history.html#dom-history-forward
    pub(crate) fn forward(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        // The forward() method steps are to delta traverse this given +1.
        self.delta_traverse(1)
    }

    // https://html.spec.whatwg.org/multipage/history.html#dom-history-pushstate
    pub(crate) fn push_state<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        data: world::Value<'w>,
        _unused: Utf16String,
        url: Option<UsvString>,
    ) -> WebIdlResult<()> {
        // The pushState(data, unused, url) method steps are to run the shared history push/replace state steps given
        // this, data, url, and "push".
        self.shared_history_push_replace_state(cx, data.raw(), url, HistoryHandlingBehavior::Push)
    }

    // https://html.spec.whatwg.org/multipage/history.html#dom-history-replacestate
    pub(crate) fn replace_state<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        data: world::Value<'w>,
        _unused: Utf16String,
        url: Option<UsvString>,
    ) -> WebIdlResult<()> {
        // The replaceState(data, unused, url) method steps are to run the shared history push/replace state steps
        // given this, data, url, and "replace".
        self.shared_history_push_replace_state(cx, data.raw(), url, HistoryHandlingBehavior::Replace)
    }

    // https://html.spec.whatwg.org/multipage/history.html#shared-history-push/replace-state-steps
    fn shared_history_push_replace_state(
        &self,
        cx: &BrandedCallContext<'_>,
        data: Value,
        url: Option<UsvString>,
        history_handling: HistoryHandlingBehavior,
    ) -> WebIdlResult<()> {
        // 1. Let document be history's relevant global object's associated Document.
        let document = &self.document;

        // 2. If document is not fully active, then throw a "SecurityError" DOMException.
        if !document.is_fully_active() {
            return Err(dom_exception(
                "SecurityError",
                "Cannot perform pushState or replaceState on a document that isn't fully active.",
            ));
        }

        // 3. Let serializedData be StructuredSerializeForStorage(data). Rethrow any exceptions.
        let serialized_data = structured_serialize_session_history_state(cx, data)?;

        // SAFETY: The Document is live, and LibWeb returns its live Window.
        let window = unsafe { CppWindow::from_raw(web_html_history_document_window(document.as_ptr())) };

        // 4. Let newURL be document's URL.
        let mut new_url = document.url();

        // 5. If url is not null or the empty string:
        if let Some(url) = url.as_ref().map(UsvString::as_utf16_string)
            && !url.is_empty()
        {
            // 1. Set newURL to the result of encoding-parsing a URL given url, relative to the relevant settings object
            //    of history.
            let parsed_url = relevant_settings_object(window.realm().global_object()).encoding_parse_url(url);

            // 2. If newURL is failure, then throw a "SecurityError" DOMException.
            let Some(parsed_url) = parsed_url else {
                return Err(dom_exception(
                    "SecurityError",
                    "Cannot pushState or replaceState to incompatible URL",
                ));
            };
            new_url = parsed_url;

            // AD-HOC: See is_url_too_long_to_navigate_to().
            if is_url_too_long_to_navigate_to(&new_url) {
                return Err(dom_exception(
                    "SecurityError",
                    "Cannot pushState or replaceState to a URL that is too long",
                ));
            }

            // 3. If document cannot have its URL rewritten to newURL, then throw a "SecurityError" DOMException.
            if !can_have_its_url_rewritten(document, &new_url) {
                return Err(dom_exception(
                    "SecurityError",
                    "Cannot pushState or replaceState to incompatible URL",
                ));
            }
        }

        // 6. If history's relevant global object's navigable's allowed to perform a navigation or history update
        //    returns blocked, then return.
        if self.navigation_or_history_update_is_blocked() {
            return Ok(());
        }

        // 7. Let navigation be history's relevant global object's navigation API.
        let navigation = navigation_of_window(cx.vm(), &window);

        // 8. Let continue be the result of firing a push/replace/reload navigate event at navigation
        //    with navigationType set to historyHandling, isSameDocument set to true, destinationURL set to newURL,
        //    and classicHistoryAPIState set to serializedData.
        let navigation_type = match history_handling {
            HistoryHandlingBehavior::Push => NavigationType::Push,
            HistoryHandlingBehavior::Replace => NavigationType::Replace,
        };
        let continue_ = navigation.fire_a_push_replace_reload_navigate_event(
            cx.vm(),
            navigation_type,
            new_url.clone(),
            true,
            UserNavigationInvolvement::None,
            None,
            None,
            None,
            Some(serialized_data.clone()),
            None,
        );

        // 9. If continue is false, then return.
        if !continue_ {
            return Ok(());
        }

        // 10. Run the URL and history update steps given document and newURL, with serializedData set to
        //     serializedData and historyHandling set to historyHandling.
        perform_url_and_history_update_steps(
            document,
            &new_url,
            Some(&serialized_data),
            history_handling == HistoryHandlingBehavior::Push,
        );

        Ok(())
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-history-scroll-restoration
    pub(crate) fn scroll_restoration(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<ScrollRestoration> {
        // 1. If this's relevant global object's associated Document is not fully active, then throw a "SecurityError" DOMException.
        if !self.document.is_fully_active() {
            return Err(dom_exception(
                "SecurityError",
                "Cannot obtain scroll restoration mode for a document that isn't fully active.",
            ));
        }

        // 2. Return this's relevant global object's navigable's active session history entry's scroll restoration mode.
        // SAFETY: The Document is live.
        if unsafe { web_html_history_scroll_restoration_is_auto(self.document.as_ptr()) } {
            Ok(ScrollRestoration::Auto)
        } else {
            Ok(ScrollRestoration::Manual)
        }
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-history-scroll-restoration
    pub(crate) fn set_scroll_restoration(
        &self,
        _: &BrandedCallContext<'_>,
        scroll_restoration: ScrollRestoration,
    ) -> WebIdlResult<()> {
        // 1. If this's relevant global object's associated Document is not fully active, then throw a "SecurityError" DOMException.
        if !self.document.is_fully_active() {
            return Err(dom_exception(
                "SecurityError",
                "Cannot set scroll restoration mode for a document that isn't fully active.",
            ));
        }

        // 2. Set this's relevant global object's navigable's active session history entry's scroll restoration mode to
        //    the given value.
        // SAFETY: The Document is live.
        unsafe {
            web_html_history_set_scroll_restoration(
                self.document.as_ptr(),
                scroll_restoration == ScrollRestoration::Auto,
            );
        }

        Ok(())
    }
}

// What follows is the interface of History for LibWeb's C++ code.

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_history_create(document: &LentCppCell<cpp_class::Document>) -> *mut c_void {
    let vm = document.vm();
    cell_into_abi(History::create(vm, CppDocument::from_lent(document)))
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_history_index(history: &InterfaceCell) -> u64 {
    history.implementation::<History>().index.get()
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_history_set_index(history: &InterfaceCell, index: u64) {
    history.implementation::<History>().index.set(index);
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_history_length(history: &InterfaceCell) -> u64 {
    history.implementation::<History>().length.get()
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_history_set_length(history: &InterfaceCell, length: u64) {
    history.implementation::<History>().length.set(length);
}

/// The history object's state, https://html.spec.whatwg.org/multipage/nav-history-apis.html#concept-history-state
pub(crate) fn history_state(history: &InterfaceCell) -> StoredValue {
    history.implementation::<History>().state.get()
}

/// Sets the history object's state to null.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_history_set_state_to_null(history: &InterfaceCell) {
    history.implementation::<History>().state.set(StoredValue::NULL);
}

/// Steps 2 and 3 of restore the history object state, given the bytes of entry's classic history API state and
/// targetRealm.
/// https://html.spec.whatwg.org/multipage/browsing-the-web.html#restore-the-history-object-state
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_history_restore_state(
    history: &InterfaceCell,
    settings: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
    classic_history_api_state: ak::Span<'_, u8>,
) {
    let vm = settings.vm();
    // NB: The target realm is the realm of the relevant settings object of the document.
    let target_realm = CppEnvironmentSettingsObject::from_lent(settings).realm();
    with_call_context(vm, target_realm, |cx| {
        // 2. Let state be StructuredDeserialize(entry's classic history API state, targetRealm). If this throws an
        //    exception, catch it and let state be null.
        let state = with_temporary_execution_context(target_realm, || {
            structured_deserialize_storage_bytes(cx, classic_history_api_state.as_slice())
        })
        .unwrap_or(Value::NULL);

        // 3. Set document's history object's state to state.
        history.implementation::<History>().state.set(state.into());
    });
}
