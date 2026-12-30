/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Base64.h>
#include <AK/HashMap.h>
#include <AK/JsonArray.h>
#include <AK/JsonObject.h>
#include <AK/JsonValue.h>
#include <AK/NeverDestroyed.h>
#include <AK/StringBuilder.h>
#include <LibDatabase/Database.h>
#include <LibURL/Parser.h>
#include <LibWebView/Application.h>
#include <LibWebView/BookmarkStore.h>
#include <LibWebView/CanonicalNavigable.h>
#include <LibWebView/CanonicalTraversable.h>
#include <LibWebView/Extension.h>
#include <LibWebView/ExtensionPlaces.h>
#include <LibWebView/ExtensionRegistry.h>
#include <LibWebView/ExtensionTabs.h>
#include <LibWebView/FaviconStore.h>
#include <LibWebView/HistoryStore.h>
#include <LibWebView/StringFFI.h>
#include <LibWebView/ViewImplementation.h>
#include <LibWebView/WebContentPage.h>
#include <RustFFI.h>

namespace WebView {

ErrorOr<Vector<HistoryEntry>> ExtensionHistorySearch::find_in(HistoryStore& store) const
{
    if (order != Order::LastVisit)
        return store.most_visited_pages(max_results, order == Order::MostVisitsPerDomain, with_favicons);
    return store.try_list_entries(text, 0, max_results, { .visited_since = UnixDateTime::from_milliseconds_since_epoch(visited_since_in_milliseconds), .visited_until = UnixDateTime::from_milliseconds_since_epoch(visited_until_in_milliseconds), .with_favicons = false, .match_each_word = true });
}

Optional<Vector<ExtensionHistoryPage>> ExtensionHistorySearch::pages_from(ErrorOr<Vector<HistoryEntry>> entries) const
{
    if (entries.is_error()) {
        dbgln("Failed to search history: {}", entries.error());
        return {};
    }
    Vector<ExtensionHistoryPage> pages;
    pages.ensure_capacity(entries.value().size());
    for (auto const& entry : entries.value())
        pages.unchecked_append(ExtensionPlaces::history_page(entry, with_favicons));
    return pages;
}

}

namespace WebView::ExtensionPlaces {

// The most calls of an extension that wait for the UI at once. Others reject until the UI answers some.
static constexpr size_t max_pending_requests_per_extension = 64;

static NeverDestroyed<HashMap<String, size_t>> s_pending_counts;
static NeverDestroyed<UI> s_ui;

void set_ui(UI ui)
{
    *s_ui = move(ui);
}

struct Request {
    ExtensionAPIReply reply;
    String extension_id;
    u64 load_serial;

    RefPtr<Extension> sessions_caller() const
    {
        auto extension = Application::extension_registry().find_by_id(extension_id);
        if (!extension || extension->load_serial() != load_serial || !extension->has_api_permission("sessions"sv))
            return {};
        return extension;
    }

    void did_receive_reply() const
    {
        if (--s_pending_counts->find(extension_id)->value == 0)
            s_pending_counts->remove(extension_id);
    }
};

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

// A ranking test needs its own visits. Use the same SQLite queries as the UI, without touching a profile.
struct TestHistory {
    NonnullOwnPtr<HistoryStore> store;
    NonnullOwnPtr<FaviconStore> favicons;
};
static NeverDestroyed<HashMap<u64, TestHistory>> s_test_histories;

// Each test extension has its own bookmark tree so parallel tests can edit it independently.
struct TestBookmarks {
    AK_ALLOC_WITH_KMALLOC;

    explicit TestBookmarks(JsonArray const& items)
        : store(BookmarkStore::create_transient(items, *favicons))
        , observer(store)
    {
    }

    NonnullOwnPtr<FaviconStore> favicons { FaviconStore::create() };
    BookmarkStore store;
    struct Observer final : BookmarkStoreObserver {
        using BookmarkStoreObserver::BookmarkStoreObserver;
        virtual void bookmark_changed(BookmarkChange const& change) override
        {
            for_each_bookmark_change(change, ExtensionPlaces::bookmark_changed);
        }
    } observer;
};

static NeverDestroyed<HashMap<u64, Vector<JsonObject>>> s_test_closed_sessions;
static NeverDestroyed<HashMap<u64, NonnullOwnPtr<TestBookmarks>>> s_test_bookmarks;

static BookmarkStore& bookmarks_for_testing(Extension const& extension)
{
    VERIFY(is_test_mode());
    return s_test_bookmarks->ensure(extension.load_serial(), [] { return make<TestBookmarks>(JsonArray {}); })->store;
}

// A test can act as the UI and delay a history reply past a change to the requesting extension.
// The observing extension owns the reply so it survives unloading the requester.
struct TestHistoryClear {
    u64 requester;
    Function<void(IPC::ReplyOr<bool>)> reply;
};
static NeverDestroyed<HashMap<u64, TestHistoryClear>> s_test_history_clears;

void extension_did_unload(Extension const& extension)
{
    s_test_closed_sessions->remove(extension.load_serial());
    s_test_bookmarks->remove(extension.load_serial());
    s_test_histories->remove(extension.load_serial());
    if (auto clear = s_test_history_clears->take(extension.load_serial()); clear.has_value() && clear->reply)
        clear->reply(false);
}

static JsonObject page_json(ExtensionHistoryPage const& page)
{
    JsonObject object;
    object.set("url"sv, page.url);
    if (page.title.has_value())
        object.set("title"sv, *page.title);
    object.set("visitCount"sv, page.visit_count);
    object.set("typedCount"sv, page.typed_count);
    object.set("lastVisitTime"sv, page.last_visit_time_in_milliseconds);
    return object;
}

ExtensionHistoryPage history_page(HistoryEntry const& entry, bool with_favicon)
{
    Optional<String> favicon;
    if (with_favicon && entry.favicon_png.has_value()) {
        auto data = encode_base64(entry.favicon_png->bytes());
        if (!data.is_error())
            favicon = MUST(String::formatted("data:image/png;base64,{}", data.value()));
    }
    return {
        .url = entry.url,
        .title = entry.title,
        .visit_count = entry.visit_count,
        .typed_count = entry.direct_visit_count,
        .last_visit_time_in_milliseconds = entry.last_visited_time.milliseconds_since_epoch(),
        .favicon = move(favicon),
    };
}

static bool add_visit_for_testing(ExtensionHistoryVisit const& visit)
{
    auto recorded = history_store_for_testing().record_visit(visit.url, visit.title, UnixDateTime::from_milliseconds_since_epoch(visit.time_in_milliseconds), visit.transition);
    if (!recorded.entry.has_value())
        return false;
    history_page_visited(history_page(*recorded.entry), recorded.title_changed);
    return true;
}

static bool remove_history_entry_for_testing(URL::URL const& url)
{
    auto result = history_store_for_testing().remove_entry_for_url(url);
    if (result == HistoryStore::Removal::Removed)
        history_pages_removed(false, { url.serialize(URL::ExcludeFragment::Yes) });
    return result != HistoryStore::Removal::Failed;
}

static void fire_sessions_changed(Extension const& extension)
{
    WebContentPage::for_each_extension_document(extension, [&](WebContentPage& page, Web::HTML::CrossProcessId document_id) { page.async_deliver_extension_event(document_id, {}, 0, "sessions.onChanged"_string, "[]"_string); }, WebContentPage::IncludeDocumentsToCommit::Yes);
}

bool can_restore_closed_window(size_t tab_count)
{
    static_assert(FFI::MAX_NEW_WINDOW_URLS <= WindowReport::max_view_count);
    return tab_count > 0 && tab_count <= FFI::MAX_NEW_WINDOW_URLS;
}

// A window has one session ID, however many tabs it contains. Reserve room for all
// IDs before adding any tab details, so one large window can't hide the other entries.
String serialize_closed_sessions(ReadonlySpan<JsonObject> entries)
{
    entries = entries.trim(FFI::MAX_SESSION_RESULTS);
    Vector<String> records;
    size_t size = 2; // The surrounding brackets.
    for (auto const& entry : entries) {
        JsonObject summary;
        entry.for_each_member([&](auto const& key, auto const& value) {
            if (key == "tabs"sv)
                summary.set(key, JsonValue {});
            else if (key != "url"sv)
                summary.set(key, value);
        });
        if (!records.is_empty())
            ++size; // The comma between entries.
        records.append(summary.serialized());
        size += records.last().byte_count();
    }

    if (size > FFI::MAX_CLOSED_SESSIONS_JSON_LENGTH)
        return {};

    for (size_t i = 0; i < entries.size(); ++i) {
        auto const& entry = entries[i];
        // Don't serialize a large window if the unescaped text alone is too big.
        auto available = FFI::MAX_CLOSED_SESSIONS_JSON_LENGTH - size + records[i].byte_count();
        size_t text_bytes = 0;
        auto too_large = [&](JsonObject const& tab) {
            if (auto url = tab.get_string("url"sv); url.has_value())
                text_bytes += url->byte_count();
            return text_bytes > available;
        };
        if (auto tabs = entry.get_array("tabs"sv); tabs.has_value()) {
            if (any_of(tabs->values(), [&](auto const& tab) { return tab.is_object() && too_large(tab.as_object()); }))
                continue;
        } else if (too_large(entry)) {
            continue;
        }

        auto record = entry.serialized();
        if (record.byte_count() <= available) {
            size = size - records[i].byte_count() + record.byte_count();
            records[i] = move(record);
        }
    }

    StringBuilder builder;
    builder.append('[');
    builder.join(","sv, records);
    builder.append(']');
    return MUST(builder.to_string());
}

static String read_closed_sessions_for_testing(Extension const& extension, u64 max_results)
{
    auto& entries = s_test_closed_sessions->ensure(extension.load_serial());
    return serialize_closed_sessions(entries.span().trim(max_results));
}

static void respond(Request const& request, ExtensionAPIAnswer const& answer)
{
    if (answer.kind == ExtensionAPIAnswer::Kind::Result)
        request.reply({}, answer.value);
    else
        request.reply(answer.value, {});
}

static void reply_with_restored_session(Request const& request, StringView kind, Optional<String> const& json)
{
    auto last_modified = UnixDateTime::now().milliseconds_since_epoch();
    // The UI committed the restore. If the user has already closed the tab or window again,
    // the session ID is spent and there is no longer a live object to include in the result.
    if (json.has_value())
        request.reply({}, MUST(String::formatted("{{\"lastModified\":{},\"{}\":{}}}", last_modified, kind, *json)));
    else
        request.reply({}, MUST(String::formatted("{{\"lastModified\":{}}}", last_modified)));
}

static void closed_session_restored(Request request, Optional<String> const& error, u64 tab_id, Optional<u64> window_key)
{
    request.did_receive_reply();
    if (error.has_value()) {
        request.reply(*error, {});
        return;
    }
    if (window_key.has_value()) {
        // As for windows.create(), the window report precedes the reply. Its selected tab
        // could already have moved to another window or closed.
        auto extension = request.sessions_caller();
        reply_with_restored_session(request, "window"sv, extension ? ExtensionTabs::window_json_for_key(*extension, *window_key) : Optional<String> {});
        return;
    }
    ExtensionTabs::when_tab_placed(tab_id, [request = move(request)](ViewImplementation const* tab) {
        auto extension = request.sessions_caller();
        reply_with_restored_session(request, "tab"sv, extension && tab ? ExtensionTabs::tab_json(*extension, *tab) : Optional<String> {});
    });
}

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/history/deleteUrl
static ErrorOr<URL::URL, String> history_url_to_remove(Extension const& extension, StringView arguments_json)
{
    if (!extension.has_api_permission("history"sv))
        return "The extension does not have the history permission"_string;
    auto arguments = JsonValue::from_string(arguments_json);
    if (arguments.is_error() || !arguments.value().is_array())
        return "Invalid arguments"_string;
    auto const& array = arguments.value().as_array();
    if (array.size() != 1 || !array[0].is_string())
        return "Expected a URL"_string;
    auto url = URL::Parser::basic_parse(array[0].as_string());
    if (!url.has_value())
        return "Invalid URL"_string;
    // Use the same key as the store when checking whether the page is bookmarked.
    url->set_fragment({});
    return url.release_value();
}

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/topSites/get
static ErrorOr<ExtensionHistorySearch, String> top_sites_query(Extension const& extension, StringView arguments_json)
{
    if (!extension.has_api_permission("topSites"sv))
        return "The extension does not have the topSites permission"_string;
    auto arguments = JsonValue::from_string(arguments_json);
    if (arguments.is_error() || !arguments.value().is_array())
        return "Invalid arguments"_string;
    auto const& array = arguments.value().as_array();
    if (array.size() != 1 || !array[0].is_object())
        return "Expected top site options"_string;
    auto const& options = array[0].as_object();
    auto limit = options.get_u32("limit"sv).value_or(0);
    if (limit == 0 || limit > 100)
        return "limit must be an integer from 1 to 100"_string;
    auto group = options.get_bool("onePerDomain"sv).value_or(true);
    return ExtensionHistorySearch {
        .max_results = limit,
        .order = group ? ExtensionHistorySearch::Order::MostVisitsPerDomain : ExtensionHistorySearch::Order::MostVisits,
        .with_favicons = options.get_bool("includeFavicon"sv).value_or(false),
    };
}

static JsonObject top_site_json(ExtensionHistoryPage const& page)
{
    JsonObject object;
    object.set("url"sv, page.url);
    object.set("title"sv, page.title.value_or(String {}));
    object.set("type"sv, "url"sv);
    object.set("favicon"sv, page.favicon.has_value() ? JsonValue(*page.favicon) : JsonValue {});
    return object;
}

static auto history_change_callback(Request request, Function<void(ExtensionAPIReply)> on_success = {})
{
    return [request = move(request), on_success = move(on_success)](IPC::ReplyOr<bool> success) mutable {
        request.did_receive_reply();
        if (success.is_error() || !success.value())
            return request.reply("Could not change history"_string, {});
        if (on_success)
            return on_success(move(request.reply));
        request.reply({}, "null"_string);
    };
}

void clear_history(Extension const& extension, ExtensionAPIReply reply, Function<void(ExtensionAPIReply)> on_success)
{
    if (s_pending_counts->get(extension.id()).value_or(0) >= max_pending_requests_per_extension)
        return reply("Too many pending history requests"_string, {});
    ++s_pending_counts->ensure(extension.id());
    auto done = history_change_callback({ move(reply), extension.id(), extension.load_serial() }, move(on_success));
    if (s_ui->clear_history) {
        s_ui->clear_history(move(done));
    } else if (is_test_mode()) {
        auto success = history_store_for_testing().remove_entries_accessed_since(UnixDateTime::earliest());
        if (success) {
            history_pages_removed(true, {});
            for (auto& entry : *s_test_history_clears) {
                if (entry.value.requester == extension.load_serial() && !entry.value.reply) {
                    entry.value.reply = move(done);
                    return;
                }
            }
        }
        done(success);
    } else {
        done(IPC::ReplyError::PeerDisconnected);
    }
}

void handle_request(Extension const& extension, CanonicalNavigable const& sender, ExtensionAPIReply reply, StringView namespace_name, StringView function_name, StringView arguments_json)
{
    auto reject = [&](String const& error) {
        reply(error, {});
    };
    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/history/deleteAll
    if (namespace_name == "history"sv && function_name == "deleteAll"sv) {
        if (!extension.has_api_permission("history"sv))
            return reject("The extension does not have the history permission"_string);
        if (arguments_json != "[]"sv)
            return reject("Expected no arguments"_string);
        return clear_history(extension, move(reply));
    }
    if (s_pending_counts->get(extension.id()).value_or(0) >= max_pending_requests_per_extension) {
        reject(MUST(String::formatted("Too many calls of the {} API wait for their answer", namespace_name)));
        return;
    }
    auto begin = [&] {
        ++s_pending_counts->ensure(extension.id());
        return Request { move(reply), extension.id(), extension.load_serial() };
    };
    if (namespace_name == "bookmarks"sv) {
        auto edit = extension.bookmarks_request(function_name, arguments_json);
        if (edit.is_error())
            return reject(edit.release_error());
        auto done = [request = begin(), function = MUST(String::from_utf8(function_name)), arguments = MUST(String::from_utf8(arguments_json))](IPC::ReplyOr<String> items) {
            request.did_receive_reply();
            if (items.is_error())
                return request.reply("The bookmarks are not available"_string, {});
            respond(request, Extension::bookmarks_result(function, arguments, items.value()));
        };
        if (edit.value().has_value()) {
            if (s_ui->edit_bookmarks)
                s_ui->edit_bookmarks(*edit.value(), move(done));
            else if (is_test_mode())
                done(edit_bookmarks(bookmarks_for_testing(extension), *edit.value()));
            else
                done(IPC::ReplyError::PeerDisconnected);
        } else if (s_ui->read_bookmarks)
            s_ui->read_bookmarks(move(done));
        else if (is_test_mode())
            done(bookmarks_for_testing(extension).serialize_items().serialized());
        else
            done(IPC::ReplyError::PeerDisconnected);
        return;
    }
    if (namespace_name == "sessions"sv) {
        auto sessions_request = extension.sessions_request(function_name, arguments_json);
        if (sessions_request.is_error()) {
            reject(sessions_request.release_error());
            return;
        }
        auto const& value = sessions_request.value();
        if (auto const* forget = value.get_pointer<Extension::ForgetClosedSession>()) {
            Optional<u64> key;
            if (!forget->is_window && forget->window_id != FFI::WINDOW_ID_NONE) {
                Optional<u64> window_id;
                if (forget->window_id == FFI::WINDOW_ID_CURRENT) {
                    auto view = sender.top_level_traversable().view();
                    if (view.has_value())
                        window_id = ExtensionTabs::window_id_of(*view);
                    if (!window_id.has_value())
                        return reject("There is no current window"_string);
                } else {
                    window_id = static_cast<u64>(forget->window_id);
                }
                key = ExtensionTabs::window_key_for(extension, *window_id);
                if (!key.has_value())
                    return reject(MUST(String::formatted("Invalid window ID: {}", *window_id)));
            }
            auto done = [request = begin(), is_window = forget->is_window](IPC::ReplyOr<bool> forgotten) {
                request.did_receive_reply();
                if (forgotten.is_error())
                    return request.reply("The closed sessions are not available"_string, {});
                if (!forgotten.value())
                    return request.reply(is_window ? "Could not find the closed window"_string : "Could not find the closed tab in this window"_string, {});
                request.reply({}, "null"_string);
            };
            if (s_ui->forget_closed_session) {
                s_ui->forget_closed_session(key, forget->closed_session_id, forget->is_window, move(done));
            } else if (is_test_mode()) {
                bool removed = s_test_closed_sessions->ensure(extension.load_serial()).remove_first_matching([&](auto const& entry) {
                    if (entry.has("tabs"sv) != forget->is_window || entry.get_u64("id"sv) != forget->closed_session_id)
                        return false;
                    auto source = entry.get_u64("window"sv);
                    if (source.has_value() && !FFI::web_extensions_window_model_window_with_key(&ExtensionTabs::window_model(), *source))
                        source.clear();
                    return source == key;
                });
                if (removed)
                    fire_sessions_changed(extension);
                done(removed);
            } else {
                done(IPC::ReplyError::PeerDisconnected);
            }
            return;
        }
        if (auto const* restore = value.get_pointer<Extension::RestoreClosedSession>()) {
            if (s_ui->restore_closed_session) {
                s_ui->restore_closed_session(restore->closed_session_id, [request = begin()](auto error, u64 tab_id, Optional<u64> window_key) mutable {
                    closed_session_restored(move(request), error, tab_id, window_key);
                });
                return;
            }
            if (is_test_mode()) {
                // A test acting as the UI can report a replacement tab or window before asking to restore an entry.
                auto& entries = s_test_closed_sessions->ensure(extension.load_serial());
                auto entry = entries.find_if([&](auto const& item) { return !restore->closed_session_id.has_value() || item.get_u64("id"sv) == restore->closed_session_id; });
                if (entry != entries.end()) {
                    if (auto id = entry->get_u64("restoreAs"sv); id.has_value()) {
                        auto was_window = entry->has("tabs"sv);
                        entries.remove(entry.index());
                        fire_sessions_changed(extension);
                        closed_session_restored(begin(), {}, was_window ? 0 : *id, was_window ? id : Optional<u64> {});
                        return;
                    }
                }
            }
            return reject("The closed sessions are not available"_string);
        }
        auto max_results = value.get<Extension::GetRecentlyClosed>().max_results;
        auto done = [request = begin(), max_results](IPC::ReplyOr<String> sessions) {
            request.did_receive_reply();
            if (sessions.is_error())
                return request.reply("The closed sessions are not available"_string, {});
            auto extension = request.sessions_caller();
            if (!extension)
                return request.reply("The extension is not loaded"_string, {});
            respond(request, extension->sessions_recently_closed_result(sessions.value(), max_results));
        };
        if (s_ui->read_closed_sessions)
            s_ui->read_closed_sessions(max_results, move(done));
        else if (is_test_mode())
            done(read_closed_sessions_for_testing(extension, max_results));
        else
            done(IPC::ReplyError::PeerDisconnected);
        return;
    }
    if (namespace_name == "history"sv && function_name == "deleteUrl"sv) {
        auto url = history_url_to_remove(extension, arguments_json);
        if (url.is_error())
            return reject(url.release_error());
        auto done = history_change_callback(begin());
        if (s_ui->remove_history_entry)
            s_ui->remove_history_entry(url.value(), move(done));
        else if (is_test_mode())
            done(remove_history_entry_for_testing(url.value()));
        else
            done(IPC::ReplyError::PeerDisconnected);
        return;
    }
    if (namespace_name == "history"sv && function_name == "addUrl"sv) {
        auto visit = extension.history_visit(arguments_json);
        if (visit.is_error())
            return reject(visit.release_error());
        auto done = history_change_callback(begin());
        if (s_ui->add_history_visit)
            s_ui->add_history_visit(visit.value(), move(done));
        else if (is_test_mode())
            done(add_visit_for_testing(visit.value()));
        else
            done(IPC::ReplyError::PeerDisconnected);
        return;
    }
    bool top_sites = namespace_name == "topSites"sv && function_name == "get"sv;
    if (!top_sites && !(namespace_name == "history"sv && function_name == "search"sv)) {
        reject(MUST(String::formatted("{}.{}() is not supported", namespace_name, function_name)));
        return;
    }
    auto search = top_sites ? top_sites_query(extension, arguments_json) : extension.history_search(arguments_json);
    if (search.is_error()) {
        reject(search.release_error());
        return;
    }
    auto done = [request = begin(), max_results = search.value().max_results, top_sites, load_serial = extension.load_serial()](IPC::ReplyOr<Optional<Vector<ExtensionHistoryPage>>> result) {
        request.did_receive_reply();
        auto extension = Application::extension_registry().find_by_id(request.extension_id);
        if (!extension || extension->load_serial() != load_serial || !extension->has_api_permission(top_sites ? "topSites"sv : "history"sv))
            return request.reply("The extension can no longer read these pages"_string, {});
        if (result.is_error() || !result.value().has_value())
            return request.reply("The history is not available"_string, {});
        auto const& pages = *result.value();
        JsonArray array;
        for (size_t i = 0; i < pages.size() && i < max_results; ++i)
            array.must_append(top_sites ? top_site_json(pages[i]) : page_json(pages[i]));
        auto json = array.serialized();
        request.reply({}, top_sites ? move(json) : Extension::history_search_result(json, max_results));
    };
    if (s_ui->search_history)
        s_ui->search_history(search.value(), move(done));
    else if (is_test_mode()) {
        auto history = s_test_histories->find(extension.load_serial());
        auto& store = history == s_test_histories->end() ? history_store_for_testing() : *history->value.store;
        done(search.value().pages_from(search.value().find_in(store)));
    } else
        done(IPC::ReplyError::PeerDisconnected);
}

void keep_session_values(u64 source, bool is_window, ViewImplementation const* tab)
{
    if (!is_window) {
        String page_url;
        String title;
        ByteString icon_url;
        if (tab && tab->is_private() == IsPrivate::No) {
            page_url = tab->url().serialize();
            // The extension can see up to 4096 characters, each at most two UTF-16 code units.
            auto const& text = tab->title();
            title = MUST(text.substring_view(0, min(text.length_in_code_units(), 8192uz)).to_utf8());
            icon_url = tab->favicon_url_for_extensions();
        }
        FFI::web_extensions_window_model_keep_closed_tab(&ExtensionTabs::window_model(), source, ffi_bytes(page_url), ffi_bytes(title), ffi_bytes(icon_url));
    }
    for (auto const& extension : Application::extension_registry().extensions())
        extension->keep_session_values(source, is_window);
}

void release_session_values(u64 source, bool is_window, Optional<u64> destination)
{
    if (!is_window)
        FFI::web_extensions_window_model_release_closed_tab(&ExtensionTabs::window_model(), source);
    if (!is_window && destination.has_value() && !ViewImplementation::find_view_by_id(*destination).has_value())
        destination.clear();
    for (auto const& extension : Application::extension_registry().extensions())
        extension->release_session_values(source, is_window, destination);
}

void closed_sessions_changed()
{
    for (auto const& extension : Application::extension_registry().extensions()) {
        if (extension->is_loaded() && extension->has_api_permission("sessions"sv))
            fire_sessions_changed(*extension);
    }
}

static void fire_event(StringView permission, StringView event_name, String const& arguments)
{
    auto name = MUST(String::from_utf8(event_name));
    for (auto const& extension : Application::extension_registry().extensions()) {
        if (!extension->is_loaded() || !extension->has_api_permission(permission))
            continue;
        WebContentPage::for_each_extension_document(*extension, [&](WebContentPage& page, Web::HTML::CrossProcessId document_id) { page.async_deliver_extension_event(document_id, {}, 0, name, arguments); }, WebContentPage::IncludeDocumentsToCommit::Yes);
    }
}

void bookmark_changed(String const& change_json)
{
    Extension::for_each_bookmark_event(change_json, [](StringView name, String const& arguments) {
        fire_event("bookmarks"sv, name, arguments);
    });
}

void history_page_visited(ExtensionHistoryPage const& page, bool title_changed)
{
    if (auto arguments = Extension::history_visited_event(page_json(page).serialized()); arguments.has_value())
        fire_event("history"sv, "history.onVisited"sv, *arguments);
    if (title_changed && page.title.has_value())
        history_title_changed(page.url, *page.title);
}

void history_title_changed(StringView url, StringView title)
{
    fire_event("history"sv, "history.onTitleChanged"sv, Extension::history_title_changed_event(url, title));
}

void history_pages_removed(bool all_history, Vector<String> const& urls)
{
    JsonArray array;
    for (auto const& url : urls)
        array.must_append(url);
    fire_event("history"sv, "history.onVisitRemoved"sv, Extension::history_visit_removed_event(all_history, array.serialized()));
}

String play_ui_for_testing(StringView action, StringView json)
{
    if (action == "bookmarks-change"sv) {
        bookmark_changed(MUST(String::from_utf8(json)));
        return {};
    }
    auto parsed = JsonValue::from_string(json);
    if (parsed.is_error() || !parsed.value().is_object())
        return "Invalid JSON"_string;
    auto const& object = parsed.value().as_object();
    if (action.is_one_of("history-hold-clear"sv, "history-finish-clear"sv)) {
        auto observer = Application::extension_registry().find_by_id(object.get_string("observer"sv).value_or({}));
        if (!observer)
            return "Unknown observer"_string;
        if (action == "history-hold-clear"sv) {
            auto requester = Application::extension_registry().find_by_id(object.get_string("extension"sv).value_or({}));
            if (!requester || s_test_history_clears->contains(observer->load_serial()))
                return "Expected a requester and a free observer"_string;
            s_test_history_clears->set(observer->load_serial(), { requester->load_serial(), {} });
            return {};
        }
        auto clear = s_test_history_clears->take(observer->load_serial());
        if (!clear.has_value() || !clear->reply)
            return "No pending history clear"_string;
        clear->reply(true);
        return {};
    }
    if (action.is_one_of("bookmarks-set"sv, "bookmarks-import"sv)) {
        auto extension = Application::extension_registry().find_by_id(object.get_string("extension"sv).value_or({}));
        auto items = object.get_array("items"sv);
        if (!extension || !items.has_value())
            return "Expected an extension and its bookmarks"_string;
        if (action == "bookmarks-set"sv)
            s_test_bookmarks->set(extension->load_serial(), make<TestBookmarks>(*items));
        else if (!bookmarks_for_testing(*extension).import_items(*items))
            return "Could not import the bookmarks"_string;
        return {};
    }
    if (action.is_one_of("sessions-keep-values"sv, "sessions-release-values"sv)) {
        auto source = object.get_u64("source"sv);
        if (!source.has_value())
            return "Invalid source"_string;
        auto is_window = object.get_bool("window"sv).value_or(false);
        if (action == "sessions-keep-values"sv)
            keep_session_values(*source, is_window, is_window ? nullptr : ViewImplementation::find_view_by_id(*source).ptr());
        else
            release_session_values(*source, is_window, object.get_u64("destination"sv));
        return {};
    }
    if (action == "bookmarks-edit-folder"sv) {
        auto extension = Application::extension_registry().find_by_id(object.get_string("extension"sv).value_or({}));
        if (!extension)
            return "Unknown extension"_string;
        auto& store = bookmarks_for_testing(*extension);
        auto id = object.get_string("id"sv).value_or({});
        BookmarkStore::FolderChange folders { object.get_string("originalParentId"sv).copy(), object.get_string("parentId"sv).copy() };
        if (!store.edit_folder(id, object.get_string("title"sv).copy(), move(folders)))
            return "Could not save folder"_string;
        return {};
    }
    if (action == "bookmarks-last-modified"sv) {
        auto extension = Application::extension_registry().find_by_id(object.get_string("extension"sv).value_or({}));
        if (!extension)
            return "Unknown extension"_string;
        auto item = bookmarks_for_testing(*extension).find_item_by_id(object.get_string("id"sv).value_or({}));
        if (!item.has_value())
            return "Unknown bookmark"_string;
        return MUST(String::formatted("{}", item->last_modified.milliseconds_since_epoch()));
    }
    if (action == "sessions-close"sv) {
        static u64 s_next_closed_session_id = 1;
        auto extension = Application::extension_registry().find_by_id(object.get_string("extension"sv).value_or({}));
        if (!extension)
            return "Unknown extension"_string;
        if (!object.has("tabs"sv) && !object.has("url"sv))
            return "Expected a tab or window"_string;
        if (auto tabs = object.get_array("tabs"sv); tabs.has_value() && !can_restore_closed_window(tabs->size())) {
            fire_sessions_changed(*extension);
            return {};
        }
        auto entry = object;
        entry.set("id"sv, s_next_closed_session_id++);
        entry.set("closedAt"sv, object.get_i64("time"sv).value_or(0));
        auto& entries = s_test_closed_sessions->ensure(extension->load_serial());
        entries.prepend(move(entry));
        if (entries.size() > FFI::MAX_SESSION_RESULTS)
            entries.take_last();
        fire_sessions_changed(*extension);
        return {};
    }
    auto url = URL::Parser::basic_parse(object.get_string("url"sv).value_or({}));
    if (!url.has_value())
        return "Invalid URL"_string;
    if (action == "history-visit"sv) {
        auto time = object.get_i64("time"sv).value_or(0);
        auto title = object.get_string("title"sv).copy();
        auto transition = object.get_bool("typed"sv).value_or(false) ? HistoryVisitTransition::Omnibox : HistoryVisitTransition::Link;
        if (auto id = object.get_string("extension"sv); id.has_value()) {
            auto extension = Application::extension_registry().find_by_id(*id);
            if (!extension)
                return "Unknown extension"_string;
            auto& history = s_test_histories->ensure(extension->load_serial(), [] {
                auto database = MUST(Database::Database::create_memory_backed());
                VERIFY(MUST(FaviconStore::migrate_schema(*database)) == Database::MigrationOutcome::Success);
                VERIFY(MUST(HistoryStore::migrate_schema(*database)) == Database::MigrationOutcome::Success);
                return TestHistory { MUST(HistoryStore::create(*database)), MUST(FaviconStore::create(*database)) };
            });
            history.store->record_visit(*url, move(title), UnixDateTime::from_milliseconds_since_epoch(time), transition);
            if (auto icon = object.get_string("favicon"sv); icon.has_value()) {
                auto png = decode_base64(*icon);
                if (png.is_error())
                    return "Invalid favicon"_string;
                auto hash = history.favicons->add_favicon(png.release_value());
                if (!hash.has_value())
                    return "Could not store favicon"_string;
                history.store->update_favicon(*url, *hash);
            }
            return {};
        }
        add_visit_for_testing({ *url, move(title), time, transition });
        return {};
    }
    if (action == "history-title"sv) {
        auto title = object.get_string("title"sv).value_or({});
        if (auto changed_url = history_store_for_testing().update_title(*url, title); changed_url.has_value())
            history_title_changed(*changed_url, title);
        return {};
    }
    if (action == "history-remove"sv) {
        remove_history_entry_for_testing(*url);
        return {};
    }
    return "Unknown action"_string;
}

}
