/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/HashMap.h>
#include <AK/JsonArray.h>
#include <AK/JsonObject.h>
#include <AK/JsonValue.h>
#include <AK/NeverDestroyed.h>
#include <AK/NonnullRefPtr.h>
#include <LibURL/Parser.h>
#include <LibWebView/Application.h>
#include <LibWebView/Extension.h>
#include <LibWebView/ExtensionPlaces.h>
#include <LibWebView/ExtensionRegistry.h>
#include <LibWebView/HistoryStore.h>
#include <LibWebView/WebContentPage.h>

namespace WebView::ExtensionPlaces {

// The most calls of an extension that wait for the UI at once. Others reject until the UI answers some.
static constexpr size_t max_pending_requests_per_extension = 64;

struct PendingRequest {
    NonnullRefPtr<WebContentPage> page;
    Web::HTML::CrossProcessId document_id;
    u64 request_id { 0 };
    String extension_id;
    // For history.search(), the most pages that it finds.
    u32 max_results { 0 };
    // For a function of the bookmarks API, its name and arguments.
    String bookmarks_function;
    String arguments_json;
};

static HashMap<u64, PendingRequest>& pending_requests()
{
    static NeverDestroyed<HashMap<u64, PendingRequest>> requests;
    return *requests;
}

static Function<void(ExtensionHistorySearch const&)>& ui_history_search_handler()
{
    static NeverDestroyed<Function<void(ExtensionHistorySearch const&)>> handler;
    return *handler;
}

static Function<void(u64)>& ui_bookmarks_handler()
{
    static NeverDestroyed<Function<void(u64)>> handler;
    return *handler;
}

static bool is_test_mode()
{
    return Application::web_content_options().is_test_mode == IsTestMode::Yes;
}

// The history of the tests, which play the part of the UI. A normal browser never makes it.
static HistoryStore& history_store_for_testing()
{
    VERIFY(is_test_mode());
    static NeverDestroyed<OwnPtr<HistoryStore>> store;
    if (!*store)
        *store = HistoryStore::create();
    return **store;
}

// The bookmarks of the tests, as the JSON of their items. A normal browser never has them.
static String& bookmarks_for_testing()
{
    VERIFY(is_test_mode());
    static NeverDestroyed<String> items_json { "[]"_string };
    return *items_json;
}

static void respond(PendingRequest const& request, Optional<String> error, Optional<String> json)
{
    if (!request.page->is_open())
        return;
    request.page->async_deliver_extension_api_response(request.document_id, {}, request.request_id, move(error), move(json));
}

static JsonObject page_json(ExtensionHistoryPage const& page)
{
    JsonObject object;
    object.set("url"sv, page.url);
    if (page.title.has_value())
        object.set("title"sv, *page.title);
    object.set("visitCount"sv, page.visit_count);
    object.set("lastVisitTime"sv, page.last_visit_time.milliseconds_since_epoch());
    return object;
}

static ExtensionHistoryPage page_of(HistoryEntry const& entry)
{
    return { .url = entry.url, .title = entry.title, .visit_count = entry.visit_count, .last_visit_time = entry.last_visited_time };
}

static void search_history(ExtensionHistorySearch const& search)
{
    if (ui_history_search_handler()) {
        ui_history_search_handler()(search);
        return;
    }
    // NB: Without a UI, only tests have a history.
    if (!is_test_mode()) {
        auto request = pending_requests().take(search.id);
        if (request.has_value())
            respond(*request, "The history is not available"_string, {});
        return;
    }
    auto entries = history_store_for_testing().list_entries(search.text, 0, search.max_results, { .visited_since = search.visited_since, .visited_until = search.visited_until, .with_favicons = false, .match_each_word = true });
    Vector<ExtensionHistoryPage> pages;
    for (auto const& entry : entries)
        pages.append(page_of(entry));
    history_search_done(search.id, pages);
}

static void read_bookmarks(u64 id)
{
    if (ui_bookmarks_handler()) {
        ui_bookmarks_handler()(id);
        return;
    }
    // NB: Without a UI, only tests have bookmarks.
    if (!is_test_mode()) {
        auto request = pending_requests().take(id);
        if (request.has_value())
            respond(*request, "The bookmarks are not available"_string, {});
        return;
    }
    bookmarks_read(id, bookmarks_for_testing());
}

void handle_request(WebContentPage& page, Extension const& extension, Web::HTML::CrossProcessId document_id, u64 request_id, StringView namespace_name, StringView function_name, StringView arguments_json)
{
    auto reject = [&](String error) {
        page.async_deliver_extension_api_response(document_id, {}, request_id, move(error), {});
    };
    size_t pending_count = 0;
    for (auto const& [id, pending] : pending_requests()) {
        if (pending.extension_id == extension.id())
            ++pending_count;
    }
    if (pending_count >= max_pending_requests_per_extension) {
        reject(MUST(String::formatted("Too many calls of the {} API wait for their answer", namespace_name)));
        return;
    }
    static u64 s_next_id = 1;
    auto id = s_next_id++;
    if (namespace_name == "bookmarks"sv) {
        if (auto error = extension.bookmarks_check(function_name, arguments_json); error.has_value()) {
            reject(error.release_value());
            return;
        }
        pending_requests().set(id, { page, document_id, request_id, extension.id(), 0, MUST(String::from_utf8(function_name)), MUST(String::from_utf8(arguments_json)) });
        read_bookmarks(id);
        return;
    }
    if (namespace_name != "history"sv || function_name != "search"sv) {
        reject(MUST(String::formatted("{}.{}() is not supported", namespace_name, function_name)));
        return;
    }
    auto search = extension.history_search(arguments_json);
    if (search.is_error()) {
        reject(search.release_error());
        return;
    }
    search.value().id = id;
    pending_requests().set(id, { page, document_id, request_id, extension.id(), search.value().max_results, {}, {} });
    search_history(search.value());
}

void set_ui_history_search_handler(Function<void(ExtensionHistorySearch const&)> handler)
{
    ui_history_search_handler() = move(handler);
    if (ui_history_search_handler())
        return;
    auto requests = pending_requests();
    for (auto const& [id, request] : requests) {
        if (request.bookmarks_function.is_empty()) {
            pending_requests().remove(id);
            respond(request, "The history is not available"_string, {});
        }
    }
}

void set_ui_bookmarks_handler(Function<void(u64)> handler)
{
    ui_bookmarks_handler() = move(handler);
    if (ui_bookmarks_handler())
        return;
    auto requests = pending_requests();
    for (auto const& [id, request] : requests) {
        if (!request.bookmarks_function.is_empty()) {
            pending_requests().remove(id);
            respond(request, "The bookmarks are not available"_string, {});
        }
    }
}

void bookmarks_read(u64 request_id, String const& items_json)
{
    auto request = pending_requests().take(request_id);
    if (!request.has_value() || request->bookmarks_function.is_empty())
        return;
    auto answer = Extension::bookmarks_result(request->bookmarks_function, request->arguments_json, items_json);
    if (answer.kind == ExtensionAPIAnswer::Kind::Result)
        respond(*request, {}, move(answer.value));
    else
        respond(*request, move(answer.value), {});
}

void history_search_done(u64 search_id, Vector<ExtensionHistoryPage> const& pages)
{
    auto request = pending_requests().take(search_id);
    if (!request.has_value() || !request->bookmarks_function.is_empty())
        return;
    JsonArray array;
    for (size_t i = 0; i < pages.size() && i < request->max_results; ++i)
        array.must_append(page_json(pages[i]));
    respond(*request, {}, Extension::history_search_result(array.serialized(), request->max_results));
}

static void fire_history_event(StringView event_name, String const& arguments)
{
    auto name = MUST(String::from_utf8(event_name));
    for (auto const& extension : Application::extension_registry().extensions()) {
        if (!extension->is_loaded() || !extension->has_api_permission("history"sv))
            continue;
        // NB: Only the pages of extensions in sessions that are not private hear of the history, even of an extension
        //     that may run in private sessions, which have no history.
        WebContentPage::for_each_extension_document(*extension, IsPrivate::No, [&](WebContentPage& page, Web::HTML::CrossProcessId document_id) { page.async_deliver_extension_event(document_id, {}, 0, name, arguments); }, WebContentPage::IncludeDocumentsToCommit::Yes);
    }
}

void history_page_visited(ExtensionHistoryPage const& page)
{
    if (auto arguments = Extension::history_visited_event(page_json(page).serialized()); arguments.has_value())
        fire_history_event("history.onVisited"sv, *arguments);
}

void history_pages_removed(bool all_history, Vector<String> const& urls)
{
    JsonArray array;
    for (auto const& url : urls)
        array.must_append(url);
    fire_history_event("history.onVisitRemoved"sv, Extension::history_visit_removed_event(all_history, array.serialized()));
}

String play_ui_for_testing(StringView action, StringView json)
{
    if (action == "bookmarks-set"sv) {
        bookmarks_for_testing() = MUST(String::from_utf8(json));
        return {};
    }
    auto parsed = JsonValue::from_string(json);
    if (parsed.is_error() || !parsed.value().is_object())
        return "Invalid JSON"_string;
    auto const& object = parsed.value().as_object();
    auto url = URL::Parser::basic_parse(object.get_string("url"sv).value_or({}));
    if (!url.has_value())
        return "Invalid URL"_string;
    auto& store = history_store_for_testing();
    if (action == "history-visit"sv) {
        auto time = UnixDateTime::from_milliseconds_since_epoch(object.get_i64("time"sv).value_or(0));
        auto title = object.get_string("title"sv);
        store.record_visit(*url, title.has_value() ? Optional<String> { *title } : OptionalNone {}, time);
        if (auto entry = store.entry_for_url(*url); entry.has_value())
            history_page_visited(page_of(*entry));
        return {};
    }
    if (action == "history-remove"sv) {
        if (auto entry = store.entry_for_url(*url); entry.has_value()) {
            store.remove_entry_for_url(*url);
            history_pages_removed(false, { entry->url });
        }
        return {};
    }
    return "Unknown action"_string;
}

}
