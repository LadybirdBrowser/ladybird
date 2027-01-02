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
use std::collections::HashMap;

use ak::Utf16String;
use ak::base64;
use libjs_rust::api::{
    EmbedderCell, EmbedderClass, EmbedderValue, Gc, GcRefCell, MarkedVec, Object, Realm, RecordedCell, Trace, Value, Vm,
};
use libsnapshot_rust::SnapshotInParts;
use liburl_rust::origin::Origin;
use libweb_rust::dom::bindings as dom_bindings;

use crate::bindings::callback::CallbackFunction;
use crate::bindings::conversions::{ByteString, UsvString};
use crate::bindings::dom_event_target::DomEventTarget;
use crate::bindings::environment_settings_object::{CppEnvironmentSettingsObject, relevant_settings_object};
use crate::bindings::event_target::CppEventTarget;
use crate::bindings::interface::{Interface, Ref, wrap};
use crate::bindings::promise::{OnceSteps, WaitingSteps};
use crate::bindings::realm_data::{realm_data, wrapper_world_of};
use crate::bindings::world::{self, BrandedCallContext, StoredPromise, StoredValue, ToWorldValue};
use crate::bindings::wrapper::main_world_wrapper;
use crate::bindings::{Exception, WebIdlResult};
use crate::cookie_store::cookie_store::CookieStore;
use crate::crypto::crypto::Crypto;
use crate::css::font_computer::FontComputerRef;
use crate::css::screen::Screen;
use crate::fetch::request::{RequestInfo, RequestInit, fetch_steps};
use crate::html::animation_frame_callbacks;
use crate::html::bar_prop::BarProp;
use crate::html::environments::entry_settings_object;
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
use crate::snapshot::window::SavedWindow;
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
#[derive(Default, Trace, SnapshotInParts)]
pub(crate) struct GlobalScopeObjects {
    /// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location
    #[snapshot(made_again = "as one of the objects of the window")]
    pub(crate) location: RecordedCell<Option<Ref<Location>>>,
    /// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-window-locationbar
    #[snapshot(made_again = "as one of the objects of the window")]
    pub(crate) locationbar: RecordedCell<Option<Ref<BarProp>>>,
    /// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-window-menubar
    #[snapshot(made_again = "as one of the objects of the window")]
    pub(crate) menubar: RecordedCell<Option<Ref<BarProp>>>,
    /// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-window-personalbar
    #[snapshot(made_again = "as one of the objects of the window")]
    pub(crate) personalbar: RecordedCell<Option<Ref<BarProp>>>,
    /// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-window-scrollbars
    #[snapshot(made_again = "as one of the objects of the window")]
    pub(crate) scrollbars: RecordedCell<Option<Ref<BarProp>>>,
    /// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-window-statusbar
    #[snapshot(made_again = "as one of the objects of the window")]
    pub(crate) statusbar: RecordedCell<Option<Ref<BarProp>>>,
    /// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-window-toolbar
    #[snapshot(made_again = "as one of the objects of the window")]
    pub(crate) toolbar: RecordedCell<Option<Ref<BarProp>>>,
    /// https://html.spec.whatwg.org/multipage/obsolete.html#dom-external
    #[snapshot(made_again = "as one of the objects of the window")]
    pub(crate) external: RecordedCell<Option<Ref<External>>>,
    /// https://wicg.github.io/speech-api/#dom-window-speechsynthesis
    #[snapshot(in_parts)]
    pub(crate) speech_synthesis: RecordedCell<Option<Ref<SpeechSynthesis>>>,
    /// https://drafts.csswg.org/cssom-view/#dom-window-screen
    #[snapshot(made_again = "as one of the objects of the window")]
    pub(crate) screen: RecordedCell<Option<Ref<Screen>>>,
    #[snapshot(made_again = "as one of the objects of the window")]
    crypto: RecordedCell<Option<Ref<Crypto>>>,
    #[snapshot(made_again = "as one of the objects of the window")]
    caches: RecordedCell<Option<Ref<CacheStorage>>>,
    #[snapshot(made_again = "as one of the objects of the window")]
    indexed_db: RecordedCell<Option<Ref<IDBFactory>>>,
    #[snapshot(refused = "the trustedTypes object of the window")]
    trusted_types: RecordedCell<Option<Ref<TrustedTypePolicyFactory>>>,
    /// https://html.spec.whatwg.org/multipage/system-state.html#dom-navigator
    #[snapshot(in_parts)]
    pub(crate) navigator: RecordedCell<Option<Ref<Navigator>>>,
    /// https://html.spec.whatwg.org/multipage/workers.html#dom-workerglobalscope-location
    // NOTE: While the WorkerLocation object is created after the WorkerGlobalScope object, this is not problematic as it
    //       cannot be observed from script.
    #[snapshot(refused = "a worker")]
    pub(crate) worker_location: RecordedCell<Option<Ref<WorkerLocation>>>,
    /// https://html.spec.whatwg.org/multipage/workers.html#dom-worker-navigator
    #[snapshot(refused = "a worker")]
    pub(crate) worker_navigator: RecordedCell<Option<Ref<WorkerNavigator>>>,
    // https://storage.spec.whatwg.org/#api
    // Each environment settings object has an associated StorageManager object.
    #[snapshot(made_again = "as one of the objects of the window")]
    pub(crate) storage_manager: RecordedCell<Option<Ref<StorageManager>>>,
    // https://w3c.github.io/web-locks/#navigator-mixins
    // Each environment settings object has a LockManager object.
    #[snapshot(made_again = "as one of the objects of the window")]
    pub(crate) lock_manager: RecordedCell<Option<Ref<LockManager>>>,
    /// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-window-status
    #[gc(untraced)]
    #[snapshot(in_part = SavedWindow::status)]
    pub(crate) status: RefCell<Utf16String>,
    /// https://html.spec.whatwg.org/multipage/webappapis.html#in-error-reporting-mode
    #[snapshot(waits_for = "an error that is reported")]
    pub(crate) in_error_reporting_mode: Cell<bool>,
    // https://html.spec.whatwg.org/multipage/web-messaging.html#broadcasting-to-other-browsing-contexts
    // The open BroadcastChannel objects with a message or messageerror listener, which this global keeps alive. They're
    // held here rather than rooted — so a channel that's never closed can't keep its global alive.
    #[snapshot(refused = "a BroadcastChannel")]
    pub(crate) strongly_referenced_broadcast_channels: GcRefCell<Vec<CppEventTarget>>,
    /// https://w3c.github.io/permissions/#garbage-collection
    #[snapshot(refused = "a PermissionStatus")]
    pub(crate) strongly_referenced_permission_statuses: GcRefCell<Vec<Ref<PermissionStatus>>>,
    /// The objects that this global keeps alive while they have pending activity, by address.
    #[snapshot(refused = "an object that waits for something")]
    pub(crate) objects_with_pending_activity: GcRefCell<HashMap<usize, CppEventTarget>>,
    /// The associated CookieStore of a Window or a ServiceWorkerGlobalScope, https://cookiestore.spec.whatwg.org/#globals
    #[snapshot(made_again = "as one of the objects of the window")]
    pub(crate) cookie_store: RecordedCell<Option<Ref<CookieStore>>>,
    /// https://w3c.github.io/ServiceWorker/#service-worker-global-scope-clients
    #[snapshot(refused = "a worker")]
    pub(crate) service_worker_clients: RecordedCell<Option<Ref<Clients>>>,
    /// The font computer of a WorkerGlobalScope, once something asks for its fonts. That of a Window is its document's.
    #[snapshot(refused = "a worker")]
    pub(crate) worker_font_computer: RecordedCell<Option<FontComputerRef>>,
    /// The state of an AudioWorkletGlobalScope, which the AudioWorklet that created it makes with it.
    #[snapshot(refused = "a worklet")]
    pub(crate) audio_worklet_global_scope: RecordedCell<Option<Gc<EmbedderCell<AudioWorkletGlobalScope>>>>,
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

pub(super) fn clear_objects_with_pending_activity(vm: &Vm, realm: Gc<Realm>) {
    if let Some(objects) = global_scope_objects_if_any(vm, realm) {
        objects.objects_with_pending_activity.borrow_mut(vm).clear();
    }
}

/// The object in the slot of the objects of the global scope whose relevant realm the realm is, which `create` creates
/// on first use.
pub(crate) fn global_scope_object_in<T: Interface>(
    vm: &Vm,
    realm: Gc<Realm>,
    slot: fn(&GlobalScopeObjects) -> &RecordedCell<Option<Ref<T>>>,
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
    slot: fn(&GlobalScopeObjects) -> &RecordedCell<Option<Ref<T>>>,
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
    pub(crate) fn run_steps_after_a_timeout(&self, vm: &Vm, milliseconds: u64, steps: impl WaitingSteps) -> i32 {
        let steps = OnceSteps::new(vm, steps);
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

/// The start of the cell of the global scope that a binding runs on.
#[inline(always)]
pub(crate) fn global_scope_cell(this: &DomEventTarget) -> *mut c_void {
    core::ptr::from_ref(this.cell()).cast_mut().cast()
}

/// The relevant settings object of the Window or the WorkerGlobalScope, that of the realm of its wrapper in the main
/// world.
pub(crate) fn relevant_settings_object_of(this: &DomEventTarget) -> CppEnvironmentSettingsObject {
    // SAFETY: The global scope is live, and is a Bindings::Wrappable.
    let wrapper = unsafe { main_world_wrapper(NonNull::from(this.cell()).cast()) }
        .expect("a global scope has a wrapper in its relevant realm");
    relevant_settings_object(wrapper)
}

// https://html.spec.whatwg.org/multipage/webappapis.html#windoworworkerglobalscope-mixin:extract-an-origin
pub(crate) fn extract_an_origin(this: &DomEventTarget, vm: &Vm) -> Option<Origin> {
    let relevant_origin = relevant_settings_object_of(this).origin();

    // 1. If this's relevant settings object's origin is not same origin-domain with the entry settings object's origin, then return null.
    if !relevant_origin.is_same_origin_domain(&entry_settings_object(vm).origin()) {
        return None;
    }

    // 2. Return this's relevant settings object's origin.
    Some(relevant_origin)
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
    let invalid_character = || {
        Exception::dom(
            "InvalidCharacterError",
            "Data contains characters outside the range U+0000 and U+00FF",
        )
    };

    // Otherwise, the user agent must convert data to a byte sequence whose nth byte is the eight-bit representation of the nth code point of data,
    // and then must apply forgiving-base64 encode to that byte sequence and return the result.
    if base64::encoded_length(data.length_in_code_units(), false)
        .is_none_or(|length| length > libjs_rust::api::max_js_string_length())
    {
        // NB: Normally the encoder checks the code units as it goes. Preserve the error order even
        //     if the result would be too long to allocate.
        if !ak::Utf16View::from(data.as_units()).fits_in_latin1() {
            return Err(invalid_character());
        }
        return Err(Exception::range_error("Invalid string length"));
    }
    base64::encode_latin1(&data).ok_or_else(invalid_character)
}

/// https://html.spec.whatwg.org/multipage/webappapis.html#dom-atob
pub(crate) fn atob(
    _this: &DomEventTarget,
    _cx: &BrandedCallContext<'_>,
    data: Utf16String,
) -> WebIdlResult<ByteString> {
    // 1. Let decodedData be the result of running forgiving-base64 decode on data.
    let decoded_data = base64::decode_to_latin1(&data);

    // 2. If decodedData is failure, then throw an "InvalidCharacterError" DOMException.
    let Some(decoded_data) = decoded_data else {
        return Err(Exception::dom(
            "InvalidCharacterError",
            "Input string is not valid base64 data",
        ));
    };

    // 3. Return decodedData.
    Ok(ByteString::from_latin1_string(decoded_data))
}

/// The global object of the global scope, a Window or a WorkerGlobalScope: its wrapper in the main world.
fn global_object_of(this: &DomEventTarget) -> Gc<Object> {
    // SAFETY: The global scope is a live Bindings::Wrappable.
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
    // SAFETY: The global scope is a live Bindings::Wrappable.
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
