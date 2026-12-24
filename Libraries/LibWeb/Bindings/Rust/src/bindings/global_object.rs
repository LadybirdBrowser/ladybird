/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Handles to the C++ global objects and Documents.

use core::ffi::c_void;
use core::ptr::NonNull;
use libweb_rust::dom::bindings::OnMainThreadByContract;

use libjs_rust::api::{Gc, MarkedVec, Object, Realm, Trace, Vm, wrappable_of};

use libweb_rust::dom::bindings::{self as dom_bindings, EventTargetCell};

use crate::bindings::cpp_cell::{CppCell, LentCppCell, cpp_class};
use crate::bindings::environment_settings_object::relevant_settings_object;
use crate::bindings::event_target::CppEventTarget;
use crate::bindings::interface::{Ref, Wrappable, cell_from_abi};
use crate::bindings::realm_data::WrapperWorld;
use crate::bindings::realm_data::realm_data;
use crate::bindings::world_realms::principal_realm_of_window;
#[cfg(web_idl_bindings)]
use crate::bindings::wrapper::web_bindings_wrappable_interface_name;
use crate::dom::document::CppDocument;
use crate::dom::event::AnyEvent;
use crate::event_timing::event_timing::{WindowEventTimingState, WindowEventTimingStateRef};
use crate::html::navigable::CppBrowsingContext;
use crate::html::window_or_worker_global_scope::CppWindowOrWorkerGlobalScope;
use crate::media_capture::media_devices::MediaDevices;
use crate::page::page_client::CppPageClient;
use libweb_rust::dom::bindings::{EventCell, OnMainThread};

unsafe extern "C" {
    fn web_bindings_for_each_active_window(ctx: *mut c_void, on_window: unsafe extern "C" fn(*mut c_void, *mut c_void));
    pub(crate) fn web_bindings_window_associated_document(window: *mut c_void) -> *mut c_void;
    fn web_bindings_window_page_client(window: *mut c_void) -> *mut c_void;
    fn web_bindings_window_browsing_context(window: *mut c_void) -> *mut c_void;
    fn web_bindings_window_pdf_viewer_supported(window: *mut c_void) -> bool;
    fn web_bindings_window_is_webdriver_active(window: *mut c_void) -> bool;
    fn web_bindings_window_media_devices(window: *mut c_void) -> *mut c_void;
    fn web_bindings_window_has_sticky_activation(window: *mut c_void) -> bool;
    fn web_bindings_window_has_transient_activation(window: *mut c_void) -> bool;
    fn web_bindings_window_consume_user_activation(window: *mut c_void);
    fn web_bindings_window_give_transient_activation(window: *mut c_void);
    fn web_bindings_wrappable_is_dedicated_worker_global_scope(wrappable: *mut c_void) -> bool;
    fn web_bindings_wrappable_is_service_worker_global_scope(wrappable: *mut c_void) -> bool;
    fn web_html_window_current_event<'a>(window: *mut c_void, world: *mut c_void) -> Option<&'a EventCell>;
    fn web_html_window_set_current_event(window: *mut c_void, world: *mut c_void, event: Option<&EventCell>);
    fn web_bindings_wrappable_as_worker_global_scope(wrappable: *mut c_void) -> *mut c_void;
    fn web_bindings_worker_global_scope_is_closing(worker_global_scope: *mut c_void) -> bool;
    fn web_bindings_worker_global_scope_url(worker_global_scope: *mut c_void) -> liburl_rust::RustUrl;
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#window
#[derive(Clone, Trace)]
pub(crate) struct CppWindow(CppCell);

/// https://html.spec.whatwg.org/multipage/workers.html#workerglobalscope
#[derive(Clone, Trace)]
pub(crate) struct CppWorkerGlobalScope(CppCell);

/// The cell of a C++ object that LibWeb returns, or None for a null pointer.
///
/// # Safety
///
/// `cell` must be null or a live cell of LibWeb's C++ code.
unsafe fn cell_if_not_null(cell: *mut c_void) -> Option<CppCell> {
    // SAFETY: The caller passes a live cell.
    NonNull::new(cell).map(|cell| unsafe { CppCell::from_raw(cell.as_ptr()) })
}

/// The Bindings::Wrappable that the global object wraps, or null if it wraps none.
fn wrappable_of_global_object(global_object: Gc<Object>) -> *mut c_void {
    wrappable_of(&global_object).map_or(core::ptr::null_mut(), NonNull::as_ptr)
}

/// The value of Web::Bindings::InterfaceName of the interface that the global object implements.
#[cfg(web_idl_bindings)]
pub(crate) fn interface_name_of_global_object(global_object: Gc<Object>) -> u16 {
    let wrappable = wrappable_of(&global_object).expect("the global object wraps a global");
    // SAFETY: The global object keeps the wrappable alive.
    unsafe { web_bindings_wrappable_interface_name(wrappable.as_ptr()) }
}

/// https://html.spec.whatwg.org/multipage/webappapis.html#concept-relevant-global
pub(crate) fn relevant_global_object<T: Wrappable>(object: &T) -> Gc<Object> {
    object
        .relevant_realm()
        .expect("the implementation knows the realm of the relevant global object")
        .global_object()
}

/// The Window that the global object is, if it is one, as the start of its cell, which the global object keeps alive.
pub(crate) fn window_cell_of_global_object(global_object: Gc<Object>) -> Option<NonNull<EventTargetCell>> {
    let wrappable = wrappable_of(&global_object)?;
    // SAFETY: The wrappable slot of a platform object holds a live Bindings::Wrappable, and the bindings run on the
    //         main thread of the realm's agent.
    unsafe { dom_bindings::wrappable_as_window(OnMainThreadByContract::new(), wrappable) }
}

/// The Window that the global object is, if it is one.
pub(crate) fn window_from_global_object(global_object: Gc<Object>) -> Option<CppWindow> {
    // SAFETY: The global object keeps the Window alive.
    window_cell_of_global_object(global_object)
        .map(|window| CppWindow(unsafe { CppCell::from_raw(window.as_ptr().cast()) }))
}

/// The associated Document of the Window that is the global object of the realm, as the start of its cell.
pub(crate) fn realm_window_associated_document(realm: Gc<Realm>) -> *mut c_void {
    let window =
        window_cell_of_global_object(realm.global_object()).expect("the global object of the realm is a Window");
    // SAFETY: The Window is live, and LibWeb returns its live associated Document.
    unsafe { web_bindings_window_associated_document(window.as_ptr().cast()) }
}

/// Whether the global object is a Window.
pub(crate) fn global_object_is_window(global_object: Gc<Object>) -> bool {
    window_cell_of_global_object(global_object).is_some()
}

/// The WorkerGlobalScope that the global object is, if it is one.
pub(crate) fn worker_global_scope_from_global_object(global_object: Gc<Object>) -> Option<CppWorkerGlobalScope> {
    // SAFETY: The wrappable is null or live, and LibWeb returns null or the live WorkerGlobalScope that it is.
    unsafe {
        cell_if_not_null(web_bindings_wrappable_as_worker_global_scope(
            wrappable_of_global_object(global_object),
        ))
    }
    .map(CppWorkerGlobalScope)
}

/// Whether the global object is a DedicatedWorkerGlobalScope, which the [Exposed=DedicatedWorker] members of an
/// interface exposed elsewhere as well are defined for.
pub(crate) fn is_dedicated_worker_global_scope(global_object: Gc<Object>) -> bool {
    // SAFETY: The wrappable is null or live.
    unsafe { web_bindings_wrappable_is_dedicated_worker_global_scope(wrappable_of_global_object(global_object)) }
}

pub(crate) fn is_service_worker_global_scope(global_object: Gc<Object>) -> bool {
    // SAFETY: The wrappable is null or live.
    unsafe { web_bindings_wrappable_is_service_worker_global_scope(wrappable_of_global_object(global_object)) }
}

pub(crate) fn window_or_worker_global_scope_from_global_object(
    global_object: Gc<Object>,
) -> Option<CppWindowOrWorkerGlobalScope> {
    if window_from_global_object(global_object).is_some()
        || worker_global_scope_from_global_object(global_object).is_some()
    {
        return Some(CppWindowOrWorkerGlobalScope(relevant_settings_object(global_object)));
    }
    None
}

unsafe extern "C" fn on_active_window(windows: *mut c_void, window: *mut c_void) {
    // SAFETY: windows is the list of the caller, and LibWeb passes a live Window.
    unsafe { &*windows.cast::<MarkedVec<'_, CppWindow>>() }.push(CppWindow(unsafe { CppCell::from_raw(window) }));
}

/// Every Window of this process whose associated Document is fully active.
pub(crate) fn active_windows(vm: &Vm) -> MarkedVec<'_, CppWindow> {
    let windows = MarkedVec::new(vm);
    // SAFETY: The list outlives the call.
    unsafe { web_bindings_for_each_active_window((&raw const windows).cast_mut().cast(), on_active_window) };
    windows
}

impl CppWindow {
    pub(crate) fn from_lent(window: &LentCppCell<cpp_class::Window>) -> Self {
        Self(CppCell::from_lent(window))
    }

    /// # Safety
    ///
    /// `window` must be a live Window.
    pub(crate) unsafe fn from_raw(window: *mut c_void) -> Self {
        // SAFETY: The caller passes a live Window.
        Self(unsafe { CppCell::from_raw(window) })
    }

    pub(crate) fn as_ptr(&self) -> *mut c_void {
        self.0.as_ptr()
    }

    // https://w3c.github.io/event-timing/#sec-modifications-HTML
    pub(crate) fn event_timing_state(&self, vm: &Vm) -> WindowEventTimingStateRef {
        let data = realm_data(vm, self.realm());
        if let Some(state) = data.event_timing_state.get() {
            return state;
        }
        let state = WindowEventTimingState::create(vm);
        data.event_timing_state.set(Some(state));
        state
    }

    /// https://html.spec.whatwg.org/multipage/webappapis.html#concept-relevant-realm
    pub(crate) fn realm(&self) -> Gc<Realm> {
        // NB: That of its relevant settings object, which is the realm of its wrapper in the main world.
        // SAFETY: The Window is live.
        unsafe { principal_realm_of_window(self.0.non_null()) }
    }

    /// The Window as an EventTarget.
    pub(crate) fn as_event_target(&self) -> CppEventTarget {
        // SAFETY: The Window is live, and is an EventTarget whose cell starts where the Window's does, as EventTarget is
        //         its primary base class.
        unsafe { CppEventTarget::from_raw(self.0.as_ptr()) }
    }

    /// The id of the page whose traversable navigable the Window's navigable belongs to.
    pub(crate) fn page_id(&self) -> u64 {
        self.page_client().id()
    }

    /// https://html.spec.whatwg.org/multipage/nav-history-apis.html#window-bc
    pub(crate) fn browsing_context(&self) -> Option<CppBrowsingContext> {
        // SAFETY: The Window is live, and LibWeb returns a live browsing context or null.
        unsafe {
            let browsing_context = web_bindings_window_browsing_context(self.0.as_ptr());
            (!browsing_context.is_null()).then(|| CppBrowsingContext::from_raw(browsing_context))
        }
    }

    pub(crate) fn page_client(&self) -> CppPageClient {
        // SAFETY: The Window is live, and LibWeb returns the live client of its page.
        unsafe { CppPageClient::from_raw(web_bindings_window_page_client(self.0.as_ptr())) }
    }

    /// https://html.spec.whatwg.org/multipage/system-state.html#pdf-viewer-supported
    pub(crate) fn pdf_viewer_supported(&self) -> bool {
        // SAFETY: The Window is live.
        unsafe { web_bindings_window_pdf_viewer_supported(self.0.as_ptr()) }
    }

    /// https://w3c.github.io/webdriver/#dfn-webdriver-active-flag
    pub(crate) fn is_webdriver_active(&self) -> bool {
        // SAFETY: The Window is live.
        unsafe { web_bindings_window_is_webdriver_active(self.0.as_ptr()) }
    }

    /// https://w3c.github.io/mediacapture-main/#dom-navigator-mediadevices
    pub(crate) fn media_devices(&self) -> Ref<MediaDevices> {
        // SAFETY: The Window is live, and LibWeb returns its live MediaDevices.
        unsafe { cell_from_abi(web_bindings_window_media_devices(self.0.as_ptr())) }
    }

    /// https://html.spec.whatwg.org/multipage/interaction.html#sticky-activation
    pub(crate) fn has_sticky_activation(&self) -> bool {
        // SAFETY: The Window is live.
        unsafe { web_bindings_window_has_sticky_activation(self.0.as_ptr()) }
    }

    /// https://html.spec.whatwg.org/multipage/interaction.html#transient-activation
    pub(crate) fn has_transient_activation(&self) -> bool {
        // SAFETY: The Window is live.
        unsafe { web_bindings_window_has_transient_activation(self.0.as_ptr()) }
    }

    /// https://html.spec.whatwg.org/multipage/interaction.html#consume-user-activation
    pub(crate) fn consume_user_activation(&self) {
        // SAFETY: The Window is live.
        unsafe { web_bindings_window_consume_user_activation(self.0.as_ptr()) };
    }

    /// https://html.spec.whatwg.org/multipage/interaction.html#transient-activation
    pub(crate) fn give_transient_activation(&self) {
        // SAFETY: The Window is live.
        unsafe { web_bindings_window_give_transient_activation(self.0.as_ptr()) };
    }

    /// The Window, as the event target that it is.
    pub(crate) fn event_target_cell(&self) -> &EventTargetCell {
        // SAFETY: The Window is live, and its cell starts where its EventTarget does.
        unsafe { &*self.0.as_ptr().cast::<EventTargetCell>() }
    }

    /// The Window that the event target is, if it is one.
    pub(crate) fn of_event_target(cx: impl OnMainThread, target: &EventTargetCell) -> Option<Self> {
        dom_bindings::event_target_is_window(cx, target).then(|| {
            // SAFETY: The event target is a live Window, whose cell starts where its EventTarget does.
            Self(unsafe { CppCell::from_raw(core::ptr::from_ref(target).cast_mut().cast()) })
        })
    }

    /// The current event of the Window in the world. https://dom.spec.whatwg.org/#window-current-event
    pub(crate) fn current_event(&self, world: &WrapperWorld) -> Option<AnyEvent> {
        // SAFETY: The Window and the world are live, and the Window keeps its current event alive.
        unsafe { web_html_window_current_event(self.0.as_ptr(), world.as_ptr()) }.map(AnyEvent::of_cell)
    }

    /// Sets the current event of the Window in the world. https://dom.spec.whatwg.org/#window-current-event
    pub(crate) fn set_current_event(&self, world: &WrapperWorld, event: Option<AnyEvent>) {
        // SAFETY: The Window, the world and the event are live.
        unsafe {
            web_html_window_set_current_event(self.0.as_ptr(), world.as_ptr(), event.as_ref().map(AnyEvent::cell));
        }
    }

    /// https://html.spec.whatwg.org/multipage/nav-history-apis.html#concept-document-window
    pub(crate) fn associated_document(&self) -> CppDocument {
        // SAFETY: The Window is live, and LibWeb returns its live associated Document.
        unsafe { CppDocument::from_raw(web_bindings_window_associated_document(self.0.as_ptr())) }
    }
}

impl CppWorkerGlobalScope {
    /// # Safety
    ///
    /// `worker_global_scope` must be a live WorkerGlobalScope.
    pub(crate) unsafe fn from_raw(worker_global_scope: *mut c_void) -> Self {
        // SAFETY: The caller passes a live WorkerGlobalScope.
        Self(unsafe { CppCell::from_raw(worker_global_scope) })
    }

    /// https://html.spec.whatwg.org/multipage/workers.html#concept-workerglobalscope-url
    pub(crate) fn url(&self) -> liburl_rust::Url {
        // SAFETY: The WorkerGlobalScope is live, and LibWeb lends its URL, which this copies before the
        //         WorkerGlobalScope can change it.
        unsafe { web_bindings_worker_global_scope_url(self.0.as_ptr()).to_url() }
    }

    /// https://html.spec.whatwg.org/multipage/workers.html#dom-workerglobalscope-closing
    pub(crate) fn is_closing(&self) -> bool {
        // SAFETY: The WorkerGlobalScope is live.
        unsafe { web_bindings_worker_global_scope_is_closing(self.0.as_ptr()) }
    }

    /// The WorkerGlobalScope as an EventTarget.
    pub(crate) fn as_event_target(&self) -> CppEventTarget {
        // SAFETY: The WorkerGlobalScope is live, and is an EventTarget whose cell starts where the WorkerGlobalScope's
        //         does, as EventTarget is its primary base class.
        unsafe { CppEventTarget::from_raw(self.0.as_ptr()) }
    }
}
