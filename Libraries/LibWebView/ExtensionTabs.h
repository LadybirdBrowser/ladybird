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
#include <LibURL/URL.h>
#include <LibWebCommon/HTML/CrossProcessId.h>
#include <LibWebView/Export.h>
#include <LibWebView/Forward.h>

namespace WebView::FFI {

struct WindowModel;

}

namespace WebView {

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

    u64 window_key { 0 };
    bool is_popup { false };
    WindowState state { WindowState::Normal };
    bool is_focused { false };
    bool is_closing { false };
    Gfx::IntRect bounds;
    String title_preface {};
    // The views of the tabs in the order of the tab strip, where a tab that shows no page has none.
    Vector<Optional<u64>> view_ids;
    // The position in view_ids of the tab that the window shows.
    Optional<u32> current_index;
    // The view of the tab that the user moved, if a move made this report, as the order alone cannot always tell which
    // tab moved.
    Optional<u64> moved_view_id;
    // Whether the window is a private one. The Hub takes no report whose tabs are not all as private as the window.
    bool is_private { false };
};

// A move of a tab that the Hub asks the UI for: to the index of the window with the key, which may be its own.
struct TabMove {
    u64 view_id { 0 };
    u64 window_key { 0 };
    u32 index { 0 };
};

// What the Hub asks the UI to do with its tabs and windows for extensions. The UI does it, reports each window that
// changed, then answers with an error if it could not, or with the key of the new window for OpenWindow.
struct WindowRequest {
    enum class Kind : u8 {
        MoveTabs,
        ActivateTab,
        SetTabPinned,
        // Opens a window: with tabs for the URLs, or with the tab moved to it, or with a new tab.
        OpenWindow,
        ChangeWindow,
        // Closes the window once its pages may close, as when the user closes it.
        RemoveWindow,
        // The pages agreed to close. The UI can still keep the tab open for a download.
        RemoveTab,
    };
    Kind kind { Kind::MoveTabs };
    Vector<TabMove> moves;
    // The tab that ActivateTab shows, SetTabPinned pins, OpenWindow moves or RemoveTab closes.
    Optional<u64> view_id;
    // The window that ChangeWindow and RemoveWindow change.
    u64 window_key { 0 };
    bool pinned { false };
    Vector<URL::URL> urls;
    bool allow_scripts_to_close { false };
    // The extension that asks for OpenWindow.
    String extension_name;
    // Whether OpenWindow and ChangeWindow focus the window. ChangeWindow does nothing for false.
    Optional<bool> focused;
    Optional<WindowState> state;
    bool is_popup { false };
    Optional<i32> left;
    Optional<i32> top;
    Optional<i32> width;
    Optional<i32> height;
    bool draw_attention { false };
    Optional<String> title_preface;
    // Whether OpenWindow opens a private window.
    bool is_private { false };
};

}

// The Hub's side of the tabs API of extensions.
// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs
//
// The tabs that extensions see are the views of the browser, other than a view that is part of another view's tab or the
// background page of an extension. Only the extensions that run in private sessions see the views of those. A tab's ID
// is its view's ID. The Hub describes its tabs to each request, does what the request asks for itself, and sends the
// events of tabs to the documents of extensions that listen to them.
namespace WebView::ExtensionTabs {

FFI::WindowModel& window_model();
void close_tab(ViewImplementation&);
void request_tab_close(ViewImplementation&, Function<void(bool closed)>);
WEBVIEW_API bool confirm_tab_close(ViewImplementation&);

// Whether the view is a tab, which extensions that run in private windows see in those too.
bool is_tab(ViewImplementation const&);
// Whether the extension sees the view as a tab.
bool is_tab_of(Extension const&, ViewImplementation const&);

Optional<IsPrivate> window_privacy(u64 window_id);
Vector<u64> window_ids(IsPrivate);
// The tabs of the sessions that are as private as given.
Vector<u64> tab_ids(IsPrivate);
// The tabs that the extension sees.
WEBVIEW_API Vector<u64> tab_ids_of(Extension const&);
bool when_placed(WebContentPage&, ReadonlySpan<u64> tab_ids, Function<void()>&& callback);

// The window of the view that extensions see: the window of a tab or of the tab of an extension's popup, or for a
// background page, the window that had the focus last, which it acts from.
Optional<ViewImplementation&> active_tab_of(u64 window_id);
WEBVIEW_API Optional<u64> window_id_of(ViewImplementation const&);
WEBVIEW_API Optional<u64> window_key_of(u64 window_id);
Optional<u64> window_key_for(Extension const&, u64 window_id);
// The window that has the focus, if one has.
Optional<u64> focused_window();

// The UI reported one of its windows. Returns whether the Hub took the report.
WEBVIEW_API bool window_did_report(WindowReport const&);
// A tab prepared for a window restore will either appear in a report or close without being shown.
WEBVIEW_API void wait_for_window_report(u64 tab_id);

using WindowRequestCallback = Function<void(Optional<String> error, Optional<u64> window_key)>;
using WindowRequestHandler = Function<void(WindowRequest const&, WindowRequestCallback)>;
WEBVIEW_API void set_ui_window_request_handler(WindowRequestHandler);
using TabSuccessorHandler = Function<void(u64 tab_id, Optional<u64> successor_id)>;
WEBVIEW_API void set_ui_tab_successor_handler(TabSuccessorHandler);
// The UI finished reporting its startup windows and tabs.
WEBVIEW_API void ui_did_start();

// Plays the part of the UI for the tests of the page in the view, which does the requests for the windows that it
// reported. With "window-report", it reports a window as the UI would, from the JSON of
// Internals.reportWindowForTesting(), and answers with the window and the tabs of the report as JSON. With
// "window-request", it answers with the JSON of the next request for its windows, once there is one. With
// "window-request-done", it answers the request that the JSON names, as the UI does once it did it. With
// "tab-placement-hold", the tabs that the page opens from then on wait for their place in a window, as tabs wait for the
// UI, until "tab-placement-release" places them, or only the one whose tab ID is the JSON if it is not empty.
void play_ui_for_testing(ViewImplementation&, StringView action, StringView json, Function<void(String)> answer);
bool request_discard_for_testing(ViewImplementation&, u64 generation);
void register_extension_for_testing(u64 test_view_id, String const&);
// The view runs another test, which inherits neither the windows nor the requests of the test before.
WEBVIEW_API void reset_test_ui_for_testing(ViewImplementation const&);

// The JSON of the tab, as the extension sees it, if extensions heard of the tab.
Optional<String> tab_json(Extension const&, ViewImplementation const& tab);
// A restored window and its tabs, as windows.get() would show them to this extension.
Optional<String> window_json_for_key(Extension const&, u64 window_key);
// Calls the callback with the tab with the ID once it is in a window, or with nothing if it is no tab or goes away.
void when_tab_placed(u64 tab_id, Function<void(ViewImplementation const*)>);

// Opens the options page of the extension in a new tab, from the view that asked for it, or shows the tab that has it
// already.
// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/runtime/openOptionsPage
// FIXME: Show an options page that does not ask to open in a tab as part of about:extensions, rather than in a tab.
ErrorOr<void, String> open_options_page(Extension const&, Optional<ViewImplementation&> opener);

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/commands/openShortcutSettings
ErrorOr<void, String> open_shortcut_settings(Extension const&, Optional<ViewImplementation&> opener);

// The JSON of the tab that the page is part of, as the extension sees it, if the page is part of a tab.
Optional<String> tab_json_of_page(Extension const&, WebContentPage const&);

// The tab of the page with the ID, in the process of the RequestServer client, or the tab of the document that the
// dedicated worker with the client belongs to, or the tab that the client loads navigations for.
// INTEROP: Other browsers give shared and service workers no tab either, as they can serve those of several tabs.
Optional<u64> tab_of_request(int client_id, Optional<u64> page_id);
// The tab that the page is in, if extensions see it.
Optional<u64> tab_of_page(WebContentPage const&);

// An extension loaded, whose documents may listen to the events of tabs.
void extension_did_load(Extension&);

// Runs the function of the tabs API that the document of the extension in the navigable called, with its arguments as
// a JSON array, and answers the page.
void handle_request(WebContentPage&, Extension const&, CanonicalNavigable const& sender, URL::URL const& sender_url, Web::HTML::CrossProcessId document_id, ExtensionAPIReply reply, StringView function_name, StringView arguments_json);

// What views tell of themselves, for the events of tabs.
void view_did_open(ViewImplementation&);
// A page in the opener opened the view, as with window.open().
void view_did_open_from(ViewImplementation const& opener, ViewImplementation&);
void view_did_change(ViewImplementation const&);
// Makes the changes of the callback to the view, and tells extensions of them only once all of them are made.
void change_view(ViewImplementation const&, Function<void()> const&);
// NB: The browser's own use of it. What extensions see of the tab that a window shows comes from the window's reports.
void view_did_become_active(ViewImplementation const&);
void view_will_close(ViewImplementation const&);
void keep_tab_links(u64 tab_id);
void release_tab_links(u64 tab_id, Optional<u64> replacement);

}
