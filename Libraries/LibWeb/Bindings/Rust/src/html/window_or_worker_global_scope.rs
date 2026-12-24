/*
 * Copyright (c) 2022, Andrew Kaster <akaster@serenityos.org>
 * Copyright (c) 2023, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2023, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2025-2026, Shannon Booth <shannon@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! WindowOrWorkerGlobalScope, https://html.spec.whatwg.org/multipage/webappapis.html#windoworworkerglobalscope

use core::cell::{Cell, RefCell};
use core::ffi::c_void;
use core::ptr::NonNull;
use std::borrow::Cow;
use std::collections::HashMap;

use ak::{Base64Alphabet, LastChunkHandling, Utf16String, Utf16StringUnits, decode_base64, encode_base64};
use libjs_rust::api::{
    EmbedderCell, EmbedderClass, EmbedderValue, Gc, GcRefCell, MarkedVec, Object, Realm, Trace, Value, Vm,
};
use libweb_rust::dom::bindings::{self as dom_bindings, HookException};

use crate::bindings::callback::CallbackFunction;
use crate::bindings::conversions::{ByteString, UsvString};
use crate::bindings::cpp_cell::{LentCppCell, cpp_class};
use crate::bindings::dom_event_target::DomEventTarget;
use crate::bindings::dom_node::{hook_exception, wrap_wrappable};
use crate::bindings::environment_settings_object::{
    CppEnvironmentSettingsObject, relevant_settings_object, settings_object_argument,
};
use crate::bindings::event_target::CppEventTarget;
use crate::bindings::interface::{Interface, Ref, wrap};
use crate::bindings::promise::OnceSteps;
use crate::bindings::realm_data::{realm_data, wrapper_world_of};
use crate::bindings::world::{self, BrandedCallContext, StoredPromise, StoredValue, ToWorldValue};
use crate::bindings::wrapper::main_world_wrapper;
use crate::bindings::wrapper::wrap_rust_interface_object;
use crate::bindings::{Exception, WebIdlResult};
use crate::cookie_store::cookie_store::CookieStore;
use crate::crypto::crypto::Crypto;
use crate::css::font_computer::FontComputerRef;
use crate::css::screen::Screen;
use crate::fetch::request::{RequestInfo, RequestInit, fetch_steps};
use crate::html::animation_frame_callbacks;
use crate::html::bar_prop::BarProp;
use crate::html::exception_reporting::{OmitError, report_an_exception};
use crate::html::external::External;
use crate::html::location::Location;
use crate::html::message_port::StructuredSerializeOptions;
use crate::html::microtask_queue;
use crate::html::navigator::Navigator;
use crate::html::structured_serialize::transfer_record::TransferRecord;
use crate::html::structured_serialize::{
    TransferListEntry, structured_deserialize_with_transfer, structured_serialize_with_transfer,
};
use crate::html::timers::{
    GlobalTimers, TimerArguments, run_timer_initialization_steps, timers_of, timers_of_global_if_any,
    timers_of_settings_object_if_any,
};
use crate::html::worker_location::WorkerLocation;
use crate::html::worker_navigator::WorkerNavigator;
use crate::indexed_db::idb_factory::IDBFactory;
use crate::performance_timeline::performance_timeline::PerformanceTimeline;
use crate::permissions_api::permission_status::PermissionStatus;
use crate::service_worker::cache_storage::CacheStorage;
use crate::service_worker::clients::Clients;
use crate::speech::speech_synthesis::SpeechSynthesis;
use crate::storage_api::storage_manager::StorageManager;
use crate::trusted_types::trusted_script::TrustedScript;
use crate::trusted_types::trusted_type_policy_factory::TrustedTypePolicyFactory;
use crate::web_audio::audio_worklet_global_scope::AudioWorkletGlobalScope;
use crate::web_locks::lock_manager::LockManager;

// https://html.spec.whatwg.org/multipage/structured-data.html#dom-structuredclone
pub(crate) fn structured_clone(
    cx: &BrandedCallContext<'_>,
    value: Value,
    transfer: &[impl TransferListEntry],
) -> WebIdlResult<Value> {
    // 1. Let serialized be ? StructuredSerializeWithTransfer(value, options["transfer"]).
    let serialized = structured_serialize_with_transfer(cx, value, transfer)?;

    // 2. Let deserializeRecord be ? StructuredDeserializeWithTransfer(serialized, this's relevant realm).
    let deserialize_record = structured_deserialize_with_transfer(cx, serialized);
    TransferRecord::discard(serialized);

    // 3. Return deserializeRecord.[[Deserialized]].
    Ok(deserialize_record?.deserialized)
}

// https://w3c.github.io/trusted-types/dist/spec/#dom-windoworworkerglobalscope-trustedtypes
pub(crate) fn trusted_types(global_object: Gc<Object>) -> Ref<TrustedTypePolicyFactory> {
    let vm = Vm::of_this_thread();
    let realm = relevant_settings_object(global_object).realm();
    global_scope_object_in(
        vm,
        realm,
        |objects| &objects.trusted_types,
        || TrustedTypePolicyFactory::create(vm, realm),
    )
}

/// The objects that a Window or a worker global scope creates on first use, which the data of its relevant realm keeps
/// once it created one.
#[derive(Default, Trace)]
pub(crate) struct GlobalScopeObjects {
    /// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location
    pub(crate) location: Cell<Option<Ref<Location>>>,
    /// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-window-locationbar
    pub(crate) locationbar: Cell<Option<Ref<BarProp>>>,
    /// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-window-menubar
    pub(crate) menubar: Cell<Option<Ref<BarProp>>>,
    /// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-window-personalbar
    pub(crate) personalbar: Cell<Option<Ref<BarProp>>>,
    /// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-window-scrollbars
    pub(crate) scrollbars: Cell<Option<Ref<BarProp>>>,
    /// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-window-statusbar
    pub(crate) statusbar: Cell<Option<Ref<BarProp>>>,
    /// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-window-toolbar
    pub(crate) toolbar: Cell<Option<Ref<BarProp>>>,
    /// https://html.spec.whatwg.org/multipage/obsolete.html#dom-external
    pub(crate) external: Cell<Option<Ref<External>>>,
    /// https://wicg.github.io/speech-api/#dom-window-speechsynthesis
    pub(crate) speech_synthesis: Cell<Option<Ref<SpeechSynthesis>>>,
    /// https://drafts.csswg.org/cssom-view/#dom-window-screen
    pub(crate) screen: Cell<Option<Ref<Screen>>>,
    crypto: Cell<Option<Ref<Crypto>>>,
    caches: Cell<Option<Ref<CacheStorage>>>,
    indexed_db: Cell<Option<Ref<IDBFactory>>>,
    trusted_types: Cell<Option<Ref<TrustedTypePolicyFactory>>>,
    /// https://html.spec.whatwg.org/multipage/system-state.html#dom-navigator
    pub(crate) navigator: Cell<Option<Ref<Navigator>>>,
    /// https://html.spec.whatwg.org/multipage/workers.html#dom-workerglobalscope-location
    // NOTE: While the WorkerLocation object is created after the WorkerGlobalScope object, this is not problematic as it
    //       cannot be observed from script.
    pub(crate) worker_location: Cell<Option<Ref<WorkerLocation>>>,
    /// https://html.spec.whatwg.org/multipage/workers.html#dom-worker-navigator
    pub(crate) worker_navigator: Cell<Option<Ref<WorkerNavigator>>>,
    // https://storage.spec.whatwg.org/#api
    // Each environment settings object has an associated StorageManager object.
    pub(crate) storage_manager: Cell<Option<Ref<StorageManager>>>,
    // https://w3c.github.io/web-locks/#navigator-mixins
    // Each environment settings object has a LockManager object.
    pub(crate) lock_manager: Cell<Option<Ref<LockManager>>>,
    /// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-window-status
    #[gc(untraced)]
    pub(crate) status: RefCell<Utf16String>,
    /// https://html.spec.whatwg.org/multipage/webappapis.html#in-error-reporting-mode
    pub(crate) in_error_reporting_mode: Cell<bool>,
    // https://html.spec.whatwg.org/multipage/web-messaging.html#broadcasting-to-other-browsing-contexts
    // The open BroadcastChannel objects with a message or messageerror listener, which this global keeps alive. They're
    // held here rather than rooted — so a channel that's never closed can't keep its global alive.
    pub(crate) strongly_referenced_broadcast_channels: GcRefCell<Vec<CppEventTarget>>,
    /// https://w3c.github.io/permissions/#garbage-collection
    pub(crate) strongly_referenced_permission_statuses: GcRefCell<Vec<Ref<PermissionStatus>>>,
    /// The objects that this global keeps alive while they have pending activity, by address.
    pub(crate) objects_with_pending_activity: GcRefCell<HashMap<usize, CppEventTarget>>,
    /// The associated CookieStore of a Window or a ServiceWorkerGlobalScope, https://cookiestore.spec.whatwg.org/#globals
    pub(crate) cookie_store: Cell<Option<Ref<CookieStore>>>,
    /// https://w3c.github.io/ServiceWorker/#service-worker-global-scope-clients
    pub(crate) service_worker_clients: Cell<Option<Ref<Clients>>>,
    /// The font computer of a WorkerGlobalScope, once something asks for its fonts. That of a Window is its document's.
    pub(crate) worker_font_computer: Cell<Option<FontComputerRef>>,
    /// The state of an AudioWorkletGlobalScope, which the AudioWorklet that created it makes with it.
    pub(crate) audio_worklet_global_scope: Cell<Option<Gc<EmbedderCell<AudioWorkletGlobalScope>>>>,
}

static GLOBAL_SCOPE_OBJECTS_CLASS: EmbedderClass<GlobalScopeObjects> = EmbedderClass::new("GlobalScopeObjects");

impl EmbedderValue for GlobalScopeObjects {
    const CLASS: &'static EmbedderClass<Self> = &GLOBAL_SCOPE_OBJECTS_CLASS;
}

/// The objects of the global scope, a Window or a WorkerGlobalScope.
pub(crate) fn objects_of_global_scope(this: &DomEventTarget, vm: &Vm) -> Gc<EmbedderCell<GlobalScopeObjects>> {
    global_scope_objects(vm, global_object_of(this).shape().realm())
}

/// The objects of the global scope whose relevant realm the realm is.
pub(crate) fn global_scope_objects(vm: &Vm, realm: Gc<Realm>) -> Gc<EmbedderCell<GlobalScopeObjects>> {
    let data = realm_data(vm, realm);
    data.global_scope_objects.get().unwrap_or_else(|| {
        let objects = GLOBAL_SCOPE_OBJECTS_CLASS.allocate(vm, |_| GlobalScopeObjects::default());
        data.global_scope_objects.set(Some(objects));
        objects
    })
}

pub(crate) fn global_scope_objects_if_any(vm: &Vm, realm: Gc<Realm>) -> Option<Gc<EmbedderCell<GlobalScopeObjects>>> {
    realm_data(vm, realm).global_scope_objects.get()
}

#[unsafe(no_mangle)]
pub extern "C" fn web_html_set_has_pending_activity(
    global_settings_object: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
    event_target: &LentCppCell<cpp_class::EventTarget>,
    has_pending_activity: bool,
) {
    let (_, realm) = settings_object_argument(global_settings_object);
    CppEventTarget::from_lent(event_target).set_has_pending_activity(realm, has_pending_activity);
}

#[unsafe(no_mangle)]
pub extern "C" fn web_html_has_pending_activity(
    global_settings_object: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
    event_target: &LentCppCell<cpp_class::EventTarget>,
) -> bool {
    let (vm, realm) = settings_object_argument(global_settings_object);
    let address = CppEventTarget::from_lent(event_target).as_ptr().addr();
    global_scope_objects_if_any(vm, realm)
        .is_some_and(|objects| objects.objects_with_pending_activity.borrow().contains_key(&address))
}

#[unsafe(no_mangle)]
pub extern "C" fn web_html_clear_objects_with_pending_activity(
    global_settings_object: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
) {
    let (vm, realm) = settings_object_argument(global_settings_object);
    if let Some(objects) = global_scope_objects_if_any(vm, realm) {
        objects.objects_with_pending_activity.borrow_mut(vm).clear();
    }
}

/// The object in the slot of the objects of the global scope whose relevant realm the realm is, which `create` creates
/// on first use.
pub(crate) fn global_scope_object_in<T: Interface>(
    vm: &Vm,
    realm: Gc<Realm>,
    slot: fn(&GlobalScopeObjects) -> &Cell<Option<Ref<T>>>,
    create: impl FnOnce() -> Ref<T>,
) -> Ref<T> {
    let objects = global_scope_objects(vm, realm);
    if let Some(object) = slot(&objects).get() {
        return object;
    }
    let object = create();
    slot(&objects).set(Some(object));
    object
}

/// The object in the slot of the objects of the global scope, which `create` creates in its relevant realm on first
/// use, wrapped in the realm of the call context.
pub(crate) fn wrapped_global_scope_object<T: Interface>(
    this: &DomEventTarget,
    cx: &BrandedCallContext<'_>,
    slot: fn(&GlobalScopeObjects) -> &Cell<Option<Ref<T>>>,
    create: impl FnOnce(&Vm, Gc<Realm>) -> Ref<T>,
) -> WebIdlResult<Value> {
    let realm = global_object_of(this).shape().realm();
    let object = global_scope_object_in(cx.vm(), realm, slot, || create(cx.vm(), realm));
    Ok(Value::from_object(wrap(cx, object)))
}

/// https://html.spec.whatwg.org/multipage/webappapis.html#windoworworkerglobalscope
// NB: It is held as its relevant settings object, which is all that its steps need of it.
#[derive(Clone, Trace)]
pub(crate) struct CppWindowOrWorkerGlobalScope(pub(crate) CppEnvironmentSettingsObject);

impl CppWindowOrWorkerGlobalScope {
    // https://html.spec.whatwg.org/multipage/timers-and-user-prompts.html#run-steps-after-a-timeout
    // NB: Returns the key of the timer, which cancel_timeout_steps() takes.
    pub(crate) fn run_steps_after_a_timeout<C: Trace + Clone + 'static>(
        &self,
        vm: &Vm,
        milliseconds: u64,
        captures: C,
        steps: fn(&Vm, C),
    ) -> i32 {
        let steps = OnceSteps::new(vm, captures, steps);
        GlobalTimers::run_steps_after_a_timeout(timers_of(vm, self.0.global_object()), vm, milliseconds, steps)
    }

    /// Stops the timer of run_steps_after_a_timeout() with the key, so that its steps do not run.
    pub(crate) fn cancel_timeout_steps(&self, timer_key: i32) {
        let vm = Vm::of_this_thread();
        if let Some(timers) = timers_of_settings_object_if_any(vm, &self.0) {
            timers.cancel_timeout_steps(vm, timer_key);
        }
    }
}

/// https://html.spec.whatwg.org/multipage/webappapis.html#timerhandler
pub(crate) enum TimerHandler {
    DOMString(Utf16String),
    Function(CallbackFunction),
    TrustedScript(Ref<TrustedScript>),
}

/// The objects that a Window or a worker global scope holds, which web_html_global_scope_object() wraps.
#[derive(Clone, Copy)]
#[repr(u8)]
pub(crate) enum GlobalScopeObject {
    History = 0,
    Navigation = 1,
    FrameElement = 2,
    Event = 3,
    LocalStorage = 4,
    SessionStorage = 5,
    Document = 6,
    ServiceWorkerRegistration = 7,
    ServiceWorker = 8,
}

/// The strings of a Window or a worker global scope that web_html_global_scope_string() reads.
#[derive(Clone, Copy)]
#[repr(u8)]
pub(crate) enum GlobalScopeString {
    WindowName = 0,
    WorkerName = 1,
}

unsafe extern "C" {
    fn web_html_global_scope_object(
        exception: *mut HookException,
        global_scope: *mut c_void,
        wrapper_world: *mut c_void,
        which: GlobalScopeObject,
        result: *mut ObjectToWrap,
    ) -> bool;
    fn web_html_global_scope_string(global_scope: *mut c_void, which: GlobalScopeString) -> usize;
}

/// The global scope that a binding runs on, as LibWeb's exports for the bindings take it: the start of its cell.
#[inline(always)]
pub(crate) fn global_scope_cell(this: &DomEventTarget) -> *mut c_void {
    core::ptr::from_ref(this.cell()).cast_mut().cast()
}

/// An object of a global scope that web_html_global_scope_object() returns for the bindings to wrap: the cell of a
/// Bindings::GCAllocatedWrappable, or that of an object of an interface implemented in Rust, which is wrapped as an
/// object of the interface it names.
#[repr(C)]
struct ObjectToWrap {
    cell: *mut c_void,
    is_rust_interface_object: bool,
    interface_name: u16,
}

/// The object of the global scope, wrapped in the realm of the call context.
pub(crate) fn global_scope_object(
    this: &DomEventTarget,
    cx: &BrandedCallContext<'_>,
    which: GlobalScopeObject,
) -> WebIdlResult<Value> {
    let global_scope = global_scope_cell(this);
    let mut exception = HookException::new();
    let mut object = ObjectToWrap {
        cell: core::ptr::null_mut(),
        is_rust_interface_object: false,
        interface_name: 0,
    };
    let wrapper_world = wrapper_world_of(cx.vm(), cx.realm()).as_ptr();
    // SAFETY: The slot holds no exception, and the global scope and the world are live.
    let completed = unsafe {
        web_html_global_scope_object(&raw mut exception, global_scope, wrapper_world, which, &raw mut object)
    };
    if !completed {
        return Err(hook_exception(cx.vm(), &mut exception));
    }
    let Some(cell) = NonNull::new(object.cell) else {
        // NB: The event of a Window that is not handling one is undefined, and any other object that is missing null.
        return Ok(if matches!(which, GlobalScopeObject::Event) {
            Value::UNDEFINED
        } else {
            Value::NULL
        });
    };
    if !object.is_rust_interface_object {
        // SAFETY: LibWeb returns the cell of a live Bindings::GCAllocatedWrappable.
        return Ok(Value::from_object(unsafe { wrap_wrappable(cx, cell) }));
    }
    // SAFETY: The realm is live, and LibWeb returns the live cell of an object of the interface.
    let wrapper =
        unsafe { wrap_rust_interface_object(cx.realm().as_ptr().cast(), object.interface_name, cell.as_ptr()) };
    let wrapper = NonNull::new(wrapper.cast::<Object>()).expect("the bindings return the wrapper of the object");
    // SAFETY: The bindings return a live wrapper.
    Ok(Value::from_object(unsafe { Gc::from_non_null(wrapper) }))
}

/// The string of the global scope.
pub(crate) fn global_scope_string(
    this: &DomEventTarget,
    _: &BrandedCallContext<'_>,
    which: GlobalScopeString,
) -> Utf16String {
    // SAFETY: The global scope is live, and LibWeb returns an owned string.
    unsafe { Utf16String::from_raw_owned(web_html_global_scope_string(global_scope_cell(this), which)) }
}

/// The relevant settings object of the Window or the WorkerGlobalScope, that of the realm of its wrapper in the main
/// world.
pub(crate) fn relevant_settings_object_of(this: &DomEventTarget) -> CppEnvironmentSettingsObject {
    // SAFETY: The global scope is live, and is a Bindings::Wrappable.
    let wrapper = unsafe { main_world_wrapper(NonNull::from(this.cell()).cast()) }
        .expect("a global scope has a wrapper in its relevant realm");
    relevant_settings_object(wrapper)
}

/// https://html.spec.whatwg.org/multipage/webappapis.html#dom-origin
pub(crate) fn origin(this: &DomEventTarget, _: &BrandedCallContext<'_>) -> WebIdlResult<UsvString> {
    // The origin getter steps are to return this's relevant settings object's origin, serialized.
    // NB: The serialization of an origin is ASCII.
    let origin = relevant_settings_object_of(this).origin().serialize();
    Ok(UsvString::from_ascii_string(Utf16String::from_ascii(origin.as_bytes())))
}

/// https://html.spec.whatwg.org/multipage/webappapis.html#dom-issecurecontext
pub(crate) fn is_secure_context(this: &DomEventTarget, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
    // The isSecureContext getter steps are to return true if this's relevant settings object is a secure context, or
    // false otherwise.
    Ok(relevant_settings_object_of(this).is_secure_context())
}

/// https://html.spec.whatwg.org/multipage/webappapis.html#dom-crossoriginisolated
pub(crate) fn cross_origin_isolated(this: &DomEventTarget, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
    // The crossOriginIsolated getter steps are to return this's relevant settings object's cross-origin isolated
    // capability.
    Ok(relevant_settings_object_of(this).cross_origin_isolated_capability())
}

/// https://html.spec.whatwg.org/multipage/webappapis.html#dom-reporterror
pub(crate) fn report_error<'w>(
    _this: &DomEventTarget,
    cx: &mut BrandedCallContext<'w>,
    e: world::Value<'w>,
) -> WebIdlResult<()> {
    // NB: This is the global object of the realm of the call, in the wrapper world of the script that calls the method.
    //     The error event that reporting fires is for that world alone, and the realm of a world other than the main
    //     one has the settings object of the principal realm, whose global object is of the main world.
    let global = cx.realm().global_object();
    // The reportError(e) method steps are to report an exception e for this.
    report_an_exception(cx.vm(), global, e.raw(), None, OmitError::No, None);
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/webappapis.html#dom-btoa
pub(crate) fn btoa(
    _this: &DomEventTarget,
    _cx: &BrandedCallContext<'_>,
    data: Utf16String,
) -> WebIdlResult<Utf16String> {
    // The btoa(data) method must throw an "InvalidCharacterError" DOMException if data contains any character whose code point is greater than U+00FF.
    // NB: A code point above U+00FF is either a code unit above 0xFF or a surrogate pair, whose code units are too.
    let byte_string: Cow<'_, [u8]> = match data.as_units() {
        Utf16StringUnits::Ascii(bytes) | Utf16StringUnits::Latin1(bytes) => Cow::Borrowed(bytes),
        Utf16StringUnits::Utf16(units) => {
            if units.iter().any(|&unit| unit > 0xff) {
                return Err(Exception::Dom(
                    "InvalidCharacterError",
                    Utf16String::from_ascii(b"Data contains characters outside the range U+0000 and U+00FF"),
                ));
            }
            Cow::Owned(units.iter().map(|&unit| unit as u8).collect())
        }
    };

    // Otherwise, the user agent must convert data to a byte sequence whose nth byte is the eight-bit representation of the nth code point of data,
    // and then must apply forgiving-base64 encode to that byte sequence and return the result.
    Ok(encode_base64(&byte_string, Base64Alphabet::Base64, false))
}

/// https://html.spec.whatwg.org/multipage/webappapis.html#dom-atob
pub(crate) fn atob(
    _this: &DomEventTarget,
    _cx: &BrandedCallContext<'_>,
    data: Utf16String,
) -> WebIdlResult<ByteString> {
    // 1. Let decodedData be the result of running forgiving-base64 decode on data.
    let decoded_data = decode_base64(data.as_units(), Base64Alphabet::Base64, LastChunkHandling::Loose, None);

    // 2. If decodedData is failure, then throw an "InvalidCharacterError" DOMException.
    if decoded_data.error.is_some() {
        return Err(Exception::Dom(
            "InvalidCharacterError",
            Utf16String::from_ascii(b"Input string is not valid base64 data"),
        ));
    }

    // 3. Return decodedData.
    Ok(ByteString::from_bytes(decoded_data.bytes))
}

/// The global object of the global scope, a Window or a WorkerGlobalScope: its wrapper in the main world.
fn global_object_of(this: &DomEventTarget) -> Gc<Object> {
    // SAFETY: The global scope is a live Bindings::GCAllocatedWrappable.
    unsafe { main_world_wrapper(NonNull::from(this.cell()).cast()) }
        .expect("a global scope has its wrapper in the main world")
}

/// The timer initialization steps of setTimeout() and setInterval(),
/// https://html.spec.whatwg.org/multipage/timers-and-user-prompts.html#timer-initialisation-steps
fn set_timer(
    this: &DomEventTarget,
    cx: &BrandedCallContext<'_>,
    handler: TimerHandler,
    timeout: i32,
    arguments: &MarkedVec<'_, StoredValue>,
    repeat: bool,
) -> WebIdlResult<i32> {
    // NB: Only a Function handler is invoked with the arguments, so they are kept for no other handler, and not
    //     when there are none.
    let arguments = match &handler {
        TimerHandler::Function(_) if !arguments.is_empty() => {
            Some(TimerArguments::create(cx.vm(), &arguments.values()))
        }
        _ => None,
    };
    // NB: The string of a handler is a script of the realm of the call if that is of a wrapper world other than the
    //     main one, as the realm of such a world has the settings object of the principal realm, whose scripts are of
    //     the main world. The realm of the call is the realm of the this value: the realm that the global of the timer
    //     has in the world of the caller, also for the setTimeout() of another Window, as in the main world.
    let world_realm = match &handler {
        TimerHandler::DOMString(_) | TimerHandler::TrustedScript(_)
            if !wrapper_world_of(cx.vm(), cx.realm()).is_main_world() =>
        {
            Some(cx.realm())
        }
        _ => None,
    };
    let timers = timers_of(cx.vm(), global_object_of(this));
    run_timer_initialization_steps(cx.vm(), timers, handler, timeout, arguments, world_realm, repeat)
}

/// https://html.spec.whatwg.org/multipage/timers-and-user-prompts.html#dom-settimeout
pub(crate) fn set_timeout(
    this: &DomEventTarget,
    cx: &mut BrandedCallContext<'_>,
    handler: TimerHandler,
    timeout: i32,
    arguments: MarkedVec<'_, StoredValue>,
) -> WebIdlResult<i32> {
    set_timer(this, cx, handler, timeout, &arguments, false)
}

/// https://html.spec.whatwg.org/multipage/timers-and-user-prompts.html#dom-setinterval
pub(crate) fn set_interval(
    this: &DomEventTarget,
    cx: &mut BrandedCallContext<'_>,
    handler: TimerHandler,
    timeout: i32,
    arguments: MarkedVec<'_, StoredValue>,
) -> WebIdlResult<i32> {
    set_timer(this, cx, handler, timeout, &arguments, true)
}

/// https://html.spec.whatwg.org/multipage/timers-and-user-prompts.html#dom-cleartimeout
pub(crate) fn clear_timeout(this: &DomEventTarget, cx: &BrandedCallContext<'_>, id: i32) -> WebIdlResult<()> {
    if let Some(timers) = timers_of_global_if_any(cx.vm(), global_object_of(this)) {
        timers.clear_timeout(cx.vm(), id);
    }
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/timers-and-user-prompts.html#dom-clearinterval
pub(crate) fn clear_interval(this: &DomEventTarget, cx: &BrandedCallContext<'_>, id: i32) -> WebIdlResult<()> {
    clear_timeout(this, cx, id)
}

/// https://html.spec.whatwg.org/multipage/timers-and-user-prompts.html#dom-queuemicrotask
pub(crate) fn queue_microtask(
    this: &DomEventTarget,
    cx: &BrandedCallContext<'_>,
    callback: CallbackFunction,
) -> WebIdlResult<()> {
    // NB: The realm of the global object, which is that of its wrapper in the main world.
    // SAFETY: The global scope is a live Bindings::GCAllocatedWrappable.
    let wrapper = unsafe { dom_bindings::wrappable_main_world_wrapper(NonNull::from(this.cell()).cast()) };
    // SAFETY: The weak reference holds a live wrapper.
    let global_realm = wrapper.map_or(cx.realm(), |wrapper| unsafe {
        Gc::<Object>::from_non_null(wrapper.cast()).shape().realm()
    });
    microtask_queue::queue_microtask(cx.vm(), global_realm, callback);
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/structured-data.html#dom-structuredclone
pub(crate) fn structured_clone_member<'w>(
    _: &DomEventTarget,
    cx: &mut BrandedCallContext<'w>,
    value: world::Value<'w>,
    options: StructuredSerializeOptions<'_>,
) -> WebIdlResult<world::Value<'w>> {
    // NB: The clone is created in the realm of the call, which is of the world of the value.
    Ok(structured_clone(cx, value.raw(), &options.transfer.values())?.to_world_value(cx))
}

/// https://w3c.github.io/webcrypto/#dom-windoworworkerglobalscope-crypto
pub(crate) fn crypto(this: &DomEventTarget, cx: &BrandedCallContext<'_>) -> WebIdlResult<Value> {
    wrapped_global_scope_object(this, cx, |objects| &objects.crypto, |vm, _| Crypto::create(vm))
}

/// https://w3c.github.io/hr-time/#dom-windoworworkerglobalscope-performance
pub(crate) fn performance(this: &DomEventTarget, cx: &BrandedCallContext<'_>) -> WebIdlResult<Value> {
    let realm = global_object_of(this).shape().realm();
    let performance = PerformanceTimeline::of(cx.vm(), realm).performance(cx.vm());
    Ok(Value::from_object(wrap(cx, performance)))
}

/// https://w3c.github.io/IndexedDB/#dom-windoworworkerglobalscope-indexeddb
pub(crate) fn indexed_db(this: &DomEventTarget, cx: &BrandedCallContext<'_>) -> WebIdlResult<Value> {
    wrapped_global_scope_object(this, cx, |objects| &objects.indexed_db, IDBFactory::create)
}

/// https://w3c.github.io/ServiceWorker/#global-caches
pub(crate) fn caches(this: &DomEventTarget, cx: &BrandedCallContext<'_>) -> WebIdlResult<Value> {
    wrapped_global_scope_object(this, cx, |objects| &objects.caches, |vm, _| CacheStorage::create(vm))
}

/// https://w3c.github.io/trusted-types/dist/spec/#dom-windoworworkerglobalscope-trustedtypes
pub(crate) fn trusted_types_member(this: &DomEventTarget, cx: &BrandedCallContext<'_>) -> WebIdlResult<Value> {
    wrapped_global_scope_object(
        this,
        cx,
        |objects| &objects.trusted_types,
        TrustedTypePolicyFactory::create,
    )
}

/// https://fetch.spec.whatwg.org/#dom-global-fetch
pub(crate) fn fetch<'w>(
    _: &DomEventTarget,
    cx: &mut BrandedCallContext<'w>,
    input: RequestInfo,
    init: RequestInit,
) -> WebIdlResult<world::Promise<'w>> {
    // NB: The promise is created in the realm of the call.
    Ok(StoredPromise::from(fetch_steps(cx.vm(), cx.realm(), &input, init)).load(cx))
}

/// https://html.spec.whatwg.org/multipage/imagebitmap-and-animations.html#dom-animationframeprovider-requestanimationframe
pub(crate) fn request_animation_frame(
    this: &DomEventTarget,
    cx: &BrandedCallContext<'_>,
    callback: CallbackFunction,
) -> WebIdlResult<u32> {
    let is_window = dom_bindings::event_target_is_window(cx, this.cell());
    // SAFETY: The global scope is live, and is a Window if it says so, or else a DedicatedWorkerGlobalScope, the other
    //         global scope that the AnimationFrameProvider mixin is included in.
    unsafe {
        animation_frame_callbacks::request_animation_frame(
            cx.vm(),
            NonNull::from(this.cell()).cast(),
            is_window,
            callback,
        )
    }
}

/// https://html.spec.whatwg.org/multipage/imagebitmap-and-animations.html#animationframeprovider-cancelanimationframe
pub(crate) fn cancel_animation_frame(
    this: &DomEventTarget,
    cx: &BrandedCallContext<'_>,
    handle: u32,
) -> WebIdlResult<()> {
    let is_window = dom_bindings::event_target_is_window(cx, this.cell());
    // SAFETY: The global scope is live, and is a Window if it says so, or else a DedicatedWorkerGlobalScope, the other
    //         global scope that the AnimationFrameProvider mixin is included in.
    unsafe {
        animation_frame_callbacks::cancel_animation_frame(cx.vm(), NonNull::from(this.cell()).cast(), is_window, handle)
    }
}
