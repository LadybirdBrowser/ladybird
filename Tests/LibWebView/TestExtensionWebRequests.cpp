/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "HeadlessTest.h"
#include <AK/RefCounted.h>
#include <LibCore/Directory.h>
#include <LibCore/File.h>
#include <LibCore/System.h>
#include <LibTest/TestCase.h>
#include <LibURL/Parser.h>
#include <LibWebView/Application.h>
#include <LibWebView/CanonicalBrowsingContext.h>
#include <LibWebView/CanonicalDocument.h>
#include <LibWebView/CanonicalNavigation.h>
#include <LibWebView/CanonicalSessionHistoryEntry.h>
#include <LibWebView/CanonicalTraversable.h>
#include <LibWebView/Extension.h>
#include <LibWebView/ExtensionBackgroundPage.h>
#include <LibWebView/ExtensionRegistry.h>
#include <LibWebView/ExtensionWebRequests.h>
#include <LibWebView/HeadlessWebView.h>
#include <LibWebView/WebContentClient.h>
#include <LibWebView/WebContentPage.h>
#include <signal.h>

namespace {

struct CallbackLifetime : public RefCounted<CallbackLifetime> {
    explicit CallbackLifetime(bool& has_ended)
        : has_ended(has_ended)
    {
    }
    ~CallbackLifetime() { has_ended = true; }

    bool& has_ended;
};

// An extension that cancels the requests for URLs that match the pattern, and a tab with a navigation whose document
// isn't active yet.
struct DocumentToCommit {
    explicit DocumentToCommit(StringView url_pattern = "<all_urls>"sv)
    {
        auto directory = ByteString::formatted("{}/extension", environment.directory());
        MUST(Core::Directory::create(directory, Core::Directory::CreateDirectories::Yes));
        auto write_file = [&](StringView name, StringView contents) {
            auto file = MUST(Core::File::open(ByteString::formatted("{}/{}", directory, name), Core::File::OpenMode::Write));
            MUST(file->write_until_depleted(contents.bytes()));
        };
        write_file("manifest.json"sv, R"({ "manifest_version": 2, "name": "Test", "version": "1.0", "permissions": ["webRequest", "webRequestBlocking", "<all_urls>"], "background": { "scripts": ["background.js"] } })"sv);
        write_file("background.js"sv, ByteString::formatted(R"(browser.webRequest.onBeforeRequest.addListener(() => ({{ cancel: true }}), {{ urls: ["{}"] }}, ["blocking"]);)", url_pattern));
        extension = MUST(app->load_extension(directory));
        VERIFY(Test::spin_until([&] { return WebView::ExtensionWebRequests::observed_events(WebView::IsPrivate::No).before_request; }));

        view = Test::create_view();
        document = WebView::CanonicalBrowsingContext::create_a_new_top_level_browsing_context_and_document({ 1, 1'000'000 }).document;
        document->set_host(view->page());
        document_state = WebView::CanonicalDocumentState::create({});
        view->traversable().set_ongoing_navigation({
            .url = URL::about_blank(),
            .navigation_id = navigation_id,
            .state = WebView::CanonicalNavigation::EvaluatingJavaScriptURL { { .document_id = document->id(), .target_snapshot_params = {} } },
            .page = view->page(),
            .history_entry = WebView::CanonicalSessionHistoryEntry::create(*document_state),
        });
        view->traversable().populate_document(*document_state, *document);
    }

    // NB: The environment drops the tasks that are still queued, and the release of held events would then count as
    //     scheduled for the rest of the process. So the extension goes away first, and the tasks run.
    ~DocumentToCommit()
    {
        view = nullptr;
        MUST(app->unload_extension(extension->id()));
        IGNORE_USE_IN_ESCAPING_LAMBDA bool tasks_ran = false;
        Core::deferred_invoke([&] { tasks_ran = true; });
        EXPECT(Test::spin_until([&] { return tasks_ran; }));
    }

    // Puts the extension in the state of a browser start: Its background page hasn't added the listener of the last
    // session again, so requests wait for that, too.
    void replace_listener_with_one_of_the_last_session()
    {
        auto& registry = WebView::Application::extension_registry();
        WebView::WebContentPage::for_each_extension_document(*extension, [&](WebView::WebContentPage&, Web::HTML::CrossProcessId document_id) { registry.record_blocking_web_request_listeners(*extension, document_id); });
        registry.prime_web_request_listeners(*extension, WebView::ExtensionRegistry::OnlyThoseOfProxies::No);
        extension->retain_documents({});
        VERIFY(extension->web_request_holds_at_start("onBeforeRequest"sv, URL::Parser::basic_parse("https://ladybird.org/"sv).release_value(), "script"sv, WebView::IsPrivate::No));
    }

    void send_request_of(Web::HTML::CrossProcessId document_id)
    {
        may_load = {};
        has_ended = false;
        WebView::ExtensionWebRequest request;
        request.url = URL::Parser::basic_parse("https://ladybird.org/"sv).release_value();
        request.method = "GET"sv;
        request.resource_type = "script"sv;
        request.document_id = document_id;
        WebView::ExtensionWebRequests::will_load_extension_resource(move(request), WebView::ResourceRequesterID { 1'000'000 }, [this, callback_lifetime = make_ref_counted<CallbackLifetime>(has_ended)](bool result) { may_load = result; });
    }

    // Whether a request that waits for nothing but the listener was decided, while the one before it wasn't.
    void expect_request_waits()
    {
        Optional<bool> other_may_load;
        WebView::ExtensionWebRequest request;
        request.url = URL::Parser::basic_parse("https://ladybird.org/other"sv).release_value();
        request.method = "GET"sv;
        request.resource_type = "script"sv;
        WebView::ExtensionWebRequests::will_load_extension_resource(move(request), WebView::ResourceRequesterID { 1'000'001 }, [&](bool result) { other_may_load = result; });
        EXPECT(Test::spin_until([&] { return other_may_load.has_value(); }));
        EXPECT(!may_load.has_value());
        EXPECT(!has_ended);
    }

    void expect_listener_decides()
    {
        EXPECT(Test::spin_until([&] { return may_load.has_value(); }));
        EXPECT_EQ(may_load, false);
    }

    // NB: The listener would have canceled the request.
    void expect_request_ends_without_listener()
    {
        EXPECT(Test::spin_until([&] { return has_ended; }));
        EXPECT(!may_load.has_value());
    }

    static NonnullOwnPtr<Test::HeadlessApplication> create_application(Test::HeadlessTestEnvironment& environment)
    {
        return MUST(environment.create_application());
    }

    Optional<bool> may_load;
    bool has_ended { false };
    Test::HeadlessTestEnvironment environment { "TestExtensionWebRequests"sv };
    NonnullOwnPtr<Test::HeadlessApplication> app { create_application(environment) };
    RefPtr<WebView::Extension> extension;
    OwnPtr<WebView::HeadlessWebView> view;
    RefPtr<WebView::CanonicalDocument> document;
    RefPtr<WebView::CanonicalDocumentState> document_state;
    Utf16String navigation_id { "navigation"_utf16 };
};

}

TEST_CASE(request_of_the_active_document_does_not_wait_for_the_document_that_replaces_it)
{
    DocumentToCommit test;
    test.send_request_of(test.view->traversable().active_document().id());
    test.expect_listener_decides();
    EXPECT(test.document_state->populated_document);
}

TEST_CASE(request_that_no_listener_matches_does_not_wait_for_its_document)
{
    DocumentToCommit test { "https://example.com/*"sv };
    test.send_request_of(test.document->id());
    EXPECT(Test::spin_until([&] { return test.may_load.has_value(); }));
    EXPECT_EQ(test.may_load, true);
    EXPECT(test.document_state->populated_document);
}

TEST_CASE(listener_is_not_told_of_a_request_of_a_document_whose_navigation_is_canceled)
{
    DocumentToCommit test;
    test.send_request_of(test.document->id());
    test.expect_request_waits();

    test.view->traversable().did_cancel_navigation(test.navigation_id);
    test.expect_request_ends_without_listener();
}

TEST_CASE(request_at_browser_start_ends_with_the_canceled_navigation_of_its_document)
{
    DocumentToCommit test;
    test.replace_listener_with_one_of_the_last_session();
    test.send_request_of(test.document->id());

    test.view->traversable().did_cancel_navigation(test.navigation_id);
    test.expect_request_ends_without_listener();
}

TEST_CASE(listener_is_not_told_of_a_request_of_a_document_whose_tab_closes)
{
    DocumentToCommit test;
    test.send_request_of(test.document->id());
    test.expect_request_waits();

    test.view = nullptr;
    test.expect_request_ends_without_listener();
}

TEST_CASE(listener_is_not_told_of_a_request_of_a_document_whose_process_crashes)
{
    DocumentToCommit test;
    test.send_request_of(test.document->id());
    test.expect_request_waits();

    MUST(Core::System::kill(test.view->page().client().pid(), SIGKILL));
    test.expect_request_ends_without_listener();
}
