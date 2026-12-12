/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Runs the API surface script of WebExtensions in the realm of an extension page, and gives its handler what the Hub
//! sends. See LibWeb/WebExtensions/ExtensionAPI.h.

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;
use libjs_rust::api::{
    ErrorKind, MarkedVec, NativeFunction, Object, PrimitiveString, PropertyKey, ThrowCompletionOr, Value, Vm, call,
};

use crate::bindings::callback::CallbackFunction;
use crate::bindings::cpp_cell::CppCell;
use crate::bindings::environment_settings_object::current_settings_object;
use crate::html::exception_reporting::report_the_exception;
use crate::html::scripts::javascript_state_of;

/// The longest JSON that a page sends in one request. The Hub reads no more, so the page refuses it first.
const MAX_JSON_LENGTH: usize = 64 * 1024 * 1024;

unsafe extern "C" {
    /// Sends a request of the context to the Hub, given the strings, which the caller gives up, and returns its ID, or 0
    /// if the context's API stopped working.
    fn web_extensions_send_request(
        context: *mut c_void,
        namespace_name: usize,
        function_name: usize,
        arguments_json: usize,
    ) -> f64;

    /// Answers the event of the context with the token, given the strings, which the caller gives up, or 0 for null.
    fn web_extensions_reply(
        context: *mut c_void,
        token: f64,
        has_listeners: bool,
        has_response: bool,
        response_json: usize,
        error: usize,
    );

    /// Makes the callback the handler of the context.
    fn web_extensions_set_handler(context: *mut c_void, handler: *mut c_void);
}

fn send(vm: &Vm, context: &CppCell) -> ThrowCompletionOr<Value> {
    let namespace_name = vm.argument(0).to_utf16_string(vm)?;
    let function_name = vm.argument(1).to_utf16_string(vm)?;
    let arguments_json = vm.argument(2).to_utf16_string(vm)?;
    if arguments_json.length_in_code_units() > MAX_JSON_LENGTH {
        return vm.throw_completion_with_utf16_message(
            ErrorKind::RangeError,
            Utf16String::from_utf8("The arguments are too long"),
        );
    }
    // SAFETY: The function keeps the context alive, and the strings are given up.
    let request_id = unsafe {
        web_extensions_send_request(
            context.as_ptr(),
            namespace_name.into_raw(),
            function_name.into_raw(),
            arguments_json.into_raw(),
        )
    };
    if request_id == 0.0 {
        return vm.throw_completion_with_utf16_message(
            ErrorKind::Error,
            Utf16String::from_utf8("The API of these scripts stopped working"),
        );
    }
    Ok(Value::from_f64(request_id))
}

fn reply(vm: &Vm, context: &CppCell) -> ThrowCompletionOr<Value> {
    let token = vm.argument(0).to_double(vm)?;
    let has_listeners = vm.argument(1).to_boolean();
    let has_response = vm.argument(2).to_boolean();
    let string = |index: usize| -> ThrowCompletionOr<Option<Utf16String>> {
        let value = vm.argument(index);
        if value.is_nullish() {
            return Ok(None);
        }
        let string = value.to_utf16_string(vm)?;
        if string.length_in_code_units() > MAX_JSON_LENGTH {
            return vm.throw_completion_with_utf16_message(
                ErrorKind::RangeError,
                Utf16String::from_utf8("The response is too long"),
            );
        }
        Ok(Some(string))
    };
    let response_json = string(3)?.map_or(0, Utf16String::into_raw);
    let error = string(4)?.map_or(0, Utf16String::into_raw);
    // SAFETY: The function keeps the context alive, and the strings are given up.
    unsafe {
        web_extensions_reply(
            context.as_ptr(),
            token,
            has_listeners,
            has_response,
            response_json,
            error,
        );
    }
    Ok(Value::UNDEFINED)
}

fn set_handler(vm: &Vm, context: &CppCell) -> ThrowCompletionOr<Value> {
    let handler = vm.argument(0);
    if !handler.is_function() {
        return vm.throw_completion_with_utf16_message(
            ErrorKind::TypeError,
            Utf16String::from_utf8("The handler must be a function"),
        );
    }
    let callback = CallbackFunction::create(vm, handler.as_object(), &current_settings_object(vm));
    // SAFETY: The function keeps the context alive, and the context keeps the callback from here on.
    unsafe { web_extensions_set_handler(context.as_ptr(), callback.as_ptr()) };
    Ok(Value::UNDEFINED)
}

/// Runs the surface script, an HTML::ClassicScript of the realm of the running execution context, or of the realm of a
/// wrapper world for content scripts, and calls the function that it evaluates to with the native functions of the
/// context, the bootstrap data, which the caller gives up, the global object of that realm, and whether it builds the
/// API of content scripts.
///
/// # Safety
///
/// `script` must be a live HTML::ClassicScript, and `context` a live ExtensionContext.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_run_surface_script(
    script: NonNull<c_void>,
    context: NonNull<c_void>,
    bootstrap_json: usize,
    is_content_script: bool,
) {
    let vm = Vm::of_this_thread();
    let state = javascript_state_of(script);
    let realm = state
        .world_realm()
        .unwrap_or_else(|| vm.current_realm().expect("the caller runs the script in a realm"));
    // SAFETY: The caller gives the string up.
    let bootstrap_json = unsafe { Utf16String::from_raw_owned(bootstrap_json) };
    let Some(record) = state.script_record() else {
        report_the_exception(vm, state.parse_error(), realm);
        return;
    };
    // SAFETY: The caller passes a live context.
    let context = unsafe { CppCell::from_raw(context.as_ptr()) };
    let result = vm.run_script(record, None).and_then(|function| {
        let arguments = MarkedVec::new(vm);
        let send = NativeFunction::create(
            vm,
            context.clone(),
            send,
            3,
            &PropertyKey::from_utf8("send"),
            Some(realm),
            None,
            None,
        );
        arguments.push(Value::from_object(send.upcast::<Object>()));
        let reply = NativeFunction::create(
            vm,
            context.clone(),
            reply,
            5,
            &PropertyKey::from_utf8("reply"),
            Some(realm),
            None,
            None,
        );
        arguments.push(Value::from_object(reply.upcast::<Object>()));
        let set_handler = NativeFunction::create(
            vm,
            context,
            set_handler,
            1,
            &PropertyKey::from_utf8("setHandler"),
            Some(realm),
            None,
            None,
        );
        arguments.push(Value::from_object(set_handler.upcast::<Object>()));
        arguments.push(Value::from_string(PrimitiveString::create(vm, bootstrap_json)));
        arguments.push(Value::from_object(realm.global_object()));
        arguments.push(Value::from_bool(is_content_script));
        call(vm, function, Value::UNDEFINED, &arguments.values())
    });
    if let Err(throw) = result {
        report_the_exception(vm, throw.value(), realm);
    }
}

/// Calls the handler of a context with what the Hub sent: the kind of message, an ID, a string or null, and JSON or
/// null. The caller gives the strings up, and passes 0 for null.
///
/// # Safety
///
/// `handler` must be a live WebIDL::CallbackType of a callback function.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_call_handler(
    handler: NonNull<c_void>,
    kind: usize,
    id: f64,
    text: usize,
    json: usize,
) {
    let vm = Vm::of_this_thread();
    // SAFETY: The caller gives the strings up, and passes 0 for none.
    let string = |raw: usize| (raw != 0).then(|| unsafe { Utf16String::from_raw_owned(raw) });
    let kind = string(kind).expect("the kind of a message is a string");
    let (text, json) = (string(text), string(json));
    // SAFETY: The caller passes a live callback function.
    let handler = unsafe { CallbackFunction::from_raw(handler.as_ptr()) };
    handler.invoke_and_report(vm, (), (kind, id, text, json));
}
