/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the interfaces implemented in Rust keep for a realm: the objects that a specification has a global object
//! hold, which every object of an interface in the realm of that global returns, and what the bindings ask LibWeb
//! about the realm once.

use core::cell::{Cell, RefCell};
use core::ffi::c_void;
use core::ptr::NonNull;

use libjs_rust::api::{
    EmbedderCell, EmbedderClass, EmbedderValue, ForeignCellSlot, FunctionObject, Gc, GcRefCell, GcWeak, Object,
    Promise, Realm, Trace, Vm, WeakMap,
};

use crate::bindings::environment_settings_object::CppEnvironmentSettingsObject;
use crate::bindings::interface::Ref;
use crate::bindings::intrinsics::Intrinsics;

use crate::bindings::services::web_bindings_wrapper_world;
use crate::bindings::world_realms::WorldRealm;
use crate::bindings::wrapper::WorldWrappers;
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
use crate::web_assembly::tag::Tag;

/// The wrapper world of a realm, Web::Bindings::WrapperWorld, which the realm keeps alive.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct WrapperWorld {
    world: NonNull<c_void>,
    is_main_world: bool,
}

impl WrapperWorld {
    /// The Web::Bindings::WrapperWorld, a world other than the main one, that LibWeb's C++ code passes.
    pub(crate) fn other_than_main(world: NonNull<c_void>) -> Self {
        Self {
            world,
            is_main_world: false,
        }
    }

    pub(crate) fn is_main_world(self) -> bool {
        self.is_main_world
    }

    /// The Web::Bindings::WrapperWorld, as LibWeb's C++ exports take it.
    pub(crate) fn as_ptr(self) -> *mut c_void {
        self.world.as_ptr()
    }
}

unsafe extern "C" {
    /// The cell that these bindings keep for the Web::Bindings::WrapperWorld, or null if they keep none yet.
    fn web_bindings_wrapper_world_bindings_data(wrapper_world: *mut c_void) -> *mut c_void;

    /// Makes the cell the one that these bindings keep for the Web::Bindings::WrapperWorld, which keeps none yet.
    fn web_bindings_set_wrapper_world_bindings_data(wrapper_world: *mut c_void, bindings_data: *mut c_void);
}

/// What the bindings keep for a wrapper world other than the main one, which the world and each realm of it keep alive.
#[derive(Default, Trace)]
pub(crate) struct WorldData {
    /// The wrappers that the world remembers and preserves, whichever realm of the world they are in.
    pub(crate) wrappers: WorldWrappers,
}

static WORLD_DATA_CLASS: EmbedderClass<WorldData> = EmbedderClass::new("WorldData");

impl EmbedderValue for WorldData {
    const CLASS: &'static EmbedderClass<Self> = &WORLD_DATA_CLASS;
}

#[derive(Clone, Trace)]
pub(crate) struct PendingRejection {
    pub(crate) promise: Gc<Promise>,
    pub(crate) location: Option<Box<(ak::Utf16String, u32, u32)>>,
}

#[derive(Default, Trace)]
pub(crate) struct RealmData {
    #[gc(untraced)]
    wrapper_world: Cell<Option<WrapperWorld>>,
    /// The data of the wrapper world of the realm, if it is no main world and the bindings asked for it.
    world_data: Cell<Option<Gc<EmbedderCell<WorldData>>>>,
    /// The realms that the Window of this realm has in wrapper worlds other than the main one, if this is its principal
    /// realm, see crate::bindings::world_realms.
    pub(crate) world_realms: GcRefCell<Vec<WorldRealm>>,
    /// The objects that the bindings created in the realm on first use.
    pub(crate) intrinsics: Intrinsics,
    /// https://html.spec.whatwg.org/multipage/webappapis.html#concept-realm-settings-object
    settings_object: ForeignCellSlot,
    /// https://streams.spec.whatwg.org/#count-queuing-strategy-size-function
    pub(crate) count_queuing_strategy_size_function: Cell<Option<Gc<FunctionObject>>>,
    /// https://streams.spec.whatwg.org/#byte-length-queuing-strategy-size-function
    pub(crate) byte_length_queuing_strategy_size_function: Cell<Option<Gc<FunctionObject>>>,
    /// The NativeError prototypes and constructors of the WebAssembly error types,
    /// https://webassembly.github.io/spec/js-api/#error-objects
    pub(crate) webassembly_error_prototypes: [Cell<Option<Gc<Object>>>; 4],
    pub(crate) webassembly_error_constructors: [Cell<Option<Gc<Object>>>; 4],
    /// The Tag object of the JavaScript exception tag, https://webassembly.github.io/spec/js-api/#javascript-exception-tag
    pub(crate) webassembly_js_tag: Cell<Option<Ref<Tag>>>,
    /// https://w3c.github.io/performance-timeline/#performance-timeline
    pub(crate) performance_timeline: Cell<Option<PerformanceTimelineRef>>,
    /// https://w3c.github.io/performance-timeline/#supportedentrytypes-attribute
    pub(crate) performance_observer_supported_entry_types: Cell<Option<Gc<Object>>>,
    /// https://w3c.github.io/event-timing/#sec-modifications-HTML
    pub(crate) event_timing_state: Cell<Option<WindowEventTimingStateRef>>,
    /// What the Window of the realm keeps of requestIdleCallback(), if this is its principal realm and it was asked
    /// for an idle callback.
    pub(crate) idle_callbacks: Cell<Option<WindowIdleCallbacksRef>>,
    /// The animation frame callbacks of the Window or the DedicatedWorkerGlobalScope of the realm, if this is its
    /// relevant realm and it was asked for one.
    pub(crate) animation_frame_callbacks: Cell<Option<AnimationFrameCallbacksRef>>,
    /// The timers of the Window, the WorkerGlobalScope or the WorkletGlobalScope of the realm, if this is its relevant
    /// realm and it armed one.
    pub(crate) timers: Cell<Option<GlobalTimersRef>>,
    /// The objects that the Window or the WorkerGlobalScope of the realm created on first use, if this is its relevant
    /// realm and it created one.
    pub(crate) global_scope_objects: Cell<Option<Gc<EmbedderCell<GlobalScopeObjects>>>>,
    /// https://w3c.github.io/paint-timing/#sec-reporting-paint-timing
    pub(crate) paint_timing_state: Cell<Option<DocumentPaintTimingStateRef>>,
    /// https://w3c.github.io/gamepad/#internal-slots
    pub(crate) navigator_gamepad: Cell<Option<NavigatorGamepadRef>>,
    /// https://html.spec.whatwg.org/multipage/system-state.html#pdf-viewer-plugin-objects
    pub(crate) pdf_viewer_plugin_objects: GcRefCell<Vec<Ref<Plugin>>>,
    /// https://html.spec.whatwg.org/multipage/system-state.html#pdf-viewer-mime-type-objects
    pub(crate) pdf_viewer_mime_type_objects: GcRefCell<Vec<Ref<MimeType>>>,
    /// The about-to-be-notified rejected promises list of the global object of the realm's settings object, if this
    /// is the realm of that settings object,
    /// https://html.spec.whatwg.org/multipage/webappapis.html#about-to-be-notified-rejected-promises-list
    pub(crate) about_to_be_notified_rejected_promises: GcRefCell<Vec<PendingRejection>>,
    /// https://html.spec.whatwg.org/multipage/webappapis.html#outstanding-rejected-promises-weak-set
    #[gc(untraced)]
    pub(crate) outstanding_rejected_promises_weak_set: RefCell<Vec<GcWeak<Promise>>>,
    /// Whether the settings object of the realm is known to have no responsible document that is a decoded SVG
    /// document, which only the realm of a window of a decoded SVG image has.
    #[gc(untraced)]
    pub(crate) has_no_decoded_svg_documents: Cell<bool>,
    /// The clones in the realm of the values that objects store once for every wrapper world, keyed by the value, if
    /// the realm is of a world that read such a value of another world, see crate::bindings::world_value.
    pub(crate) world_value_clones: Cell<Option<Gc<WeakMap>>>,
    #[gc(untraced)]
    pub(crate) page_access_active: Cell<bool>,
    pub(crate) extension_request_sites: Cell<Option<Gc<WeakMap>>>,
    /// The arrays of the realm that view the adoptedStyleSheets of the main world, keyed by its array, if the realm is
    /// of a world that read such an array, see crate::dom::adopted_style_sheets.
    pub(crate) adopted_style_sheets_views: Cell<Option<Gc<WeakMap>>>,
    /// The arrays of other worlds that view the observable arrays of adoptedStyleSheets of the realm, an internal Array
    /// keyed by the array of the realm, if script of another world read one, see crate::dom::adopted_style_sheets.
    pub(crate) adopted_style_sheets_world_views: Cell<Option<Gc<WeakMap>>>,
    /// The promises of the realm that mirror the promises that objects store once for every wrapper world, keyed by the
    /// stored promise, if the realm is of a world that read such a promise of another world, see
    /// crate::bindings::world_value.
    pub(crate) world_promise_mirrors: Cell<Option<Gc<WeakMap>>>,
    /// https://html.spec.whatwg.org/multipage/webappapis.html#concept-global-import-map
    #[gc(untraced)]
    pub(crate) import_map: RefCell<ImportMap>,
    /// https://html.spec.whatwg.org/multipage/webappapis.html#resolved-module-set
    // NOTE: The resolved module set ensures that module specifier resolution returns the same result when called
    //       multiple times with the same (referrer, specifier) pair. It does that by ensuring that import map rules that
    //       impact the specifier in its referrer's scope cannot be defined after its initial resolution. For now, only
    //       Window global objects have their module set data structures modified from the initial empty one.
    #[gc(untraced)]
    pub(crate) resolved_module_set: RefCell<Vec<SpecifierResolution>>,
    /// https://html.spec.whatwg.org/multipage/webappapis.html#concept-settings-object-module-map
    // NB: The realm that a Window has in a wrapper world other than the main one has a module map of its own.
    pub(crate) module_map: GcRefCell<ModuleMap>,
    /// The paths that the move() and remove() calls of FileSystemHandle objects that have yet to run hold.
    #[gc(untraced)]
    pub(crate) file_system_held_paths: HeldPaths,
    /// https://w3c.github.io/ServiceWorker/#environment-settings-object-service-worker-object-map
    pub(crate) service_worker_objects: GcRefCell<Vec<Ref<ServiceWorker>>>,
    /// https://w3c.github.io/ServiceWorker/#environment-settings-object-service-worker-registration-object-map
    pub(crate) service_worker_registration_objects: GcRefCell<Vec<Ref<ServiceWorkerRegistration>>>,
    /// The ServiceWorkerContainer whose service worker client is the realm's settings object.
    pub(crate) service_worker_container: Cell<Option<Ref<ServiceWorkerContainer>>>,
    /// https://w3c.github.io/ServiceWorker/#dfn-client-message-queue
    #[gc(untraced)]
    pub(crate) service_worker_client_message_queue: ClientMessageQueue,
    /// The requests to the Hub whose promises are of this realm.
    pub(crate) service_worker_pending_requests: GcRefCell<Vec<PendingRequestRef>>,
}

impl RealmData {
    /// The settings object of the realm, once LibWeb was asked for it.
    #[inline]
    pub(crate) fn settings_object(&self) -> Option<CppEnvironmentSettingsObject> {
        // SAFETY: The slot only ever holds the realm's live settings object, which it keeps alive.
        self.settings_object
            .get()
            .map(|settings_object| unsafe { CppEnvironmentSettingsObject::from_raw(settings_object.as_ptr()) })
    }

    pub(crate) fn set_settings_object(&self, settings_object: &CppEnvironmentSettingsObject) {
        // SAFETY: The settings object is a live cell of the heap the realm is in.
        unsafe { self.settings_object.set(NonNull::new(settings_object.as_ptr())) };
    }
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

/// The data of the wrapper world of the realm, a world other than the main one, which the first use in any realm of the
/// world creates.
pub(crate) fn world_data(vm: &Vm, realm: Gc<Realm>) -> Gc<EmbedderCell<WorldData>> {
    let data = realm_data(vm, realm);
    if let Some(world_data) = data.world_data.get() {
        return world_data;
    }
    let wrapper_world = wrapper_world_of(vm, realm);
    assert!(
        !wrapper_world.is_main_world(),
        "only a world other than the main one has data"
    );
    // SAFETY: The realm keeps its world alive, and the world keeps its live bindings data alive.
    let existing = NonNull::new(unsafe { web_bindings_wrapper_world_bindings_data(wrapper_world.as_ptr()) });
    let world_data = match existing {
        // SAFETY: As above, and the only cell that the world keeps for these bindings is its WorldData.
        Some(cell) => unsafe { Gc::<EmbedderCell<WorldData>>::from_non_null(cell.cast()) },
        None => {
            let world_data = WORLD_DATA_CLASS.allocate(vm, |_| WorldData::default());
            // SAFETY: The world is live and keeps no bindings data yet, and the cell is new.
            unsafe { web_bindings_set_wrapper_world_bindings_data(wrapper_world.as_ptr(), world_data.as_ptr().cast()) };
            world_data
        }
    };
    data.world_data.set(Some(world_data));
    world_data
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

/// The weak map of the realm in the slot of its data, which the first use creates.
pub(crate) fn weak_map_in(vm: &Vm, realm: Gc<Realm>, slot: &Cell<Option<Gc<WeakMap>>>) -> Gc<WeakMap> {
    if let Some(map) = slot.get() {
        return map;
    }
    let map = WeakMap::create(vm, realm);
    slot.set(Some(map));
    map
}

/// The wrapper world of the realm, which LibWeb is asked for once per realm.
pub(crate) fn wrapper_world_of(vm: &Vm, realm: Gc<Realm>) -> WrapperWorld {
    // NB: LibWeb sets the host defined data of a realm up before any binding runs in it.
    wrapper_world_if_set_up(vm, realm).expect("a realm of LibWeb has a wrapper world")
}

/// The wrapper world of the realm, or none while LibWeb has yet to set the host defined data of the realm up.
pub(crate) fn wrapper_world_if_set_up(vm: &Vm, realm: Gc<Realm>) -> Option<WrapperWorld> {
    let data = realm_data(vm, realm);
    if let Some(wrapper_world) = data.wrapper_world.get() {
        return Some(wrapper_world);
    }
    let wrapper_world = wrapper_world_of_host_defined(realm)?;
    data.wrapper_world.set(Some(wrapper_world));
    Some(wrapper_world)
}

/// Whether the running script is of a wrapper world other than the main one.
pub(crate) fn running_script_is_of_other_world(vm: &Vm) -> bool {
    vm.current_realm()
        .and_then(|realm| wrapper_world_if_set_up(vm, realm))
        .is_some_and(|world| !world.is_main_world())
}

#[unsafe(no_mangle)]
pub extern "C" fn web_bindings_running_script_is_of_other_world() -> bool {
    running_script_is_of_other_world(Vm::of_this_thread())
}

/// wrapper_world_if_set_up(), without allocating the data of the realm.
fn wrapper_world_if_set_up_without_allocating(realm: Gc<Realm>) -> Option<WrapperWorld> {
    if let Some(wrapper_world) = realm
        .embedder_data::<RealmData>()
        .and_then(|data| data.wrapper_world.get())
    {
        return Some(wrapper_world);
    }
    wrapper_world_of_host_defined(realm)
}

fn wrapper_world_of_host_defined(realm: Gc<Realm>) -> Option<WrapperWorld> {
    let host_defined = realm.host_defined()?;
    let mut is_main_world = false;
    // SAFETY: The host defined data of a realm of LibWeb is a live Web::Bindings::HostDefined.
    let world = unsafe { web_bindings_wrapper_world(host_defined.as_ptr(), &raw mut is_main_world) };
    Some(WrapperWorld {
        world: NonNull::new(world).expect("host defined data has a wrapper world"),
        is_main_world,
    })
}

/// Whether script of the realm may see that code of the other realm runs: in the stacks of its errors, and as the
/// caller of its functions. Script of one world never sees the frames of another world, in either direction, but the
/// main worlds of the windows of an agent see each other's frames, as they see each other's objects.
///
/// INTEROP: Other browsers leave out the frames of code that script may not access when they capture a stack, and show
///          no caller of such code.
pub(crate) fn host_realm_may_see_frames_of_realm(_vm: &Vm, realm: Gc<Realm>, frame_realm: Gc<Realm>) -> bool {
    // NB: This runs while the VM walks its frames, so it allocates nothing.
    match (
        wrapper_world_if_set_up_without_allocating(realm),
        wrapper_world_if_set_up_without_allocating(frame_realm),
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
