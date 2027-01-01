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
use std::rc::Rc;

use ak::Utf16String;
use libjs_rust::api::{RecordedCell, Trace, Value, Vm};
use libweb_rust::dom::bindings as dom_bindings;
use libweb_rust::html::navigable::NavigateParams;
use libweb_rust::html::session_history_entry::{ScrollRestorationMode, SessionHistoryEntry};
use libwebcommon_rust::html::url_length::is_url_too_long_to_navigate_to;

use crate::bindings::Exception;
use crate::bindings::WebIdlResult;
use crate::bindings::conversions::UsvString;
use crate::bindings::cpp_cell::{LentCppCell, cpp_class};
use crate::bindings::environment_settings_object::relevant_settings_object;
use crate::bindings::global_object::CppWindow;
use crate::bindings::interface::{InterfaceCell, Ref, Wrappable, allocate, cell_into_abi};
use crate::bindings::world::{self, BrandedCallContext, StoredValue, on_main_thread};
use crate::dom::document::CppDocument;
use crate::dom::event::AnyEvent;
use crate::html::navigable::{SameDocumentNavigationKind, perform_url_and_history_update_steps};
use crate::html::navigation::{
    NavigationHistoryBehavior, UserNavigationInvolvement, can_have_its_url_rewritten, navigation_of_window,
    structured_serialize_session_history_state,
};
use crate::html::navigation_type::NavigationType;
use crate::html::scripts::about_blank;
use crate::webidl::callback_type::{NativeEventListener, add_native_event_listener};

unsafe extern "C" {
    fn web_html_history_document_window(document: *mut c_void) -> *mut c_void;
    fn web_html_history_navigation_or_history_update_is_blocked(document: *mut c_void) -> bool;
    fn web_html_history_traverse_the_history_by_delta(document: *mut c_void, delta: i32);
    #[expect(improper_ctypes, reason = "C++ reads the entry through its own declaration")]
    fn web_html_history_report_scroll_restoration_mode_update(document: *mut c_void, entry: *const SessionHistoryEntry);
}

// https://html.spec.whatwg.org/multipage/nav-history-apis.html#scrollrestoration
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ScrollRestoration {
    Auto,
    Manual,
}

// https://html.spec.whatwg.org/multipage/history.html#history-handling-behavior
// NB: Laid out as HTML::HistoryHandlingBehavior.
#[repr(i32)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum HistoryHandlingBehavior {
    Push,
    Replace,
}

impl From<HistoryHandlingBehavior> for NavigationType {
    fn from(history_handling: HistoryHandlingBehavior) -> Self {
        match history_handling {
            HistoryHandlingBehavior::Push => Self::Push,
            HistoryHandlingBehavior::Replace => Self::Replace,
        }
    }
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
    state: RecordedCell<StoredValue>,
}

impl Wrappable for History {}

impl History {
    pub(crate) fn create(vm: &Vm, document: CppDocument) -> Ref<Self> {
        allocate(vm, |_| Self {
            document,
            index: Cell::new(0),
            length: Cell::new(0),
            state: RecordedCell::new(StoredValue::NULL),
        })
    }

    /// https://html.spec.whatwg.org/multipage/nav-history-apis.html#concept-history-index
    pub(crate) fn index(&self) -> u64 {
        self.index.get()
    }

    /// https://html.spec.whatwg.org/multipage/nav-history-apis.html#concept-history-index
    pub(crate) fn set_index(&self, index: u64) {
        self.index.set(index);
    }

    /// https://html.spec.whatwg.org/multipage/nav-history-apis.html#concept-history-length
    pub(crate) fn length_as_u64(&self) -> u64 {
        self.length.get()
    }

    /// https://html.spec.whatwg.org/multipage/nav-history-apis.html#concept-history-length
    pub(crate) fn set_length(&self, length: u64) {
        self.length.set(length);
    }

    /// https://html.spec.whatwg.org/multipage/nav-history-apis.html#concept-history-state
    pub(crate) fn stored_state(&self) -> StoredValue {
        self.state.get()
    }

    /// https://html.spec.whatwg.org/multipage/nav-history-apis.html#concept-history-state
    pub(crate) fn set_state(&self, state: StoredValue) {
        self.state.set(state);
    }

    fn navigation_or_history_update_is_blocked(&self) -> bool {
        // SAFETY: The Document is live.
        unsafe { web_html_history_navigation_or_history_update_is_blocked(self.document.as_ptr()) }
    }

    // https://html.spec.whatwg.org/multipage/history.html#dom-history-length
    pub(crate) fn length(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
        // 1. If this's relevant global object's associated Document is not fully active, then throw a "SecurityError" DOMException.
        if !self.document.is_fully_active() {
            return Err(Exception::dom(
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
            return Err(Exception::dom(
                "SecurityError",
                "Cannot perform state on a document that isn't fully active.",
            ));
        }

        // 2. Return this's state.
        // NB: Script of another world than the main one sees the state in its own realm.
        Ok(self.state.get().load(cx))
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#delta-traverse
    fn delta_traverse(&self, vm: &Vm, delta: i32) -> WebIdlResult<()> {
        // 1. Let document be history's relevant global object's associated Document.
        let document = &self.document;

        // 2. If document is not fully active, then throw a "SecurityError" DOMException.
        if !document.is_fully_active() {
            return Err(Exception::dom(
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
            document
                .navigable()
                .expect("a fully active document has a node navigable")
                .reload(vm, None, UserNavigationInvolvement::None, None);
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
    pub(crate) fn go(&self, cx: &BrandedCallContext<'_>, delta: i32) -> WebIdlResult<()> {
        // The go(delta) method steps are to delta traverse this given delta.
        self.delta_traverse(cx.vm(), delta)
    }

    // https://html.spec.whatwg.org/multipage/history.html#dom-history-back
    pub(crate) fn back(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        // The back() method steps are to delta traverse this given −1.
        self.delta_traverse(cx.vm(), -1)
    }

    // https://html.spec.whatwg.org/multipage/history.html#dom-history-forward
    pub(crate) fn forward(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        // The forward() method steps are to delta traverse this given +1.
        self.delta_traverse(cx.vm(), 1)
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
            return Err(Exception::dom(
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
                return Err(Exception::dom(
                    "SecurityError",
                    "Cannot pushState or replaceState to incompatible URL",
                ));
            };
            new_url = parsed_url;

            // AD-HOC: See is_url_too_long_to_navigate_to().
            if is_url_too_long_to_navigate_to(&new_url) {
                return Err(Exception::dom(
                    "SecurityError",
                    "Cannot pushState or replaceState to a URL that is too long",
                ));
            }

            // 3. If document cannot have its URL rewritten to newURL, then throw a "SecurityError" DOMException.
            if !can_have_its_url_rewritten(document, &new_url) {
                return Err(Exception::dom(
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
            cx.vm(),
            document,
            new_url,
            Some(&serialized_data),
            history_handling,
            SameDocumentNavigationKind::UrlAndHistoryUpdate,
        );

        Ok(())
    }

    fn active_session_history_entry(&self) -> Rc<SessionHistoryEntry> {
        self.document
            .navigable()
            .and_then(|navigable| navigable.active_session_history_entry())
            .expect("a fully active document's navigable has an active session history entry")
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-history-scroll-restoration
    pub(crate) fn scroll_restoration(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<ScrollRestoration> {
        // 1. If this's relevant global object's associated Document is not fully active, then throw a "SecurityError" DOMException.
        if !self.document.is_fully_active() {
            return Err(Exception::dom(
                "SecurityError",
                "Cannot obtain scroll restoration mode for a document that isn't fully active.",
            ));
        }

        // 2. Return this's relevant global object's navigable's active session history entry's scroll restoration mode.
        match self.active_session_history_entry().scroll_restoration_mode() {
            ScrollRestorationMode::Auto => Ok(ScrollRestoration::Auto),
            ScrollRestorationMode::Manual => Ok(ScrollRestoration::Manual),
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
            return Err(Exception::dom(
                "SecurityError",
                "Cannot set scroll restoration mode for a document that isn't fully active.",
            ));
        }

        // 2. Set this's relevant global object's navigable's active session history entry's scroll restoration mode to
        //    the given value.
        let active_session_history_entry = self.active_session_history_entry();
        active_session_history_entry.set_scroll_restoration_mode(match scroll_restoration {
            ScrollRestoration::Auto => ScrollRestorationMode::Auto,
            ScrollRestoration::Manual => ScrollRestorationMode::Manual,
        });

        // SAFETY: The Document and the entry are live.
        unsafe {
            web_html_history_report_scroll_restoration_mode_update(
                self.document.as_ptr(),
                Rc::as_ptr(&active_session_history_entry),
            );
        }

        Ok(())
    }
}

// What follows is the interface of History for LibWeb's C++ code.

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_document_history(document: &LentCppCell<cpp_class::Document>) -> *mut c_void {
    cell_into_abi(CppDocument::from_lent(document).history())
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_history_index(history: &InterfaceCell) -> u64 {
    history.implementation::<History>().index.get()
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_history_set_index(history: &InterfaceCell, index: u64) {
    history.implementation::<History>().set_index(index);
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_history_length(history: &InterfaceCell) -> u64 {
    history.implementation::<History>().length.get()
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_history_set_length(history: &InterfaceCell, length: u64) {
    history.implementation::<History>().set_length(length);
}

/// Has the go-back button of a network error page, if it has one, go back, or open about:blank where nothing is behind
/// the page.
// NB: Script cannot tell which of the two to do: history.length includes forward entries, and the error page's opaque
//     origin disables the Navigation API.
#[unsafe(no_mangle)]
pub extern "C" fn web_html_listen_for_go_back(document: &LentCppCell<cpp_class::Document>) {
    let vm = document.vm();
    let document = CppDocument::from_lent(document);
    let button_id = Utf16String::from_ascii(b"go-back");
    let Some(button) = dom_bindings::get_element_by_id(on_main_thread(vm), document.cell(), &button_id) else {
        return;
    };
    add_native_event_listener(
        vm,
        button.cell(),
        ak::fly_string!("click"),
        GoBackFromErrorPage { document },
    );
}

#[derive(Trace)]
struct GoBackFromErrorPage {
    document: CppDocument,
}

impl NativeEventListener for GoBackFromErrorPage {
    fn handle_event(&self, _: &Vm, _: AnyEvent) {
        let document = &self.document;
        let is_active_document = |active: CppDocument| active.as_ptr() == document.as_ptr();
        let Some(navigable) = document
            .navigable()
            .filter(|navigable| navigable.active_document().is_some_and(is_active_document))
        else {
            return;
        };
        if document.history().index() > 0 {
            // SAFETY: The Document is live.
            unsafe { web_html_history_traverse_the_history_by_delta(document.as_ptr(), -1) };
            return;
        }
        let params = NavigateParams {
            history_handling: NavigationHistoryBehavior::Replace,
            user_involvement: UserNavigationInvolvement::Activation,
            ..Default::default()
        };
        navigable
            .navigate(&about_blank(), document, &params)
            .unwrap_or_else(|_| panic!("a document may navigate its own navigable"));
    }
}
