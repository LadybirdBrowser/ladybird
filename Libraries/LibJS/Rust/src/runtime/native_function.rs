/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::any::{Any, TypeId};
use core::cell::Cell;
use core::ptr::NonNull;

use ak::{Utf16FlyString, Utf16String};
use libgc_api::Trace;
use libjs_abi::Builtin;
use libjs_abi::direct_getter::{DirectGetter, FieldKind, WrapperLink};
use libsnapshot_rust::{Field, Kind, Loader, Refusal, Snapshot, SnapshotField, Writer};

use crate::gc::class::{Class, GcCell, cast_ref, define_cell};
use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::execution_context::ExecutionContext;
use crate::layout::function_object::FUNCTION_LENGTH_AND_NAME_SLOTS;
pub use crate::layout::function_object::{
    DirectGetterFunction, NativeFunction, NativeFunctionTableEntry, NativeFunctionType, RawNativeFunction,
};
use crate::layout::member::Member;
use crate::layout::object::Object;
use crate::layout::value::Value;
use crate::layout_forward::FlyStringSlot;
pub use crate::layout_forward::{RawNativeFunctionPointer, RawNativeFunctionResult};
use crate::runtime::abstract_operations::new_function_environment_for_native_javascript_backed_function;
use crate::runtime::class_field_definition::ClassElementName;
use crate::runtime::completion::{Throw, ThrowCompletionOr};
use crate::runtime::error::ErrorKind;
use crate::runtime::error_types::ErrorType;
use crate::runtime::function_object::{FUNCTION_OBJECT_METHODS, FunctionObject};
use crate::runtime::native_javascript_backed_function::NativeJavaScriptBackedFunction;
use crate::runtime::object::{MayInterfereWithIndexedPropertyAccess, ObjectMethods, allocate_object};
use crate::runtime::property_key::PropertyKey;
use crate::runtime::realm::Realm;
use crate::snapshot::object::make_object;
use crate::snapshot::{RealmLoader, RealmWriter};

/// The methods of a NativeFunction that the classes extending it override.
pub struct NativeFunctionMethods {
    /// Used for [[Call]] / [[Construct]]'s "...result of evaluating F in a manner that conforms to the specification of F".
    pub call: fn(&NativeFunction, &Vm) -> ThrowCompletionOr<Value>,
    pub construct: fn(&NativeFunction, &Vm, Gc<FunctionObject>) -> ThrowCompletionOr<Gc<Object>>,
    pub function_environment_needed: fn(&NativeFunction) -> bool,
    /// For a function that the embedder calls as a step that cannot fail. Its own steps must have a bounded stack use.
    pub ignores_stack_space_limit: bool,
}

pub static NATIVE_FUNCTION_VIRTUAL_METHODS: NativeFunctionMethods = NativeFunctionMethods {
    call: |_, _| unreachable!("NativeFunction::call has to be overridden"),
    // Needs to be overridden if [[Construct]] is needed.
    construct: |_, _, _| unreachable!("NativeFunction::construct has to be overridden"),
    function_environment_needed: |_| false,
    ignores_stack_space_limit: false,
};

pub static NATIVE_FUNCTION_METHODS: ObjectMethods = ObjectMethods {
    internal_call: Some(NativeFunction::internal_call),
    internal_construct: Some(NativeFunction::internal_construct),
    has_constructor: |_| false,
    is_strict_mode: |_| true,
    function_realm: |object| Some(as_native_function(object).realm()),
    name_for_call_stack: |object| as_native_function(object).name_for_call_stack(),
    native_function: Some(&NATIVE_FUNCTION_VIRTUAL_METHODS),
    ..FUNCTION_OBJECT_METHODS
};

define_cell!(NativeFunction, Object, extends: [FunctionObject, Object], methods: NATIVE_FUNCTION_METHODS);

// SAFETY: The realm is the only cell a NativeFunction adds to its FunctionObject; the names are strings, and the Object
//         traces the inline storage.
libgc_api::trace_fields!(unsafe NativeFunction {
    base,
    realm;
    untraced: inline_named_storage,
    name,
    initial_name,
    raw_native_function_index,
});

/// as<NativeJavaScriptBackedFunction>(*this): only a NativeJavaScriptBackedFunction needs a function environment.
fn as_native_javascript_backed_function(function: &NativeFunction) -> Gc<NativeJavaScriptBackedFunction> {
    function
        .as_native_function_gc()
        .downcast::<NativeJavaScriptBackedFunction>()
        .expect("only a NativeJavaScriptBackedFunction needs a function environment")
}

/// The native function an internal method of a native function was called on.
fn as_native_function(object: &Object) -> &NativeFunction {
    cast_ref(object)
}

impl NativeFunction {
    pub fn new_with_realm(
        vm: &Vm,
        class: &'static Class,
        prototype: Option<Gc<Object>>,
        realm: Gc<Realm>,
        builtin: Option<Builtin>,
    ) -> NativeFunction {
        let base =
            FunctionObject::new_with_prototype(vm, class, realm, prototype, MayInterfereWithIndexedPropertyAccess::No);
        base.set_builtin(builtin);
        Self::from_function_object(base, None, realm)
    }

    /// A native function of `realm` with the realm's shape of native functions, whose "length" and "name" are
    /// undefined until initialize_name_and_length() sets them.
    ///
    /// OPTIMIZATION: The function gets that shape at once, rather than first the shape of functions with
    ///               %Function.prototype% and no properties, which nothing else keeps alive.
    pub(crate) fn new_with_native_function_shape(
        class: &'static Class,
        realm: Gc<Realm>,
        builtin: Option<Builtin>,
    ) -> NativeFunction {
        let base = FunctionObject::new_with_shape(
            class,
            realm.native_function_shape(),
            MayInterfereWithIndexedPropertyAccess::No,
        );
        base.set_builtin(builtin);
        Self::from_function_object(base, None, realm)
    }

    /// An anonymous builtin with its length and name already in the inline slots when it enters the heap.
    #[inline]
    pub(super) fn new_anonymous(vm: &Vm, class: &'static Class, realm: Gc<Realm>, length: i32) -> Self {
        let function = Self::new_with_native_function_shape(class, realm, None);
        function.inline_named_storage[realm.native_function_length_offset() as usize].set(Value::from_i32(length));
        function.inline_named_storage[realm.native_function_name_offset() as usize]
            .set(Value::from_string(vm.empty_string()));
        function
    }

    pub fn new_with_prototype(
        vm: &Vm,
        class: &'static Class,
        realm: Gc<Realm>,
        prototype: Gc<Object>,
        name: Option<Utf16FlyString>,
    ) -> NativeFunction {
        let base = FunctionObject::new_with_prototype(
            vm,
            class,
            realm,
            Some(prototype),
            MayInterfereWithIndexedPropertyAccess::No,
        );
        Self::from_function_object(base, name, realm)
    }

    fn from_function_object(base: FunctionObject, name: Option<Utf16FlyString>, realm: Gc<Realm>) -> NativeFunction {
        // NB: The fast paths of calls make the realm of the function's shape current.
        debug_assert!(
            base.shape().realm() == realm,
            "a native function's shape is of its realm"
        );
        base.inline_named_capacity.set(FUNCTION_LENGTH_AND_NAME_SLOTS as u8);
        NativeFunction {
            base,
            inline_named_storage: [const { Cell::new(Value::UNDEFINED) }; FUNCTION_LENGTH_AND_NAME_SLOTS],
            name: FlyStringSlot::new(name),
            initial_name: FlyStringSlot::new(None),
            realm: Member::new(realm),
            raw_native_function_index: Cell::new(0),
        }
    }

    // 10.3.3 CreateBuiltinFunction ( behaviour, length, name, additionalInternalSlotsList [ , realm [ , prototype [ , prefix ] ] ] ), https://tc39.es/ecma262/#sec-createbuiltinfunction
    // NOTE: This doesn't consider additionalInternalSlotsList, which is rarely used, and can either be implemented using only the `function` lambda, or needs a NativeFunction subclass.
    /// A native function with the behaviour of `steps`, which keeps alive what they capture.
    pub fn create_closure<S: NativeClosure>(
        vm: &Vm,
        steps: S,
        length: i32,
        name: &PropertyKey,
        realm: Option<Gc<Realm>>,
        prefix: Option<&str>,
    ) -> Gc<NativeFunction> {
        // 1. If realm is not present, set realm to the current Realm Record.
        let realm = realm.unwrap_or_else(|| vm.current_realm().expect("there is a current realm"));

        // 2. If prototype is not present, set prototype to realm.[[Intrinsics]].[[%Function.prototype%]].
        // NB: That is the prototype of the realm's shape of native functions, which the function gets.

        // 3. Let internalSlotsList be a List containing the names of all the internal slots that 10.3 requires for the built-in function object that is about to be created.
        // 4. Append to internalSlotsList the elements of additionalInternalSlotsList.

        // 5. Let func be a new built-in function object that, when called, performs the action described by behaviour using the provided arguments as the values of the corresponding parameters specified by behaviour. The new function object has internal slots whose names are the elements of internalSlotsList, and an [[InitialName]] internal slot.
        // 6. Set func.[[Prototype]] to prototype.
        // 7. Set func.[[Extensible]] to true.
        // 8. Set func.[[Realm]] to realm.
        // 9. Set func.[[InitialName]] to null.
        let function = Self::allocate_closure(vm, realm, steps);
        function.initialize_name_and_length(vm, realm, Value::from_i32(length), name, prefix)
    }

    /// CreateBuiltinFunction(steps, length, "", « ») of the current realm.
    pub fn create_anonymous_closure<S: NativeClosure>(vm: &Vm, steps: S, length: i32) -> Gc<NativeFunction> {
        let realm = vm.current_realm().expect("there is a current realm");
        allocate_object(vm, |_| CapturingNativeFunction {
            base: Self::new_anonymous(vm, CapturingNativeFunction::CLASS, realm, length),
            steps: Box::new(steps),
        })
        .upcast()
    }

    pub fn create_with_constructor<S: NativeClosure>(
        vm: &Vm,
        realm: Gc<Realm>,
        steps: S,
        length: f64,
        name: &PropertyKey,
    ) -> Gc<NativeFunction> {
        let function = Self::allocate_closure(vm, realm, steps);
        function.initialize_name_and_length(vm, realm, Value::from_f64(length), name, None)
    }

    fn allocate_closure<S: NativeClosure>(vm: &Vm, realm: Gc<Realm>, steps: S) -> Gc<NativeFunction> {
        allocate_object(vm, |_| CapturingNativeFunction {
            base: Self::new_with_native_function_shape(CapturingNativeFunction::CLASS, realm, None),
            steps: Box::new(steps),
        })
        .upcast()
    }

    fn initialize_name_and_length(
        &self,
        vm: &Vm,
        realm: Gc<Realm>,
        length: Value,
        name: &PropertyKey,
        prefix: Option<&str>,
    ) -> Gc<NativeFunction> {
        // 10. Perform SetFunctionLength(func, length).
        self.initialize_direct(realm.native_function_length_offset(), length);

        // 11. If prefix is not present, then
        //     a. Perform SetFunctionName(func, name).
        // 12. Else,
        //     a. Perform SetFunctionName(func, name, prefix).
        let function_name = self.make_function_name(vm, &ClassElementName::PropertyKey(name.clone()), prefix);
        self.initialize_direct(realm.native_function_name_offset(), Value::from_string(function_name));

        // 13. Return func.
        self.as_native_function_gc()
    }

    /// A native function with a behaviour that captures state, and a name only call stacks show.
    pub fn create_with_name<S: NativeClosure>(
        vm: &Vm,
        realm: Gc<Realm>,
        name: &Utf16FlyString,
        steps: S,
    ) -> Gc<NativeFunction> {
        allocate_object(vm, |_| CapturingNativeFunction {
            base: Self::new_with_prototype(
                vm,
                CapturingNativeFunction::CLASS,
                realm,
                realm.function_prototype(),
                Some(name.clone()),
            ),
            steps: Box::new(steps),
        })
        .upcast()
    }

    /// The steps of the object, if it is a native function with steps of type S, which tell such a function from all
    /// others, as an internal slot of its own would.
    pub fn captures_if<S: NativeClosure>(object: &Object) -> Option<&S> {
        let function = crate::gc::class::downcast_ref::<Object, CapturingNativeFunction>(object)?;
        (&*function.steps as &dyn Any).downcast_ref()
    }

    /// The type of the steps of the object, if it is a native function with captured state.
    pub(crate) fn type_of_steps(object: &Object) -> Option<TypeId> {
        let function = crate::gc::class::downcast_ref::<Object, CapturingNativeFunction>(object)?;
        Some((&*function.steps as &dyn Any).type_id())
    }

    /// The entry JIT code can call in an already initialized native frame, if this is a capturing native function.
    #[cfg(feature = "jit")]
    pub(crate) fn capturing_call_entry(&self) -> RawNativeFunctionPointer {
        self.as_native_function_gc().downcast::<CapturingNativeFunction>()?;
        crate::raw_native!(|vm| {
            let function = vm.active_function_object().expect("the native frame has its function");
            CapturingNativeFunction::call(cast_ref(&*function), vm)
        })
    }

    /// The entry at which JIT code constructs this function with itself as the new target, in the frame of a call of
    /// it that it built like `internal_construct()` builds the frame of the construct, or nothing if it is no
    /// constructor or its frame needs a function environment.
    #[cfg(feature = "jit")]
    pub(crate) fn construct_entry(&self) -> RawNativeFunctionPointer {
        if !self.has_constructor() || self.function_environment_needed() {
            return None;
        }
        crate::raw_native!(|vm| {
            let function = vm.active_function_object().expect("the native frame has its function");
            let native_function: &NativeFunction = cast_ref(&*function);
            // NB: Step 10 of [[Construct]] (see internal_construct()), with the function as the new target.
            native_function.construct(vm, function).map(Value::from_object)
        })
    }

    pub fn as_native_function_gc(&self) -> Gc<NativeFunction> {
        Gc::from_ref(self)
    }

    fn methods(&self) -> &'static NativeFunctionMethods {
        self.native_function_methods()
            .expect("a native function class has the native function methods")
    }

    // 10.3.1 [[Call]] ( thisArgument, argumentsList ), https://tc39.es/ecma262/#sec-built-in-function-objects-call-thisargument-argumentslist
    fn internal_call(
        object: &Object,
        vm: &Vm,
        callee_context: &ExecutionContext,
        this_argument: Value,
    ) -> ThrowCompletionOr<Value> {
        let function = as_native_function(object);
        let methods = function.methods();
        Self::call_with_context(function, vm, callee_context, this_argument, methods, || {
            (methods.call)(function, vm)
        })
    }

    /// [[Call]] of `function` in `callee_context`, where `steps` evaluate F.
    #[inline]
    fn call_with_context(
        function: &NativeFunction,
        vm: &Vm,
        callee_context: &ExecutionContext,
        this_argument: Value,
        methods: &'static NativeFunctionMethods,
        steps: impl FnOnce() -> ThrowCompletionOr<Value>,
    ) -> ThrowCompletionOr<Value> {
        // 1. Let callerContext be the running execution context.
        let caller_context = vm
            .running_execution_context_if_any()
            .expect("a native function is called from a running execution context");

        // 2. If callerContext is not already suspended, suspend callerContext.
        // 3. Let calleeContext be a new execution context.

        // 4. Set the Function of calleeContext to F.
        callee_context.function.set(Some(function.as_function_object_gc()));

        // 5. Let calleeRealm be F.[[Realm]].
        // 6. Set the Realm of calleeContext to calleeRealm.
        // NB: The context gets its realm from its function.

        // 7. Set the ScriptOrModule of calleeContext to null.
        // Note: This is already the default value.

        // 8. Perform any necessary implementation-defined initialization of calleeContext.
        callee_context.this_value.set(this_argument);

        if (methods.function_environment_needed)(function) {
            // 7. Let localEnv be NewFunctionEnvironment(F, newTarget).
            let native_javascript_backed_function = as_native_javascript_backed_function(function);
            let local_environment = new_function_environment_for_native_javascript_backed_function(
                vm,
                native_javascript_backed_function,
                None,
            );

            // 8. Set the LexicalEnvironment of calleeContext to localEnv.
            callee_context.lexical_environment.set(Some(local_environment.upcast()));

            // 9. Set the VariableEnvironment of calleeContext to localEnv.
            callee_context.set_variable_environment(Some(local_environment.upcast()));
        } else {
            callee_context
                .lexical_environment
                .set(caller_context.lexical_environment.get());
        }

        // </8.> --------------------------------------------------------------------------

        // 9. Push calleeContext onto the execution context stack; calleeContext is now the running execution context.
        if vm.did_reach_stack_space_limit() && !methods.ignores_stack_space_limit {
            return vm.throw_completion(ErrorKind::InternalError, ErrorType::CallStackSizeExceeded, &[]);
        }
        // NB: The realm of the context is F.[[Realm]] (see step 6).
        vm.push_execution_context_in_realm(NonNull::from(callee_context), Some(function.realm()));

        // 10. Let result be the Completion Record that is the result of evaluating F in a manner that conforms to the specification of F. thisArgument is the this value, argumentsList provides the named parameters, and the NewTarget value is undefined.
        let result = steps();

        // 11. Remove calleeContext from the execution context stack and restore callerContext as the running execution context.
        vm.pop_execution_context();

        // 12. Return ? result.
        result
    }

    // 10.3.2 [[Construct]] ( argumentsList, newTarget ), https://tc39.es/ecma262/#sec-built-in-function-objects-construct-argumentslist-newtarget
    fn internal_construct(
        object: &Object,
        vm: &Vm,
        callee_context: &ExecutionContext,
        new_target: Gc<FunctionObject>,
    ) -> ThrowCompletionOr<Gc<Object>> {
        let function = as_native_function(object);

        // 1. Let callerContext be the running execution context.
        let caller_context = vm
            .running_execution_context_if_any()
            .expect("a native function is constructed from a running execution context");

        // 2. If callerContext is not already suspended, suspend callerContext.
        // 3. Let calleeContext be a new execution context.

        // 4. Set the Function of calleeContext to F.
        callee_context.function.set(Some(function.as_function_object_gc()));

        // 5. Let calleeRealm be F.[[Realm]].
        // 6. Set the Realm of calleeContext to calleeRealm.
        // NB: The context gets its realm from its function.

        // 7. Set the ScriptOrModule of calleeContext to null.
        // Note: This is already the default value.

        if function.function_environment_needed() {
            // 7. Let localEnv be NewFunctionEnvironment(F, newTarget).
            let native_javascript_backed_function = as_native_javascript_backed_function(function);
            let local_environment = new_function_environment_for_native_javascript_backed_function(
                vm,
                native_javascript_backed_function,
                None,
            );

            // 8. Set the LexicalEnvironment of calleeContext to localEnv.
            callee_context.lexical_environment.set(Some(local_environment.upcast()));

            // 9. Set the VariableEnvironment of calleeContext to localEnv.
            callee_context.set_variable_environment(Some(local_environment.upcast()));
        } else {
            callee_context
                .lexical_environment
                .set(caller_context.lexical_environment.get());
        }

        // </8.> --------------------------------------------------------------------------

        // 9. Push calleeContext onto the execution context stack; calleeContext is now the running execution context.
        if vm.did_reach_stack_space_limit() {
            return vm.throw_completion(ErrorKind::InternalError, ErrorType::CallStackSizeExceeded, &[]);
        }
        // NB: The realm of the context is F.[[Realm]] (see step 6).
        vm.push_execution_context_in_realm(NonNull::from(callee_context), Some(function.realm()));

        // 10. Let result be the Completion Record that is the result of evaluating F in a manner that conforms to the specification of F. The this value is uninitialized, argumentsList provides the named parameters, and newTarget provides the NewTarget value.
        let result = function.construct(vm, new_target);

        // 11. Remove calleeContext from the execution context stack and restore callerContext as the running execution context.
        vm.pop_execution_context();

        // 12. Return ? result.
        result
    }

    pub fn call(&self, vm: &Vm) -> ThrowCompletionOr<Value> {
        (self.methods().call)(self, vm)
    }

    pub fn construct(&self, vm: &Vm, new_target: Gc<FunctionObject>) -> ThrowCompletionOr<Gc<Object>> {
        (self.methods().construct)(self, vm, new_target)
    }

    pub fn function_environment_needed(&self) -> bool {
        (self.methods().function_environment_needed)(self)
    }

    pub fn name_for_call_stack(&self) -> Utf16String {
        Utf16String::from(&self.name())
    }

    pub fn name(&self) -> Utf16FlyString {
        self.name.get().unwrap_or_default()
    }

    pub fn realm(&self) -> Gc<Realm> {
        self.realm.get()
    }

    pub fn initial_name(&self) -> Option<Utf16FlyString> {
        self.initial_name.get()
    }

    pub fn set_initial_name(&self, initial_name: Utf16FlyString) {
        self.initial_name.set(Some(initial_name));
    }
}

impl FunctionObject {
    pub fn as_function_object_gc(&self) -> Gc<FunctionObject> {
        Gc::from_ref(self)
    }
}

/// The behaviour of a built-in function that captures state, and in its fields what it captures.
pub trait NativeClosure: Trace + Any {
    fn call(&self, vm: &Vm) -> ThrowCompletionOr<Value>;

    fn has_constructor(&self) -> bool {
        false
    }

    fn construct(&self, _: &Vm, _: Gc<FunctionObject>) -> ThrowCompletionOr<Gc<Object>> {
        unreachable!("this closure has no constructor")
    }
}

/// A native function whose behaviour captures state.
#[repr(C)]
#[derive(Trace)]
struct CapturingNativeFunction {
    base: NativeFunction,
    steps: Box<dyn NativeClosure>,
}

static CAPTURING_NATIVE_FUNCTION_VIRTUAL_METHODS: NativeFunctionMethods = NativeFunctionMethods {
    call: CapturingNativeFunction::call,
    construct: |function, vm, new_target| {
        let function: &CapturingNativeFunction = cast_ref(function);
        function.steps.construct(vm, new_target)
    },
    ..NATIVE_FUNCTION_VIRTUAL_METHODS
};

static CAPTURING_NATIVE_FUNCTION_METHODS: ObjectMethods = ObjectMethods {
    has_constructor: |object| {
        let function: &CapturingNativeFunction = cast_ref(object);
        function.steps.has_constructor()
    },
    native_function: Some(&CAPTURING_NATIVE_FUNCTION_VIRTUAL_METHODS),
    ..NATIVE_FUNCTION_METHODS
};

define_cell!(
    CapturingNativeFunction,
    Object,
    extends: [NativeFunction, FunctionObject, Object],
    methods: CAPTURING_NATIVE_FUNCTION_METHODS
);

impl CapturingNativeFunction {
    fn call(function: &NativeFunction, vm: &Vm) -> ThrowCompletionOr<Value> {
        let function: &CapturingNativeFunction = cast_ref(function);
        // NB: The steps are borrowed for the whole call. That is sound: the function is the [[Function]] of the running
        //     execution context, which keeps it and its steps alive, and the steps are never replaced.
        function.steps.call(vm)
    }
}

/// Defines the class of a NativeFunction subclass that is a constructor, which overrides call(), construct() and
/// has_constructor(). The type keeps its NativeFunction in a field named `base` and derefs to it.
macro_rules! define_native_function_class {
    ($type:ident, initialize: $initialize:expr, call: $call:expr, construct: $construct:expr) => {
        const _: () = {
            use $crate::gc::class::define_cell;
            use $crate::layout::object::Object;
            use $crate::runtime::function_object::FunctionObject;
            use $crate::runtime::native_function::NativeFunction;

            static VIRTUAL_METHODS: $crate::runtime::native_function::NativeFunctionMethods =
                $crate::runtime::native_function::NativeFunctionMethods {
                    call: $call,
                    construct: $construct,
                    ..$crate::runtime::native_function::NATIVE_FUNCTION_VIRTUAL_METHODS
                };
            static METHODS: $crate::runtime::object::ObjectMethods = $crate::runtime::object::ObjectMethods {
                initialize: $initialize,
                has_constructor: |_| true,
                native_function: Some(&VIRTUAL_METHODS),
                ..$crate::runtime::native_function::NATIVE_FUNCTION_METHODS
            };
            define_cell!(
                $type,
                Object,
                extends: [NativeFunction, FunctionObject, Object],
                methods: METHODS
            );
        };
    };
}

pub(crate) use define_native_function_class;

/// Defines the type, the class and create() of a constructor with the name `NAMES.$name`, whose prototype is
/// %Function.prototype%. The type has initialize(), which defines the properties of the constructor, call() and
/// construct(). `requires_new` defines a call() that throws a TypeError, which names the constructor as it says.
macro_rules! define_constructor {
    ($type:ident, $name:ident $(, requires_new: $name_in_error:literal)?) => {
        #[repr(C)]
        #[derive(libgc_api::Trace)]
        pub struct $type {
            base: $crate::runtime::native_function::NativeFunction,
        }

        $crate::runtime::native_function::define_native_function_class!(
            $type,
            initialize: $type::initialize,
            call: $type::call,
            construct: $type::construct
        );

        impl $type {
            pub fn create(
                vm: &$crate::interpreter::vm::Vm,
                realm: $crate::layout::cell::Gc<$crate::runtime::realm::Realm>,
            ) -> $crate::layout::cell::Gc<$type> {
                realm.create_object(vm, |_| $type {
                    base: $crate::runtime::native_function::NativeFunction::new_with_prototype(
                        vm,
                        <$type as $crate::gc::class::GcCell>::CLASS,
                        realm,
                        realm.function_prototype(),
                        Some($crate::runtime::common_property_names::NAMES.$name.as_string().clone()),
                    ),
                })
            }

            $(
                fn call(
                    _: &$crate::runtime::native_function::NativeFunction,
                    vm: &$crate::interpreter::vm::Vm,
                ) -> $crate::runtime::completion::ThrowCompletionOr<$crate::layout::value::Value> {
                    vm.throw_completion(
                        $crate::runtime::error::ErrorKind::TypeError,
                        $crate::runtime::error_types::ErrorType::ConstructorWithoutNew,
                        &[&$name_in_error],
                    )
                }
            )?
        }
    };
}

pub(crate) use define_constructor;

impl RawNativeFunctionResult {
    pub fn from_completion(completion: ThrowCompletionOr<Value>) -> Self {
        match completion {
            Ok(value) => Self {
                payload: value.0,
                variant: 0,
            },
            Err(throw) => Self {
                payload: throw.value().0,
                variant: 1,
            },
        }
    }

    /// The value of the completion, whether it is normal or throws.
    pub fn value(&self) -> Value {
        Value::from_bits(self.payload)
    }

    pub fn into_completion(self) -> ThrowCompletionOr<Value> {
        match self.variant {
            0 => Ok(Value::from_bits(self.payload)),
            1 => Err(Throw::new(Value::from_bits(self.payload))),
            variant => unreachable!("{variant} is not a ThrowCompletionOr variant"),
        }
    }
}

/// Calls a raw native function the way the interpreter does.
pub fn call_raw_native_function(function: RawNativeFunctionPointer, vm: &Vm) -> ThrowCompletionOr<Value> {
    let function = function.expect("a raw native function has a function pointer");
    let vm_pointer = core::ptr::from_ref(vm).cast_mut().cast();
    #[cfg(not(any(all(target_arch = "x86_64", target_vendor = "apple"), target_os = "windows")))]
    // SAFETY: Raw native functions take the VM they run on.
    let result = unsafe { function(vm_pointer) };
    #[cfg(any(all(target_arch = "x86_64", target_vendor = "apple"), target_os = "windows"))]
    let result = {
        let mut result = core::mem::MaybeUninit::<RawNativeFunctionResult>::uninit();
        // SAFETY: Raw native functions take the VM they run on and fill in the result.
        unsafe {
            function(result.as_mut_ptr(), vm_pointer);
            result.assume_init()
        }
    };
    result.into_completion()
}

/// Turns a `fn(&Vm) -> RawNativeFunctionResult` into the RawNativeFunctionPointer the interpreter calls a raw native
/// function through, with the calling convention of LibJS's NativeFunctionPointer on the target: for a function that
/// has its completion in that form already, which it hands on as it is. Embedders reach it as
/// api::raw_native_returning_result.
///
/// With an argument, the thunk calls `$function`, an `extern "C" fn(&Vm, A) -> RawNativeFunctionResult`, with the VM
/// and the argument, and hands on its completion without handling it as a Rust value, so that the call can be a jump.
#[macro_export]
macro_rules! raw_native_returning_result {
    ($function:path, $argument:expr) => {{
        #[cfg(not(any(all(target_arch = "x86_64", target_vendor = "apple"), target_os = "windows")))]
        unsafe extern "C" fn raw_native_thunk(
            vm: *mut core::ffi::c_void,
        ) -> $crate::layout_forward::RawNativeFunctionResult {
            // SAFETY: The interpreter and RawNativeFunction::call pass the VM the function runs on.
            $function(unsafe { &*vm.cast::<$crate::interpreter::vm::Vm>() }, $argument)
        }
        #[cfg(any(all(target_arch = "x86_64", target_vendor = "apple"), target_os = "windows"))]
        unsafe extern "C" fn raw_native_thunk(
            result: *mut $crate::layout_forward::RawNativeFunctionResult,
            vm: *mut core::ffi::c_void,
        ) {
            // SAFETY: The interpreter and RawNativeFunction::call pass the VM the function runs on, and room for the
            //         result.
            unsafe { result.write($function(&*vm.cast::<$crate::interpreter::vm::Vm>(), $argument)) };
        }
        let pointer: $crate::layout_forward::RawNativeFunctionPointer = Some(raw_native_thunk);
        pointer
    }};
    ($function:expr) => {{
        #[cfg(not(any(all(target_arch = "x86_64", target_vendor = "apple"), target_os = "windows")))]
        unsafe extern "C" fn raw_native_thunk(
            vm: *mut core::ffi::c_void,
        ) -> $crate::layout_forward::RawNativeFunctionResult {
            // SAFETY: The interpreter and RawNativeFunction::call pass the VM the function runs on.
            let vm = unsafe { &*vm.cast::<$crate::interpreter::vm::Vm>() };
            let function: fn(&$crate::interpreter::vm::Vm) -> $crate::layout_forward::RawNativeFunctionResult =
                $function;
            function(vm)
        }
        #[cfg(any(all(target_arch = "x86_64", target_vendor = "apple"), target_os = "windows"))]
        unsafe extern "C" fn raw_native_thunk(
            result: *mut $crate::layout_forward::RawNativeFunctionResult,
            vm: *mut core::ffi::c_void,
        ) {
            // SAFETY: The interpreter and RawNativeFunction::call pass the VM the function runs on.
            let vm = unsafe { &*vm.cast::<$crate::interpreter::vm::Vm>() };
            let function: fn(&$crate::interpreter::vm::Vm) -> $crate::layout_forward::RawNativeFunctionResult =
                $function;
            // SAFETY: The caller passes room for the result.
            unsafe { result.write(function(vm)) };
        }
        let pointer: $crate::layout_forward::RawNativeFunctionPointer = Some(raw_native_thunk);
        pointer
    }};
}

/// Turns a `fn(&Vm) -> ThrowCompletionOr<Value>` into the RawNativeFunctionPointer the interpreter calls a raw native
/// function through, with the calling convention of LibJS's NativeFunctionPointer on the target. Embedders reach it
/// as api::raw_native.
#[macro_export]
macro_rules! raw_native {
    ($function:expr) => {
        $crate::raw_native_returning_result!(
            |vm: &$crate::interpreter::vm::Vm| -> $crate::layout_forward::RawNativeFunctionResult {
                let function: fn(
                    &$crate::interpreter::vm::Vm,
                )
                    -> $crate::runtime::completion::ThrowCompletionOr<$crate::layout::value::Value> = $function;
                $crate::layout_forward::RawNativeFunctionResult::from_completion(function(vm))
            }
        )
    };
}

pub(crate) use crate::raw_native;

pub static RAW_NATIVE_FUNCTION_VIRTUAL_METHODS: NativeFunctionMethods = NativeFunctionMethods {
    call: RawNativeFunction::call,
    ..NATIVE_FUNCTION_VIRTUAL_METHODS
};

pub static RAW_NATIVE_FUNCTION_METHODS: ObjectMethods = ObjectMethods {
    native_function: Some(&RAW_NATIVE_FUNCTION_VIRTUAL_METHODS),
    ..NATIVE_FUNCTION_METHODS
};

define_cell!(
    RawNativeFunction,
    Object,
    extends: [NativeFunction, FunctionObject, Object],
    methods: RAW_NATIVE_FUNCTION_METHODS
);

// SAFETY: The index is a number; everything else is the NativeFunction's.
libgc_api::trace_fields!(unsafe RawNativeFunction { base });

impl RawNativeFunction {
    pub fn new_with_realm(
        vm: &Vm,
        class: &'static Class,
        native_function: RawNativeFunctionPointer,
        prototype: Option<Gc<Object>>,
        realm: Gc<Realm>,
        builtin: Option<Builtin>,
    ) -> RawNativeFunction {
        let base = NativeFunction::new_with_realm(vm, class, prototype, realm, builtin);
        base.set_is_raw_native_function();
        base.raw_native_function_index
            .set(vm.register_native_function(NativeFunctionTableEntry {
                function: native_function,
                function_type: NativeFunctionType::RawNativeFunction,
            }));
        RawNativeFunction { base }
    }

    pub fn new_with_prototype(
        vm: &Vm,
        class: &'static Class,
        realm: Gc<Realm>,
        prototype: Gc<Object>,
        name: Utf16FlyString,
        native_function: RawNativeFunctionPointer,
    ) -> RawNativeFunction {
        let base = NativeFunction::new_with_prototype(vm, class, realm, prototype, Some(name));
        base.set_is_raw_native_function();
        base.raw_native_function_index
            .set(vm.register_native_function(NativeFunctionTableEntry {
                function: native_function,
                function_type: NativeFunctionType::RawNativeFunction,
            }));
        RawNativeFunction { base }
    }

    // 10.3.3 CreateBuiltinFunction ( behaviour, length, name, additionalInternalSlotsList [ , realm [ , prototype [ , prefix ] ] ] ), https://tc39.es/ecma262/#sec-createbuiltinfunction
    pub fn create(
        vm: &Vm,
        behaviour: RawNativeFunctionPointer,
        length: i32,
        name: &PropertyKey,
        realm: Option<Gc<Realm>>,
        prefix: Option<&str>,
        builtin: Option<Builtin>,
    ) -> Gc<RawNativeFunction> {
        let realm = realm.unwrap_or_else(|| vm.current_realm().expect("there is a current realm"));

        let prototype = realm.function_prototype();
        let function = allocate_object(vm, |_| {
            Self::new_with_realm(vm, Self::CLASS, behaviour, Some(prototype), realm, builtin)
        });
        function.unsafe_set_shape(realm.native_function_shape());
        function.initialize_direct(realm.native_function_length_offset(), Value::from_i32(length));
        let function_name = function.make_function_name(vm, &ClassElementName::PropertyKey(name.clone()), prefix);
        function.initialize_direct(realm.native_function_name_offset(), Value::from_string(function_name));
        function
    }

    pub fn create_with_name(
        vm: &Vm,
        realm: Gc<Realm>,
        name: &Utf16FlyString,
        function: RawNativeFunctionPointer,
    ) -> Gc<RawNativeFunction> {
        allocate_object(vm, |_| {
            Self::new_with_prototype(
                vm,
                Self::CLASS,
                realm,
                realm.function_prototype(),
                name.clone(),
                function,
            )
        })
    }

    #[inline]
    pub(crate) fn call_getter(&self, vm: &Vm, context: &ExecutionContext, receiver: Value) -> ThrowCompletionOr<Value> {
        self.call_with_steps(vm, context, receiver, |vm| RawNativeFunction::call(self, vm))
    }

    /// [[Call]] of this function in `context`, with `steps` in place of the steps of the function: they run in the
    /// frame of the function, with its realm, as part of it.
    #[inline]
    pub(crate) fn call_with_steps(
        &self,
        vm: &Vm,
        context: &ExecutionContext,
        this_argument: Value,
        steps: impl FnOnce(&Vm) -> ThrowCompletionOr<Value>,
    ) -> ThrowCompletionOr<Value> {
        NativeFunction::call_with_context(
            self,
            vm,
            context,
            this_argument,
            &RAW_NATIVE_FUNCTION_VIRTUAL_METHODS,
            || steps(vm),
        )
    }

    fn call(function: &NativeFunction, vm: &Vm) -> ThrowCompletionOr<Value> {
        let function: &RawNativeFunction = cast_ref(function);
        call_raw_native_function(function.native_function(vm), vm)
    }

    pub fn native_function(&self, vm: &Vm) -> RawNativeFunctionPointer {
        vm.native_function(
            self.raw_native_function_index.get(),
            NativeFunctionType::RawNativeFunction,
        )
    }
}

define_cell!(
    DirectGetterFunction,
    Object,
    extends: [RawNativeFunction, NativeFunction, FunctionObject, Object]
);

// SAFETY: The offsets are numbers; everything else is the RawNativeFunction's.
libgc_api::trace_fields!(unsafe DirectGetterFunction { base; untraced: descriptor });

impl DirectGetterFunction {
    pub fn create(
        vm: &Vm,
        realm: Gc<Realm>,
        behaviour: RawNativeFunctionPointer,
        length: i32,
        name: &PropertyKey,
        descriptor: &'static DirectGetter,
        prefix: Option<&str>,
    ) -> Gc<DirectGetterFunction> {
        let function = allocate_object(vm, |_| {
            Self::new(vm, behaviour, realm.function_prototype(), realm, descriptor)
        });
        function.unsafe_set_shape(realm.native_function_shape());
        function.initialize_direct(realm.native_function_length_offset(), Value::from_i32(length));
        let function_name = function.make_function_name(vm, &ClassElementName::PropertyKey(name.clone()), prefix);
        function.initialize_direct(realm.native_function_name_offset(), Value::from_string(function_name));
        function
    }

    fn new(
        vm: &Vm,
        native_function: RawNativeFunctionPointer,
        prototype: Gc<Object>,
        realm: Gc<Realm>,
        descriptor: &'static DirectGetter,
    ) -> DirectGetterFunction {
        let base = RawNativeFunction::new_with_realm(vm, Self::CLASS, native_function, Some(prototype), realm, None);
        let aligned = |offset: u32| offset.is_multiple_of(size_of::<usize>() as u32);
        assert!(aligned(descriptor.wrapper_implementation));
        assert!(aligned(descriptor.wrappers.main_world_wrapper) && aligned(descriptor.wrappers.weak_impl_value));
        assert!(descriptor.receiver_wrapper.is_none_or(aligned));
        let ids = descriptor.class.ids;
        assert_ne!(
            ids.first != 0,
            descriptor.class.host != 0,
            "a getter requires one receiver check"
        );
        assert!(ids.offset.is_multiple_of(2) && ids.first <= ids.last);
        let function = DirectGetterFunction { base, descriptor };
        // Flap handles only plain links and the most frequent scalar loads, all from wrappables.
        use FieldKind::*;
        if descriptor.wrapper_implementation == crate::layout::host_object::JS_HOST_OBJECT_WRAPPABLE_OFFSET as u32
            && (descriptor.class.host == 0 || descriptor.class.subclasses)
            && matches!(descriptor.field.kind, Pointer | CompressedPointer | Uint16 | Flag)
            && descriptor.field.link == WrapperLink::Plain
        {
            function.set_is_direct_getter_function();
        }
        function
    }
}

// SAFETY: The function is a whole object first. All of its own fields get values.
unsafe impl Snapshot for NativeFunction {
    const KIND: &'static str = "NativeFunction";

    fn fields(fields: &mut Vec<Field>) {
        Object::fields(fields);
        fields.push(Field::new("name on call stacks", Option::<Utf16FlyString>::wire()));
        fields.push(Field::new("[[InitialName]]", Option::<Utf16FlyString>::wire()));
    }

    fn write_state(&self, writer: &mut Writer<'_>) {
        let Self {
            base,
            inline_named_storage: _,
            name,
            initial_name,
            realm,
            raw_native_function_index: _,
        } = self;
        base.write_state(writer);
        if realm.get() != RealmWriter::of(writer).realm {
            writer.refuse("a function of another realm");
        }
        writer.enter_field("name on call stacks");
        name.get().write(writer);
        writer.enter_field("[[InitialName]]");
        initial_name.get().write(writer);
    }

    unsafe fn read_state(this: *mut Self, loader: &mut Loader<'_>) -> Result<(), Refusal> {
        // SAFETY: The caller passes storage of a function that starts with a whole object, whose named properties are
        //         outside of it.
        unsafe {
            Object::read_state(this.cast(), loader)?;
            let no_values = [const { Cell::new(Value::UNDEFINED) }; FUNCTION_LENGTH_AND_NAME_SLOTS];
            (&raw mut (*this).inline_named_storage).write(no_values);
            (&raw mut (*this).name).write(FlyStringSlot::new(Option::read(loader)?));
            (&raw mut (*this).initial_name).write(FlyStringSlot::new(Option::read(loader)?));
            (&raw mut (*this).realm).write(Member::new(RealmLoader::of(loader).realm));
            (&raw mut (*this).raw_native_function_index).write(Cell::new(0));
        }
        Ok(())
    }

    fn after_load(&self, _: &mut Loader<'_>) -> Result<(), Refusal> {
        Ok(())
    }
}

/// The kind of the native functions whose steps are values of S.
pub(crate) const fn kind_of_closures<S: NativeClosure + SnapshotField>(name: &'static str) -> Kind {
    Kind {
        name,
        fields: || {
            let mut fields = Vec::new();
            <NativeFunction as Snapshot>::fields(&mut fields);
            fields.push(Field::new("captures", S::wire()));
            fields
        },
        write: |cell, writer| {
            // SAFETY: The cell is one of the kind, and all of those have the class.
            let function = unsafe { cell.cast::<CapturingNativeFunction>().as_ref() };
            function.base.write_state(writer);
            writer.enter_field("captures");
            let steps: &dyn Any = &*function.steps;
            let steps: &S = steps.downcast_ref().expect("the kind is that of the steps");
            steps.write(writer);
        },
        holds_weakly: false,
        make: make_object::<CapturingNativeFunction>,
        read: |cell, loader| {
            let function = cell.cast::<CapturingNativeFunction>().as_ptr();
            // SAFETY: The cell is one that `make` made, whose steps have no value yet.
            unsafe {
                NativeFunction::read_state(function.cast(), loader)?;
                (&raw mut (*function).steps).write(Box::new(S::read(loader)?));
            }
            Ok(())
        },
        after_load: |_, _| Ok(()),
    }
}
