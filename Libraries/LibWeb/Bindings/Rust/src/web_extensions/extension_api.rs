/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Runs the API surface script of WebExtensions in the realm of an extension page, and gives its handler what the Hub
//! sends. See LibWeb/WebExtensions/ExtensionAPI.h.

use core::ffi::c_void;
use core::ptr::NonNull;
use core::sync::atomic::{AtomicU32, Ordering};

use ak::Utf16String;
use libjs_rust::api::{
    Array, ErrorKind, MarkedVec, NativeFunction, Object, PrimitiveString, PropertyKey, ThrowCompletionOr, Value, Vm,
    call,
};

use crate::bindings::callback::CallbackFunction;
use crate::bindings::conversions::window_proxy_of_realm;
use crate::bindings::cpp_cell::CppCell;
use crate::bindings::environment_settings_object::current_settings_object;
use crate::bindings::world_realms::window_of_realm;
use crate::bindings::wrapper::main_world_wrapper;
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

    /// Answers a query of the publicSuffix API about the hostname, which the caller gives up, with the options of
    /// getDomain() as bits. Gives a string, which the callee gives up, through `result` for an answer that has one.
    fn web_extensions_public_suffix(query: u8, hostname: usize, options: u8, result: *mut usize) -> u8;

    /// Calls `on_view` with each main-world HTML::WindowProxy of the top-level pages of the extension that the
    /// context's document can reach, of the type, in the tab, if it is not negative, and in the window, if it is not
    /// -1, where -2 is the window of the context's page, with its type, its tab or -1, its window or -1, and the
    /// namespace and local IDs of its document. See LibWeb/WebExtensions/ExtensionAPI.cpp.
    fn web_extensions_views(
        context: *mut c_void,
        view_type: u8,
        tab_id: i64,
        window_id: i64,
        ctx: *mut c_void,
        on_view: unsafe extern "C" fn(*mut c_void, *mut c_void, u8, i64, i64, u64, u64),
    );
}

/// The types of views that web_extensions_views() takes, as Web::WebExtensions::ExtensionViewType: 0 is any.
const MAX_VIEW_TYPE: f64 = 3.0;

/// The largest integer that a Number holds exactly, 2^53 - 1.
const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;

/// The answers of web_extensions_public_suffix(), see LibWeb/WebExtensions/ExtensionAPI.cpp. Any other is that the
/// hostname is not one.
const PUBLIC_SUFFIX_NULL: u8 = 1;
const PUBLIC_SUFFIX_FALSE: u8 = 2;
const PUBLIC_SUFFIX_TRUE: u8 = 3;
const PUBLIC_SUFFIX_STRING: u8 = 4;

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

// nextMenuItemId(): the ID of a menu item that a page made without one. The pages of an extension run in one process,
// whose IDs are unique among those of the extension, as the Hub keeps one list of the items of each extension.
// NB: The counter stops at its end rather than wrap around, so that no ID is given twice.
fn next_menu_item_id(vm: &Vm, _context: &CppCell) -> ThrowCompletionOr<Value> {
    static NEXT_MENU_ITEM_ID: AtomicU32 = AtomicU32::new(1);
    match NEXT_MENU_ITEM_ID.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1)) {
        Ok(id) => Ok(Value::from_f64(f64::from(id))),
        Err(_) => vm.throw_completion_with_utf16_message(
            ErrorKind::RangeError,
            Utf16String::from_utf8("No menu item IDs are left"),
        ),
    }
}

// publicSuffix(query, hostname, options): the query is 0 for isKnownSuffix(), 1 for getKnownSuffix() and 2 for
// getDomain(), whose options are bits. Gives undefined for a hostname that is not one, which the script throws for.
fn public_suffix(vm: &Vm, _context: &CppCell) -> ThrowCompletionOr<Value> {
    let query = vm.argument(0).to_double(vm)?;
    let options = vm.argument(2).to_double(vm)?;
    let hostname = vm.argument(1).to_utf16_string(vm)?;
    if !(0.0..=2.0).contains(&query)
        || query.fract() != 0.0
        || !(0.0..=7.0).contains(&options)
        || options.fract() != 0.0
    {
        return vm.throw_completion_with_utf16_message(
            ErrorKind::TypeError,
            Utf16String::from_utf8("The query is not one of the publicSuffix API"),
        );
    }
    let mut result: usize = 0;
    // SAFETY: The hostname is given up, and the result is a string that the callee gives up, or none.
    let answer =
        unsafe { web_extensions_public_suffix(query as u8, hostname.into_raw(), options as u8, &raw mut result) };
    match answer {
        PUBLIC_SUFFIX_NULL => Ok(Value::NULL),
        PUBLIC_SUFFIX_FALSE => Ok(Value::from_bool(false)),
        PUBLIC_SUFFIX_TRUE => Ok(Value::from_bool(true)),
        PUBLIC_SUFFIX_STRING => {
            // SAFETY: The callee gave up the string.
            let string = unsafe { Utf16String::from_raw_owned(result) };
            Ok(Value::from_string(PrimitiveString::create(vm, string)))
        }
        _ => Ok(Value::UNDEFINED),
    }
}

// views(type, tabId, windowId, describe): the Windows of the extension's pages for extension.getViews() and
// getBackgroundPage(), with the type as an ExtensionViewType, a tab ID of -1 for any tab, and a window ID of -1 for any
// window or -2 for the caller's window. With describe, each is instead an array of the Window, its type, its tab or -1,
// the ID of its document, and its window or -1, for runtime.getContexts().
fn views(vm: &Vm, context: &CppCell) -> ThrowCompletionOr<Value> {
    let view_type = vm.argument(0).to_double(vm)?;
    let tab_id = vm.argument(1).to_double(vm)?;
    let window_id = vm.argument(2).to_double(vm)?;
    let describe = vm.argument(3).to_boolean();
    if !(0.0..=MAX_VIEW_TYPE).contains(&view_type)
        || view_type.fract() != 0.0
        || tab_id.fract() != 0.0
        || tab_id < -1.0
        || window_id.fract() != 0.0
        || window_id < -2.0
    {
        return vm.throw_completion_with_utf16_message(
            ErrorKind::TypeError,
            Utf16String::from_utf8("The view type, the tab ID or the window ID is not one"),
        );
    }
    let realm = vm.current_realm().expect("a native function runs in a realm");
    let values = MarkedVec::new(vm);
    // NB: No tab or window has an ID above the largest safe integer.
    if tab_id > MAX_SAFE_INTEGER || window_id > MAX_SAFE_INTEGER {
        return Ok(Value::from_object(
            Array::create_from(vm, realm, &values.values()).upcast::<Object>(),
        ));
    }
    let mut add_view = |window_proxy: *mut c_void,
                        view_type: u8,
                        view_tab_id: i64,
                        view_window_id: i64,
                        namespace_id: u64,
                        local_id: u64| {
        // SAFETY: LibWeb passes a live WindowProxy, which it keeps rooted for the call.
        let Some(window_proxy) = (unsafe { window_proxy_of_realm(window_proxy, realm) }) else {
            return;
        };
        let window = Value::from_object(window_proxy.wrapper());
        if !describe {
            values.push(window);
            return;
        }
        let document_id = format!("{namespace_id:016X}{local_id:016X}");
        let description = MarkedVec::new(vm);
        description.push(window);
        description.push(Value::from_f64(f64::from(view_type)));
        description.push(Value::from_f64(view_tab_id as f64));
        description.push(Value::from_string(PrimitiveString::create_from_ascii(
            vm,
            document_id.as_bytes(),
        )));
        description.push(Value::from_f64(view_window_id as f64));
        values.push(Value::from_object(
            Array::create_from(vm, realm, &description.values()).upcast::<Object>(),
        ));
    };
    let mut add_view: &mut dyn FnMut(*mut c_void, u8, i64, i64, u64, u64) = &mut add_view;
    unsafe extern "C" fn on_view(
        ctx: *mut c_void,
        window_proxy: *mut c_void,
        view_type: u8,
        tab_id: i64,
        window_id: i64,
        namespace_id: u64,
        local_id: u64,
    ) {
        // SAFETY: ctx is the add_view below.
        let add_view = unsafe { &mut *ctx.cast::<&mut dyn FnMut(*mut c_void, u8, i64, i64, u64, u64)>() };
        add_view(window_proxy, view_type, tab_id, window_id, namespace_id, local_id);
    }
    // SAFETY: The function keeps the context alive, and add_view outlives the call.
    unsafe {
        web_extensions_views(
            context.as_ptr(),
            view_type as u8,
            tab_id as i64,
            window_id as i64,
            (&raw mut add_view).cast(),
            on_view,
        );
    }
    Ok(Value::from_object(
        Array::create_from(vm, realm, &values.values()).upcast::<Object>(),
    ))
}

// pageGlobal(operation, key): what wrappedJSObject of the global object of a content script sees of the page's global
// object, the main-world wrapper of the same Window, for a string key. Operation 0 gives the value of the own data
// property whose value is a primitive, or undefined. Operation 1 gives -1 without such a property, else whether it is
// writable (1) and enumerable (2) as bits. Operation 2 deletes such a property if it is configurable, and gives whether
// no such property is left.
// NB: This is the only way from a content script to the page's objects. It reads the own properties of the page's
//     global object only, so that no getter, Proxy trap or other code of the page runs, and it gives and takes
//     primitives only, so that no object crosses between the worlds.
#[derive(Clone, Copy)]
enum Operation {
    Get,
    Describe,
    Delete,
}

fn page_global(vm: &Vm, _context: &CppCell) -> ThrowCompletionOr<Value> {
    const GET: f64 = 0.0;
    const DESCRIBE: f64 = 1.0;
    const DELETE: f64 = 2.0;
    let operation = vm.argument(0);
    let key = vm.argument(1);
    if !operation.is_number() || !key.is_string() {
        return vm.throw_completion_with_utf16_message(
            ErrorKind::TypeError,
            Utf16String::from_utf8("The operation or the key is not one"),
        );
    }
    let operation = match operation.as_f64() {
        number if number == GET => Operation::Get,
        number if number == DESCRIBE => Operation::Describe,
        number if number == DELETE => Operation::Delete,
        _ => {
            return vm.throw_completion_with_utf16_message(
                ErrorKind::TypeError,
                Utf16String::from_utf8("The operation or the key is not one"),
            );
        }
    };
    let absent = |operation: Operation| {
        Ok(match operation {
            Operation::Get => Value::UNDEFINED,
            Operation::Describe => Value::from_f64(-1.0),
            Operation::Delete => Value::from_bool(true),
        })
    };
    let realm = vm.current_realm().expect("a native function runs in a realm");
    let Some(window) = window_of_realm(realm) else {
        return absent(operation);
    };
    // SAFETY: The global object of the realm keeps the Window alive.
    let Some(page_global) = (unsafe { main_world_wrapper(window) }) else {
        return absent(operation);
    };
    let key = PropertyKey::from_utf16_string(&key.to_utf16_string(vm)?);
    let Some(descriptor) = page_global.internal_get_own_property(vm, &key)? else {
        return absent(operation);
    };
    let value = descriptor.value.unwrap_or(Value::UNDEFINED);
    if !descriptor.is_data_descriptor() || value.is_object() || value.is_symbol() {
        return Ok(match operation {
            Operation::Get => Value::UNDEFINED,
            Operation::Describe => Value::from_f64(-1.0),
            Operation::Delete => Value::from_bool(false),
        });
    }
    match operation {
        Operation::Get => Ok(value),
        Operation::Describe => {
            let writable = if descriptor.writable == Some(true) { 1.0 } else { 0.0 };
            let enumerable = if descriptor.enumerable == Some(true) { 2.0 } else { 0.0 };
            Ok(Value::from_f64(writable + enumerable))
        }
        Operation::Delete if descriptor.configurable == Some(true) => {
            Ok(Value::from_bool(page_global.internal_delete(vm, &key)?))
        }
        Operation::Delete => Ok(Value::from_bool(false)),
    }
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
            context.clone(),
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
        let public_suffix = NativeFunction::create(
            vm,
            context.clone(),
            public_suffix,
            3,
            &PropertyKey::from_utf8("publicSuffix"),
            Some(realm),
            None,
            None,
        );
        arguments.push(Value::from_object(public_suffix.upcast::<Object>()));
        let views = NativeFunction::create(
            vm,
            context.clone(),
            views,
            4,
            &PropertyKey::from_utf8("views"),
            Some(realm),
            None,
            None,
        );
        arguments.push(Value::from_object(views.upcast::<Object>()));
        let next_menu_item_id = NativeFunction::create(
            vm,
            context.clone(),
            next_menu_item_id,
            0,
            &PropertyKey::from_utf8("nextMenuItemId"),
            Some(realm),
            None,
            None,
        );
        arguments.push(Value::from_object(next_menu_item_id.upcast::<Object>()));
        // NB: Only the scripts of a content script's world reach the page's global object.
        if is_content_script {
            let page_global = NativeFunction::create(
                vm,
                context,
                page_global,
                2,
                &PropertyKey::from_utf8("pageGlobal"),
                Some(realm),
                None,
                None,
            );
            arguments.push(Value::from_object(page_global.upcast::<Object>()));
        }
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
