/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Error.h>
#include <AK/Function.h>
#include <AK/JsonValue.h>
#include <AK/Optional.h>
#include <AK/Utf16String.h>
#include <AK/Variant.h>
#include <AK/Vector.h>
#include <LibGC/Ptr.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWebCommon/WebView/Debugger.h>

namespace Web::HTML {

// The debugger of the scripts of the window agent, which DevTools drives: its breakpoints, the frames of the stack
// where it pauses, their scopes, and evaluation in them.
// NB: The Rust bindings drive the debugger of the VM, in Bindings/Rust/src/html/script_debugger.rs.

enum class ScriptDebuggerPauseReason : u8 {
    Entry,
    Breakpoint,
    DebuggerStatement,
    Exception,
    Step,
};

enum class ScriptDebuggerPauseOnExceptions : u8 {
    None,
    All,
    Uncaught,
};

// A frame of the stack where the debugger paused, which the functions below name by its index, from the paused frame
// down.
struct ScriptDebuggerFrame {
    struct Position {
        u32 line { 0 };
        // NB: Counted from 1.
        u32 column { 0 };
    };

    Utf16String function_name;
    // NB: The start of the source range of the frame, if it has one.
    Optional<Position> position;
    bool has_source_code { false };
};

struct ScriptDebuggerPause {
    ScriptDebuggerPauseReason reason { ScriptDebuggerPauseReason::Breakpoint };
    Vector<u32> breakpoint_ids;
    bool has_exception { false };
    bool exception_will_be_caught { false };
    // NB: The Window whose realm runs the paused script, if the realm is that of a Window.
    GC::Ptr<Window> window;
    Vector<ScriptDebuggerFrame> frames;
};

// NB: The debugger hands each pause to the handler, which must continue execution before it returns. A pause without a
//     handler continues at once.
WEB_API void set_script_debugger_pause_handler(Function<void(ScriptDebuggerPause const&)>);

// NB: Attaches the debugger, if it is not attached.
WEB_API void enable_script_debugging();
WEB_API void disable_script_debugging();
WEB_API bool script_debugging_enabled();
WEB_API bool script_debugger_is_paused();

WEB_API void request_script_debugger_pause();
WEB_API void set_script_debugger_pause_on_exceptions(ScriptDebuggerPauseOnExceptions);

WEB_API ErrorOr<u32> add_script_debugger_breakpoint(Utf16View filename, u32 line, Optional<u32> column);
WEB_API ErrorOr<u32> add_script_debugger_breakpoint(ScriptRegistry const&, u64 script_id, u32 line, Optional<u32> column);
WEB_API void remove_script_debugger_breakpoint(u32);

WEB_API void continue_script_debugger(WebView::DebuggerResumeMode);
// NB: Continues after a pause that is filtered out, without cancelling a step in progress.
WEB_API void continue_script_debugger_preserving_step_state();

// NB: The rest is only for the duration of a pause, for its frames by index. Values are serialized through the objects
//     of the pause, which DevTools may expand until the debugger resumes.

// NB: Whether the condition of a breakpoint holds in the frame, or the text of what evaluating it threw.
WEB_API Variant<bool, Utf16String> evaluate_script_debugger_condition(size_t frame, Utf16View condition);

// NB: The arguments of the message of a logpoint, whose log value is a list of expressions in the frame, or the text
//     of the error that evaluating them gave.
WEB_API Variant<Vector<JsonValue>, String> evaluate_script_debugger_logpoint(size_t frame, Utf16View log_value);

WEB_API WebView::DebuggerValue script_debugger_frame_this_value(size_t frame);
WEB_API Vector<WebView::DebuggerValue> script_debugger_frame_arguments(size_t frame);
WEB_API WebView::DebuggerValue script_debugger_exception();
WEB_API Vector<WebView::DebuggerEnvironment> script_debugger_frame_environments(size_t frame, u64& next_environment_id);
WEB_API WebView::DebuggerEvaluationResult evaluate_in_script_debugger_frame(size_t frame, Utf16View source_text);
WEB_API ErrorOr<WebView::DebuggerObjectProperties> script_debugger_object_properties(u64 object_id);

}
