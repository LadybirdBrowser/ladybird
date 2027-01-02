/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The console of a document that DevTools shows, which HTML/Scripting/DevToolsConsole.h describes for C++: the client
//! of the console of the realm of the document's relevant settings object, which hands what the page logs to the client
//! of the document's page, and the $0, $_, $ and $$ helpers that console input sees through a with-scope.

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::{Span, Utf16String, Utf16StringBuilder};
use libjs_rust::api::{
    Array, ConsoleClient, ConsoleClientMethods, ConsoleLogLevel, ConsolePrinterArguments, ConsoleTrace,
    DEFAULT_ATTRIBUTES, EmbedderCell, EmbedderClass, EmbedderValue, ErrorData, ErrorKind, ErrorType, Gc, MarkedVec,
    NativeClosure, NativeFunction, Object, PropertyAttributes, PropertyKey, Realm, RecordedCell, ThrowCompletionOr,
    Trace, Utf16View, Value, Vm, new_object_environment,
};
use libweb_rust::dom::bindings::{self as dom_bindings, InvalidSelectors};
use libweb_rust::dom::devtools_requests::RequestError;
use libweb_rust::dom::node::NodeCell;
use libweb_rust::dom::node_class::NodeClassId;

use crate::bindings::cpp_cell::{LentCppCell, cpp_class};
use crate::bindings::dom_node::{DomNode, wrap_node_in_realm};
use crate::bindings::environment_settings_object::CppEnvironmentSettingsObject;
use crate::bindings::global_object::realm_window_associated_document;
use crate::bindings::interface::with_temporary_execution_context;
use crate::bindings::world::{on_main_thread, with_call_context};
use crate::dom::document::CppDocument;
use crate::dom::document_or_shadow_root::invalid_selectors;
use crate::html::devtools_object_table::{
    DebuggerObjectProperties, DebuggerValue, LoggedObjects, OwnedObjectTable, PropertiesError, compact_text,
    error_summary, preview_text,
};
use crate::html::exception_reporting::extract_error_information;
use crate::html::navigable::CppNavigable;
use crate::html::running_scripts::run_a_classic_script;
use crate::html::script_debugger::with_objects_of_pause;
use crate::webdriver::json::{ErrorSlot, Json, JsonBuilder, JsonCloneSteps, JsonObject, json_clone_steps};

/// Where a console message goes, as HTML/Scripting/DevToolsConsole.cpp names it.
#[repr(u8)]
#[derive(Clone, Copy)]
enum Destination {
    /// The page's buffer, and the DevTools client if it takes messages of the kind.
    BufferAndClient,
    BufferOnly,
    ClientOnly,
}

/// A frame of a stack, as HTML/Scripting/DevToolsConsole.cpp takes it, whose strings are UTF-8 that the call borrows.
#[repr(C)]
struct StackFrame<'a> {
    function: Span<'a, u8>,
    file: Span<'a, u8>,
    line: usize,
    column: usize,
    has_function: bool,
    has_file: bool,
    has_line: bool,
    has_column: bool,
}

unsafe extern "C" {
    fn web_dom_document_devtools_console(document: *mut c_void) -> *mut c_void;
    fn web_html_devtools_console_takes_messages(document: *mut c_void) -> bool;
    fn web_html_devtools_console_send_log(
        document: *mut c_void,
        level: u8,
        destination: Destination,
        location: Option<&StackFrame<'_>>,
        context: *mut c_void,
        arguments: JsonCloneSteps,
    );
    fn web_html_devtools_console_send_trace(
        document: *mut c_void,
        label: Span<'_, u8>,
        frames: *const StackFrame<'_>,
        frame_count: usize,
    );
    fn web_html_devtools_console_send_error(
        document: *mut c_void,
        name: Span<'_, u8>,
        message: Span<'_, u8>,
        frames: *const StackFrame<'_>,
        frame_count: usize,
        in_promise: bool,
    );
    fn web_html_devtools_console_send_group_end(document: *mut c_void);
    fn web_html_devtools_console_element_summary(
        element: *mut c_void,
        context: *mut c_void,
        on_text: unsafe extern "C" fn(*mut c_void, Span<'_, u8>),
    );
    fn web_html_devtools_console_inspected_node(document: *mut c_void) -> *mut c_void;
}

/// The DevTools console of a document, which the document holds.
#[derive(Trace)]
pub(crate) struct DevToolsConsole {
    document: CppDocument,
    /// The client of the console of the realm of the document's relevant settings object.
    client: Gc<ConsoleClient>,
    /// The object whose properties are the helpers, which console input sees through a with-scope over it.
    binding_object: Gc<Object>,
    /// $_, the value of the most recent expression entered into the console.
    most_recent_result: RecordedCell<Value>,
    /// The objects that the console's results hold, which DevTools may expand for as long as the document is shown.
    object_table: OwnedObjectTable,
    /// The objects of the messages that the page logged while a DevTools client was taking them.
    logged_objects: LoggedObjects,
}

static DEVTOOLS_CONSOLE_CLASS: EmbedderClass<DevToolsConsole> = EmbedderClass::new("DevToolsConsole");

impl EmbedderValue for DevToolsConsole {
    const CLASS: &'static EmbedderClass<Self> = &DEVTOOLS_CONSOLE_CLASS;
}

type DevToolsConsoleRef = Gc<EmbedderCell<DevToolsConsole>>;

static DEVTOOLS_CONSOLE_CLIENT_METHODS: ConsoleClientMethods = ConsoleClientMethods {
    printer,
    wants_table: |client| {
        crate::webdriver::bidi::is_active("")
            || devtools_console_of_client(client).is_some_and(|console| console.takes_messages())
    },
    add_css_style_to_current_message: |_, _| {},
    report_exception,
    clear: |_| {},
    end_group,
};

/// The DevTools console that C++ lends an export.
///
/// # Safety
///
/// `console` must be a live DevToolsConsole cell.
unsafe fn console_from_abi(console: NonNull<c_void>) -> DevToolsConsoleRef {
    // SAFETY: Guaranteed by the caller.
    unsafe { Gc::from_non_null(console.cast()) }
}

/// The DevTools console of the document, if it has one.
fn devtools_console_of(document: *mut c_void) -> Option<DevToolsConsoleRef> {
    // SAFETY: The document is live, and holds a live DevToolsConsole cell or none.
    NonNull::new(unsafe { web_dom_document_devtools_console(document) })
        .map(|console| unsafe { console_from_abi(console) })
}

/// The DevTools console that the client hands what it logs to: the one of the associated Document of the Window whose
/// realm the console of the client belongs to.
fn devtools_console_of_client(client: &ConsoleClient) -> Option<DevToolsConsoleRef> {
    let document = realm_window_associated_document(client.console().realm());
    devtools_console_of(document.as_ptr()).filter(|console| {
        core::ptr::eq(console.client.as_ptr(), client)
            || !crate::bindings::realm_data::wrapper_world_of(Vm::of_this_thread(), client.console().realm())
                .is_main_world()
    })
}

fn utf8_of(text: Utf16View<'_>) -> String {
    text.to_utf8()
}

fn stack_frame<'a>(
    function: Option<&'a str>,
    file: Option<&'a str>,
    line: Option<usize>,
    column: Option<usize>,
) -> StackFrame<'a> {
    StackFrame {
        function: Span::new(function.unwrap_or_default().as_bytes()),
        file: Span::new(file.unwrap_or_default().as_bytes()),
        line: line.unwrap_or(0),
        column: column.unwrap_or(0),
        has_function: function.is_some(),
        has_file: file.is_some(),
        has_line: line.is_some(),
        has_column: column.is_some(),
    }
}

/// Where the script that logs a message does so.
struct CallLocation {
    file: String,
    line: usize,
    column: usize,
}

impl CallLocation {
    fn of_running_script(vm: &Vm) -> Option<Self> {
        let range = vm.innermost_source_range()?;
        Some(Self {
            file: utf8_of(Utf16View::of_string(range.filename())),
            line: range.start.line as usize,
            column: range.start.column as usize,
        })
    }

    fn frame(&self) -> StackFrame<'_> {
        stack_frame(None, Some(&self.file), Some(self.line), Some(self.column))
    }
}

impl DevToolsConsole {
    fn serialize_value_into(&self, vm: &Vm, value: Value, result: &DebuggerValue) {
        with_temporary_execution_context(self.binding_object.shape().realm(), || {
            self.object_table.serialize_value_into(vm, value, result);
        });
    }

    fn send_log(
        &self,
        level: ConsoleLogLevel,
        destination: Destination,
        arguments: Vec<Json>,
        location: Option<&StackFrame<'_>>,
    ) {
        let mut arguments = Some(Json::Array(arguments));
        let mut append_arguments = |builder: &JsonBuilder, _: &ErrorSlot| {
            if let Some(arguments) = arguments.take() {
                arguments.append_to(builder);
            }
            true
        };
        let (context, steps) = json_clone_steps(&mut append_arguments);
        // SAFETY: The document is live, and the steps outlive the call.
        unsafe {
            web_html_devtools_console_send_log(
                self.document.as_ptr(),
                level as u8,
                destination,
                location,
                context,
                steps,
            );
        }
    }

    fn send_trace(&self, trace: &ConsoleTrace) {
        let strings: Vec<(String, Option<String>)> = trace
            .stack
            .iter()
            .map(|frame| {
                (
                    utf8_of(Utf16View::of_string(&frame.function_name)),
                    frame
                        .source_file
                        .as_ref()
                        .map(|file| utf8_of(Utf16View::of_string(file))),
                )
            })
            .collect();
        let frames: Vec<StackFrame<'_>> = trace
            .stack
            .iter()
            .zip(&strings)
            .map(|(frame, (function, file))| stack_frame(Some(function), file.as_deref(), frame.line, frame.column))
            .collect();
        let label = utf8_of(Utf16View::of_string(&trace.label));
        // SAFETY: The document is live, and the label and the frames are lent for the call.
        unsafe {
            web_html_devtools_console_send_trace(
                self.document.as_ptr(),
                Span::new(label.as_bytes()),
                frames.as_ptr(),
                frames.len(),
            );
        }
    }

    fn takes_messages(&self) -> bool {
        // SAFETY: The document is live.
        unsafe { web_html_devtools_console_takes_messages(self.document.as_ptr()) }
    }
}

/// The text that a console shows for an element, such as <div id="main">, if the value is one.
fn element_summary(value: Value) -> Option<Vec<u8>> {
    unsafe extern "C" fn on_text(text: *mut c_void, bytes: Span<'_, u8>) {
        // SAFETY: text is the text of the caller, and C++ lends the bytes for the call.
        unsafe { *text.cast::<Vec<u8>>() = bytes.as_slice().to_vec() };
    }

    if !value.is_object() {
        return None;
    }
    let element = DomNode::of_wrapper(&value.as_object(), NodeClassId::Element)?;
    let mut text = Vec::new();
    // SAFETY: The element is live, and the text outlives the call.
    unsafe { web_html_devtools_console_element_summary(element.as_ptr(), (&raw mut text).cast(), on_text) };
    Some(text)
}

/// The text that a console prints for a value.
fn console_text(vm: &Vm, value: Value) -> Vec<u8> {
    element_summary(value).unwrap_or_else(|| compact_text(vm, value))
}

fn type_json(value_type: &str) -> Json {
    let mut serialized = JsonObject::default();
    serialized.set("type", Json::string(value_type));
    Json::Object(serialized)
}

// https://firefox-source-docs.mozilla.org/devtools/backend/protocol.html#grips
/// A value as the page's buffer of console messages keeps it, without objects or their properties.
pub(crate) fn serialize_console_value(vm: &Vm, value: Value) -> Json {
    if value.is_undefined() {
        return type_json("undefined");
    }
    if value.is_null() {
        return type_json("null");
    }
    if value.is_boolean() {
        return Json::Boolean(value.as_bool());
    }
    if value.is_string() {
        return Json::String(preview_text(Utf16View::of_string(&value.as_string().utf16_string())));
    }
    if value.is_number() {
        let number = value.as_f64();
        if number.is_nan() {
            return type_json("NaN");
        }
        if number.is_infinite() {
            return type_json(if number < 0.0 { "-Infinity" } else { "Infinity" });
        }
        if number == 0.0 && number.is_sign_negative() {
            return type_json("-0");
        }
        return Json::Number(number);
    }
    if value.is_bigint() {
        let mut text = console_text(vm, value);
        if text.last() == Some(&b'n') {
            text.pop();
        }
        let mut serialized = JsonObject::default();
        serialized.set("type", Json::string("BigInt"));
        serialized.set("text", Json::String(text));
        return Json::Object(serialized);
    }
    Json::String(console_text(vm, value))
}

pub(crate) fn attach_content_script_console(vm: &Vm, realm: Gc<Realm>) {
    let console = realm.intrinsics().console_object(vm).console();
    console.set_client(ConsoleClient::create(vm, console, &CONTENT_SCRIPT_CONSOLE_METHODS));
}

static CONTENT_SCRIPT_CONSOLE_METHODS: ConsoleClientMethods = ConsoleClientMethods {
    printer: content_script_printer,
    wants_table: |_| false,
    add_css_style_to_current_message: |_, _| {},
    report_exception,
    clear: |_| {},
    end_group,
};

fn content_script_printer<'vm>(
    client: &ConsoleClient,
    vm: &'vm Vm,
    level: ConsoleLogLevel,
    arguments: ConsolePrinterArguments<'vm>,
) -> ThrowCompletionOr<Value> {
    let Some(console) = devtools_console_of_client(client) else {
        return Ok(Value::UNDEFINED);
    };
    let arguments = match arguments {
        ConsolePrinterArguments::Values(values) => values
            .values()
            .iter()
            .take(100)
            .map(|&value| {
                // FIXME: Give isolated worlds their own object tables for live previews.
                if value.is_object() {
                    Json::string(value.as_object().class().class_name())
                } else {
                    serialize_console_value(vm, value)
                }
            })
            .collect(),
        ConsolePrinterArguments::Group(group) => vec![Json::String(Utf16View::of_string(&group.label).to_wtf8())],
        ConsolePrinterArguments::Trace(trace) => {
            console.send_trace(&trace);
            return Ok(Value::UNDEFINED);
        }
    };
    let location = CallLocation::of_running_script(vm);
    let level = if level == ConsoleLogLevel::Table {
        ConsoleLogLevel::Log
    } else {
        level
    };
    console.send_log(
        level,
        Destination::BufferAndClient,
        arguments,
        location.as_ref().map(CallLocation::frame).as_ref(),
    );
    Ok(Value::UNDEFINED)
}

// 2.3. Printer(logLevel, args[, options]), https://console.spec.whatwg.org/#printer
fn printer<'vm>(
    client: &ConsoleClient,
    vm: &'vm Vm,
    log_level: ConsoleLogLevel,
    arguments: ConsolePrinterArguments<'vm>,
) -> ThrowCompletionOr<Value> {
    let devtools_console = devtools_console_of_client(client);

    let argument_values = match arguments {
        ConsolePrinterArguments::Trace(trace) => {
            crate::html::debug_output::output_debug_message(log_level, Utf16View::of_string(&trace.label));
            if let Some(devtools_console) = devtools_console {
                devtools_console.send_trace(&trace);
            }
            return Ok(Value::UNDEFINED);
        }
        ConsolePrinterArguments::Group(group) => {
            crate::html::debug_output::output_debug_message(log_level, Utf16View::of_string(&group.label));
            if let Some(devtools_console) = devtools_console {
                let label = Utf16View::of_string(&group.label).to_wtf8();
                let location = CallLocation::of_running_script(vm);
                let location = location.as_ref().map(CallLocation::frame);
                let location = location.as_ref();
                devtools_console.send_log(
                    log_level,
                    Destination::BufferAndClient,
                    vec![Json::String(label)],
                    location,
                );
            }
            return Ok(Value::UNDEFINED);
        }
        ConsolePrinterArguments::Values(values) => values,
    };
    let values = argument_values.values();
    let is_table = log_level == ConsoleLogLevel::Table && values.first().is_some_and(|value| value.is_object());

    const MAX_OUTPUT_LENGTH: usize = 8192;
    const MAX_ARGUMENT_COUNT: usize = 100;

    let mut buffered_arguments = Vec::new();
    let mut output_builder = Utf16StringBuilder::new();
    let argument_count = values.len().min(MAX_ARGUMENT_COUNT);
    for (index, value) in values[..argument_count].iter().copied().enumerate() {
        if output_builder.len() >= MAX_OUTPUT_LENGTH {
            output_builder.append_ascii(" ...");
            buffered_arguments.push(Json::string("..."));
            break;
        }
        let serialized = serialize_console_value(vm, value);
        let text = match (&serialized, value.is_object()) {
            (Json::String(text), true) => text.clone(),
            _ => console_text(vm, value),
        };
        if index > 0 {
            output_builder.append_ascii(" ");
        }
        let utf16_text = Utf16String::from_utf8(&String::from_utf8_lossy(&text));
        let remaining = MAX_OUTPUT_LENGTH - output_builder.len();
        let utf16_view = Utf16View::of_string(&utf16_text);
        let text_length = utf16_view.length_in_code_units();
        output_builder.append(utf16_view.substring_view(0, text_length.min(remaining)));
        if is_table {
            buffered_arguments.push(Json::string("Object"));
        } else if value.is_object() && element_summary(value).is_none() {
            buffered_arguments.push(
                error_summary(vm, value.as_object())
                    .map_or_else(|| Json::string(value.as_object().class().class_name()), Json::String),
            );
        } else {
            buffered_arguments.push(serialized);
        }
        if text_length > remaining || (index + 1 == argument_count && argument_count < values.len()) {
            output_builder.append_ascii(" ...");
            buffered_arguments.push(Json::string("..."));
            break;
        }
    }
    let output = output_builder.into_utf16_string();
    crate::html::debug_output::output_debug_message(log_level, Utf16View::of_string(&output));

    let Some(devtools_console) = devtools_console else {
        return Ok(Value::UNDEFINED);
    };

    let location = CallLocation::of_running_script(vm);
    let location = location.as_ref().map(CallLocation::frame);

    // The history keeps primitive values and object summaries, without retaining objects or their properties.
    devtools_console.send_log(
        if is_table { ConsoleLogLevel::Log } else { log_level },
        Destination::BufferOnly,
        buffered_arguments,
        location.as_ref(),
    );

    // A DevTools client that takes the messages gets grips for the objects instead, which it may expand.
    if !devtools_console.takes_messages() {
        return Ok(Value::UNDEFINED);
    }

    let serialized_arguments = if is_table {
        devtools_console
            .logged_objects
            .serialize_console_table_arguments(vm, values[0].as_object())
    } else {
        devtools_console.logged_objects.serialize_message_arguments(vm, &values)
    };
    devtools_console.send_log(
        log_level,
        Destination::ClientOnly,
        serialized_arguments,
        location.as_ref(),
    );
    Ok(Value::UNDEFINED)
}

fn report_exception(
    client: &ConsoleClient,
    name: Utf16View<'_>,
    message: Utf16View<'_>,
    error_data: &ErrorData,
    in_promise: bool,
) {
    let Some(devtools_console) = devtools_console_of_client(client) else {
        return;
    };

    let strings: Vec<(String, String, u32, u32)> = error_data
        .traceback()
        .iter()
        .map(|frame| {
            let (filename, line, column) = frame.source_position();
            (
                utf8_of(Utf16View::of_string(&frame.function_name)),
                utf8_of(filename),
                line,
                column,
            )
        })
        .collect();
    let frames: Vec<StackFrame<'_>> = strings
        .iter()
        .filter_map(|(function, file, line, column)| {
            let has_function = !function.is_empty();
            let has_file = !file.is_empty() || *line != 0 || *column != 0;
            if !has_function && !has_file {
                return None;
            }
            let (file, line, column) = if has_file {
                (Some(file.as_str()), Some(*line as usize), Some(*column as usize))
            } else {
                (None, None, None)
            };
            Some(stack_frame(
                has_function.then_some(function.as_str()),
                file,
                line,
                column,
            ))
        })
        .collect();
    let name = utf8_of(name);
    let message = utf8_of(message);
    // SAFETY: The document is live, and the strings and the frames are lent for the call.
    unsafe {
        web_html_devtools_console_send_error(
            devtools_console.document.as_ptr(),
            Span::new(name.as_bytes()),
            Span::new(message.as_bytes()),
            frames.as_ptr(),
            frames.len(),
            in_promise,
        );
    }
}

fn end_group(client: &ConsoleClient) {
    if let Some(devtools_console) = devtools_console_of_client(client) {
        // SAFETY: The document is live.
        unsafe { web_html_devtools_console_send_group_end(devtools_console.document.as_ptr()) };
    }
}

/// The console whose helpers the this value is the object of, or a TypeError.
fn this_console(vm: &Vm, console: DevToolsConsoleRef) -> ThrowCompletionOr<DevToolsConsoleRef> {
    let this_value = vm.this_value();
    if this_value.is_object() && this_value.as_object() == console.binding_object {
        return Ok(console);
    }
    vm.throw_completion(
        ErrorKind::TypeError,
        ErrorType::NotAnObjectOfType,
        &[&"ConsoleGlobalEnvironmentExtensions"],
    )
}

/// The node that the second argument of $ and $$ is, which they query instead of the document, if it is given.
fn parent_node_argument(vm: &Vm, console: &DevToolsConsole) -> ThrowCompletionOr<DomNode> {
    if vm.argument_count() <= 1 {
        // NB: The helpers query the document that the Window has when they are called, which is another one than
        //     the document of the console once the Window is reused for a navigation.
        let document = realm_window_associated_document(console.binding_object.shape().realm());
        return Ok(document.node());
    }
    let argument = vm.argument(1);
    if argument.is_object() {
        let object = argument.as_object();
        for class in [
            NodeClassId::Element,
            NodeClassId::Document,
            NodeClassId::DocumentFragment,
        ] {
            if let Some(node) = DomNode::of_wrapper(&object, class) {
                return Ok(node);
            }
        }
    }
    vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAnObjectOfType, &[&"Node"])
}

/// Throws the exception for a selectors string that does not parse in the realm of the helpers.
#[cold]
fn throw_invalid_selectors<T>(vm: &Vm, console: &DevToolsConsole, error: InvalidSelectors) -> ThrowCompletionOr<T> {
    let realm = console.binding_object.shape().realm();
    Err(with_call_context(vm, realm, |cx| invalid_selectors(error).throw(cx)))
}

fn wrap_node(console: &DevToolsConsole, node: &NodeCell) -> Value {
    Value::from_object(wrap_node_in_realm(console.binding_object.shape().realm(), node))
}

// $0, the DOM node currently selected in the inspector
fn inspected_node_getter(vm: &Vm, console: &DevToolsConsoleRef) -> ThrowCompletionOr<Value> {
    let console = this_console(vm, *console)?;
    let document = realm_window_associated_document(console.binding_object.shape().realm());
    // SAFETY: LibWeb returns null or a live node.
    let node = unsafe { web_html_devtools_console_inspected_node(document.as_ptr()) };
    if node.is_null() {
        return Ok(Value::UNDEFINED);
    }
    // SAFETY: LibWeb returns a live node.
    let node = unsafe { DomNode::from_ptr(node) }.expect("the node is not null");
    Ok(wrap_node(&console, node.cell()))
}

// $_, the value of the most recent expression entered into the console
fn most_recent_result_getter(vm: &Vm, console: &DevToolsConsoleRef) -> ThrowCompletionOr<Value> {
    let console = this_console(vm, *console)?;
    Ok(console.most_recent_result.get())
}

// $(selector, element), equivalent to `(element || document).querySelector(selector)`
fn query_selector_function(vm: &Vm, console: &DevToolsConsoleRef) -> ThrowCompletionOr<Value> {
    let console = this_console(vm, *console)?;
    let selectors = vm.argument(0).to_utf16_string(vm)?;
    let node = parent_node_argument(vm, &console)?;
    match dom_bindings::query_selector(on_main_thread(vm), node.cell(), &selectors) {
        Ok(element) => Ok(element.map_or(Value::NULL, |element| wrap_node(&console, element.cell()))),
        Err(error) => throw_invalid_selectors(vm, &console, error),
    }
}

// $$(selector, element), equivalent to `(element || document).querySelectorAll(selector)`
fn query_selector_all_function(vm: &Vm, console: &DevToolsConsoleRef) -> ThrowCompletionOr<Value> {
    let console = this_console(vm, *console)?;
    let selectors = vm.argument(0).to_utf16_string(vm)?;
    let node = parent_node_argument(vm, &console)?;
    let wrapped_nodes = MarkedVec::new(vm);
    let result = dom_bindings::with_query_selector_all(on_main_thread(vm), node.cell(), &selectors, |elements| {
        for element in elements.as_slice() {
            wrapped_nodes.push(wrap_node(&console, element.cell()));
        }
    });
    if let Err(error) = result {
        return throw_invalid_selectors(vm, &console, error);
    }
    let realm = console.binding_object.shape().realm();
    Ok(Value::from_object(Array::create_from_list(vm, realm, &wrapped_nodes)))
}

#[derive(Trace)]
struct InspectedNode {
    console: DevToolsConsoleRef,
}

impl NativeClosure for InspectedNode {
    fn call(&self, vm: &Vm) -> ThrowCompletionOr<Value> {
        inspected_node_getter(vm, &self.console)
    }
}

#[derive(Trace)]
struct MostRecentResult {
    console: DevToolsConsoleRef,
}

impl NativeClosure for MostRecentResult {
    fn call(&self, vm: &Vm) -> ThrowCompletionOr<Value> {
        most_recent_result_getter(vm, &self.console)
    }
}

#[derive(Trace)]
struct QuerySelector {
    console: DevToolsConsoleRef,
}

impl NativeClosure for QuerySelector {
    fn call(&self, vm: &Vm) -> ThrowCompletionOr<Value> {
        query_selector_function(vm, &self.console)
    }
}

#[derive(Trace)]
struct QuerySelectorAll {
    console: DevToolsConsoleRef,
}

impl NativeClosure for QuerySelectorAll {
    fn call(&self, vm: &Vm) -> ThrowCompletionOr<Value> {
        query_selector_all_function(vm, &self.console)
    }
}

fn define_accessor(vm: &Vm, console: DevToolsConsoleRef, name: &str, getter: impl NativeClosure) {
    let realm = console.binding_object.shape().realm();
    let key = PropertyKey::from_utf8(name);
    let getter = NativeFunction::create_closure(vm, getter, 0, &key, Some(realm), Some("get"));
    console
        .binding_object
        .define_direct_accessor(vm, &key, Some(getter.upcast()), None, PropertyAttributes::new(0));
}

fn define_function(vm: &Vm, console: DevToolsConsoleRef, name: &str, behaviour: impl NativeClosure) {
    let realm = console.binding_object.shape().realm();
    let key = PropertyKey::from_utf8(name);
    let function = NativeFunction::create_closure(vm, behaviour, 2, &key, Some(realm), None);
    console
        .binding_object
        .define_direct_property(vm, &key, Value::from_object(function), DEFAULT_ATTRIBUTES);
}

/// A new DevTools console of the document, whose helpers and client belong to the realm of the settings object, the
/// document's relevant settings object.
#[unsafe(no_mangle)]
pub extern "C" fn web_html_devtools_console_create(
    document: &LentCppCell<cpp_class::Document>,
    settings: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
) -> *mut c_void {
    let vm = settings.vm();
    let realm = CppEnvironmentSettingsObject::from_lent(settings).realm();
    let console = realm.intrinsics().console_object(vm).console();
    let client = ConsoleClient::create(vm, console, &DEVTOOLS_CONSOLE_CLIENT_METHODS);
    let binding_object = Object::create(vm, realm, None);
    let devtools_console = DEVTOOLS_CONSOLE_CLASS.allocate(vm, |_| DevToolsConsole {
        document: CppDocument::from_lent(document),
        client,
        binding_object,
        most_recent_result: RecordedCell::new(Value::UNDEFINED),
        object_table: OwnedObjectTable::default(),
        logged_objects: LoggedObjects::default(),
    });

    define_accessor(
        vm,
        devtools_console,
        "$0",
        InspectedNode {
            console: devtools_console,
        },
    );
    define_accessor(
        vm,
        devtools_console,
        "$_",
        MostRecentResult {
            console: devtools_console,
        },
    );
    define_function(
        vm,
        devtools_console,
        "$",
        QuerySelector {
            console: devtools_console,
        },
    );
    define_function(
        vm,
        devtools_console,
        "$$",
        QuerySelectorAll {
            console: devtools_console,
        },
    );

    devtools_console.as_ptr().cast()
}

/// Makes the client of the DevTools console the client of the console of its realm.
///
/// # Safety
///
/// `console` must be a live DevToolsConsole cell.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_devtools_console_attach(console: NonNull<c_void>) {
    let vm = Vm::of_this_thread();
    // SAFETY: Guaranteed by the caller.
    let devtools_console = unsafe { console_from_abi(console) };
    let realm = devtools_console.binding_object.shape().realm();
    realm
        .intrinsics()
        .console_object(vm)
        .console()
        .set_client(devtools_console.client);
}

/// What becomes of an exception that console input does not catch.
#[derive(Clone, Copy, PartialEq, Eq)]
enum UncaughtInputException {
    /// The page is told of it, as of an exception of a script of its own.
    Report,
    /// Only the console that asked for the input to run is told of it.
    Return,
}

/// Runs the HTML::ClassicScript of the console input with a with-scope over the helpers, and serializes its result
/// into `result`.
fn run_input(
    vm: &Vm,
    devtools_console: &DevToolsConsole,
    script: NonNull<c_void>,
    uncaught_exception: UncaughtInputException,
    result: &DebuggerValue,
) -> ThrowCompletionOr<()> {
    let realm = devtools_console.binding_object.shape().realm();
    let with_scope = new_object_environment(
        vm,
        devtools_console.binding_object,
        true,
        Some(realm.global_environment().upcast()),
    );
    let value = run_a_classic_script(
        vm,
        script,
        uncaught_exception == UncaughtInputException::Return,
        Some(with_scope.upcast()),
    )?;
    devtools_console.most_recent_result.set(value);
    devtools_console.serialize_value_into(vm, value, result);
    Ok(())
}

/// Runs the HTML::ClassicScript of the console input, and serializes its result into `result`. Returns whether the
/// script completed normally. An exception it does not catch is reported to the page.
///
/// # Safety
///
/// `console` must be a live DevToolsConsole cell.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_devtools_console_run_input(
    console: NonNull<c_void>,
    script: NonNull<c_void>,
    result: &DebuggerValue,
) -> bool {
    // SAFETY: Guaranteed by the caller.
    let devtools_console = unsafe { console_from_abi(console) };
    let vm = Vm::of_this_thread();
    run_input(vm, &devtools_console, script, UncaughtInputException::Report, result).is_ok()
}

/// Runs the HTML::ClassicScript of the console input, and serializes into `result` its result, or the exception it did
/// not catch or that parsing it gave. Returns whether the script completed normally, and otherwise writes the text of
/// the exception, which the caller adopts.
///
/// # Safety
///
/// `console` must be a live DevToolsConsole cell, and `exception_message` must be writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_devtools_console_evaluate_input(
    console: NonNull<c_void>,
    script: NonNull<c_void>,
    result: &DebuggerValue,
    exception_message: *mut usize,
) -> bool {
    // SAFETY: Guaranteed by the caller.
    let devtools_console = unsafe { console_from_abi(console) };
    let vm = Vm::of_this_thread();
    match run_input(vm, &devtools_console, script, UncaughtInputException::Return, result) {
        Ok(()) => true,
        Err(exception) => {
            devtools_console.serialize_value_into(vm, exception.value(), result);
            let information = extract_error_information(vm, exception.value());
            // SAFETY: Guaranteed by the caller.
            unsafe { exception_message.write(information.message.into_raw()) };
            false
        }
    }
}

/// Whether DevTools may expand the object of the ID in the console.
///
/// # Safety
///
/// `console` must be a live DevToolsConsole cell.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_devtools_console_has_object(console: NonNull<c_void>, object_id: u64) -> bool {
    // SAFETY: Guaranteed by the caller.
    let devtools_console = unsafe { console_from_abi(console) };
    devtools_console.object_table.contains(object_id) || devtools_console.logged_objects.contains(object_id)
}

/// Lists the prototype and the own properties of the object of the ID in the console into the result.
///
/// # Safety
///
/// `console` must be a live DevToolsConsole cell.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_devtools_console_object_properties(
    console: NonNull<c_void>,
    object_id: u64,
    result: &DebuggerObjectProperties,
) -> PropertiesError {
    let vm = Vm::of_this_thread();
    // SAFETY: Guaranteed by the caller.
    let devtools_console = unsafe { console_from_abi(console) };
    let realm = devtools_console.binding_object.shape().realm();
    with_temporary_execution_context(realm, || {
        if devtools_console.logged_objects.contains(object_id) {
            return devtools_console
                .logged_objects
                .properties_for_object(vm, object_id, result);
        }
        devtools_console
            .object_table
            .properties_for_object(vm, object_id, result)
    })
    .unwrap_or(PropertiesError::UnknownObject)
}

/// The most entries of an object that one answer has.
const MAXIMUM_ENTRY_COUNT: usize = 1000;

/// What the Map or the Set with the ID "objectId" holds, from the entry at the index "start" on, and how many entries it
/// has. The object is one of a console of the page whose top-level document is `document`, or of the pause of the
/// debugger, which "scope" tells.
pub(crate) fn object_entries(
    vm: &Vm,
    document: &NodeCell,
    request: &serde_json::Value,
) -> Result<serde_json::Value, RequestError> {
    let integer = |name: &str| request.get(name).and_then(serde_json::Value::as_u64);
    let object_id = integer("objectId").ok_or(RequestError::InvalidRequest)?;
    let index = |name: &str| integer(name).and_then(|index| usize::try_from(index).ok()).unwrap_or(0);
    let (start, count) = (index("start"), index("count").min(MAXIMUM_ENTRY_COUNT));

    let entries = if request.get("scope").and_then(serde_json::Value::as_str) == Some("pause") {
        with_objects_of_pause(|vm, objects| objects.entries_of_object(vm, object_id, start, count)).flatten()
    } else {
        // NB: An object of a console result is in the top-level document's console, but a logged one is in the console of
        //     whichever document logged it.
        // SAFETY: The caller lends a live Document.
        let top_level_document = unsafe { CppDocument::from_raw(core::ptr::from_ref(document).cast_mut().cast()) };
        let navigables = top_level_document.descendant_navigables(vm);
        let navigables = navigables.values();
        let nested_documents = navigables
            .iter()
            .filter(|navigable| navigable.is_local())
            .filter_map(CppNavigable::active_document);
        core::iter::once(top_level_document)
            .chain(nested_documents)
            .filter_map(|document| devtools_console_of(document.as_ptr()))
            .find_map(|console| {
                let realm = console.binding_object.shape().realm();
                with_temporary_execution_context(realm, || {
                    console
                        .logged_objects
                        .entries_of_object(vm, object_id, start, count)
                        .or_else(|| console.object_table.entries_of_object(vm, object_id, start, count))
                })
            })
    };
    entries
        .map(|entries| json_value(&entries))
        .ok_or(RequestError::NoSuchObject)
}

/// The same value for an answer to a request of DevTools.
fn json_value(json: &Json) -> serde_json::Value {
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    match json {
        Json::Null => serde_json::Value::Null,
        Json::Boolean(boolean) => (*boolean).into(),
        Json::Integer(integer) => (*integer).into(),
        Json::Number(number) => (*number).into(),
        Json::String(string) => text(string).into(),
        Json::Array(items) => items.iter().map(json_value).collect(),
        Json::Object(object) => object
            .0
            .iter()
            .map(|(name, value)| (text(name), json_value(value)))
            .collect(),
    }
}

/// Lets go of the objects of the messages that the page logged.
///
/// # Safety
///
/// `console` must be a live DevToolsConsole cell.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_devtools_console_forget_logged_objects(console: NonNull<c_void>) {
    // SAFETY: Guaranteed by the caller.
    unsafe { console_from_abi(console) }.logged_objects.clear();
}
