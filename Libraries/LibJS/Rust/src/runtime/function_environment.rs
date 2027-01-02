/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libgc_api::Trace;
use libsnapshot_rust::Snapshot;

use crate::gc::class::{GcCell, define_cell};
use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::function_object::{FUNCTION_ENVIRONMENT_WORDS, FunctionObject};
use crate::layout::member::{NullableMember, RecordedCell};
use crate::layout::object::Object;
use crate::layout::value::Value;
use crate::runtime::completion::{Must, ThrowCompletionOr};
use crate::runtime::declarative_environment::{
    DECLARATIVE_ENVIRONMENT_METHODS, DeclarativeEnvironment, INLINE_BINDING_CAPACITIES, allocate_environment,
    inline_binding_cell_sizes,
};
use crate::runtime::ecmascript_function_object::as_ecmascript_function_object;
use crate::runtime::environment::{Environment, EnvironmentMethods, ThisBindingStatus};
use crate::runtime::error::ErrorKind;
use crate::runtime::error_types::ErrorType;

#[repr(C)]
#[derive(Trace, Snapshot)]
#[snapshot(kind = "FunctionEnvironment")]
pub struct FunctionEnvironment {
    base: DeclarativeEnvironment,
    #[snapshot("[[ThisValue]]")]
    this_value: RecordedCell<Value>, // [[ThisValue]]
    #[snapshot("[[FunctionObject]]")]
    function_object: NullableMember<FunctionObject>, // [[FunctionObject]]
    /// [[NewTarget]], which is undefined if null.
    #[snapshot("[[NewTarget]]")]
    new_target: NullableMember<Object>,
}

define_cell!(FunctionEnvironment, Other, extends: [DeclarativeEnvironment, Environment]);

fn function_environment(environment: &Environment) -> &FunctionEnvironment {
    environment
        .downcast_ref::<FunctionEnvironment>()
        .expect("only function environments have the function environment methods")
}

/// The methods JS::FunctionEnvironment overrides.
pub const FUNCTION_ENVIRONMENT_METHODS: EnvironmentMethods = EnvironmentMethods {
    has_this_binding: |environment| function_environment(environment).has_this_binding(),
    get_this_binding: |environment, vm| function_environment(environment).get_this_binding(vm),
    is_function_environment: true,
    ..DECLARATIVE_ENVIRONMENT_METHODS
};

/// The cell sizes of the size classes of function environments.
pub const FUNCTION_ENVIRONMENT_CELL_SIZES: [u32; INLINE_BINDING_CAPACITIES.len()] =
    inline_binding_cell_sizes(size_of::<FunctionEnvironment>());

const _: () = assert!(size_of::<FunctionEnvironment>() == 8 * FUNCTION_ENVIRONMENT_WORDS);

/// Where a function environment's [[FunctionObject]] is.
pub const FUNCTION_ENVIRONMENT_FUNCTION_OBJECT_OFFSET: usize =
    core::mem::offset_of!(FunctionEnvironment, function_object);

/// Where a function environment's [[ThisValue]] is.
pub const FUNCTION_ENVIRONMENT_THIS_VALUE_OFFSET: usize = core::mem::offset_of!(FunctionEnvironment, this_value);

impl FunctionEnvironment {
    pub fn create(
        vm: &Vm,
        outer_environment: Option<Gc<Environment>>,
        shape: Option<Gc<crate::layout::environment::EnvironmentShape>>,
    ) -> Gc<FunctionEnvironment> {
        allocate_environment(
            vm,
            FunctionEnvironment {
                base: DeclarativeEnvironment::new(Self::CLASS, outer_environment),
                this_value: RecordedCell::new(Value::UNDEFINED),
                function_object: NullableMember::null(),
                new_target: NullableMember::null(),
            },
            shape,
            &FUNCTION_ENVIRONMENT_CELL_SIZES,
            |environment| &environment.base,
        )
    }

    /// The environment that `CreateFunctionEnvironment` creates for a function whose closures use its this value.
    pub fn create_for_running_frame(
        vm: &Vm,
        outer_environment: Gc<Environment>,
        this_value: Value,
        layout: u32,
    ) -> Gc<FunctionEnvironment> {
        let context = vm.running_execution_context_ref();
        let shape = vm.current_executable().environment_shape(layout);
        let environment = Self::create(vm, Some(outer_environment), shape);
        environment.set_function_object(
            context
                .function
                .get()
                .expect("the code of a function runs in its frame"),
        );
        environment.set_this_binding_status(ThisBindingStatus::Uninitialized);
        environment.set_new_target(context.new_target.get());
        environment.bind_this_value(vm, this_value).must();
        environment
    }

    pub fn this_binding_status(&self) -> ThisBindingStatus {
        ThisBindingStatus::from_raw(self.base.base.this_binding_status.get())
    }

    pub fn set_this_binding_status(&self, status: ThisBindingStatus) {
        self.base.base.this_binding_status.set(status as u8);
    }

    pub fn function_object(&self) -> Gc<FunctionObject> {
        self.function_object
            .get()
            .expect("a function environment has a function object")
    }

    pub fn set_function_object(&self, function: Gc<FunctionObject>) {
        self.function_object.set(Some(function));
    }

    pub fn new_target(&self) -> Value {
        self.new_target.get().map_or(Value::UNDEFINED, Value::from_object)
    }

    pub fn set_new_target(&self, new_target: Value) {
        assert!(!new_target.is_empty());
        self.new_target
            .set(new_target.is_object().then(|| new_target.as_object()));
    }

    // 9.1.1.3.5 GetSuperBase ( ), https://tc39.es/ecma262/#sec-getsuperbase
    pub fn get_super_base(&self, vm: &Vm) -> ThrowCompletionOr<Value> {
        let function_object = self.function_object();

        // 1. Let home be envRec.[[FunctionObject]].[[HomeObject]].
        let Some(ecmascript_function_object) = as_ecmascript_function_object(function_object) else {
            return Ok(Value::UNDEFINED);
        };

        let home_object = ecmascript_function_object.home_object();

        // 2. If home is undefined, return undefined.
        let Some(home_object) = home_object else {
            return Ok(Value::UNDEFINED);
        };

        // 3. Assert: Type(home) is Object.

        // 4. Return ? home.[[GetPrototypeOf]]().
        Ok(home_object
            .internal_get_prototype_of(vm)?
            .map_or(Value::NULL, Value::from_object))
    }

    // 9.1.1.3.2 HasThisBinding ( ), https://tc39.es/ecma262/#sec-function-environment-records-hasthisbinding
    pub fn has_this_binding(&self) -> bool {
        self.this_binding_status() != ThisBindingStatus::Lexical
    }

    // 9.1.1.3.3 HasSuperBinding ( ), https://tc39.es/ecma262/#sec-function-environment-records-hassuperbinding
    pub fn has_super_binding(&self) -> bool {
        if self.this_binding_status() == ThisBindingStatus::Lexical {
            return false;
        }
        as_ecmascript_function_object(self.function_object())
            .is_some_and(|ecmascript_function_object| ecmascript_function_object.home_object().is_some())
    }

    // 9.1.1.3.4 GetThisBinding ( ), https://tc39.es/ecma262/#sec-function-environment-records-getthisbinding
    pub fn get_this_binding(&self, vm: &Vm) -> ThrowCompletionOr<Value> {
        // 1. Assert: envRec.[[ThisBindingStatus]] is not lexical.
        assert!(self.this_binding_status() != ThisBindingStatus::Lexical);

        // 2. If envRec.[[ThisBindingStatus]] is uninitialized, throw a ReferenceError exception.
        if self.this_binding_status() == ThisBindingStatus::Uninitialized {
            return vm.throw_completion(ErrorKind::ReferenceError, ErrorType::ThisHasNotBeenInitialized, &[]);
        }

        // 3. Return envRec.[[ThisValue]].
        Ok(self.this_value.get())
    }

    // 9.1.1.3.1 BindThisValue ( V ), https://tc39.es/ecma262/#sec-bindthisvalue
    pub fn bind_this_value(&self, vm: &Vm, this_value: Value) -> ThrowCompletionOr<Value> {
        assert!(!this_value.is_empty());

        // 1. Assert: envRec.[[ThisBindingStatus]] is not lexical.
        assert!(self.this_binding_status() != ThisBindingStatus::Lexical);

        // 2. If envRec.[[ThisBindingStatus]] is initialized, throw a ReferenceError exception.
        if self.this_binding_status() == ThisBindingStatus::Initialized {
            return vm.throw_completion(ErrorKind::ReferenceError, ErrorType::ThisIsAlreadyInitialized, &[]);
        }

        // 3. Set envRec.[[ThisValue]] to V.
        self.this_value.set(this_value);

        // 4. Set envRec.[[ThisBindingStatus]] to initialized.
        self.set_this_binding_status(ThisBindingStatus::Initialized);

        // 5. Return V.
        Ok(this_value)
    }
}
