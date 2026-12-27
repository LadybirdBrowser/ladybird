/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use ak::Utf16String;
use libgc_api::Trace;
use libjs_abi::Builtin;

use crate::gc::class::{GcCell, define_cell};
use crate::gc::root::MarkedVec;
use crate::interpreter::slow_paths::calls::ArgumentStorage;
use crate::interpreter::slow_paths::feedback::record_forwarded_call_from_native;
use crate::interpreter::vm::Vm;
use crate::runtime::common_property_names::NAMES;

/// How Function.prototype.toString writes a built-in function's body: on one line, as "() { [native code] }", or on
/// three, as "() {\n    [native code]\n}". The embedder picks the syntax, since scripts read it to tell engines apart.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum NativeFunctionSourceSyntax {
    #[default]
    SingleLine = 0,
    MultiLine = 1,
}

impl NativeFunctionSourceSyntax {
    pub fn from_abi(syntax: u8) -> Self {
        match syntax {
            1 => Self::MultiLine,
            _ => Self::SingleLine,
        }
    }

    fn body(self) -> &'static [u8] {
        match self {
            Self::SingleLine => b"() { [native code] }",
            Self::MultiLine => b"() {\n    [native code]\n}",
        }
    }
}
use crate::layout::cell::Gc;
use crate::layout::execution_context::ExecutionContext;
use crate::layout::feedback::CallFeedbackForwarding;
use crate::layout::function_object::RawNativeFunction;
use crate::layout::object::Object;
use crate::layout::value::Value;
use crate::layout_forward::RawNativeFunctionPointer;
use crate::runtime::abstract_operations::{call_function_object, length_of_array_like, throw_if_too_many_arguments};
use crate::runtime::bound_function::{
    BOUND_FUNCTION_LENGTH_OFFSET, BOUND_FUNCTION_NAME_OFFSET, BoundFunction, LengthAndNameSlots,
};
use crate::runtime::class_field_definition::ClassElementName;
use crate::runtime::completion::{Must, ThrowCompletionOr};
use crate::runtime::ecmascript_function_object::{
    EcmascriptFunctionObject, as_ecmascript_function_object, value_as_ecmascript_function_object,
};
use crate::runtime::error::ErrorKind;
use crate::runtime::error_types::ErrorType;
use crate::runtime::function_object::{FUNCTION_OBJECT_METHODS, FunctionObject};
use crate::runtime::native_function::raw_native;
use crate::runtime::object::{IndexedStorageKind, MayInterfereWithIndexedPropertyAccess, define_object_class};
use crate::runtime::primitive_string::PrimitiveString;
use crate::runtime::property_attributes::{Attribute, PropertyAttributes};
use crate::runtime::property_key::PropertyKey;
use crate::runtime::realm::Realm;
use crate::runtime::value::ordinary_has_instance;
use crate::utf16::{Utf16View, concatenate};

fn this_function_with_legacy_caller_and_arguments(vm: &Vm) -> ThrowCompletionOr<Gc<EcmascriptFunctionObject>> {
    match value_as_ecmascript_function_object(vm.this_value()) {
        Some(function) if function.supports_legacy_caller_or_arguments() => Ok(function),
        _ => vm.throw_completion(ErrorKind::TypeError, ErrorType::LegacyCallerOrArgumentsReceiver, &[]),
    }
}

/// %Function.prototype%, a function object that accepts any arguments and returns undefined.
#[repr(C)]
#[derive(Trace)]
pub struct FunctionPrototype {
    base: FunctionObject,
}

define_object_class!(FunctionPrototype, extends: [FunctionObject, Object], methods: {
    initialize: FunctionPrototype::initialize,
    internal_call: Some(FunctionPrototype::internal_call),
    name_for_call_stack: |_| Utf16String::from_utf8("(Function.prototype)"),
    ..FUNCTION_OBJECT_METHODS
});

/// Steps 4 to 6 of Function.prototype.apply, which Reflect.apply shares: calls the function `function_value` with
/// `this_arg` and the elements of `arg_array` (CreateListFromArrayLike) as its arguments.
#[inline(always)]
pub(crate) fn call_with_array_like(
    vm: &Vm,
    function_value: Value,
    this_arg: Value,
    arg_array: Value,
) -> ThrowCompletionOr<Value> {
    let function = function_value.as_function();

    // NOTE: Do the check performed by CreateListFromArrayLike here, so we could avoid branching in optimized code path.
    if !arg_array.is_object() {
        return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAnObject, &[&arg_array]);
    }

    let arg_array_object = arg_array.as_object();

    // 4. Let argList be ? CreateListFromArrayLike(argArray).
    let length = length_of_array_like(vm, &arg_array_object)?;
    throw_if_too_many_arguments(vm, length)?;
    record_forwarded_call_from_native(
        vm,
        function_value.as_cell(),
        CallFeedbackForwarding::Apply,
        usize::try_from(length).unwrap_or(usize::MAX),
    );

    // FIXME: 5. Perform PrepareForTailCall().

    // 6. Return ? Call(func, thisArg, argList).
    with_list_from_array_like(vm, &arg_array_object, length, |arguments| {
        call_function_object(vm, function, this_arg, arguments)
    })?
}

/// Calls `call` with the elements of the array-like `array_like` whose length is `length`, the list that
/// CreateListFromArrayLike makes once it read the length, for the builtins that call or construct functions with the
/// elements of an array-like: Function.prototype.apply, Reflect.apply and Reflect.construct, and JIT code that does
/// what they do. Returns what `call` returns, or the exception reading an element threw.
#[inline(always)]
pub(crate) fn with_list_from_array_like<R>(
    vm: &Vm,
    array_like: &Object,
    length: u64,
    call: impl FnOnce(&[Value]) -> R,
) -> ThrowCompletionOr<R> {
    // NB: A call may change the storage, so this copies the elements first, into storage that clears them from the
    //     stack once the call is done with them.
    let mut arguments = ArgumentStorage::empty();
    // OPTIMIZATION: If the array-like has a simple indexed storage without holes and doesn't interfere with indexed
    //               property access, we can skip looking up its elements and copy them from the storage.
    if !array_like.may_interfere_with_indexed_property_access()
        && array_like.indexed_storage_kind() == IndexedStorageKind::Packed
        && u64::from(array_like.indexed_packed_elements_span_size()) >= length
    {
        // NB: The span may be longer than the list, whose elements are only the first `length` ones.
        arguments.fill(vm, length as usize, |slots| {
            array_like.copy_indexed_packed_elements(slots);
        });
    } else {
        arguments.try_fill(vm, length as usize, |index| {
            array_like.get(vm, &PropertyKey::from_number(index as u64))
        })?;
    }
    Ok(call(&arguments.values()))
}

/// The native functions of Function.prototype.apply and call, which forward their calls to other functions: call
/// feedback records where to, and JIT code calls their targets directly.
pub(crate) static APPLY_FUNCTION: RawNativeFunctionPointer = raw_native!(FunctionPrototype::apply);
pub(crate) static CALL_FUNCTION: RawNativeFunctionPointer = raw_native!(FunctionPrototype::call);
pub(crate) static TO_STRING_FUNCTION: RawNativeFunctionPointer = raw_native!(FunctionPrototype::to_string);

/// The native function of Function.prototype.bind, whose steps JIT code takes through a runtime helper.
pub(crate) static BIND_FUNCTION: RawNativeFunctionPointer = raw_native!(FunctionPrototype::bind);

pub(crate) fn is_native_function(
    vm: &Vm,
    function: &RawNativeFunction,
    native_function: RawNativeFunctionPointer,
) -> bool {
    let address = |pointer: RawNativeFunctionPointer| pointer.map(|pointer| pointer as usize);
    address(function.native_function(vm)) == address(native_function)
}

impl FunctionPrototype {
    /// Whether the function is Function.prototype.call (of any realm).
    pub fn is_call_function(vm: &Vm, function: &RawNativeFunction) -> bool {
        is_native_function(vm, function, CALL_FUNCTION)
    }

    /// Whether the function is Function.prototype.apply (of any realm).
    pub fn is_apply_function(vm: &Vm, function: &RawNativeFunction) -> bool {
        is_native_function(vm, function, APPLY_FUNCTION)
    }

    pub fn new(vm: &Vm, realm: Gc<Realm>) -> FunctionPrototype {
        FunctionPrototype {
            base: FunctionObject::new_with_prototype(
                vm,
                Self::CLASS,
                realm,
                Some(realm.object_prototype()),
                MayInterfereWithIndexedPropertyAccess::No,
            ),
        }
    }

    pub fn create(vm: &Vm, realm: Gc<Realm>) -> Gc<FunctionPrototype> {
        realm.create_object(vm, |_| Self::new(vm, realm))
    }

    fn initialize(object: &Object, vm: &Vm, realm: Gc<Realm>) {
        let names = &NAMES;
        let attr = PropertyAttributes::new(Attribute::WRITABLE | Attribute::CONFIGURABLE);
        object.define_native_function(vm, realm, &names.apply, APPLY_FUNCTION, 2, attr, None);
        object.define_native_function(vm, realm, &names.bind, BIND_FUNCTION, 1, attr, None);
        object.define_native_function(vm, realm, &names.call, CALL_FUNCTION, 1, attr, None);
        object.define_native_function(vm, realm, &names.toString, TO_STRING_FUNCTION, 0, attr, None);
        object.define_native_function(
            vm,
            realm,
            &PropertyKey::from(vm.well_known_symbols().has_instance),
            raw_native!(FunctionPrototype::symbol_has_instance),
            1,
            PropertyAttributes::new(0),
            Some(Builtin::OrdinaryHasInstance),
        );
        object.define_direct_property(
            vm,
            &names.length,
            Value::from_i32(0),
            PropertyAttributes::new(Attribute::CONFIGURABLE),
        );
        object.define_direct_property(
            vm,
            &names.name,
            Value::from_string(PrimitiveString::create(vm, Utf16String::default())),
            PropertyAttributes::new(Attribute::CONFIGURABLE),
        );

        // INTEROP: The specification makes these accessors %ThrowTypeError%, and all major engines have them work for
        //          sloppy functions. Being accessors here keeps them out of what functions report as their own
        //          properties, which scripts that walk object graphs would otherwise follow out of the function.
        object.define_native_accessor(
            vm,
            realm,
            &names.caller,
            raw_native!(FunctionPrototype::legacy_caller_getter),
            raw_native!(FunctionPrototype::legacy_caller_or_arguments_setter),
            PropertyAttributes::new(Attribute::CONFIGURABLE),
        );
        object.define_native_accessor(
            vm,
            realm,
            &names.arguments,
            raw_native!(FunctionPrototype::legacy_arguments_getter),
            raw_native!(FunctionPrototype::legacy_caller_or_arguments_setter),
            PropertyAttributes::new(Attribute::CONFIGURABLE),
        );
    }

    fn legacy_caller_getter(vm: &Vm) -> ThrowCompletionOr<Value> {
        Ok(this_function_with_legacy_caller_and_arguments(vm)?.legacy_caller(vm))
    }

    fn legacy_arguments_getter(vm: &Vm) -> ThrowCompletionOr<Value> {
        Ok(this_function_with_legacy_caller_and_arguments(vm)?.legacy_arguments(vm))
    }

    fn legacy_caller_or_arguments_setter(vm: &Vm) -> ThrowCompletionOr<Value> {
        this_function_with_legacy_caller_and_arguments(vm)?;
        Ok(Value::UNDEFINED)
    }

    #[allow(clippy::unnecessary_wraps, reason = "[[Call]] can throw for other functions")]
    fn internal_call(_: &Object, _: &Vm, _: &ExecutionContext, _: Value) -> ThrowCompletionOr<Value> {
        // The Function prototype object:
        // - accepts any arguments and returns undefined when invoked.
        Ok(Value::UNDEFINED)
    }

    // 20.2.3.1 Function.prototype.apply ( thisArg, argArray ), https://tc39.es/ecma262/#sec-function.prototype.apply
    fn apply(vm: &Vm) -> ThrowCompletionOr<Value> {
        // 1. Let func be the this value.
        let function_value = vm.this_value();

        // 2. If IsCallable(func) is false, throw a TypeError exception.
        if !function_value.is_function() {
            return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAFunction, &[&function_value]);
        }

        let function = function_value.as_function();

        let this_arg = vm.argument(0);
        let arg_array = vm.argument(1);

        // 3. If argArray is undefined or null, then
        if arg_array.is_nullish() {
            record_forwarded_call_from_native(vm, function_value.as_cell(), CallFeedbackForwarding::Apply, 0);

            // FIXME: a. Perform PrepareForTailCall().

            // b. Return ? Call(func, thisArg).
            return call_function_object(vm, function, this_arg, &[]);
        }

        call_with_array_like(vm, function_value, this_arg, arg_array)
    }

    // 20.2.3.2 Function.prototype.bind ( thisArg, ...args ), https://tc39.es/ecma262/#sec-function.prototype.bind
    fn bind(vm: &Vm) -> ThrowCompletionOr<Value> {
        let this_argument = vm.argument(0);

        // 1. Let Target be the this value.
        let target_value = vm.this_value();

        // 2. If IsCallable(Target) is false, throw a TypeError exception.
        if !target_value.is_function() {
            return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAFunction, &[&target_value]);
        }

        let target = target_value.as_function();

        with_arguments_after_the_first(vm, |arguments| {
            let function = Self::bind_function::<true>(vm, target, this_argument, arguments)?;
            Ok(Value::from_object(function.expect("binding that may run code binds")))
        })
    }

    /// Steps 3 to 11 of Function.prototype.bind ( thisArg, ...args ), of a callable Target in the current realm. Where a step may
    /// run other code (a proxy trap or a getter of Target) and `MAY_RUN_CODE` is false, returns `None` instead, having
    /// done nothing observable. JIT code calls it that way.
    ///
    /// NB: `MAY_RUN_CODE` is a constant so that the builtin's copy has none of the branches on it.
    pub(crate) fn bind_function<const MAY_RUN_CODE: bool>(
        vm: &Vm,
        target: Gc<FunctionObject>,
        this_argument: Value,
        arguments: &[Value],
    ) -> ThrowCompletionOr<Option<Gc<BoundFunction>>> {
        let realm = vm.current_realm().expect("a native function runs in a realm");
        // OPTIMIZATION: Functions usually have "length" and "name" as own data properties, which reading runs no code
        //               for. Read both at once then.
        // NB: Without running code, the steps below cannot read them in any other way. So read them before creating F,
        //     so that binding returns None before doing any work where it cannot.
        let own_length_and_name = own_length_and_name(vm, target);
        if !MAY_RUN_CODE && own_length_and_name.is_none() {
            return Ok(None);
        }

        // 3. Let F be ? BoundFunctionCreate(Target, thisArg, args).
        let Some((function, length_and_name_slots)) =
            BoundFunction::create(vm, realm, target, this_argument, arguments, MAY_RUN_CODE)?
        else {
            return Ok(None);
        };

        // 4. Let L be 0.
        let mut length = 0.0;

        // 5. Let targetHasLength be ? HasOwnProperty(Target, "length").
        let target_has_length = own_length_and_name.is_some() || target.has_own_property(vm, &NAMES.length)?;

        // 6. If targetHasLength is true, then
        if target_has_length {
            // a. Let targetLen be ? Get(Target, "length").
            let target_length = match own_length_and_name {
                Some((length, _)) => length,
                None => target.get(vm, &NAMES.length)?,
            };

            // b. If targetLen is a Number, then
            if target_length.is_number() {
                // i. If targetLen is +∞𝔽, then
                if target_length.is_positive_infinity() {
                    // 1. Set L to +∞.
                    length = target_length.as_f64();
                }
                // ii. Else if targetLen is -∞𝔽, then
                else if target_length.is_negative_infinity() {
                    // 1. Set L to 0.
                    length = 0.0;
                }
                // iii. Else,
                else {
                    // 1. Let targetLenAsInt be ! ToIntegerOrInfinity(targetLen).
                    let target_length_as_int = target_length.to_integer_or_infinity(vm).must();

                    // 2. Assert: targetLenAsInt is finite.
                    assert!(!target_length_as_int.is_infinite());

                    // 3. Let argCount be the number of elements in args.
                    let arg_count = arguments.len();

                    // 4. Set L to max(targetLenAsInt - argCount, 0).
                    length = (target_length_as_int - arg_count as f64).max(0.0);
                }
            }
        }

        // 7. Perform SetFunctionLength(F, L).
        match length_and_name_slots {
            LengthAndNameSlots::Premade => {
                function.initialize_direct(BOUND_FUNCTION_LENGTH_OFFSET, Value::from_f64(length));
            }
            LengthAndNameSlots::Absent => function.set_function_length(vm, length),
        }

        // 8. Let targetName be ? Get(Target, "name").
        let target_name = match own_length_and_name {
            Some((_, name)) => name,
            None => target.get(vm, &NAMES.name)?,
        };

        // 9. If targetName is not a String, set targetName to the empty String.
        // 10. Perform SetFunctionName(F, targetName, "bound").
        match length_and_name_slots {
            LengthAndNameSlots::Premade => {
                // OPTIMIZATION: F is not a native function, and targetName is a String by now, so SetFunctionName sets its
                //               "name" to the string-concatenation of "bound", a space and targetName.
                let target_name = if target_name.is_string() {
                    target_name.as_string()
                } else {
                    vm.empty_string()
                };
                function.initialize_direct(
                    BOUND_FUNCTION_NAME_OFFSET,
                    Value::from_string(bound_function_name(vm, target_name)),
                );
            }
            LengthAndNameSlots::Absent => {
                let target_name = if target_name.is_string() {
                    target_name.as_string().utf16_string()
                } else {
                    Utf16String::default()
                };
                function.set_function_name(
                    vm,
                    &ClassElementName::PropertyKey(PropertyKey::from(&target_name)),
                    Some("bound"),
                );
            }
        }

        // 11. Return F.
        Ok(Some(function))
    }

    // 20.2.3.3 Function.prototype.call ( thisArg, ...args ), https://tc39.es/ecma262/#sec-function.prototype.call
    fn call(vm: &Vm) -> ThrowCompletionOr<Value> {
        // 1. Let func be the this value.
        let function_value = vm.this_value();

        // 2. If IsCallable(func) is false, throw a TypeError exception.
        if !function_value.is_function() {
            return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAFunction, &[&function_value]);
        }

        let function = function_value.as_function();

        // FIXME: 3. Perform PrepareForTailCall().

        let this_arg = vm.argument(0);

        // 4. Return ? Call(func, thisArg, args).
        let argument_count = vm.argument_count().saturating_sub(1);
        record_forwarded_call_from_native(
            vm,
            function_value.as_cell(),
            CallFeedbackForwarding::Call,
            argument_count,
        );
        with_arguments_after_the_first(vm, |arguments| call_function_object(vm, function, this_arg, arguments))
    }

    // 20.2.3.5 Function.prototype.toString ( ), https://tc39.es/ecma262/#sec-function.prototype.tostring
    fn to_string(vm: &Vm) -> ThrowCompletionOr<Value> {
        // 1. Let func be the this value.
        let function_value = vm.this_value();

        // OPTIMIZATION: If func is not a function, bail out early. The order of this step is not observable.
        if !function_value.is_function() {
            // 5. Throw a TypeError exception.
            return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAnObjectOfType, &[&"Function"]);
        }

        Ok(Value::from_string(source_text_of_function(
            vm,
            function_value.as_function(),
        )))
    }

    // 20.2.3.6 Function.prototype [ @@hasInstance ] ( V ), https://tc39.es/ecma262/#sec-function.prototype-@@hasinstance
    fn symbol_has_instance(vm: &Vm) -> ThrowCompletionOr<Value> {
        // 1. Let F be the this value.
        // 2. Return ? OrdinaryHasInstance(F, V).
        ordinary_has_instance(vm, vm.argument(0), vm.this_value())
    }
}

/// Steps 2 to 4 of Function.prototype.toString, for a function `function`, which run no code and cannot throw. JIT
/// code calls them through a runtime helper.
#[inline(always)]
pub(crate) fn source_text_of_function(vm: &Vm, function: Gc<FunctionObject>) -> Gc<PrimitiveString> {
    // 2. If Type(func) is Object and func has a [[SourceText]] internal slot and func.[[SourceText]] is a sequence of Unicode code points and HostHasSourceTextAvailable(func) is true, then
    if let Some(ecma_script_function_object) = as_ecmascript_function_object(function) {
        // a. Return CodePointsToString(func.[[SourceText]]).
        return PrimitiveString::create(vm, ecma_script_function_object.source_text());
    }

    // 3. If func is a built-in function object, return an implementation-defined String source code representation of func. The representation must have the syntax of a NativeFunction. Additionally, if func has an [[InitialName]] internal slot and func.[[InitialName]] is a String, the portion of the returned String that would be matched by NativeFunctionAccessor[opt] PropertyName must be the value of func.[[InitialName]].
    if let Some(native_function) = function.as_native_function() {
        // NOTE: once we remove name(), the fallback here can simply be an empty string.
        let name = native_function.initial_name().unwrap_or_else(|| native_function.name());
        return PrimitiveString::create(
            vm,
            concatenate(&[
                Utf16View::Ascii(b"function "),
                Utf16View::of_fly_string(&name),
                Utf16View::Ascii(vm.native_function_source_syntax().body()),
            ]),
        );
    }

    // 4. If Type(func) is Object and IsCallable(func) is true, return an implementation-defined String source code representation of func. The representation must have the syntax of a NativeFunction.
    // NOTE: ProxyObject, BoundFunction, WrappedFunction
    PrimitiveString::create(
        vm,
        concatenate(&[
            Utf16View::Ascii(b"function "),
            Utf16View::Ascii(vm.native_function_source_syntax().body()),
        ]),
    )
}

/// How many arguments bind(), call() and proxies copy onto the stack rather than into a rooted list.
pub(crate) const STACK_ARGUMENT_CAPACITY: usize = 16;

/// The string-concatenation of "bound", a space and `target_name`.
///
/// OPTIMIZATION: Programs bind the same few functions over and over, like the event handlers of each item in a list,
///               and hardly ever look at the names. So share the string between them until the next collection.
fn bound_function_name(vm: &Vm, target_name: Gc<PrimitiveString>) -> Gc<PrimitiveString> {
    let bound = vm.cached_strings().bound;
    if let Some(name) = vm.remembered_key_concatenation(bound, target_name) {
        return name;
    }
    let name = PrimitiveString::create_from_views(vm, &[bound.utf16_string_view(), target_name.utf16_string_view()]);
    vm.remember_key_concatenation(bound, target_name, name);
    name
}

/// The values of "length" and "name" of a function, if both are own data properties that reading runs no code for.
/// Then HasOwnProperty is true and Get returns the value for both of them.
fn own_length_and_name(vm: &Vm, function: Gc<FunctionObject>) -> Option<(Value, Value)> {
    if let Some(length_and_name) =
        as_ecmascript_function_object(function).and_then(|function| function.lazy_length_and_name(vm))
    {
        return Some(length_and_name);
    }
    // OPTIMIZATION: Functions are created with "length" and "name" as their first properties.
    if function.has_ordinary_get_own_property_for(&NAMES.length)
        && !function.has_intrinsic_accessors()
        && let Some([length, name]) = function.shape().lookup_first_properties([&NAMES.length, &NAMES.name])
    {
        let (length, name) = (function.get_direct(length.offset), function.get_direct(name.offset));
        return (!length.is_accessor() && !name.is_accessor()).then_some((length, name));
    }
    Some((
        own_data_property_value(vm, &function, &NAMES.length)?,
        own_data_property_value(vm, &function, &NAMES.name)?,
    ))
}

/// The value of an own data property of `object` named `property_key`, if [[GetOwnProperty]] of the object is the
/// ordinary one for that key and finds such a property. Then HasOwnProperty is true and Get returns that value, and
/// reading it runs no code.
fn own_data_property_value(vm: &Vm, object: &Object, property_key: &PropertyKey) -> Option<Value> {
    if !object.has_ordinary_get_own_property_for(property_key) {
        return None;
    }
    let property = object.storage_get(vm, property_key)?;
    if property.value.is_accessor() {
        return None;
    }
    Some(property.value)
}

/// The arguments of the running native function after its first, which the spec calls ...args.
/// Copy them off the interpreter stack before invoking code that can run JavaScript. The collector scans the
/// native stack, so short argument lists need no separately rooted storage.
fn with_arguments_after_the_first<T>(vm: &Vm, callback: impl FnOnce(&[Value]) -> T) -> T {
    let count = vm.argument_count().saturating_sub(1);
    if count <= STACK_ARGUMENT_CAPACITY {
        let mut arguments = [Value::UNDEFINED; STACK_ARGUMENT_CAPACITY];
        let arguments = &mut arguments[..count];
        for (index, argument) in arguments.iter_mut().enumerate() {
            *argument = vm.argument(index + 1);
        }
        return callback(arguments);
    }
    let arguments = MarkedVec::with_capacity(vm, count);
    for index in 0..count {
        arguments.push(vm.argument(index + 1));
    }
    callback(&arguments.values())
}
