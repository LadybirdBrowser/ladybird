/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/Optional.h>
#include <AK/String.h>
#include <AK/StringView.h>
#include <AK/Vector.h>
#include <LibGfx/Rect.h>
#include <LibURL/Forward.h>
#include <LibWebCommon/HTML/CrossProcessId.h>
#include <LibWebView/Export.h>
#include <LibWebView/Forward.h>

namespace WebView {

// The state of a browser window.
enum class WindowState : u8 {
    Normal,
    Minimized,
    Maximized,
    Fullscreen,
};

// What the UI tells the Hub of one of its windows, all of it, at each change, from which the Hub derives what extensions
// see of windows. A window that closes reports so before its tabs close, and then reports nothing more.
struct WindowReport {
    // The most tabs that a report holds. The UI reports those that come first, and the Hub keeps no more.
    static constexpr size_t max_view_count = 10'000;

    // The UI's own name for the window.
    u64 window_key { 0 };
    bool is_popup { false };
    WindowState state { WindowState::Normal };
    bool is_focused { false };
    bool is_closing { false };
    Gfx::IntRect bounds;
    // The views of the tabs in the order of the tab strip, where a tab that shows no page has none.
    Vector<Optional<u64>> view_ids;
    // The position in view_ids of the tab that the window shows.
    Optional<u32> current_index;
    // The view of the tab that the user moved, if a move made this report, as the order alone cannot always tell which
    // tab moved.
    Optional<u64> moved_view_id;
};

}

// The Hub's side of the tabs API of extensions.
// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs
//
// The tabs that extensions see are the views of the browser, other than a view that is part of another view's tab, the
// background page of an extension, and the views of private sessions, of which extensions see nothing. A tab's ID is
// its view's ID. The Hub describes its tabs to each request, does what the request asks for itself, and sends the
// events of tabs to the documents of extensions that listen to them.
namespace WebView::ExtensionTabs {

// Whether extensions see the view as a tab.
bool is_tab(ViewImplementation const&);

// The IDs of the tabs, in their order.
Vector<u64> tab_ids();

// The window of the view that extensions see: the window of a tab or of the tab of an extension's popup, or for a
// background page, the window that had the focus last, which it acts from.
Optional<u64> window_id_of(ViewImplementation const&);

// The UI reported one of its windows.
WEBVIEW_API void window_did_report(WindowReport const&);

// Reports a window as the UI would, from the JSON of Internals.reportWindowForTesting(), for the tests of the page in
// the view, and answers with the window and the tabs of the report as JSON, or with why it was not sent.
void report_window_for_testing(ViewImplementation&, StringView report_json, Function<void(String)> answer);

// The JSON of the tab, as the extension sees it, if extensions heard of the tab.
Optional<String> tab_json(Extension const&, ViewImplementation const& tab);

// Opens the options page of the extension in a new tab, from the view that asked for it, or shows the tab that has it
// already. Calls `on_open` once the UI was asked to show the tab.
// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/runtime/openOptionsPage
// FIXME: Show an options page that does not ask to open in a tab as part of about:extensions, rather than in a tab.
ErrorOr<void, String> open_options_page(Extension const&, Optional<ViewImplementation&> opener, Function<void()> on_open = {});

// The JSON of the tab that the page is part of, as the extension sees it, if the page is part of a tab.
Optional<String> tab_json_of_page(Extension const&, WebContentPage const&);

// The tab of the page with the ID, in the process of the RequestServer client, or the tab that the client loads
// navigations for.
Optional<u64> tab_of_request(int client_id, Optional<u64> page_id);

// An extension loaded, whose documents may listen to the events of tabs.
void extension_did_load();

// Runs the function of the tabs API that the document of the extension in the navigable called, with its arguments as
// a JSON array, and answers the page.
void handle_request(WebContentPage&, Extension const&, CanonicalNavigable const& sender, URL::URL const& sender_url, Web::HTML::CrossProcessId document_id, u64 request_id, StringView function_name, StringView arguments_json);

// What views tell of themselves, for the events of tabs.
void view_did_open(ViewImplementation&);
void view_did_change(ViewImplementation const&);
// Makes the changes of the callback to the view, and tells extensions of them only once all of them are made.
void change_view(ViewImplementation const&, Function<void()> const&);
// NB: The browser's own use of it. What extensions see of the tab that a window shows comes from the window's reports.
void view_did_become_active(ViewImplementation const&);
void view_will_close(ViewImplementation const&);

}
