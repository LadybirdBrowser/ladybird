/*
 * Copyright (c) 2025, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/JsonValue.h>
#include <AK/String.h>
#include <AK/Time.h>
#include <AK/Variant.h>
#include <AK/Vector.h>
#include <LibIPC/Forward.h>
#include <LibWebCommon/Export.h>
#include <LibWebCommon/Forward.h>

namespace WebView {

// https://console.spec.whatwg.org/#logger
// These are not really levels, but that's the term used in the spec.
// NB: The order is that of the ConsoleLogLevel of LibJS, whose levels the consoles of LibWeb send as numbers.
enum class ConsoleLogLevel : u8 {
    Assert,
    Count,
    CountReset,
    Debug,
    Dir,
    DirXML,
    Error,
    Group,
    GroupCollapsed,
    Info,
    Log,
    TimeEnd,
    TimeLog,
    Table,
    Trace,
    Warn,
};

enum class ConsoleLogType : u8 {
    ConsoleAPI,
    LogPoint,
    LogPointError,
};

struct WEBCOMMON_API StackFrame {
    Optional<String> function;
    Optional<String> file;
    Optional<size_t> line;
    Optional<size_t> column;
};

struct WEBCOMMON_API ConsoleLog {
    ConsoleLogLevel level;
    Vector<JsonValue> arguments;
    ConsoleLogType type { ConsoleLogType::ConsoleAPI };
    Optional<StackFrame> location;
    Optional<Vector<StackFrame>> stacktrace;
};

struct WEBCOMMON_API ConsoleError {
    String name;
    String message;
    Vector<StackFrame> trace;
    bool inside_promise { false };
};

struct WEBCOMMON_API ConsoleTrace {
    String label;
    Vector<StackFrame> stack;
};

// The end of the group that the latest console.group() or console.groupCollapsed() started.
struct WEBCOMMON_API ConsoleGroupEnd {
};

struct WEBCOMMON_API ConsoleOutput {
    UnixDateTime timestamp;
    Variant<ConsoleLog, ConsoleError, ConsoleTrace, ConsoleGroupEnd> output;
};

}

namespace IPC {

template<>
WEBCOMMON_API ErrorOr<void> encode(Encoder&, WebView::ConsoleLog const&);

template<>
WEBCOMMON_API ErrorOr<WebView::ConsoleLog> decode(Decoder&);

template<>
WEBCOMMON_API ErrorOr<void> encode(Encoder&, WebView::StackFrame const&);

template<>
WEBCOMMON_API ErrorOr<WebView::StackFrame> decode(Decoder&);

template<>
WEBCOMMON_API ErrorOr<void> encode(Encoder&, WebView::ConsoleError const&);

template<>
WEBCOMMON_API ErrorOr<WebView::ConsoleError> decode(Decoder&);

template<>
WEBCOMMON_API ErrorOr<void> encode(Encoder&, WebView::ConsoleTrace const&);

template<>
WEBCOMMON_API ErrorOr<WebView::ConsoleTrace> decode(Decoder&);

template<>
WEBCOMMON_API ErrorOr<void> encode(Encoder&, WebView::ConsoleGroupEnd const&);

template<>
WEBCOMMON_API ErrorOr<WebView::ConsoleGroupEnd> decode(Decoder&);

template<>
WEBCOMMON_API ErrorOr<void> encode(Encoder&, WebView::ConsoleOutput const&);

template<>
WEBCOMMON_API ErrorOr<WebView::ConsoleOutput> decode(Decoder&);

}
