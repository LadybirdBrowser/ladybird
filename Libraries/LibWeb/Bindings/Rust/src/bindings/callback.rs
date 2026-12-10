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
    EmbedderCell, EmbedderClass, EmbedderValue, ErrorKind, ErrorType, ForeignCellMember, Gc, Member, Object,
    PropertyKey, Realm, ScriptOrModule, ThrowCompletionOr, Trace, Value, Vm, call, construct,
};

use crate::bindings::conversions::{ToJs, to_promise_in_realm};
use crate::bindings::cpp_cell::{LentCppCell, cpp_class};
use crate::bindings::environment_settings_object::{CppEnvironmentSettingsObject, settings_object_of_realm};
use crate::bindings::global_object::window_from_global_object;
use crate::bindings::interface::report_an_exception_to_global_object;
use crate::bindings::promise::{WebIdlPromise, create_rejected_promise};
use crate::bindings::realm_data::is_of_another_world;
use crate::bindings::world::{
    self, ArgumentValues, BrandedCallContext, CallbackArguments, StoredPromise, StoredValue, ToWorldValue,
};
use crate::bindings::world_boundary::verify_value_is_of_world_of_realm;
use crate::bindings::{CallContext, Exception, WebIdlResult};
use crate::html::environments::{
    clean_up_after_running_a_callback, clean_up_after_running_script, incumbent_settings_object,
    prepare_to_run_a_callback, prepare_to_run_script, run_in_realm_of_world,
};

unsafe extern "C" {
    /// Whether the origins of the settings objects are same origin-domain.
    fn web_bindings_settings_objects_are_same_origin_domain(
        settings_object: *mut c_void,
        other_settings_object: *mut c_void,
    ) -> bool;

    /// Whether the settings object is that of a Window whose associated Document is not fully active.
    fn web_bindings_is_settings_object_of_inactive_window(settings_object: *mut c_void) -> bool;
}

/// The offset of the callback context in a WebIDL::CallbackType, at which CallbackType.cpp reads it.
const CALLBACK_CONTEXT_OFFSET: usize = 12;

const _: () = assert!(
    EmbedderCell::<CallbackTypeData>::VALUE_OFFSET + core::mem::offset_of!(CallbackTypeData, callback_context)
        == CALLBACK_CONTEXT_OFFSET
);
const _: () = assert!(
    EmbedderCell::<CallbackTypeData>::VALUE_OFFSET + core::mem::offset_of!(CallbackTypeData, callback)
        == libweb_rust::dom::event_listeners::CALLBACK_TYPE_CALLBACK_OFFSET
);
const _: () = assert!(size_of::<EmbedderCell<CallbackTypeData>>() == 24);

/// What a WebIDL::CallbackType holds: the object of a callback function value or a callback interface value, and its
/// callback context, https://webidl.spec.whatwg.org/#dfn-callback-context
#[repr(C)]
#[derive(Trace)]
struct CallbackTypeData {
    callback_context: ForeignCellMember,
    callback: Member<Object>,
}

static CALLBACK_TYPE_CLASS: EmbedderClass<CallbackTypeData> = EmbedderClass::new("CallbackType");

impl EmbedderValue for CallbackTypeData {
    const CLASS: &'static EmbedderClass<Self> = &CALLBACK_TYPE_CLASS;
}

/// What invoking a callback function does with an exception that the callback throws,
/// https://webidl.spec.whatwg.org/#invoke-a-callback-function
#[derive(Clone, Copy, PartialEq, Eq)]
enum ExceptionBehavior {
    Rethrow,
    Report,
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

/// The value converted to an EventHandler, as the start of the cell of its WebIDL::CallbackType for C++ to keep alive, or
/// null. https://html.spec.whatwg.org/multipage/webappapis.html#event-handler-idl-attributes
pub(crate) fn event_handler_value(vm: &Vm, value: Value) -> *mut c_void {
    // NB: EventHandler is [LegacyTreatNonObjectAsNull], so a value that is not an object sets the handler to null. The
    //     callback function value of an object has the incumbent settings object as its callback context.
    //     https://webidl.spec.whatwg.org/#js-callback-function
    if !value.is_object() {
        return core::ptr::null_mut();
    }
    create_callback_type(vm, value.as_object(), &incumbent_settings_object(vm))
}

/// A new WebIDL::CallbackType of the object, with the callback context, as the start of its cell, for C++ to keep alive.
pub(crate) fn create_callback_type(
    vm: &Vm,
    callback: Gc<Object>,
    callback_context: &CppEnvironmentSettingsObject,
) -> *mut c_void {
    CallbackType::create(vm, callback, callback_context).as_ptr()
}

/// The WebIDL::CallbackType of a callback function value or a callback interface value, which C++ names as a
/// GC::ForeignCell.
#[derive(Clone, Copy, Trace)]
struct CallbackType(Gc<EmbedderCell<CallbackTypeData>>);

impl CallbackType {
    /// A new WebIDL::CallbackType of the object, with the callback context.
    fn create(vm: &Vm, callback: Gc<Object>, callback_context: &CppEnvironmentSettingsObject) -> Self {
        let callback_context = NonNull::new(callback_context.as_ptr()).expect("a settings object is a cell");
        Self(CALLBACK_TYPE_CLASS.allocate(vm, |_| CallbackTypeData {
            // SAFETY: The settings object is a live cell of the heap.
            callback_context: unsafe { ForeignCellMember::new(callback_context) },
            callback: Member::new(callback),
        }))
    }

    /// # Safety
    ///
    /// `callback` must be a live WebIDL::CallbackType.
    #[inline(always)]
    unsafe fn from_raw(callback: *mut c_void) -> Self {
        let callback = NonNull::new(callback).expect("LibWeb passes a callback");
        // SAFETY: The caller passes a live WebIDL::CallbackType, a cell of the class.
        debug_assert!(unsafe { CALLBACK_TYPE_CLASS.downcast(callback) }.is_some());
        // SAFETY: As above.
        Self(unsafe { Gc::from_non_null(callback.cast()) })
    }

    // https://webidl.spec.whatwg.org/#js-callback-function
    fn from_js(vm: &Vm, value: Value) -> ThrowCompletionOr<Self> {
        // 1. If the result of calling IsCallable(V) is false and the conversion to an IDL value is not being performed
        //    due to V being assigned to an attribute whose type is a nullable callback function that is annotated with
        //    [LegacyTreatNonObjectAsNull], then throw a TypeError.
        if !value.is_function() {
            return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAFunction, &[&value]);
        }

        // 2. Return the IDL callback function type value that represents a reference to the same object that V
        //    represents, with the incumbent realm as the callback context.
        Ok(Self::create(vm, value.as_object(), &incumbent_settings_object(vm)))
    }

    fn as_ptr(&self) -> *mut c_void {
        self.0.as_ptr().cast()
    }

    /// The object of the callback function value or the callback interface value.
    #[inline(always)]
    fn callback_object(&self) -> Gc<Object> {
        self.0.callback.get()
    }

    /// https://webidl.spec.whatwg.org/#dfn-associated-realm
    fn associated_realm(&self) -> Gc<Realm> {
        let object = self.callback_object();
        let realm = object.shape().realm();
        if object.is_function() {
            return realm;
        }

        // NB: The specification leaves the realm of an object that is neither a platform object nor a function
        //     underspecified. Ours is the realm of its shape, which an object created with a cross-origin prototype
        //     takes from that prototype. So, matching other engines, it is kept only if it is same origin-domain with
        //     the callback context.
        // AD-HOC: This also applies to a cross-origin WindowProxy or Location itself, whose relevant realm the
        //         specification would enter. See https://github.com/whatwg/webidl/issues/1640.
        let callback_context = self.callback_context();
        // SAFETY: Both settings objects are live.
        if unsafe {
            web_bindings_settings_objects_are_same_origin_domain(
                settings_object_of_realm(Vm::of_this_thread(), realm).as_ptr(),
                callback_context.as_ptr(),
            )
        } {
            return realm;
        }
        callback_context.realm()
    }

    /// https://webidl.spec.whatwg.org/#dfn-callback-context
    #[inline(always)]
    fn callback_context(&self) -> CppEnvironmentSettingsObject {
        // SAFETY: The callback keeps its callback context, a live settings object, alive.
        unsafe { CppEnvironmentSettingsObject::from_raw(self.0.callback_context.get().as_ptr()) }
    }

    /// Prepares to run script with the settings object of the realm, and to run a callback with the callback's callback
    /// context, and returns the realm's settings object, unless `refuse_from_inactive_window` is true and the realm's
    /// global object is a Window whose associated Document is not fully active, when it returns the NotSupportedError to
    /// complete with instead.
    fn prepare_to_run(
        &self,
        vm: &Vm,
        realm: Gc<Realm>,
        refuse_from_inactive_window: bool,
    ) -> Result<CppEnvironmentSettingsObject, Exception> {
        // Let relevant settings be realm’s settings object.
        let relevant_settings = settings_object_of_realm(vm, realm);

        // Let stored settings be value’s callback context.
        let stored_settings = self.callback_context();

        // AD-HOC: See CallbackType::invoke().
        // SAFETY: The settings object is live.
        if refuse_from_inactive_window
            && unsafe { web_bindings_is_settings_object_of_inactive_window(relevant_settings.as_ptr()) }
        {
            return Err(Exception::Dom(
                "NotSupportedError",
                ak::Utf16String::from_utf8("Cannot run a callback from a window whose document is not fully active"),
            ));
        }

        // Prepare to run script with relevant settings.
        prepare_to_run_script(vm, &relevant_settings);

        // Prepare to run a callback with stored settings.
        prepare_to_run_a_callback(vm, &stored_settings);

        Ok(relevant_settings)
    }

    /// Cleans up after running a callback with the callback's callback context, and after running script with the
    /// relevant settings.
    fn clean_up_after_running(&self, vm: &Vm, relevant_settings: &CppEnvironmentSettingsObject) {
        // 1. Clean up after running a callback with stored settings.
        clean_up_after_running_a_callback(vm, &self.callback_context());

        // 2. Clean up after running script with relevant settings.
        clean_up_after_running_script(vm, relevant_settings);
    }

    /// The steps of invoking the callback function that are the same for every return type,
    /// https://webidl.spec.whatwg.org/#invoke-a-callback-function: the realm of the callback, and the completion, whose
    /// value is converted to the return type with `convert`.
    // https://whatpr.org/webidl/1437.html#invoke-a-callback-function
    fn invoke<T>(
        &self,
        vm: &Vm,
        this_argument: Option<Value>,
        arguments: &[Value],
        convert: impl FnOnce(&Vm, Gc<Realm>, Value) -> ThrowCompletionOr<T>,
    ) -> (Gc<Realm>, ThrowCompletionOr<T>) {
        // 1. Let completion be an uninitialized variable.

        // 2. If thisArg was not given, let thisArg be undefined.
        let this_argument = this_argument.unwrap_or(Value::UNDEFINED);

        // 3. Let F be the ECMAScript object corresponding to callable.
        let function_object = self.callback_object();

        // 5. Let realm be F’s associated realm.
        let realm = function_object.shape().realm();

        // 4. If ! IsCallable(F) is false:
        if !function_object.is_function() {
            // 1. Note: This is only possible when the callback function came from an attribute marked with [LegacyTreatNonObjectAsNull].

            // 2. Return the result of converting undefined to the callback function’s return type.
            return (realm, convert(vm, realm, Value::UNDEFINED));
        }

        // 6. Let relevant settings be realm’s settings object.
        // 7. Let stored settings be callable’s callback context.
        // AD-HOC: None of invoking a callback function, constructing one, or calling a user object's operation checks
        //         that the callback's realm can still run script, so a callback from a page that's been navigated away
        //         from (or an iframe that's been removed) would keep running wherever a live object holds it. So refuse
        //         to call into a realm whose global object is a Window whose associated Document isn't fully active.
        //         See https://github.com/whatwg/webidl/issues/993.
        // 8. Prepare to run script with relevant realm.
        // 9. Prepare to run a callback with stored realm.
        let relevant_settings = match self.prepare_to_run(vm, realm, true) {
            Ok(relevant_settings) => relevant_settings,
            Err(exception) => return (realm, Err(exception.throw(&CallContext::new(vm, realm)))),
        };

        verify_arguments_are_of_world_of_realm(vm, realm, this_argument, arguments);

        let completion = run_in_realm_of_world(vm, realm, &relevant_settings, ScriptOrModule::Empty, || {
            // FIXME: 10. Let jsArgs be the result of converting args to a JavaScript arguments list.
            //            If this throws an exception, set completion to the completion value representing the thrown exception and jump to the step labeled return.

            // 11. Let callResult be Call(F, thisArg, jsArgs).
            let call_result = call(vm, Value::from_object(function_object), this_argument, arguments);

            // 12. If callResult is an abrupt completion, set completion to callResult and jump to the step labeled return.
            // 13. Set completion to the result of converting callResult.[[Value]] to an IDL value of the same type as callable’s
            //     return type. If this throws an exception, set completion to the completion value representing the thrown exception.
            call_result.and_then(|value| convert(vm, realm, value))
        });

        // 14. Return: at this point completion will be set to an IDL value or an abrupt completion.
        //     1. Clean up after running a callback with stored settings.
        //     2. Clean up after running script with relevant settings.
        //        FIXME: This follows an older version of the spec, which takes a realm, so F's associated realm's
        //               settings object is used instead.
        self.clean_up_after_running(vm, &relevant_settings);

        (realm, completion)
    }

    /// Invokes the callback function, whose return type is not a promise type, with the exception behavior,
    /// https://webidl.spec.whatwg.org/#invoke-a-callback-function
    fn invoke_with_exception_behavior(
        &self,
        vm: &Vm,
        this_argument: Option<Value>,
        arguments: &[Value],
        exception_behavior: ExceptionBehavior,
    ) -> ThrowCompletionOr<Value> {
        // FIXME: This does no conversion.
        let (relevant_realm, completion) = self.invoke(vm, this_argument, arguments, |_, _, value| Ok(value));

        //     3. If completion is an IDL value, return completion.
        let Err(error) = completion else {
            return completion;
        };

        //     4. Assert: completion is an abrupt completion.
        //     5. If exceptionBehavior is "rethrow", throw completion.[[Value]].
        if exception_behavior == ExceptionBehavior::Rethrow {
            return Err(error);
        }

        //     6. Otherwise, if exceptionBehavior is "report":
        //        FIXME: 1. Assert: callable’s return type is undefined or any.

        //        2. Report an exception completion.[[Value]] for relevant realm’s global object.
        report_an_exception_to_global_object(relevant_realm, error.value());

        //        3. Return the unique undefined IDL value.
        Ok(Value::UNDEFINED)
    }

    // https://webidl.spec.whatwg.org/#call-a-user-objects-operation
    // NB: `convert` converts the result to the operation's return type, in the realm of the user object.
    fn call_user_object_operation<T>(
        &self,
        vm: &Vm,
        operation_name: &str,
        this_argument: Option<Value>,
        arguments: &[Value],
        refuse_from_inactive_window: bool,
        convert: impl FnOnce(&Vm, Value) -> ThrowCompletionOr<T>,
    ) -> ThrowCompletionOr<T> {
        // 1. Let completion be an uninitialized variable.

        // 2. If thisArg was not given, let thisArg be undefined.
        let mut this_argument = this_argument.unwrap_or(Value::UNDEFINED);

        // 3. Let O be the ECMAScript object corresponding to value.
        let object = self.callback_object();

        // 4. Let realm be O’s associated realm.
        // NB: The associated realm of a function is its own realm.
        let realm = if object.is_function() {
            object.shape().realm()
        } else {
            self.associated_realm()
        };

        // 5. Let relevant settings be realm’s settings object.
        // 6. Let stored settings be value’s callback context.
        // AD-HOC: See CallbackType::invoke().
        // 7. Prepare to run script with relevant settings.
        // 8. Prepare to run a callback with stored settings.
        let relevant_settings = self
            .prepare_to_run(vm, realm, refuse_from_inactive_window)
            .map_err(|exception| exception.throw(&CallContext::new(vm, realm)))?;

        // 9. Let X be O.
        let mut function = Value::from_object(object);

        // 10. If ! IsCallable(O) is false, then:
        let completion = run_in_realm_of_world(vm, realm, &relevant_settings, ScriptOrModule::Empty, || 'completion: {
            if !object.is_function() {
                // 1. Let getResult be Get(O, opName).
                // 2. If getResult is an abrupt completion, set completion to getResult and jump to the step labeled return.
                let get_result = match object.get(vm, &PropertyKey::from_utf8(operation_name)) {
                    Ok(value) => value,
                    Err(error) => break 'completion Err(error),
                };

                // 3. Set X to getResult.[[Value]].
                function = get_result;

                // 4. If ! IsCallable(X) is false, then set completion to a new Completion{[[Type]]: throw, [[Value]]: a newly created TypeError object, [[Target]]: empty}, and jump to the step labeled return.
                if !function.is_function() {
                    break 'completion vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAFunction, &[&function]);
                }

                // 5. Set thisArg to O (overriding the provided value).
                this_argument = Value::from_object(object);
            }

            verify_arguments_are_of_world_of_realm(vm, realm, this_argument, arguments);

            // FIXME: 11. Let esArgs be the result of converting args to an ECMAScript arguments list. If this throws an exception, set completion to the completion value representing the thrown exception and jump to the step labeled return.

            // 12. Let callResult be Call(X, thisArg, esArgs).
            // 13. If callResult is an abrupt completion, set completion to callResult and jump to the step labeled return.
            // 14. Set completion to the result of converting callResult.[[Value]] to an IDL value of the same type as the operation’s return type.
            call(vm, function, this_argument, arguments).and_then(|value| convert(vm, value))
        });

        // 15. Return: at this point completion will be set to an ECMAScript completion value.
        //     1. Clean up after running a callback with stored settings.
        //     2. Clean up after running script with relevant settings.
        self.clean_up_after_running(vm, &relevant_settings);

        //     3. If completion is a normal completion, return completion.
        //     4. If completion is an abrupt completion and the operation has a return type that is not a promise type, return completion.
        // NB: No operation of a callback interface that the bindings implement returns a promise, so the steps that
        //     follow, which convert the abrupt completion to a rejected promise, are never reached.
        completion
    }
}

/// Verifies that the this value and the arguments that LibWeb hands a callback are of the wrapper world of the realm
/// of the callback, if they are objects.
#[inline(always)]
#[track_caller]
fn verify_arguments_are_of_world_of_realm(vm: &Vm, realm: Gc<Realm>, this_argument: Value, arguments: &[Value]) {
    verify_value_is_of_world_of_realm(vm, realm, this_argument, "the this value of a callback", &String::new);
    for (index, argument) in arguments.iter().enumerate() {
        verify_value_is_of_world_of_realm(vm, realm, *argument, "the argument of a callback at index", &|| {
            index.to_string()
        });
    }
}

impl CallbackFunction {
    /// A new callback function value of the function, with the callback context.
    pub(crate) fn create(vm: &Vm, function: Gc<Object>, callback_context: &CppEnvironmentSettingsObject) -> Self {
        Self(CallbackType::create(vm, function, callback_context))
    }

    pub(crate) fn as_ptr(&self) -> *mut c_void {
        self.0.as_ptr()
    }

    /// # Safety
    ///
    /// `callback` must be a live WebIDL::CallbackType of a callback function.
    pub(crate) unsafe fn from_raw(callback: *mut c_void) -> Self {
        // SAFETY: Guaranteed by the caller.
        Self(unsafe { CallbackType::from_raw(callback) })
    }

    /// The callback function value that a C++ caller lends, which can be a callback function value whose object is not
    /// callable, as that of an event handler can be.
    pub(crate) fn from_lent(callback: &LentCppCell<cpp_class::CallbackType>) -> Self {
        // SAFETY: A lent callback is a live WebIDL::CallbackType.
        unsafe { Self::from_raw(NonNull::from(callback).as_ptr().cast()) }
    }

    /// The callback function value of a JS value, https://webidl.spec.whatwg.org/#js-callback-function
    pub(crate) fn from_js(vm: &Vm, value: Value) -> ThrowCompletionOr<Self> {
        CallbackType::from_js(vm, value).map(Self)
    }

    /// Invokes the callback function with the this value and the arguments, converted for the world of the callback in
    /// its realm, and returns its result as script of the world of the call sees it,
    /// https://webidl.spec.whatwg.org/#invoke-a-callback-function
    pub(crate) fn invoke<'w>(
        &self,
        cx: &BrandedCallContext<'w>,
        this_value: impl ToWorldValue,
        arguments: impl CallbackArguments,
    ) -> WebIdlResult<world::Value<'w>> {
        let result = self.invoke_in_world_of_callback(cx.vm(), this_value, arguments, ExceptionBehavior::Rethrow)?;
        Ok(result.to_world_value(cx))
    }

    /// Invokes the callback function as invoke() does, for steps that run outside of a call, and returns its result
    /// as a stored value.
    pub(crate) fn invoke_detached(
        &self,
        vm: &Vm,
        this_value: impl ToWorldValue,
        arguments: impl CallbackArguments,
    ) -> WebIdlResult<StoredValue> {
        let result = self.invoke_in_world_of_callback(vm, this_value, arguments, ExceptionBehavior::Rethrow)?;
        Ok(result.into())
    }

    /// Invokes the callback function as invoke() does, with "report", https://webidl.spec.whatwg.org/#invoke-a-callback-function
    pub(crate) fn invoke_and_report(&self, vm: &Vm, this_value: impl ToWorldValue, arguments: impl CallbackArguments) {
        let _ = self.invoke_in_world_of_callback(vm, this_value, arguments, ExceptionBehavior::Report);
    }

    /// Invokes the callback function as invoke() does, with "rethrow", and returns its result converted to its return
    /// type, a type that holds no script value, with `convert` in the realm of the callback,
    /// https://webidl.spec.whatwg.org/#invoke-a-callback-function
    fn invoke_returning<T>(
        &self,
        vm: &Vm,
        this_value: impl ToWorldValue,
        arguments: impl CallbackArguments,
        convert: fn(&Vm, Value) -> ThrowCompletionOr<T>,
    ) -> WebIdlResult<T> {
        let (this_value, arguments) = CallContext::new(vm, self.callback_realm())
            .with_brand(|cx| (this_value.to_world_value(cx).raw(), arguments.to_world_values(cx)));
        let (_, completion) = arguments.with_values(|arguments| {
            self.0
                .invoke(vm, Some(this_value), arguments, |vm, _, value| convert(vm, value))
        });
        Ok(completion?)
    }

    /// Invokes the callback function with the this value and the arguments converted for its world in its realm.
    // NB: The fast path of the conversions is a compare of the realm of each object with the realm of the callback.
    fn invoke_in_world_of_callback(
        &self,
        vm: &Vm,
        this_value: impl ToWorldValue,
        arguments: impl CallbackArguments,
        exception_behavior: ExceptionBehavior,
    ) -> ThrowCompletionOr<Value> {
        let (this_value, arguments) = CallContext::new(vm, self.callback_realm())
            .with_brand(|cx| (this_value.to_world_value(cx).raw(), arguments.to_world_values(cx)));
        arguments.with_values(|arguments| {
            self.0
                .invoke_with_exception_behavior(vm, Some(this_value), arguments, exception_behavior)
        })
    }

    /// Invokes the callback function with the this value and the arguments, https://webidl.spec.whatwg.org/#invoke-a-callback-function,
    /// for code that does not take branded values yet.
    pub(crate) fn invoke_raw(
        &self,
        vm: &Vm,
        this_value: Option<Value>,
        arguments: &[Value],
    ) -> ThrowCompletionOr<Value> {
        // NB: The exceptionBehavior argument must be supplied if, and only if, callable’s return type is not a promise
        //     type. Until call sites are updated to respect this, specifications which fail to provide a value here when
        //     it would be mandatory should be understood as supplying "rethrow".
        self.0
            .invoke_with_exception_behavior(vm, this_value, arguments, ExceptionBehavior::Rethrow)
    }

    /// Invokes the callback function with the arguments and "report", https://webidl.spec.whatwg.org/#invoke-a-callback-function,
    /// for code that does not take branded values yet.
    pub(crate) fn invoke_and_report_raw(&self, vm: &Vm, arguments: &[Value]) {
        let _ = self
            .0
            .invoke_with_exception_behavior(vm, None, arguments, ExceptionBehavior::Report);
    }

    /// Invokes the callback function with the this value, the arguments and "report", https://webidl.spec.whatwg.org/#invoke-a-callback-function,
    /// for code that does not take branded values yet.
    pub(crate) fn invoke_with_this_and_report_raw(&self, vm: &Vm, this_value: Value, arguments: &[Value]) {
        let _ = self
            .0
            .invoke_with_exception_behavior(vm, Some(this_value), arguments, ExceptionBehavior::Report);
    }

    /// Constructs the callback function with the arguments, converted for the world of the callback in its realm, and
    /// returns the result as script of the world of the call sees it,
    /// https://webidl.spec.whatwg.org/#construct-a-callback-function
    pub(crate) fn construct<'w>(
        &self,
        cx: &BrandedCallContext<'w>,
        arguments: impl CallbackArguments,
    ) -> WebIdlResult<world::Value<'w>> {
        let vm = cx.vm();
        let arguments = CallContext::new(vm, self.callback_realm()).with_brand(|cx| arguments.to_world_values(cx));
        let result = arguments.with_values(|arguments| self.construct_with_arguments(vm, arguments))?;
        Ok(result.to_world_value(cx))
    }

    // https://webidl.spec.whatwg.org/#construct-a-callback-function
    // https://whatpr.org/webidl/1437.html#construct-a-callback-function
    fn construct_with_arguments(&self, vm: &Vm, arguments: &[Value]) -> ThrowCompletionOr<Value> {
        // 1. Let completion be an uninitialized variable.

        // 2. Let F be the JavaScript object corresponding to callable.
        let function_object = self.callback_object();

        // 3. If IsConstructor(F) is false, throw a TypeError exception.
        let function_value = Value::from_object(function_object);
        if !function_value.is_constructor() {
            return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAConstructor, &[&function_value]);
        }

        // 4. Let realm be F’s associated realm.
        let realm = function_object.shape().realm();

        // 5. Let relevant settings be realm’s settings object.
        // 6. Let stored settings be callable’s callback context.
        // AD-HOC: See CallbackType::invoke().
        // 7. Prepare to run script with relevant settings.
        // 8. Prepare to run a callback with stored settings.
        let relevant_settings = self
            .0
            .prepare_to_run(vm, realm, true)
            .map_err(|exception| exception.throw(&CallContext::new(vm, realm)))?;

        verify_arguments_are_of_world_of_realm(vm, realm, Value::UNDEFINED, arguments);

        // FIXME: 9. Let jsArgs be the result of converting args to a JavaScript arguments list. If this throws an exception, set completion to the completion value representing the thrown exception and jump to the step labeled return.

        // 10. Let callResult be Completion(Construct(F, jsArgs)).
        // 11. If callResult is an abrupt completion, set completion to callResult and jump to the step labeled return.
        // 12. Set completion to the result of converting callResult.[[Value]] to an IDL value of the same type as
        //     callable’s return type.
        //     If this throws an exception, set completion to the completion value representing the thrown exception.
        // FIXME: This does no conversion.
        let completion = run_in_realm_of_world(vm, realm, &relevant_settings, ScriptOrModule::Empty, || {
            construct(vm, function_value.as_function(), arguments, None).map(Value::from_object)
        });

        // 13. Return: at this point completion will be set to an IDL value or an abrupt completion.
        //     1. Clean up after running a callback with stored settings.
        //     2. Clean up after running script with relevant settings.
        self.0.clean_up_after_running(vm, &relevant_settings);

        //     3. If completion is an abrupt completion, throw completion.[[Value]].
        //     4. Return completion.
        completion
    }

    pub(crate) fn callback_realm(&self) -> Gc<Realm> {
        self.callback_object().shape().realm()
    }

    /// https://webidl.spec.whatwg.org/#dfn-associated-realm
    pub(crate) fn associated_realm(&self) -> Gc<Realm> {
        self.0.associated_realm()
    }

    /// The callback function object, https://webidl.spec.whatwg.org/#dfn-callback-function
    pub(crate) fn callback_object(&self) -> Gc<Object> {
        self.0.callback_object()
    }
}

/// https://webidl.spec.whatwg.org/#js-callback-function
/// NB: Script of a wrapper world other than that of the callback gets null, as it must never get an object of another
///     world, which would give it the global of that world.
impl ToJs for CallbackFunction {
    fn to_js(self, cx: &CallContext) -> ThrowCompletionOr<Value> {
        // The result of converting an IDL callback function type value to a JS value is the callback function object.
        let object = self.callback_object();
        if is_of_another_world(cx.vm(), cx.realm(), object.shape().realm()) {
            return Ok(Value::NULL);
        }
        Ok(Value::from_object(object))
    }
}

impl CallbackInterface {
    /// A new callback interface value of the object, with the callback context.
    pub(crate) fn create(vm: &Vm, object: Gc<Object>, callback_context: &CppEnvironmentSettingsObject) -> Self {
        Self(CallbackType::create(vm, object, callback_context))
    }

    // https://webidl.spec.whatwg.org/#js-callback-interface
    pub(crate) fn from_js(vm: &Vm, value: Value) -> ThrowCompletionOr<Self> {
        // 1. If V is not an Object, then throw a TypeError.
        if !value.is_object() {
            return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAnObject, &[&value]);
        }

        // 2. Return the IDL callback interface type value that represents a reference to V, with the incumbent realm
        //    as the callback context.
        Ok(Self(CallbackType::create(
            vm,
            value.as_object(),
            &incumbent_settings_object(vm),
        )))
    }

    /// The WebIDL::CallbackType, which this keeps alive.
    pub(crate) fn as_ptr(&self) -> *mut c_void {
        self.0.as_ptr()
    }

    /// Keeps alive the callback interface value that C++ lends.
    pub(crate) fn from_lent(callback: &LentCppCell<cpp_class::CallbackType>) -> Self {
        // SAFETY: A lent WebIDL::CallbackType is live.
        Self(unsafe { CallbackType::from_raw(NonNull::from(callback).as_ptr().cast()) })
    }

    /// Calls the user object's operation `operation_name` with the arguments, converted for the world of the user
    /// object in its associated realm, and returns the result as script of the world of the call sees it,
    /// https://webidl.spec.whatwg.org/#call-a-user-objects-operation
    pub(crate) fn call_user_object_operation<'w>(
        &self,
        cx: &BrandedCallContext<'w>,
        operation_name: &str,
        arguments: impl CallbackArguments,
    ) -> WebIdlResult<world::Value<'w>> {
        let vm = cx.vm();
        let arguments = CallContext::new(vm, self.associated_realm()).with_brand(|cx| arguments.to_world_values(cx));
        let result = arguments.with_values(|arguments| {
            self.0
                .call_user_object_operation(vm, operation_name, None, arguments, true, |_, value| Ok(value))
        })?;
        Ok(result.to_world_value(cx))
    }

    /// Calls the user object's operation `operation_name` with the arguments, converted for the world of the user
    /// object in its associated realm, and returns the result converted to the operation's return type, a type that
    /// holds no script value, with `convert` in that realm, https://webidl.spec.whatwg.org/#call-a-user-objects-operation
    fn call_user_object_operation_returning<T>(
        &self,
        vm: &Vm,
        operation_name: &str,
        arguments: impl CallbackArguments,
        convert: fn(&Vm, Value) -> ThrowCompletionOr<T>,
    ) -> WebIdlResult<T> {
        let arguments = CallContext::new(vm, self.associated_realm()).with_brand(|cx| arguments.to_world_values(cx));
        Ok(arguments.with_values(|arguments| {
            self.0
                .call_user_object_operation(vm, operation_name, None, arguments, true, convert)
        })?)
    }

    /// Calls the user object's handleEvent operation with the this value and the arguments, converted for the world of
    /// the user object in its associated realm, as inner invoke does for an event listener, and returns what it throws,
    /// https://webidl.spec.whatwg.org/#call-a-user-objects-operation. Inner invoke has skipped the listener already if
    /// the Window of its callback has a Document that is not fully active.
    pub(crate) fn call_handle_event(
        &self,
        vm: &Vm,
        this_value: impl ToWorldValue,
        arguments: impl CallbackArguments,
    ) -> WebIdlResult<()> {
        let (this_value, arguments) = CallContext::new(vm, self.associated_realm())
            .with_brand(|cx| (this_value.to_world_value(cx).raw(), arguments.to_world_values(cx)));
        arguments.with_values(|arguments| {
            self.0
                .call_user_object_operation(vm, "handleEvent", Some(this_value), arguments, false, |_, value| {
                    Ok(value)
                })
        })?;
        Ok(())
    }

    /// The object of the callback interface value.
    pub(crate) fn callback_object(&self) -> Gc<Object> {
        self.0.callback_object()
    }

    /// https://webidl.spec.whatwg.org/#dfn-associated-realm
    pub(crate) fn associated_realm(&self) -> Gc<Realm> {
        self.0.associated_realm()
    }
}

/// A callback function whose return type is plain data, as the bindings hand it to the implementation: the result is
/// converted to the return type, with `convert`, in the realm of the callback, before it crosses into the world of the
/// caller, and no method returns a script value, https://webidl.spec.whatwg.org/#idl-callback-functions
#[derive(Clone, Trace)]
pub(crate) struct TypedCallbackFunction<T: 'static> {
    callback: CallbackFunction,
    #[gc(untraced = "a function pointer holds no cells")]
    convert: fn(&Vm, Value) -> ThrowCompletionOr<T>,
}

impl<T> TypedCallbackFunction<T> {
    /// The callback function value of a JS value, https://webidl.spec.whatwg.org/#js-callback-function, whose result
    /// `convert` converts to the return type.
    pub(crate) fn from_js(
        vm: &Vm,
        value: Value,
        convert: fn(&Vm, Value) -> ThrowCompletionOr<T>,
    ) -> ThrowCompletionOr<Self> {
        Ok(Self {
            callback: CallbackFunction::from_js(vm, value)?,
            convert,
        })
    }

    /// Invokes the callback function with "rethrow" and the arguments, converted for the world of the callback in its
    /// realm, and returns its result converted to the return type in that realm,
    /// https://webidl.spec.whatwg.org/#invoke-a-callback-function
    pub(crate) fn invoke(&self, vm: &Vm, arguments: impl CallbackArguments) -> WebIdlResult<T> {
        self.callback.invoke_returning(vm, (), arguments, self.convert)
    }

    /// The callback function object, https://webidl.spec.whatwg.org/#dfn-callback-function
    pub(crate) fn callback_object(&self) -> Gc<Object> {
        self.callback.callback_object()
    }
}

/// A callback interface value whose operation returns plain data, as the bindings hand it to the implementation: the
/// result is converted to the return type, with `convert`, in the associated realm of the user object, before it
/// crosses into the world of the caller, and no method returns a script value,
/// https://webidl.spec.whatwg.org/#idl-callback-interfaces
#[derive(Clone, Trace)]
pub(crate) struct TypedCallbackInterface<T: 'static> {
    callback: CallbackInterface,
    #[gc(untraced = "the name of the operation is a static string")]
    operation_name: &'static str,
    #[gc(untraced = "a function pointer holds no cells")]
    convert: fn(&Vm, Value) -> ThrowCompletionOr<T>,
}

impl<T> TypedCallbackInterface<T> {
    /// The callback interface value of a JS value, https://webidl.spec.whatwg.org/#js-callback-interface, whose
    /// operation `operation_name` has a result that `convert` converts to the return type.
    pub(crate) fn from_js(
        vm: &Vm,
        value: Value,
        operation_name: &'static str,
        convert: fn(&Vm, Value) -> ThrowCompletionOr<T>,
    ) -> ThrowCompletionOr<Self> {
        Ok(Self {
            callback: CallbackInterface::from_js(vm, value)?,
            operation_name,
            convert,
        })
    }

    /// Calls the user object's operation with the arguments, converted for the world of the user object in its
    /// associated realm, and returns its result converted to the return type in that realm,
    /// https://webidl.spec.whatwg.org/#call-a-user-objects-operation
    pub(crate) fn call(&self, vm: &Vm, arguments: impl CallbackArguments) -> WebIdlResult<T> {
        self.callback
            .call_user_object_operation_returning(vm, self.operation_name, arguments, self.convert)
    }

    /// The object of the callback interface value.
    pub(crate) fn callback_object(&self) -> Gc<Object> {
        self.callback.callback_object()
    }

    /// https://webidl.spec.whatwg.org/#dfn-associated-realm
    pub(crate) fn associated_realm(&self) -> Gc<Realm> {
        self.callback.associated_realm()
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
        self.0.as_ptr()
    }

    /// The callback function value whose return type is a promise type that a C++ caller lends.
    fn from_lent(callback: &LentCppCell<cpp_class::CallbackType>) -> Self {
        // SAFETY: A lent callback is a live WebIDL::CallbackType.
        Self(unsafe { CallbackType::from_raw(NonNull::from(callback).as_ptr().cast()) })
    }

    /// The callback function value of a JS value, https://webidl.spec.whatwg.org/#js-callback-function
    pub(crate) fn from_js(vm: &Vm, value: Value) -> ThrowCompletionOr<Self> {
        CallbackType::from_js(vm, value).map(Self)
    }

    /// Invokes the callback function with the this value and the arguments, converted for the world of the callback in
    /// its realm, https://webidl.spec.whatwg.org/#invoke-a-callback-function: the promise that it returns, or one
    /// rejected with what it throws.
    pub(crate) fn invoke(
        &self,
        vm: &Vm,
        this_value: impl ToWorldValue,
        arguments: impl CallbackArguments,
    ) -> StoredPromise {
        let realm = self.0.callback_object().shape().realm();
        let (this_value, arguments) = CallContext::new(vm, realm)
            .with_brand(|cx| (this_value.to_world_value(cx).raw(), arguments.to_world_values(cx)));
        arguments
            .with_values(|arguments| self.invoke_raw(vm, Some(this_value), arguments))
            .into()
    }

    /// Invokes the callback function with the this value and the arguments, https://webidl.spec.whatwg.org/#invoke-a-callback-function:
    /// the promise that it returns, or one rejected with what it throws. For code that does not take branded values
    /// yet.
    pub(crate) fn invoke_raw(&self, vm: &Vm, this_value: Option<Value>, arguments: &[Value]) -> WebIdlPromise {
        let (relevant_realm, completion) = self.0.invoke(vm, this_value, arguments, to_promise_in_realm);

        match completion {
            //     3. If completion is an IDL value, return completion.
            Ok(promise) => promise,

            //     4. Assert: completion is an abrupt completion.
            // NB: The steps for the exception behavior do not apply to a callback function whose return type is a
            //     promise type.
            //     7. Assert: callable’s return type is a promise type.
            //     8. Let rejectedPromise be ! Call(%Promise.reject%, %Promise%, «completion.[[Value]]»).
            //     9. Return the result of converting rejectedPromise to the callback function’s return type.
            Err(error) => create_rejected_promise(vm, relevant_realm, error.value()),
        }
    }
}

/// Invokes the callback function, whose return type is a promise type, without arguments and without a callback this
/// value, https://webidl.spec.whatwg.org/#invoke-a-callback-function, for C++. Returns the WebIDL::Promise that it
/// returns, or one rejected with what it throws.
#[unsafe(no_mangle)]
pub extern "C" fn web_webidl_invoke_promise_callback_without_arguments(
    callback: &LentCppCell<cpp_class::CallbackType>,
) -> *mut c_void {
    let vm = Vm::of_this_thread();
    let callback = PromiseCallbackFunction::from_lent(callback);
    callback.invoke(vm, (), ()).raw().as_ptr().cast()
}

/// The Window that is the global object of the associated realm of the WebIDL::CallbackType, or null if it is not a
/// Window, for C++, https://webidl.spec.whatwg.org/#dfn-associated-realm
///
/// # Safety
///
/// `callback` must be a live WebIDL::CallbackType.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_bindings_callback_associated_window(callback: *mut c_void) -> *mut c_void {
    // SAFETY: The caller passes a live callback.
    let callback = unsafe { CallbackType::from_raw(callback) };
    window_from_global_object(callback.associated_realm().global_object())
        .map_or(core::ptr::null_mut(), |window| window.as_ptr())
}
