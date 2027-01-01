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
use ak::base64::{self, Alphabet, LastChunkHandling};
use libjs_rust::api::{
    Array, ArrayBuffer, ArrayBufferShared, ErrorKind, MarkedVec, NativeClosure, NativeFunction, Object,
    PrimitiveString, PropertyKey, RawNativeFunction, ThrowCompletionOr, Trace, TypedArrayBase, TypedArrayKind, Value,
    Vm, call, create_list_from_array_like,
};
use libweb_rust::dom::node_class::NodeClassId;
use libwebcommon_rust::web_extensions::match_pattern::MatchPatternSet;

use crate::bindings::Exception;
use crate::bindings::callback::CallbackFunction;
use crate::bindings::conversions::{
    BufferSource, to_usv_string, window_proxy_cell, window_proxy_from_object, window_proxy_of_realm,
};
use crate::bindings::cpp_cell::CppCell;
use crate::bindings::dom_node::{DomNode, wrap_node_in_realm};
use crate::bindings::environment_settings_object::current_settings_object;
use crate::bindings::global_object::window_from_global_object;
use crate::bindings::realm_data::{realm_data, weak_map_in};
use crate::bindings::world::with_call_context;
use crate::bindings::world_boundary::web_native;
use crate::html::exception_reporting::report_the_exception;
use crate::html::scripts::javascript_state_of;
use crate::html::structured_serialize::{serialize_storage_record, structured_deserialize_for_storage};

/// The longest JSON that a page sends in one request. The Hub reads no more, so the page refuses it first.
const MAX_JSON_LENGTH: usize = 64 * 1024 * 1024;

unsafe extern "C" {
    /// Sends the request and takes its strings. Returns false if the context's API stopped working.
    fn web_extensions_send_request(
        context: *mut c_void,
        namespace_name: usize,
        function_name: usize,
        arguments_json: usize,
        callback: *mut c_void,
    ) -> bool;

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

    /// Sends the command of a response filter of the context to the Hub, with the bytes, which the callee copies.
    fn web_extensions_control_response_filter(
        context: *mut c_void,
        command: u8,
        filter_id: f64,
        argument: f64,
        data: ak::Span<'_, u8>,
    );

    /// Answers a query of the publicSuffix API about the hostname, which the caller gives up, with the options of
    /// getDomain() as bits. Gives a string, which the callee gives up, through `result` for an answer that has one.
    fn web_extensions_public_suffix(query: u8, hostname: usize, options: u8, result: *mut usize) -> u8;

    /// The frame ID of the window, or -1 if it has no frame.
    fn web_extensions_frame_id(context: *mut c_void, target: *mut c_void) -> i64;
    /// The document ID of the window as a string that the callee gives up, or zero if it has no document.
    fn web_extensions_document_id(context: *mut c_void, target: *mut c_void) -> usize;

    /// The window of the page, or zero when it has none.
    fn web_extensions_current_window_id(context: *mut c_void) -> u64;

    /// Calls `on_view` with each main-world HTML::WindowProxy of the top-level pages of the extension that the
    /// context's document can reach, of the type, in the tab, if it is not negative, and in the window, if it is not
    /// -1, where -2 is the window of the context's page, with its type, its tab or -1, its window or -1, and the
    /// ASCII ID of its document. See LibWeb/WebExtensions/ExtensionAPI.cpp.
    fn web_extensions_views(
        context: *mut c_void,
        view_type: u8,
        tab_id: i64,
        window_id: i64,
        ctx: *mut c_void,
        on_view: unsafe extern "C" fn(*mut c_void, *mut c_void, u8, i64, i64, ak::Span<'_, u8>),
    );
}

/// The types of views that web_extensions_views() takes, as Web::WebExtensions::ExtensionViewType: 0 is any.
const MAX_VIEW_TYPE: f64 = 4.0;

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
    let callback = vm.argument(3);
    if !callback.is_function() {
        return vm.throw_completion_with_utf16_message(
            ErrorKind::TypeError,
            Utf16String::from_utf8("The callback must be a function"),
        );
    }
    let callback = CallbackFunction::create(vm, callback.as_object(), &current_settings_object(vm));
    // SAFETY: The function keeps the context alive, which roots the callback. The strings are given up.
    let sent = unsafe {
        web_extensions_send_request(
            context.as_ptr(),
            namespace_name.into_raw(),
            function_name.into_raw(),
            arguments_json.into_raw(),
            callback.as_ptr(),
        )
    };
    if !sent {
        return vm.throw_completion_with_utf16_message(
            ErrorKind::Error,
            Utf16String::from_utf8("The API of these scripts stopped working"),
        );
    }
    Ok(Value::UNDEFINED)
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

/// The commands of controlFilter(), as LibWebView's web_extensions/response_filters.rs takes them, and 0 to attach.
const FILTER_ATTACH: f64 = 0.0;
const FILTER_WRITE: f64 = 1.0;
const FILTER_DISCONNECT: f64 = 4.0;
/// The longest write, as the Hub takes no longer one.
const MAX_FILTER_WRITE_SIZE: usize = 32 * 1024 * 1024;

// controlFilter(command, filterId, argument): a command of a filter of webRequest.filterResponseData(). Write takes an
// ArrayBuffer or a Uint8Array, as in other browsers, and the other commands take a number: the request ID to attach to,
// or the byte count that ondata took.
fn control_filter(vm: &Vm, context: &CppCell) -> ThrowCompletionOr<Value> {
    let command = vm.argument(0).to_double(vm)?;
    let filter_id = vm.argument(1).to_double(vm)?;
    if !(FILTER_ATTACH..=FILTER_DISCONNECT).contains(&command)
        || command.fract() != 0.0
        || !(1.0..=MAX_SAFE_INTEGER).contains(&filter_id)
        || filter_id.fract() != 0.0
    {
        return vm.throw_completion_with_utf16_message(
            ErrorKind::TypeError,
            Utf16String::from_utf8("The command or the filter ID is not one"),
        );
    }
    let send = |argument: f64, data: &[u8]| {
        // SAFETY: The function keeps the context alive, and the bytes are lent for the call, which runs no script.
        unsafe {
            web_extensions_control_response_filter(
                context.as_ptr(),
                command as u8,
                filter_id,
                argument,
                ak::Span::new(data),
            );
        }
    };
    if command != FILTER_WRITE {
        let argument = vm.argument(2).to_double(vm)?;
        if !(0.0..=MAX_SAFE_INTEGER).contains(&argument) || argument.fract() != 0.0 {
            return vm.throw_completion_with_utf16_message(
                ErrorKind::TypeError,
                Utf16String::from_utf8("The argument is not one"),
            );
        }
        send(argument, &[]);
        return Ok(Value::UNDEFINED);
    }
    let data = vm.argument(2);
    let buffer_source = data.is_object().then(|| data.as_object()).and_then(|object| {
        object
            .downcast::<ArrayBuffer>()
            .filter(|buffer| !buffer.is_shared_array_buffer())
            .map(BufferSource::ArrayBuffer)
            .or_else(|| {
                object
                    .downcast::<TypedArrayBase>()
                    .filter(|array| array.kind() == TypedArrayKind::Uint8Array)
                    .map(BufferSource::TypedArray)
            })
    });
    let Some(buffer_source) = buffer_source else {
        return vm.throw_completion_with_utf16_message(
            ErrorKind::TypeError,
            Utf16String::from_utf8("The data is neither an ArrayBuffer nor a Uint8Array"),
        );
    };
    // SAFETY: Sending the bytes neither runs script nor allocates a cell.
    let is_too_long = unsafe {
        buffer_source.with_bytes(|bytes| {
            if bytes.len() > MAX_FILTER_WRITE_SIZE {
                return true;
            }
            send(0.0, bytes);
            false
        })
    };
    if is_too_long {
        return vm.throw_completion_with_utf16_message(
            ErrorKind::RangeError,
            Utf16String::from_utf8("The data is too long"),
        );
    }
    Ok(Value::UNDEFINED)
}

// Both an extension page and a content script can name a window or the element that embeds it.
// Take the WindowProxy directly, without invoking any property of the target in either world.
fn target_id(vm: &Vm, context: &CppCell) -> ThrowCompletionOr<Value> {
    let target = vm.argument(0);
    let document = vm.argument(1).to_boolean();
    let proxy = if target.is_object()
        && let Some(proxy) = window_proxy_from_object(target.as_object())
    {
        window_proxy_cell(proxy)
    } else if target.is_object()
        && let Some(element) = DomNode::of_wrapper(&target.as_object(), NodeClassId::NavigableContainer)
    {
        libweb_rust::html::navigable_container::content_window(element.on_main_thread(), element.cell())
    } else {
        return vm.throw_completion_with_utf16_message(
            ErrorKind::TypeError,
            Utf16String::from_utf8("Invalid argument: target is not a valid window or frame element."),
        );
    };
    if !document {
        // SAFETY: The function keeps the context alive and the argument keeps the WindowProxy alive.
        let id = if proxy.is_null() {
            -1
        } else {
            unsafe { web_extensions_frame_id(context.as_ptr(), proxy) }
        };
        return Ok(Value::from_f64(id as f64));
    }
    // SAFETY: As above. The callee gives up the string.
    let id = if proxy.is_null() {
        0
    } else {
        unsafe { web_extensions_document_id(context.as_ptr(), proxy) }
    };
    if id == 0 {
        return vm.throw_completion_with_utf16_message(
            ErrorKind::Error,
            Utf16String::from_utf8("Could not determine document for target."),
        );
    }
    // SAFETY: The callee gave up the string.
    let id = unsafe { Utf16String::from_raw_owned(id) };
    Ok(Value::from_utf16_string(vm, id))
}

fn get_menu_target_element(vm: &Vm) -> ThrowCompletionOr<Value> {
    let id = vm.argument(0).to_double(vm)? as u64;
    if let Some(realm) = vm.current_realm()
        && let Some(window) = window_from_global_object(realm.global_object())
        && let Some(document) = window.associated_document_if_any()
        && let Some(element) = crate::page::pointers::context_menu_target_element(vm, &document, id)
    {
        return Ok(Value::from_object(wrap_node_in_realm(realm, element.cell())));
    }
    Ok(Value::NULL)
}

fn override_context_menu(vm: &Vm) -> ThrowCompletionOr<Value> {
    let options = vm.argument(0).to_utf16_string(vm)?;
    if let Some(realm) = vm.current_realm()
        && let Some(window) = window_from_global_object(realm.global_object())
        && let Some(document) = window.associated_document_if_any()
    {
        crate::page::pointers::override_context_menu(&document, options);
    }
    Ok(Value::UNDEFINED)
}

#[derive(Trace)]
struct TabUrlFilter {
    #[gc(untraced)]
    patterns: MatchPatternSet,
}

impl NativeClosure for TabUrlFilter {
    fn call(&self, vm: &Vm) -> ThrowCompletionOr<Value> {
        let url = to_usv_string(vm, vm.argument(0))?.to_utf8();
        let url = liburl_rust::basic_parse(&url, liburl_rust::BasicParseOptions::new());
        Ok(Value::from_bool(url.is_some_and(|url| self.patterns.matches(&url))))
    }
}

// Compile a tabs.onUpdated URL filter once, using the same match patterns as tabs.query().
fn compile_tab_url_filter(vm: &Vm) -> ThrowCompletionOr<Value> {
    let urls = create_list_from_array_like(vm, vm.argument(0), None)?;
    let mut patterns = Vec::with_capacity(urls.len());
    for &url in urls.values().iter() {
        if !url.is_string() {
            return vm.throw_completion_with_utf16_message(
                ErrorKind::TypeError,
                Utf16String::from_utf8("A URL pattern is not a string"),
            );
        }
        patterns.push(to_usv_string(vm, url)?.to_utf8());
    }
    let host = to_usv_string(vm, vm.argument(1))?.to_utf8();
    let patterns = match MatchPatternSet::parse_documents(patterns.iter().map(String::as_str), &host) {
        Ok(patterns) => patterns,
        Err(error) => {
            return vm.throw_completion_with_utf16_message(ErrorKind::TypeError, Utf16String::from_utf8(&error));
        }
    };
    let matches = NativeFunction::create_anonymous_closure(vm, TabUrlFilter { patterns }, 1);
    Ok(Value::from_object(matches.upcast::<Object>()))
}

// nextMenuItemId(): the ID of a menu item that a page made without one. The pages of an extension run in one process,
// whose IDs are unique among those of the extension, as the Hub keeps one list of the items of each extension.
// NB: The counter stops at its end rather than wrap around, so that no ID is given twice.
fn next_menu_item_id(vm: &Vm, _context: &CppCell) -> ThrowCompletionOr<Value> {
    static NEXT_MENU_ITEM_ID: AtomicU32 = AtomicU32::new(1);
    match NEXT_MENU_ITEM_ID.try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1)) {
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
        || !(0.0..=15.0).contains(&options)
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
            Ok(Value::from_utf16_string(vm, string))
        }
        _ => Ok(Value::UNDEFINED),
    }
}

fn uncloneable_message(value: Value) -> Exception {
    let message = if value.is_symbol() {
        "unsupported type for structured data".to_owned()
    } else {
        let object = value.as_object();
        let name = if object.is_proxy_object() {
            "Proxy"
        } else if value.is_function() {
            "Function"
        } else if let Some(buffer) = object.downcast::<ArrayBuffer>() {
            if buffer.is_shared_array_buffer() {
                return Exception::dom(
                    "DataCloneError",
                    "The SharedArrayBuffer object cannot be serialized. The Cross-Origin-Opener-Policy and Cross-Origin-Embedder-Policy HTTP headers can be used to enable this.",
                );
            }
            "ArrayBuffer"
        } else {
            object.class().class_name()
        };
        format!("{name} object could not be cloned.")
    };
    Exception::dom("DataCloneError", &message)
}

fn include_reply_property(value: Value) -> bool {
    !value.is_object() || (!value.is_function() && !value.as_object().is_proxy_object())
}

fn encode_message(vm: &Vm, _context: &CppCell) -> ThrowCompletionOr<Value> {
    encode_message_value(
        vm,
        vm.argument(0),
        vm.argument(1).to_boolean(),
        vm.argument(2).to_boolean(),
    )
}

/// Use the same filter as for message replies. For example, an accessor on a returned object is
/// skipped without calling it. Undefined here signals a failure to serialize the result.
pub(crate) fn encode_script_result(vm: &Vm, value: Value) -> Value {
    encode_message_value(vm, value, true, false).unwrap_or(Value::UNDEFINED)
}

fn encode_message_value(
    vm: &Vm,
    value: Value,
    is_reply: bool,
    content_script_request: bool,
) -> ThrowCompletionOr<Value> {
    let realm = vm
        .current_realm()
        .expect("messages and script results are encoded in a realm");
    if value.is_symbol() {
        return Err(Exception::dom("InvalidStateError", "An exception was thrown").throw_in_current_realm(vm));
    }
    let bytes = with_call_context(vm, realm, |cx| {
        let filter: Option<fn(Value) -> bool> = is_reply.then_some(include_reply_property);
        match serialize_storage_record(cx, value, Some(uncloneable_message), filter) {
            Err(Exception::Dom("DataCloneError", message))
                if content_script_request
                    && value.is_object()
                    && DomNode::of_wrapper(&value.as_object(), NodeClassId::Node).is_some() =>
            {
                vm.throw_completion_with_utf16_message(ErrorKind::Error, message)
            }
            result => result.map_err(|error| error.throw(cx)),
        }
    })?;
    if bytes.len() > (MAX_JSON_LENGTH - 2) / 4 * 3 {
        return Ok(Value::UNDEFINED);
    }
    let encoded = base64::encode(&bytes, Alphabet::Standard, false);
    Ok(Value::from_utf16_string(vm, encoded))
}

fn decode_message(vm: &Vm, _context: &CppCell) -> ThrowCompletionOr<Value> {
    let invalid = || Exception::dom("DataCloneError", "Invalid message").throw_in_current_realm(vm);
    let value = vm.argument(0);
    if !value.is_string() {
        return Err(invalid());
    }
    let encoded = value.to_utf16_string(vm)?;
    if encoded.length_in_code_units() > MAX_JSON_LENGTH {
        return Err(invalid());
    }
    let decoded = base64::decode(encoded.as_units().into(), Alphabet::Standard, LastChunkHandling::Strict)
        .map_err(|_| invalid())?;
    let realm = vm.current_realm().expect("a native function runs in a realm");
    with_call_context(vm, realm, |cx| {
        structured_deserialize_for_storage(cx, &decoded).map_err(|error| error.throw(cx))
    })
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
                        document_id: ak::Span<'_, u8>| {
        // SAFETY: LibWeb passes a live WindowProxy, which it keeps rooted for the call.
        let Some(window_proxy) = (unsafe { window_proxy_of_realm(window_proxy, realm) }) else {
            return;
        };
        let window = Value::from_object(window_proxy.wrapper());
        if !describe {
            values.push(window);
            return;
        }
        let description = MarkedVec::new(vm);
        description.push(window);
        description.push(Value::from_f64(f64::from(view_type)));
        description.push(Value::from_f64(view_tab_id as f64));
        description.push(Value::from_string(PrimitiveString::create_from_ascii(
            vm,
            document_id.as_slice(),
        )));
        description.push(Value::from_f64(view_window_id as f64));
        values.push(Value::from_object(
            Array::create_from(vm, realm, &description.values()).upcast::<Object>(),
        ));
    };
    type AddView<'a> = dyn FnMut(*mut c_void, u8, i64, i64, ak::Span<'_, u8>) + 'a;
    let mut add_view: &mut AddView<'_> = &mut add_view;
    unsafe extern "C" fn on_view(
        ctx: *mut c_void,
        window_proxy: *mut c_void,
        view_type: u8,
        tab_id: i64,
        window_id: i64,
        document_id: ak::Span<'_, u8>,
    ) {
        // SAFETY: ctx is the add_view below.
        let add_view = unsafe { &mut *ctx.cast::<&mut AddView<'_>>() };
        add_view(window_proxy, view_type, tab_id, window_id, document_id);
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

#[derive(Trace)]
struct ExtensionSend {
    context: CppCell,
}

impl NativeClosure for ExtensionSend {
    fn call(&self, vm: &Vm) -> ThrowCompletionOr<Value> {
        send(vm, &self.context)
    }
}

#[derive(Trace)]
struct ExtensionReply {
    context: CppCell,
}

impl NativeClosure for ExtensionReply {
    fn call(&self, vm: &Vm) -> ThrowCompletionOr<Value> {
        reply(vm, &self.context)
    }
}

#[derive(Trace)]
struct ExtensionSetHandler {
    context: CppCell,
}

impl NativeClosure for ExtensionSetHandler {
    fn call(&self, vm: &Vm) -> ThrowCompletionOr<Value> {
        set_handler(vm, &self.context)
    }
}

#[derive(Trace)]
struct ExtensionPublicSuffix {
    context: CppCell,
}

impl NativeClosure for ExtensionPublicSuffix {
    fn call(&self, vm: &Vm) -> ThrowCompletionOr<Value> {
        public_suffix(vm, &self.context)
    }
}

#[derive(Trace)]
struct ExtensionViews {
    context: CppCell,
}

impl NativeClosure for ExtensionViews {
    fn call(&self, vm: &Vm) -> ThrowCompletionOr<Value> {
        views(vm, &self.context)
    }
}

#[derive(Trace)]
struct ExtensionControlFilter {
    context: CppCell,
}

impl NativeClosure for ExtensionControlFilter {
    fn call(&self, vm: &Vm) -> ThrowCompletionOr<Value> {
        control_filter(vm, &self.context)
    }
}

#[derive(Trace)]
struct ExtensionNextMenuItemId {
    context: CppCell,
}

impl NativeClosure for ExtensionNextMenuItemId {
    fn call(&self, vm: &Vm) -> ThrowCompletionOr<Value> {
        next_menu_item_id(vm, &self.context)
    }
}

#[derive(Trace)]
struct ExtensionEncodeMessage {
    context: CppCell,
}

impl NativeClosure for ExtensionEncodeMessage {
    fn call(&self, vm: &Vm) -> ThrowCompletionOr<Value> {
        encode_message(vm, &self.context)
    }
}

#[derive(Trace)]
struct ExtensionDecodeMessage {
    context: CppCell,
}

impl NativeClosure for ExtensionDecodeMessage {
    fn call(&self, vm: &Vm) -> ThrowCompletionOr<Value> {
        decode_message(vm, &self.context)
    }
}

#[derive(Trace)]
struct ExtensionTargetId {
    context: CppCell,
}

impl NativeClosure for ExtensionTargetId {
    fn call(&self, vm: &Vm) -> ThrowCompletionOr<Value> {
        target_id(vm, &self.context)
    }
}

#[derive(Trace)]
struct ExtensionCurrentWindowId {
    context: CppCell,
}

impl NativeClosure for ExtensionCurrentWindowId {
    fn call(&self, _: &Vm) -> ThrowCompletionOr<Value> {
        // SAFETY: The function keeps the context alive.
        let window_id = unsafe { web_extensions_current_window_id(self.context.as_ptr()) };
        Ok(Value::from_f64(window_id as f64))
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
    if is_content_script {
        crate::html::devtools_console::attach_content_script_console(vm, realm);
        super::page_access::install(vm, realm);
    }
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
        let send = NativeFunction::create_closure(
            vm,
            ExtensionSend {
                context: context.clone(),
            },
            4,
            const { &PropertyKey::from_constant_string("send") },
            Some(realm),
            None,
        );
        arguments.push(Value::from_object(send.upcast::<Object>()));
        let reply = NativeFunction::create_closure(
            vm,
            ExtensionReply {
                context: context.clone(),
            },
            5,
            const { &PropertyKey::from_constant_string("reply") },
            Some(realm),
            None,
        );
        arguments.push(Value::from_object(reply.upcast::<Object>()));
        let set_handler = NativeFunction::create_closure(
            vm,
            ExtensionSetHandler {
                context: context.clone(),
            },
            1,
            &PropertyKey::from_utf8("setHandler"),
            Some(realm),
            None,
        );
        arguments.push(Value::from_object(set_handler.upcast::<Object>()));
        arguments.push(Value::from_utf16_string(vm, bootstrap_json));
        arguments.push(Value::from_object(realm.global_object()));
        arguments.push(Value::from_bool(is_content_script));
        let public_suffix = NativeFunction::create_closure(
            vm,
            ExtensionPublicSuffix {
                context: context.clone(),
            },
            3,
            &PropertyKey::from_utf8("publicSuffix"),
            Some(realm),
            None,
        );
        arguments.push(Value::from_object(public_suffix.upcast::<Object>()));
        let views = NativeFunction::create_closure(
            vm,
            ExtensionViews {
                context: context.clone(),
            },
            4,
            const { &PropertyKey::from_constant_string("views") },
            Some(realm),
            None,
        );
        arguments.push(Value::from_object(views.upcast::<Object>()));
        let control_filter = NativeFunction::create_closure(
            vm,
            ExtensionControlFilter {
                context: context.clone(),
            },
            3,
            &PropertyKey::from_utf8("controlFilter"),
            Some(realm),
            None,
        );
        let next_menu_item_id = NativeFunction::create_closure(
            vm,
            ExtensionNextMenuItemId {
                context: context.clone(),
            },
            0,
            &PropertyKey::from_utf8("nextMenuItemId"),
            Some(realm),
            None,
        );
        arguments.push(Value::from_object(next_menu_item_id.upcast::<Object>()));
        arguments.push(Value::from_object(control_filter.upcast::<Object>()));
        let encode_message = NativeFunction::create_closure(
            vm,
            ExtensionEncodeMessage {
                context: context.clone(),
            },
            3,
            &PropertyKey::from_utf8("encodeMessage"),
            Some(realm),
            None,
        );
        arguments.push(Value::from_object(encode_message.upcast::<Object>()));
        let decode_message = NativeFunction::create_closure(
            vm,
            ExtensionDecodeMessage {
                context: context.clone(),
            },
            1,
            &PropertyKey::from_utf8("decodeMessage"),
            Some(realm),
            None,
        );
        arguments.push(Value::from_object(decode_message.upcast::<Object>()));
        let target_id = NativeFunction::create_closure(
            vm,
            ExtensionTargetId {
                context: context.clone(),
            },
            2,
            &PropertyKey::from_utf8("targetId"),
            Some(realm),
            None,
        );
        arguments.push(Value::from_object(target_id.upcast::<Object>()));
        arguments.push(Value::from_object(RawNativeFunction::create(
            vm,
            web_native!(get_menu_target_element),
            1,
            &PropertyKey::from_utf8("getMenuTargetElement"),
            Some(realm),
            None,
            None,
        )));
        if is_content_script {
            let sites = weak_map_in(vm, realm, &realm_data(vm, realm).extension_request_sites);
            arguments.push(Value::from_object(sites.upcast::<Object>()));
        } else {
            arguments.push(Value::UNDEFINED);
            let current_window_id =
                NativeFunction::create_anonymous_closure(vm, ExtensionCurrentWindowId { context }, 0);
            arguments.push(Value::from_object(current_window_id.upcast::<Object>()));
            arguments.push(Value::from_object(RawNativeFunction::create(
                vm,
                web_native!(compile_tab_url_filter),
                2,
                &PropertyKey::from_utf8("compileTabUrlFilter"),
                Some(realm),
                None,
                None,
            )));
            arguments.push(Value::from_object(RawNativeFunction::create(
                vm,
                web_native!(override_context_menu),
                1,
                &PropertyKey::from_utf8("overrideContextMenu"),
                Some(realm),
                None,
                None,
            )));
        }
        call(vm, function, Value::UNDEFINED, &arguments.values())
    });
    if let Err(throw) = result {
        report_the_exception(vm, throw.value(), realm);
    }
}

/// # Safety
///
/// `handler` must be a live WebIDL::CallbackType of the content script's handler.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_revoke_page_access(handler: NonNull<c_void>) {
    // SAFETY: The caller passes a live callback function.
    let handler = unsafe { CallbackFunction::from_raw(handler.as_ptr()) };
    realm_data(Vm::of_this_thread(), handler.callback_realm())
        .page_access_active
        .set(false);
}

/// Calls a request callback with the error and result, or an event handler with the kind and ID first.
/// The caller gives the strings up and passes 0 for null.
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
    let (text, json) = (string(text), string(json));
    // SAFETY: The caller passes a live callback function.
    let handler = unsafe { CallbackFunction::from_raw(handler.as_ptr()) };
    if let Some(kind) = string(kind) {
        handler.invoke_and_report(vm, (), (kind, id, text, json));
    } else {
        handler.invoke_and_report(vm, (), (text, json));
    }
}

/// Calls the handler of a context with the kind of message, which the caller gives up, an ID, null, and a new
/// ArrayBuffer of the realm of the handler with the bytes.
///
/// # Safety
///
/// `handler` must be a live WebIDL::CallbackType of a callback function, and `kind` a string that the caller gives up.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_call_handler_with_bytes(
    handler: NonNull<c_void>,
    kind: usize,
    id: f64,
    bytes: ak::Span<'_, u8>,
) {
    let vm = Vm::of_this_thread();
    // SAFETY: The caller gives the string up.
    let kind = unsafe { Utf16String::from_raw_owned(kind) };
    // SAFETY: The caller passes a live callback function.
    let handler = unsafe { CallbackFunction::from_raw(handler.as_ptr()) };
    let buffer = ArrayBuffer::create_from_bytes(vm, handler.callback_realm(), bytes.as_slice(), ArrayBufferShared::No);
    handler.invoke_and_report(
        vm,
        (),
        (kind, id, Value::NULL, Value::from_object(buffer.upcast::<Object>())),
    );
}
