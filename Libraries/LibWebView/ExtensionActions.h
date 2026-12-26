/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Error.h>
#include <AK/Optional.h>
#include <AK/String.h>
#include <AK/StringView.h>
#include <LibWebCommon/Forward.h>
#include <LibWebCommon/HTML/CrossProcessId.h>
#include <LibWebView/Export.h>
#include <LibWebView/ExtensionButton.h>
#include <LibWebView/Forward.h>

// The Hub's side of the action, browserAction and pageAction APIs.
// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/action
//
// The Hub keeps what the toolbar button of each extension shows, globally and for each tab, see
// LibWebView/Rust/src/web_extensions/action.rs, and tells the UI when it changes. What an extension set for a tab lasts
// until the tab navigates to another document, or closes.
namespace WebView::ExtensionActions {

ErrorOr<Optional<String>, String> handle_sidebar_request(Extension&, Optional<u64> current_window, bool user_activation, StringView namespace_name, StringView function_name, StringView arguments_json);

// Runs the function of the action API that the document of the extension called, with its arguments as a JSON array,
// and answers the page.
void handle_request(Extension&, Optional<u64> current_window, bool user_activation, ExtensionAPIReply reply, StringView namespace_name, StringView function_name, StringView arguments_json);

WEBVIEW_API String command_shortcut(Web::KeyEvent const&);

// Tells the UI and the extension of a change made by the extension or by the user in about:extensions.
void commands_changed(Extension const&, String const& change);

enum class CommandDispatch {
    Execute,
    CheckOnly,
};
WEBVIEW_API bool dispatch_command(ViewImplementation&, StringView shortcut, CommandDispatch = CommandDispatch::Execute);

// Whether the extension ran its action. An ordinary command, which only a shortcut can run, returns no value.
Optional<bool> dispatch_action_command(ViewImplementation& tab, Extension const&, StringView name, CommandDispatch = CommandDispatch::Execute);

WEBVIEW_API ErrorOr<void, String> toggle_sidebar(ViewImplementation&, StringView extension_id);

JsonArray modifier_names(u32 modifiers);

// A primary click opens the popup, if any. Otherwise a primary or middle click fires onClicked in the pages
// of the extension, unless the extension disabled the button for the tab.
WEBVIEW_API ErrorOr<void, String> click(ViewImplementation& tab, StringView extension_id, u32 button = 0, u32 modifiers = 0, Optional<ExtensionButton> = {});

// The user chose the browser's own entry for the options page in the menu of the toolbar button of the extension in the
// tab: it opens the page as runtime.openOptionsPage() does.
WEBVIEW_API ErrorOr<void, String> open_options_page(ViewImplementation& tab, StringView extension_id);

// What the test of the tab asked for: a click on the toolbar button of the extension, which answers with the empty string
// or why it did nothing, and what the button shows for the tab, as JSON.
String click_for_testing(ViewImplementation& tab, StringView argument);
String state_for_testing(ViewImplementation const& tab, StringView extension_id);

// A document of the extension answered whether it listens for the click on the toolbar button with the token. Returns
// whether the token was that of a click.
bool did_reply_to_click(WebContentPage&, Web::HTML::CrossProcessId document_id, u64 token, bool has_listeners);

// A window shows the tab now, whose buttons may show values of their own.
void tab_did_become_shown(u64 tab_id);

// The tab navigated to another document, or closes, which ends what extensions set its toolbar buttons to show.
void tab_did_change_document(u64 tab_id);
void view_will_close(ViewImplementation const&);

}
