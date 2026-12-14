/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use ak::Utf16FlyString;

use crate::bytecode::property_access::Strict;
use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::value::Value;
use crate::runtime::completion::ThrowCompletionOr;
use crate::runtime::declarative_environment::DeclarativeEnvironment;
use crate::runtime::environment::{Environment, InitializeBindingHint};
use crate::runtime::environment_coordinate::EnvironmentCoordinate;
use crate::runtime::error::ErrorKind;
use crate::runtime::error_types::ErrorType;
use crate::runtime::object::ShouldThrowExceptions;
use crate::runtime::property_key::PropertyKey;

/// The base of a reference with an environment coordinate, which is an index into its bindings.
fn declarative_environment_with_coordinate(base: &Gc<Environment>) -> &DeclarativeEnvironment {
    base.as_declarative_environment()
        .expect("only declarative environments report binding coordinates")
}

// 6.2.4 The Reference Record Specification Type, https://tc39.es/ecma262/#sec-reference-record-specification-type
/// Property accesses have instructions of their own, so the [[Base]] is never an ECMAScript language value.
pub struct Reference {
    /// The [[Base]], which is None if it is unresolvable.
    base: Option<Gc<Environment>>,
    name: Utf16FlyString,
    strict: Strict,
    environment_coordinate: Option<EnvironmentCoordinate>,
}

impl Reference {
    pub fn new(
        base: Option<Gc<Environment>>,
        name: Utf16FlyString,
        strict: Strict,
        environment_coordinate: Option<EnvironmentCoordinate>,
    ) -> Self {
        Self {
            base,
            name,
            strict,
            environment_coordinate,
        }
    }

    pub fn base_environment(&self) -> Gc<Environment> {
        self.base.expect("a resolvable reference has a base environment")
    }

    pub fn name(&self) -> &Utf16FlyString {
        &self.name
    }

    // 6.2.4.2 IsUnresolvableReference ( V ), https://tc39.es/ecma262/#sec-isunresolvablereference
    pub fn is_unresolvable(&self) -> bool {
        self.base.is_none()
    }

    pub fn environment_coordinate(&self) -> Option<EnvironmentCoordinate> {
        self.environment_coordinate
    }

    // 6.2.4.6 PutValue ( V, W ), https://tc39.es/ecma262/#sec-putvalue
    pub fn put_value(&self, vm: &Vm, value: Value) -> ThrowCompletionOr<()> {
        // 1. ReturnIfAbrupt(V).
        // 2. ReturnIfAbrupt(W).

        // 3. If V is not a Reference Record, throw a ReferenceError exception.
        // NB: The bytecode generator emits the throw.

        // 4. If IsUnresolvableReference(V) is true, then
        let Some(base) = self.base else {
            // a. If V.[[Strict]] is true, throw a ReferenceError exception.
            // AD-HOC: Other engines store the value if the global object has the property by then. Microsoft Entra
            //         relies on that: https://github.com/LadybirdBrowser/ladybird/issues/17687
            //         A broader change to the spec is proposed, but not agreed on yet:
            //         https://github.com/tc39/ecma262/pull/2205
            if self.strict == Strict::Yes {
                let global_object_record = vm
                    .current_realm()
                    .expect("a value is put in a realm")
                    .global_environment()
                    .object_record();
                return global_object_record.set_mutable_binding(vm, &self.name, value, true);
            }

            // b. Let globalObj be GetGlobalObject().
            let global_object = vm.get_global_object();

            // c. Perform ? Set(globalObj, V.[[ReferencedName]], W, false).
            global_object.set(
                vm,
                &PropertyKey::from(self.name.clone()),
                value,
                ShouldThrowExceptions::No,
            )?;

            // Return unused.
            return Ok(());
        };

        // 5. If IsPropertyReference(V) is true, then
        // NB: Property accesses have instructions of their own, so V is not a property reference here.

        // 6. Else,
        // a. Let base be V.[[Base]].
        // b. Assert: base is an Environment Record.
        // c. Return ? base.SetMutableBinding(V.[[ReferencedName]], W, V.[[Strict]]) (see 9.1).
        if let Some(environment_coordinate) = self.environment_coordinate {
            return declarative_environment_with_coordinate(&base).set_mutable_binding_direct(
                vm,
                environment_coordinate.index as usize,
                value,
                self.strict == Strict::Yes,
            );
        }
        base.set_mutable_binding(vm, &self.name, value, self.strict == Strict::Yes)
    }

    // 6.2.4.5 GetValue ( V ), https://tc39.es/ecma262/#sec-getvalue
    pub fn get_value(&self, vm: &Vm) -> ThrowCompletionOr<Value> {
        // 1. ReturnIfAbrupt(V).
        // 2. If V is not a Reference Record, return V.

        // 3. If IsUnresolvableReference(V) is true, throw a ReferenceError exception.
        let Some(base) = self.base else {
            return vm.throw_completion(ErrorKind::ReferenceError, ErrorType::UnknownIdentifier, &[&self.name]);
        };

        // 4. If IsPropertyReference(V) is true, then
        // NB: Property accesses have instructions of their own, so V is not a property reference here.

        // 5. Else,
        // a. Let base be V.[[Base]].
        // b. Assert: base is an Environment Record.
        // c. Return ? base.GetBindingValue(V.[[ReferencedName]], V.[[Strict]]) (see 9.1).
        if let Some(environment_coordinate) = self.environment_coordinate {
            return declarative_environment_with_coordinate(&base)
                .get_binding_value_direct(vm, environment_coordinate.index as usize);
        }
        base.get_binding_value(vm, &self.name, self.strict == Strict::Yes)
    }

    // 13.5.1.2 Runtime Semantics: Evaluation, https://tc39.es/ecma262/#sec-delete-operator-runtime-semantics-evaluation
    pub fn delete_(&self, vm: &Vm) -> ThrowCompletionOr<bool> {
        // 13.5.1.2 Runtime Semantics: Evaluation, https://tc39.es/ecma262/#sec-delete-operator-runtime-semantics-evaluation
        // UnaryExpression : delete UnaryExpression

        // NOTE: The following steps have already been evaluated by the time we get here:
        // 1. Let ref be the result of evaluating UnaryExpression.
        // 2. ReturnIfAbrupt(ref).
        // 3. If ref is not a Reference Record, return true.

        // 4. If IsUnresolvableReference(ref) is true, then
        let Some(base) = self.base else {
            // a. Assert: ref.[[Strict]] is false.
            assert!(self.strict == Strict::No);

            // b. Return true.
            return Ok(true);
        };

        // 5. If IsPropertyReference(ref) is true, then
        // NB: The DeleteById and DeleteByValue instructions perform these steps.

        // 6. Else,
        // a. Let base be ref.[[Base]].
        // b. Assert: base is an Environment Record.
        // c. Return ? base.DeleteBinding(ref.[[ReferencedName]]).
        base.delete_binding(vm, &self.name)
    }

    // 6.2.4.8 InitializeReferencedBinding ( V, W ), https://tc39.es/ecma262/#sec-initializereferencedbinding
    pub fn initialize_referenced_binding(&self, vm: &Vm, value: Value) -> ThrowCompletionOr<()> {
        // 1. Assert: IsUnresolvableReference(V) is false.
        // 2. Let base be V.[[Base]].
        // 3. Assert: base is an Environment Record.
        let base = self.base_environment();

        // 4. Return ? base.InitializeBinding(V.[[ReferencedName]], W).
        base.initialize_binding(vm, &self.name, value, InitializeBindingHint::Normal)
    }
}
