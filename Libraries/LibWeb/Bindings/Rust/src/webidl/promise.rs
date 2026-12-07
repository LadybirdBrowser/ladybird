/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The Web IDL promise operations, https://webidl.spec.whatwg.org/#es-promise, for LibWeb's C++ code, whose
//! WebIDL::Promise is the PromiseCapability that the bindings' promises are.

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;
use libjs_rust::api::{
    Array, EmbedderCell, EmbedderClass, EmbedderValue, ErrorKind, ErrorType, Gc, MarkedVec, Object, PrimitiveString,
    PromiseState, Realm, Trace, Value, Vm,
};
use libweb_rust::dom::hooks::HookException;

use crate::bindings::callback::CallbackFunction;
use crate::bindings::cpp_cell::{CppCell, LentCppCell, cpp_class};
use crate::bindings::dom_node::{hook_exception_in_realm, wrap_wrappable};
use crate::bindings::environment_settings_object::{CppEnvironmentSettingsObject, settings_object_of_realm};
use crate::bindings::pending_exception::take_pending_exception;
use crate::bindings::promise::{
    ReactionSteps, WebIdlPromise, create_promise, create_rejected_promise, create_resolved_promise,
    get_promise_for_wait_for_all, mark_promise_as_handled, promise_from_abi, promise_object, promise_realm,
    react_to_promise, reject_promise, resolve_promise, upon_fulfillment, wait_for_all_with_cpp_steps,
};
use crate::bindings::{CallContext, WebIdlResult};

unsafe extern "C" {
    /// Performs the WebIDL::ReactionSteps given the value. Writes the result, or puts what the steps threw into the slot
    /// of the exception if this returns false.
    fn web_webidl_run_reaction_steps(
        steps: *mut c_void,
        value: u64,
        result: *mut u64,
        exception: &mut HookException,
    ) -> bool;

    /// The wrapper of an object of an interface implemented in Rust in the wrapper world of the realm, see the
    /// generated bindings.
    fn web_rust_bindings_wrap(realm: *mut c_void, interface_name: u16, cell: *mut c_void) -> *mut c_void;

    /// Performs the steps upon fulfillment of a promise, a GC::Function<void()>.
    fn web_webidl_run_fulfillment_steps(steps: *mut c_void);
}

/// The realm of the settings object that C++ lends.
fn realm_of_settings(settings: &LentCppCell<cpp_class::EnvironmentSettingsObject>) -> Gc<Realm> {
    CppEnvironmentSettingsObject::from_lent(settings).realm()
}

fn promise_into_abi(promise: WebIdlPromise) -> *mut c_void {
    promise.as_ptr().cast()
}

/// create_promise_for(), for C++, in the realm of the settings object: https://webidl.spec.whatwg.org/#a-new-promise
#[unsafe(no_mangle)]
pub extern "C" fn web_webidl_create_promise(
    settings: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
) -> *mut c_void {
    let vm = Vm::of_this_thread();
    let realm = realm_of_settings(settings);
    promise_into_abi(create_promise(vm, realm))
}

/// The settings object of the principal realm of the relevant realm of the promise's [[Promise]], which the caller
/// lends.
///
/// # Safety
///
/// The promise must be live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_webidl_promise_relevant_settings_object(promise: *mut c_void) -> *mut c_void {
    let vm = Vm::of_this_thread();
    // SAFETY: The caller passes a live promise.
    let promise = unsafe { promise_from_abi(promise) };
    settings_object_of_realm(vm, promise_realm(promise)).as_ptr()
}

/// create_resolved_promise(), for C++, with undefined: https://webidl.spec.whatwg.org/#a-promise-resolved-with
#[unsafe(no_mangle)]
pub extern "C" fn web_webidl_create_promise_resolved_with_undefined(
    settings: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
) -> *mut c_void {
    let vm = Vm::of_this_thread();
    let realm = realm_of_settings(settings);
    promise_into_abi(create_resolved_promise(vm, realm, Value::UNDEFINED))
}

/// create_rejected_promise(), for C++, with the wrapper of a DOMException, whose cell starts at `exception`, in the
/// wrapper world of the realm: https://webidl.spec.whatwg.org/#a-promise-rejected-with
#[unsafe(no_mangle)]
pub extern "C" fn web_webidl_create_promise_rejected_with_dom_exception(
    settings: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
    exception: NonNull<c_void>,
) -> *mut c_void {
    let vm = Vm::of_this_thread();
    let realm = realm_of_settings(settings);
    // SAFETY: C++ lends the start of the cell of a live DOMException.
    let wrapper = unsafe { wrap_wrappable(&CallContext::new(vm, realm), exception) };
    promise_into_abi(create_rejected_promise(vm, realm, Value::from_object(wrapper)))
}

/// resolve_promise(), for C++: https://webidl.spec.whatwg.org/#resolve
#[unsafe(no_mangle)]
pub extern "C" fn web_webidl_resolve_promise(promise: *mut c_void, value: u64) {
    let vm = Vm::of_this_thread();
    // SAFETY: C++ lends a live promise and a live value.
    let (promise, value) = unsafe { (promise_from_abi(promise), Value::from_raw(value)) };
    resolve_promise(vm, promise, value);
}

/// resolve_promise(), for C++, with undefined: https://webidl.spec.whatwg.org/#resolve
#[unsafe(no_mangle)]
pub extern "C" fn web_webidl_resolve_promise_with_undefined(promise: *mut c_void) {
    let vm = Vm::of_this_thread();
    // SAFETY: C++ lends a live promise.
    let promise = unsafe { promise_from_abi(promise) };
    resolve_promise(vm, promise, Value::UNDEFINED);
}

/// reject_promise(), for C++, with the pending exception, which it takes: https://webidl.spec.whatwg.org/#reject
#[unsafe(no_mangle)]
pub extern "C" fn web_webidl_reject_promise_with_pending_exception(promise: *mut c_void) {
    let vm = Vm::of_this_thread();
    // SAFETY: C++ lends a live promise.
    let promise = unsafe { promise_from_abi(promise) };
    reject_promise(vm, promise, take_pending_exception());
}

/// resolve_promise(), for C++, with a boolean: https://webidl.spec.whatwg.org/#resolve
#[unsafe(no_mangle)]
pub extern "C" fn web_webidl_resolve_promise_with_boolean(promise: *mut c_void, value: bool) {
    let vm = Vm::of_this_thread();
    // SAFETY: C++ lends a live promise.
    let promise = unsafe { promise_from_abi(promise) };
    resolve_promise(vm, promise, Value::from_bool(value));
}

/// resolve_promise(), for C++, with null: https://webidl.spec.whatwg.org/#resolve
#[unsafe(no_mangle)]
pub extern "C" fn web_webidl_resolve_promise_with_null(promise: *mut c_void) {
    let vm = Vm::of_this_thread();
    // SAFETY: C++ lends a live promise.
    let promise = unsafe { promise_from_abi(promise) };
    resolve_promise(vm, promise, Value::NULL);
}

/// reject_promise(), for C++, with a new InternalError of the current realm that says that the operation is not
/// implemented: https://webidl.spec.whatwg.org/#reject
#[unsafe(no_mangle)]
pub extern "C" fn web_webidl_reject_promise_with_not_implemented_error(promise: *mut c_void, operation: Utf16String) {
    let vm = Vm::of_this_thread();
    // SAFETY: C++ lends a live promise.
    let promise = unsafe { promise_from_abi(promise) };
    let throw = vm
        .throw_completion::<()>(ErrorKind::InternalError, ErrorType::NotImplemented, &[&operation])
        .expect_err("throwing a completion throws");
    reject_promise(vm, promise, throw.value());
}

/// resolve_promise() with a string, for C++, which gives up the string: https://webidl.spec.whatwg.org/#resolve
#[unsafe(no_mangle)]
pub extern "C" fn web_webidl_resolve_promise_with_string(promise: *mut c_void, value: Utf16String) {
    let vm = Vm::of_this_thread();
    // SAFETY: C++ lends a live promise.
    let promise = unsafe { promise_from_abi(promise) };
    resolve_promise(vm, promise, Value::from_string(PrimitiveString::create(vm, value)));
}

/// reject_promise() with a string, for C++, which gives up the string: https://webidl.spec.whatwg.org/#reject
#[unsafe(no_mangle)]
pub extern "C" fn web_webidl_reject_promise_with_string(promise: *mut c_void, reason: Utf16String) {
    let vm = Vm::of_this_thread();
    // SAFETY: C++ lends a live promise.
    let promise = unsafe { promise_from_abi(promise) };
    reject_promise(vm, promise, Value::from_string(PrimitiveString::create(vm, reason)));
}

/// resolve_promise(), for C++, with the [[Promise]] of another promise: https://webidl.spec.whatwg.org/#resolve
#[unsafe(no_mangle)]
pub extern "C" fn web_webidl_resolve_promise_with_promise(promise: *mut c_void, value: *mut c_void) {
    let vm = Vm::of_this_thread();
    // SAFETY: C++ lends two live promises.
    let (promise, value) = unsafe { (promise_from_abi(promise), promise_from_abi(value)) };
    resolve_promise(vm, promise, Value::from_object(value.promise()));
}

/// resolve_promise(), for C++, with the wrapper of a Bindings::Wrappable, whose cell starts at `wrappable`, in the
/// wrapper world of the realm of the promise, as wrap_wrappable_in_realm() finds or creates it there:
/// https://webidl.spec.whatwg.org/#resolve
#[unsafe(no_mangle)]
pub extern "C" fn web_webidl_resolve_promise_with_wrappable(promise: *mut c_void, wrappable: NonNull<c_void>) {
    let vm = Vm::of_this_thread();
    // SAFETY: C++ lends a live promise.
    let promise = unsafe { promise_from_abi(promise) };
    let realm = promise_realm(promise);
    // SAFETY: C++ lends the start of the cell of a live Bindings::GCAllocatedWrappable.
    let wrapper = unsafe { wrap_wrappable(&CallContext::new(vm, realm), wrappable) };
    resolve_promise(vm, promise, Value::from_object(wrapper));
}

/// resolve_promise(), for C++, with the wrapper of an object of an interface implemented in Rust, whose
/// Web::Bindings::InterfaceName is `interface_name`, in the wrapper world of the realm of the promise:
/// https://webidl.spec.whatwg.org/#resolve
#[unsafe(no_mangle)]
pub extern "C" fn web_webidl_resolve_promise_with_rust_interface_object(
    promise: *mut c_void,
    interface_name: u16,
    cell: NonNull<c_void>,
) {
    let vm = Vm::of_this_thread();
    // SAFETY: C++ lends a live promise.
    let promise = unsafe { promise_from_abi(promise) };
    let realm = promise_realm(promise);
    // SAFETY: The realm of the promise is live, and C++ lends the live cell of an object of the interface.
    let wrapper = unsafe { web_rust_bindings_wrap(realm.as_ptr().cast(), interface_name, cell.as_ptr()) };
    let wrapper = NonNull::new(wrapper.cast::<Object>()).expect("the bindings return the wrapper of the object");
    // SAFETY: The bindings return a live wrapper.
    let wrapper = unsafe { Gc::from_non_null(wrapper) };
    resolve_promise(vm, promise, Value::from_object(wrapper));
}

/// resolve_promise(), for C++, with a new array of the wrappers of objects of an interface implemented in Rust, whose
/// Web::Bindings::InterfaceName is `interface_name`, in the wrapper world of the realm of the promise, which the array
/// is created in: https://webidl.spec.whatwg.org/#resolve
///
/// # Safety
///
/// `cells` must point to `count` live cells of objects of the interface.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_webidl_resolve_promise_with_rust_interface_objects(
    promise: *mut c_void,
    interface_name: u16,
    cells: *const NonNull<c_void>,
    count: usize,
) {
    let vm = Vm::of_this_thread();
    // SAFETY: C++ lends a live promise.
    let promise = unsafe { promise_from_abi(promise) };
    let realm = promise_realm(promise);
    let wrappers = MarkedVec::with_capacity(vm, count);
    for index in 0..count {
        // SAFETY: Guaranteed by the caller, and the realm of the promise is live.
        let wrapper =
            unsafe { web_rust_bindings_wrap(realm.as_ptr().cast(), interface_name, (*cells.add(index)).as_ptr()) };
        let wrapper = NonNull::new(wrapper.cast::<Object>()).expect("the bindings return the wrapper of the object");
        // SAFETY: The bindings return a live wrapper.
        wrappers.push(Value::from_object(unsafe { Gc::from_non_null(wrapper) }));
    }
    let array = Array::create_from_list(vm, realm, &wrappers);
    resolve_promise(vm, promise, Value::from_object(array.upcast::<Object>()));
}

/// create_resolved_promise(), for C++, with the wrapper of a Bindings::Wrappable, whose cell starts at `wrappable`, in
/// the wrapper world of the realm, as wrap_wrappable_in_realm() finds or creates it there:
/// https://webidl.spec.whatwg.org/#a-promise-resolved-with
#[unsafe(no_mangle)]
pub extern "C" fn web_webidl_create_promise_resolved_with_wrappable(
    settings: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
    wrappable: NonNull<c_void>,
) -> *mut c_void {
    let vm = Vm::of_this_thread();
    let realm = realm_of_settings(settings);
    // SAFETY: C++ lends the start of the cell of a live Bindings::GCAllocatedWrappable.
    let wrapper = unsafe { wrap_wrappable(&CallContext::new(vm, realm), wrappable) };
    promise_into_abi(create_resolved_promise(vm, realm, Value::from_object(wrapper)))
}

/// reject_promise(), for C++, with the wrapper of a DOMException, whose cell starts at `exception`, in the wrapper
/// world of the realm of the settings object, or of the realm of the promise if there is no settings object:
/// https://webidl.spec.whatwg.org/#reject
#[unsafe(no_mangle)]
pub extern "C" fn web_webidl_reject_promise_with_dom_exception(
    settings: Option<&LentCppCell<cpp_class::EnvironmentSettingsObject>>,
    promise: *mut c_void,
    exception: NonNull<c_void>,
) {
    let vm = Vm::of_this_thread();
    // SAFETY: C++ lends a live promise.
    let promise = unsafe { promise_from_abi(promise) };
    let realm = settings.map_or_else(|| promise_realm(promise), realm_of_settings);
    // SAFETY: C++ lends the start of the cell of a live DOMException.
    let wrapper = unsafe { wrap_wrappable(&CallContext::new(vm, realm), exception) };
    reject_promise(vm, promise, Value::from_object(wrapper));
}

/// The WebIDL::SimpleExceptionType of C++.
#[derive(Clone, Copy)]
#[repr(u8)]
#[expect(clippy::enum_variant_names, reason = "the variants name the error classes")]
pub enum SimpleExceptionType {
    EvalError = 0,
    RangeError = 1,
    ReferenceError = 2,
    TypeError = 3,
    URIError = 4,
}

impl SimpleExceptionType {
    /// The type of the raw value of a WebIDL::SimpleExceptionType that C++ wrote.
    pub(crate) fn from_raw(raw: u8) -> Self {
        match raw {
            0 => Self::EvalError,
            1 => Self::RangeError,
            2 => Self::ReferenceError,
            3 => Self::TypeError,
            4 => Self::URIError,
            _ => unreachable!("C++ writes a WebIDL::SimpleExceptionType"),
        }
    }
}

/// A new error of the type with the message in the realm, as T::create(realm, message) creates one for its error class.
pub(crate) fn simple_exception_value(
    vm: &Vm,
    realm: Gc<Realm>,
    r#type: SimpleExceptionType,
    message: Utf16String,
) -> Value {
    let kind = match r#type {
        SimpleExceptionType::EvalError => ErrorKind::EvalError,
        SimpleExceptionType::RangeError => ErrorKind::RangeError,
        SimpleExceptionType::ReferenceError => ErrorKind::ReferenceError,
        SimpleExceptionType::TypeError => ErrorKind::TypeError,
        SimpleExceptionType::URIError => ErrorKind::URIError,
    };
    Value::from_object(kind.create(vm, realm, message).upcast::<Object>())
}

/// reject_promise(), for C++, with a new error of the type with the message, created in the realm of the settings
/// object, or in the realm of the promise if there is no settings object: https://webidl.spec.whatwg.org/#reject
#[unsafe(no_mangle)]
pub extern "C" fn web_webidl_reject_promise_with_simple_exception(
    settings: Option<&LentCppCell<cpp_class::EnvironmentSettingsObject>>,
    promise: *mut c_void,
    r#type: SimpleExceptionType,
    message: Utf16String,
) {
    let vm = Vm::of_this_thread();
    // SAFETY: C++ lends a live promise.
    let promise = unsafe { promise_from_abi(promise) };
    let realm = settings.map_or_else(|| promise_realm(promise), realm_of_settings);
    let reason = simple_exception_value(vm, realm, r#type, message);
    reject_promise(vm, promise, reason);
}

/// create_rejected_promise(), for C++, with a new error of the type with the message, created in the realm:
/// https://webidl.spec.whatwg.org/#a-promise-rejected-with
#[unsafe(no_mangle)]
pub extern "C" fn web_webidl_create_promise_rejected_with_simple_exception(
    settings: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
    r#type: SimpleExceptionType,
    message: Utf16String,
) -> *mut c_void {
    let vm = Vm::of_this_thread();
    let realm = realm_of_settings(settings);
    let reason = simple_exception_value(vm, realm, r#type, message);
    promise_into_abi(create_rejected_promise(vm, realm, reason))
}

fn fulfill_with_undefined(_: &CallContext, (): (), _: Value) -> WebIdlResult<Value> {
    Ok(Value::UNDEFINED)
}

fn run_fulfillment_steps(
    _: &CallContext,
    steps: Gc<EmbedderCell<CppFulfillmentSteps>>,
    _: Value,
) -> WebIdlResult<Value> {
    // SAFETY: The steps are a live GC::Function<void()>.
    unsafe { web_webidl_run_fulfillment_steps(steps.0.as_ptr()) };
    Ok(Value::UNDEFINED)
}

/// The GC::Function<void()> of C++ that a reaction performs upon fulfillment of a promise.
#[derive(Trace)]
struct CppFulfillmentSteps(CppCell);

static CPP_FULFILLMENT_STEPS_CLASS: EmbedderClass<CppFulfillmentSteps> =
    EmbedderClass::new("WebIDLCppFulfillmentSteps");

impl EmbedderValue for CppFulfillmentSteps {
    const CLASS: &'static EmbedderClass<Self> = &CPP_FULFILLMENT_STEPS_CLASS;
}

/// upon_fulfillment(), for C++, with steps that are a GC::Function<void()>, or none if they are null, which take
/// neither the value nor return one, so that the promise that this returns is fulfilled with undefined:
/// https://webidl.spec.whatwg.org/#upon-fulfillment
#[unsafe(no_mangle)]
pub extern "C" fn web_webidl_upon_fulfillment_with_undefined(promise: *mut c_void, steps: *mut c_void) -> *mut c_void {
    let vm = Vm::of_this_thread();
    // SAFETY: C++ lends a live promise.
    let promise = unsafe { promise_from_abi(promise) };
    if steps.is_null() {
        return promise_into_abi(upon_fulfillment(vm, promise, (), fulfill_with_undefined));
    }
    // SAFETY: C++ lends live steps.
    let steps = CPP_FULFILLMENT_STEPS_CLASS.allocate(vm, |_| CppFulfillmentSteps(unsafe { CppCell::from_raw(steps) }));
    promise_into_abi(upon_fulfillment(vm, promise, steps, run_fulfillment_steps))
}

/// The GC::Function<void()>s of C++ that a reaction performs upon fulfillment and upon rejection of a promise.
#[derive(Trace)]
struct CppSettlementSteps {
    on_fulfilled: CppCell,
    on_rejected: CppCell,
}

static CPP_SETTLEMENT_STEPS_CLASS: EmbedderClass<CppSettlementSteps> = EmbedderClass::new("WebIDLCppSettlementSteps");

impl EmbedderValue for CppSettlementSteps {
    const CLASS: &'static EmbedderClass<Self> = &CPP_SETTLEMENT_STEPS_CLASS;
}

fn run_settlement_steps_upon_fulfillment(
    _: &CallContext,
    steps: Gc<EmbedderCell<CppSettlementSteps>>,
    _: Value,
) -> WebIdlResult<Value> {
    // SAFETY: The steps are a live GC::Function<void()>.
    unsafe { web_webidl_run_fulfillment_steps(steps.on_fulfilled.as_ptr()) };
    Ok(Value::UNDEFINED)
}

fn run_settlement_steps_upon_rejection(
    _: &CallContext,
    steps: Gc<EmbedderCell<CppSettlementSteps>>,
    _: Value,
) -> WebIdlResult<Value> {
    // SAFETY: The steps are a live GC::Function<void()>.
    unsafe { web_webidl_run_fulfillment_steps(steps.on_rejected.as_ptr()) };
    Ok(Value::UNDEFINED)
}

/// react_to_promise(), for C++, with steps to perform if the promise is fulfilled and if it is rejected that are
/// GC::Function<void()>s, which take neither the value nor the reason and return nothing, so that the promise that this
/// returns is fulfilled with undefined: https://webidl.spec.whatwg.org/#dfn-perform-steps-once-promise-is-settled
#[unsafe(no_mangle)]
pub extern "C" fn web_webidl_react_to_promise_with_undefined(
    promise: *mut c_void,
    on_fulfilled: NonNull<c_void>,
    on_rejected: NonNull<c_void>,
) -> *mut c_void {
    let vm = Vm::of_this_thread();
    // SAFETY: C++ lends a live promise.
    let promise = unsafe { promise_from_abi(promise) };
    let steps = CPP_SETTLEMENT_STEPS_CLASS.allocate(vm, |_| CppSettlementSteps {
        // SAFETY: C++ lends live steps.
        on_fulfilled: unsafe { CppCell::from_raw(on_fulfilled.as_ptr()) },
        // SAFETY: C++ lends live steps.
        on_rejected: unsafe { CppCell::from_raw(on_rejected.as_ptr()) },
    });
    promise_into_abi(react_to_promise(
        vm,
        promise,
        steps,
        Some(run_settlement_steps_upon_fulfillment as ReactionSteps<_>),
        Some(run_settlement_steps_upon_rejection as ReactionSteps<_>),
    ))
}

/// The [[PromiseState]] of the [[Promise]] of the promise, for C++, as a WebIDL::PromiseState: 0 for "pending", 1 for
/// "fulfilled" and 2 for "rejected".
#[unsafe(no_mangle)]
pub extern "C" fn web_webidl_promise_state(promise: *mut c_void) -> u8 {
    // SAFETY: C++ lends a live promise.
    match promise_object(unsafe { promise_from_abi(promise) }).state() {
        PromiseState::Pending => 0,
        PromiseState::Fulfilled => 1,
        PromiseState::Rejected => 2,
    }
}

/// reject_promise(), for C++, with the reason that another promise, which is rejected, was rejected with:
/// https://webidl.spec.whatwg.org/#reject
#[unsafe(no_mangle)]
pub extern "C" fn web_webidl_reject_promise_with_reason_of(promise: *mut c_void, rejected_promise: *mut c_void) {
    let vm = Vm::of_this_thread();
    // SAFETY: C++ lends live promises.
    let (promise, rejected_promise) = unsafe { (promise_from_abi(promise), promise_from_abi(rejected_promise)) };
    let rejected_promise = promise_object(rejected_promise);
    assert!(
        rejected_promise.state() == PromiseState::Rejected,
        "the promise whose reason C++ asks for is rejected"
    );
    reject_promise(vm, promise, rejected_promise.result());
}

/// mark_promise_as_handled(), for C++: https://webidl.spec.whatwg.org/#mark-a-promise-as-handled
#[unsafe(no_mangle)]
pub extern "C" fn web_webidl_mark_promise_as_handled(promise: *mut c_void) {
    let vm = Vm::of_this_thread();
    // SAFETY: C++ lends a live promise.
    mark_promise_as_handled(vm, unsafe { promise_from_abi(promise) });
}

/// get_promise_for_wait_for_all(), for C++: https://webidl.spec.whatwg.org/#waiting-for-all-promise
#[unsafe(no_mangle)]
pub extern "C" fn web_webidl_get_promise_for_wait_for_all(
    promise_of_realm: *mut c_void,
    promises: *const *mut c_void,
    promise_count: usize,
) -> *mut c_void {
    let vm = Vm::of_this_thread();
    // SAFETY: C++ lends the live promises for the call.
    let promises = unsafe { ak::slice_from_raw_parts(promises, promise_count) };
    let marked_promises = MarkedVec::with_capacity(vm, promises.len());
    for promise in promises {
        // SAFETY: C++ lends live promises.
        marked_promises.push(unsafe { promise_from_abi(*promise) });
    }
    // NB: The promise is created in the realm of the promise that C++ names, which may be that of another world than
    //     the main one.
    // SAFETY: C++ lends a live promise.
    let realm = promise_realm(unsafe { promise_from_abi(promise_of_realm) });
    promise_into_abi(get_promise_for_wait_for_all(vm, realm, &marked_promises.values()))
}

/// wait_for_all(), for C++: https://webidl.spec.whatwg.org/#wait-for-all, with success and failure steps that are
/// GC::Function<void()> cells.
#[unsafe(no_mangle)]
pub extern "C" fn web_webidl_wait_for_all(
    settings: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
    promises: *const *mut c_void,
    promise_count: usize,
    success_steps: *mut c_void,
    failure_steps: *mut c_void,
) {
    let vm = Vm::of_this_thread();
    // SAFETY: C++ lends the live promises for the call.
    let promises = unsafe { ak::slice_from_raw_parts(promises, promise_count) };
    let marked_promises = MarkedVec::with_capacity(vm, promises.len());
    for promise in promises {
        // SAFETY: C++ lends live promises.
        marked_promises.push(unsafe { promise_from_abi(*promise) });
    }
    let realm = realm_of_settings(settings);
    // SAFETY: C++ lends live steps.
    let (success_steps, failure_steps) =
        unsafe { (CppCell::from_raw(success_steps), CppCell::from_raw(failure_steps)) };
    wait_for_all_with_cpp_steps(vm, realm, &marked_promises.values(), success_steps, failure_steps);
}

/// The WebIDL::ReactionSteps of C++ that a reaction to a promise performs.
#[derive(Trace)]
struct CppReactionSteps {
    on_fulfilled: Option<CppCell>,
    on_rejected: Option<CppCell>,
}

static CPP_REACTION_STEPS_CLASS: EmbedderClass<CppReactionSteps> = EmbedderClass::new("WebIDLCppReactionSteps");

impl EmbedderValue for CppReactionSteps {
    const CLASS: &'static EmbedderClass<Self> = &CPP_REACTION_STEPS_CLASS;
}

/// Performs the reaction steps given the value. A DOMException that they throw is thrown in the realm of the call.
fn run_reaction_steps(cx: &CallContext, steps: &CppCell, value: Value) -> WebIdlResult<Value> {
    let mut result = 0;
    let mut exception = HookException::new();
    // SAFETY: The steps and the value are live, and the out parameters outlive the call.
    let completed =
        unsafe { web_webidl_run_reaction_steps(steps.as_ptr(), value.to_raw(), &raw mut result, &mut exception) };
    if !completed {
        return Err(hook_exception_in_realm(cx.realm(), &mut exception));
    }
    // SAFETY: C++ writes a live value.
    Ok(unsafe { Value::from_raw(result) })
}

fn run_on_fulfilled(cx: &CallContext, steps: Gc<EmbedderCell<CppReactionSteps>>, value: Value) -> WebIdlResult<Value> {
    run_reaction_steps(
        cx,
        steps.on_fulfilled.as_ref().expect("the reaction has fulfillment steps"),
        value,
    )
}

fn run_on_rejected(cx: &CallContext, steps: Gc<EmbedderCell<CppReactionSteps>>, reason: Value) -> WebIdlResult<Value> {
    run_reaction_steps(
        cx,
        steps.on_rejected.as_ref().expect("the reaction has rejection steps"),
        reason,
    )
}

/// react_to_promise(), for C++, with the WebIDL::ReactionSteps to perform if the promise is fulfilled and if it is
/// rejected (either null if there are none): https://webidl.spec.whatwg.org/#dfn-perform-steps-once-promise-is-settled
#[unsafe(no_mangle)]
pub extern "C" fn web_webidl_react_to_promise(
    promise: *mut c_void,
    on_fulfilled: *mut c_void,
    on_rejected: *mut c_void,
) -> *mut c_void {
    let vm = Vm::of_this_thread();
    // SAFETY: C++ lends a live promise.
    let promise = unsafe { promise_from_abi(promise) };
    let steps = CPP_REACTION_STEPS_CLASS.allocate(vm, |_| CppReactionSteps {
        // SAFETY: C++ lends live steps.
        on_fulfilled: (!on_fulfilled.is_null()).then(|| unsafe { CppCell::from_raw(on_fulfilled) }),
        // SAFETY: C++ lends live steps.
        on_rejected: (!on_rejected.is_null()).then(|| unsafe { CppCell::from_raw(on_rejected) }),
    });
    promise_into_abi(react_to_promise(
        vm,
        promise,
        steps,
        (!on_fulfilled.is_null()).then_some(run_on_fulfilled as ReactionSteps<_>),
        (!on_rejected.is_null()).then_some(run_on_rejected as ReactionSteps<_>),
    ))
}

/// The callbacks that reacting to a promise invokes.
#[derive(Trace)]
struct PromiseReactionCallbacks {
    on_fulfilled: CallbackFunction,
    on_rejected: CallbackFunction,
}

static PROMISE_REACTION_CALLBACKS_CLASS: EmbedderClass<PromiseReactionCallbacks> =
    EmbedderClass::new("PromiseReactionCallbacks");

impl EmbedderValue for PromiseReactionCallbacks {
    const CLASS: &'static EmbedderClass<Self> = &PROMISE_REACTION_CALLBACKS_CLASS;
}

/// react_to_promise(), for C++, with steps that invoke the first callback with the value the promise is fulfilled
/// with, or the second callback with the reason it is rejected with, and "report":
/// https://webidl.spec.whatwg.org/#dfn-perform-steps-once-promise-is-settled
#[unsafe(no_mangle)]
pub extern "C" fn web_webidl_react_to_promise_with_callbacks(
    promise: *mut c_void,
    on_fulfilled: &LentCppCell<cpp_class::CallbackType>,
    on_rejected: &LentCppCell<cpp_class::CallbackType>,
) {
    let vm = Vm::of_this_thread();
    // SAFETY: C++ lends a live promise.
    let promise = unsafe { promise_from_abi(promise) };
    let callbacks = PROMISE_REACTION_CALLBACKS_CLASS.allocate(vm, |_| PromiseReactionCallbacks {
        on_fulfilled: CallbackFunction::from_lent(on_fulfilled),
        on_rejected: CallbackFunction::from_lent(on_rejected),
    });
    react_to_promise(
        vm,
        promise,
        callbacks,
        Some(invoke_on_fulfilled_callback),
        Some(invoke_on_rejected_callback),
    );
}

#[expect(clippy::unnecessary_wraps, reason = "reaction steps can throw")]
fn invoke_on_fulfilled_callback(
    cx: &CallContext,
    callbacks: Gc<EmbedderCell<PromiseReactionCallbacks>>,
    value: Value,
) -> WebIdlResult<Value> {
    callbacks.on_fulfilled.invoke_and_report(cx.vm(), &[value]);
    Ok(Value::UNDEFINED)
}

#[expect(clippy::unnecessary_wraps, reason = "reaction steps can throw")]
fn invoke_on_rejected_callback(
    cx: &CallContext,
    callbacks: Gc<EmbedderCell<PromiseReactionCallbacks>>,
    reason: Value,
) -> WebIdlResult<Value> {
    callbacks.on_rejected.invoke_and_report(cx.vm(), &[reason]);
    Ok(Value::UNDEFINED)
}
