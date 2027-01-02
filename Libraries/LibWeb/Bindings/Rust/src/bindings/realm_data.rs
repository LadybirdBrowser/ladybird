/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the interfaces implemented in Rust keep for a realm: the objects that a specification has a global object
//! hold, which every object of an interface in the realm of that global returns, and what the bindings ask LibWeb
//! about the realm once.

use core::cell::{Cell, RefCell};

use libjs_rust::api::{
    EmbedderCell, EmbedderClass, EmbedderValue, FunctionObject, Gc, GcRefCell, GcWeak, Object, Promise, ProxyObject,
    Realm, RecordedCell, Trace, Value, Vm, WeakMap,
};
use libsnapshot_rust::SnapshotInParts;

use crate::bindings::interface::Ref;
use crate::bindings::intrinsics::Intrinsics;
use crate::bindings::world_realms::WorldRealm;
use crate::bindings::wrapper_world::WrapperWorld;
use crate::event_timing::event_timing::WindowEventTimingStateRef;
use crate::file_system::file_system_handle::HeldPaths;
use crate::gamepad::navigator_gamepad::NavigatorGamepadRef;
use crate::html::animation_frame_callbacks::AnimationFrameCallbacksRef;
use crate::html::environments::SpecifierResolution;
use crate::html::import_map::ImportMap;
use crate::html::mime_type::MimeType;
use crate::html::module_map::ModuleMap;
use crate::html::plugin::Plugin;
use crate::html::timers::GlobalTimersRef;
use crate::html::window_or_worker_global_scope::GlobalScopeObjects;
use crate::paint_timing::paint_timing::DocumentPaintTimingStateRef;
use crate::performance_timeline::performance_timeline::PerformanceTimelineRef;
use crate::request_idle_callback::idle_callbacks::WindowIdleCallbacksRef;
use crate::service_worker::service_worker::ServiceWorker;
use crate::service_worker::service_worker_container::{ClientMessageQueue, PendingRequestRef, ServiceWorkerContainer};
use crate::service_worker::service_worker_registration::ServiceWorkerRegistration;
use crate::snapshot::window::SavedWindow;
use crate::web_assembly::tag::Tag;
use crate::web_extensions::user_scripts::Membrane;

#[derive(Clone, Trace)]
pub(crate) struct PendingRejection {
    pub(crate) promise: Gc<Promise>,
    pub(crate) location: Option<Box<(ak::Utf16String, u32, u32)>>,
}

#[derive(Default, Trace, SnapshotInParts)]
pub(crate) struct RealmData {
    /// The wrapper world of the realm, which it has once its [[HostDefined]] is set.
    #[snapshot(made_again = "with the realm")]
    pub(crate) wrapper_world: Cell<Option<WrapperWorld>>,
    /// The realms that the Window of this realm has in wrapper worlds other than the main one, if this is its principal
    /// realm, see crate::bindings::world_realms.
    #[snapshot(made_again = "for who compares realms, and write_page() refuses a page with any other")]
    pub(crate) world_realms: GcRefCell<Vec<WorldRealm>>,
    /// The objects that the bindings created in the realm on first use.
    #[snapshot(made_again = "with the realm, to which the file has what script changed in it")]
    pub(crate) intrinsics: Intrinsics,
    /// https://streams.spec.whatwg.org/#count-queuing-strategy-size-function
    #[snapshot(refused = "a CountQueuingStrategy")]
    pub(crate) count_queuing_strategy_size_function: RecordedCell<Option<Gc<FunctionObject>>>,
    /// https://streams.spec.whatwg.org/#byte-length-queuing-strategy-size-function
    #[snapshot(refused = "a ByteLengthQueuingStrategy")]
    pub(crate) byte_length_queuing_strategy_size_function: RecordedCell<Option<Gc<FunctionObject>>>,
    /// The NativeError prototypes and constructors of the WebAssembly error types,
    /// https://webassembly.github.io/spec/js-api/#error-objects
    #[snapshot(made_again = "with the realm, to which the file has what script changed in it")]
    pub(crate) webassembly_error_prototypes: [RecordedCell<Option<Gc<Object>>>; 4],
    #[snapshot(made_again = "with the realm, to which the file has what script changed in it")]
    pub(crate) webassembly_error_constructors: [RecordedCell<Option<Gc<Object>>>; 4],
    /// The Tag object of the JavaScript exception tag, https://webassembly.github.io/spec/js-api/#javascript-exception-tag
    #[snapshot(refused = "WebAssembly.JSTag")]
    pub(crate) webassembly_js_tag: RecordedCell<Option<Ref<Tag>>>,
    /// https://w3c.github.io/performance-timeline/#performance-timeline
    #[snapshot(in_parts)]
    pub(crate) performance_timeline: RecordedCell<Option<PerformanceTimelineRef>>,
    /// https://w3c.github.io/performance-timeline/#supportedentrytypes-attribute
    #[snapshot(in_part = SavedWindow::supported_entry_types)]
    pub(crate) performance_observer_supported_entry_types: RecordedCell<Option<Gc<Object>>>,
    /// https://w3c.github.io/event-timing/#sec-modifications-HTML
    #[snapshot(in_part = SavedWindow::event_timing)]
    pub(crate) event_timing_state: RecordedCell<Option<WindowEventTimingStateRef>>,
    /// What the Window of the realm keeps of requestIdleCallback(), if this is its principal realm and it was asked
    /// for an idle callback.
    #[snapshot(refused = "an idle callback")]
    pub(crate) idle_callbacks: RecordedCell<Option<WindowIdleCallbacksRef>>,
    /// The animation frame callbacks of the Window or the DedicatedWorkerGlobalScope of the realm, if this is its
    /// relevant realm and it was asked for one.
    #[snapshot(refused = "an animation frame callback")]
    pub(crate) animation_frame_callbacks: RecordedCell<Option<AnimationFrameCallbacksRef>>,
    /// The timers of the Window, the WorkerGlobalScope or the WorkletGlobalScope of the realm, if this is its relevant
    /// realm and it armed one.
    #[snapshot(in_parts)]
    pub(crate) timers: RecordedCell<Option<GlobalTimersRef>>,
    /// The objects that the Window or the WorkerGlobalScope of the realm created on first use, if this is its relevant
    /// realm and it created one.
    #[snapshot(in_parts)]
    pub(crate) global_scope_objects: RecordedCell<Option<Gc<EmbedderCell<GlobalScopeObjects>>>>,
    /// https://w3c.github.io/paint-timing/#sec-reporting-paint-timing
    #[snapshot(in_parts)]
    pub(crate) paint_timing_state: RecordedCell<Option<DocumentPaintTimingStateRef>>,
    /// https://w3c.github.io/gamepad/#internal-slots
    #[snapshot(refused = "a Gamepad")]
    pub(crate) navigator_gamepad: RecordedCell<Option<NavigatorGamepadRef>>,
    /// https://html.spec.whatwg.org/multipage/system-state.html#pdf-viewer-plugin-objects
    #[snapshot(made_again = "as one of the objects of the window")]
    pub(crate) pdf_viewer_plugin_objects: GcRefCell<Vec<Ref<Plugin>>>,
    /// https://html.spec.whatwg.org/multipage/system-state.html#pdf-viewer-mime-type-objects
    #[snapshot(made_again = "as one of the objects of the window")]
    pub(crate) pdf_viewer_mime_type_objects: GcRefCell<Vec<Ref<MimeType>>>,
    /// The about-to-be-notified rejected promises list of the global object of the realm's settings object, if this
    /// is the realm of that settings object,
    /// https://html.spec.whatwg.org/multipage/webappapis.html#about-to-be-notified-rejected-promises-list
    #[snapshot(waits_for = "a rejected promise whose event is still to come")]
    pub(crate) about_to_be_notified_rejected_promises: GcRefCell<Vec<PendingRejection>>,
    /// https://html.spec.whatwg.org/multipage/webappapis.html#outstanding-rejected-promises-weak-set
    #[gc(untraced)]
    #[snapshot(refused = "a rejected promise that nothing handles")]
    pub(crate) outstanding_rejected_promises_weak_set: RefCell<Vec<GcWeak<Promise>>>,
    /// Whether the settings object of the realm is known to have no responsible document that is a decoded SVG
    /// document, which only the realm of a window of a decoded SVG image has.
    #[gc(untraced)]
    #[snapshot(made_again = "a cache")]
    pub(crate) has_no_decoded_svg_documents: Cell<bool>,
    /// The clones in the realm of the values that objects store once for every wrapper world, keyed by the value, if
    /// the realm is of a world that read such a value of another world, see crate::bindings::world_value.
    #[snapshot(made_again = "for realms of other worlds, which no page with one has")]
    pub(crate) world_value_clones: RecordedCell<Option<Gc<WeakMap>>>,
    #[gc(untraced)]
    #[snapshot(refused = "a script of an extension")]
    pub(crate) page_access_active: Cell<bool>,
    /// What gives the realm its handles for objects of the page, if it is of a content script.
    #[snapshot(refused = "a script of an extension")]
    pub(crate) page_membrane: RecordedCell<Option<Membrane>>,
    #[snapshot(refused = "a script of an extension")]
    pub(crate) extension_request_sites: RecordedCell<Option<Gc<WeakMap>>>,
    /// The arrays of the realm that view the adoptedStyleSheets of the main world, keyed by its array, if the realm is
    /// of a world that read such an array, see crate::dom::adopted_style_sheets.
    #[snapshot(made_again = "for realms of other worlds, which no page with one has")]
    pub(crate) adopted_style_sheets_views: RecordedCell<Option<Gc<WeakMap>>>,
    /// The arrays of other worlds that view the observable arrays of adoptedStyleSheets of the realm, an internal Array
    /// keyed by the array of the realm, if script of another world read one, see crate::dom::adopted_style_sheets.
    #[snapshot(refused = "a script of an extension")]
    pub(crate) adopted_style_sheets_world_views: RecordedCell<Option<Gc<WeakMap>>>,
    /// The promises of the realm that mirror the promises that objects store once for every wrapper world, keyed by the
    /// stored promise, if the realm is of a world that read such a promise of another world, see
    /// crate::bindings::world_value.
    #[snapshot(made_again = "for realms of other worlds, which no page with one has")]
    pub(crate) world_promise_mirrors: RecordedCell<Option<Gc<WeakMap>>>,
    /// The entries of [[CrossOriginPropertyDescriptorMap]] internal slots that script of the realm made, keyed by the
    /// object with the slot, see crate::html::cross_origin.
    #[snapshot(refused = "a window or a location of another origin")]
    pub(crate) cross_origin_property_descriptor_maps: RecordedCell<Option<Gc<WeakMap>>>,
    /// https://html.spec.whatwg.org/multipage/webappapis.html#concept-global-import-map
    #[gc(untraced)]
    #[snapshot(refused = "an import map")]
    pub(crate) import_map: RefCell<ImportMap>,
    /// https://html.spec.whatwg.org/multipage/webappapis.html#resolved-module-set
    // NOTE: The resolved module set ensures that module specifier resolution returns the same result when called
    //       multiple times with the same (referrer, specifier) pair. It does that by ensuring that import map rules that
    //       impact the specifier in its referrer's scope cannot be defined after its initial resolution. For now, only
    //       Window global objects have their module set data structures modified from the initial empty one.
    #[gc(untraced)]
    #[snapshot(refused = "a module script")]
    pub(crate) resolved_module_set: RefCell<Vec<SpecifierResolution>>,
    /// https://html.spec.whatwg.org/multipage/webappapis.html#concept-settings-object-module-map
    // NB: The realm that a Window has in a wrapper world other than the main one has a module map of its own.
    #[snapshot(refused = "a module script")]
    pub(crate) module_map: GcRefCell<ModuleMap>,
    /// The paths that the move() and remove() calls of FileSystemHandle objects that have yet to run hold.
    #[gc(untraced)]
    #[snapshot(waits_for = "a file that is moved or removed")]
    pub(crate) file_system_held_paths: HeldPaths,
    /// https://w3c.github.io/ServiceWorker/#environment-settings-object-service-worker-object-map
    #[snapshot(refused = "a ServiceWorker")]
    pub(crate) service_worker_objects: GcRefCell<Vec<Ref<ServiceWorker>>>,
    /// https://w3c.github.io/ServiceWorker/#environment-settings-object-service-worker-registration-object-map
    #[snapshot(refused = "a ServiceWorkerRegistration")]
    pub(crate) service_worker_registration_objects: GcRefCell<Vec<Ref<ServiceWorkerRegistration>>>,
    /// The ServiceWorkerContainer whose service worker client is the realm's settings object.
    #[snapshot(refused = "navigator.serviceWorker")]
    pub(crate) service_worker_container: RecordedCell<Option<Ref<ServiceWorkerContainer>>>,
    /// https://w3c.github.io/ServiceWorker/#dfn-client-message-queue
    #[gc(untraced)]
    #[snapshot(refused = "a message of a service worker")]
    pub(crate) service_worker_client_message_queue: ClientMessageQueue,
    /// The requests to the Hub whose promises are of this realm.
    #[snapshot(waits_for = "a request about service workers")]
    pub(crate) service_worker_pending_requests: GcRefCell<Vec<PendingRequestRef>>,
}

static REALM_DATA_CLASS: EmbedderClass<RealmData> = EmbedderClass::new("RealmData");

impl EmbedderValue for RealmData {
    const CLASS: &'static EmbedderClass<Self> = &REALM_DATA_CLASS;
}

/// The data of the realm, which the first use in a realm creates.
pub(crate) fn realm_data(vm: &Vm, realm: Gc<Realm>) -> Gc<EmbedderCell<RealmData>> {
    if let Some(data) = realm.embedder_data::<RealmData>() {
        return data;
    }
    let data = REALM_DATA_CLASS.allocate(vm, |_| RealmData::default());
    realm.set_embedder_data(data);
    data
}

/// Whether script of the realm is of another wrapper world than the realm of a stored value.
pub(crate) fn is_of_another_world(vm: &Vm, realm: Gc<Realm>, value_realm: Gc<Realm>) -> bool {
    if value_realm == realm {
        return false;
    }
    // NB: The empty realm holds the WindowProxy objects of the main world for Windows of other processes and nothing
    //     else, see Vm::empty_realm(), and it has no data to ask for its world.
    if value_realm == vm.empty_realm() {
        return wrapper_world_if_set_up(vm, realm).is_some_and(|world| !world.is_main_world());
    }
    match (
        wrapper_world_if_set_up(vm, realm),
        wrapper_world_if_set_up(vm, value_realm),
    ) {
        (Some(world), Some(value_world)) => world != value_world,
        _ => false,
    }
}

/// The membrane of the content script that the value is a handle of, if it can be one.
fn page_membrane_of_handle(value: Value) -> Option<Membrane> {
    if !value.is_object() || !value.as_object().is::<ProxyObject>() {
        return None;
    }
    value
        .as_object()
        .shape()
        .realm()
        .embedder_data::<RealmData>()?
        .page_membrane
        .get()
}

/// The page's object that the value stands for, if it is a handle that a content script has for one.
pub(crate) fn page_object_of_handle(value: Value) -> Option<Value> {
    page_membrane_of_handle(value)?.targets.weak_map_get(value.as_cell())
}

/// The page's object that the value shows only the plain data of, if it is such a handle from XPCNativeWrapper.
pub(crate) fn page_object_of_view(value: Value) -> Option<Gc<Object>> {
    page_membrane_of_handle(value)?.object_of_view(value)
}

/// An entry of a Map or Set of the page, as the handle for that collection shows it.
pub(crate) fn entry_through_handle(vm: &Vm, collection: Value, entry: Value) -> Value {
    match page_membrane_of_handle(collection) {
        Some(membrane) => membrane.view_of(vm, entry),
        None => entry,
    }
}

/// The weak map of the realm in the slot of its data, which the first use creates.
pub(crate) fn weak_map_in(vm: &Vm, realm: Gc<Realm>, slot: &RecordedCell<Option<Gc<WeakMap>>>) -> Gc<WeakMap> {
    if let Some(map) = slot.get() {
        return map;
    }
    let map = WeakMap::create(vm, realm);
    slot.set(Some(map));
    map
}

/// The wrapper world of the realm.
pub(crate) fn wrapper_world_of(vm: &Vm, realm: Gc<Realm>) -> WrapperWorld {
    // NB: The [[HostDefined]] of a realm is set before any binding runs in it.
    wrapper_world_if_set_up(vm, realm).expect("a realm of LibWeb has a wrapper world")
}

/// The wrapper world of the realm, or none while the [[HostDefined]] of the realm has yet to be set.
pub(crate) fn wrapper_world_if_set_up(_vm: &Vm, realm: Gc<Realm>) -> Option<WrapperWorld> {
    realm.embedder_data::<RealmData>()?.wrapper_world.get()
}

/// Whether the running script is of a wrapper world other than the main one.
pub(crate) fn running_script_is_of_other_world(vm: &Vm) -> bool {
    vm.current_realm()
        .and_then(|realm| wrapper_world_if_set_up(vm, realm))
        .is_some_and(|world| !world.is_main_world())
}

/// Whether script of the realm may see that code of the other realm runs: in the stacks of its errors, and as the
/// caller of its functions. Script of one world never sees the frames of another world, in either direction, but the
/// main worlds of the windows of an agent see each other's frames, as they see each other's objects.
///
/// INTEROP: Other browsers leave out the frames of code that script may not access when they capture a stack, and show
///          no caller of such code.
pub(crate) fn host_realm_may_see_frames_of_realm(vm: &Vm, realm: Gc<Realm>, frame_realm: Gc<Realm>) -> bool {
    // NB: This runs while the VM walks its frames, so it allocates nothing.
    match (
        wrapper_world_if_set_up(vm, realm),
        wrapper_world_if_set_up(vm, frame_realm),
    ) {
        (Some(world), Some(frame_world)) => {
            world == frame_world || (world.is_main_world() && frame_world.is_main_world())
        }
        // NB: Every realm that script can reach has a wrapper world; only realms that LibWeb has yet to set up or that it
        //     made for its own steps have none. Such a realm sees and is seen by no realm of a world, so that it never
        //     joins realms of two worlds.
        (None, None) => true,
        _ => false,
    }
}
