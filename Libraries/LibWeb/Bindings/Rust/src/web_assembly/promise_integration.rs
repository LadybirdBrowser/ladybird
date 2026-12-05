/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! JavaScript Promise Integration, https://webassembly.github.io/js-promise-integration/js-api/#jspi
//!
//! The store stands in for the agent's Execution Context Status map: a promising function starts a call that the store
//! can suspend, the host function of a Suspending object asks the store whether what called it is the code of such a
//! call, and the store resumes a suspended call once.

use core::ffi::c_void;
use core::ptr::NonNull;
use std::rc::Rc;

use libjs_rust::api::{
    EmbedderCell, EmbedderClass, EmbedderValue, ErrorKind, ErrorType, FunctionObject, Gc, NativeFunction, Object,
    Promise, Throw, ThrowCompletionOr, Trace, Value, Visitor, Vm, promise_resolve,
};
use libwasm_engine::runtime::heap::Visitor as StoreVisitor;
use libwasm_engine::runtime::suspension::{Progress, SuspendedCallSlot};
use libwasm_engine::runtime::{
    FunctionAddress, FunctionInstance, HostFunction, HostOutcome, Store, Trap, Value as WasmValue,
};
use libwasm_engine::types::FuncType;

use crate::bindings::promise::{WebIdlPromise, create_promise, reject_promise, resolve_promise};
use crate::web_assembly::errors::{WebAssemblyError, throw_webassembly_error};
use crate::web_assembly::exported_function::{
    allocate_host_function, call_with_webassembly_arguments, coerce_a_javascript_return, coerce_javascript_arguments,
    trap_of_throw,
};
use crate::web_assembly::values::results_to_js_value;
use crate::web_assembly::{Agent, EntityRef, WasmValues, throw_of_trap};

/// What a promising function captures.
struct PromisingFunction {
    function: EntityRef<FunctionInstance>,
    ty: Rc<FuncType>,
}

// SAFETY: The type holds no cells, so the function is the one cell the captures reach.
unsafe impl Trace for PromisingFunction {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        self.function.trace(visitor);
    }
}

/// A call that a promising function started.
pub(crate) struct PromisingCall {
    promise: WebIdlPromise,
    ty: Rc<FuncType>,
    suspended_call: SuspendedCallSlot,
}

// A suspended call's stack is visited as the thread's own is, which only the thread that owns the heap may do.
static PROMISING_CALL_CLASS: EmbedderClass<PromisingCall> = EmbedderClass::new("PromisingCall")
    .traced_on_owner_thread_only()
    .with_finalize(abandon_suspended_call);

impl EmbedderValue for PromisingCall {
    const CLASS: &'static EmbedderClass<Self> = &PROMISING_CALL_CLASS;
}

/// The finalize entry of the class. Nothing resumes the suspended call of a dead cell, so the store gets its stack
/// back from the collection that finds the cell dead, and not when the cell is destroyed, which may be much later.
///
/// # Safety
///
/// Only LibGC calls it, with a dead cell of the class.
unsafe extern "C" fn abandon_suspended_call(cell: *mut c_void) {
    let cell = NonNull::new(cell.cast::<EmbedderCell<PromisingCall>>()).expect("LibGC passes a cell");
    // SAFETY: LibGC passes a dead cell of the class, which stays intact while it finalizes.
    unsafe { cell.as_ref() }.suspended_call.abandon();
}

// SAFETY: The promise is visited, and so is every cell that the stack of the suspended call may refer to.
unsafe impl Trace for PromisingCall {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        self.promise.trace(visitor);
        let Some(raw) = visitor.as_raw() else {
            return;
        };
        // SAFETY: The collector supplied this visitor for the duration of this trace.
        let store_visitor = unsafe { StoreVisitor::new(raw.as_ptr()) };
        // SAFETY: The heap of the call's store is the one this cell is in, which is live while it has cells. The class
        //         has its cells visited on the thread that owns the heap, with the visitor passed on here.
        unsafe { self.suspended_call.trace(&store_visitor) };
    }
}

/// Steps 3 and 4 of https://webassembly.github.io/js-promise-integration/js-api/#dom-webassembly-promising, from the
/// function address that wasmFunc has.
pub(crate) fn create_promising_function(vm: &Vm, function: FunctionAddress) -> Gc<NativeFunction> {
    let ty = Rc::new(Agent::the(vm).store().function(function).ty.clone());

    // 3. Let builder be a new AbstractClosure with no parameters that captures wasmFunc and performs run a Promising
    //    function when called.
    // 4. Returns the result of CreateBuiltinFunction(builder,1,"", « »).
    NativeFunction::create_anonymous(
        vm,
        PromisingFunction {
            function: EntityRef(function),
            ty,
        },
        |vm: &Vm, function: &PromisingFunction| run_a_promising_function(vm, function),
        1,
    )
}

/// https://webassembly.github.io/js-promise-integration/js-api/#run-a-promising-function
fn run_a_promising_function(vm: &Vm, function: &PromisingFunction) -> ThrowCompletionOr<Value> {
    let realm = vm.current_realm().expect("a native function runs in a realm");

    // 1. Let promise be a new PromiseCapabilityRecord.
    let promise = create_promise(vm, realm);

    // 2. Let funcaddr be the value of wasmFunc's [[FunctionAddress]] internal slot.
    // 3. Let runner be a new AbstractClosure with no parameters that captures promise, funcaddr, and arguments and
    //    performs the following steps when called:
    //     1. Perform evaluate a Promising function(promise, funcaddr, arguments).
    // 4. Perform ? AsyncFunctionStart(promise, runner).
    // NB: AsyncFunctionStart runs runner at once, until it ends or awaits, and rejects promise with what it throws.
    if let Err(throw) = evaluate_a_promising_function(vm, promise, function) {
        reject_promise(vm, promise, throw.value());
    }

    // 5. Return promise.
    Ok(Value::from_object(promise.promise()))
}

/// https://webassembly.github.io/js-promise-integration/js-api/#evaluate-a-promising-function
fn evaluate_a_promising_function(
    vm: &Vm,
    promise: WebIdlPromise,
    function: &PromisingFunction,
) -> ThrowCompletionOr<()> {
    let agent = Agent::the(vm);

    // 1. Let store be the surrounding agent's associated store.
    // 2. Let functype be func_type(store, funcaddr).
    // 3. Let args be the result of coercing arguments (functype,arguments).
    let args = coerce_javascript_arguments(vm, &function.ty)?;

    // 4. Let map be the surrounding agent's associated Execution Context Status map.
    // 5. Let ec be the currently executing execution context, i.e., the execution context that is at the top of the
    //    surrounding agent's current execution context stack.
    // 6. Assert: map does not contain any entry for ec.
    // 7. Add an entry mapping ec to active in map.
    // NB: The store keeps the entry, see the top of this file.
    let call = PROMISING_CALL_CLASS.allocate(vm, |_| PromisingCall {
        promise,
        ty: function.ty.clone(),
        suspended_call: SuspendedCallSlot::default(),
    });
    // NB: The call's results may refer to new cells, which this cell keeps alive from when the call returns them.
    let ret = WasmValues::allocate(vm);

    // 8. Let (store, result) be the result of func_invoke(store, funcaddr, args).
    let invoke = || {
        agent.run_promising_call(call, || {
            agent
                .store()
                .invoke_suspendable(function.function.0, &args.values(), &call.suspended_call)
        })
    };
    let mut progress = invoke();
    if progress.is_err() {
        // NB: Suspended calls that nothing can resume keep their stacks until a collection finds them.
        vm.heap().collect_garbage();
        progress = invoke();
    }
    // NB: Using the Gc after the call keeps the arguments where the conservative scan finds them until it has returned.
    core::hint::black_box(args);

    // AD-HOC: The store has no stack for another call, which no step allows for. This throws what running out of memory
    //         throws, https://webassembly.github.io/spec/js-api/#out-of-memory
    let Ok(progress) = progress else {
        return vm.throw_completion(ErrorKind::InternalError, ErrorType::OutOfMemory, &[]);
    };

    carry_on_evaluating(vm, call, progress, ret)
}

/// The steps of https://webassembly.github.io/js-promise-integration/js-api/#evaluate-a-promising-function that follow
/// func_invoke.
fn carry_on_evaluating(
    vm: &Vm,
    call: Gc<EmbedderCell<PromisingCall>>,
    progress: Progress,
    ret: Gc<EmbedderCell<WasmValues>>,
) -> ThrowCompletionOr<()> {
    let results = &call.ty.results;

    // 9. Assert: If control reaches here, we have done waiting for suspended imports.
    // NB: Where the call waits for one, what resumes it comes back here.
    let Progress::Finished(result) = progress else {
        return Ok(());
    };

    // 10. If the entry for ec in map is not active then throw a WebAssembly SuspendError exception. Otherwise, remove
    //     the entry for ec from map.
    // NB: A call that ended is not suspended, and the store has let go of it.
    // 11. Set the surrounding agent's associated store to store.
    // 12. If result is error, throw a WebAssembly RuntimeError exception, unless otherwise indicated by the
    //     WebAssembly error mapping.
    // 13. Otherwise, if result is of the form throw exnaddr,
    //     1. Reject promise with result.
    // NB: throw_of_trap() throws what an error or an exception throws, which rejects promise.
    match result {
        Ok(values) => ret.set(vm, values, results),
        Err(trap) => return Err(throw_of_trap(vm, trap)),
    }

    // 14. Otherwise,
    //     1. Assert: result is a list of WebAssembly values.
    //     2. Let outArity be the size of result.
    //     3. If outArity is 0, return undefined.
    //     4. Otherwise, if outArity is 1, let jsReturnValue be ToJSValue(result[0]).
    //     5. Otherwise,
    //         1. Let values be « ».
    //         2. For each r of result,
    //         3. Append ToJSValue(r) to values.
    //         4. Let jsReturnValue be CreateArrayFromList(values).
    // NB: AsyncFunctionStart resolves promise with undefined where the steps return it.
    let js_return_value = results_to_js_value(vm, &ret.values(), results)?;
    // NB: Using the Gc after the conversion keeps the results where the conservative scan finds them until it is done.
    core::hint::black_box(ret);

    //     6. Resolve promise with jsReturnValue.
    resolve_promise(vm, call.promise, js_return_value);

    // 15. Return UNUSED.
    Ok(())
}

/// Resumes the call with what the Suspending function that suspended it returns or throws, and carries on with
/// evaluating the promising function that started it.
fn resume(
    vm: &Vm,
    call: Gc<EmbedderCell<PromisingCall>>,
    ret: Gc<EmbedderCell<WasmValues>>,
    with: Result<Vec<WasmValue>, Trap>,
) {
    let agent = Agent::the(vm);
    let progress = agent.run_promising_call(call, || agent.store().resume(&call.suspended_call, with));

    // AsyncFunctionStart rejects the promise with what the runner throws after it has awaited, too.
    if let Err(throw) = carry_on_evaluating(vm, call, progress, ret) {
        reject_promise(vm, call.promise, throw.value());
    }
}

/// The steps of the host function that a Suspending object's function becomes, and the index of the host function.
struct SuspendingFunctionSteps {
    function: Gc<FunctionObject>,
    ty: Rc<FuncType>,
    index: u32,
}

impl HostFunction for SuspendingFunctionSteps {
    // https://webassembly.github.io/js-promise-integration/js-api/#create-a-suspending-function
    fn call(&self, _: &mut Store, arguments: &[WasmValue]) -> Result<HostOutcome, Trap> {
        let agent = Agent::current();
        let vm = agent.vm();
        let current_realm = vm.current_realm().expect("WebAssembly code runs in a realm");

        // 1. Let realm be func's associated Realm.
        // 2. Let relevant settings be realm's settings object.
        // 3. Let async_context be the surrounding agent's running execution context.
        // 4. Let map be the surrounding agent's associated Execution Context Status map.
        // 5. If the entry for async_context in map is not active, then:
        //     1. Perform throw a JavaScript exception with a SuspendError exception.
        // NB: The store keeps the entry, see the top of this file.
        if !agent.store().can_suspend() {
            let message = "A Suspending function was called by code that no promising function called, or that \
                           JavaScript called in between";
            let error = throw_webassembly_error(vm, current_realm, WebAssemblyError::Suspend, message);
            return Err(trap_of_throw(vm, error));
        }
        let call = agent
            .running_promising_call()
            .expect("code that can be suspended is that of a promising function's call");

        // 6. Prepare to run script with relevant settings.
        // 7. Prepare to run a callback with stored settings.
        // FIXME: The settings steps around the call.
        // 8. Let [parameters] → [resultTypes] be functype.
        // 9. Let jsArguments be the result of coerce WebAssembly arguments(parameters,arguments).
        // 10. Let ret be Completion(Call(func, undefined, jsArguments)).
        let ret = call_with_webassembly_arguments(vm, self.function, &self.ty, arguments, false);

        // 11. Clean up after running a callback with stored settings.
        // 12. Clean up after running script with relevant settings.
        // 13. Assert: ret.[[Type]] is throw or normal.
        // 14. If ret.[[Type]] is throw, then:
        //     1. Let type, payload and opaqueData be the result of coercing the JavaScript exception ret.[[Value]].
        //     2. Throw with type, payload and opaqueData.
        let ret = match ret {
            Ok(value) => value,
            Err(throw) => return Err(trap_of_throw(vm, throw)),
        };

        // 15. Otherwise,
        //     1. Let prRet be the result of PromiseResolve(%Promise%,ret.[[Value]]).
        //     2. Assert: prRet.[[Type]] is throw or normal.
        //     3. If prRet.[[Type]] is throw, then:
        //         1. Let type, payload and opaqueData be the result of coercing the JavaScript exception
        //            ret.[[Value]].
        //         2. Throw with type, payload and opaqueData.
        // AD-HOC: The exception is prRet.[[Value]]: ret is a normal completion here, whose value func returned.
        let promise_constructor = current_realm.intrinsics().promise_constructor(vm).upcast::<Object>();
        let promise = match promise_resolve(vm, promise_constructor, ret) {
            Ok(promise) => promise,
            Err(throw) => return Err(trap_of_throw(vm, throw)),
        };

        //     4. Otherwise,
        //         1. Let promise be prRet.[[Value]].
        //         2. Set the entry for async_context in map to paused.
        //         3. Let awaitResult be the result of performing Completion(Await(promise)).
        //         4. Note: This will suspend both this algorithm, and the WebAssembly function being invoked by the
        //            evaluate a Promising function algorithm. On return, ret will be either a normal completion or a
        //            throw completion.
        // https://tc39.es/ecma262/#await
        // 1. Let asyncContext be the running execution context.
        // 2. Let promise be ? PromiseResolve(%Promise%, arg).
        // AD-HOC: What this throws is awaitResult, whose value step 15.4.7 throws, see carry_on_with_rejection().
        let promise = match promise_resolve(vm, promise_constructor, Value::from_object(promise)) {
            Ok(promise) => promise,
            Err(throw) => return Err(trap_of_throw(vm, throw)),
        };
        let promise = promise
            .downcast::<Promise>()
            .expect("PromiseResolve with %Promise% returns a Promise");

        let awaiting = AwaitingCall {
            call,
            ty: self.ty.clone(),
        };

        // 3. Let fulfilledClosure be a new Abstract Closure with parameters (value) that captures asyncContext and
        //    performs the following steps when called:
        // 4. Let onFulfilled be CreateBuiltinFunction(fulfilledClosure, 1, "", « »).
        let on_fulfilled = NativeFunction::create_anonymous(vm, awaiting.clone(), carry_on_with_fulfillment, 1);

        // 5. Let rejectedClosure be a new Abstract Closure with parameters (reason) that captures asyncContext and
        //    performs the following steps when called:
        // 6. Let onRejected be CreateBuiltinFunction(rejectedClosure, 1, "", « »).
        let on_rejected = NativeFunction::create_anonymous(vm, awaiting, carry_on_with_rejection, 1);

        // 7. Perform PerformPromiseThen(promise, onFulfilled, onRejected).
        promise.perform_then(
            vm,
            Value::from_object(on_fulfilled.upcast::<Object>()),
            Value::from_object(on_rejected.upcast::<Object>()),
            None,
        );

        // 8. Return ? RunCallerContext(empty).
        // NB: The store suspends the call, whose promising function returns to its caller. Whichever of the two
        //     functions runs carries on with the steps that follow Await, and resumes the call with what they return
        //     or throw.
        Ok(HostOutcome::Suspend)
    }

    fn visit_edges(&self, visitor: &StoreVisitor) {
        // SAFETY: The function is a live cell of the heap.
        unsafe { visitor.visit_foreign_cell(self.function.as_non_null().cast()) };
    }

    fn user_data(&self) -> *mut c_void {
        core::ptr::from_ref(&self.index).cast_mut().cast()
    }
}

/// What the two functions that Await reacts to a promise with capture, where `ty` is the type of the Suspending
/// function that waits for the promise.
#[derive(Clone)]
struct AwaitingCall {
    call: Gc<EmbedderCell<PromisingCall>>,
    ty: Rc<FuncType>,
}

// SAFETY: The type holds no cells, so the call is the one cell the captures reach.
unsafe impl Trace for AwaitingCall {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        self.call.trace(visitor);
    }
}

/// The steps of https://webassembly.github.io/js-promise-integration/js-api/#create-a-suspending-function that follow
/// Await, where the promise was fulfilled.
fn carry_on_with_fulfillment(vm: &Vm, awaiting: &AwaitingCall) -> ThrowCompletionOr<Value> {
    let await_result = vm.argument(0);
    // NB: The cell for the call's results comes first: nothing allocates a cell once awaitResult is converted.
    let ret = WasmValues::allocate(vm);

    //         5. If the entry for async_context in map is not paused then:
    //             1. Perform throw a JavaScript exception with a SuspendError.
    //         6. Otherwise, set the entry to active.
    // NB: The store keeps the entry, see the top of this file.
    //         8. Otherwise, return the result of performing coerce a JavaScript return on resultTypes and awaitResult.
    let with =
        coerce_a_javascript_return(vm, await_result, &awaiting.ty.results).map_err(|throw| trap_of_throw(vm, throw));
    resume(vm, awaiting.call, ret, with);

    Ok(Value::UNDEFINED)
}

/// The steps of https://webassembly.github.io/js-promise-integration/js-api/#create-a-suspending-function that follow
/// Await, where the promise was rejected.
fn carry_on_with_rejection(vm: &Vm, awaiting: &AwaitingCall) -> ThrowCompletionOr<Value> {
    let await_result = Throw::new(vm.argument(0));
    let ret = WasmValues::allocate(vm);

    //         5. If the entry for async_context in map is not paused then:
    //             1. Perform throw a JavaScript exception with a SuspendError.
    //         6. Otherwise, set the entry to active.
    // NB: The store keeps the entry, see the top of this file.
    //         7. If awaitResult.[[Type]] is throw, then:
    //             1. Let type, payload and opaqueData be the result of coercing the JavaScript exception
    //                ret.[[Value]].
    //             2. Throw with type, payload and opaqueData.
    // AD-HOC: The exception is awaitResult.[[Value]]: ret is the normal completion of the call to func, whose value is
    //         what func returned.
    resume(vm, awaiting.call, ret, Err(trap_of_throw(vm, await_result)));

    Ok(Value::UNDEFINED)
}

#[cfg(not(windows))]
pub(crate) fn wrapped_function_of_suspending(value: Value) -> Option<Gc<FunctionObject>> {
    let suspending = crate::web_assembly::suspending::Suspending::from_value(value)?;
    Some(suspending.wrapped_function())
}

/// No value is a Suspending object where there is no such interface, see WebAssembly::initialize().
#[cfg(windows)]
pub(crate) fn wrapped_function_of_suspending(_value: Value) -> Option<Gc<FunctionObject>> {
    None
}

/// https://webassembly.github.io/js-promise-integration/js-api/#create-a-suspending-function
pub(crate) fn create_a_suspending_function(
    vm: &Vm,
    function: Gc<FunctionObject>,
    ty: FuncType,
    index: u32,
) -> FunctionAddress {
    // 1. Assert: IsCallable(func).
    // 2. Let stored settings be the incumbent settings object.
    // 3. Let hostfunc be a host function which performs the following steps when called with arguments arguments:
    // 4. Let store be the surrounding agent's associated store.
    // 5. Let (store, funcaddr) be func_alloc(store, functype, hostfunc).
    // 6. Set the surrounding agent's associated store to store.
    // 7. Return funcaddr.
    let steps = SuspendingFunctionSteps {
        function,
        ty: Rc::new(ty.clone()),
        index,
    };
    allocate_host_function(vm, ty, steps)
}
