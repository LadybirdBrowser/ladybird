/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/JsonArray.h>
#include <AK/StringBuilder.h>
#include <AK/Utf16String.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/HTML/Scripting/ClassicScript.h>
#include <LibWeb/HTML/Scripting/DevToolsConsole.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/WebDriver/JSON.h>
#include <LibWebCommon/WebView/ConsoleOutput.h>

namespace Web::HTML {

// NB: Why the Rust bindings could not list the properties of an object.
enum class PropertiesError : u8 {
    None,
    Prototype,
    Properties,
    Property,
    UnknownObject,
};

// NB: Where a console message goes.
enum class ConsoleMessageDestination : u8 {
    // The page's buffer, and the DevTools client if it takes messages of the kind.
    BufferAndClient,
    BufferOnly,
    ClientOnly,
};

// NB: A frame of a stack that the Rust bindings hand over, whose strings are UTF-8.
struct DevToolsConsoleStackFrame {
    ReadonlyBytes function;
    ReadonlyBytes file;
    size_t line;
    size_t column;
    bool has_function;
    bool has_file;
    bool has_line;
    bool has_column;
};

// NB: The console of the Rust bindings, in Bindings/Rust/src/html/devtools_console.rs.
extern "C" {
GC::ForeignCell* web_html_devtools_console_create(DOM::Document&, EnvironmentSettingsObject&);
void web_html_devtools_console_attach(GC::ForeignCell&);
bool web_html_devtools_console_run_input(GC::ForeignCell&, ClassicScript&, WebView::DebuggerValue& result);
bool web_html_devtools_console_evaluate_input(GC::ForeignCell&, ClassicScript&, WebView::DebuggerValue& result, FlatPtr* exception_message);
bool web_html_devtools_console_has_object(GC::ForeignCell&, u64 object_id);
PropertiesError web_html_devtools_console_object_properties(GC::ForeignCell&, u64 object_id, WebView::DebuggerObjectProperties&);
void web_html_devtools_console_forget_logged_objects(GC::ForeignCell&);
}

bool attach_devtools_console(DOM::Document& document)
{
    if (!document.devtools_console()) {
        if (document.is_temporary_document_for_fragment_parsing())
            return false;
        document.set_devtools_console(*web_html_devtools_console_create(document, document.relevant_settings_object()));
    }
    web_html_devtools_console_attach(*document.devtools_console());
    return true;
}

Optional<WebView::DebuggerValue> run_devtools_console_input(DOM::Document& document, StringView source)
{
    auto console = document.devtools_console();
    if (!console)
        return {};

    auto& settings = document.relevant_settings_object();
    auto script = ClassicScript::create("(console)", Utf16String::from_utf8(source), settings, settings.api_base_url());

    WebView::DebuggerValue result;
    if (web_html_devtools_console_run_input(*console, script, result))
        return result;
    return {};
}

Optional<WebView::DebuggerEvaluationResult> evaluate_devtools_console_input(DOM::Document& document, StringView source)
{
    auto console = document.devtools_console();
    if (!console)
        return {};

    auto& settings = document.relevant_settings_object();
    auto script = ClassicScript::create("(console)", Utf16String::from_utf8(source), settings, settings.api_base_url());

    WebView::DebuggerEvaluationResult result;
    FlatPtr exception_message = 0;
    result.is_throw = !web_html_devtools_console_evaluate_input(*console, script, result.value, &exception_message);
    if (result.is_throw)
        result.exception_message = Utf16String::adopt_raw(exception_message);
    return result;
}

bool devtools_console_has_object(DOM::Document& document, u64 object_id)
{
    auto console = document.devtools_console();
    return console && web_html_devtools_console_has_object(*console, object_id);
}

ErrorOr<WebView::DebuggerObjectProperties> devtools_console_object_properties(DOM::Document& document, u64 object_id)
{
    auto console = document.devtools_console();
    if (!console)
        return Error::from_string_literal("Unable to locate object");

    WebView::DebuggerObjectProperties result;
    switch (web_html_devtools_console_object_properties(*console, object_id, result)) {
    case PropertiesError::None:
        return result;
    case PropertiesError::Prototype:
        return Error::from_string_literal("Unable to inspect object prototype");
    case PropertiesError::Properties:
        return Error::from_string_literal("Unable to inspect object properties");
    case PropertiesError::Property:
        return Error::from_string_literal("Unable to inspect object property");
    case PropertiesError::UnknownObject:
        return Error::from_string_literal("Unable to locate object");
    }
    VERIFY_NOT_REACHED();
}

void forget_devtools_console_logged_objects(DOM::Document& document)
{
    if (auto console = document.devtools_console())
        web_html_devtools_console_forget_logged_objects(*console);
}

static WebView::StackFrame stack_frame_from_rust(DevToolsConsoleStackFrame const& frame)
{
    WebView::StackFrame stack_frame;
    if (frame.has_function)
        stack_frame.function = String::from_utf8_without_validation(frame.function);
    if (frame.has_file)
        stack_frame.file = String::from_utf8_without_validation(frame.file);
    if (frame.has_line)
        stack_frame.line = frame.line;
    if (frame.has_column)
        stack_frame.column = frame.column;
    return stack_frame;
}

static Vector<WebView::StackFrame> stack_frames_from_rust(DevToolsConsoleStackFrame const* frames, size_t count)
{
    Vector<WebView::StackFrame> result;
    result.ensure_capacity(count);
    for (auto const& frame : ReadonlySpan<DevToolsConsoleStackFrame> { frames, count })
        result.unchecked_append(stack_frame_from_rust(frame));
    return result;
}

static void send_console_output(DOM::Document& document, WebView::ConsoleOutput console_output, ConsoleMessageDestination destination = ConsoleMessageDestination::BufferAndClient)
{
    auto& client = document.page().client();
    if (destination != ConsoleMessageDestination::ClientOnly)
        client.buffer_console_output(console_output);
    if (destination == ConsoleMessageDestination::BufferOnly)
        return;

    if (destination == ConsoleMessageDestination::BufferAndClient) {
        auto is_error = console_output.output.has<WebView::ConsoleError>();
        if (!(is_error ? client.devtools_takes_console_errors() : client.devtools_takes_console_messages()))
            return;
    }
    client.did_output_js_console_message(console_output);
}

void log_console_warning(DOM::Document& document, String message)
{
    send_console_output(document, {
                                      .timestamp = UnixDateTime::now(),
                                      .output = WebView::ConsoleLog {
                                          .level = WebView::ConsoleLogLevel::Warn,
                                          .arguments = { move(message) },
                                          .location = {},
                                          .stacktrace = {},
                                      },
                                  });
}

// NB: Called by the Rust bindings, in Bindings/Rust/src/html/devtools_console.rs.
// NB: The consoles that the Rust bindings implement write their debug output through this, see
//     Libraries/LibWeb/Bindings/Rust/src/html/debug_output.rs, so that it carries the prefix of dbgln().
extern "C" void web_html_write_debug_line(u8 const* line, size_t length);

void web_html_write_debug_line(u8 const* line, size_t length)
{
    dbgln("{}", StringView { line, length });
}

extern "C" {
GC::ForeignCell* web_dom_document_devtools_console(DOM::Document&);
bool web_html_devtools_console_takes_messages(DOM::Document&);
void web_html_devtools_console_send_log(DOM::Document&, u8 level, ConsoleMessageDestination, DevToolsConsoleStackFrame const* location, void* context, WebDriver::JSONCloneSteps arguments);
void web_html_devtools_console_send_trace(DOM::Document&, ReadonlyBytes label, DevToolsConsoleStackFrame const* frames, size_t frame_count);
void web_html_devtools_console_send_error(DOM::Document&, ReadonlyBytes name, ReadonlyBytes message, DevToolsConsoleStackFrame const* frames, size_t frame_count, bool in_promise);
void web_html_devtools_console_send_group_end(DOM::Document&);
void web_html_devtools_console_element_summary(DOM::Element&, void* context, void (*on_text)(void*, ReadonlyBytes));
DOM::Node* web_html_devtools_console_inspected_node(DOM::Document&);
}

GC::ForeignCell* web_dom_document_devtools_console(DOM::Document& document)
{
    return document.devtools_console().ptr();
}

bool web_html_devtools_console_takes_messages(DOM::Document& document)
{
    return document.page().client().devtools_takes_console_messages();
}

void web_html_devtools_console_send_log(DOM::Document& document, u8 level, ConsoleMessageDestination destination, DevToolsConsoleStackFrame const* location, void* context, WebDriver::JSONCloneSteps arguments)
{
    Optional<WebView::StackFrame> source;
    if (location)
        source = stack_frame_from_rust(*location);
    auto arguments_array = MUST(WebDriver::json_clone(context, arguments));
    Vector<JsonValue> serialized_arguments;
    serialized_arguments.ensure_capacity(arguments_array.as_array().size());
    arguments_array.as_array().for_each([&](auto const& argument) {
        serialized_arguments.unchecked_append(argument);
    });

    send_console_output(document,
        {
            .timestamp = UnixDateTime::now(),
            .output = WebView::ConsoleLog {
                .level = static_cast<WebView::ConsoleLogLevel>(level),
                .arguments = move(serialized_arguments),
                .type = WebView::ConsoleLogType::ConsoleAPI,
                .location = move(source),
                .stacktrace = {},
            },
        },
        destination);
}

void web_html_devtools_console_send_trace(DOM::Document& document, ReadonlyBytes label, DevToolsConsoleStackFrame const* frames, size_t frame_count)
{
    send_console_output(document, {
                                      .timestamp = UnixDateTime::now(),
                                      .output = WebView::ConsoleTrace {
                                          .label = String::from_utf8_without_validation(label),
                                          .stack = stack_frames_from_rust(frames, frame_count),
                                      },
                                  });
}

void web_html_devtools_console_send_error(DOM::Document& document, ReadonlyBytes name, ReadonlyBytes message, DevToolsConsoleStackFrame const* frames, size_t frame_count, bool in_promise)
{
    send_console_output(document, {
                                      .timestamp = UnixDateTime::now(),
                                      .output = WebView::ConsoleError {
                                          .name = String::from_utf8_without_validation(name),
                                          .message = String::from_utf8_without_validation(message),
                                          .trace = stack_frames_from_rust(frames, frame_count),
                                          .inside_promise = in_promise,
                                      },
                                  });
}

void web_html_devtools_console_send_group_end(DOM::Document& document)
{
    send_console_output(document, { .timestamp = UnixDateTime::now(), .output = WebView::ConsoleGroupEnd {} });
}

// NB: The text that a console shows for an element, such as <div id="main">.
void web_html_devtools_console_element_summary(DOM::Element& element, void* context, void (*on_text)(void*, ReadonlyBytes))
{
    StringBuilder builder;
    builder.append('<');
    auto name = element.local_name().view();
    builder.append(name.substring_view(0, min(name.length_in_code_units(), 256uz)).to_utf8_but_should_be_ported_to_utf16());
    if (element.id().has_value()) {
        auto id = element.id()->view();
        builder.append(" id=\""sv);
        builder.append(id.substring_view(0, min(id.length_in_code_units(), 256uz)).to_utf8_but_should_be_ported_to_utf16());
        builder.append('"');
    }
    builder.append('>');
    on_text(context, builder.string_view().bytes());
}

// NB: The DOM node that is selected in the inspector, $0.
DOM::Node* web_html_devtools_console_inspected_node(DOM::Document& document)
{
    return const_cast<DOM::Node*>(document.inspected_node().ptr());
}

}
