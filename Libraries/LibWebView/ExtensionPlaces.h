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
#include <AK/Time.h>
#include <AK/Vector.h>
#include <LibWebCommon/HTML/CrossProcessId.h>
#include <LibWebView/Export.h>
#include <LibWebView/Forward.h>

namespace WebView {

// A page of the history, as the UI tells the Hub of it for extensions.
struct ExtensionHistoryPage {
    String url;
    Optional<String> title;
    i64 visit_count { 0 };
    UnixDateTime last_visit_time;
};

// What the Hub asks the UI to find in the history for history.search(): at most max_results pages whose URL or title
// contain each word of the text, last visited in the range, both ends included, the most recently visited first. The UI answers with history_search_done().
struct ExtensionHistorySearch {
    u64 id { 0 };
    String text;
    UnixDateTime visited_since;
    UnixDateTime visited_until;
    u32 max_results { 0 };
};

}

// The Hub's side of the history and bookmarks APIs of extensions, which read what the UI keeps. The UI keeps the history
// of the session that is not private, and records no visit of a private session, so extensions see nothing of private
// sessions here.
// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/history
// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/bookmarks
namespace WebView::ExtensionPlaces {

void handle_request(WebContentPage&, Extension const&, Web::HTML::CrossProcessId document_id, u64 request_id, StringView namespace_name, StringView function_name, StringView arguments_json);

// Sends the searches of extensions to the UI, which connected, or with no function, disconnected, which rejects the
// searches that it did not answer. With no UI, extensions find nothing, and their calls reject.
WEBVIEW_API void set_ui_history_search_handler(Function<void(ExtensionHistorySearch const&)>);
// The UI found the pages for the search with the ID.
WEBVIEW_API void history_search_done(u64 search_id, Vector<ExtensionHistoryPage> const&);

// Sends the requests of extensions for the bookmarks to the UI, as for set_ui_history_search_handler(). The UI answers
// with bookmarks_read().
WEBVIEW_API void set_ui_bookmarks_handler(Function<void(u64 request_id)>);
// The UI gave its bookmarks for the request with the ID, as the JSON of its items, see Rust/src/web_extensions/bookmarks.rs.
WEBVIEW_API void bookmarks_read(u64 request_id, String const& items_json);

// Sends the calls of extensions of the sessions API to the UI, as for set_ui_history_search_handler(): to read the tabs
// that were closed outside private windows, which the UI answers with closed_tabs_read(), or to reopen the one with the
// ID, or else the most recently closed tab, which the UI answers with closed_tab_restored().
WEBVIEW_API void set_ui_sessions_handler(Function<void(u64 request_id, bool restore, Optional<u64> closed_tab_id)>);
// The most closed tabs that the UI tells of, most recently closed first, as a JSON array of {id, url, closedAt}.
WEBVIEW_API void closed_tabs_read(u64 request_id, String const& closed_tabs_json);
// The UI reopened the closed tab in the tab with the ID, or failed to.
WEBVIEW_API void closed_tab_restored(u64 request_id, Optional<String> const& error, u64 tab_id);
// The tabs that were closed outside private windows changed, which fires sessions.onChanged.
WEBVIEW_API void closed_tabs_changed();

// The UI recorded a visit of the page, which fires history.onVisited.
WEBVIEW_API void history_page_visited(ExtensionHistoryPage const&);
// The most URLs of removed pages that the UI tells of at once. For more, it tells that all history was removed, which
// tells extensions to forget more than was removed, never less.
static constexpr size_t max_removed_history_urls = 100'000;
// The UI removed the pages with the URLs from the history, or all of it, which fires history.onVisitRemoved.
WEBVIEW_API void history_pages_removed(bool all_history, Vector<String> const& urls);

// Plays the part of the UI for tests, which have none, with a history of its own that only tests reach. With
// "history-visit", it records a visit of the page of the JSON {url, title, time}, as the UI records the visits of
// pages; with "history-remove", it removes the page with the URL of the JSON {url}; with "bookmarks-set", the
// bookmarks become the items of the JSON; with "sessions-close", it records a closed tab of the JSON {extension, url,
// time} for the extension with that ID, which it cannot reopen. It answers with an empty string, or an error.
String play_ui_for_testing(StringView action, StringView json);

}
