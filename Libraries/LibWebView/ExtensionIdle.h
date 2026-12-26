/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/String.h>
#include <LibIPC/Reply.h>
#include <LibWebView/Forward.h>

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/idle
namespace WebView::ExtensionIdle {

using Query = Function<void(Function<void(IPC::ReplyOr<u64>)>)>;
WEBVIEW_API void set_ui(Query);
void query_state(Extension&, ExtensionAPIReply, StringView arguments_json);
void extension_did_unload(Extension const&);
String set_idle_time_for_testing(StringView argument);

}
