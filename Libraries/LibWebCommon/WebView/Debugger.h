/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/JsonValue.h>
#include <AK/Span.h>
#include <AK/Types.h>
#include <AK/Utf16String.h>
#include <AK/Vector.h>
#include <LibWebCommon/HTML/Scripting/ScriptRegistryTypes.h>

namespace WebView {

enum class DebuggerPauseReason : u8 {
    Breakpoint,
    BreakpointConditionThrown,
    DebuggerStatement,
    Entry,
    Exception,
    ResumeLimit,
};

enum class DebuggerResumeMode : u8 {
    Continue,
    StepInto,
    StepOut,
    StepOver,
};

enum class DebuggerBlackboxingOperation : u8 {
    Blackbox,
    Unblackbox,
};

enum class DebuggerValueType : u8 {
    Undefined,
    Null,
    Boolean,
    Number,
    String,
    BigInt,
    Object,
    Uninitialized,
};

struct DebuggerValue {
    DebuggerValueType type { DebuggerValueType::Undefined };
    bool boolean_value { false };
    double number_value { 0 };
    Utf16String text;
    u64 object_id { 0 };
    String object_class;

    // The fields an object's grip has beyond its type, actor, and class: its preview, e.g. An object inside them is
    // named by an objectId field, rather than an actor.
    JsonValue grip_fields;
};

// Whether the debugger's paused state holds an object, so it's gone once the debugger resumes, or the console does, so
// it stays until the page navigates.
enum class DebuggerObjectScope : u8 {
    Pause,
    Console,
};

struct DebuggerBinding {
    Utf16String name;
    DebuggerValue value;
    bool writable { false };
};

struct DebuggerProperty {
    Utf16String name;
    Optional<DebuggerValue> value;
    Optional<DebuggerValue> getter;
    Optional<DebuggerValue> setter;
    bool writable { false };
    bool enumerable { false };
    bool configurable { false };
};

struct DebuggerObjectProperties {
    Optional<DebuggerValue> prototype;
    Vector<DebuggerProperty> properties;
};

struct DebuggerEvaluationResult {
    DebuggerValue value;
    bool is_throw { false };
    // The text of what was thrown, such as "TypeError: x is not a function".
    Optional<Utf16String> exception_message {};
};

enum class DebuggerEnvironmentType : u8 {
    Block,
    Function,
    Object,
};

struct DebuggerEnvironment {
    u64 id { 0 };
    DebuggerEnvironmentType type { DebuggerEnvironmentType::Block };
    Optional<u64> parent_id;
    Optional<Utf16String> function_name;
    Optional<DebuggerValue> object;
    Vector<DebuggerBinding> bindings;
};

struct DebuggerConfiguration {
    bool ignore_caught_exceptions { true };
    bool pause_on_exceptions { false };
    bool should_pause_on_debugger_statement { true };
    bool skip_breakpoints { false };
};

struct DebuggerBreakpointLocation {
    Optional<Web::HTML::ScriptRegistryIdentifier> source_id;
    Utf16String filename;
    u32 line { 0 };
    Optional<u32> column;

    bool operator==(DebuggerBreakpointLocation const&) const = default;

    bool represents_same_breakpoint_as(DebuggerBreakpointLocation const& other) const
    {
        if (line != other.line || column != other.column)
            return false;
        if (source_id.has_value() && other.source_id.has_value())
            return source_id == other.source_id;
        return filename == other.filename;
    }
};

struct DebuggerBreakpointOptions {
    Optional<Utf16String> condition;
    Optional<Utf16String> log_value;
    bool show_stacktrace { false };
};

struct DebuggerSourcePosition {
    u32 line { 0 };
    u32 column { 0 };

    bool operator==(DebuggerSourcePosition const&) const = default;
};

struct DebuggerBlackboxRange {
    DebuggerSourcePosition start;
    DebuggerSourcePosition end;

    bool operator==(DebuggerBlackboxRange const&) const = default;
};

struct DebuggerBlackboxState {
    void update(ReadonlySpan<DebuggerBlackboxRange> ranges, DebuggerBlackboxingOperation operation)
    {
        if (operation == DebuggerBlackboxingOperation::Blackbox) {
            if (ranges.is_empty()) {
                fully_blackboxed = true;
                blackboxed_ranges.clear();
                unblackboxed_ranges.clear();
                return;
            }

            if (fully_blackboxed) {
                unblackboxed_ranges.remove_all_matching([&](auto const& range) {
                    return ranges.contains_slow(range);
                });
                return;
            }

            for (auto const& range : ranges) {
                if (!blackboxed_ranges.contains_slow(range))
                    blackboxed_ranges.append(range);
            }
            return;
        }

        if (ranges.is_empty()) {
            fully_blackboxed = false;
            blackboxed_ranges.clear();
            unblackboxed_ranges.clear();
            return;
        }

        if (fully_blackboxed) {
            for (auto const& range : ranges) {
                if (!unblackboxed_ranges.contains_slow(range))
                    unblackboxed_ranges.append(range);
            }
            return;
        }

        blackboxed_ranges.remove_all_matching([&](auto const& range) {
            return ranges.contains_slow(range);
        });
    }
    bool is_empty() const { return !fully_blackboxed && blackboxed_ranges.is_empty(); }

    Vector<DebuggerBlackboxRange> blackboxed_ranges;
    Vector<DebuggerBlackboxRange> unblackboxed_ranges;
    bool fully_blackboxed { false };
};

struct DebuggerLocation {
    Web::HTML::ScriptRegistryDescription source;
    u32 line { 0 };
    u32 column { 0 };
};

struct DebuggerFrame {
    u64 id { 0 };
    Utf16String display_name;
    DebuggerLocation location;
    DebuggerValue this_value;
    Vector<DebuggerValue> arguments;
};

struct DebuggerPause {
    DebuggerPauseReason reason { DebuggerPauseReason::Breakpoint };
    Optional<Utf16String> reason_message;
    Optional<DebuggerValue> exception;
    Vector<DebuggerFrame> frames;
};

}

#include <LibWebCommon/WebView/DebuggerCodecs.h>
