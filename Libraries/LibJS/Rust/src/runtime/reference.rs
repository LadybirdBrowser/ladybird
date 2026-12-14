/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use ak::Utf16FlyString;

use crate::bytecode::property_access::Strict;
use crate::gc::visitor::{Trace, Visitor};
use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::value::Value;
use crate::runtime::completion::ThrowCompletionOr;
use crate::runtime::environment::{Environment, InitializeBindingHint};
use crate::runtime::environment_coordinate::EnvironmentCoordinate;
use crate::runtime::error::ErrorKind;
use crate::runtime::error_types::ErrorType;
use crate::runtime::object::ShouldThrowExceptions;
use crate::runtime::property_key::PropertyKey;

/// Mirrors Reference::BaseType.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BaseType {
    Unresolvable,
    Value,
    Environment,
}

// 6.2.4 The Reference Record Specification Type, https://tc39.es/ecma262/#sec-reference-record-specification-type
#[derive(Clone)]
pub struct Reference {
    name: PropertyKey,
    /// The [[Base]] of a reference whose base type is Value.
    base_value: Value,
    base_environment: Option<Gc<Environment>>,
    environment_coordinate: Option<EnvironmentCoordinate>,
    base_type: BaseType,
    strict: Strict,
}

// SAFETY: Visits the base and the name, as Reference::visit_edges does.
unsafe impl Trace for Reference {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        match self.base_type {
            BaseType::Value => self.base_value.trace(visitor),
            BaseType::Environment => self.base_environment.trace(visitor),
            BaseType::Unresolvable => {}
        }
        self.name.trace(visitor);
    }
}

impl Reference {
    pub fn with_base_type(base_type: BaseType, name: PropertyKey, strict: Strict) -> Self {
        Self {
            name,
            base_value: Value::UNDEFINED,
            base_environment: None,
            environment_coordinate: None,
            base_type,
            strict,
        }
    }

    pub fn with_base_value(base: Value, name: PropertyKey, strict: Strict) -> Self {
        Self {
            name,
            base_value: base,
            base_environment: None,
            environment_coordinate: None,
            base_type: BaseType::Value,
            strict,
        }
    }

    pub fn with_base_environment(
        base: Gc<Environment>,
        referenced_name: Utf16FlyString,
        strict: Strict,
        environment_coordinate: Option<EnvironmentCoordinate>,
    ) -> Self {
        Self {
            name: PropertyKey::from(referenced_name),
            base_value: Value::UNDEFINED,
            base_environment: Some(base),
            environment_coordinate,
            base_type: BaseType::Environment,
            strict,
        }
    }

    pub fn base_environment(&self) -> Gc<Environment> {
        assert!(self.base_type == BaseType::Environment);
        self.base_environment
            .expect("an environment reference has its environment")
    }

    pub fn name(&self) -> &PropertyKey {
        &self.name
    }

    pub fn is_strict(&self) -> bool {
        self.strict == Strict::Yes
    }

    // 6.2.4.2 IsUnresolvableReference ( V ), https://tc39.es/ecma262/#sec-isunresolvablereference
    pub fn is_unresolvable(&self) -> bool {
        self.base_type == BaseType::Unresolvable
    }

    // 6.2.4.1 IsPropertyReference ( V ), https://tc39.es/ecma262/#sec-ispropertyreference
    pub fn is_property_reference(&self) -> bool {
        if self.is_unresolvable() {
            return false;
        }
        if self.base_type == BaseType::Environment {
            return false;
        }
        true
    }

    // Note: Non-standard helper.
    pub fn is_environment_reference(&self) -> bool {
        self.base_type == BaseType::Environment
    }

    pub fn is_valid_reference(&self) -> bool {
        true
    }

    pub fn environment_coordinate(&self) -> Option<EnvironmentCoordinate> {
        self.environment_coordinate
    }

    /// The base environment as the declarative environment the reference's coordinate indexes into.
    fn coordinate_environment(&self) -> &crate::runtime::declarative_environment::DeclarativeEnvironment {
        let environment = self
            .base_environment
            .as_ref()
            .expect("an environment reference has its environment");
        environment
            .as_declarative_environment()
            .expect("only declarative environments report binding coordinates")
    }

    // 6.2.4.6 PutValue ( V, W ), https://tc39.es/ecma262/#sec-putvalue
    pub fn put_value(&self, vm: &Vm, value: Value) -> ThrowCompletionOr<()> {
        // 1. ReturnIfAbrupt(V).
        // 2. ReturnIfAbrupt(W).

        // 3. If V is not a Reference Record, throw a ReferenceError exception.
        if !self.is_valid_reference() {
            return vm.throw_completion(ErrorKind::ReferenceError, ErrorType::InvalidLeftHandAssignment, &[]);
        }

        // 4. If IsUnresolvableReference(V) is true, then
        if self.is_unresolvable() {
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
                return global_object_record.set_mutable_binding(vm, self.name().as_string(), value, true);
            }

            // b. Let globalObj be GetGlobalObject().
            let global_object = vm.get_global_object();

            // c. Perform ? Set(globalObj, V.[[ReferencedName]], W, false).
            global_object.set(vm, self.name(), value, ShouldThrowExceptions::No)?;

            // Return unused.
            return Ok(());
        }

        // 5. If IsPropertyReference(V) is true, then
        // NB: Property accesses have instructions of their own, so V is not a property reference here.

        // 6. Else,
        // a. Let base be V.[[Base]].

        // b. Assert: base is an Environment Record.
        assert!(self.base_type == BaseType::Environment);
        let base_environment = self.base_environment();

        // c. Return ? base.SetMutableBinding(V.[[ReferencedName]], W, V.[[Strict]]) (see 9.1).
        if let Some(environment_coordinate) = self.environment_coordinate {
            return self.coordinate_environment().set_mutable_binding_direct(
                vm,
                environment_coordinate.index as usize,
                value,
                self.strict == Strict::Yes,
            );
        }
        base_environment.set_mutable_binding(vm, self.name().as_string(), value, self.strict == Strict::Yes)
    }

    fn throw_reference_error<T>(&self, vm: &Vm) -> ThrowCompletionOr<T> {
        vm.throw_completion(ErrorKind::ReferenceError, ErrorType::UnknownIdentifier, &[self.name()])
    }

    // 6.2.4.5 GetValue ( V ), https://tc39.es/ecma262/#sec-getvalue
    pub fn get_value(&self, vm: &Vm) -> ThrowCompletionOr<Value> {
        // 1. ReturnIfAbrupt(V).
        // 2. If V is not a Reference Record, return V.

        // 3. If IsUnresolvableReference(V) is true, throw a ReferenceError exception.
        if !self.is_valid_reference() || self.is_unresolvable() {
            return self.throw_reference_error(vm);
        }

        // 4. If IsPropertyReference(V) is true, then
        // NB: Property accesses have instructions of their own, so V is not a property reference here.

        // 5. Else,
        // a. Let base be V.[[Base]].

        // b. Assert: base is an Environment Record.
        assert!(self.base_type == BaseType::Environment);
        let base_environment = self.base_environment();

        // c. Return ? base.GetBindingValue(V.[[ReferencedName]], V.[[Strict]]) (see 9.1).
        if let Some(environment_coordinate) = self.environment_coordinate {
            return self
                .coordinate_environment()
                .get_binding_value_direct(vm, environment_coordinate.index as usize);
        }
        base_environment.get_binding_value(vm, self.name().as_string(), self.strict == Strict::Yes)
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
        if self.is_unresolvable() {
            // a. Assert: ref.[[Strict]] is false.
            assert!(self.strict == Strict::No);
            // b. Return true.
            return Ok(true);
        }

        // 5. If IsPropertyReference(ref) is true, then
        if self.is_property_reference() {
            // a. Assert: IsPrivateReference(ref) is false.
            // NB: Private references are never represented as a Reference.

            // b. If IsSuperReference(ref) is true, throw a ReferenceError exception.
            // NB: The bytecode generator emits the throw.

            // c. Let baseObj be ? ToObject(ref.[[Base]]).
            let base_obj = self.base_value.to_object(vm)?;

            // d. Let deleteStatus be ? baseObj.[[Delete]](ref.[[ReferencedName]]).
            let delete_status = base_obj.internal_delete(vm, self.name())?;

            // e. If deleteStatus is false and ref.[[Strict]] is true, throw a TypeError exception.
            if !delete_status && self.strict == Strict::Yes {
                return vm.throw_completion(
                    ErrorKind::TypeError,
                    ErrorType::ReferenceNullishDeleteProperty,
                    &[self.name(), &self.base_value],
                );
            }

            // f. Return deleteStatus.
            return Ok(delete_status);
        }

        // 6. Else,
        //    a. Let base be ref.[[Base]].
        //    b. Assert: base is an Environment Record.

        assert!(self.base_type == BaseType::Environment);

        //    c. Return ? base.DeleteBinding(ref.[[ReferencedName]]).
        self.base_environment().delete_binding(vm, self.name().as_string())
    }

    // 6.2.4.8 InitializeReferencedBinding ( V, W ), https://tc39.es/ecma262/#sec-object.prototype.hasownproperty
    // 1.2.1.1 InitializeReferencedBinding ( V, W, hint ), https://tc39.es/proposal-explicit-resource-management/#sec-initializereferencedbinding
    pub fn initialize_referenced_binding(
        &self,
        vm: &Vm,
        value: Value,
        hint: InitializeBindingHint,
    ) -> ThrowCompletionOr<()> {
        assert!(!self.is_unresolvable());
        assert!(self.base_type == BaseType::Environment);
        self.base_environment()
            .initialize_binding(vm, self.name().as_string(), value, hint)
    }
}
