/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Error.h>
#include <AK/StringView.h>
#include <AK/Types.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWebCommon/WebView/Debugger.h>

namespace Web::HTML {

// The console of a document that DevTools shows: what the page logs goes to the client of the document's page, and
// console input runs with the $0, $_, $ and $$ helpers in scope. The console of the realm of the document's relevant
// settings object hands what it logs to the document's DevTools console once the document is attached.
// NB: The Rust bindings keep the console, in Bindings/Rust/src/html/devtools_console.rs.

// NB: Gives the document a DevTools console if it has none yet, unless it is a temporary document for fragment
//     parsing, and makes it the client of the console of the realm of the document's relevant settings object.
//     Returns whether the document has a DevTools console.
WEB_API bool attach_devtools_console(DOM::Document&);

// NB: Runs the console input as a classic script of the document. An exception that it does not catch is reported to the
//     page.
WEB_API Optional<WebView::DebuggerValue> run_devtools_console_input(DOM::Document&, StringView source);
// NB: The same, but an exception that the console input does not catch, or a parse error of it, is the result, and the
//     page does not hear of it.
WEB_API Optional<WebView::DebuggerEvaluationResult> evaluate_devtools_console_input(DOM::Document&, StringView source);
WEB_API void log_console_warning(DOM::Document&, String message);

WEB_API bool devtools_console_has_object(DOM::Document&, u64 object_id);
WEB_API ErrorOr<WebView::DebuggerObjectProperties> devtools_console_object_properties(DOM::Document&, u64 object_id);

// NB: Lets go of the objects of the messages that the page logged, which no DevTools client may expand any longer.
WEB_API void forget_devtools_console_logged_objects(DOM::Document&);

}
