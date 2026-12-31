/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Handles to the C++ global objects and Documents.

use core::ffi::c_void;
use core::ptr::NonNull;
use libweb_rust::dom::bindings::OnMainThreadByContract;

use libjs_rust::api::{Gc, Object, Realm, Trace, Vm, wrappable_of};

use libweb_rust::dom::bindings::{self as dom_bindings, EventTargetCell};
use libweb_rust::dom::event_target::{
    EVENT_TARGET_IS_DEDICATED_WORKER_GLOBAL_SCOPE, EVENT_TARGET_IS_SERVICE_WORKER_GLOBAL_SCOPE, EVENT_TARGET_IS_WINDOW,
    EVENT_TARGET_IS_WORKER_GLOBAL_SCOPE, EVENT_TARGET_IS_WORKLET_GLOBAL_SCOPE,
};
use libweb_rust::html::window::WindowCore;

use crate::bindings::cpp_cell::{CppCell, LentCppCell, cpp_class};
use crate::bindings::environment_settings_object::CppEnvironmentSettingsObject;
use crate::bindings::environment_settings_object::relevant_settings_object;
use crate::bindings::event_target::CppEventTarget;
use crate::bindings::interface::{Ref, Wrappable};
use crate::bindings::realm_data::realm_data;
use crate::bindings::world_realms::principal_realm_of_window;
#[cfg(web_idl_bindings)]
use crate::bindings::wrapper::interface_name_of_wrappable;
use crate::bindings::wrapper_world::WrapperWorld;
use crate::dom::document::CppDocument;
use crate::dom::event::AnyEvent;
use crate::event_timing::event_timing::{WindowEventTimingState, WindowEventTimingStateRef};
use crate::html::dedicated_worker_global_scope::{DedicatedWorkerGlobalScope, DedicatedWorkerGlobalScopeRef};
use crate::html::navigable::CppBrowsingContext;
use crate::html::window::{Window, WindowRef};
use crate::html::window_or_worker_global_scope::CppWindowOrWorkerGlobalScope;
use crate::html::worker_global_scope::{WorkerGlobalScope, WorkerGlobalScopeRef};
use crate::media_capture::media_devices::MediaDevices;
use crate::page::page::CppPage;
use crate::page::page_client::CppPageClient;
use crate::service_worker::service_worker_global_scope::{ServiceWorkerGlobalScope, ServiceWorkerGlobalScopeRef};
use libweb_rust::dom::bindings::OnMainThread;

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#window
#[derive(Clone, Trace)]
pub(crate) struct CppWindow(CppCell);

/// The value of Web::Bindings::InterfaceName of the interface that the global object implements.
#[cfg(web_idl_bindings)]
pub(crate) fn interface_name_of_global_object(global_object: Gc<Object>) -> u16 {
    let wrappable = wrappable_of(&global_object).expect("the global object wraps a global");
    // SAFETY: The global object keeps the wrappable alive.
    unsafe { interface_name_of_wrappable(wrappable) }
}

/// https://html.spec.whatwg.org/multipage/webappapis.html#concept-relevant-global
pub(crate) fn relevant_global_object<T: Wrappable>(object: &T) -> Gc<Object> {
    object
        .relevant_realm()
        .expect("the implementation knows the realm of the relevant global object")
        .global_object()
}

/// The event target that the global object is, if it is one that has any of the EVENT_TARGET_* flags, as the start of its
/// cell, which the global object keeps alive.
fn event_target_with_flag_of_global_object(global_object: Gc<Object>, flags: u8) -> Option<NonNull<EventTargetCell>> {
    let wrappable = wrappable_of(&global_object)?;
    // SAFETY: The wrappable slot of a platform object holds a live Bindings::Wrappable, and the bindings run on the
    //         main thread of the realm's agent.
    unsafe { dom_bindings::wrappable_as_event_target_with_flag(OnMainThreadByContract::new(), wrappable, flags) }
}

/// The Window that the global object is, if it is one, as the start of its cell, which the global object keeps alive.
pub(crate) fn window_cell_of_global_object(global_object: Gc<Object>) -> Option<NonNull<EventTargetCell>> {
    event_target_with_flag_of_global_object(global_object, EVENT_TARGET_IS_WINDOW)
}

/// The Window that the global object is, if it is one.
pub(crate) fn window_from_global_object(global_object: Gc<Object>) -> Option<CppWindow> {
    // SAFETY: The global object keeps the Window alive.
    window_cell_of_global_object(global_object)
        .map(|window| CppWindow(unsafe { CppCell::from_raw(window.as_ptr().cast()) }))
}

/// The associated Document of the Window that is the global object of the realm.
pub(crate) fn realm_window_associated_document(realm: Gc<Realm>) -> CppDocument {
    window_from_global_object(realm.global_object())
        .expect("the global object of the realm is a Window")
        .associated_document()
}

/// Whether the global object is a Window.
pub(crate) fn global_object_is_window(global_object: Gc<Object>) -> bool {
    window_cell_of_global_object(global_object).is_some()
}

/// The WorkerGlobalScope that the global object is, if it is one.
pub(crate) fn worker_global_scope_from_global_object(global_object: Gc<Object>) -> Option<WorkerGlobalScopeRef> {
    // SAFETY: The global object keeps the WorkerGlobalScope alive.
    event_target_with_flag_of_global_object(global_object, EVENT_TARGET_IS_WORKER_GLOBAL_SCOPE)
        .map(|global_scope| unsafe { WorkerGlobalScope::of(global_scope.as_ptr().cast()) })
}

/// Whether the global object is a DedicatedWorkerGlobalScope, which the [Exposed=DedicatedWorker] members of an
/// interface exposed elsewhere as well are defined for.
pub(crate) fn is_dedicated_worker_global_scope(global_object: Gc<Object>) -> bool {
    event_target_with_flag_of_global_object(global_object, EVENT_TARGET_IS_DEDICATED_WORKER_GLOBAL_SCOPE).is_some()
}

/// The DedicatedWorkerGlobalScope that the global object is, if it is one.
pub(crate) fn dedicated_worker_global_scope_from_global_object(
    global_object: Gc<Object>,
) -> Option<DedicatedWorkerGlobalScopeRef> {
    // SAFETY: The global object keeps the DedicatedWorkerGlobalScope alive.
    event_target_with_flag_of_global_object(global_object, EVENT_TARGET_IS_DEDICATED_WORKER_GLOBAL_SCOPE)
        .map(|global_scope| unsafe { DedicatedWorkerGlobalScope::of(global_scope.as_ptr().cast()) })
}

pub(crate) fn is_service_worker_global_scope(global_object: Gc<Object>) -> bool {
    event_target_with_flag_of_global_object(global_object, EVENT_TARGET_IS_SERVICE_WORKER_GLOBAL_SCOPE).is_some()
}

pub(crate) fn is_worklet_global_scope(global_object: Gc<Object>) -> bool {
    event_target_with_flag_of_global_object(global_object, EVENT_TARGET_IS_WORKLET_GLOBAL_SCOPE).is_some()
}

/// The ServiceWorkerGlobalScope that the global object is, if it is one.
pub(crate) fn service_worker_global_scope_from_global_object(
    global_object: Gc<Object>,
) -> Option<ServiceWorkerGlobalScopeRef> {
    // SAFETY: The global object keeps the ServiceWorkerGlobalScope alive.
    event_target_with_flag_of_global_object(global_object, EVENT_TARGET_IS_SERVICE_WORKER_GLOBAL_SCOPE)
        .map(|global_scope| unsafe { ServiceWorkerGlobalScope::of(global_scope.as_ptr().cast()) })
}

pub(crate) fn window_or_worker_global_scope_from_global_object(
    global_object: Gc<Object>,
) -> Option<CppWindowOrWorkerGlobalScope> {
    event_target_with_flag_of_global_object(
        global_object,
        EVENT_TARGET_IS_WINDOW | EVENT_TARGET_IS_WORKER_GLOBAL_SCOPE,
    )
    .map(|_| CppWindowOrWorkerGlobalScope(relevant_settings_object(global_object)))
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

    pub(crate) fn non_null(&self) -> NonNull<c_void> {
        self.0.non_null()
    }

    pub(crate) fn core(&self) -> &WindowCore {
        // SAFETY: The Window is live.
        unsafe { WindowCore::of(self.0.non_null()) }
    }

    pub(crate) fn state(&self) -> WindowRef {
        // SAFETY: The Window is live.
        unsafe { Window::of(self.0.as_ptr()) }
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

    /// https://html.spec.whatwg.org/multipage/webappapis.html#relevant-settings-object
    pub(crate) fn relevant_settings_object(&self) -> CppEnvironmentSettingsObject {
        // SAFETY: The Window keeps its settings object alive.
        unsafe { CppEnvironmentSettingsObject::from_raw(self.core().relevant_settings_object().as_ptr()) }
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
        self.associated_document().browsing_context()
    }

    pub(crate) fn page(&self) -> CppPage {
        self.associated_document().page()
    }

    pub(crate) fn page_client(&self) -> CppPageClient {
        self.page().client()
    }

    /// https://html.spec.whatwg.org/multipage/system-state.html#pdf-viewer-supported
    pub(crate) fn pdf_viewer_supported(&self) -> bool {
        self.page().pdf_viewer_supported()
    }

    /// https://w3c.github.io/webdriver/#dfn-webdriver-active-flag
    pub(crate) fn is_webdriver_active(&self) -> bool {
        self.page().is_webdriver_active()
    }

    /// https://w3c.github.io/mediacapture-main/#dom-navigator-mediadevices
    pub(crate) fn media_devices(&self) -> Ref<MediaDevices> {
        self.state().media_devices(Vm::of_this_thread())
    }

    /// Whether the window captures from a camera, a microphone or a display.
    pub(crate) fn is_capturing_media(&self) -> bool {
        self.state().is_capturing_media()
    }

    /// https://html.spec.whatwg.org/multipage/interaction.html#sticky-activation
    pub(crate) fn has_sticky_activation(&self) -> bool {
        self.state().has_sticky_activation()
    }

    /// https://html.spec.whatwg.org/multipage/interaction.html#transient-activation
    pub(crate) fn has_transient_activation(&self) -> bool {
        self.state().has_transient_activation()
    }

    /// https://html.spec.whatwg.org/multipage/interaction.html#consume-user-activation
    pub(crate) fn consume_user_activation(&self) {
        self.state().consume_user_activation(Vm::of_this_thread());
    }

    /// https://html.spec.whatwg.org/multipage/interaction.html#transient-activation
    pub(crate) fn give_transient_activation(&self) {
        self.state().give_transient_activation();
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
        self.state().current_event(*world)
    }

    /// Sets the current event of the Window in the world. https://dom.spec.whatwg.org/#window-current-event
    pub(crate) fn set_current_event(&self, world: &WrapperWorld, event: Option<AnyEvent>) {
        self.state().set_current_event(Vm::of_this_thread(), *world, event);
    }

    /// https://html.spec.whatwg.org/multipage/nav-history-apis.html#concept-document-window
    pub(crate) fn associated_document(&self) -> CppDocument {
        self.associated_document_if_any()
            .expect("a Window has an associated Document once it is set up")
    }

    /// The associated Document of the Window, or None while the Window is being set up.
    pub(crate) fn associated_document_if_any(&self) -> Option<CppDocument> {
        let document = self.core().associated_document()?;
        // SAFETY: The Window keeps its associated Document alive.
        Some(unsafe { CppDocument::from_raw(core::ptr::from_ref(document.cell()).cast_mut().cast()) })
    }
}
