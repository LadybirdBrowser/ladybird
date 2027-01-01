/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/JsonArray.h>
#include <AK/NeverDestroyed.h>
#include <LibWeb/HTML/Scripting/ScriptDebugger.h>
#include <LibWeb/HTML/Scripting/ScriptRegistry.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/WebDriver/JSON.h>

namespace Web::HTML {

// NB: Why the Rust bindings could not list the properties of an object.
enum class PropertiesError : u8 {
    None,
    Prototype,
    Properties,
    Property,
    UnknownObject,
};

// NB: A frame of a pause, as the Rust bindings hand it over.
struct ScriptDebuggerFrameABI {
    FlatPtr function_name;
    u32 line;
    u32 column;
    bool has_position;
    bool has_source_code;
};

// NB: A pause, as the Rust bindings hand it over for the duration of the call.
struct ScriptDebuggerPauseABI {
    ScriptDebuggerPauseReason reason;
    u32 const* breakpoint_ids;
    size_t breakpoint_id_count;
    bool has_exception;
    bool exception_will_be_caught;
    // NB: The Window of the pause, or null.
    void* window;
    ScriptDebuggerFrameABI const* frames;
    size_t frame_count;
};

// NB: The debugger of the Rust bindings, in Bindings/Rust/src/html/script_debugger.rs.
extern "C" {
void web_html_script_debugger_enable();
void web_html_script_debugger_disable();
bool web_html_script_debugger_is_enabled();
bool web_html_script_debugger_is_paused();
void web_html_script_debugger_request_pause();
void web_html_script_debugger_set_pause_on_exceptions(ScriptDebuggerPauseOnExceptions);
bool web_html_script_debugger_add_breakpoint(FlatPtr filename, u32 line, bool has_column, u32 column, u32* breakpoint_id, char const** error, size_t* error_length);
bool web_html_script_debugger_add_breakpoint_in_script(RustScriptSources const*, u64 script_id, u32 line, bool has_column, u32 column, u32* breakpoint_id, char const** error, size_t* error_length);
void web_html_script_debugger_remove_breakpoint(u32);
void web_html_script_debugger_continue(WebView::DebuggerResumeMode);
void web_html_script_debugger_continue_preserving_step_state();
u8 web_html_script_debugger_evaluate_condition(size_t frame, FlatPtr condition, FlatPtr* error);
bool web_html_script_debugger_evaluate_logpoint(size_t frame, FlatPtr log_value, WebDriver::JSONBuilder&);
void web_html_script_debugger_frame_this_value(size_t frame, WebView::DebuggerValue&);
void web_html_script_debugger_frame_arguments(size_t frame, Vector<WebView::DebuggerValue>&);
void web_html_script_debugger_exception(WebView::DebuggerValue&);
void web_html_script_debugger_frame_environments(size_t frame, Vector<WebView::DebuggerEnvironment>&, u64* next_environment_id);
bool web_html_script_debugger_evaluate_in_frame(size_t frame, FlatPtr source_text, WebView::DebuggerValue&, FlatPtr* exception_message);
PropertiesError web_html_script_debugger_object_properties(u64 object_id, WebView::DebuggerObjectProperties&);
}

static Function<void(ScriptDebuggerPause const&)>& pause_handler()
{
    static NeverDestroyed<Function<void(ScriptDebuggerPause const&)>> handler;
    return *handler;
}

void set_script_debugger_pause_handler(Function<void(ScriptDebuggerPause const&)> handler)
{
    // NB: The handler must not be replaced while it runs.
    VERIFY(!script_debugger_is_paused());
    pause_handler() = move(handler);
}

void enable_script_debugging()
{
    web_html_script_debugger_enable();
}

void disable_script_debugging()
{
    web_html_script_debugger_disable();
}

bool script_debugging_enabled()
{
    return web_html_script_debugger_is_enabled();
}

bool script_debugger_is_paused()
{
    return web_html_script_debugger_is_paused();
}

void request_script_debugger_pause()
{
    web_html_script_debugger_request_pause();
}

void set_script_debugger_pause_on_exceptions(ScriptDebuggerPauseOnExceptions mode)
{
    web_html_script_debugger_set_pause_on_exceptions(mode);
}

ErrorOr<u32> add_script_debugger_breakpoint(Utf16View filename, u32 line, Optional<u32> column)
{
    auto filename_string = Utf16String::from_utf16(filename);
    u32 breakpoint_id = 0;
    char const* error = nullptr;
    size_t error_length = 0;
    // NB: The message of an error is a static string of the Rust bindings.
    if (!web_html_script_debugger_add_breakpoint(filename_string.raw_identity(), line, column.has_value(), column.value_or(0), &breakpoint_id, &error, &error_length))
        return Error::from_string_view({ error, error_length });
    return breakpoint_id;
}

ErrorOr<u32> add_script_debugger_breakpoint(ScriptRegistry const& registry, u64 script_id, u32 line, Optional<u32> column)
{
    u32 breakpoint_id = 0;
    char const* error = nullptr;
    size_t error_length = 0;
    if (!web_html_script_debugger_add_breakpoint_in_script(registry.sources(), script_id, line, column.has_value(), column.value_or(0), &breakpoint_id, &error, &error_length))
        return Error::from_string_view({ error, error_length });
    return breakpoint_id;
}

void remove_script_debugger_breakpoint(u32 breakpoint_id)
{
    web_html_script_debugger_remove_breakpoint(breakpoint_id);
}

void continue_script_debugger(WebView::DebuggerResumeMode mode)
{
    web_html_script_debugger_continue(mode);
}

void continue_script_debugger_preserving_step_state()
{
    web_html_script_debugger_continue_preserving_step_state();
}

Variant<bool, Utf16String> evaluate_script_debugger_condition(size_t frame, Utf16View condition)
{
    auto condition_string = Utf16String::from_utf16(condition);
    FlatPtr error = 0;
    switch (web_html_script_debugger_evaluate_condition(frame, condition_string.raw_identity(), &error)) {
    case 0:
        return false;
    case 1:
        return true;
    default:
        return Utf16String::adopt_raw(error);
    }
}

Variant<Vector<JsonValue>, String> evaluate_script_debugger_logpoint(size_t frame, Utf16View log_value)
{
    auto log_value_string = Utf16String::from_utf16(log_value);
    bool succeeded = false;
    auto result = WebDriver::build_json_value([&](WebDriver::JSONBuilder& builder) {
        succeeded = web_html_script_debugger_evaluate_logpoint(frame, log_value_string.raw_identity(), builder);
    });
    if (!succeeded)
        return result.as_string();

    Vector<JsonValue> arguments;
    arguments.ensure_capacity(result.as_array().size());
    result.as_array().for_each([&](auto const& argument) {
        arguments.unchecked_append(argument);
    });
    return arguments;
}

WebView::DebuggerValue script_debugger_frame_this_value(size_t frame)
{
    WebView::DebuggerValue result;
    web_html_script_debugger_frame_this_value(frame, result);
    return result;
}

Vector<WebView::DebuggerValue> script_debugger_frame_arguments(size_t frame)
{
    Vector<WebView::DebuggerValue> arguments;
    web_html_script_debugger_frame_arguments(frame, arguments);
    return arguments;
}

WebView::DebuggerValue script_debugger_exception()
{
    WebView::DebuggerValue result;
    web_html_script_debugger_exception(result);
    return result;
}

Vector<WebView::DebuggerEnvironment> script_debugger_frame_environments(size_t frame, u64& next_environment_id)
{
    Vector<WebView::DebuggerEnvironment> environments;
    web_html_script_debugger_frame_environments(frame, environments, &next_environment_id);
    for (size_t index = 0; index + 1 < environments.size(); ++index)
        environments[index].parent_id = environments[index + 1].id;
    return environments;
}

WebView::DebuggerEvaluationResult evaluate_in_script_debugger_frame(size_t frame, Utf16View source_text)
{
    auto source_text_string = Utf16String::from_utf16(source_text);
    WebView::DebuggerEvaluationResult result;
    FlatPtr exception_message = 0;
    result.is_throw = !web_html_script_debugger_evaluate_in_frame(frame, source_text_string.raw_identity(), result.value, &exception_message);
    if (result.is_throw)
        result.exception_message = Utf16String::adopt_raw(exception_message);
    return result;
}

ErrorOr<WebView::DebuggerObjectProperties> script_debugger_object_properties(u64 object_id)
{
    WebView::DebuggerObjectProperties result;
    switch (web_html_script_debugger_object_properties(object_id, result)) {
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

// NB: Called by the Rust bindings, in Bindings/Rust/src/html/script_debugger.rs.
extern "C" {
void web_html_script_debugger_did_pause(ScriptDebuggerPauseABI const&);
WebView::DebuggerEnvironment* web_html_script_debugger_append_environment(Vector<WebView::DebuggerEnvironment>&, u64 id, WebView::DebuggerEnvironmentType, bool has_function_name, FlatPtr function_name);
WebView::DebuggerValue* web_html_script_debugger_append_binding(WebView::DebuggerEnvironment&, FlatPtr name, bool writable);
WebView::DebuggerValue* web_html_script_debugger_set_environment_object(WebView::DebuggerEnvironment&);
WebView::DebuggerValue* web_html_script_debugger_append_value(Vector<WebView::DebuggerValue>&);
}

void web_html_script_debugger_did_pause(ScriptDebuggerPauseABI const& pause_abi)
{
    ScriptDebuggerPause pause;
    pause.reason = pause_abi.reason;
    pause.breakpoint_ids.append(pause_abi.breakpoint_ids, pause_abi.breakpoint_id_count);
    pause.has_exception = pause_abi.has_exception;
    pause.exception_will_be_caught = pause_abi.exception_will_be_caught;
    pause.window = static_cast<Window*>(pause_abi.window);
    pause.frames.ensure_capacity(pause_abi.frame_count);
    for (auto const& frame : ReadonlySpan<ScriptDebuggerFrameABI> { pause_abi.frames, pause_abi.frame_count }) {
        ScriptDebuggerFrame debugger_frame;
        debugger_frame.function_name = Utf16String::from_raw(frame.function_name);
        if (frame.has_position)
            debugger_frame.position = ScriptDebuggerFrame::Position { .line = frame.line, .column = frame.column };
        debugger_frame.has_source_code = frame.has_source_code;
        pause.frames.unchecked_append(move(debugger_frame));
    }

    if (!pause_handler()) {
        continue_script_debugger(WebView::DebuggerResumeMode::Continue);
        return;
    }
    pause_handler()(pause);
}

WebView::DebuggerEnvironment* web_html_script_debugger_append_environment(Vector<WebView::DebuggerEnvironment>& environments, u64 id, WebView::DebuggerEnvironmentType type, bool has_function_name, FlatPtr function_name)
{
    WebView::DebuggerEnvironment environment;
    environment.id = id;
    environment.type = type;
    if (has_function_name)
        environment.function_name = Utf16String::from_raw(function_name);
    environments.append(move(environment));
    return &environments.last();
}

WebView::DebuggerValue* web_html_script_debugger_append_binding(WebView::DebuggerEnvironment& environment, FlatPtr name, bool writable)
{
    environment.bindings.append({
        .name = Utf16String::from_raw(name),
        .value = {},
        .writable = writable,
    });
    return &environment.bindings.last().value;
}

WebView::DebuggerValue* web_html_script_debugger_set_environment_object(WebView::DebuggerEnvironment& environment)
{
    environment.object.emplace();
    return &environment.object.value();
}

WebView::DebuggerValue* web_html_script_debugger_append_value(Vector<WebView::DebuggerValue>& values)
{
    values.append({});
    return &values.last();
}

}
