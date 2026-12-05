/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The Web IDL promise operations, https://webidl.spec.whatwg.org/#es-promise, for LibWeb's C++ code, whose
//! WebIDL::Promise is the PromiseCapability that the bindings' promises are.

use core::ffi::c_void;
use core::ptr::NonNull;

use libjs_rust::api::{EmbedderCell, EmbedderClass, EmbedderValue, Gc, MarkedVec, Realm, Throw, Trace, Value, Vm};

use crate::bindings::cpp_cell::CppCell;
use crate::bindings::promise::{
    ReactionSteps, WebIdlPromise, create_promise, create_rejected_promise, create_resolved_promise,
    get_promise_for_wait_for_all, mark_promise_as_handled, promise_from_abi, react_to_promise, reject_promise,
    resolve_promise, wait_for_all_with_cpp_steps,
};
use crate::bindings::{CallContext, WebIdlResult};

unsafe extern "C" {
    /// Performs the WebIDL::ReactionSteps given the value, in the realm, which any DOMException they throw is created
    /// in. Writes the result, or the value that the steps threw if this returns false.
    fn web_webidl_run_reaction_steps(steps: *mut c_void, realm: *mut c_void, value: u64, result: *mut u64) -> bool;
}

/// The realm that C++ lends.
///
/// # Safety
///
/// `realm` must be a live realm.
unsafe fn realm_from_abi(realm: NonNull<c_void>) -> Gc<Realm> {
    // SAFETY: The caller passes a live realm.
    unsafe { Gc::from_non_null(realm.cast()) }
}

fn promise_into_abi(promise: WebIdlPromise) -> *mut c_void {
    promise.as_ptr().cast()
}

/// create_promise(), for C++: https://webidl.spec.whatwg.org/#a-new-promise
#[unsafe(no_mangle)]
pub extern "C" fn web_webidl_create_promise(realm: NonNull<c_void>) -> *mut c_void {
    let vm = Vm::of_this_thread();
    // SAFETY: C++ lends a live realm.
    promise_into_abi(create_promise(vm, unsafe { realm_from_abi(realm) }))
}

/// create_resolved_promise(), for C++: https://webidl.spec.whatwg.org/#a-promise-resolved-with
#[unsafe(no_mangle)]
pub extern "C" fn web_webidl_create_resolved_promise(realm: NonNull<c_void>, value: u64) -> *mut c_void {
    let vm = Vm::of_this_thread();
    // SAFETY: C++ lends a live realm and a live value.
    let (realm, value) = unsafe { (realm_from_abi(realm), Value::from_raw(value)) };
    promise_into_abi(create_resolved_promise(vm, realm, value))
}

/// create_rejected_promise(), for C++: https://webidl.spec.whatwg.org/#a-promise-rejected-with
#[unsafe(no_mangle)]
pub extern "C" fn web_webidl_create_rejected_promise(realm: NonNull<c_void>, reason: u64) -> *mut c_void {
    let vm = Vm::of_this_thread();
    // SAFETY: C++ lends a live realm and a live reason.
    let (realm, reason) = unsafe { (realm_from_abi(realm), Value::from_raw(reason)) };
    promise_into_abi(create_rejected_promise(vm, realm, reason))
}

/// resolve_promise(), for C++: https://webidl.spec.whatwg.org/#resolve
#[unsafe(no_mangle)]
pub extern "C" fn web_webidl_resolve_promise(promise: *mut c_void, value: u64) {
    let vm = Vm::of_this_thread();
    // SAFETY: C++ lends a live promise and a live value.
    let (promise, value) = unsafe { (promise_from_abi(promise), Value::from_raw(value)) };
    resolve_promise(vm, promise, value);
}

/// reject_promise(), for C++: https://webidl.spec.whatwg.org/#reject
#[unsafe(no_mangle)]
pub extern "C" fn web_webidl_reject_promise(promise: *mut c_void, reason: u64) {
    let vm = Vm::of_this_thread();
    // SAFETY: C++ lends a live promise and a live reason.
    let (promise, reason) = unsafe { (promise_from_abi(promise), Value::from_raw(reason)) };
    reject_promise(vm, promise, reason);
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
    realm: NonNull<c_void>,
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
    // SAFETY: C++ lends a live realm.
    let realm = unsafe { realm_from_abi(realm) };
    promise_into_abi(get_promise_for_wait_for_all(vm, realm, &marked_promises.values()))
}

/// wait_for_all(), for C++: https://webidl.spec.whatwg.org/#wait-for-all, with success and failure steps that are
/// GC::Function<void()> cells.
#[unsafe(no_mangle)]
pub extern "C" fn web_webidl_wait_for_all(
    realm: NonNull<c_void>,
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
    // SAFETY: C++ lends a live realm and live steps.
    let (realm, success_steps, failure_steps) = unsafe {
        (
            realm_from_abi(realm),
            CppCell::from_raw(success_steps),
            CppCell::from_raw(failure_steps),
        )
    };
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

fn run_reaction_steps(cx: &CallContext, steps: &CppCell, value: Value) -> WebIdlResult<Value> {
    let mut result = 0;
    // SAFETY: The steps, the realm and the value are live, and the out parameter outlives the call.
    let completed = unsafe {
        web_webidl_run_reaction_steps(
            steps.as_ptr(),
            cx.realm().as_ptr().cast(),
            value.to_raw(),
            &raw mut result,
        )
    };
    // SAFETY: C++ writes a live value.
    let result = unsafe { Value::from_raw(result) };
    if completed {
        Ok(result)
    } else {
        Err(Throw::new(result).into())
    }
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
