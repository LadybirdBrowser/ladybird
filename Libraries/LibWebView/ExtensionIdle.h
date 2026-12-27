/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/String.h>
#include <LibIPC/Reply.h>
#include <LibWebCommon/HTML/CrossProcessId.h>
#include <LibWebView/Forward.h>

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/idle
namespace WebView::ExtensionIdle {

using Query = Function<void(Function<void(IPC::ReplyOr<u64>)>)>;
WEBVIEW_API void set_ui(Query);
void handle_request(Extension&, Web::HTML::CrossProcessId, ExtensionAPIReply, StringView function_name, StringView arguments_json);
void permission_revoked(Extension const&);
void extension_did_unload(Extension const&);
String set_idle_time_for_testing(StringView argument);

}
