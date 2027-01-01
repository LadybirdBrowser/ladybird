/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::object::Object;
use crate::layout::value::Value;
use crate::runtime::abstract_operations::call_function_object;
use crate::runtime::async_disposable_stack::{AsyncDisposableStack, AsyncDisposableState};
use crate::runtime::completion::{Completion, CompletionType, Must, ThrowCompletionOr};
use crate::runtime::disposable_resource_stack::{AsyncDisposeResourcesStep, DisposableResourceStack};
use crate::runtime::environment::InitializeBindingHint;
use crate::runtime::error::ErrorKind;
use crate::runtime::error_types::ErrorType;
use crate::runtime::function_object::FunctionObject;
use crate::runtime::native_function::{NativeClosure, NativeFunction, raw_native};
use crate::runtime::object::define_prototype;
use crate::runtime::promise::intrinsic_promise_resolve;
use crate::runtime::promise_capability::{PromiseCapability, new_promise_capability, try_or_reject};
use crate::runtime::prototype_object::{typed_this_object, typed_this_value};
use crate::runtime::realm::Realm;
use crate::runtime::static_properties::{alias, getter, intrinsic, method, static_property_table, string};
use libgc_api::Trace;
use libsnapshot_rust::Snapshot;

define_prototype!(AsyncDisposableStackPrototype);

const DISPLAY_NAME: &str = "AsyncDisposableStack";

fn current_realm(vm: &Vm) -> Gc<Realm> {
    vm.current_realm()
        .expect("a built-in function runs in an execution context with a realm")
}

impl AsyncDisposableStackPrototype {
    fn initialize(object: &Object, vm: &Vm, _realm: Gc<Realm>) {
        object.define_static_properties(
            vm,
            static_property_table!([
                method("adopt", raw_native!(AsyncDisposableStackPrototype::adopt), 2),
                method("defer", raw_native!(AsyncDisposableStackPrototype::defer), 1),
                method(
                    "disposeAsync",
                    raw_native!(AsyncDisposableStackPrototype::dispose_async),
                    0
                ),
                getter("disposed", raw_native!(AsyncDisposableStackPrototype::disposed_getter)),
                method("move", raw_native!(AsyncDisposableStackPrototype::move_), 0),
                method("use", raw_native!(AsyncDisposableStackPrototype::use_), 1),
                intrinsic("constructor", |vm, realm| {
                    Value::from_object(realm.intrinsics().async_disposable_stack_constructor(vm))
                }),
                // 12.4.3.7 AsyncDisposableStack.prototype [ @@asyncDispose ] (), https://tc39.es/proposal-explicit-resource-management/#sec-asyncdisposablestack.prototype-@@asyncDispose
                alias("@@asyncDispose", "disposeAsync"),
                // 12.4.3.8 AsyncDisposableStack.prototype [ @@toStringTag ], https://tc39.es/proposal-explicit-resource-management/#sec-asyncdisposablestack.prototype-@@toStringTag
                string("@@toStringTag", "AsyncDisposableStack"),
            ]),
        );
    }

    // https://tc39.es/ecma262/#sec-asyncdisposablestack.prototype.adopt
    fn adopt(vm: &Vm) -> ThrowCompletionOr<Value> {
        let value = vm.argument(0);
        let on_dispose_async = vm.argument(1);

        // 1. Let asyncDisposableStack be the this value.
        // 2. Perform ? RequireInternalSlot(asyncDisposableStack, [[AsyncDisposableState]]).
        let async_disposable_stack = typed_this_object::<AsyncDisposableStack>(vm, DISPLAY_NAME)?;

        // 3. If asyncDisposableStack.[[AsyncDisposableState]] is disposed, throw a ReferenceError exception.
        if async_disposable_stack.async_disposable_state() == AsyncDisposableState::Disposed {
            return vm.throw_completion(
                ErrorKind::ReferenceError,
                ErrorType::AsyncDisposableStackAlreadyDisposed,
                &[],
            );
        }

        // 4. If IsCallable(onDisposeAsync) is false, throw a TypeError exception.
        if !on_dispose_async.is_function() {
            return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAFunction, &[&on_dispose_async]);
        }

        // 5. Let closure be a new Abstract Closure with no parameters that captures value and onDisposeAsync and performs the following steps when called:
        // 6. Let func be CreateBuiltinFunction(closure, 0, "", « »).
        let func = NativeFunction::create_anonymous_closure(
            vm,
            DisposeAdoptedAsync {
                value,
                on_dispose_async: on_dispose_async.as_function(),
            },
            0,
        );

        // 7. Perform ! AddDisposableResource(asyncDisposableStack.[[DisposableResourceStack]], undefined, async-dispose, func).
        async_disposable_stack
            .disposable_resource_stack()
            .add_disposable_resource(
                vm,
                Value::UNDEFINED,
                InitializeBindingHint::AsyncDispose,
                Some(func.as_function_object_gc()),
            )
            .must();

        // 8. Return value.
        Ok(value)
    }

    // https://tc39.es/ecma262/#sec-asyncdisposablestack.prototype.defer
    fn defer(vm: &Vm) -> ThrowCompletionOr<Value> {
        let on_dispose_async = vm.argument(0);

        // 1. Let asyncDisposableStack be the this value.
        // 2. Perform ? RequireInternalSlot(asyncDisposableStack, [[AsyncDisposableState]]).
        let async_disposable_stack = typed_this_object::<AsyncDisposableStack>(vm, DISPLAY_NAME)?;

        // 3. If asyncDisposableStack.[[AsyncDisposableState]] is disposed, throw a ReferenceError exception.
        if async_disposable_stack.async_disposable_state() == AsyncDisposableState::Disposed {
            return vm.throw_completion(
                ErrorKind::ReferenceError,
                ErrorType::AsyncDisposableStackAlreadyDisposed,
                &[],
            );
        }

        // 4. If IsCallable(onDisposeAsync) is false, throw a TypeError exception.
        if !on_dispose_async.is_function() {
            return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAFunction, &[&on_dispose_async]);
        }

        // 5. Perform ! AddDisposableResource(asyncDisposableStack.[[DisposableResourceStack]], undefined, async-dispose, onDisposeAsync).
        async_disposable_stack
            .disposable_resource_stack()
            .add_disposable_resource(
                vm,
                Value::UNDEFINED,
                InitializeBindingHint::AsyncDispose,
                Some(on_dispose_async.as_function()),
            )
            .must();

        // 6. Return undefined.
        Ok(Value::UNDEFINED)
    }

    // https://tc39.es/ecma262/#sec-asyncdisposablestack.prototype.disposeAsync
    fn dispose_async(vm: &Vm) -> ThrowCompletionOr<Value> {
        // NB: This async built-in settles its promise through the disposal continuation.
        let realm = current_realm(vm);
        let promise_capability =
            new_promise_capability(vm, Value::from_object(realm.intrinsics().promise_constructor(vm))).must();

        // 1. Let asyncDisposableStack be the this value.
        // 2. Perform ? RequireInternalSlot(asyncDisposableStack, [[AsyncDisposableState]]).
        let async_disposable_stack = try_or_reject!(
            vm,
            promise_capability,
            typed_this_value::<AsyncDisposableStack>(vm, DISPLAY_NAME)
        );

        // 3. If asyncDisposableStack.[[AsyncDisposableState]] is disposed, return undefined.
        if async_disposable_stack.async_disposable_state() == AsyncDisposableState::Disposed {
            promise_capability.call_resolve(vm, Value::UNDEFINED).must();
            return Ok(Value::from_object(promise_capability.promise()));
        }

        // 4. Set asyncDisposableStack.[[AsyncDisposableState]] to disposed.
        async_disposable_stack.set_disposed();

        // 5. Return ? DisposeResources(asyncDisposableStack.[[DisposableResourceStack]], NormalCompletion(undefined)).
        // NB: Only the continuation needs the resource list once the stack is disposed.
        let stack = async_disposable_stack
            .disposable_resource_stack
            .take()
            .expect("the stack was pending");
        continue_dispose_resources(vm, stack, promise_capability, Completion::normal(Value::UNDEFINED));
        Ok(Value::from_object(promise_capability.promise()))
    }

    // 12.4.3.4 get AsyncDisposableStack.prototype.disposed, https://tc39.es/proposal-explicit-resource-management/#sec-get-asyncdisposablestack.prototype.disposed
    fn disposed_getter(vm: &Vm) -> ThrowCompletionOr<Value> {
        // 1. Let asyncDisposableStack be the this value.
        // 2. Perform ? RequireInternalSlot(asyncDisposableStack, [[AsyncDisposableState]]).
        let async_disposable_stack = typed_this_object::<AsyncDisposableStack>(vm, DISPLAY_NAME)?;

        // 3. If asyncDisposableStack.[[AsyncDisposableState]] is disposed, return true.
        // 4. Otherwise, return false.
        Ok(Value::from_bool(
            async_disposable_stack.async_disposable_state() == AsyncDisposableState::Disposed,
        ))
    }

    // https://tc39.es/ecma262/#sec-asyncdisposablestack.prototype.move
    fn move_(vm: &Vm) -> ThrowCompletionOr<Value> {
        let realm = current_realm(vm);

        // 1. Let asyncDisposableStack be the this value.
        // 2. Perform ? RequireInternalSlot(asyncDisposableStack, [[AsyncDisposableState]]).
        let async_disposable_stack = typed_this_object::<AsyncDisposableStack>(vm, DISPLAY_NAME)?;

        // 3. If asyncDisposableStack.[[AsyncDisposableState]] is disposed, throw a ReferenceError exception.
        if async_disposable_stack.async_disposable_state() == AsyncDisposableState::Disposed {
            return vm.throw_completion(
                ErrorKind::ReferenceError,
                ErrorType::AsyncDisposableStackAlreadyDisposed,
                &[],
            );
        }

        // 4. Let newAsyncDisposableStack be OrdinaryObjectCreate(%AsyncDisposableStack.prototype%, « [[AsyncDisposableState]], [[DisposableResourceStack]] »).
        // 5. Set newAsyncDisposableStack.[[AsyncDisposableState]] to pending.
        // 6. Set newAsyncDisposableStack.[[DisposableResourceStack]] to asyncDisposableStack.[[DisposableResourceStack]].
        let prototype = realm.intrinsics().async_disposable_stack_prototype(vm);
        let new_async_disposable_stack = realm.create_object(vm, |defer_gc| {
            AsyncDisposableStack::new(
                defer_gc,
                vm,
                realm,
                prototype,
                async_disposable_stack.disposable_resource_stack(),
            )
        });

        // 7. Set asyncDisposableStack.[[DisposableResourceStack]] to a new empty List.
        async_disposable_stack
            .disposable_resource_stack
            .set(Some(DisposableResourceStack::create(vm)));

        // 8. Set asyncDisposableStack.[[AsyncDisposableState]] to disposed.
        async_disposable_stack.set_disposed();

        // 9. Return newAsyncDisposableStack.
        Ok(Value::from_object(new_async_disposable_stack))
    }

    // https://tc39.es/ecma262/#sec-asyncdisposablestack.prototype.use
    fn use_(vm: &Vm) -> ThrowCompletionOr<Value> {
        let value = vm.argument(0);

        // 1. Let asyncDisposableStack be the this value.
        // 2. Perform ? RequireInternalSlot(asyncDisposableStack, [[AsyncDisposableState]]).
        let async_disposable_stack = typed_this_object::<AsyncDisposableStack>(vm, DISPLAY_NAME)?;

        // 3. If asyncDisposableStack.[[AsyncDisposableState]] is disposed, throw a ReferenceError exception.
        if async_disposable_stack.async_disposable_state() == AsyncDisposableState::Disposed {
            return vm.throw_completion(
                ErrorKind::ReferenceError,
                ErrorType::AsyncDisposableStackAlreadyDisposed,
                &[],
            );
        }

        // 4. Perform ? AddDisposableResource(asyncDisposableStack.[[DisposableResourceStack]], value, async-dispose).
        async_disposable_stack
            .disposable_resource_stack()
            .add_disposable_resource(vm, value, InitializeBindingHint::AsyncDispose, None)?;

        // 5. Return value.
        Ok(value)
    }
}

/// Performs the next step of the DisposeResources of AsyncDisposableStack.prototype.disposeAsync(), given the completion
/// of the Await that the previous step performed, and settles the promise of disposeAsync() once DisposeResources is done.
fn continue_dispose_resources(
    vm: &Vm,
    stack: Gc<DisposableResourceStack>,
    promise_capability: Gc<PromiseCapability>,
    await_completion: Completion,
) {
    let value = match stack.async_dispose_resources_step(vm, Completion::normal(Value::UNDEFINED), await_completion) {
        Ok(AsyncDisposeResourcesStep::Await(value)) => value,
        Ok(AsyncDisposeResourcesStep::Done) => {
            promise_capability.call_resolve(vm, Value::UNDEFINED).must();
            return;
        }
        Err(throw) => {
            promise_capability.call_reject(vm, throw.value()).must();
            return;
        }
    };

    // Await ( value ), https://tc39.es/ecma262/#await
    let realm = current_realm(vm);

    // 2. Let promise be ? PromiseResolve(%Promise%, value).
    let promise = match intrinsic_promise_resolve(vm, realm, value) {
        Ok(promise) => promise,
        Err(throw) => {
            // NB: The Await throws, so the next step continues with its throw completion.
            continue_dispose_resources(vm, stack, promise_capability, throw.into());
            return;
        }
    };

    // 3. Let fulfilledClosure be a new Abstract Closure with parameters (v) that captures asyncContext and performs the
    //    following steps when called:
    // 4. Let onFulfilled be CreateBuiltinFunction(fulfilledClosure, 1, "", « »).
    let on_fulfilled = NativeFunction::create_anonymous_closure(
        vm,
        DisposeAwaited {
            stack,
            promise_capability,
        },
        1,
    );

    // 5. Let rejectedClosure be a new Abstract Closure with parameters (reason) that captures asyncContext and performs
    //    the following steps when called:
    // 6. Let onRejected be CreateBuiltinFunction(rejectedClosure, 1, "", « »).
    let on_rejected = NativeFunction::create_anonymous_closure(
        vm,
        DisposeRejected {
            stack,
            promise_capability,
        },
        1,
    );

    // 7. Perform PerformPromiseThen(promise, onFulfilled, onRejected).
    promise.perform_then(
        vm,
        Value::from_object(on_fulfilled),
        Value::from_object(on_rejected),
        None,
    );
}

/// AsyncDisposableStack: await fulfilled
#[derive(Trace, Snapshot)]
pub(crate) struct DisposeAwaited {
    #[snapshot("disposeCapability")]
    stack: Gc<DisposableResourceStack>,
    #[snapshot("promiseCapability")]
    promise_capability: Gc<PromiseCapability>,
}

impl NativeClosure for DisposeAwaited {
    fn call(&self, vm: &Vm) -> ThrowCompletionOr<Value> {
        let Self {
            stack,
            promise_capability,
        } = *self;
        // d. Resume the suspended evaluation of asyncContext using NormalCompletion(v) as the result of the
        //    operation that suspended it.
        continue_dispose_resources(vm, stack, promise_capability, Completion::normal(vm.argument(0)));

        // f. Return undefined.
        Ok(Value::UNDEFINED)
    }
}

/// AsyncDisposableStack: await rejected
#[derive(Trace, Snapshot)]
pub(crate) struct DisposeRejected {
    #[snapshot("disposeCapability")]
    stack: Gc<DisposableResourceStack>,
    #[snapshot("promiseCapability")]
    promise_capability: Gc<PromiseCapability>,
}

impl NativeClosure for DisposeRejected {
    fn call(&self, vm: &Vm) -> ThrowCompletionOr<Value> {
        let Self {
            stack,
            promise_capability,
        } = *self;
        // d. Resume the suspended evaluation of asyncContext using ThrowCompletion(reason) as the result of the
        //    operation that suspended it.
        continue_dispose_resources(
            vm,
            stack,
            promise_capability,
            Completion::new(CompletionType::Throw, vm.argument(0)),
        );

        // f. Return undefined.
        Ok(Value::UNDEFINED)
    }
}

/// AsyncDisposableStack.prototype.adopt: closure
#[derive(Trace, Snapshot)]
pub(crate) struct DisposeAdoptedAsync {
    #[snapshot("value")]
    value: Value,
    #[snapshot("onDisposeAsync")]
    on_dispose_async: Gc<FunctionObject>,
}

impl NativeClosure for DisposeAdoptedAsync {
    fn call(&self, vm: &Vm) -> ThrowCompletionOr<Value> {
        let Self {
            value,
            on_dispose_async,
        } = *self;
        // a. Return ? Call(onDisposeAsync, undefined, « value »).
        call_function_object(vm, on_dispose_async, Value::UNDEFINED, &[value])
    }
}
