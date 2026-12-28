/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::object::Object;
use crate::layout::value::Value;
use crate::runtime::abstract_operations::ordinary_create_from_constructor_of;
use crate::runtime::completion::ThrowCompletionOr;
use crate::runtime::error::ErrorKind;
use crate::runtime::error_types::ErrorType;
use crate::runtime::finalization_registry::FinalizationRegistry;
use crate::runtime::function_object::FunctionObject;
use crate::runtime::intrinsics::Intrinsics;
use crate::runtime::native_function::{NativeFunction, define_constructor};
use crate::runtime::realm::Realm;
use crate::runtime::static_properties::{length, prototype, static_property_table, string};

define_constructor!(FinalizationRegistryConstructor, FinalizationRegistry, requires_new: "FinalizationRegistry");

impl FinalizationRegistryConstructor {
    fn initialize(object: &Object, vm: &Vm, _realm: Gc<Realm>) {
        object.define_static_properties(
            vm,
            static_property_table!([
                // 26.2.2.1 FinalizationRegistry.prototype, https://tc39.es/ecma262/#sec-finalization-registry.prototype
                prototype(|vm, realm| { Value::from_object(realm.intrinsics().finalization_registry_prototype(vm)) }),
                length(1),
                string("name", "FinalizationRegistry"),
            ]),
        );
    }

    // 26.2.1.1 FinalizationRegistry ( cleanupCallback ), https://tc39.es/ecma262/#sec-finalization-registry-cleanup-callback
    fn construct(function: &NativeFunction, vm: &Vm, new_target: Gc<FunctionObject>) -> ThrowCompletionOr<Gc<Object>> {
        // 1. If NewTarget is undefined, throw a TypeError exception.
        // NB: The call() of define_constructor! does this.

        let realm = vm.current_realm().expect("a constructor runs in a realm");

        // 2. If IsCallable(cleanupCallback) is false, throw a TypeError exception.
        let cleanup_callback = vm.argument(0);
        if !cleanup_callback.is_function() {
            return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAFunction, &[&cleanup_callback]);
        }

        // 3. Let finalizationRegistry be ? OrdinaryCreateFromConstructor(NewTarget, "%FinalizationRegistry.prototype%", « [[Realm]], [[CleanupCallback]], [[Cells]] »).
        // 4. Let fn be the active function object.
        // NOTE: This is not necessary, the active function object is `this`.
        // 5. Set finalizationRegistry.[[Realm]] to fn.[[Realm]].
        // 6. Set finalizationRegistry.[[CleanupCallback]] to HostMakeJobCallback(cleanupCallback).
        // 7. Set finalizationRegistry.[[Cells]] to a new empty List.
        // NOTE: This is done inside FinalizationRegistry instead of here.
        // 8. Return finalizationRegistry.
        let function_realm = function.realm();
        let cleanup_job_callback = vm.host_make_job_callback()(vm, cleanup_callback.as_function());
        let finalization_registry = ordinary_create_from_constructor_of(
            vm,
            realm,
            new_target,
            Intrinsics::finalization_registry_prototype,
            |defer_gc, prototype| {
                FinalizationRegistry::new(defer_gc, vm, function_realm, cleanup_job_callback, prototype)
            },
        )?;
        Ok(finalization_registry.upcast())
    }
}
