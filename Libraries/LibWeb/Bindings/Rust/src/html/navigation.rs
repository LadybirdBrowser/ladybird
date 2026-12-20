/*
 * Copyright (c) 2023, Andrew Kaster <akaster@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Navigation, https://html.spec.whatwg.org/multipage/nav-history-apis.html#navigation-interface, with the navigation
//! API method trackers and the algorithms that fire navigate events.

use core::cell::{Cell, RefCell};
use core::ffi::c_void;
use core::ptr::NonNull;
use std::collections::HashMap;

use ak::Utf16String;
use libjs_rust::api::{
    EmbedderCell, EmbedderClass, EmbedderValue, Gc, GcRefCell, MarkedVec, Object, Realm, Throw, Trace, Value, Visitor,
    Vm,
};
use liburl_rust::url::ExcludeFragment;
use liburl_rust::{RustUrl, Url};
use libweb_rust::dom::bindings::{self as dom_bindings, HookException, OnMainThreadByContract};

use crate::bindings::conversions::UsvString;
use crate::bindings::cpp_cell::{CppCell, LentCppCell, cpp_class};
use crate::bindings::dom_node::hook_exception_in_realm;
use crate::bindings::environment_settings_object::relevant_settings_object;
use crate::bindings::event_target::{CppEventTarget, GetTheParent};
use crate::bindings::global_object::CppWindow;
use crate::bindings::interface::{
    InterfaceCell, Ref, Wrappable, allocate, cell_from_abi, cell_into_abi, with_temporary_execution_context,
    with_temporary_execution_context_and_callbacks, wrap,
};
use crate::bindings::promise::{TaskSource, create_promise, exception_value, queue_a_global_task, wait_for_all};
use crate::bindings::world::BrandedCallContext;
use crate::bindings::world::with_call_context;
use crate::bindings::world::{StoredPromise, StoredValue};
use crate::bindings::{Exception, WebIdlResult};
use crate::dom::abort_controller::AbortController;
use crate::dom::document::CppDocument;
use crate::dom::event::Event;
use crate::dom::event::EventInit;
use crate::dom::event::EventInterface;
use crate::html::exception_reporting::extract_error_information;
use crate::html::navigate_event::{InterceptionState, NavigateEvent, NavigateEventFields, dom_exception};
use crate::html::navigation_activation::NavigationActivation;
use crate::html::navigation_current_entry_change_event::NavigationCurrentEntryChangeEvent;
use crate::html::navigation_destination::NavigationDestination;
use crate::html::navigation_history_entry::NavigationHistoryEntry;
use crate::html::navigation_precommit_controller::NavigationPrecommitController;
use crate::html::navigation_transition::NavigationTransition;
use crate::html::navigation_type::NavigationType;
use crate::html::session_history_entry::SessionHistoryEntry;
use crate::html::structured_serialize::structured_serialize_for_storage;
use crate::webidl::quota_exceeded_error;
use crate::xhr::form_data::FormData;

unsafe extern "C" {
    fn web_html_window_navigation(window: *mut c_void) -> *mut c_void;
    fn web_html_navigation_is_too_deeply_nested_to_load(document: *mut c_void, url: *const RustUrl) -> bool;
    fn web_html_navigation_must_be_a_replace(document: *mut c_void, url: *const RustUrl) -> bool;
    fn web_html_navigation_can_have_its_url_rewritten(document: *mut c_void, url: *const RustUrl) -> bool;
    fn web_html_navigation_navigate(
        exception: *mut HookException,
        document: *mut c_void,
        url: *const RustUrl,
        history_handling: u8,
        navigation_api_state: ak::Span<'_, u8>,
        api_method_tracker: *mut c_void,
    ) -> bool;
    fn web_html_navigation_reload(
        document: *mut c_void,
        navigation_api_state: ak::Span<'_, u8>,
        api_method_tracker: *mut c_void,
    );
    fn web_html_navigation_request_traversal(
        navigation: *mut c_void,
        document: *mut c_void,
        key: usize,
        api_method_tracker: *mut c_void,
    );
    fn web_html_navigation_revoke_history_operation(window: *mut c_void, namespace_id: u64, local_id: u64);
    fn web_html_navigation_resume_traverse(
        window: *mut c_void,
        target_step: i32,
        user_involvement: u8,
        namespace_id: &mut u64,
        local_id: &mut u64,
    );
    fn web_html_navigation_perform_url_and_history_update_steps(
        document: *mut c_void,
        url: *const RustUrl,
        has_serialized_data: bool,
        serialized_data: ak::Span<'_, u8>,
        is_push: bool,
    );
    fn web_html_navigation_active_session_history_entry(window: *mut c_void) -> *mut c_void;
    fn web_html_navigation_navigable_is_top_level_traversable(window: *mut c_void) -> bool;
    fn web_html_navigation_has_history_action_activation(window: *mut c_void) -> bool;
    fn web_html_navigation_consume_history_action_user_activation(window: *mut c_void);
    fn web_html_navigation_is_same_origin_domain_with_element_document(
        document: *mut c_void,
        element: *mut c_void,
    ) -> bool;
    fn web_html_navigation_report_navigation_api_state_update(document: *mut c_void, entry: *mut c_void);
    fn web_html_navigation_inform_the_navigation_api_about_aborting_navigation(document: *mut c_void);
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#navigationhistorybehavior
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum NavigationHistoryBehavior {
    Auto = 0,
    Push = 1,
    Replace = 2,
}

/// The dictionary NavigationUpdateCurrentEntryOptions of HTML/Navigation.idl.
pub(crate) struct NavigationUpdateCurrentEntryOptions {
    pub(crate) state: StoredValue,
}

/// The dictionary NavigationOptions of HTML/Navigation.idl.
pub(crate) struct NavigationOptions {
    pub(crate) info: Option<StoredValue>,
}

/// The dictionary NavigationNavigateOptions of HTML/Navigation.idl.
pub(crate) struct NavigationNavigateOptions {
    pub(crate) parent: NavigationOptions,
    pub(crate) history: NavigationHistoryBehavior,
    pub(crate) state: Option<StoredValue>,
}

/// The dictionary NavigationReloadOptions of HTML/Navigation.idl.
pub(crate) struct NavigationReloadOptions {
    pub(crate) parent: NavigationOptions,
    pub(crate) state: Option<StoredValue>,
}

/// The dictionary NavigationResult of HTML/Navigation.idl.
pub(crate) struct NavigationResult {
    pub(crate) committed: Option<StoredPromise>,
    pub(crate) finished: Option<StoredPromise>,
}

impl NavigationResult {
    fn from_promises(committed: StoredPromise, finished: StoredPromise) -> Self {
        Self {
            committed: Some(committed),
            finished: Some(finished),
        }
    }
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#user-navigation-involvement
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum UserNavigationInvolvement {
    BrowserUi,
    Activation,
    None,
}

impl UserNavigationInvolvement {
    fn from_u8(value: u8) -> Self {
        match value {
            0 => Self::BrowserUi,
            1 => Self::Activation,
            2 => Self::None,
            _ => unreachable!("LibWeb passes a UserNavigationInvolvement"),
        }
    }

    fn to_u8(self) -> u8 {
        match self {
            Self::BrowserUi => 0,
            Self::Activation => 1,
            Self::None => 2,
        }
    }
}

fn navigation_type_from_u8(value: u8) -> NavigationType {
    match value {
        0 => NavigationType::Push,
        1 => NavigationType::Replace,
        2 => NavigationType::Reload,
        3 => NavigationType::Traverse,
        _ => unreachable!("LibWeb passes a NavigationType"),
    }
}

/// A navigation API key, which keys the upcoming traverse API method trackers.
#[derive(PartialEq, Eq, Hash)]
struct NavigationApiKey(Utf16String);

// SAFETY: A string holds no cells.
unsafe impl Trace for NavigationApiKey {
    fn trace(&self, _: &mut Visitor) {}
}

// https://html.spec.whatwg.org/multipage/nav-history-apis.html#navigation-api-method-tracker
#[derive(Trace)]
pub(crate) struct NavigationApiMethodTracker {
    navigation: Ref<Navigation>,
    #[gc(untraced = "a string holds no cells")]
    key: Option<Utf16String>,
    info: Cell<StoredValue>,
    #[gc(untraced = "serialized state holds no cells")]
    serialized_state: RefCell<Option<Vec<u8>>>,
    committed_to_entry: Cell<Option<Ref<NavigationHistoryEntry>>>,
    committed_promise: StoredPromise,
    finished_promise: StoredPromise,
    #[gc(untraced)]
    pending: Cell<bool>,
}

static NAVIGATION_API_METHOD_TRACKER_CLASS: EmbedderClass<NavigationApiMethodTracker> =
    EmbedderClass::new("NavigationAPIMethodTracker");

impl EmbedderValue for NavigationApiMethodTracker {
    const CLASS: &'static EmbedderClass<Self> = &NAVIGATION_API_METHOD_TRACKER_CLASS;
}

pub(crate) type TrackerRef = Gc<EmbedderCell<NavigationApiMethodTracker>>;

impl NavigationApiMethodTracker {
    pub(crate) fn set_serialized_state(&self, serialized_state: Option<Vec<u8>>) {
        *self.serialized_state.borrow_mut() = serialized_state;
    }
}

fn is_same_navigation(a: &Navigation, b: &Navigation) -> bool {
    core::ptr::eq(a, b)
}

fn tracker_into_abi(tracker: Option<TrackerRef>) -> *mut c_void {
    tracker.map_or(core::ptr::null_mut(), |tracker| tracker.as_ptr().cast())
}

/// # Safety
///
/// `tracker` must be null or a live NavigationAPIMethodTracker.
unsafe fn tracker_from_abi(tracker: *mut c_void) -> Option<TrackerRef> {
    // SAFETY: The caller passes a live tracker, or null.
    NonNull::new(tracker.cast::<EmbedderCell<NavigationApiMethodTracker>>())
        .map(|tracker| unsafe { Gc::from_non_null(tracker) })
}

// https://html.spec.whatwg.org/multipage/nav-history-apis.html#navigation-interface
#[derive(Trace)]
pub(crate) struct Navigation {
    event_target: CppEventTarget,

    window: CppWindow,

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#navigation-entry-list
    // Each Navigation has an associated entry list, a list of NavigationHistoryEntry objects, initially empty.
    entry_list: GcRefCell<Vec<Ref<NavigationHistoryEntry>>>,

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#navigation-current-entry-index
    // Each Navigation has an associated current entry index, an integer, initially −1.
    #[gc(untraced)]
    current_entry_index: Cell<i64>,

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#concept-navigation-transition
    // Each Navigation has a transition, which is a NavigationTransition or null, initially null.
    transition: Cell<Option<Ref<NavigationTransition>>>,

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#navigation-activation
    // Each Navigation has an associated activation, which is null or a NavigationActivation object, initially null.
    activation: Cell<Option<Ref<NavigationActivation>>>,

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#ongoing-navigate-event
    ongoing_navigate_event: Cell<Option<Ref<NavigateEvent>>>,

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#focus-changed-during-ongoing-navigation
    #[gc(untraced)]
    focus_changed_during_ongoing_navigation: Cell<bool>,

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#suppress-normal-scroll-restoration-during-ongoing-navigation
    #[gc(untraced)]
    suppress_normal_scroll_restoration_during_ongoing_navigation: Cell<bool>,

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#ongoing-api-method-tracker
    ongoing_api_method_tracker: Cell<Option<TrackerRef>>,

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#upcoming-traverse-api-method-trackers
    upcoming_traverse_api_method_trackers: GcRefCell<HashMap<NavigationApiKey, TrackerRef>>,

    // AD-HOC: Set when document.open() is called on an initial about:blank document.
    #[gc(untraced)]
    was_initial_about_blank_opened: Cell<bool>,
}

impl Wrappable for Navigation {
    fn relevant_realm(&self) -> Option<Gc<Realm>> {
        Some(self.window.realm())
    }

    fn cpp_parent(&self) -> Option<NonNull<c_void>> {
        self.event_target.as_cpp_parent()
    }
}

impl GetTheParent for Navigation {
    fn get_the_parent(&self) -> Option<CppEventTarget> {
        None
    }
}

/// The navigation API of the Window, https://html.spec.whatwg.org/multipage/nav-history-apis.html#window-navigation-api
pub(crate) fn navigation_of_window(_vm: &Vm, window: &CppWindow) -> Ref<Navigation> {
    // SAFETY: The Window is live, and LibWeb returns the cell of its live Navigation.
    unsafe { cell_from_abi::<Navigation>(web_html_window_navigation(window.as_ptr())) }
}

/// Whether the document can have its URL rewritten to the URL,
/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#can-have-its-url-rewritten
pub(crate) fn can_have_its_url_rewritten(document: &CppDocument, target_url: &Url) -> bool {
    let target_url = RustUrl::from_url(target_url);
    // SAFETY: The Document is live, and the URL is lent for the call.
    unsafe { web_html_navigation_can_have_its_url_rewritten(document.as_ptr(), &raw const target_url) }
}

/// The URL and history update steps given the document and the URL, with the serialized data, if any, and the history
/// handling of a push or a replace, https://html.spec.whatwg.org/multipage/browsing-the-web.html#url-and-history-update-steps
pub(crate) fn perform_url_and_history_update_steps(
    document: &CppDocument,
    new_url: &Url,
    serialized_data: Option<&[u8]>,
    is_push: bool,
) {
    let new_url = RustUrl::from_url(new_url);
    // SAFETY: The Document is live, and the URL and the serialized data are lent for the call.
    unsafe {
        web_html_navigation_perform_url_and_history_update_steps(
            document.as_ptr(),
            &raw const new_url,
            serialized_data.is_some(),
            ak::Span::new(serialized_data.unwrap_or_default()),
            is_push,
        );
    }
}

/// StructuredSerializeForStorage of the state of a session history entry.
pub(crate) fn structured_serialize_session_history_state(
    cx: &BrandedCallContext<'_>,
    value: Value,
) -> WebIdlResult<Vec<u8>> {
    // AD-HOC: The spec puts no limit on the state a session history entry holds. But a navigable's same-origin entries
    //         go to its process in one message, states included, which must stay within what IPC can carry.
    const MAXIMUM_SIZE: usize = 16 * 1024 * 1024;

    let serialized = structured_serialize_for_storage(cx, value)?;
    if serialized.len() > MAXIMUM_SIZE {
        let message = Utf16String::from_utf8(&format!(
            "Serialized state is {} bytes, more than the {MAXIMUM_SIZE} bytes a session history entry can hold",
            serialized.len()
        ));
        let error = quota_exceeded_error::create(cx.realm(), message);
        return Err(Exception::Thrown(Throw::new(Value::from_object(error))));
    }
    Ok(serialized)
}

fn serialize_null_or_undefined_for_storage(vm: &Vm, realm: Gc<Realm>, value: Value) -> Vec<u8> {
    with_call_context(vm, realm, |cx| structured_serialize_for_storage(cx, value))
        .unwrap_or_else(|_| unreachable!("null and undefined always serialize"))
}

impl Navigation {
    pub(crate) fn create(vm: &Vm, window: CppWindow) -> Ref<Self> {
        let navigation = allocate(vm, |_| Self {
            event_target: CppEventTarget::new(),
            window,
            entry_list: GcRefCell::new(Vec::new()),
            current_entry_index: Cell::new(-1),
            transition: Cell::new(None),
            activation: Cell::new(None),
            ongoing_navigate_event: Cell::new(None),
            focus_changed_during_ongoing_navigation: Cell::new(false),
            suppress_normal_scroll_restoration_during_ongoing_navigation: Cell::new(false),
            ongoing_api_method_tracker: Cell::new(None),
            upcoming_traverse_api_method_trackers: GcRefCell::new(HashMap::new()),
            was_initial_about_blank_opened: Cell::new(false),
        });
        navigation.event_target.set_owner(navigation);
        navigation
    }

    fn realm(&self) -> Gc<Realm> {
        self.window.realm()
    }

    /// The object of this Navigation, which is the navigation API of its Window.
    fn this(&self, vm: &Vm) -> Ref<Self> {
        let this = navigation_of_window(vm, &self.window);
        debug_assert!(is_same_navigation(&this, self));
        this
    }

    fn global_object(&self) -> Gc<Object> {
        self.realm().global_object()
    }

    fn document(&self) -> CppDocument {
        self.window.associated_document()
    }

    fn entry_at(&self, index: i64) -> Ref<NavigationHistoryEntry> {
        let index = usize::try_from(index).expect("an entry index is not negative");
        self.entry_list.borrow()[index]
    }

    fn entry_list_size(&self) -> i64 {
        i64::try_from(self.entry_list.borrow().len()).expect("an entry list fits an i64")
    }

    pub(crate) fn focus_changed_during_ongoing_navigation(&self) -> bool {
        self.focus_changed_during_ongoing_navigation.get()
    }

    pub(crate) fn set_focus_changed_during_ongoing_navigation(&self, value: bool) {
        self.focus_changed_during_ongoing_navigation.set(value);
    }

    pub(crate) fn ongoing_api_method_tracker(&self) -> Option<TrackerRef> {
        self.ongoing_api_method_tracker.get()
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-navigation-entries
    pub(crate) fn entries<'vm>(
        &self,
        cx: &BrandedCallContext<'vm>,
    ) -> WebIdlResult<MarkedVec<'vm, Ref<NavigationHistoryEntry>>> {
        // The entries() method steps are:
        let entries = MarkedVec::new(cx.vm());

        // 1. If this has entries and events disabled, then return the empty list.
        if self.has_entries_and_events_disabled() {
            return Ok(entries);
        }

        // 2. Return this's entry list.
        //    NOTE: Recall that because of Web IDL's sequence type conversion rules,
        //          this will create a new JavaScript array object on each call.
        //          That is, navigation.entries() !== navigation.entries().
        entries.extend_from_slice(&self.entry_list.borrow());
        Ok(entries)
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#navigation-current-entry
    fn current_entry_of(&self) -> Option<Ref<NavigationHistoryEntry>> {
        // The current entry of a Navigation navigation is the result of running the following steps:

        // 1. If navigation has entries and events disabled, then return null.
        if self.has_entries_and_events_disabled() {
            return None;
        }

        // 2. Assert: navigation's current entry index is not −1.
        assert!(self.current_entry_index.get() != -1);

        // 3. Return navigation's entry list[navigation's current entry index].
        Some(self.entry_at(self.current_entry_index.get()))
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-navigation-currententry
    pub(crate) fn current_entry(
        &self,
        _: &BrandedCallContext<'_>,
    ) -> WebIdlResult<Option<Ref<NavigationHistoryEntry>>> {
        // The currentEntry getter steps are to return the current entry of self.
        Ok(self.current_entry_of())
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-navigation-updatecurrententry
    pub(crate) fn update_current_entry(
        &self,
        cx: &BrandedCallContext<'_>,
        options: NavigationUpdateCurrentEntryOptions,
    ) -> WebIdlResult<()> {
        // The updateCurrentEntry(options) method steps are:

        // 1. Let current be the current entry of self.
        // 2. If current is null, then throw an "InvalidStateError" DOMException.
        let Some(current) = self.current_entry_of() else {
            return Err(dom_exception(
                "InvalidStateError",
                "Cannot update current NavigationHistoryEntry when there is no current entry",
            ));
        };

        // 3. Let serializedState be StructuredSerializeForStorage(options["state"]), rethrowing any exceptions.
        let serialized_state = structured_serialize_session_history_state(cx, options.state.raw())?;

        // 4. Set current's session history entry's navigation API state to serializedState.
        current
            .session_history_entry()
            .set_navigation_api_state(&serialized_state);

        // NB: Canonical session history needs to observe updateCurrentEntry() state changes so replacement WebContent
        //     processes can reconstruct Navigation API state.
        // SAFETY: The Document and the entry are live.
        unsafe {
            web_html_navigation_report_navigation_api_state_update(
                self.document().as_ptr(),
                current.session_history_entry().as_ptr(),
            );
        }

        // 5. Fire an event named currententrychange at this using NavigationCurrentEntryChangeEvent,
        //    with its navigationType attribute initialized to null and its from initialized to current.
        self.fire_currententrychange(cx.vm(), None, current);

        Ok(())
    }

    fn fire_currententrychange(
        &self,
        vm: &Vm,
        navigation_type: Option<NavigationType>,
        from: Ref<NavigationHistoryEntry>,
    ) {
        let event_init = EventInit {
            bubbles: false,
            cancelable: false,
            composed: false,
        };
        let event = NavigationCurrentEntryChangeEvent::create(
            vm,
            self.realm(),
            &Utf16String::from_utf8("currententrychange"),
            &event_init,
            navigation_type,
            from,
        );
        self.event_target.dispatch_event(event);
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-navigation-transition
    pub(crate) fn transition(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<Ref<NavigationTransition>>> {
        // The transition getter steps are to return this's transition.
        Ok(self.transition.get())
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-navigation-activation
    pub(crate) fn activation(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<Ref<NavigationActivation>>> {
        // The activation getter steps are to return this's activation.
        Ok(self.activation.get())
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-navigation-cangoback
    pub(crate) fn can_go_back(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        // The canGoBack getter steps are:

        // 1. If this has entries and events disabled, then return false.
        if self.has_entries_and_events_disabled() {
            return Ok(false);
        }

        // 2. Assert: navigation's current entry index is not −1.
        assert!(self.current_entry_index.get() != -1);

        // 3. If this's current entry index is 0, then return false.
        // 4. Return true.
        Ok(self.current_entry_index.get() != 0)
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-navigation-cangoforward
    pub(crate) fn can_go_forward(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        // The canGoForward getter steps are:

        // 1. If this has entries and events disabled, then return false.
        if self.has_entries_and_events_disabled() {
            return Ok(false);
        }

        // 2. Assert: navigation's current entry index is not −1.
        assert!(self.current_entry_index.get() != -1);

        // 3. If this's current entry index is equal to this's entry list's size − 1, then return false.
        // 4. Return true.
        Ok(self.current_entry_index.get() != self.entry_list_size() - 1)
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-navigation-navigate
    pub(crate) fn navigate(
        &self,
        cx: &BrandedCallContext<'_>,
        url: UsvString,
        options: NavigationNavigateOptions,
    ) -> WebIdlResult<NavigationResult> {
        let vm = cx.vm();

        // The navigate(options) method steps are:

        // 1. Let urlRecord be the result of parsing a URL given url, relative to this's relevant settings object.
        let url_record = relevant_settings_object(self.global_object()).parse_url(url.as_utf16_string());

        // 2. If urlRecord is failure, then return an early error result for a "SyntaxError" DOMException.
        let Some(url_record) = url_record else {
            return Ok(self.early_error_result(vm, dom_exception("SyntaxError", "Cannot navigate to Invalid URL")));
        };

        // 3. If urlRecord's scheme is "javascript", then return an early error result for a "NotSupportedError" DOMException.
        if url_record.scheme() == "javascript" {
            return Ok(self.early_error_result(
                vm,
                dom_exception("NotSupportedError", "Cannot navigate to a javascript: URL"),
            ));
        }

        // 4. Let document be this's relevant global object's associated Document.
        let document = self.document();
        let rust_url = RustUrl::from_url(&url_record);

        // 5. If options["history"] is "push", and the navigation must be a replace given urlRecord and document,
        //    then return an early error result for a "NotSupportedError" DOMException.
        // SAFETY: The Document is live, and the URL is lent for the call.
        if options.history == NavigationHistoryBehavior::Push
            && unsafe { web_html_navigation_must_be_a_replace(document.as_ptr(), &raw const rust_url) }
        {
            return Ok(self.early_error_result(
                vm,
                dom_exception(
                    "NotSupportedError",
                    "Navigation must be a replace, but push was requested",
                ),
            ));
        }

        // 6. Let state be options["state"], if it exists; otherwise, undefined.
        let state = options.state.map_or(Value::UNDEFINED, StoredValue::raw);

        // 7. Let serializedState be StructuredSerializeForStorage(state). If this throws an exception, then return an early
        //    error result for that exception.
        // NOTE: It is important to perform this step early, since serialization can invoke web developer code, which in
        //       turn might change various things we check in later steps.
        let serialized_state = match structured_serialize_session_history_state(cx, state) {
            Ok(serialized_state) => serialized_state,
            Err(exception) => return Ok(self.early_error_result(vm, exception)),
        };

        // 8. If document is not fully active, then return an early error result for an "InvalidStateError" DOMException.
        if !document.is_fully_active() {
            return Ok(self.early_error_result(vm, dom_exception("InvalidStateError", "Document is not fully active")));
        }

        // 9. If document's unload counter is greater than 0, then return an early error result for an "InvalidStateError" DOMException.
        if dom_bindings::document_unload_counter(cx, document.cell()) > 0 {
            return Ok(self.early_error_result(vm, dom_exception("InvalidStateError", "Document already unloaded")));
        }

        // AD-HOC: navigate() ignores this navigation, which would leave the promises unsettled.
        // SAFETY: The Document is live, and the URL is lent for the call.
        if unsafe { web_html_navigation_is_too_deeply_nested_to_load(document.as_ptr(), &raw const rust_url) } {
            return Ok(self.early_error_result(vm, dom_exception("AbortError", "Frame is nested too deeply")));
        }

        // 10. Let info be options["info"], if it exists; otherwise, undefined.
        let info = options.parent.info.unwrap_or(StoredValue::UNDEFINED);

        // 11. Let apiMethodTracker be the result of setting up a navigate/reload API method tracker for this given info
        //     and serializedState.
        let api_method_tracker =
            self.set_up_a_navigate_reload_api_method_tracker(vm, info, Some(serialized_state.clone()));

        // 12. Navigate document's node navigable to urlRecord using document, with historyHandling set to
        //     options["history"], navigationAPIState set to serializedState, and apiMethodTracker set to apiMethodTracker.
        // NOTE: Unlike location.assign() and friends, which are exposed across origin-domain boundaries,
        //       navigation.navigate() can only be accessed by code with direct synchronous access to the
        //       window.navigation property. Thus, we avoid the complications about attributing the source document
        //       of the navigation, and we don't need to deal with the allowed by sandboxing to navigate check and its
        //       acccompanying exceptionsEnabled flag. We just treat all navigations as if they come from the Document
        //       corresponding to this Navigation object itself (i.e., document).
        let history_handling = match options.history {
            NavigationHistoryBehavior::Auto => 0,
            NavigationHistoryBehavior::Push => 1,
            NavigationHistoryBehavior::Replace => 2,
        };
        let mut exception = HookException::new();
        // SAFETY: The slot holds no exception, the Document and the tracker are live, and the URL and the state are
        //         lent for the call.
        let completed = unsafe {
            web_html_navigation_navigate(
                &raw mut exception,
                document.as_ptr(),
                &raw const rust_url,
                history_handling,
                ak::Span::new(&serialized_state),
                tracker_into_abi(Some(api_method_tracker)),
            )
        };
        if !completed {
            return Err(hook_exception_in_realm(cx.realm(), &mut exception));
        }

        // 13. Return a navigation API method tracker-derived result for apiMethodTracker.
        Ok(self.navigation_api_method_tracker_derived_result(vm, api_method_tracker))
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-navigation-reload
    pub(crate) fn reload(
        &self,
        cx: &BrandedCallContext<'_>,
        options: NavigationReloadOptions,
    ) -> WebIdlResult<NavigationResult> {
        let vm = cx.vm();

        // The reload(options) method steps are:

        // 1. Let document be this's relevant global object's associated Document.
        let document = self.document();

        // 2. Let serializedState be StructuredSerializeForStorage(undefined).
        let mut serialized_state = serialize_null_or_undefined_for_storage(vm, self.realm(), Value::UNDEFINED);

        // 3. If options["state"] exists, then set serializedState to StructuredSerializeForStorage(options["state"]). If
        //    this throws an exception, then return an early error result for that exception.
        // NOTE: It is important to perform this step early, since serialization can invoke web developer code, which in
        //       turn might change various things we check in later steps.
        if let Some(state) = options.state.map(StoredValue::raw) {
            serialized_state = match structured_serialize_session_history_state(cx, state) {
                Ok(serialized_state) => serialized_state,
                Err(exception) => return Ok(self.early_error_result(vm, exception)),
            };
        }
        // 4. Otherwise:
        else {
            // 1. Let current be the current entry of self.
            // 2. If current is not null, then set serializedState to current's session history entry's navigation API state.
            if let Some(current) = self.current_entry_of() {
                serialized_state = current.session_history_entry().navigation_api_state();
            }
        }

        // 5. If document is not fully active, then return an early error result for an "InvalidStateError" DOMException.
        if !document.is_fully_active() {
            return Ok(self.early_error_result(vm, dom_exception("InvalidStateError", "Document is not fully active")));
        }

        // 6. If document's unload counter is greater than 0, then return an early error result for an "InvalidStateError" DOMException.
        if dom_bindings::document_unload_counter(cx, document.cell()) > 0 {
            return Ok(self.early_error_result(vm, dom_exception("InvalidStateError", "Document already unloaded")));
        }

        // 7. Let info be options["info"], if it exists; otherwise, undefined.
        let info = options.parent.info.unwrap_or(StoredValue::UNDEFINED);

        // 8. Let apiMethodTracker be the result of setting up a navigate/reload API method tracker for this given info
        //    and serializedState.
        let api_method_tracker =
            self.set_up_a_navigate_reload_api_method_tracker(vm, info, Some(serialized_state.clone()));

        // 9. Reload document's node navigable with navigationAPIState set to serializedState and apiMethodTracker set to
        //    apiMethodTracker.
        // SAFETY: The Document and the tracker are live, and the state is lent for the call.
        unsafe {
            web_html_navigation_reload(
                document.as_ptr(),
                ak::Span::new(&serialized_state),
                tracker_into_abi(Some(api_method_tracker)),
            );
        }

        // 10. Return a navigation API method tracker-derived result for apiMethodTracker.
        Ok(self.navigation_api_method_tracker_derived_result(vm, api_method_tracker))
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-navigation-traverseto
    pub(crate) fn traverse_to(
        &self,
        cx: &BrandedCallContext<'_>,
        key: Utf16String,
        options: NavigationOptions,
    ) -> WebIdlResult<NavigationResult> {
        // The traverseTo(key, options) method steps are:

        // 1. If this's current entry index is −1, then return an early error result for an "InvalidStateError" DOMException.
        if self.current_entry_index.get() == -1 {
            return Ok(self.early_error_result(
                cx.vm(),
                dom_exception(
                    "InvalidStateError",
                    "Cannot traverseTo: no current session history entry",
                ),
            ));
        }

        // 2. If this's entry list does not contain a NavigationHistoryEntry whose session history entry's navigation API key equals key,
        //    then return an early error result for an "InvalidStateError" DOMException.
        let contains_key = self
            .entry_list
            .borrow()
            .iter()
            .any(|entry| entry.session_history_entry().navigation_api_key() == key);
        if !contains_key {
            return Ok(self.early_error_result(
                cx.vm(),
                dom_exception(
                    "InvalidStateError",
                    "Cannot traverseTo: key not found in session history list",
                ),
            ));
        }

        // 3. Return the result of performing a navigation API traversal given this, key, and options.
        Ok(self.perform_a_navigation_api_traversal(cx, key, options))
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-navigation-back
    pub(crate) fn back(
        &self,
        cx: &BrandedCallContext<'_>,
        options: NavigationOptions,
    ) -> WebIdlResult<NavigationResult> {
        // The back(options) method steps are:

        // 1. If this's current entry index is −1 or 0, then return an early error result for an "InvalidStateError" DOMException.
        let current_entry_index = self.current_entry_index.get();
        if current_entry_index == -1 || current_entry_index == 0 {
            return Ok(self.early_error_result(
                cx.vm(),
                dom_exception(
                    "InvalidStateError",
                    "Cannot navigate back: no previous session history entry",
                ),
            ));
        }

        // 2. Let key be this's entry list[this's current entry index − 1]'s session history entry's navigation API key.
        let key = self
            .entry_at(current_entry_index - 1)
            .session_history_entry()
            .navigation_api_key();

        // 3. Return the result of performing a navigation API traversal given this, key, and options.
        Ok(self.perform_a_navigation_api_traversal(cx, key, options))
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-navigation-forward
    pub(crate) fn forward(
        &self,
        cx: &BrandedCallContext<'_>,
        options: NavigationOptions,
    ) -> WebIdlResult<NavigationResult> {
        // The forward(options) method steps are:

        // 1. If this's current entry index is −1 or is equal to this's entry list's size − 1,
        //    then return an early error result for an "InvalidStateError" DOMException.
        let current_entry_index = self.current_entry_index.get();
        if current_entry_index == -1 || current_entry_index == self.entry_list_size() - 1 {
            return Ok(self.early_error_result(
                cx.vm(),
                dom_exception(
                    "InvalidStateError",
                    "Cannot navigate forward: no next session history entry",
                ),
            ));
        }

        // 2. Let key be this's entry list[this's current entry index + 1]'s session history entry's navigation API key.
        let key = self
            .entry_at(current_entry_index + 1)
            .session_history_entry()
            .navigation_api_key();

        // 3. Return the result of performing a navigation API traversal given this, key, and options.
        Ok(self.perform_a_navigation_api_traversal(cx, key, options))
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#has-entries-and-events-disabled
    pub(crate) fn has_entries_and_events_disabled(&self) -> bool {
        // A Navigation navigation has entries and events disabled if the following steps return true:

        // 1. Let document be navigation's relevant global object's associated Document.
        let document = self.document();

        // 2. If document is not fully active, then return true.
        if !document.is_fully_active() {
            return true;
        }

        // 3. If document's is initial about:blank is true, then return true.
        // SAFETY: Navigation objects live on the main thread.
        if dom_bindings::document_is_initial_about_blank(unsafe { OnMainThreadByContract::new() }, document.cell()) {
            return true;
        }

        // 4. If document's origin is opaque, then return true.
        if document.origin().is_opaque() {
            return true;
        }

        // AD-HOC: Keep entries and events disabled when document.open() is called on an initial about:blank document. This
        //         behavior matches other engines.
        //         Spec issue: https://github.com/whatwg/html/issues/11811
        if self.was_initial_about_blank_opened.get() {
            return true;
        }

        // 5. Return false.
        false
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#getting-the-navigation-api-entry-index
    pub(crate) fn get_the_navigation_api_entry_index(&self, she: &SessionHistoryEntry) -> i64 {
        // To get the navigation API entry index of a session history entry she within a Navigation navigation:

        // 1. Let index be 0.
        // 2. For each nhe of navigation's entry list:
        //    1. If nhe's session history entry is equal to she, then return index.
        //    2. Increment index by 1.
        // 3. Return −1.
        self.entry_list
            .borrow()
            .iter()
            .position(|nhe| nhe.session_history_entry() == she)
            .map_or(-1, |index| i64::try_from(index).expect("an entry index fits an i64"))
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#navigation-api-early-error-result
    fn early_error_result(&self, vm: &Vm, exception: Exception) -> NavigationResult {
        // An early error result for an exception e is a NavigationResult dictionary instance given by
        // «[ "committed" → a promise rejected with e, "finished" → a promise rejected with e ]».
        let realm = self.realm();
        let reason = exception_value(vm, realm, exception);
        NavigationResult::from_promises(
            StoredPromise::create_rejected(vm, realm, reason),
            StoredPromise::create_rejected(vm, realm, reason),
        )
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#navigation-api-method-tracker-derived-result
    fn navigation_api_method_tracker_derived_result(
        &self,
        vm: &Vm,
        api_method_tracker: TrackerRef,
    ) -> NavigationResult {
        // To compute the navigation API method tracker-derived result for a navigation API method tracker-or-null
        // apiMethodTracker:

        // 1. If apiMethodTracker is pending, then return an early error result for an "AbortError" DOMException.
        if api_method_tracker.pending.get() {
            return self.early_error_result(vm, dom_exception("AbortError", "Navigation aborted"));
        }

        // 2. Return a NavigationResult dictionary instance given by «[ "committed" → apiMethodTracker's committed
        //    promise, "finished" → apiMethodTracker's finished promise ]».
        NavigationResult::from_promises(
            api_method_tracker.committed_promise,
            api_method_tracker.finished_promise,
        )
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#set-up-a-navigate/reload-api-method-tracker
    fn set_up_a_navigate_reload_api_method_tracker(
        &self,
        vm: &Vm,
        info: StoredValue,
        serialized_state: Option<Vec<u8>>,
    ) -> TrackerRef {
        // To set up a navigate/reload API method tracker given a Navigation navigation, a JavaScript value info, and a
        // serialized state-or-null serializedState:

        // 1. Let committedPromise and finishedPromise be new promises created in navigation's relevant realm.
        let committed_promise = StoredPromise::create(vm, self.realm());
        let finished_promise = StoredPromise::create(vm, self.realm());

        // 2. Mark as handled finishedPromise.
        // NOTE: The web developer doesn’t necessarily care about finishedPromise being rejected:
        //       - They might only care about committedPromise.
        //       - They could be doing multiple synchronous navigations within the same task,
        //         in which case all but the last will be aborted (causing their finishedPromise to reject).
        //         This could be an application bug, but also could just be an emergent feature of disparate
        //         parts of the application overriding each others' actions.
        //       - They might prefer to listen to other transition-failure signals instead of finishedPromise, e.g.,
        //         the navigateerror event, or the navigation.transition.finished promise.
        //       As such, we mark it as handled to ensure that it never triggers unhandledrejection events.
        finished_promise.mark_as_handled(vm);

        // 3. Return a new navigation API method tracker with:
        //     navigation object:  navigation
        //     key:                null
        //     info:               info
        //     serialized state:   serializedState
        //     committed-to entry: null
        //     committed promise:  committedPromise
        //     finished promise:   finishedPromise
        //     pending:            false if navigation has entries and events disabled; otherwise true
        let pending = !self.has_entries_and_events_disabled();
        NAVIGATION_API_METHOD_TRACKER_CLASS.allocate(vm, |_| NavigationApiMethodTracker {
            navigation: self.this(vm),
            key: None,
            info: Cell::new(info),
            serialized_state: RefCell::new(serialized_state),
            committed_to_entry: Cell::new(None),
            committed_promise,
            finished_promise,
            pending: Cell::new(pending),
        })
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#add-an-upcoming-traverse-api-method-tracker
    fn add_an_upcoming_traverse_api_method_tracker(
        &self,
        vm: &Vm,
        destination_key: Utf16String,
        info: StoredValue,
    ) -> TrackerRef {
        // To add an upcoming traverse API method tracker given a Navigation navigation, a string destinationKey, and a JavaScript value info:

        // 1. Let committedPromise and finishedPromise be new promises created in navigation's relevant realm.
        let committed_promise = StoredPromise::create(vm, self.realm());
        let finished_promise = StoredPromise::create(vm, self.realm());

        // 2. Mark as handled finishedPromise.
        // NOTE: See the previous discussion about why this is done
        //       https://html.spec.whatwg.org/multipage/nav-history-apis.html#note-mark-as-handled-navigation-api-finished
        finished_promise.mark_as_handled(vm);

        // 3. Let apiMethodTracker be a new navigation API method tracker with:
        //     navigation object: navigation
        //     key:               destinationKey
        //     info:              info
        //     serialized state:  null
        //     committed-to entry: null
        //     committed promise:  committedPromise
        //     finished promise:  finishedPromise
        //     pending:           false
        let api_method_tracker = NAVIGATION_API_METHOD_TRACKER_CLASS.allocate(vm, |_| NavigationApiMethodTracker {
            navigation: self.this(vm),
            key: Some(destination_key.clone()),
            info: Cell::new(info),
            serialized_state: RefCell::new(None),
            committed_to_entry: Cell::new(None),
            committed_promise,
            finished_promise,
            pending: Cell::new(false),
        });

        // 4. Set navigation's upcoming traverse API method trackers[destinationKey] to apiMethodTracker.
        self.upcoming_traverse_api_method_trackers
            .borrow_mut(vm)
            .insert(NavigationApiKey(destination_key), api_method_tracker);

        // 5. Return apiMethodTracker.
        api_method_tracker
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#performing-a-navigation-api-traversal
    fn perform_a_navigation_api_traversal(
        &self,
        cx: &BrandedCallContext<'_>,
        key: Utf16String,
        options: NavigationOptions,
    ) -> NavigationResult {
        let vm = cx.vm();

        // To perform a navigation API traversal given a Navigation navigation, a string key, and a NavigationOptions options:

        // 1. Let document be this's relevant global object's associated Document.
        let document = self.document();

        // 2. If document is not fully active, then return an early error result for an "InvalidStateError" DOMException.
        if !document.is_fully_active() {
            return self.early_error_result(vm, dom_exception("InvalidStateError", "Document is not fully active"));
        }

        // 3. If document's unload counter is greater than 0, then return an early error result for an "InvalidStateError" DOMException.
        if dom_bindings::document_unload_counter(cx, document.cell()) > 0 {
            return self.early_error_result(vm, dom_exception("InvalidStateError", "Document already unloaded"));
        }

        // 4. Let current be the current entry of navigation.
        let current = self
            .current_entry_of()
            .expect("a navigation with entries has a current entry");

        // 5. If key equals current's session history entry's navigation API key, then return
        //    «[ "committed" → a promise resolved with current, "finished" → a promise resolved with current ]».
        if key == current.session_history_entry().navigation_api_key() {
            let current = Value::from_object(wrap(cx, current));
            return NavigationResult::from_promises(
                StoredPromise::create_resolved(vm, cx.realm(), current),
                StoredPromise::create_resolved(vm, cx.realm(), current),
            );
        }

        // 6. If navigation's upcoming traverse API method trackers[key] exists,
        //    then return a navigation API method tracker-derived result for navigation's upcoming traverse API method trackers[key].
        let upcoming_tracker = self
            .upcoming_traverse_api_method_trackers
            .borrow()
            .get(&NavigationApiKey(key.clone()))
            .copied();
        if let Some(tracker) = upcoming_tracker {
            return self.navigation_api_method_tracker_derived_result(vm, tracker);
        }

        // 7. Let info be options["info"], if it exists; otherwise, undefined.
        let info = options.info.unwrap_or(StoredValue::UNDEFINED);

        // 8. Let apiMethodTracker be the result of adding an upcoming traverse API method tracker for navigation given key and info.
        let api_method_tracker = self.add_an_upcoming_traverse_api_method_tracker(vm, key.clone(), info);

        // 9. Let navigable be document's node navigable.
        // 10. Let traversable be navigable's traversable navigable.
        // 11. Let sourceSnapshotParams be the result of snapshotting source snapshot params given document.
        // 12. Append the following session history traversal steps to traversable:
        // NB: The UI process runs these steps. This process rejects apiMethodTracker's finished promise when they say
        //     to, in web_rust_navigation_traversal_rejected() and web_rust_navigation_traversal_completed().
        // 4. Let result be the result of applying the traverse history step given by targetSHE's step to traversable,
        //    given sourceSnapshotParams, navigable, and "none".
        // SAFETY: The Navigation, the Document and the tracker are live, and the key is lent for the call.
        unsafe {
            web_html_navigation_request_traversal(
                cell_into_abi(self.this(vm)),
                document.as_ptr(),
                key.raw_identity(),
                tracker_into_abi(Some(api_method_tracker)),
            );
        }

        // 13. Return a navigation API method tracker-derived result for apiMethodTracker.
        self.navigation_api_method_tracker_derived_result(vm, api_method_tracker)
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#abort-the-ongoing-navigation
    pub(crate) fn abort_the_ongoing_navigation(&self, vm: &Vm, error: Option<Value>) {
        // To abort the ongoing navigation given a Navigation navigation and an optional DOMException error:

        // 1. Let event be navigation's ongoing navigate event.
        // 2. Assert: event is not null.
        let event = self
            .ongoing_navigate_event
            .get()
            .expect("there is an ongoing navigate event");

        // 3. Set navigation's focus changed during ongoing navigation to false.
        self.focus_changed_during_ongoing_navigation.set(false);

        // 4. Set navigation's suppress normal scroll restoration during ongoing navigation to false.
        self.suppress_normal_scroll_restoration_during_ongoing_navigation
            .set(false);

        // 5. If error was not given, then let error be a new "AbortError" DOMException created in navigation's relevant realm.
        let error = error
            .unwrap_or_else(|| exception_value(vm, self.realm(), dom_exception("AbortError", "Navigation aborted")));

        // 6. If event's dispatch flag is set, then set event's canceled flag to true.
        // AD-HOC: Only when event's cancelable attribute value is true. See https://github.com/whatwg/html/pull/13321
        if event.event().core().dispatch() && event.event().core().cancelable() {
            event.event().core().set_canceled();
        }

        // 7. Abort event given error.
        self.abort_a_navigate_event(vm, event, error);
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#abort-a-navigateevent
    fn abort_a_navigate_event(&self, vm: &Vm, event: Ref<NavigateEvent>, reason: Value) {
        let realm = self.realm();

        // 1. Let navigation be event's relevant global object's navigation API.
        // NB: Navigation is `self`.

        // AD-HOC: Aborting can be triggered from session history traversal tasks with no JavaScript on the stack, and
        //         both the abort signal and the promise rejections below run script.
        with_temporary_execution_context_and_callbacks(realm, || {
            // 2. Set navigation's ongoing navigate event to null.
            self.ongoing_navigate_event.set(None);

            // AD-HOC: An aborted intercepted traverse must not be resumed. See https://github.com/whatwg/html/issues/12362.
            if let Some((namespace_id, local_id)) = event.resume_traversal_operation_id() {
                // SAFETY: The Window is live.
                unsafe { web_html_navigation_revoke_history_operation(self.window.as_ptr(), namespace_id, local_id) };
            }

            // 5. Let apiMethodTracker be navigation's ongoing API method tracker.
            // 6. If apiMethodTracker is non-null, then reject the finished promise for apiMethodTracker with reason.
            // AD-HOC: This runs before signaling abort, since an abort handler can start a new navigation. Its inner navigate
            //         event firing algorithm asserts that no API method tracker is ongoing, and leaving this one in place would
            //         reject the new navigation's tracker instead.
            if let Some(tracker) = self.ongoing_api_method_tracker.get() {
                self.reject_the_finished_promise(vm, tracker, reason);
            }

            // 3. Signal abort on event's abort controller given reason.
            event.abort_controller().signal().signal_abort(vm, Some(reason), realm);

            // 4. Let errorInfo be the result of extracting error information from reason.
            // 7. Fire an event named navigateerror at navigation using ErrorEvent, with additional attributes initialized
            //    according to errorInfo.
            let error_info = extract_error_information(vm, reason);
            let event = error_info.create_error_event(vm, realm, "navigateerror", false);
            self.event_target.dispatch_event(event);

            // 8. If navigation's transition is null, then return.
            let Some(transition) = self.transition.get() else {
                return;
            };

            // 9. Reject navigation's transition's committed promise with reason.
            transition.committed_promise().reject(vm, reason);

            // 10. Reject navigation's transition's finished promise with reason.
            transition.finished_promise().reject(vm, reason);

            // 11. Set navigation's transition to null.
            self.transition.set(None);
        });
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#navigation-api-method-tracker-clean-up
    fn clean_up(&self, vm: &Vm, api_method_tracker: TrackerRef) {
        // 1. Let navigation be apiMethodTracker's navigation object.
        assert!(is_same_navigation(&api_method_tracker.navigation, self));

        // 2. If navigation's ongoing API method tracker is apiMethodTracker, then set navigation's ongoing API method tracker to null.
        if self.ongoing_api_method_tracker.get() == Some(api_method_tracker) {
            self.ongoing_api_method_tracker.set(None);
        }
        // 3. Otherwise:
        else {
            // 1. Let key be apiMethodTracker's key.
            // 2. Assert: key is not null.
            let key = api_method_tracker
                .key
                .clone()
                .expect("an upcoming traverse API method tracker has a key");

            // 3. Assert: navigation's upcoming traverse API method trackers[key] exists.
            // 4. Remove navigation's upcoming traverse API method trackers[key].
            let removed = self
                .upcoming_traverse_api_method_trackers
                .borrow_mut(vm)
                .remove(&NavigationApiKey(key));
            assert!(removed.is_some());
        }
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#reject-the-finished-promise
    fn reject_the_finished_promise(&self, vm: &Vm, api_method_tracker: TrackerRef, exception: Value) {
        // 1. Reject apiMethodTracker's committed promise with exception.
        // NOTE: This will do nothing if apiMethodTracker's committed promise was previously resolved
        //       via notify about the committed-to entry.
        api_method_tracker.committed_promise.reject(vm, exception);

        // 2. Reject apiMethodTracker's finished promise with exception.
        api_method_tracker.finished_promise.reject(vm, exception);

        // 3. Clean up apiMethodTracker.
        self.clean_up(vm, api_method_tracker);
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#resolve-the-finished-promise
    fn resolve_the_finished_promise(&self, vm: &Vm, api_method_tracker: TrackerRef) {
        // 1. Assert: apiMethodTracker's committed-to entry is not null.
        let committed_to_entry = api_method_tracker
            .committed_to_entry
            .get()
            .expect("a finished navigation has a committed-to entry");

        // 2. Resolve apiMethodTracker's finished promise with its committed-to entry.
        api_method_tracker.finished_promise.resolve(vm, committed_to_entry);

        // 3. Clean up apiMethodTracker.
        self.clean_up(vm, api_method_tracker);
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#notify-about-the-committed-to-entry
    fn notify_about_the_committed_to_entry(
        &self,
        vm: &Vm,
        api_method_tracker: TrackerRef,
        nhe: Ref<NavigationHistoryEntry>,
    ) {
        // 1. Set apiMethodTracker's committed-to entry to nhe.
        api_method_tracker.committed_to_entry.set(Some(nhe));

        // 2. If apiMethodTracker's serialized state is not null, then set nhe's session history entry's navigation API state to apiMethodTracker's serialized state.'
        // NOTE: If it's null, then we're traversing to nhe via navigation.traverseTo(), which does not allow changing the state.
        // NOTE: At this point, apiMethodTracker's serialized state is no longer needed.
        //       Implementations might want to clear it out to avoid keeping it alive for the lifetime of the navigation API method tracker.
        let serialized_state = api_method_tracker.serialized_state.borrow_mut().take();
        if let Some(serialized_state) = serialized_state {
            nhe.session_history_entry().set_navigation_api_state(&serialized_state);
        }

        // 3. Resolve apiMethodTracker's committed promise with nhe.
        with_temporary_execution_context(self.realm(), || {
            api_method_tracker.committed_promise.resolve(vm, nhe);
        });
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#navigate-event-intercept-commit-handler-steps
    fn run_the_navigate_event_intercept_commit_handler_steps(
        &self,
        vm: &Vm,
        event: Ref<NavigateEvent>,
        api_method_tracker: Option<TrackerRef>,
    ) {
        assert!(!event.has_started_navigate_event_intercept_commit_handler_steps());
        event.set_has_started_navigate_event_intercept_commit_handler_steps();

        let realm = self.realm();

        // 1. Let promisesList be an empty list.
        // 2. For each handler of event's navigation handler list:
        //    1. Append the result of invoking handler with an empty arguments list to promisesList.
        let promises_list = MarkedVec::new(vm);
        let mut index = 0;
        while let Some(handler) = event.navigation_handler(index) {
            promises_list.push(handler.invoke(vm, (), ()).raw());
            index += 1;
        }

        // 3. If promisesList's size is 0, then set promisesList to « a promise resolved with undefined ».
        // NOTE: There is a subtle timing difference between how waiting for all schedules its success and failure
        //       steps when given zero promises versus ≥1 promises. For most uses of waiting for all, this does not matter.
        //       However, with this API, there are so many events and promise handlers which could fire around the same time
        //       that the difference is pretty easily observable: it can cause the event/promise handler sequence to vary.
        //       (Some of the events and promises involved include: navigatesuccess / navigateerror, currententrychange,
        //       dispose, apiMethodTracker's promises, and the navigation.transition.finished promise.)
        if promises_list.is_empty() {
            promises_list.push(StoredPromise::create_resolved(vm, realm, Value::UNDEFINED).raw());
        }

        // 4. Wait for all of promisesList, with the following success steps:
        wait_for_all(
            vm,
            realm,
            &promises_list.values(),
            (self.this(vm), event, api_method_tracker),
            |vm, (navigation, event, api_method_tracker)| {
                // 1. If event's relevant global object's associated Document is not fully active, then abort these
                //    steps.
                if !event.window().associated_document().is_fully_active() {
                    return;
                }

                // 2. If event's abort controller's signal is aborted, then abort these steps.
                if event.abort_controller_signal_is_aborted() {
                    return;
                }

                // 3. Assert: event equals navigation's ongoing navigate event.
                assert!(navigation.ongoing_navigate_event.get() == Some(event));

                // 4. Set navigation's ongoing navigate event to null.
                navigation.ongoing_navigate_event.set(None);

                // 6. If apiMethodTracker is non-null, then resolve the finished promise for apiMethodTracker.
                // AD-HOC: This runs before finishing the event, since resetting the focus can start a new navigation
                //         from a blur handler, and its inner navigate event firing algorithm asserts that no API method
                //         tracker is ongoing.
                if let Some(api_method_tracker) = api_method_tracker {
                    navigation.resolve_the_finished_promise(vm, api_method_tracker);
                }

                // 5. Finish event given true.
                event.finish(vm, true);

                // 7. Fire an event named navigatesuccess at navigation.
                let navigatesuccess = Event::create(navigation.realm(), "navigatesuccess", false, false, false);
                navigation.event_target.dispatch_event(navigatesuccess);

                // 8. If navigation's transition is not null, then resolve navigation's transition's finished promise with undefined.
                if let Some(transition) = navigation.transition.get() {
                    transition.finished_promise().resolve(vm, ());
                }

                // 9. Set navigation's transition to null.
                navigation.transition.set(None);
            },
            // and the following failure step given reason: process navigate event handler failure given event and reason.
            |vm, (navigation, event, _), reason| {
                navigation.process_navigate_event_handler_failure(vm, event, reason);
            },
        );
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#process-navigate-event-handler-failure
    fn process_navigate_event_handler_failure(&self, vm: &Vm, event: Ref<NavigateEvent>, reason: Value) {
        // 1. If event's relevant global object's associated Document is not fully active, then return.
        if !event.window().associated_document().is_fully_active() {
            return;
        }

        // 2. If event's abort controller's signal is aborted, then return.
        if event.abort_controller_signal_is_aborted() {
            return;
        }

        // 3. Assert: event is event's relevant global object's navigation API's ongoing navigate event.
        assert!(self.ongoing_navigate_event.get() == Some(event));

        // AD-HOC: Settle the ongoing API method tracker before finishing the event, see the navigate event intercept
        //         commit handler steps.
        if let Some(tracker) = self.ongoing_api_method_tracker.get() {
            self.reject_the_finished_promise(vm, tracker, reason);
        }

        // 4. If event's interception state is not "intercepted", then finish event given false.
        if event.interception_state() != InterceptionState::Intercepted {
            event.finish(vm, false);
        }

        // 5. Abort event given reason.
        self.abort_a_navigate_event(vm, event, reason);
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#inner-navigate-event-firing-algorithm
    #[allow(clippy::too_many_arguments, reason = "these are the parameters of the algorithm")]
    fn inner_navigate_event_firing_algorithm(
        &self,
        vm: &Vm,
        navigation_type: NavigationType,
        destination: Ref<NavigationDestination>,
        user_involvement: UserNavigationInvolvement,
        source_element: Option<CppCell>,
        form_data: Option<Ref<FormData>>,
        download_request_filename: Option<Utf16String>,
        classic_history_api_state: Option<Vec<u8>>,
        mut api_method_tracker: Option<TrackerRef>,
    ) -> bool {
        // NOTE: Specification assumes that ongoing navigation event is cancelled before dispatching next navigation event.
        if self.ongoing_navigate_event.get().is_some() {
            self.abort_the_ongoing_navigation(vm, None);
        }

        let realm = self.realm();

        // 1. If navigation has entries and events disabled:
        // NOTE: These assertions holds because traverseTo(), back(), and forward() will immediately fail when entries and
        //       events are disabled (since there are no entries to traverse to).
        if self.has_entries_and_events_disabled() {
            // 1. Assert: navigation's ongoing API method tracker is null.
            assert!(self.ongoing_api_method_tracker.get().is_none());

            // 2. Assert: navigation's upcoming traverse API method trackers is empty.
            assert!(self.upcoming_traverse_api_method_trackers.borrow().is_empty());

            // 3. Assert: apiMethodTracker is null.
            assert!(api_method_tracker.is_none());

            // 4. Return true.
            return true;
        }

        // 2. Assert: navigation's ongoing API method tracker is null.
        assert!(self.ongoing_api_method_tracker.get().is_none());

        // 3. If destination's entry is non-null:
        if let Some(destination_entry) = destination.navigation_history_entry() {
            // 1. Assert: apiMethodTracker is null.
            // NOTE: apiMethodTracker is passed as an argument only for navigate() and reload() calls.
            assert!(api_method_tracker.is_none());

            // 2. Let destinationKey be destination's entry's key.
            let destination_key = destination_entry.key_of();

            // 3. Assert: destinationKey is not the empty string.
            assert!(!destination_key.is_empty());

            // 4. If navigation's upcoming traverse API method trackers[destinationKey] exists:
            // 1. Set apiMethodTracker to navigation's upcoming traverse API method trackers[destinationKey].
            // 2. Remove navigation's upcoming traverse API method trackers[destinationKey].
            let tracker = self
                .upcoming_traverse_api_method_trackers
                .borrow_mut(vm)
                .remove(&NavigationApiKey(destination_key));
            if let Some(tracker) = tracker {
                api_method_tracker = Some(tracker);
            }
        }

        // 4. If apiMethodTracker is not null:
        if let Some(tracker) = api_method_tracker {
            // 1. Set navigation's ongoing API method tracker to apiMethodTracker.
            self.ongoing_api_method_tracker.set(Some(tracker));

            // 2. Set apiMethodTracker's pending to false.
            tracker.pending.set(false);
        }

        // 5. Let navigable be navigation's relevant global object's navigable.
        let window = &self.window;

        // 6. Let document be navigation's relevant global object's associated Document.
        let document = self.document();

        // 17. Set event's abort controller to a new AbortController created in navigation's relevant realm.
        // AD-HOC: Set on the NavigateEvent at its creation, which comes later.
        let abort_controller = AbortController::create(vm);

        // 7.  If document can have its URL rewritten to destination's URL,
        //     and either destination's is same document is true or navigationType is not "traverse",
        //     then initialize event's canIntercept to true. Otherwise, initialize it to false.
        let destination_url = destination.raw_url();
        let can_intercept = can_have_its_url_rewritten(&document, &destination_url)
            && (destination.is_same_document() || navigation_type != NavigationType::Traverse);

        // 8. Let traverseCanBeCanceled be true if all of the following are true:
        //      - navigable is a top-level traversable;
        //      - destination's is same document is true; and
        //      - either userInvolvement is not "browser UI", or navigation's relevant global object has history-action activation.
        //     Otherwise, let it be false.
        // SAFETY: The Window is live.
        let traverse_can_be_canceled =
            unsafe { web_html_navigation_navigable_is_top_level_traversable(window.as_ptr()) }
                && destination.is_same_document()
                && (user_involvement != UserNavigationInvolvement::BrowserUi
                // SAFETY: The Window is live.
                || unsafe { web_html_navigation_has_history_action_activation(window.as_ptr()) });

        // 9. If either:
        //      - navigationType is not "traverse"; or
        //      - traverseCanBeCanceled is true
        //     then initialize event's cancelable to true. Otherwise, initialize it to false.
        let cancelable = navigation_type != NavigationType::Traverse || traverse_can_be_canceled;

        // 10. Initialize event's type to "navigate".
        // 11. Initialize event's navigationType to navigationType.
        // 12. Initialize event's destination to destination.
        // 13. Initialize event's downloadRequest to downloadRequestFilename.
        // AD-HOC: These happen when the event is created below.

        // 14. If apiMethodTracker is not null, then initialize event's info to apiMethodTracker's info. Otherwise, initialize it to undefined.
        // NOTE: At this point apiMethodTracker's info is no longer needed and can be nulled out instead of keeping it alive for the lifetime of the navigation API method tracker.
        let info = match api_method_tracker {
            Some(tracker) => tracker.info.replace(StoredValue::UNDEFINED),
            None => StoredValue::UNDEFINED,
        };

        // FIXME: 15. Initialize event's hasUAVisualTransition to true if a visual transition, to display a cached rendered state
        //     of the document's latest entry, was done by the user agent. Otherwise, initialize it to false.
        let has_ua_visual_transition = false;

        // 16. If sourceElement is non-null and sourceElement's node document's origin and document's origin are not
        //     same origin-domain, then set sourceElement to null.
        let source_element = source_element.filter(|element| {
            // SAFETY: The Document and the Element are live.
            unsafe {
                web_html_navigation_is_same_origin_domain_with_element_document(document.as_ptr(), element.as_ptr())
            }
        });

        // 17. Initialize event's sourceElement to sourceElement.
        // NB: This happens when the event is created below.

        // 18. Initialize event's signal to event's abort controller's signal.
        let signal = abort_controller.signal();

        // 19. Let currentURL be document's URL.
        let current_url = document.url();

        // 20. If all of the following are true:
        //  - event's classic history API state is null;
        //  - destination's is same document is true;
        //  - destination's URL equals currentURL with exclude fragments set to true; and
        //  - destination's URL's fragment is not identical to currentURL's fragment,
        //  then initialize event's hashChange to true. Otherwise, initialize it to false.
        let hash_change = classic_history_api_state.is_none()
            && destination.is_same_document()
            && destination_url.serialize(ExcludeFragment::Yes) == current_url.serialize(ExcludeFragment::Yes)
            && destination_url.fragment() != current_url.fragment();

        // 21. If userInvolvement is not "none", then initialize event's userInitiated to true. Otherwise, initialize it to false.
        let user_initiated = user_involvement != UserNavigationInvolvement::None;

        // 22. If formDataEntryList is not null, then initialize event's formData to a new FormData created in navigation's relevant realm,
        //     associated to formDataEntryList. Otherwise, initialize it to null.
        // NB: The caller passes the FormData, which it creates from formDataEntryList.

        // AD-HOC: *Now* we have all the info required to create the event.
        // AD-HOC: The classic history API state is supposed to be set in "fire a <type> navigate event", and is only
        //         non-null when we're doing a push or replace. We set it here because we create the event here.
        let event = NavigateEvent::create(
            vm,
            window,
            &Utf16String::from_utf8("navigate"),
            NavigateEventFields {
                cancelable,
                navigation_type,
                destination,
                can_intercept,
                user_initiated,
                hash_change,
                abort_controller: Some(abort_controller),
                signal,
                form_data,
                download_request: download_request_filename,
                info,
                has_ua_visual_transition,
                source_element,
                classic_history_api_state,
            },
        );

        // 23. Assert: navigation's ongoing navigate event is null.
        assert!(self.ongoing_navigate_event.get().is_none());

        // 24. Set navigation's ongoing navigate event to event.
        self.ongoing_navigate_event.set(Some(event));

        // 25. Set navigation's focus changed during ongoing navigation to false.
        self.focus_changed_during_ongoing_navigation.set(false);

        // 26. Set navigation's suppress normal scroll restoration during ongoing navigation to false.
        self.suppress_normal_scroll_restoration_during_ongoing_navigation
            .set(false);

        // 27. Let dispatchResult be the result of dispatching event at navigation.
        let dispatch_result = self.event_target.dispatch_event(event);

        // 28. If dispatchResult is false:
        if !dispatch_result {
            // 1. If navigationType is "traverse", then consume history-action user activation given navigation's relevant global object.
            if navigation_type == NavigationType::Traverse {
                // SAFETY: The Window is live.
                unsafe { web_html_navigation_consume_history_action_user_activation(window.as_ptr()) };
            }

            // 2. If event's abort controller's signal is not aborted, then abort the ongoing navigation given navigation.
            if !event.abort_controller_signal_is_aborted() {
                self.abort_the_ongoing_navigation(vm, None);
            }

            // 3. Return false.
            return false;
        }

        // AD-HOC: If event's abort controller's signal is aborted, inform the navigation API about aborting
        //         navigation in navigable and return true, so an uncancelable traversal proceeds without creating a
        //         navigation transition or acting on the ongoing navigate event of a navigation started while aborting.
        //         See https://github.com/whatwg/html/pull/13321
        if event.abort_controller_signal_is_aborted() {
            // SAFETY: The Document is live.
            unsafe { web_html_navigation_inform_the_navigation_api_about_aborting_navigation(document.as_ptr()) };
            return true;
        }

        // 29. If event's interception state is not "none":
        if event.interception_state() != InterceptionState::None {
            // AD-HOC: A traverse navigate event fires from a session history traversal task with no JavaScript on the
            //         stack, and creating the transition's promises needs a running execution context.
            with_temporary_execution_context(realm, || {
                // 1. Let fromNHE be the current entry of navigation.
                // 2. Assert: fromNHE is not null.
                let from_nhe = self
                    .current_entry_of()
                    .expect("a navigation with entries has a current entry");

                // 3. Set navigation's transition to a new NavigationTransition created in navigation's relevant realm, with
                //    navigation type: navigationType
                //    from entry: fromNHE
                //    destination: event's destination
                //    committed promise: a new promise created in navigation's relevant realm
                //    finished promise: a new promise created in navigation's relevant realm
                let transition = NavigationTransition::create(
                    vm,
                    navigation_type,
                    from_nhe,
                    event.destination_object(),
                    create_promise(vm, realm),
                    create_promise(vm, realm),
                );
                self.transition.set(Some(transition));

                // 4. Mark as handled navigation's transition's finished promise.
                // NOTE: See the discussion about other finished promises to understand why this is done.
                transition.finished_promise().mark_as_handled(vm);

                // 5. Mark as handled navigation's transition's committed promise.
                transition.committed_promise().mark_as_handled(vm);
            });
        }

        // 30. If event's navigation precommit handler list is empty then commit event given apiMethodTracker.
        if !event.has_navigation_precommit_handlers() {
            self.commit_a_navigate_event(vm, event, api_method_tracker);
        }
        // 31. Otherwise:
        else {
            // NB: Like for the transition above, the precommit handlers can be invoked from a session history traversal
            //     task with no JavaScript on the stack.
            with_temporary_execution_context_and_callbacks(realm, || {
                // 1. Let precommitController be a new NavigationPrecommitController created in navigation's relevant realm,
                //    whose event is event.
                let precommit_controller = NavigationPrecommitController::create(vm, event);
                let precommit_controller_value =
                    Value::from_object(with_call_context(vm, realm, |cx| wrap(cx, precommit_controller)));

                // 2. Let precommitPromisesList be an empty list.
                // 3. For each handler of event's navigation precommit handler list:
                //    1. Append the result of invoking handler with « precommitController » to precommitPromisesList.
                let precommit_promises_list = MarkedVec::new(vm);
                let mut index = 0;
                while let Some(handler) = event.navigation_precommit_handler(index) {
                    precommit_promises_list.push(handler.invoke(vm, (), (precommit_controller_value,)).raw());
                    index += 1;
                }

                // 4. Wait for all precommitPromisesList with the following success steps: commit event given apiMethodTracker,
                //    and the following failure step given reason: process navigate event handler failure given event and
                //    reason.
                wait_for_all(
                    vm,
                    realm,
                    &precommit_promises_list.values(),
                    (self.this(vm), event, api_method_tracker),
                    |vm, (navigation, event, api_method_tracker)| {
                        navigation.commit_a_navigate_event(vm, event, api_method_tracker);
                    },
                    |vm, (navigation, event, _), reason| {
                        navigation.process_navigate_event_handler_failure(vm, event, reason);
                    },
                );
            });
        }

        // 32. If event's interception state is "none", then return true.
        // 33. Return false.
        event.interception_state() == InterceptionState::None
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#commit-a-navigate-event
    fn commit_a_navigate_event(&self, vm: &Vm, event: Ref<NavigateEvent>, api_method_tracker: Option<TrackerRef>) {
        // 1. Let navigation be event's target.
        // NB: Navigation is `self`.

        // 2. Let navigable be event's relevant global object's navigable.
        let window = event.window().clone();

        // 3. If event's relevant global object's associated Document is not fully active, then return.
        let document = window.associated_document();
        if !document.is_fully_active() {
            return;
        }

        // 4. If event's abort controller's signal is aborted, then return.
        if event.abort_controller_signal_is_aborted() {
            return;
        }

        // 5. Let endResultIsSameDocument be true if event's interception state is not "none" or event's destination's
        //    is same document is true.
        let end_result_is_same_document =
            event.interception_state() != InterceptionState::None || event.destination_object().is_same_document();

        // 6. Prepare to run script given navigation's relevant settings object.
        // NOTE: There's a massive spec note here
        with_temporary_execution_context_and_callbacks(window.realm(), || {
            let navigation_type = event.raw_navigation_type();

            // 7. If event's interception state is not "none":
            if event.interception_state() != InterceptionState::None {
                // 1. Set event's interception state to "committed".
                event.set_interception_state(InterceptionState::Committed);

                // 2. Switch on event's navigationType:
                match navigation_type {
                    // - "traverse":
                    NavigationType::Traverse => {
                        // 1. Set navigation's suppress normal scroll restoration during ongoing navigation to true.
                        // NOTE: If event's scroll behavior was set to "after-transition", then scroll restoration will happen as part of finishing
                        //       the relevant NavigateEvent. Otherwise, there will be no scroll restoration. That is, no navigation which is intercepted
                        //       by intercept() goes through the normal scroll restoration process; scroll restoration for such navigations
                        //       is either done manually, by the web developer, or is done after the transition.
                        self.suppress_normal_scroll_restoration_during_ongoing_navigation
                            .set(true);

                        // 2. Let userInvolvement be "none".
                        // 3. If event's userInitiated is true, then set userInvolvement to "activation".
                        // NOTE: At this point after interception, it is not consequential whether the
                        //       activation was a result of browser UI.
                        let user_involvement_for_resume = if event.is_user_initiated() {
                            UserNavigationInvolvement::Activation
                        } else {
                            UserNavigationInvolvement::None
                        };

                        // 4. Append the following session history traversal steps to navigable's traversable navigable:
                        //    1. Resume applying the traverse history step given event's destination's entry's session history
                        //       entry's step, navigable's traversable navigable, and userInvolvement.
                        // NOTE: When resuming a traverse, we are already past the cancelation, initiator, and source snapshot
                        //       checks, and this traversal has already been determined to be a same-document traversal.
                        // NB: The committed navigate event remains ongoing until the same-document entry update runs the
                        //     navigate event intercept commit handler steps, so the operation must preserve it.
                        let destination_entry = event
                            .destination_object()
                            .navigation_history_entry()
                            .expect("a traverse destination has an entry");
                        let target_step = destination_entry.session_history_entry().step();
                        let (mut namespace_id, mut local_id) = (0, 0);
                        // SAFETY: The Window is live.
                        unsafe {
                            web_html_navigation_resume_traverse(
                                window.as_ptr(),
                                target_step,
                                user_involvement_for_resume.to_u8(),
                                &mut namespace_id,
                                &mut local_id,
                            );
                        }
                        event.set_resume_traversal_operation_id((namespace_id, local_id));
                    }

                    // - "push"
                    // - "replace":
                    //   Run the URL and history update steps given event's relevant global object's associated Document and event's
                    //   destination's URL, with serializedData set to event's classic history API state and historyHandling set to
                    //   event's navigationType.
                    NavigationType::Push | NavigationType::Replace => {
                        // INTEROP: Without a classic history API state, the spec gives the pushed entry the state of the
                        //          active entry. Other engines push it with a null state, as a push without
                        //          interception does.
                        let null_state;
                        let serialized_data = match event.classic_history_api_state() {
                            None if navigation_type == NavigationType::Push => {
                                null_state = serialize_null_or_undefined_for_storage(vm, window.realm(), Value::NULL);
                                Some(null_state.as_slice())
                            }
                            state => state,
                        };
                        perform_url_and_history_update_steps(
                            &document,
                            &event.destination_object().raw_url(),
                            serialized_data,
                            navigation_type == NavigationType::Push,
                        );
                    }

                    // - "reload":
                    //   Update the navigation API entries for a same-document navigation given navigation, navigable's active session
                    //   history entry, and "reload".
                    NavigationType::Reload => {
                        // SAFETY: The Window is live, and LibWeb returns the live active session history entry of its
                        //         navigable.
                        let active_entry = unsafe {
                            SessionHistoryEntry::from_raw(web_html_navigation_active_session_history_entry(
                                window.as_ptr(),
                            ))
                        };
                        self.update_the_navigation_api_entries_for_a_same_document_navigation(
                            vm,
                            active_entry,
                            NavigationType::Reload,
                        );
                    }
                }
            }

            let event_was_intercepted = event.interception_state() != InterceptionState::None;
            let same_document_entry_update_will_run_commit_handler_steps = end_result_is_same_document
                && (navigation_type == NavigationType::Traverse
                    || (!event_was_intercepted
                        && matches!(navigation_type, NavigationType::Push | NavigationType::Replace)));

            if end_result_is_same_document {
                // NB: Same-document Navigation API entry updates run these steps after currententrychange.
                //     If those steps have not started here, run them as a fallback for same-document paths that did not update
                //     entries. Intercepted push/replace navigations have already attempted their same-document entry update
                //     above, so keep this fallback enabled in case the navigate event handler detached its document and caused
                //     that update to return early due to entries and events being disabled.
                if !same_document_entry_update_will_run_commit_handler_steps
                    && !event.has_started_navigate_event_intercept_commit_handler_steps()
                {
                    self.run_the_navigate_event_intercept_commit_handler_steps(vm, event, api_method_tracker);
                }
            }

            // 8. If navigation's transition is not null, then resolve navigation's transition's committed promise with undefined.
            if let Some(transition) = self.transition.get() {
                transition.committed_promise().resolve(vm, ());
            }

            // 9. If endResultIsSameDocument is false and apiMethodTracker is non-null, then clean up apiMethodTracker.
            if !end_result_is_same_document && let Some(api_method_tracker) = api_method_tracker {
                self.clean_up(vm, api_method_tracker);
            }

            // 10. Clean up after running script given navigation's relevant settings object.
            // NB: Done when the temporary execution context goes.
        });
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#fire-a-traverse-navigate-event
    fn fire_a_traverse_navigate_event(
        &self,
        vm: &Vm,
        destination_she: SessionHistoryEntry,
        user_involvement: UserNavigationInvolvement,
    ) -> bool {
        // 1. Let event be the result of creating an event given NavigateEvent, in navigation's relevant realm.
        // 2. Set event's classic history API state to null.
        // AD-HOC: These are handled in the inner algorithm

        // 3. Let destination be a new NavigationDestination created in navigation's relevant realm.
        // 4. Set destination's URL to destinationSHE's URL.
        let url = destination_she.url();

        // 5. Let destinationNHE be the NavigationHistoryEntry in navigation's entry list whose session history entry is destinationSHE,
        //    or null if no such NavigationHistoryEntry exists.
        let destination_nhe = self
            .entry_list
            .borrow()
            .iter()
            .find(|nhe| *nhe.session_history_entry() == destination_she)
            .copied();

        // 6. If destinationNHE is non-null, then:
        //    1. Set destination's entry to destinationNHE.
        //    2. Set destination's state to destinationSHE's navigation API state.
        // 7. Otherwise:
        //    1. Set destination's entry to null.
        //    2. Set destination's state to StructuredSerializeForStorage(null).
        let state = match destination_nhe {
            Some(_) => destination_she.navigation_api_state(),
            None => serialize_null_or_undefined_for_storage(vm, self.realm(), Value::NULL),
        };

        // 8. Set destination's is same document to true if destinationSHE's document is equal to
        //    navigation's relevant global object's associated Document; otherwise false.
        let is_same_document = destination_she.document_is(&self.document());

        let destination = NavigationDestination::create(vm, url, destination_nhe, state, is_same_document);

        // 9. Return the result of performing the inner navigate event firing algorithm given navigation, "traverse",
        //    event, destination, userInvolvement, sourceElement, null, and null.
        // AD-HOC: We don't pass the event, but we do pass the classic_history_api state at the end to be set later
        self.inner_navigate_event_firing_algorithm(
            vm,
            NavigationType::Traverse,
            destination,
            user_involvement,
            None,
            None,
            None,
            None,
            None,
        )
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#fire-a-push/replace/reload-navigate-event
    #[allow(clippy::too_many_arguments, reason = "these are the parameters of the algorithm")]
    pub(crate) fn fire_a_push_replace_reload_navigate_event(
        &self,
        vm: &Vm,
        navigation_type: NavigationType,
        destination_url: Url,
        is_same_document: bool,
        user_involvement: UserNavigationInvolvement,
        source_element: Option<CppCell>,
        form_data: Option<Ref<FormData>>,
        navigation_api_state: Option<Vec<u8>>,
        classic_history_api_state: Option<Vec<u8>>,
        mut api_method_tracker: Option<TrackerRef>,
    ) -> bool {
        // This fulfills the entry requirement: an optional serialized state navigationAPIState (default StructuredSerializeForStorage(null))
        let navigation_api_state = navigation_api_state
            .unwrap_or_else(|| serialize_null_or_undefined_for_storage(vm, self.realm(), Value::NULL));

        // 1. Let document be navigation's relevant global object's associated Document.
        let document = self.document();

        // 2. Inform the navigation API about aborting navigation in document's node navigable.
        // SAFETY: The Document is live.
        unsafe { web_html_navigation_inform_the_navigation_api_about_aborting_navigation(document.as_ptr()) };

        // 3. If navigation has entries and events disabled, and apiMethodTracker is not null:
        // NOTE: If navigation has entries and events disabled, then navigate() and reload() calls return promises that
        //       will never fulfill. We never create a NavigationHistoryEntry object for such Documents, there is no
        //       NavigationHistoryEntry to apply serializedState to, and there is no navigate event to include info with.
        //       So, we don't need to track this API method call after all. We need to check this after aborting previous
        //       navigations, in case the Document has became non-fully active as a result of a navigateerror event.
        if let Some(tracker) = api_method_tracker
            && self.has_entries_and_events_disabled()
        {
            // 1. Set apiMethodTracker's pending to false.
            tracker.pending.set(false);

            // 2. Set apiMethodTracker to null.
            api_method_tracker = None;
        }

        // 4. If document is not fully active, then return false.
        if !document.is_fully_active() {
            return false;
        }

        // 5. Let event be the result of creating an event given NavigateEvent, in navigation's relevant realm.
        // 6. Set event's classic history API state to classicHistoryAPIState.
        // AD-HOC: These are handled in the inner algorithm

        // 7. Let destination be a new NavigationDestination created in navigation's relevant realm.
        // 8. Set destination's URL to destinationURL.
        // 9. Set destination's entry to null.
        // 10. Set destination's state to navigationAPIState.
        // 11. Set destination's is same document to isSameDocument.
        let destination =
            NavigationDestination::create(vm, destination_url, None, navigation_api_state, is_same_document);

        // 12. Return the result of performing the inner navigate event firing algorithm given navigation,
        //     navigationType, event, destination, userInvolvement, sourceElement, formDataEntryList, null, and
        //     apiMethodTracker.
        // AD-HOC: We don't pass the event, but we do pass the classic_history_api state at the end to be set later
        self.inner_navigate_event_firing_algorithm(
            vm,
            navigation_type,
            destination,
            user_involvement,
            source_element,
            form_data,
            None,
            classic_history_api_state,
            api_method_tracker,
        )
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#fire-a-download-request-navigate-event
    fn fire_a_download_request_navigate_event(
        &self,
        vm: &Vm,
        destination_url: Url,
        user_involvement: UserNavigationInvolvement,
        source_element: Option<CppCell>,
        filename: Utf16String,
    ) -> bool {
        // 1. Let event be the result of creating an event given NavigateEvent, in navigation's relevant realm.
        // 2. Set event's classic history API state to classicHistoryAPIState.
        // AD-HOC: These are handled in the inner algorithm

        // 3. Let destination be a new NavigationDestination created in navigation's relevant realm.
        // 4. Set destination's URL to destinationURL.
        // 5. Set destination's entry to null.
        // 6. Set destination's state to StructuredSerializeForStorage(null).
        // 7. Set destination's is same document to false.
        let state = serialize_null_or_undefined_for_storage(vm, self.realm(), Value::NULL);
        let destination = NavigationDestination::create(vm, destination_url, None, state, false);

        // 8. Return the result of performing the inner navigate event firing algorithm given navigation,
        //   "push", event, destination, userInvolvement, sourceElement, null, and filename.
        // AD-HOC: We don't pass the event, but we do pass the classic_history_api state at the end to be set later
        self.inner_navigate_event_firing_algorithm(
            vm,
            NavigationType::Push,
            destination,
            user_involvement,
            source_element,
            None,
            Some(filename),
            None,
            None,
        )
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#initialize-the-navigation-api-entries-for-a-new-document
    fn initialize_the_navigation_api_entries_for_a_new_document(
        &self,
        vm: &Vm,
        new_shes: &[*mut c_void],
        initial_she: &SessionHistoryEntry,
    ) {
        // 1. Assert: navigation's entry list is empty.
        assert!(self.entry_list.borrow().is_empty());

        // 2. Assert: navigation's current entry index is −1.
        assert!(self.current_entry_index.get() == -1);

        // AD-HOC: This flag is only set when an about:blank page is modified by document.open(). Reset it now that a new
        //         navigation is happening.
        self.was_initial_about_blank_opened.set(false);

        // 3. If navigation has entries and events disabled, then return.
        if self.has_entries_and_events_disabled() {
            return;
        }

        // 4. For each newSHE of newSHEs:
        for &new_she in new_shes {
            // 1. Let newNHE be a new NavigationHistoryEntry created in the relevant realm of navigation.
            // 2. Set newNHE's session history entry to newSHE.
            // SAFETY: LibWeb passes live session history entries.
            let new_nhe =
                NavigationHistoryEntry::create(vm, &self.window, unsafe { SessionHistoryEntry::from_raw(new_she) });

            // 3. Append newNHE to navigation's entry list.
            self.entry_list.borrow_mut(vm).push(new_nhe);
        }

        // 5. Set navigation's current entry index to the result of getting the navigation API entry index of initialSHE within navigation.
        self.current_entry_index
            .set(self.get_the_navigation_api_entry_index(initial_she));
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#update-the-navigation-api-entries-for-a-same-document-navigation
    fn update_the_navigation_api_entries_for_a_same_document_navigation(
        &self,
        vm: &Vm,
        destination_she: SessionHistoryEntry,
        navigation_type: NavigationType,
    ) {
        let realm = self.realm();

        // 1. If navigation has entries and events disabled, then return.
        if self.has_entries_and_events_disabled() {
            return;
        }

        // 2. Let oldCurrentNHE be the current entry of navigation.
        let old_current_nhe = self.current_entry_of();

        // 3. Let disposedNHEs be a new empty list.
        let disposed_nhes = MarkedVec::new(vm);

        match navigation_type {
            // 4. If navigationType is "traverse", then:
            NavigationType::Traverse => {
                // 1. Set navigation's current entry index to the result of getting the navigation API entry index of destinationSHE within navigation.
                self.current_entry_index
                    .set(self.get_the_navigation_api_entry_index(&destination_she));

                // 2. Assert: navigation's current entry index is not −1.
                // NOTE: This algorithm is only called for same-document traversals.
                //       Cross-document traversals will instead call either initialize the navigation API entries for a new document
                //       or update the navigation API entries for reactivation
                assert!(self.current_entry_index.get() != -1);
            }

            // 5. Otherwise, if navigationType is "push", then:
            NavigationType::Push => {
                // 1. Set navigation's current entry index to navigation's current entry index + 1.
                self.current_entry_index.set(self.current_entry_index.get() + 1);

                // 2. Let i be navigation's current entry index.
                // 3. While i < navigation's entry list's size:
                //    1. Append navigation's entry list[i] to disposedNHEs.
                //    2. Set i to i + 1.
                // 4. Remove all items in disposedNHEs from navigation's entry list.
                let current_entry_index =
                    usize::try_from(self.current_entry_index.get()).expect("an entry index is not negative");
                let mut entry_list = self.entry_list.borrow_mut(vm);
                if current_entry_index < entry_list.len() {
                    disposed_nhes.extend_from_slice(&entry_list[current_entry_index..]);
                    entry_list.truncate(current_entry_index);
                }
            }

            // 6. Otherwise, if navigationType is "replace", then:
            NavigationType::Replace => {
                // 1. Append oldCurrentNHE to disposedNHEs.
                disposed_nhes.push(old_current_nhe.expect("a navigation with entries has a current entry"));
            }

            NavigationType::Reload => {}
        }

        // 7. If navigationType is "push" or "replace", then:
        if matches!(navigation_type, NavigationType::Push | NavigationType::Replace) {
            // 1. Let newNHE be a new NavigationHistoryEntry created in the relevant realm of navigation.
            // 2. Set newNHE's session history entry to destinationSHE.
            let new_nhe = NavigationHistoryEntry::create(vm, &self.window, destination_she);

            assert!(self.current_entry_index.get() != -1);

            // 3. Set navigation's entry list[navigation's current entry index] to newNHE.
            let current_entry_index =
                usize::try_from(self.current_entry_index.get()).expect("an entry index is not negative");
            let mut entry_list = self.entry_list.borrow_mut(vm);
            if current_entry_index < entry_list.len() {
                entry_list[current_entry_index] = new_nhe;
            } else {
                assert!(current_entry_index == entry_list.len());
                entry_list.push(new_nhe);
            }
        }

        // NB: Resolving the committed promise in step 8 needs a running execution context, and cleaning that up would
        //     perform a microtask checkpoint when nothing else is running script, such as during a traversal. So this
        //     prepares to run script ahead of step 11, which keeps promise reactions from running before the
        //     currententrychange event handlers and the intercept() handlers.
        with_temporary_execution_context_and_callbacks(realm, || {
            // 8. If navigation's ongoing API method tracker is non-null, then notify about the committed-to entry
            //    given navigation's ongoing API method tracker and the current entry of navigation.
            // NOTE: It is important to do this before firing the dispose or currententrychange events,
            //       since event handlers could start another navigation, or otherwise change the value of
            //       navigation's ongoing API method tracker.
            if let Some(tracker) = self.ongoing_api_method_tracker.get() {
                let current_entry = self
                    .current_entry_of()
                    .expect("a navigation with entries has a current entry");
                self.notify_about_the_committed_to_entry(vm, tracker, current_entry);
            }

            // 9. Let navigateEvent be navigation's ongoing navigate event.
            let navigate_event = self.ongoing_navigate_event.get();

            // 10. Let apiMethodTracker be navigation's ongoing API method tracker.
            let api_method_tracker = self.ongoing_api_method_tracker.get();

            // 11. Prepare to run script given navigation's relevant settings object.
            // NB: Done before step 8.

            // 12. Fire an event named currententrychange at navigation using NavigationCurrentEntryChangeEvent,
            //     with its navigationType attribute initialized to navigationType and its from initialized to oldCurrentNHE.
            self.fire_currententrychange(
                vm,
                Some(navigation_type),
                old_current_nhe.expect("a navigation with entries has a current entry"),
            );

            // 13. For each disposedNHE of disposedNHEs:
            for index in 0..disposed_nhes.len() {
                let disposed_nhe = disposed_nhes.get(index).expect("the index is in bounds");
                // 1. Fire an event named dispose at disposedNHE.
                let dispose = Event::create(realm, "dispose", false, false, false);
                disposed_nhe.event_target().dispatch_event(dispose);
            }

            // 14. Run the navigate event intercept commit handler steps given navigation, navigateEvent, and apiMethodTracker.
            if let Some(navigate_event) = navigate_event
                && self.ongoing_navigate_event.get() == Some(navigate_event)
                && !navigate_event.has_started_navigate_event_intercept_commit_handler_steps()
            {
                self.run_the_navigate_event_intercept_commit_handler_steps(vm, navigate_event, api_method_tracker);
            }

            // 15. Clean up after running script given navigation's relevant settings object.
            // NB: Done when the temporary execution context from step 11 goes.
        });
    }

    // https://html.spec.whatwg.org/multipage/browsing-the-web.html#update-document-for-history-step-application
    // Step 8, given that its conditions hold.
    fn update_the_activation(
        &self,
        vm: &Vm,
        previous_entry_for_activation: SessionHistoryEntry,
        navigation_type: NavigationType,
        previous_entry_for_activation_document_is_initial_about_blank: bool,
    ) {
        let document = self.document();

        // 2. Let previousEntryIndex be the result of getting the navigation API entry index of previousEntryForActivation within navigation.
        let previous_entry_index = self.get_the_navigation_api_entry_index(&previous_entry_for_activation);

        // 3. If previousEntryIndex is non-negative, then set activation's old entry to navigation's entry list[previousEntryIndex].
        let old_entry = if previous_entry_index >= 0 {
            Some(self.entry_at(previous_entry_index))
        }
        // 4. Otherwise, if all the following are true:
        //    - navigationType is "replace";
        //    - previousEntryForActivation's document state's origin is same origin with document's origin; and
        //    - previousEntryForActivation's document's is initial about:blank is false,
        //    then set activation's old entry to a new NavigationHistoryEntry in navigation's relevant realm, whose
        //    session history entry is previousEntryForActivation.
        else if navigation_type == NavigationType::Replace
            && previous_entry_for_activation.origin_is_same_origin_with(&document)
            && !previous_entry_for_activation_document_is_initial_about_blank
        {
            Some(NavigationHistoryEntry::create(
                vm,
                &self.window,
                previous_entry_for_activation,
            ))
        } else {
            None
        };

        // 1. If navigation's activation is null, then set navigation's activation to a new NavigationActivation object in navigation's relevant realm.
        // 5. Set activation's new entry to navigation's current entry.
        // 6. Set activation's navigation type to navigationType.
        // NB: A NavigationActivation is created with its entries and navigation type, so the old entry is computed first.
        let current_entry = self
            .current_entry_of()
            .expect("a navigation with entries has a current entry");
        match self.activation.get() {
            Some(activation) => activation.set(old_entry, current_entry, navigation_type),
            None => self.activation.set(Some(NavigationActivation::create(
                vm,
                old_entry,
                current_entry,
                navigation_type,
            ))),
        }
    }
}

// What follows is the interface of the navigation API for LibWeb's C++ code.

/// A new Navigation, the navigation API of the Window.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_navigation_create(window: &LentCppCell<cpp_class::Window>) -> *mut c_void {
    let vm = window.vm();
    cell_into_abi(Navigation::create(vm, CppWindow::from_lent(window)))
}

/// Calls the callback with each session history entry of the entries of the Navigation, which are none if it has
/// entries and events disabled.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_navigation_for_each_entry(
    navigation: &InterfaceCell,
    context: *mut c_void,
    callback: unsafe extern "C" fn(*mut c_void, *mut c_void),
) {
    let navigation = navigation.object::<Navigation>();
    if navigation.has_entries_and_events_disabled() {
        return;
    }
    let entries: Vec<SessionHistoryEntry> = navigation
        .entry_list
        .borrow()
        .iter()
        .map(|entry| entry.session_history_entry().clone())
        .collect();
    for entry in entries {
        // SAFETY: LibWeb passes a callback that takes the context and a live session history entry.
        unsafe { callback(context, entry.as_ptr()) };
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_navigation_has_entries_and_events_disabled(navigation: &InterfaceCell) -> bool {
    navigation.object::<Navigation>().has_entries_and_events_disabled()
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_navigation_has_ongoing_navigate_event(navigation: &InterfaceCell) -> bool {
    navigation.object::<Navigation>().ongoing_navigate_event.get().is_some()
}

/// Sets the Navigation's ongoing navigate event and its ongoing API method tracker to null.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_navigation_clear_ongoing_navigation(navigation: &InterfaceCell) {
    let navigation = navigation.object::<Navigation>();
    navigation.ongoing_navigate_event.set(None);
    navigation.ongoing_api_method_tracker.set(None);
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_navigation_abort_the_ongoing_navigation(navigation: &InterfaceCell) {
    let vm = navigation.vm();
    navigation.object::<Navigation>().abort_the_ongoing_navigation(vm, None);
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_navigation_suppress_normal_scroll_restoration_during_ongoing_navigation(
    navigation: &InterfaceCell,
) -> bool {
    navigation
        .object::<Navigation>()
        .suppress_normal_scroll_restoration_during_ongoing_navigation
        .get()
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_navigation_set_focus_changed_during_ongoing_navigation(
    navigation: &InterfaceCell,
    value: bool,
) {
    navigation
        .object::<Navigation>()
        .set_focus_changed_during_ongoing_navigation(value);
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_navigation_set_was_initial_about_blank_opened(navigation: &InterfaceCell) {
    navigation
        .object::<Navigation>()
        .was_initial_about_blank_opened
        .set(true);
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_navigation_fire_a_traverse_navigate_event(
    navigation: &InterfaceCell,
    destination_she: *mut c_void,
    user_involvement: u8,
) -> bool {
    let vm = navigation.vm();
    // SAFETY: LibWeb passes a live session history entry.
    let destination_she = unsafe { SessionHistoryEntry::from_raw(destination_she) };
    navigation.object::<Navigation>().fire_a_traverse_navigate_event(
        vm,
        destination_she,
        UserNavigationInvolvement::from_u8(user_involvement),
    )
}

#[allow(clippy::too_many_arguments, reason = "C++ passes each parameter of the algorithm")]
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_navigation_fire_a_push_replace_reload_navigate_event(
    navigation: &InterfaceCell,
    navigation_type: u8,
    destination_url: &RustUrl,
    is_same_document: bool,
    user_involvement: u8,
    source_element: Option<&LentCppCell<cpp_class::Element>>,
    form_data: *mut c_void,
    has_navigation_api_state: bool,
    navigation_api_state: ak::Span<'_, u8>,
    has_classic_history_api_state: bool,
    classic_history_api_state: ak::Span<'_, u8>,
    api_method_tracker: *mut c_void,
) -> bool {
    let vm = navigation.vm();
    // SAFETY: LibWeb lends a URL for the call.
    let destination_url = unsafe { destination_url.to_url() };
    // SAFETY: LibWeb passes the cell of a live FormData, or null.
    let form_data = (!form_data.is_null()).then(|| unsafe { cell_from_abi::<FormData>(form_data) });
    // SAFETY: LibWeb passes a live tracker, or null.
    let api_method_tracker = unsafe { tracker_from_abi(api_method_tracker) };
    navigation
        .object::<Navigation>()
        .fire_a_push_replace_reload_navigate_event(
            vm,
            navigation_type_from_u8(navigation_type),
            destination_url,
            is_same_document,
            UserNavigationInvolvement::from_u8(user_involvement),
            source_element.map(CppCell::from_lent),
            form_data,
            has_navigation_api_state.then(|| navigation_api_state.as_slice().to_vec()),
            has_classic_history_api_state.then(|| classic_history_api_state.as_slice().to_vec()),
            api_method_tracker,
        )
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_navigation_fire_a_download_request_navigate_event(
    navigation: &InterfaceCell,
    destination_url: &RustUrl,
    user_involvement: u8,
    source_element: Option<&LentCppCell<cpp_class::Element>>,
    filename: crate::bindings::lent_string::LentUtf16String<'_>,
) -> bool {
    let vm = navigation.vm();
    // SAFETY: LibWeb lends a URL for the call.
    let destination_url = unsafe { destination_url.to_url() };
    navigation
        .object::<Navigation>()
        .fire_a_download_request_navigate_event(
            vm,
            destination_url,
            UserNavigationInvolvement::from_u8(user_involvement),
            source_element.map(CppCell::from_lent),
            filename.to_utf16_string(),
        )
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_navigation_initialize_the_navigation_api_entries_for_a_new_document(
    navigation: &InterfaceCell,
    new_shes: ak::Span<'_, *mut c_void>,
    initial_she: *mut c_void,
) {
    let vm = navigation.vm();
    // SAFETY: LibWeb passes a live session history entry.
    let initial_she = unsafe { SessionHistoryEntry::from_raw(initial_she) };
    navigation
        .object::<Navigation>()
        .initialize_the_navigation_api_entries_for_a_new_document(vm, new_shes.as_slice(), &initial_she);
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_navigation_initialize_the_navigation_api_entries_for_reconstructed_session_history(
    navigation: &InterfaceCell,
    new_shes: ak::Span<'_, *mut c_void>,
    initial_she: *mut c_void,
) {
    let vm = navigation.vm();
    let navigation = navigation.object::<Navigation>();
    navigation.entry_list.borrow_mut(vm).clear();
    navigation.current_entry_index.set(-1);
    // SAFETY: LibWeb passes a live session history entry.
    let initial_she = unsafe { SessionHistoryEntry::from_raw(initial_she) };
    navigation.initialize_the_navigation_api_entries_for_a_new_document(vm, new_shes.as_slice(), &initial_she);
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_navigation_update_the_navigation_api_entries_for_a_same_document_navigation(
    navigation: &InterfaceCell,
    destination_she: *mut c_void,
    navigation_type: u8,
) {
    let vm = navigation.vm();
    // SAFETY: LibWeb passes a live session history entry.
    let destination_she = unsafe { SessionHistoryEntry::from_raw(destination_she) };
    navigation
        .object::<Navigation>()
        .update_the_navigation_api_entries_for_a_same_document_navigation(
            vm,
            destination_she,
            navigation_type_from_u8(navigation_type),
        );
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_navigation_update_the_activation(
    navigation: &InterfaceCell,
    previous_entry_for_activation: *mut c_void,
    navigation_type: u8,
    previous_entry_for_activation_document_is_initial_about_blank: bool,
) {
    let vm = navigation.vm();
    // SAFETY: LibWeb passes a live session history entry.
    let previous_entry_for_activation = unsafe { SessionHistoryEntry::from_raw(previous_entry_for_activation) };
    navigation.object::<Navigation>().update_the_activation(
        vm,
        previous_entry_for_activation,
        navigation_type_from_u8(navigation_type),
        previous_entry_for_activation_document_is_initial_about_blank,
    );
}

/// The steps of performing a navigation API traversal for when its traversal finds no target entry, or one that is
/// the navigable's active session history entry.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_navigation_traversal_rejected(navigation: &InterfaceCell, api_method_tracker: *mut c_void) {
    let vm = navigation.vm();
    let navigation = navigation.object::<Navigation>();
    // SAFETY: LibWeb passes a live tracker.
    let api_method_tracker = unsafe { tracker_from_abi(api_method_tracker) }.expect("LibWeb passes a tracker");

    // 2-3. If there is no targetSHE, or it is navigable's active session history entry:
    //      1. Queue a global task on the navigation and traversal task source given navigation's relevant global object
    //         to reject the finished promise for apiMethodTracker with an "InvalidStateError" DOMException.
    //      2. Abort these steps.
    // NOTE: The target-missing path is taken if navigation's entry list was outdated compared to navigableSHEs,
    //       which can occur for brief periods while all the relevant threads and processes are being synchronized
    //       in reaction to a history change.
    queue_a_global_task(
        vm,
        navigation.global_object(),
        TaskSource::NavigationAndTraversal,
        (navigation, api_method_tracker),
        |vm, (navigation, api_method_tracker)| {
            let realm = navigation.realm();
            with_temporary_execution_context(realm, || {
                let error = exception_value(
                    vm,
                    realm,
                    dom_exception("InvalidStateError", "Cannot traverse with stale session history entry"),
                );
                navigation.reject_the_finished_promise(vm, api_method_tracker, error);
            });
        },
    );
}

/// The steps of performing a navigation API traversal for when applying the traverse history step has a result,
/// an HTML::HistoryStepResult.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_navigation_traversal_completed(
    navigation: &InterfaceCell,
    api_method_tracker: *mut c_void,
    result: u8,
) {
    let vm = navigation.vm();
    const INITIATOR_DISALLOWED: u8 = 0;
    const CANCELED_BY_BEFORE_UNLOAD: u8 = 1;

    let navigation = navigation.object::<Navigation>();
    // SAFETY: LibWeb passes a live tracker.
    let api_method_tracker = unsafe { tracker_from_abi(api_method_tracker) }.expect("LibWeb passes a tracker");

    // NOTE: When result is "canceled-by-beforeunload" or "initiator-disallowed", the navigate event was never fired,
    //       aborting the ongoing navigation would not be correct; it would result in a navigateerror event without a
    //       preceding navigate event. In the "canceled-by-navigate" case, navigate is fired, but the inner navigate event
    //       firing algorithm will take care of aborting the ongoing navigation.

    // 5. If result is "canceled-by-beforeunload", then queue a global task on the navigation and traversal task source
    //    given navigation's relevant global object to reject the finished promise for apiMethodTracker with a
    //    new "AbortError" DOMException created in navigation's relevant realm.
    if result == CANCELED_BY_BEFORE_UNLOAD {
        queue_a_global_task(
            vm,
            navigation.global_object(),
            TaskSource::NavigationAndTraversal,
            (navigation, api_method_tracker),
            |vm, (navigation, api_method_tracker)| {
                let realm = navigation.realm();
                with_temporary_execution_context(realm, || {
                    let error = exception_value(
                        vm,
                        realm,
                        dom_exception("AbortError", "Navigation cancelled by beforeunload"),
                    );
                    navigation.reject_the_finished_promise(vm, api_method_tracker, error);
                });
            },
        );
    }

    // 6. If result is "initiator-disallowed", then queue a global task on the navigation and traversal task source
    //    given navigation's relevant global object to reject the finished promise for apiMethodTracker with a
    //    new "SecurityError" DOMException created in navigation's relevant realm.
    if result == INITIATOR_DISALLOWED {
        queue_a_global_task(
            vm,
            navigation.global_object(),
            TaskSource::NavigationAndTraversal,
            (navigation, api_method_tracker),
            |vm, (navigation, api_method_tracker)| {
                let realm = navigation.realm();
                with_temporary_execution_context(realm, || {
                    let error = exception_value(
                        vm,
                        realm,
                        dom_exception("SecurityError", "Navigation disallowed from this origin"),
                    );
                    navigation.reject_the_finished_promise(vm, api_method_tracker, error);
                });
            },
        );
    }
}
