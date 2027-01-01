/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libjs_abi::Builtin;

use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::object::Object;
use crate::layout::value::Value;
use crate::runtime::completion::{Completion, CompletionType, Throw, ThrowCompletionOr};
use crate::runtime::generator_object::{GeneratorBrand, GeneratorObject, IterationResult};
use crate::runtime::iterator::create_iterator_result_object;
use crate::runtime::native_function::raw_native;
use crate::runtime::object::define_prototype;
use crate::runtime::property_attributes::Attribute;
use crate::runtime::prototype_object::typed_this_object;
use crate::runtime::realm::Realm;
use crate::runtime::static_properties::{intrinsic, method, static_property_table, string};

// 27.5.1 Properties of the Generator Prototype Object, https://tc39.es/ecma262/#sec-properties-of-generator-prototype
define_prototype!(GeneratorPrototype, prototype: |vm, realm| realm.intrinsics().iterator_prototype(vm));

const DISPLAY_NAME: &str = "Generator";

impl GeneratorPrototype {
    fn initialize(object: &Object, vm: &Vm, _realm: Gc<Realm>) {
        object.define_static_properties(
            vm,
            static_property_table!([
                method("next", raw_native!(GeneratorPrototype::next), 1).with_builtin(Builtin::GeneratorPrototypeNext),
                method("return", raw_native!(GeneratorPrototype::return_), 1),
                method("throw", raw_native!(GeneratorPrototype::throw_), 1),
                // 27.5.1.1 Generator.prototype.constructor, https://tc39.es/ecma262/#sec-generator.prototype.constructor
                intrinsic("constructor", |vm, realm| Value::from_object(
                    realm.intrinsics().generator_function_prototype(vm)
                ))
                .with_attributes(Attribute::CONFIGURABLE),
                // 27.5.1.5 Generator.prototype [ @@toStringTag ], https://tc39.es/ecma262/#sec-generator.prototype-@@tostringtag
                string("@@toStringTag", "Generator"),
            ]),
        );
    }

    // 27.5.1.2 Generator.prototype.next ( value ), https://tc39.es/ecma262/#sec-generator.prototype.next
    fn next(vm: &Vm) -> ThrowCompletionOr<Value> {
        // 1. Return ? GeneratorResume(this value, value, empty).
        let generator_object = typed_this_object::<GeneratorObject>(vm, DISPLAY_NAME)?;
        let iteration_result = generator_object.resume(vm, vm.argument(0), GeneratorBrand::Empty)?;
        Ok(generator_resume_result_to_value(
            vm,
            &generator_object,
            iteration_result,
        ))
    }

    // 27.5.1.3 Generator.prototype.return ( value ), https://tc39.es/ecma262/#sec-generator.prototype.return
    fn return_(vm: &Vm) -> ThrowCompletionOr<Value> {
        // 1. Let g be the this value.
        let generator_object = typed_this_object::<GeneratorObject>(vm, DISPLAY_NAME)?;

        // 2. Let C be Completion Record { [[Type]]: return, [[Value]]: value, [[Target]]: empty }.
        let completion = Completion::new(CompletionType::Return, vm.argument(0));

        // 3. Return ? GeneratorResumeAbrupt(g, C, empty).
        let iteration_result = generator_object.resume_abrupt(vm, completion, GeneratorBrand::Empty)?;
        Ok(generator_resume_result_to_value(
            vm,
            &generator_object,
            iteration_result,
        ))
    }

    // 27.5.1.4 Generator.prototype.throw ( exception ), https://tc39.es/ecma262/#sec-generator.prototype.throw
    fn throw_(vm: &Vm) -> ThrowCompletionOr<Value> {
        // 1. Let g be the this value.
        let generator_object = typed_this_object::<GeneratorObject>(vm, DISPLAY_NAME)?;

        // 2. Let C be ThrowCompletion(exception).
        crate::embedding::completion::log_exception_if_enabled(vm, vm.argument(0));
        let completion = Completion::from(Throw::new(vm.argument(0)));

        // 3. Return ? GeneratorResumeAbrupt(g, C, empty).
        let iteration_result = generator_object.resume_abrupt(vm, completion, GeneratorBrand::Empty)?;
        Ok(generator_resume_result_to_value(
            vm,
            &generator_object,
            iteration_result,
        ))
    }
}

fn generator_resume_result_to_value(
    vm: &Vm,
    generator_object: &GeneratorObject,
    iteration_result: IterationResult,
) -> Value {
    if iteration_result.value_is_iterator_result {
        assert!(iteration_result.value.is_object());
        return iteration_result.value;
    }
    // NB: Yield makes its result object in the generator's context. Only the result of a completed generator comes from
    //     the context that resumed it.
    let realm = if iteration_result.done {
        vm.current_realm()
    } else {
        generator_object.realm_of_context()
    }
    .expect("a generator is resumed in an execution context with a realm");
    Value::from_object(create_iterator_result_object(
        vm,
        realm,
        iteration_result.value,
        iteration_result.done,
    ))
}
