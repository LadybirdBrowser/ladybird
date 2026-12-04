/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Callback function values, https://webidl.spec.whatwg.org/#idl-callback-function, and callback interface values,
//! https://webidl.spec.whatwg.org/#idl-callback-interface, which LibWeb's C++ code represents as a WebIDL::CallbackType:
//! the object and its callback context.

use core::ffi::c_void;
use core::ptr::NonNull;

use libjs_rust::api::{
    ErrorKind, ErrorType, ForeignCellSlot, Gc, Object, RawNativeFunctionResult, Realm, ThrowCompletionOr, Trace, Value,
    Vm,
};

use crate::bindings::CallContext;
use crate::bindings::conversions::ToJs;
use crate::bindings::promise::{WebIdlPromise, promise_from_abi};

unsafe extern "C" {
    /// A new WebIDL::CallbackType of the object, whose callback context is the incumbent settings object.
    fn web_bindings_create_callback_function(callable: *mut c_void, returns_promise: bool) -> *mut c_void;

    /// WebIDL::invoke_callback() of the WebIDL::CallbackType with the this value, if `has_this_value`, and the
    /// arguments.
    fn web_bindings_invoke_callback_function(
        callback: *mut c_void,
        has_this_value: bool,
        this_value: u64,
        arguments: ak::Span<'_, Value>,
    ) -> RawNativeFunctionResult;

    /// WebIDL::invoke_callback() of the WebIDL::CallbackType with the this value, if `has_this_value`, the arguments
    /// and the "report" exception behavior.
    fn web_bindings_invoke_callback_function_and_report(
        callback: *mut c_void,
        has_this_value: bool,
        this_value: u64,
        arguments: ak::Span<'_, Value>,
    );

    /// The realm of the callback context of the WebIDL::CallbackType, https://webidl.spec.whatwg.org/#dfn-callback-context
    fn web_bindings_callback_context_realm(callback: *mut c_void) -> *mut c_void;

    /// The callback function object of the WebIDL::CallbackType.
    fn web_bindings_callback_function_callback(callback: *mut c_void) -> *mut c_void;

    /// WebIDL::call_user_object_operation() of the WebIDL::CallbackType, a callback interface value, with the operation
    /// named by the `operation_name_length` ASCII bytes at `operation_name`, no this value and the arguments.
    fn web_bindings_call_user_object_operation(
        callback: *mut c_void,
        operation_name: *const u8,
        operation_name_length: usize,
        arguments: ak::Span<'_, Value>,
    ) -> RawNativeFunctionResult;

    /// The associated realm of the WebIDL::CallbackType, https://webidl.spec.whatwg.org/#dfn-associated-realm
    fn web_bindings_callback_associated_realm(callback: *mut c_void) -> *mut c_void;

    /// WebIDL::invoke_promise_callback() of the WebIDL::CallbackType, whose return type is a promise type, with the this
    /// value, if `has_this_value`, and the arguments.
    fn web_bindings_invoke_promise_callback_function(
        callback: *mut c_void,
        has_this_value: bool,
        this_value: u64,
        arguments: ak::Span<'_, Value>,
    ) -> *mut c_void;
}

/// A callback function value, https://webidl.spec.whatwg.org/#idl-callback-function
#[derive(Clone, Trace)]
pub(crate) struct CallbackFunction(CallbackType);

/// A callback function value whose return type is a promise type.
#[derive(Clone, Trace)]
pub(crate) struct PromiseCallbackFunction(CallbackType);

/// A callback interface value, https://webidl.spec.whatwg.org/#idl-callback-interface
#[derive(Clone, Trace)]
pub(crate) struct CallbackInterface(CallbackType);

/// The WebIDL::CallbackType of a callback function value or a callback interface value.
#[derive(Trace)]
struct CallbackType(ForeignCellSlot);

impl Clone for CallbackType {
    fn clone(&self) -> Self {
        // SAFETY: The slot keeps the callback alive.
        unsafe { Self::from_raw(self.0.as_ptr()) }
    }
}

impl CallbackType {
    /// # Safety
    ///
    /// `callback` must be a live WebIDL::CallbackType.
    unsafe fn from_raw(callback: *mut c_void) -> Self {
        let slot = ForeignCellSlot::empty();
        // SAFETY: The caller passes a live WebIDL::CallbackType, a cell of the heap.
        unsafe { slot.set(Some(NonNull::new(callback).expect("LibWeb passes a callback"))) };
        Self(slot)
    }

    // https://webidl.spec.whatwg.org/#js-callback-function
    fn from_js(vm: &Vm, value: Value, returns_promise: bool) -> ThrowCompletionOr<Self> {
        // 1. If the result of calling IsCallable(V) is false and the conversion to an IDL value is not being performed
        //    due to V being assigned to an attribute whose type is a nullable callback function that is annotated with
        //    [LegacyTreatNonObjectAsNull], then throw a TypeError.
        if !value.is_function() {
            return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAFunction, &[&value]);
        }

        // 2. Return the IDL callback function type value that represents a reference to the same object that V
        //    represents, with the incumbent realm as the callback context.
        // SAFETY: The value is a live object.
        Ok(unsafe {
            Self::from_raw(web_bindings_create_callback_function(
                value.as_object().as_ptr().cast(),
                returns_promise,
            ))
        })
    }
}

impl CallbackFunction {
    pub(crate) fn as_ptr(&self) -> *mut c_void {
        self.0.0.as_ptr()
    }

    /// # Safety
    ///
    /// `callback` must be a live WebIDL::CallbackType of a callback function.
    pub(crate) unsafe fn from_raw(callback: *mut c_void) -> Self {
        // SAFETY: Guaranteed by the caller.
        Self(unsafe { CallbackType::from_raw(callback) })
    }

    /// The callback function value of a JS value, https://webidl.spec.whatwg.org/#js-callback-function
    pub(crate) fn from_js(vm: &Vm, value: Value) -> ThrowCompletionOr<Self> {
        CallbackType::from_js(vm, value, false).map(Self)
    }

    /// Invokes the callback function with the this value and the arguments, https://webidl.spec.whatwg.org/#invoke-a-callback-function
    pub(crate) fn invoke(&self, this_value: Option<Value>, arguments: &[Value]) -> ThrowCompletionOr<Value> {
        // SAFETY: The slot keeps the callback alive, and the values are live for the call.
        unsafe {
            web_bindings_invoke_callback_function(
                self.0.0.as_ptr(),
                this_value.is_some(),
                this_value.unwrap_or(Value::UNDEFINED).to_raw(),
                ak::Span::new(arguments),
            )
        }
        .into_completion()
    }

    /// Invokes the callback function with the arguments and "report", https://webidl.spec.whatwg.org/#invoke-a-callback-function
    pub(crate) fn invoke_and_report(&self, arguments: &[Value]) {
        // SAFETY: The slot keeps the callback alive, and the values are live for the call.
        unsafe {
            web_bindings_invoke_callback_function_and_report(
                self.0.0.as_ptr(),
                false,
                Value::UNDEFINED.to_raw(),
                ak::Span::new(arguments),
            );
        }
    }

    /// Invokes the callback function with the this value, the arguments and "report", https://webidl.spec.whatwg.org/#invoke-a-callback-function
    pub(crate) fn invoke_with_this_and_report(&self, this_value: Value, arguments: &[Value]) {
        // SAFETY: The slot keeps the callback alive, and the values are live for the call.
        unsafe {
            web_bindings_invoke_callback_function_and_report(
                self.0.0.as_ptr(),
                true,
                this_value.to_raw(),
                ak::Span::new(arguments),
            );
        }
    }

    /// The realm of the callback context, https://webidl.spec.whatwg.org/#dfn-callback-context
    pub(crate) fn callback_context_realm(&self) -> Gc<Realm> {
        // SAFETY: The slot keeps the callback alive, and LibWeb returns the live realm of its callback context.
        unsafe {
            Gc::from_non_null(
                NonNull::new(web_bindings_callback_context_realm(self.0.0.as_ptr()).cast())
                    .expect("a callback context has a realm"),
            )
        }
    }

    pub(crate) fn callback_realm(&self) -> Gc<Realm> {
        self.callback_object().shape().realm()
    }

    /// The callback function object, https://webidl.spec.whatwg.org/#dfn-callback-function
    pub(crate) fn callback_object(&self) -> Gc<Object> {
        // SAFETY: The slot keeps the callback alive, and LibWeb returns its live callback function object.
        let callback = unsafe { web_bindings_callback_function_callback(self.0.0.as_ptr()) };
        // SAFETY: The callback function object is live.
        unsafe { Gc::from_non_null(NonNull::new(callback.cast()).expect("a callback has a function object")) }
    }
}

/// https://webidl.spec.whatwg.org/#js-callback-function
impl ToJs for CallbackFunction {
    fn to_js(self, _: &CallContext) -> ThrowCompletionOr<Value> {
        // The result of converting an IDL callback function type value to a JS value is the callback function object.
        Ok(Value::from_object(self.callback_object()))
    }
}

impl CallbackInterface {
    // https://webidl.spec.whatwg.org/#js-callback-interface
    pub(crate) fn from_js(vm: &Vm, value: Value) -> ThrowCompletionOr<Self> {
        // 1. If V is not an Object, then throw a TypeError.
        if !value.is_object() {
            return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAnObject, &[&value]);
        }

        // 2. Return the IDL callback interface type value that represents a reference to V, with the incumbent realm
        //    as the callback context.
        // SAFETY: The value is a live object.
        Ok(Self(unsafe {
            CallbackType::from_raw(web_bindings_create_callback_function(
                value.as_object().as_ptr().cast(),
                false,
            ))
        }))
    }

    /// The WebIDL::CallbackType, which this keeps alive.
    pub(crate) fn as_ptr(&self) -> *mut c_void {
        self.0.0.as_ptr()
    }

    /// Calls the user object's operation `operation_name`, an ASCII string, with the arguments,
    /// https://webidl.spec.whatwg.org/#call-a-user-objects-operation
    pub(crate) fn call_user_object_operation(
        &self,
        operation_name: &str,
        arguments: &[Value],
    ) -> ThrowCompletionOr<Value> {
        // SAFETY: The slot keeps the callback alive, and the name and the values are live for the call.
        unsafe {
            web_bindings_call_user_object_operation(
                self.0.0.as_ptr(),
                operation_name.as_ptr(),
                operation_name.len(),
                ak::Span::new(arguments),
            )
        }
        .into_completion()
    }

    /// The object of the callback interface value.
    pub(crate) fn callback_object(&self) -> Gc<Object> {
        // SAFETY: The slot keeps the callback alive, and LibWeb returns its live object.
        unsafe {
            Gc::from_non_null(
                NonNull::new(web_bindings_callback_function_callback(self.0.0.as_ptr()).cast())
                    .expect("a callback has an object"),
            )
        }
    }

    /// https://webidl.spec.whatwg.org/#dfn-associated-realm
    pub(crate) fn associated_realm(&self) -> Gc<Realm> {
        // SAFETY: The slot keeps the callback alive, and LibWeb returns its live associated realm.
        unsafe {
            Gc::from_non_null(
                NonNull::new(web_bindings_callback_associated_realm(self.0.0.as_ptr()).cast())
                    .expect("a callback has an associated realm"),
            )
        }
    }
}

/// The object of a callback interface value that the binding of a member of a node, range or event target interface
/// receives, https://webidl.spec.whatwg.org/#js-callback-interface, without the WebIDL::CallbackType that represents
/// the value. An implementation that keeps the value makes that from the object, with the incumbent realm as its
/// callback context, before it returns, while the incumbent realm is the one at the conversion.
///
/// NB: A CallbackInterfaceObject lives only on the stack, where the conservative scan keeps the object alive.
#[derive(Clone, Copy)]
pub(crate) struct CallbackInterfaceObject(Gc<Object>);

impl CallbackInterfaceObject {
    // https://webidl.spec.whatwg.org/#js-callback-interface
    #[inline(always)]
    pub(crate) fn from_js(vm: &Vm, value: Value) -> ThrowCompletionOr<Self> {
        // 1. If V is not an Object, then throw a TypeError.
        if !value.is_object() {
            return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAnObject, &[&value]);
        }

        // 2. Return the IDL callback interface type value that represents a reference to V, with the incumbent realm
        //    as the callback context.
        // NB: The implementation makes the WebIDL::CallbackType of that value where it keeps it, see above.
        Ok(Self(value.as_object()))
    }

    /// The object, which compares as the callback interface value does.
    #[inline(always)]
    pub(crate) fn object(&self) -> Gc<Object> {
        self.0
    }
}

impl PromiseCallbackFunction {
    pub(crate) fn as_ptr(&self) -> *mut c_void {
        self.0.0.as_ptr()
    }

    /// The callback function value of a JS value, https://webidl.spec.whatwg.org/#js-callback-function
    pub(crate) fn from_js(vm: &Vm, value: Value) -> ThrowCompletionOr<Self> {
        CallbackType::from_js(vm, value, true).map(Self)
    }

    /// Invokes the callback function with the this value and the arguments, https://webidl.spec.whatwg.org/#invoke-a-callback-function:
    /// the promise that it returns, or one rejected with what it throws.
    pub(crate) fn invoke(&self, this_value: Option<Value>, arguments: &[Value]) -> WebIdlPromise {
        // SAFETY: The slot keeps the callback alive, and the values are live for the call.
        //         LibWeb returns a live promise.
        unsafe {
            promise_from_abi(web_bindings_invoke_promise_callback_function(
                self.0.0.as_ptr(),
                this_value.is_some(),
                this_value.unwrap_or(Value::UNDEFINED).to_raw(),
                ak::Span::new(arguments),
            ))
        }
    }
}
