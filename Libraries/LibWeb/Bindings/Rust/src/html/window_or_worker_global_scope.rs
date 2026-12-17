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

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::{Utf16String, Utf16StringUnits};
use libjs_rust::api::{EmbedderCell, EmbedderClass, EmbedderValue, Gc, MarkedVec, Object, Trace, Value, Vm};
use libweb_rust::dom::bindings::{self as dom_bindings, HookException};

use crate::bindings::callback::CallbackFunction;
use crate::bindings::conversions::{ByteString, UsvString};
use crate::bindings::cpp_cell::{LentCppCell, cpp_class};
use crate::bindings::dom_event_target::DomEventTarget;
use crate::bindings::dom_node::{hook_exception, wrap_wrappable};
use crate::bindings::environment_settings_object::{
    CppEnvironmentSettingsObject, relevant_settings_object, settings_object_of_realm,
};
use crate::bindings::interface::{Ref, cell_from_abi, cell_into_abi};
use crate::bindings::promise::{pending_steps, run_pending_steps};
use crate::bindings::realm_data::wrapper_world_of;
use crate::bindings::world::{self, BrandedCallContext, StoredPromise, StoredValue, ToWorldValue};
use crate::bindings::wrapper::wrap_rust_interface_object;
use crate::bindings::{Exception, WebIdlResult};
use crate::fetch::request::{RequestInfo, RequestInit, fetch_steps};
use crate::html::exception_reporting::{OmitError, report_an_exception};
use crate::html::message_port::StructuredSerializeOptions;
use crate::html::microtask_queue;
use crate::html::structured_serialize::transfer_record::TransferRecord;
use crate::html::structured_serialize::{
    TransferListEntry, structured_deserialize_with_transfer, structured_serialize_with_transfer,
};
use crate::trusted_types::trusted_script::TrustedScript;
use crate::trusted_types::trusted_type_policy_factory::TrustedTypePolicyFactory;

unsafe extern "C" {
    fn web_html_window_or_worker_global_scope_run_steps_after_a_timeout(
        global_settings_object: *mut c_void,
        milliseconds: u64,
        cell: *mut c_void,
        steps: unsafe extern "C" fn(*mut c_void),
    ) -> i32;
    fn web_html_window_or_worker_global_scope_cancel_timeout_steps(global_settings_object: *mut c_void, timer_key: i32);
    fn web_html_window_or_worker_global_scope_trusted_types(global_settings_object: *mut c_void) -> *mut c_void;
}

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
    let global_settings_object = relevant_settings_object(global_object);
    // SAFETY: The settings object is that of a live Window or WorkerGlobalScope, whose live factory LibWeb returns.
    unsafe {
        cell_from_abi(web_html_window_or_worker_global_scope_trusted_types(
            global_settings_object.as_ptr(),
        ))
    }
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
        let cell = pending_steps(vm, captures, steps);
        let global_settings_object = &self.0;
        // SAFETY: The settings object is that of a live Window or WorkerGlobalScope, and LibWeb keeps the steps alive
        // until the timeout completes.
        unsafe {
            web_html_window_or_worker_global_scope_run_steps_after_a_timeout(
                global_settings_object.as_ptr(),
                milliseconds,
                cell,
                run_pending_steps,
            )
        }
    }

    /// Stops the timer of run_steps_after_a_timeout() with the key, so that its steps do not run.
    pub(crate) fn cancel_timeout_steps(&self, timer_key: i32) {
        // SAFETY: The settings object is that of a live Window or WorkerGlobalScope.
        unsafe { web_html_window_or_worker_global_scope_cancel_timeout_steps(self.0.as_ptr(), timer_key) };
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
    Locationbar = 2,
    Menubar = 3,
    Personalbar = 4,
    Scrollbars = 5,
    Statusbar = 6,
    Toolbar = 7,
    FrameElement = 8,
    Navigator = 9,
    CookieStore = 10,
    Screen = 11,
    VisualViewport = 12,
    Event = 13,
    External = 14,
    SpeechSynthesis = 15,
    LocalStorage = 16,
    SessionStorage = 17,
    Crypto = 18,
    Performance = 19,
    IndexedDB = 20,
    Caches = 21,
    TrustedTypes = 22,
    WorkerLocation = 23,
    WorkerNavigator = 24,
    ServiceWorkerCookieStore = 25,
    Document = 26,
    ServiceWorkerRegistration = 27,
    ServiceWorker = 28,
    ServiceWorkerClients = 29,
}

/// The strings of a Window or a worker global scope that web_html_global_scope_string() reads.
#[derive(Clone, Copy)]
#[repr(u8)]
pub(crate) enum GlobalScopeString {
    WindowName = 0,
    WindowStatus = 1,
    Origin = 2,
    WorkerName = 3,
}

/// The booleans of a Window or a worker global scope that web_html_global_scope_boolean() reads.
#[derive(Clone, Copy)]
#[repr(u8)]
pub(crate) enum GlobalScopeBoolean {
    OriginAgentCluster = 0,
    IsSecureContext = 1,
    CrossOriginIsolated = 2,
}

/// The kinds of a TimerHandler that web_html_global_scope_set_timer() takes.
#[derive(Clone, Copy)]
#[repr(u8)]
enum TimerHandlerKind {
    String = 0,
    Function = 1,
    TrustedScript = 2,
}

unsafe extern "C" {
    fn web_html_global_scope_object(
        exception: *mut HookException,
        global_scope: *mut c_void,
        is_window: bool,
        wrapper_world: *mut c_void,
        which: GlobalScopeObject,
        result: *mut ObjectToWrap,
    ) -> bool;
    fn web_html_global_scope_string(global_scope: *mut c_void, is_window: bool, which: GlobalScopeString) -> usize;
    fn web_html_global_scope_boolean(global_scope: *mut c_void, is_window: bool, which: GlobalScopeBoolean) -> bool;
    fn web_html_global_scope_request_animation_frame(
        exception: *mut HookException,
        global_scope: *mut c_void,
        is_window: bool,
        callback: *mut c_void,
        handle: *mut u32,
    ) -> bool;
    fn web_html_global_scope_cancel_animation_frame(
        exception: *mut HookException,
        global_scope: *mut c_void,
        is_window: bool,
        handle: u32,
    ) -> bool;
    fn web_html_global_scope_relevant_settings_object(global_scope: *mut c_void, is_window: bool) -> *mut c_void;
    fn web_html_global_scope_btoa(
        exception: *mut HookException,
        global_scope: *mut c_void,
        is_window: bool,
        data: usize,
        result: *mut usize,
    ) -> bool;
    fn web_html_global_scope_atob(
        exception: *mut HookException,
        global_scope: *mut c_void,
        is_window: bool,
        data: usize,
        result: *mut usize,
    ) -> bool;
    fn web_html_global_scope_set_timer(
        exception: *mut HookException,
        global_scope: *mut c_void,
        is_window: bool,
        kind: TimerHandlerKind,
        string: usize,
        handler: *mut c_void,
        timeout: i32,
        arguments: *mut c_void,
        repeat: bool,
        world_realm: *mut c_void,
        id: *mut i32,
    ) -> bool;
    fn web_html_global_scope_clear_timer(global_scope: *mut c_void, is_window: bool, id: i32, repeat: bool);
}

/// The global scope that a binding runs on, as LibWeb's exports for the bindings take it: the start of its cell.
#[inline(always)]
pub(crate) fn global_scope_cell(this: &DomEventTarget) -> *mut c_void {
    core::ptr::from_ref(this.cell()).cast_mut().cast()
}

/// The start of the cell of the global scope, a Window or a WorkerGlobalScope, and whether it is a Window.
#[inline(always)]
fn window_or_worker(this: &DomEventTarget, cx: &BrandedCallContext<'_>) -> (*mut c_void, bool) {
    (
        global_scope_cell(this),
        dom_bindings::event_target_is_window(cx, this.cell()),
    )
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
    let (global_scope, is_window) = window_or_worker(this, cx);
    let mut exception = HookException::new();
    let mut object = ObjectToWrap {
        cell: core::ptr::null_mut(),
        is_rust_interface_object: false,
        interface_name: 0,
    };
    let wrapper_world = wrapper_world_of(cx.vm(), cx.realm()).as_ptr();
    // SAFETY: The slot holds no exception, and the global scope and the world are live.
    let completed = unsafe {
        web_html_global_scope_object(
            &raw mut exception,
            global_scope,
            is_window,
            wrapper_world,
            which,
            &raw mut object,
        )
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
    cx: &BrandedCallContext<'_>,
    which: GlobalScopeString,
) -> Utf16String {
    let (global_scope, is_window) = window_or_worker(this, cx);
    // SAFETY: The global scope is live, and LibWeb returns an owned string.
    unsafe { Utf16String::from_raw_owned(web_html_global_scope_string(global_scope, is_window, which)) }
}

/// The boolean of the global scope.
pub(crate) fn global_scope_boolean(
    this: &DomEventTarget,
    cx: &BrandedCallContext<'_>,
    which: GlobalScopeBoolean,
) -> bool {
    let (global_scope, is_window) = window_or_worker(this, cx);
    // SAFETY: The global scope is live.
    unsafe { web_html_global_scope_boolean(global_scope, is_window, which) }
}

/// An owned string that LibWeb wrote, once the call that wrote it completed normally.
fn string_result(vm: &Vm, completed: bool, exception: &mut HookException, string: usize) -> WebIdlResult<Utf16String> {
    if !completed {
        return Err(hook_exception(vm, exception));
    }
    // SAFETY: LibWeb wrote an owned string where the call completed normally.
    Ok(unsafe { Utf16String::from_raw_owned(string) })
}

/// https://html.spec.whatwg.org/multipage/webappapis.html#dom-origin
pub(crate) fn origin(this: &DomEventTarget, cx: &BrandedCallContext<'_>) -> WebIdlResult<UsvString> {
    // NB: The serialization of an origin is ASCII.
    Ok(UsvString::from_ascii_string(global_scope_string(
        this,
        cx,
        GlobalScopeString::Origin,
    )))
}

/// https://html.spec.whatwg.org/multipage/webappapis.html#dom-issecurecontext
pub(crate) fn is_secure_context(this: &DomEventTarget, cx: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
    Ok(global_scope_boolean(this, cx, GlobalScopeBoolean::IsSecureContext))
}

/// https://html.spec.whatwg.org/multipage/webappapis.html#dom-crossoriginisolated
pub(crate) fn cross_origin_isolated(this: &DomEventTarget, cx: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
    Ok(global_scope_boolean(this, cx, GlobalScopeBoolean::CrossOriginIsolated))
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
pub(crate) fn btoa(this: &DomEventTarget, cx: &BrandedCallContext<'_>, data: Utf16String) -> WebIdlResult<Utf16String> {
    let (global_scope, is_window) = window_or_worker(this, cx);
    let mut exception = HookException::new();
    let mut string = 0;
    // SAFETY: The slot holds no exception, the global scope is live, and the data is lent for the call.
    let completed = unsafe {
        web_html_global_scope_btoa(
            &raw mut exception,
            global_scope,
            is_window,
            data.raw_identity(),
            &raw mut string,
        )
    };
    string_result(cx.vm(), completed, &mut exception, string)
}

/// https://html.spec.whatwg.org/multipage/webappapis.html#dom-atob
pub(crate) fn atob(this: &DomEventTarget, cx: &BrandedCallContext<'_>, data: Utf16String) -> WebIdlResult<ByteString> {
    let (global_scope, is_window) = window_or_worker(this, cx);
    let mut exception = HookException::new();
    let mut string = 0;
    // SAFETY: The slot holds no exception, the global scope is live, and the data is lent for the call.
    let completed = unsafe {
        web_html_global_scope_atob(
            &raw mut exception,
            global_scope,
            is_window,
            data.raw_identity(),
            &raw mut string,
        )
    };
    let decoded = string_result(cx.vm(), completed, &mut exception, string)?;
    // NB: LibWeb returns the decoded bytes as the code units of the string.
    let bytes = match decoded.as_units() {
        Utf16StringUnits::Ascii(bytes) | Utf16StringUnits::Latin1(bytes) => bytes.to_vec(),
        Utf16StringUnits::Utf16(units) => units.iter().map(|&unit| unit as u8).collect(),
    };
    Ok(ByteString::from_bytes(bytes))
}

/// The arguments of a timer whose handler is a Function, which the timer initialization steps keep in the task that
/// invokes the handler, and pass again when they run for a repeating timer.
#[derive(Trace)]
struct TimerArguments {
    values: Box<[StoredValue]>,
}

static TIMER_ARGUMENTS_CLASS: EmbedderClass<TimerArguments> = EmbedderClass::new("HTMLTimerArguments");

impl EmbedderValue for TimerArguments {
    const CLASS: &'static EmbedderClass<Self> = &TIMER_ARGUMENTS_CLASS;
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
    let (global_scope, is_window) = window_or_worker(this, cx);
    let (kind, string, handler_cell) = match &handler {
        TimerHandler::DOMString(string) => (TimerHandlerKind::String, string.raw_identity(), core::ptr::null_mut()),
        TimerHandler::Function(callback) => (TimerHandlerKind::Function, 0, callback.as_ptr()),
        TimerHandler::TrustedScript(script) => (TimerHandlerKind::TrustedScript, 0, cell_into_abi(*script)),
    };
    // NB: Only a Function handler is invoked with the arguments, so they are kept for no other handler, and not
    //     when there are none.
    let arguments = match &handler {
        TimerHandler::Function(_) if !arguments.is_empty() => TIMER_ARGUMENTS_CLASS
            .allocate(cx.vm(), |_| TimerArguments {
                values: arguments.values().iter().copied().collect(),
            })
            .as_ptr()
            .cast(),
        _ => core::ptr::null_mut(),
    };
    // NB: The string of a handler is a script of the realm of the call if that is of a wrapper world other than the
    //     main one, as the realm of such a world has the settings object of the principal realm, whose scripts are of
    //     the main world. The realm of the call is the realm of the this value: the realm that the global of the timer
    //     has in the world of the caller, also for the setTimeout() of another Window, as in the main world.
    let world_realm = match &handler {
        TimerHandler::DOMString(_) | TimerHandler::TrustedScript(_)
            if !wrapper_world_of(cx.vm(), cx.realm()).is_main_world() =>
        {
            cx.realm().as_ptr().cast()
        }
        _ => core::ptr::null_mut(),
    };
    let mut exception = HookException::new();
    let mut id = 0;
    // SAFETY: The slot holds no exception, the global scope, the handler, the arguments and the realm are live, and the
    //         string is lent for the call.
    let completed = unsafe {
        web_html_global_scope_set_timer(
            &raw mut exception,
            global_scope,
            is_window,
            kind,
            string,
            handler_cell,
            timeout,
            arguments,
            repeat,
            world_realm,
            &raw mut id,
        )
    };
    if !completed {
        return Err(hook_exception(cx.vm(), &mut exception));
    }
    Ok(id)
}

/// Step 5 of the task of the timer initialization steps: invokes the handler, a Function, given the arguments and
/// "report", and with callback this value set to thisArg, given the global scope, a Window or a WorkerGlobalScope, and
/// whether it is a Window, and the arguments that set_timer() kept, or null for none,
/// https://html.spec.whatwg.org/multipage/timers-and-user-prompts.html#timer-initialisation-steps
///
/// # Safety
///
/// `global_scope` must be the live cell of the global scope, and `arguments` null or live timer arguments.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_invoke_timer_handler(
    callback: &LentCppCell<cpp_class::CallbackType>,
    global_scope: NonNull<c_void>,
    is_window: bool,
    arguments: *mut c_void,
) {
    let vm = Vm::of_this_thread();
    let callback = CallbackFunction::from_lent(callback);

    // 2. Let thisArg be global if that is a WorkerGlobalScope object; otherwise let thisArg be the WindowProxy that
    //    corresponds to global.
    // NB: That is the this value of the global environment of the relevant realm of global.
    // SAFETY: Guaranteed by the caller, and LibWeb returns the live relevant settings object.
    let global = unsafe {
        CppEnvironmentSettingsObject::from_raw(web_html_global_scope_relevant_settings_object(
            global_scope.as_ptr(),
            is_window,
        ))
    }
    .global_object();
    // NB: A handler of another world than the main one, such as that of a browser extension, gets the WindowProxy that
    //     script of its world sees, which is the this value of the global environment of its realm for global.
    let global_realm = global.shape().realm();
    let callback_realm = callback.callback_realm();
    let realm = if settings_object_of_realm(vm, callback_realm).realm() == global_realm {
        callback_realm
    } else {
        global_realm
    };
    let this_value = realm.global_environment().global_this_value();

    let arguments = NonNull::new(arguments).map(|arguments| {
        // SAFETY: Guaranteed by the caller.
        unsafe { Gc::<EmbedderCell<TimerArguments>>::from_non_null(arguments.cast()) }
    });
    let values = arguments.as_ref().map_or(&[][..], |arguments| &arguments.values[..]);
    callback.invoke_and_report(vm, Value::from_object(this_value), values);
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
    let (global_scope, is_window) = window_or_worker(this, cx);
    // SAFETY: The global scope is live.
    unsafe { web_html_global_scope_clear_timer(global_scope, is_window, id, false) };
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/timers-and-user-prompts.html#dom-clearinterval
pub(crate) fn clear_interval(this: &DomEventTarget, cx: &BrandedCallContext<'_>, id: i32) -> WebIdlResult<()> {
    let (global_scope, is_window) = window_or_worker(this, cx);
    // SAFETY: The global scope is live.
    unsafe { web_html_global_scope_clear_timer(global_scope, is_window, id, true) };
    Ok(())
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
    global_scope_object(this, cx, GlobalScopeObject::Crypto)
}

/// https://w3c.github.io/hr-time/#dom-windoworworkerglobalscope-performance
pub(crate) fn performance(this: &DomEventTarget, cx: &BrandedCallContext<'_>) -> WebIdlResult<Value> {
    global_scope_object(this, cx, GlobalScopeObject::Performance)
}

/// https://w3c.github.io/IndexedDB/#dom-windoworworkerglobalscope-indexeddb
pub(crate) fn indexed_db(this: &DomEventTarget, cx: &BrandedCallContext<'_>) -> WebIdlResult<Value> {
    global_scope_object(this, cx, GlobalScopeObject::IndexedDB)
}

/// https://w3c.github.io/ServiceWorker/#global-caches
pub(crate) fn caches(this: &DomEventTarget, cx: &BrandedCallContext<'_>) -> WebIdlResult<Value> {
    global_scope_object(this, cx, GlobalScopeObject::Caches)
}

/// https://w3c.github.io/trusted-types/dist/spec/#dom-windoworworkerglobalscope-trustedtypes
pub(crate) fn trusted_types_member(this: &DomEventTarget, cx: &BrandedCallContext<'_>) -> WebIdlResult<Value> {
    global_scope_object(this, cx, GlobalScopeObject::TrustedTypes)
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
    let (global_scope, is_window) = window_or_worker(this, cx);
    let mut exception = HookException::new();
    let mut handle = 0;
    // SAFETY: The slot holds no exception, and the global scope and the callback are live.
    let completed = unsafe {
        web_html_global_scope_request_animation_frame(
            &raw mut exception,
            global_scope,
            is_window,
            callback.as_ptr(),
            &raw mut handle,
        )
    };
    if !completed {
        return Err(hook_exception(cx.vm(), &mut exception));
    }
    Ok(handle)
}

/// https://html.spec.whatwg.org/multipage/imagebitmap-and-animations.html#animationframeprovider-cancelanimationframe
pub(crate) fn cancel_animation_frame(
    this: &DomEventTarget,
    cx: &BrandedCallContext<'_>,
    handle: u32,
) -> WebIdlResult<()> {
    let (global_scope, is_window) = window_or_worker(this, cx);
    let mut exception = HookException::new();
    // SAFETY: The slot holds no exception, and the global scope is live.
    if !unsafe { web_html_global_scope_cancel_animation_frame(&raw mut exception, global_scope, is_window, handle) } {
        return Err(hook_exception(cx.vm(), &mut exception));
    }
    Ok(())
}

/// Invokes the frame request callback of requestAnimationFrame() of a Window or a DedicatedWorkerGlobalScope with the
/// timestamp, and reports what it throws to the console of the realm of the callback function.
#[unsafe(no_mangle)]
pub extern "C" fn web_html_invoke_frame_request_callback(callback: &LentCppCell<cpp_class::CallbackType>, now: f64) {
    let vm = Vm::of_this_thread();
    let callback = CallbackFunction::from_lent(callback);
    if let Err(Exception::Thrown(error)) = callback.invoke_detached(vm, (), (now,)) {
        crate::bindings::interface::report_an_exception(callback.callback_realm(), error.value());
    }
}
