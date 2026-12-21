/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libgc_api::Trace;

use crate::gc::class::{GcCell, define_cell};
use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::object::Object;
use crate::layout::value::Value;
use crate::layout_forward::RawNativeFunctionPointer;
use crate::runtime::abstract_operations::get_prototype_from_constructor;
use crate::runtime::common_property_names::NAMES;
use crate::runtime::completion::ThrowCompletionOr;
use crate::runtime::error::{
    Error, ErrorKind, EvalError, InternalError, RangeError, ReferenceError, SyntaxError, TypeError, URIError,
};
use crate::runtime::error_data::{DEFAULT_STACK_TRACE_LIMIT, ErrorData, SkippedFrames};
use crate::runtime::error_prototype::stack_string_of;
use crate::runtime::error_types::ErrorType;
use crate::runtime::function_object::FunctionObject;
use crate::runtime::intrinsics::Intrinsics;
use crate::runtime::native_function::{NativeFunction, define_native_function_class, raw_native};
use crate::runtime::primitive_string::PrimitiveString;
use crate::runtime::property_attributes::{Attribute, PropertyAttributes};
use crate::runtime::property_descriptor::PropertyDescriptor;
use crate::runtime::realm::Realm;

#[repr(C)]
#[derive(Trace)]
pub struct ErrorConstructor {
    base: NativeFunction,
}

define_native_function_class!(
    ErrorConstructor,
    initialize: ErrorConstructor::initialize,
    call: ErrorConstructor::call,
    construct: ErrorConstructor::construct
);

pub(crate) static IS_ERROR_FUNCTION: RawNativeFunctionPointer = raw_native!(ErrorConstructor::is_error);

// 20.5.2.1 Error.isError ( arg ), https://tc39.es/ecma262/#sec-error.iserror
pub fn is_error(argument: Value) -> bool {
    // 1. If arg is not an Object, return false.
    if !argument.is_object() {
        return false;
    }

    // 2. If arg does not have an [[ErrorData]] internal slot, return false.
    if !argument.as_object().has_error_data() {
        return false;
    }

    // 3. Return true.
    true
}

impl ErrorConstructor {
    pub fn create(vm: &Vm, realm: Gc<Realm>) -> Gc<ErrorConstructor> {
        realm.create_object(vm, |_| ErrorConstructor {
            base: NativeFunction::new_with_prototype(
                vm,
                Self::CLASS,
                realm,
                realm.function_prototype(),
                Some(NAMES.Error.as_string().clone()),
            ),
        })
    }

    fn initialize(object: &Object, vm: &Vm, realm: Gc<Realm>) {
        // 20.5.2.1 Error.prototype, https://tc39.es/ecma262/#sec-error.prototype
        object.define_direct_property(
            vm,
            &NAMES.prototype,
            Value::from_object(realm.intrinsics().error_prototype(vm)),
            PropertyAttributes::new(0),
        );

        object.define_direct_property(
            vm,
            &NAMES.length,
            Value::from_i32(1),
            PropertyAttributes::new(Attribute::CONFIGURABLE),
        );

        // NB: Not in the specification, but the other engines have it: how many frames the stack of a new error keeps.
        object.define_direct_property(
            vm,
            &NAMES.stackTraceLimit,
            Value::from_i32(DEFAULT_STACK_TRACE_LIMIT),
            PropertyAttributes::new(Attribute::WRITABLE | Attribute::ENUMERABLE | Attribute::CONFIGURABLE),
        );

        let attributes = PropertyAttributes::new(Attribute::WRITABLE | Attribute::CONFIGURABLE);
        object.define_native_function(vm, realm, &NAMES.isError, IS_ERROR_FUNCTION, 1, attributes, None);
        object.define_native_function(
            vm,
            realm,
            &NAMES.captureStackTrace,
            raw_native!(ErrorConstructor::capture_stack_trace),
            2,
            attributes,
            None,
        );
    }

    // 20.5.1.1 Error ( message [ , options ] ), https://tc39.es/ecma262/#sec-error-message
    fn call(function: &NativeFunction, vm: &Vm) -> ThrowCompletionOr<Value> {
        // 1. If NewTarget is undefined, let newTarget be the active function object; else let newTarget be NewTarget.
        Ok(Value::from_object(Self::construct(
            function,
            vm,
            function.as_function_object_gc(),
        )?))
    }

    // 20.5.1.1 Error ( message [ , options ] ), https://tc39.es/ecma262/#sec-error-message
    fn construct(_: &NativeFunction, vm: &Vm, new_target: Gc<FunctionObject>) -> ThrowCompletionOr<Gc<Object>> {
        let realm = vm.current_realm().expect("a constructor runs in a realm");

        let message = vm.argument(0);
        let options = vm.argument(1);

        // 2. Let O be ? OrdinaryCreateFromConstructor(newTarget, "%Error.prototype%", « [[ErrorData]] »).
        let prototype = get_prototype_from_constructor(vm, new_target, Intrinsics::error_prototype)?;
        let error = realm.create_object(vm, |_| {
            Error::new_in_constructor(vm, realm, Error::CLASS, prototype, new_target)
        });

        // 3. If message is not undefined, then
        if !message.is_undefined() {
            // a. Let msg be ? ToString(message).
            let msg = message.to_utf16_string(vm)?;

            // b. Perform CreateNonEnumerableDataPropertyOrThrow(O, "message", msg).
            error.create_non_enumerable_data_property_or_throw(
                vm,
                &NAMES.message,
                Value::from_string(PrimitiveString::create(vm, msg)),
            );
        }

        // 4. Perform ? InstallErrorCause(O, options).
        error.install_error_cause(vm, options)?;

        // 5. Return O.
        Ok(error.upcast())
    }

    // NB: Not in the specification, but the other engines have it: Error.captureStackTrace(object, function) gives
    //     object an own "stack" with the frames of the running code below the innermost frame of function, or below
    //     this function's own frame when function is not a function. The stack is a string made at once, in a data
    //     property, as some engines do; the others have an accessor.
    fn capture_stack_trace(vm: &Vm) -> ThrowCompletionOr<Value> {
        let object_value = vm.argument(0);
        if !object_value.is_object() {
            return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAnObject, &[&object_value]);
        }
        let object = object_value.as_object();

        // NB: As the other engines do, refuse a non-extensible object even when it has a "stack" property already.
        if !object.is_extensible(vm)? {
            return vm.throw_completion(ErrorKind::TypeError, ErrorType::ObjectIsNotExtensible, &[&NAMES.stack]);
        }

        // NB: A bound function or a proxy has no frame of its own, so it counts as no function at all.
        let function = vm.argument(1);
        let skipped_frames = if function.is_function()
            && !function.as_object().is_bound_function()
            && !function.as_object().is_proxy_object()
        {
            SkippedFrames::UpToFrameOf(function.as_function())
        } else {
            SkippedFrames::Count(1)
        };

        // NB: The stack is that of the object's realm, whose script may read it, as for an error of that realm.
        let error_data = ErrorData::new_skipping(vm, Some(object.shape().realm()), skipped_frames);
        let stack = if error_data.has_stack() {
            Value::from_string(PrimitiveString::create(vm, stack_string_of(vm, &object, &error_data)?))
        } else {
            Value::UNDEFINED
        };
        object.define_property_or_throw(
            vm,
            &NAMES.stack,
            &mut PropertyDescriptor {
                value: Some(stack),
                writable: Some(true),
                enumerable: Some(false),
                configurable: Some(true),
                ..PropertyDescriptor::default()
            },
        )?;
        Ok(Value::UNDEFINED)
    }

    // 20.5.2.1 Error.isError ( arg ), https://tc39.es/ecma262/#sec-error.iserror
    #[allow(clippy::unnecessary_wraps, reason = "native functions can throw")]
    fn is_error(vm: &Vm) -> ThrowCompletionOr<Value> {
        Ok(Value::from_bool(is_error(vm.argument(0))))
    }
}

macro_rules! define_native_error_constructors {
    ($($constructor:ident: $class:ident, $name:ident, $prototype:ident;)*) => {
        $(
            #[repr(C)]
            #[derive(Trace)]
            pub struct $constructor {
                base: NativeFunction,
            }

            define_native_function_class!(
                $constructor,
                initialize: $constructor::initialize,
                call: $constructor::call,
                construct: $constructor::construct
            );

            impl $constructor {
                pub fn create(vm: &Vm, realm: Gc<Realm>) -> Gc<$constructor> {
                    realm.create_object(
                        vm,
                        |_| $constructor {
                            base: NativeFunction::new_with_prototype(vm, Self::CLASS, realm, realm.intrinsics().error_constructor(vm).upcast(), Some(NAMES.$name.as_string().clone())),
                        },
                    )
                }

                fn initialize(object: &Object, vm: &Vm, realm: Gc<Realm>) {
                    // 20.5.6.2.1 NativeError.prototype, https://tc39.es/ecma262/#sec-nativeerror.prototype
                    object.define_direct_property(
                        vm,
                        &NAMES.prototype,
                        Value::from_object(realm.intrinsics().$prototype(vm)),
                        PropertyAttributes::new(0),
                    );

                    object.define_direct_property(
                        vm,
                        &NAMES.length,
                        Value::from_i32(1),
                        PropertyAttributes::new(Attribute::CONFIGURABLE),
                    );
                }

                // 20.5.6.1.1 NativeError ( message [ , options ] ), https://tc39.es/ecma262/#sec-nativeerror
                fn call(function: &NativeFunction, vm: &Vm) -> ThrowCompletionOr<Value> {
                    // 1. If NewTarget is undefined, let newTarget be the active function object; else let newTarget be NewTarget.
                    Ok(Value::from_object(Self::construct(
                        function,
                        vm,
                        function.as_function_object_gc(),
                    )?))
                }

                // 20.5.6.1.1 NativeError ( message [ , options ] ), https://tc39.es/ecma262/#sec-nativeerror
                fn construct(
                    _: &NativeFunction,
                    vm: &Vm,
                    new_target: Gc<FunctionObject>,
                ) -> ThrowCompletionOr<Gc<Object>> {
                    let realm = vm.current_realm().expect("a constructor runs in a realm");

                    let message = vm.argument(0);
                    let options = vm.argument(1);

                    // 2. Let O be ? OrdinaryCreateFromConstructor(newTarget, "%NativeError.prototype%", « [[ErrorData]] »).
                    let prototype = get_prototype_from_constructor(vm, new_target, Intrinsics::$prototype)?;
                    let error = realm.create_object(vm, |_| $class::new_in_constructor(vm, realm, prototype, new_target));

                    // 3. If message is not undefined, then
                    if !message.is_undefined() {
                        // a. Let msg be ? ToString(message).
                        let msg = message.to_utf16_string(vm)?;

                        // b. Perform CreateNonEnumerableDataPropertyOrThrow(O, "message", msg).
                        error.create_non_enumerable_data_property_or_throw(
                            vm,
                            &NAMES.message,
                            Value::from_string(PrimitiveString::create(vm, msg)),
                        );
                    }

                    // 4. Perform ? InstallErrorCause(O, options).
                    error.install_error_cause(vm, options)?;

                    // 5. Return O.
                    Ok(error.upcast())
                }
            }
        )*
    };
}

define_native_error_constructors! {
    EvalErrorConstructor: EvalError, EvalError, eval_error_prototype;
    InternalErrorConstructor: InternalError, InternalError, internal_error_prototype;
    RangeErrorConstructor: RangeError, RangeError, range_error_prototype;
    ReferenceErrorConstructor: ReferenceError, ReferenceError, reference_error_prototype;
    SyntaxErrorConstructor: SyntaxError, SyntaxError, syntax_error_prototype;
    TypeErrorConstructor: TypeError, TypeError, type_error_prototype;
    URIErrorConstructor: URIError, URIError, uri_error_prototype;
}
