/*
 * Copyright (c) 2026, sideshowbarker <mike@w3.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "HeadlessTest.h"
#include <AK/String.h>
#include <LibCore/EventLoop.h>
#include <LibRequests/Request.h>
#include <LibRequests/RequestClient.h>
#include <LibTest/TestCase.h>
#include <LibURL/Parser.h>
#include <LibWebView/Application.h>
#include <LibWebView/Autocomplete.h>
#include <LibWebView/AutocompleteRanker.h>
#include <LibWebView/AutocompleteService.h>
#include <LibWebView/Settings.h>
#include <LibWebView/UIRequestSession.h>
#include <stdlib.h>

namespace {

class TestExternalURLHandler final : public WebView::ExternalURLHandler {
public:
    TestExternalURLHandler()
        : WebView::ExternalURLHandler("Test application"_string, false)
    {
    }

    virtual void launch(URL::URL const&, LaunchCallback callback) const override
    {
        callback(true);
    }
};

class TestApplication
    : public Test::HeadlessApplication
    , public WebView::AutocompleteHost {
    WEB_VIEW_APPLICATION(TestApplication)

public:
    explicit TestApplication(Optional<ByteString> ladybird_binary_path)
        : Test::HeadlessApplication(move(ladybird_binary_path))
    {
    }

    virtual void create_platform_options(WebView::BrowserOptions& browser_options, WebView::RequestServerOptions&, WebView::WebContentOptions& web_content_options) override
    {
        browser_options.headless_mode = WebView::HeadlessMode::Test;
        browser_options.disable_sql_database = WebView::DisableSQLDatabase::Yes;
        web_content_options.is_test_mode = WebView::IsTestMode::Yes;
    }

    virtual void resolve_external_url_handler(URL::URL const& url, WebView::ExternalURLHandlerCallback callback) const override
    {
        m_pending_external_url_handler_queries.append({ url, move(callback) });
    }

    virtual WebView::AutocompleteService& autocomplete_service() override
    {
        if (!m_autocomplete_service)
            m_autocomplete_service = make<WebView::AutocompleteService>(Core::EventLoop::current(), Optional<ByteString> {});
        return *m_autocomplete_service;
    }

    virtual WebView::Settings& autocomplete_settings() override { return WebView::Application::settings(); }

    // While set, a test answers the requests for remote suggestions itself.
    Function<void(Function<void(RemoteResponse)>)> on_fetch_remote_suggestions;

    virtual Function<void()> fetch_remote_suggestions(WebView::SearchEngine const& engine, String const& query, WebView::IsPrivate is_private, Function<void(RemoteResponse)> on_response) override
    {
        if (on_fetch_remote_suggestions) {
            on_fetch_remote_suggestions(move(on_response));
            return [] { };
        }
        auto url = engine.suggestions_url_for_query(query);
        WebView::UIRequestSession session(is_private);
        RefPtr<Requests::Request> request;
        if (url.has_value())
            request = session.start_request("GET"sv, *url, HTTP::HeaderList::create(), {}, HTTP::CacheMode::Default, HTTP::Cookie::IncludeCredentials::Yes);
        if (!request) {
            on_response({ .had_network_error = true, .response_code = {}, .content_type = {}, .body = {} });
            return [] { };
        }
        auto request_id = m_next_request_id++;
        request->set_buffered_request_finished_callback(
            [session = move(session), this, request_id, on_response = move(on_response)](u64, Requests::RequestTimingInfo const&, Optional<Requests::NetworkError> const& network_error,
                HTTP::HeaderList const& headers, Optional<u32> response_code, Optional<String> const&, Requests::CacheState, Core::ImmutableBytes payload) {
                // A canceled request can still finish before its deferred stop runs.
                if (!m_requests.contains(request_id))
                    return;

                // A request cannot be destroyed from inside its own callback.
                Core::deferred_invoke([this, request_id] { m_requests.remove(request_id); });
                Optional<ByteString> content_type;
                if (auto value = headers.get("Content-Type"sv); value.has_value())
                    content_type = *value;
                on_response({
                    .had_network_error = network_error.has_value(),
                    .response_code = response_code,
                    .content_type = move(content_type),
                    .body = MUST(ByteBuffer::copy(payload.bytes())),
                });
            });
        m_requests.set(request_id, request.release_nonnull());
        return [this, request_id] {
            if (auto request = m_requests.get(request_id); request.has_value()) {
                Core::deferred_invoke([request = *request] { request->stop(); });
                m_requests.remove(request_id);
            }
        };
    }

    size_t pending_external_url_handler_query_count() const { return m_pending_external_url_handler_queries.size(); }

    StringView pending_external_url_handler_query_scheme(size_t index) const
    {
        return m_pending_external_url_handler_queries[index].url.scheme();
    }

    void complete_next_external_url_handler_query(bool has_handler)
    {
        auto query = m_pending_external_url_handler_queries.take(0);
        RefPtr<WebView::ExternalURLHandler> handler;
        if (has_handler)
            handler = adopt_ref(*new TestExternalURLHandler);
        query.callback(move(handler));
    }

private:
    struct PendingExternalURLHandlerQuery {
        URL::URL url;
        WebView::ExternalURLHandlerCallback callback;
    };

    mutable Vector<PendingExternalURLHandlerQuery> m_pending_external_url_handler_queries;
    OwnPtr<WebView::AutocompleteService> m_autocomplete_service;
    HashMap<u64, NonnullRefPtr<Requests::Request>> m_requests;
    u64 m_next_request_id { 1 };
};

}

// Canceling the pending autocomplete query from inside the query-complete callback is exactly what the Qt location bar
// does: Activating a suggestion clears the bar's focus — whose focusOutEvent calls Autocomplete::cancel_pending_query.
// That cancel runs while the request's completion callback is still on the stack — so, tearing the request down freed a
// callback mid-call, and tripped an assert. Regression test for #10278.

TEST_CASE(autocomplete)
{
    Test::HeadlessTestEnvironment environment { "TestAutocomplete"sv };

    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());

    WebView::Application::settings().apply_changes(R"({"searchEngine":{"engine":null,"suggestions":false}})"sv);
    auto saw_bookmark = false;
    auto bookmark_query_completed = false;
    {
        WebView::Autocomplete autocomplete { *app, WebView::IsPrivate::No };
        autocomplete.on_autocomplete_query_complete = [&](auto, auto const& suggestions, WebView::AutocompleteResultKind kind) {
            VERIFY(kind == WebView::AutocompleteResultKind::Final);
            saw_bookmark |= suggestions.contains([](auto const& suggestion) {
                return suggestion.text == "https://ladybird.test/"sv;
            });
            autocomplete.cancel_pending_query();
            bookmark_query_completed = true;
        };

        Vector<WebView::AutocompleteBookmark> bookmarks;
        bookmarks.append({ .url = "https://ladybird.test/"_string, .title = "Ladybird test bookmark"_string, .folder = {}, .favicon_png = {} });
        autocomplete.query_autocomplete_engine(1, "lady"_string, WebView::default_autocomplete_suggestion_limit, WebView::rank_bookmark_suggestions("lady"sv, bookmarks, 32));
        Core::EventLoop::current().spin_until([&]() { return bookmark_query_completed; });
    }

    VERIFY(saw_bookmark);

    auto saw_adaptive_result = false;
    {
        WebView::Autocomplete autocomplete { *app, WebView::IsPrivate::No };
        autocomplete.record_engagement({
            .input = "docs"_string,
            .destination_kind = WebView::OmniboxDestinationKind::URL,
            .destination = "https://example.com/manual/"_string,
            .was_explicit = true,
        });
        autocomplete.on_autocomplete_query_complete = [&](auto, auto const& suggestions, WebView::AutocompleteResultKind kind) {
            if (kind != WebView::AutocompleteResultKind::Final)
                return;
            saw_adaptive_result = suggestions.contains([](auto const& suggestion) {
                return suggestion.source == WebView::AutocompleteSuggestionSource::Adaptive;
            });
            autocomplete.cancel_pending_query();
        };
        autocomplete.query_autocomplete_engine(2, "docs"_string);
        Core::EventLoop::current().spin_until([&]() { return saw_adaptive_result; });
    }

    auto private_read_completed = false;
    {
        WebView::Autocomplete private_autocomplete { *app, WebView::IsPrivate::Yes };
        private_autocomplete.on_autocomplete_query_complete = [&](auto, auto const& suggestions, WebView::AutocompleteResultKind kind) {
            if (kind != WebView::AutocompleteResultKind::Final)
                return;
            VERIFY(suggestions.contains([](auto const& suggestion) {
                return suggestion.source == WebView::AutocompleteSuggestionSource::Adaptive
                    && suggestion.text == "https://example.com/manual/"sv;
            }));
            private_autocomplete.cancel_pending_query();
            private_read_completed = true;
        };
        private_autocomplete.query_autocomplete_engine(3, "docs"_string);
        Core::EventLoop::current().spin_until([&]() { return private_read_completed; });
    }

    {
        WebView::Autocomplete private_autocomplete { *app, WebView::IsPrivate::Yes };
        private_autocomplete.record_engagement({
            .input = "privatealias"_string,
            .destination_kind = WebView::OmniboxDestinationKind::URL,
            .destination = "https://private.example/"_string,
            .was_explicit = true,
        });
    }

    auto private_query_completed = false;
    {
        WebView::Autocomplete autocomplete { *app, WebView::IsPrivate::No };
        autocomplete.on_autocomplete_query_complete = [&](auto, auto const& suggestions, WebView::AutocompleteResultKind kind) {
            if (kind != WebView::AutocompleteResultKind::Final)
                return;
            VERIFY(!suggestions.contains([](auto const& suggestion) {
                return suggestion.source == WebView::AutocompleteSuggestionSource::Adaptive;
            }));
            autocomplete.cancel_pending_query();
            private_query_completed = true;
        };
        autocomplete.query_autocomplete_engine(4, "privatealias"_string);
        Core::EventLoop::current().spin_until([&]() { return private_query_completed; });
    }

    // The omnibox worker can be answering a history search when the user commits a suggestion and then clears history.
    // The clear must include both queued writes and the worker's own store when it has no database.
    {
        auto history = WebView::HistoryStore::create();
        auto& service = app->autocomplete_service();
        auto since = UnixDateTime::now();
        auto record = [&](String destination, UnixDateTime used_at) {
            service.record_engagement({ .input = "guide"_string, .destination = move(destination), .was_explicit = true, .used_at = used_at });
        };
        auto suggestions = [&](u64 id) {
            Optional<Vector<String>> results;
            auto client = service.register_client([&](auto, auto suggestions) {
                results.emplace();
                for (auto& suggestion : suggestions)
                    results->append(move(suggestion.text));
            });
            service.query(client, id, "guide"_string, 10);
            Core::EventLoop::current().spin_until([&] { return results.has_value(); });
            service.unregister_client(client);
            return results.release_value();
        };

        record("https://old.example/"_string, since - AK::Duration::from_seconds(1));
        record("https://recent.example/"_string, since);
        VERIFY(service.clear_history_since(*history, since));
        EXPECT_EQ(suggestions(1), Vector<String> { "https://old.example/"_string });

        auto url = URL::Parser::basic_parse("https://old.example/"sv).release_value();
        service.remove_history_entry(*history, url, WebView::RemoveHistoryEntryEngagements::No);
        EXPECT_EQ(suggestions(2), Vector<String> { "https://old.example/"_string });
        record("https://old.example/#part"_string, since);
        record("https://sub.old.example/"_string, since);
        service.remove_history_entry(*history, url, WebView::RemoveHistoryEntryEngagements::Yes);
        EXPECT_EQ(suggestions(3), Vector<String> { "https://sub.old.example/"_string });
        record("https://old.example/other"_string, since);
        TRY_OR_FAIL(service.forget_history_site(*history, url));
        EXPECT(suggestions(4).is_empty());

        record("https://queued.example/"_string, since);
        VERIFY(service.clear_history_since(*history, UnixDateTime::earliest()));
        record("https://new.example/"_string, since);
        EXPECT_EQ(suggestions(5), Vector<String> { "https://new.example/"_string });
    }

    auto short_bookmark_query_completed = false;
    {
        WebView::Autocomplete autocomplete { *app, WebView::IsPrivate::No };
        autocomplete.on_autocomplete_query_complete = [&](auto, auto const& suggestions, WebView::AutocompleteResultKind kind) {
            if (kind != WebView::AutocompleteResultKind::Final)
                return;
            // NB: Without a search engine, the offer to choose one comes first, where the search would be.
            VERIFY(suggestions.size() >= 2);
            VERIFY(suggestions[0].source == WebView::AutocompleteSuggestionSource::ChooseSearchEngine);
            auto const& bookmark = suggestions[1];
            VERIFY(bookmark.text == "https://github.com/LadybirdBrowser/ladybird"sv);
            VERIFY(bookmark.title == "GH"sv);
            VERIFY(bookmark.match_class == WebView::AutocompleteMatchClass::ExactTitle);
            VERIFY(!bookmark.can_be_automatically_selected);
            VERIFY(!bookmark.can_be_inline_completed);
            autocomplete.cancel_pending_query();
            short_bookmark_query_completed = true;
        };
        Vector<WebView::AutocompleteBookmark> bookmarks;
        bookmarks.append({ .url = "https://github.com/LadybirdBrowser/ladybird"_string, .title = "GH"_string, .folder = {}, .favicon_png = {} });
        autocomplete.query_autocomplete_engine(5, "GH"_string, WebView::default_autocomplete_suggestion_limit, WebView::rank_bookmark_suggestions("GH"sv, bookmarks, 32));
        Core::EventLoop::current().spin_until([&]() { return short_bookmark_query_completed; });
    }

    auto choose_search_engine_query_completed = false;
    {
        WebView::Autocomplete autocomplete { *app, WebView::IsPrivate::No };
        autocomplete.on_autocomplete_query_complete = [&](auto, auto const& suggestions, WebView::AutocompleteResultKind kind) {
            if (kind != WebView::AutocompleteResultKind::Final)
                return;
            VERIFY(!suggestions.is_empty());
            auto const& suggestion = suggestions.first();
            VERIFY(suggestion.source == WebView::AutocompleteSuggestionSource::ChooseSearchEngine);
            VERIFY(suggestion.text == "about:settings#search"sv);
            VERIFY(suggestion.subtitle == "to search for “ladybird beetle”"sv);
            VERIFY(suggestion.can_be_automatically_selected);
            VERIFY(WebView::autocomplete_suggestion_display_text(suggestion) == "ladybird beetle"sv);
            autocomplete.cancel_pending_query();
            choose_search_engine_query_completed = true;
        };
        autocomplete.query_autocomplete_engine(6, "ladybird beetle"_string);
        Core::EventLoop::current().spin_until([&]() { return choose_search_engine_query_completed; });
    }

    {
        WebView::Autocomplete autocomplete { *app, WebView::IsPrivate::No };
        bool completed = false;
        autocomplete.on_autocomplete_query_complete = [&](auto, auto const& suggestions, WebView::AutocompleteResultKind kind) {
            if (kind != WebView::AutocompleteResultKind::Final)
                return;
            VERIFY(!suggestions.is_empty());
            EXPECT_EQ(suggestions.first().source, WebView::AutocompleteSuggestionSource::LiteralURL);
            EXPECT_EQ(suggestions.first().text, "unknown:value"sv);
            EXPECT(suggestions.contains([](auto const& suggestion) {
                return suggestion.source == WebView::AutocompleteSuggestionSource::ChooseSearchEngine && !suggestion.can_be_automatically_selected;
            }));
            completed = true;
        };
        autocomplete.query_autocomplete_engine(106, "unknown:value"_string);
        app->complete_next_external_url_handler_query(false);
        Core::EventLoop::current().spin_until([&] { return completed; });
    }

    {
        auto history = WebView::HistoryStore::create();
        WebView::Autocomplete autocomplete { *app, WebView::IsPrivate::No };
        Vector<WebView::AutocompleteBookmark> bookmarks;
        using Source = WebView::AutocompleteSuggestionSource;
        auto check_default = [&](String query, StringView expected, Source action = Source::Search) {
            bool completed = false;
            autocomplete.on_autocomplete_query_complete = [&](auto, auto const& suggestions, WebView::AutocompleteResultKind kind) {
                if (kind != WebView::AutocompleteResultKind::Final)
                    return;
                EXPECT_EQ(suggestions.first().text, expected);
                EXPECT(suggestions.first().can_be_automatically_selected);
                EXPECT(suggestions.contains([&](auto const& row) {
                    if (action == Source::ChooseSearchEngine)
                        return row.source == action && row.text == "about:settings#search"sv;
                    return row.source == action && row.text == query;
                }));
                autocomplete.cancel_pending_query();
                completed = true;
            };
            auto entries = history->autocomplete_entries(query);
            auto rows = WebView::rank_history_suggestions(query, move(entries), 8);
            rows.extend(WebView::rank_bookmark_suggestions(query, bookmarks, 8));
            rows.extend(WebView::rank_engagement_suggestions(query, history->omnibox_engagements(query), 8));
            autocomplete.query_autocomplete_engine(7, query, WebView::default_autocomplete_suggestion_limit, move(rows));
            Core::EventLoop::current().spin_until([&] { return completed; });
        };

        history->record_visit(URL::Parser::basic_parse("http://db/"sv).value());
        for (auto host : { "one"sv, "two"sv, "three"sv, "four"sv })
            bookmarks.append({ .url = MUST(String::formatted("https://{}.example/", host)), .title = "db"_string, .folder = {}, .favicon_png = {} });
        check_default("db"_string, "http://db/"sv, Source::ChooseSearchEngine);

        WebView::Application::settings().apply_changes(R"({"searchEngine":{"engine":"Google"}})"sv);
        check_default("db"_string, "http://db/"sv);
        bookmarks.clear();

        history->record_visit(URL::Parser::basic_parse("https://zabbix.example/"sv).value(), "zabbix"_string);
        check_default("zabbix"_string, "zabbix"sv);
        history->record_visit(URL::Parser::basic_parse("http://zabbix/"sv).value());
        check_default("zabbix"_string, "http://zabbix/"sv);
        history->record_visit(URL::Parser::basic_parse("https://devbox:8443/docs?q=test"sv).value());
        check_default("DevBox"_string, "https://devbox:8443/"sv);
        bookmarks.append({ .url = "http://db/admin"_string, .title = "db"_string, .folder = {}, .favicon_png = {} });
        check_default("db"_string, "http://db/"sv);
        for (auto host : { "one"sv, "two"sv, "three"sv })
            bookmarks.append({ .url = MUST(String::formatted("https://{}.example/", host)), .title = "db"_string, .folder = {}, .favicon_png = {} });
        for (size_t i = 0; i < 2; ++i)
            history->record_omnibox_engagement({ .input = "db"_string, .destination_kind = WebView::OmniboxDestinationKind::Search, .destination = "db tools"_string, .was_explicit = true });
        check_default("db"_string, "http://db/"sv);
        for (size_t i = 0; i < 4; ++i)
            history->record_visit(URL::Parser::basic_parse("http://xn--bro-hoaa/"sv).value(), {}, UnixDateTime::now(), WebView::HistoryVisitTransition::Omnibox);
        check_default("büro"_string, "büro"sv);
        history->record_visit(URL::Parser::basic_parse("http://xn--bro-hoa/"sv).value());
        check_default("büro"_string, "http://xn--bro-hoa/"sv);
    }

    auto whitespace_query_completed = false;
    {
        WebView::Autocomplete autocomplete { *app, WebView::IsPrivate::No };
        autocomplete.on_autocomplete_query_complete = [&](auto, auto const& suggestions, WebView::AutocompleteResultKind kind) {
            if (kind != WebView::AutocompleteResultKind::Final)
                return;
            VERIFY(suggestions.contains([](auto const& suggestion) {
                return suggestion.is_verbatim
                    && suggestion.text == "  spaced   query  "sv;
            }));
            autocomplete.cancel_pending_query();
            whitespace_query_completed = true;
        };
        autocomplete.query_autocomplete_engine(6, "  spaced   query  "_string);
        Core::EventLoop::current().spin_until([&]() { return whitespace_query_completed; });
    }

    auto about_query_completed = false;
    {
        WebView::Autocomplete autocomplete { *app, WebView::IsPrivate::No };
        autocomplete.on_autocomplete_query_complete = [&](auto, auto const& suggestions, WebView::AutocompleteResultKind kind) {
            if (kind != WebView::AutocompleteResultKind::Final)
                return;
            VERIFY(!suggestions.contains([](auto const& suggestion) {
                return suggestion.source == WebView::AutocompleteSuggestionSource::Search;
            }));
            VERIFY(suggestions.contains([](auto const& suggestion) {
                return suggestion.source == WebView::AutocompleteSuggestionSource::WebUI
                    && suggestion.text == "about:settings"sv;
            }));
            autocomplete.cancel_pending_query();
            about_query_completed = true;
        };
        autocomplete.query_autocomplete_engine(100, "about:set"_string);
        Core::EventLoop::current().spin_until([&]() { return about_query_completed; });
    }

    auto expect_internal_url_suggestion = [&](WebView::AutocompleteQueryID query_id, StringView input) {
        auto query_completed = false;
        WebView::Autocomplete autocomplete { *app, WebView::IsPrivate::No };
        autocomplete.on_autocomplete_query_complete = [&](auto, auto const& suggestions, WebView::AutocompleteResultKind kind) {
            if (kind != WebView::AutocompleteResultKind::Final)
                return;
            VERIFY(!suggestions.is_empty());
            VERIFY(suggestions.first().source == WebView::AutocompleteSuggestionSource::LiteralURL);
            VERIFY(suggestions.first().text == input);
            autocomplete.cancel_pending_query();
            query_completed = true;
        };

        auto pending_handler_queries = app->pending_external_url_handler_query_count();
        autocomplete.query_autocomplete_engine(query_id, MUST(String::from_utf8(input)));
        VERIFY(app->pending_external_url_handler_query_count() == pending_handler_queries);
        Core::EventLoop::current().spin_until([&]() { return query_completed; });
    };

    expect_internal_url_suggestion(106, "localhost:8080"sv);
    expect_internal_url_suggestion(107, "example.com:8080"sv);

    auto telephone_url_query_completed = false;
    {
        WebView::Autocomplete autocomplete { *app, WebView::IsPrivate::No };
        autocomplete.on_autocomplete_query_complete = [&](auto, auto const& suggestions, WebView::AutocompleteResultKind kind) {
            if (kind != WebView::AutocompleteResultKind::Final)
                return;
            VERIFY(!suggestions.is_empty());
            VERIFY(suggestions.first().source == WebView::AutocompleteSuggestionSource::LiteralURL);
            VERIFY(suggestions.first().text == "tel:123"sv);
            autocomplete.cancel_pending_query();
            telephone_url_query_completed = true;
        };
        autocomplete.query_autocomplete_engine(108, "tel:123"_string);
        VERIFY(app->pending_external_url_handler_query_count() == 1);
        VERIFY(app->pending_external_url_handler_query_scheme(0) == "tel"sv);
        app->complete_next_external_url_handler_query(true);
        Core::EventLoop::current().spin_until([&]() { return telephone_url_query_completed; });
    }

    // The app that handles the address stays where Return goes, even though a search for text with a space ranks high.
    auto spaced_telephone_url_query_completed = false;
    {
        WebView::Autocomplete autocomplete { *app, WebView::IsPrivate::No };
        autocomplete.on_autocomplete_query_complete = [&](auto, auto const& suggestions, WebView::AutocompleteResultKind kind) {
            if (kind != WebView::AutocompleteResultKind::Final)
                return;
            VERIFY(!suggestions.is_empty());
            VERIFY(suggestions.first().source == WebView::AutocompleteSuggestionSource::LiteralURL);
            VERIFY(suggestions.first().text == "tel:+1 555 1234"sv);
            VERIFY(suggestions.first().is_verbatim);
            VERIFY(suggestions.contains([](auto const& suggestion) {
                return suggestion.source == WebView::AutocompleteSuggestionSource::Search
                    && suggestion.text == "tel:+1 555 1234"sv
                    && !suggestion.is_verbatim
                    && !suggestion.can_be_automatically_selected;
            }));
            autocomplete.cancel_pending_query();
            spaced_telephone_url_query_completed = true;
        };
        autocomplete.query_autocomplete_engine(109, "tel:+1 555 1234"_string);
        VERIFY(app->pending_external_url_handler_query_count() == 1);
        VERIFY(app->pending_external_url_handler_query_scheme(0) == "tel"sv);
        app->complete_next_external_url_handler_query(true);
        Core::EventLoop::current().spin_until([&]() { return spaced_telephone_url_query_completed; });
    }

    auto external_url_local_query_completed = false;
    auto external_url_query_completed = false;
    {
        WebView::Autocomplete autocomplete { *app, WebView::IsPrivate::No };
        autocomplete.record_engagement({
            .input = "geo:23.4,12.4"_string,
            .destination_kind = WebView::OmniboxDestinationKind::URL,
            .destination = "https://ladybird.org/"_string,
            .was_explicit = true,
        });
        autocomplete.on_autocomplete_query_complete = [&](auto, auto const& suggestions, WebView::AutocompleteResultKind kind) {
            if (kind == WebView::AutocompleteResultKind::Intermediate
                && suggestions.contains([](auto const& suggestion) {
                       return suggestion.source == WebView::AutocompleteSuggestionSource::Adaptive
                           && suggestion.text == "https://ladybird.org/"sv;
                   })) {
                VERIFY(!suggestions.contains([](auto const& suggestion) {
                    return suggestion.source == WebView::AutocompleteSuggestionSource::LiteralURL;
                }));
                external_url_local_query_completed = true;
                return;
            }
            if (kind != WebView::AutocompleteResultKind::Final)
                return;
            VERIFY(!suggestions.is_empty());
            VERIFY(suggestions.first().source == WebView::AutocompleteSuggestionSource::LiteralURL);
            VERIFY(suggestions.first().text == "geo:23.4,12.4"sv);
            VERIFY(suggestions.contains([](auto const& suggestion) {
                return suggestion.source == WebView::AutocompleteSuggestionSource::Search
                    && suggestion.text == "geo:23.4,12.4"sv;
            }));
            autocomplete.cancel_pending_query();
            external_url_query_completed = true;
        };
        autocomplete.query_autocomplete_engine(101, "geo:23.4,12.4"_string);
        VERIFY(app->pending_external_url_handler_query_count() == 1);
        VERIFY(app->pending_external_url_handler_query_scheme(0) == "geo"sv);
        Core::EventLoop::current().spin_until([&]() { return external_url_local_query_completed; });
        app->complete_next_external_url_handler_query(true);
        Core::EventLoop::current().spin_until([&]() { return external_url_query_completed; });
    }

    auto unavailable_external_url_query_completed = false;
    {
        WebView::Autocomplete autocomplete { *app, WebView::IsPrivate::No };
        autocomplete.on_autocomplete_query_complete = [&](auto, auto const& suggestions, WebView::AutocompleteResultKind kind) {
            if (kind != WebView::AutocompleteResultKind::Final)
                return;
            VERIFY(!suggestions.is_empty());
            VERIFY(suggestions.first().source == WebView::AutocompleteSuggestionSource::Search);
            VERIFY(suggestions.first().text == "unknown:value"sv);
            VERIFY(!suggestions.contains([](auto const& suggestion) {
                return suggestion.source == WebView::AutocompleteSuggestionSource::LiteralURL;
            }));
            autocomplete.cancel_pending_query();
            unavailable_external_url_query_completed = true;
        };
        autocomplete.query_autocomplete_engine(102, "unknown:value"_string);
        VERIFY(app->pending_external_url_handler_query_count() == 1);
        VERIFY(app->pending_external_url_handler_query_scheme(0) == "unknown"sv);
        app->complete_next_external_url_handler_query(false);
        Core::EventLoop::current().spin_until([&]() { return unavailable_external_url_query_completed; });
    }

    auto replacement_query_completed = false;
    {
        WebView::Autocomplete autocomplete { *app, WebView::IsPrivate::No };
        autocomplete.on_autocomplete_query_complete = [&](auto query_id, auto const&, WebView::AutocompleteResultKind kind) {
            VERIFY(query_id != 103);
            if (query_id == 104 && kind == WebView::AutocompleteResultKind::Final) {
                autocomplete.cancel_pending_query();
                replacement_query_completed = true;
            }
        };
        autocomplete.query_autocomplete_engine(103, "geo:23.4,12.4"_string);
        VERIFY(app->pending_external_url_handler_query_count() == 1);
        autocomplete.query_autocomplete_engine(104, "replacement query"_string);
        app->complete_next_external_url_handler_query(true);
        Core::EventLoop::current().spin_until([&]() { return replacement_query_completed; });
    }

    {
        WebView::Autocomplete autocomplete { *app, WebView::IsPrivate::No };
        autocomplete.query_autocomplete_engine(105, "geo:23.4,12.4"_string);
        VERIFY(app->pending_external_url_handler_query_count() == 1);
    }
    app->complete_next_external_url_handler_query(true);

    // A closed loopback port makes the request fail fast and deterministically, with no real network.
    // Its on_finish synchronously delivers the final result. A data: URL cannot be used because the request
    // server's DNS path requires a host.
    WebView::Application::settings().apply_changes(R"({"searchEngine":{
        "custom": [{
            "name": "Test",
            "url": "http://127.0.0.1:47919/search?q=%s",
            "suggestionsUrl": "http://127.0.0.1:47919/suggest?q=%s"
        }],
        "engine": "Test",
        "suggestions": true
    }})"sv);

    WebView::Autocomplete autocomplete { *app, WebView::IsPrivate::No };
    auto request_completed = false;
    auto query_returned = false;
    autocomplete.on_autocomplete_query_complete = [&](auto, auto const&, WebView::AutocompleteResultKind kind) {
        if (kind != WebView::AutocompleteResultKind::Final)
            return;
        VERIFY(query_returned);
        autocomplete.cancel_pending_query();
        request_completed = true;
    };

    autocomplete.query_autocomplete_engine(7, "test"_string);
    query_returned = true;
    Core::EventLoop::current().spin_until([&]() { return request_completed; });

    outln("PASS: cancel_pending_query during query completion did not crash");

    // The remote rows for the previous text stay while the search engine has yet to answer for the new text, so that
    // the list does not shrink at every key press.
    {
        Vector<Function<void(WebView::AutocompleteHost::RemoteResponse)>> pending_requests;
        app->on_fetch_remote_suggestions = [&](auto on_response) { pending_requests.append(move(on_response)); };

        WebView::Autocomplete remote_autocomplete { *app, WebView::IsPrivate::No };
        Vector<String> remote_rows;
        size_t deliveries = 0;
        auto last_kind = WebView::AutocompleteResultKind::Intermediate;
        remote_autocomplete.on_autocomplete_query_complete = [&](auto, auto const& suggestions, WebView::AutocompleteResultKind kind) {
            remote_rows.clear();
            for (auto const& suggestion : suggestions) {
                if (suggestion.source == WebView::AutocompleteSuggestionSource::Search && !suggestion.is_verbatim)
                    remote_rows.append(suggestion.text);
            }
            last_kind = kind;
            ++deliveries;
        };
        auto query = [&](WebView::AutocompleteQueryID query_id, StringView text) {
            deliveries = 0;
            last_kind = WebView::AutocompleteResultKind::Intermediate;
            remote_autocomplete.query_autocomplete_engine(query_id, MUST(String::from_utf8(text)));
        };
        auto wait_for_request = [&] {
            Core::EventLoop::current().spin_until([&]() { return !pending_requests.is_empty(); });
        };
        auto answer = [&](StringView body) {
            pending_requests.take_first()({
                .had_network_error = false,
                .response_code = 200,
                .content_type = "application/json"sv,
                .body = MUST(ByteBuffer::copy(body.bytes())),
            });
        };
        auto fail_request = [&] {
            pending_requests.take_first()({ .had_network_error = true, .response_code = {}, .content_type = {}, .body = {} });
        };
        // NB: The rows are final once the local ones have arrived too.
        auto wait_for_final_rows = [&] {
            Core::EventLoop::current().spin_until([&]() { return last_kind == WebView::AutocompleteResultKind::Final; });
        };

        query(200, "gi"sv);
        wait_for_request();
        answer(R"(["gi",["gina","gift"]])"sv);
        wait_for_final_rows();
        VERIFY(remote_rows == Vector<String> { "gina"_string, "gift"_string });

        // Neither row starts with the new text, and both stay until the answer for it.
        query(201, "git"sv);
        Core::EventLoop::current().spin_until([&]() { return deliveries > 0; });
        VERIFY(last_kind == WebView::AutocompleteResultKind::Intermediate);
        VERIFY(remote_rows == Vector<String> { "gina"_string, "gift"_string });
        wait_for_request();
        answer(R"(["git",["github","gitlab"]])"sv);
        wait_for_final_rows();
        VERIFY(remote_rows == Vector<String> { "github"_string, "gitlab"_string });

        // Without an answer, only the rows that still start with the text stay.
        query(202, "gith"sv);
        wait_for_request();
        VERIFY(remote_rows == Vector<String> { "github"_string, "gitlab"_string });
        fail_request();
        wait_for_final_rows();
        VERIFY(remote_rows == Vector<String> { "github"_string });

        // A row that does not start with the new text cannot stand in for the answer, so the final rows are without it.
        query(203, "gitx"sv);
        wait_for_request();
        VERIFY(remote_rows == Vector<String> { "github"_string });
        VERIFY(last_kind == WebView::AutocompleteResultKind::Intermediate);
        wait_for_final_rows();
        VERIFY(remote_rows.is_empty());

        // A late answer makes new final rows.
        answer(R"(["gitx",["gitxyz"]])"sv);
        wait_for_final_rows();
        VERIFY(remote_rows == Vector<String> { "gitxyz"_string });

        // Rows that all start with the new text stand in for the answer in the final rows.
        query(204, "git"sv);
        wait_for_request();
        VERIFY(last_kind == WebView::AutocompleteResultKind::Intermediate);
        wait_for_final_rows();
        VERIFY(remote_rows == Vector<String> { "gitxyz"_string });
        answer(R"(["git",["github","gitlab"]])"sv);
        wait_for_final_rows();
        VERIFY(remote_rows == Vector<String> { "github"_string, "gitlab"_string });

        remote_autocomplete.cancel_pending_query();
        app->on_fetch_remote_suggestions = nullptr;
        outln("PASS: remote suggestions for the previous text stay until the ones for the new text arrive");
    }

    // A service without a history database of its own leaves extension searches to the store of the UI.
    {
        auto search_completed = false;
        app->autocomplete_service().search_history({ .text = "lady"_string, .visited_since_in_milliseconds = 0, .visited_until_in_milliseconds = 0, .max_results = 10 }, [&](auto entries) {
            VERIFY(!entries.has_value());
            search_completed = true;
        });
        Core::EventLoop::current().spin_until([&]() { return search_completed; });
        outln("PASS: a service without a history database does not answer history searches");
    }
}
