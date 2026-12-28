/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::object::Object;
use crate::layout::value::Value;
use crate::runtime::async_generator::{AsyncGenerator, AsyncGeneratorState};
use crate::runtime::completion::{Completion, CompletionType, Must, ThrowCompletionOr};
use crate::runtime::error::ErrorKind;
use crate::runtime::error_types::ErrorType;
use crate::runtime::iterator::create_iterator_result_object;
use crate::runtime::native_function::raw_native;
use crate::runtime::object::define_prototype;
use crate::runtime::promise_capability::{IntrinsicPromiseCapability, try_or_reject};
use crate::runtime::property_attributes::Attribute;
use crate::runtime::realm::Realm;
use crate::runtime::static_properties::{intrinsic, method, static_property_table, string};

define_prototype!(AsyncGeneratorPrototype, prototype: |_, realm| realm.intrinsics().async_iterator_prototype());

// 27.6.3.3 AsyncGeneratorValidate ( generator, generatorBrand ), https://tc39.es/ecma262/#sec-asyncgeneratorvalidate
fn async_generator_validate(
    vm: &Vm,
    generator: Value,
    generator_brand: Option<&str>,
) -> ThrowCompletionOr<Gc<AsyncGenerator>> {
    // 1. Perform ? RequireInternalSlot(generator, [[AsyncGeneratorContext]]).
    // 2. Perform ? RequireInternalSlot(generator, [[AsyncGeneratorState]]).
    // 3. Perform ? RequireInternalSlot(generator, [[AsyncGeneratorQueue]]).
    let async_generator = generator
        .is_object()
        .then(|| generator.as_object().downcast::<AsyncGenerator>())
        .flatten();
    let Some(async_generator) = async_generator else {
        return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAnObjectOfType, &[&"AsyncGenerator"]);
    };

    // 4. If generator.[[GeneratorBrand]] is not generatorBrand, throw a TypeError exception.
    if async_generator.generator_brand() != generator_brand {
        return vm.throw_completion(
            ErrorKind::TypeError,
            ErrorType::GeneratorBrandMismatch,
            &[
                &async_generator.generator_brand().unwrap_or("emp"),
                &generator_brand.unwrap_or("emp"),
            ],
        );
    }

    // 5. Return unused.
    Ok(async_generator)
}

impl AsyncGeneratorPrototype {
    // 27.6.1 Properties of the AsyncGenerator Prototype Object, https://tc39.es/ecma262/#sec-properties-of-asyncgenerator-prototype
    fn initialize(object: &Object, vm: &Vm, _realm: Gc<Realm>) {
        object.define_static_properties(
            vm,
            static_property_table!([
                method("next", raw_native!(AsyncGeneratorPrototype::next), 1),
                method("return", raw_native!(AsyncGeneratorPrototype::return_), 1),
                method("throw", raw_native!(AsyncGeneratorPrototype::throw_), 1),
                // 27.6.1.1 AsyncGenerator.prototype.constructor, https://tc39.es/ecma262/#sec-asyncgenerator-prototype-constructor
                intrinsic("constructor", |vm, realm| Value::from_object(
                    realm.intrinsics().async_generator_function_prototype(vm)
                ))
                .with_attributes(Attribute::CONFIGURABLE),
                // 27.6.1.5 AsyncGenerator.prototype [ @@toStringTag ], https://tc39.es/ecma262/#sec-asyncgenerator-prototype-tostringtag
                string("@@toStringTag", "AsyncGenerator"),
            ]),
        );
    }

    // 27.6.1.2 AsyncGenerator.prototype.next ( value ), https://tc39.es/ecma262/#sec-asyncgenerator-prototype-next
    fn next(vm: &Vm) -> ThrowCompletionOr<Value> {
        let realm = vm.current_realm().expect("there is a current realm");

        // 1. Let generator be the this value.
        let generator_this_value = vm.this_value();

        // 2. Let promiseCapability be ! NewPromiseCapability(%Promise%).
        let promise_capability = IntrinsicPromiseCapability::new(vm, realm);

        // 3. Let result be Completion(AsyncGeneratorValidate(generator, empty)).
        // 4. IfAbruptRejectPromise(result, promiseCapability).
        let generator = try_or_reject!(
            vm,
            promise_capability,
            async_generator_validate(vm, generator_this_value, None)
        );

        // 5. Let state be generator.[[AsyncGeneratorState]].
        let state = generator.async_generator_state();

        // 6. If state is completed, then
        if state == AsyncGeneratorState::Completed {
            // a. Let iteratorResult be CreateIterResultObject(undefined, true).
            let iterator_result = create_iterator_result_object(vm, realm, Value::UNDEFINED, true);

            // b. Perform ! Call(promiseCapability.[[Resolve]], undefined, « iteratorResult »).
            promise_capability
                .call_resolve(vm, Value::from_object(iterator_result))
                .must();

            // c. Return promiseCapability.[[Promise]].
            return Ok(Value::from_object(promise_capability.promise()));
        }

        // 7. Let completion be NormalCompletion(value).
        let completion = Completion::normal(vm.argument(0));

        // 8. Perform AsyncGeneratorEnqueue(generator, completion, promiseCapability).
        generator.async_generator_enqueue(vm, completion, promise_capability);

        // 9. If state is either suspendedStart or suspendedYield, then
        if state == AsyncGeneratorState::SuspendedStart || state == AsyncGeneratorState::SuspendedYield {
            // a. Perform AsyncGeneratorResume(generator, completion).
            try_or_reject!(vm, promise_capability, generator.resume(vm, completion));
        }
        // 10. Else,
        else {
            // a. Assert: state is either executing or draining-queue.
            assert!(state == AsyncGeneratorState::Executing || state == AsyncGeneratorState::DrainingQueue);
        }

        // 11. Return promiseCapability.[[Promise]].
        Ok(Value::from_object(promise_capability.promise()))
    }

    // 27.9.1.3 %AsyncGeneratorPrototype%.return ( value ), https://tc39.es/ecma262/#sec-asyncgenerator-prototype-return
    fn return_(vm: &Vm) -> ThrowCompletionOr<Value> {
        let realm = vm.current_realm().expect("there is a current realm");

        // 1. Let gen be the this value.
        let generator_this_value = vm.this_value();

        // 2. Let promiseCapability be ! NewPromiseCapability(%Promise%).
        let promise_capability = IntrinsicPromiseCapability::new(vm, realm);

        // 3. Let result be Completion(AsyncGeneratorValidate(gen, empty)).
        // 4. IfAbruptRejectPromise(result, promiseCapability).
        let generator = try_or_reject!(
            vm,
            promise_capability,
            async_generator_validate(vm, generator_this_value, None)
        );

        // 5. Let completion be ReturnCompletion(value).
        let completion = Completion::new(CompletionType::Return, vm.argument(0));

        // 6. Perform AsyncGeneratorEnqueue(gen, completion, promiseCapability).
        generator.async_generator_enqueue(vm, completion, promise_capability);

        // 7. Let state be gen.[[AsyncGeneratorState]].
        let state = generator.async_generator_state();

        // 8. If state is either suspended-start or completed, then
        if state == AsyncGeneratorState::SuspendedStart || state == AsyncGeneratorState::Completed {
            // a. Set gen.[[AsyncGeneratorState]] to draining-queue.
            generator.set_async_generator_state(AsyncGeneratorState::DrainingQueue);
            // NB: The body can no longer be started, so its context is never resumed.
            generator.discard_execution_context();

            // b. Perform AsyncGeneratorAwaitReturn(gen).
            generator.await_return(vm);
        }
        // 9. Else if state is suspended-yield, then
        else if state == AsyncGeneratorState::SuspendedYield {
            // a. Perform AsyncGeneratorResume(gen, completion).
            try_or_reject!(vm, promise_capability, generator.resume(vm, completion));
        }
        // 10. Else,
        else {
            // a. Assert: state is either executing or draining-queue.
            assert!(state == AsyncGeneratorState::Executing || state == AsyncGeneratorState::DrainingQueue);
        }

        // 11. Return promiseCapability.[[Promise]].
        Ok(Value::from_object(promise_capability.promise()))
    }

    // 27.6.1.4 AsyncGenerator.prototype.throw ( exception ), https://tc39.es/ecma262/#sec-asyncgenerator-prototype-throw
    fn throw_(vm: &Vm) -> ThrowCompletionOr<Value> {
        let realm = vm.current_realm().expect("there is a current realm");

        let exception = vm.argument(0);

        // 1. Let generator be the this value.
        let generator_this_value = vm.this_value();

        // 2. Let promiseCapability be ! NewPromiseCapability(%Promise%).
        let promise_capability = IntrinsicPromiseCapability::new(vm, realm);

        // 3. Let result be Completion(AsyncGeneratorValidate(generator, empty)).
        // 4. IfAbruptRejectPromise(result, promiseCapability).
        let generator = try_or_reject!(
            vm,
            promise_capability,
            async_generator_validate(vm, generator_this_value, None)
        );

        // 5. Let state be generator.[[AsyncGeneratorState]].
        let mut state = generator.async_generator_state();

        // 6. If state is suspendedStart, then
        if state == AsyncGeneratorState::SuspendedStart {
            // a. Set generator.[[AsyncGeneratorState]] to completed.
            generator.set_async_generator_state(AsyncGeneratorState::Completed);
            // NB: The body can no longer be started, so its context is never resumed.
            generator.discard_execution_context();

            // b. Set state to completed.
            state = AsyncGeneratorState::Completed;
        }

        // 7. If state is completed, then
        if state == AsyncGeneratorState::Completed {
            // a. Perform ! Call(promiseCapability.[[Reject]], undefined, « exception »).
            promise_capability.call_reject(vm, exception).must();

            // b. Return promiseCapability.[[Promise]].
            return Ok(Value::from_object(promise_capability.promise()));
        }

        // 8. Let completion be ThrowCompletion(exception).
        crate::embedding::completion::log_exception_if_enabled(vm, exception);
        let completion = Completion::new(CompletionType::Throw, exception);

        // 9. Perform AsyncGeneratorEnqueue(generator, completion, promiseCapability).
        generator.async_generator_enqueue(vm, completion, promise_capability);

        // 10. If state is suspendedYield, then
        if state == AsyncGeneratorState::SuspendedYield {
            // a. Perform AsyncGeneratorResume(generator, completion).
            try_or_reject!(vm, promise_capability, generator.resume(vm, completion));
        }
        // 11. Else,
        else {
            // a. Assert: state is either executing or draining-queue.
            assert!(state == AsyncGeneratorState::Executing || state == AsyncGeneratorState::DrainingQueue);
        }

        // 12. Return promiseCapability.[[Promise]].
        Ok(Value::from_object(promise_capability.promise()))
    }
}
