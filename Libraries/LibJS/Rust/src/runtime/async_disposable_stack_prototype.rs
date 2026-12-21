/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use ak::Utf16FlyString;
use libgc_api::Trace;

use crate::gc::class::{GcCell, define_cell};
use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::object::Object;
use crate::layout::value::Value;
use crate::runtime::abstract_operations::call_function_object;
use crate::runtime::async_disposable_stack::{AsyncDisposableStack, AsyncDisposableState};
use crate::runtime::common_property_names::NAMES;
use crate::runtime::completion::{Completion, CompletionType, Must, ThrowCompletionOr};
use crate::runtime::disposable_resource_stack::{AsyncDisposeResourcesStep, DisposableResourceStack};
use crate::runtime::environment::InitializeBindingHint;
use crate::runtime::error::ErrorKind;
use crate::runtime::error_types::ErrorType;
use crate::runtime::function_object::FunctionObject;
use crate::runtime::native_function::{NativeFunction, raw_native};
use crate::runtime::object::{MayInterfereWithIndexedPropertyAccess, ORDINARY_OBJECT_METHODS, define_object_class};
use crate::runtime::primitive_string::PrimitiveString;
use crate::runtime::promise::{Promise, promise_resolve};
use crate::runtime::promise_capability::{PromiseCapability, new_promise_capability, try_or_reject};
use crate::runtime::property_attributes::{Attribute, PropertyAttributes};
use crate::runtime::property_key::PropertyKey;
use crate::runtime::prototype_object::{typed_this_object, typed_this_value};
use crate::runtime::realm::Realm;

#[repr(C)]
#[derive(Trace)]
pub struct AsyncDisposableStackPrototype {
    base: Object,
}

define_object_class!(AsyncDisposableStackPrototype, extends: [Object], methods: {
    initialize: AsyncDisposableStackPrototype::initialize,
    ..ORDINARY_OBJECT_METHODS
});

const DISPLAY_NAME: &str = "AsyncDisposableStack";

fn current_realm(vm: &Vm) -> Gc<Realm> {
    vm.current_realm()
        .expect("a built-in function runs in an execution context with a realm")
}

impl AsyncDisposableStackPrototype {
    pub fn create(vm: &Vm, realm: Gc<Realm>) -> Gc<AsyncDisposableStackPrototype> {
        realm.create_prototype_object(vm, |_| AsyncDisposableStackPrototype {
            base: Object::new_with_prototype(
                vm,
                Self::CLASS,
                realm,
                Some(realm.object_prototype()),
                MayInterfereWithIndexedPropertyAccess::No,
            ),
        })
    }

    fn initialize(object: &Object, vm: &Vm, realm: Gc<Realm>) {
        let names = &NAMES;
        let attr = PropertyAttributes::new(Attribute::WRITABLE | Attribute::CONFIGURABLE);
        let define = |property_key: &PropertyKey, function, length| {
            object.define_native_function(vm, realm, property_key, function, length, attr, None);
        };
        define(&names.adopt, raw_native!(AsyncDisposableStackPrototype::adopt), 2);
        define(&names.defer, raw_native!(AsyncDisposableStackPrototype::defer), 1);
        define(
            &names.disposeAsync,
            raw_native!(AsyncDisposableStackPrototype::dispose_async),
            0,
        );
        object.define_native_accessor(
            vm,
            realm,
            &names.disposed,
            raw_native!(AsyncDisposableStackPrototype::disposed_getter),
            None,
            attr,
        );
        define(&names.move_, raw_native!(AsyncDisposableStackPrototype::move_), 0);
        define(&names.use_, raw_native!(AsyncDisposableStackPrototype::use_), 1);

        // 12.4.3.7 AsyncDisposableStack.prototype [ @@asyncDispose ] (), https://tc39.es/proposal-explicit-resource-management/#sec-asyncdisposablestack.prototype-@@asyncDispose
        object.define_direct_property(
            vm,
            &PropertyKey::from(vm.well_known_symbols().async_dispose),
            object.get_without_side_effects(vm, &names.disposeAsync),
            attr,
        );

        // 12.4.3.8 AsyncDisposableStack.prototype [ @@toStringTag ], https://tc39.es/proposal-explicit-resource-management/#sec-asyncdisposablestack.prototype-@@toStringTag
        object.define_direct_property(
            vm,
            &PropertyKey::from(vm.well_known_symbols().to_string_tag),
            Value::from_string(PrimitiveString::create_from_fly_string(
                vm,
                &Utf16FlyString::from_utf8("AsyncDisposableStack"),
            )),
            PropertyAttributes::new(Attribute::CONFIGURABLE),
        );
    }

    // 27.4.3.1 AsyncDisposableStack.prototype.adopt ( value, onDisposeAsync ), https://tc39.es/ecma262/#sec-asyncdisposablestack.prototype.adopt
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
        let closure = |vm: &Vm, &(value, on_dispose_async): &(Value, Gc<FunctionObject>)| {
            // a. Return ? Call(onDisposeAsync, undefined, « value »).
            call_function_object(vm, on_dispose_async, Value::UNDEFINED, &[value])
        };

        // 6. Let func be CreateBuiltinFunction(closure, 0, "", « »).
        let func = NativeFunction::create(
            vm,
            (value, on_dispose_async.as_function()),
            closure,
            0,
            &PropertyKey::from(Utf16FlyString::default()),
            None,
            None,
            None,
        );

        // 7. Perform ! AddDisposableResource(asyncDisposableStack.[[DisposableResourceStack]], undefined, async-dispose, func).
        async_disposable_stack
            .disposable_resource_stack
            .get()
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

    // 27.4.3.3 AsyncDisposableStack.prototype.defer ( onDisposeAsync ), https://tc39.es/ecma262/#sec-asyncdisposablestack.prototype.defer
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
            .disposable_resource_stack
            .get()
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

    // 27.4.3.4 AsyncDisposableStack.prototype.disposeAsync ( ), https://tc39.es/ecma262/#sec-asyncdisposablestack.prototype.disposeAsync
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
        let stack = async_disposable_stack.disposable_resource_stack.get();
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

    // 27.4.3.6 AsyncDisposableStack.prototype.move ( ), https://tc39.es/ecma262/#sec-asyncdisposablestack.prototype.move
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
                async_disposable_stack.disposable_resource_stack.get(),
            )
        });

        // 7. Set asyncDisposableStack.[[DisposableResourceStack]] to a new empty List.
        async_disposable_stack
            .disposable_resource_stack
            .set(DisposableResourceStack::create(vm));

        // 8. Set asyncDisposableStack.[[AsyncDisposableState]] to disposed.
        async_disposable_stack.set_disposed();

        // 9. Return newAsyncDisposableStack.
        Ok(Value::from_object(new_async_disposable_stack))
    }

    // 27.4.3.7 AsyncDisposableStack.prototype.use ( value ), https://tc39.es/ecma262/#sec-asyncdisposablestack.prototype.use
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
            .disposable_resource_stack
            .get()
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
    let promise = match promise_resolve(vm, realm.intrinsics().promise_constructor(vm).upcast(), value) {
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
    let on_fulfilled = NativeFunction::create_anonymous(
        vm,
        (stack, promise_capability),
        |vm, &(stack, promise_capability): &(Gc<DisposableResourceStack>, Gc<PromiseCapability>)| {
            // d. Resume the suspended evaluation of asyncContext using NormalCompletion(v) as the result of the
            //    operation that suspended it.
            continue_dispose_resources(vm, stack, promise_capability, Completion::normal(vm.argument(0)));

            // f. Return undefined.
            Ok(Value::UNDEFINED)
        },
        1,
    );

    // 5. Let rejectedClosure be a new Abstract Closure with parameters (reason) that captures asyncContext and performs
    //    the following steps when called:
    // 6. Let onRejected be CreateBuiltinFunction(rejectedClosure, 1, "", « »).
    let on_rejected = NativeFunction::create_anonymous(
        vm,
        (stack, promise_capability),
        |vm, &(stack, promise_capability): &(Gc<DisposableResourceStack>, Gc<PromiseCapability>)| {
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
        },
        1,
    );

    // 7. Perform PerformPromiseThen(promise, onFulfilled, onRejected).
    promise
        .downcast::<Promise>()
        .expect("PromiseResolve of %Promise% returns a Promise")
        .perform_then(
            vm,
            Value::from_object(on_fulfilled),
            Value::from_object(on_rejected),
            None,
        );
}
