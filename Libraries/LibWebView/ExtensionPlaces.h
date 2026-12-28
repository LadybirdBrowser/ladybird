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
#include <LibIPC/Reply.h>
#include <LibURL/URL.h>
#include <LibWebCommon/HTML/CrossProcessId.h>
#include <LibWebView/Export.h>
#include <LibWebView/Forward.h>
#include <LibWebView/HistoryVisitTransition.h>

namespace WebView {

// A page of the history, as the UI tells the Hub of it for extensions.
struct ExtensionHistoryPage {
    String url;
    Optional<String> title;
    i64 visit_count { 0 };
    i64 typed_count { 0 };
    UnixDateTime last_visit_time;
    Optional<String> favicon {};
};

struct ExtensionHistoryVisit {
    URL::URL url;
    Optional<String> title;
    UnixDateTime time;
    HistoryVisitTransition transition;
};

// Both history.search() and topSites.get() run on the UI's history worker. Only history.search()
// takes a text query and a time range. Only topSites.get() can request icons.
struct ExtensionHistorySearch {
    enum class Order : u8 {
        LastVisit,
        MostVisits,
        MostVisitsPerDomain,
    };

    String text {};
    UnixDateTime visited_since {};
    UnixDateTime visited_until {};
    u32 max_results { 0 };
    Order order { Order::LastVisit };
    bool with_favicons { false };

    WEBVIEW_API ErrorOr<Vector<HistoryEntry>> find_in(HistoryStore&) const;
    WEBVIEW_API Optional<Vector<ExtensionHistoryPage>> pages_from(ErrorOr<Vector<HistoryEntry>>) const;
};

}

// The Hub's side of the history and bookmarks APIs of extensions, which the UI keeps. The UI keeps the history
// of the session that is not private, and records no visit of a private session, so extensions see nothing of private
// sessions here.
// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/history
// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/bookmarks
// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/topSites
namespace WebView::ExtensionPlaces {

void handle_request(Extension const&, CanonicalNavigable const& sender, ExtensionAPIReply reply, StringView namespace_name, StringView function_name, StringView arguments_json);

// Both history.deleteAll and browsingData.removeHistory clear the same visit history. The
// latter can have more work to do after the UI has confirmed the deletion.
void clear_history(Extension const&, ExtensionAPIReply, Function<void(ExtensionAPIReply)> on_success = {});

struct UI {
    Function<void(ExtensionHistorySearch const&, Function<void(IPC::ReplyOr<Optional<Vector<ExtensionHistoryPage>>>)>)> search_history;
    Function<void(ExtensionHistoryVisit const&, Function<void(IPC::ReplyOr<bool>)>)> add_history_visit;
    Function<void(URL::URL const&, Function<void(IPC::ReplyOr<bool>)>)> remove_history_entry;
    Function<void(Function<void(IPC::ReplyOr<bool>)>)> clear_history;
    Function<void(Function<void(IPC::ReplyOr<String>)>)> read_bookmarks;
    Function<void(String const&, Function<void(IPC::ReplyOr<String>)>)> edit_bookmarks;
    Function<void(u64 max_results, Function<void(IPC::ReplyOr<String>)>)> read_closed_sessions;
    Function<void(Optional<u64> source_window_key, u64 closed_session_id, bool is_window, Function<void(IPC::ReplyOr<bool>)>)> forget_closed_session;
    Function<void(Optional<u64> closed_session_id, Function<void(Optional<String> error, u64 tab_id, Optional<u64> window_key)>)> restore_closed_session;
};

WEBVIEW_API void set_ui(UI);

// Include the stored favicon only when requested by topSites.get().
WEBVIEW_API ExtensionHistoryPage history_page(HistoryEntry const&, bool with_favicon = false);

// A change to the list of closed tabs and windows fires sessions.onChanged.
WEBVIEW_API void closed_sessions_changed();

// A restored window must fit in one complete report from the UI.
WEBVIEW_API bool can_restore_closed_window(size_t tab_count);
WEBVIEW_API String serialize_closed_sessions(ReadonlySpan<JsonObject>);

// The UI holds only the former view ID or window key. Keep the values with each extension
// so unloading it or revoking its sessions permission also releases the saved values.
WEBVIEW_API void keep_session_values(u64 source, bool is_window, ViewImplementation const* tab);
WEBVIEW_API void release_session_values(u64 source, bool is_window, Optional<u64> destination);

// Make one checked edit to the current tree. Return the item or an error as JSON.
WEBVIEW_API String edit_bookmarks(BookmarkStore&, String const& edit_json);

// The item and position to report to extensions, without favicons or children.
WEBVIEW_API String bookmark_change_json(BookmarkChange const&);

// An edit to one bookmark or folder, with its position in the UI for additions, removals and moves.
WEBVIEW_API void bookmark_changed(String const& change_json);

// The UI recorded a visit of the page, which fires history.onVisited.
WEBVIEW_API void history_page_visited(ExtensionHistoryPage const&, bool title_changed);
WEBVIEW_API void history_title_changed(StringView url, StringView title);
// The most URLs of removed pages that the UI tells of at once. For more, it tells that all history was removed, which
// tells extensions to forget more than was removed, never less.
static constexpr size_t max_removed_history_urls = 100'000;
// The UI removed the pages with the URLs from the history, or all of it, which fires history.onVisitRemoved.
WEBVIEW_API void history_pages_removed(bool all_history, Vector<String> const& urls);

void extension_did_unload(Extension const&);

// Plays the part of the UI for tests. See changeHistoryForTesting in Internals.idl.
String play_ui_for_testing(StringView action, StringView json);

}
