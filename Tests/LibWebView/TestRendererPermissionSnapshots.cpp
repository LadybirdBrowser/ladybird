/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "HeadlessTest.h"
#include "PageServer.h"
#include <AK/Random.h>
#include <LibTest/TestCase.h>
#include <LibURL/Parser.h>
#include <LibWebCommon/HTML/HistoryOperation.h>
#include <LibWebView/CanonicalDocument.h>
#include <LibWebView/CanonicalEnvironmentSettingsObject.h>
#include <LibWebView/CanonicalTraversable.h>
#include <LibWebView/CanonicalWindow.h>
#include <LibWebView/HeadlessWebView.h>
#include <LibWebView/WebContentClient.h>
#include <LibWebView/WebContentPage.h>

namespace {

WebContentClientStub& stub_of(WebView::WebContentPage& page)
{
    return static_cast<WebContentClientStub&>(page.client());
}

Web::HTML::EnvironmentId environment_of(WebView::CanonicalDocument const& document)
{
    return document.relevant_global_object().relevant_settings_object().id();
}

Test::PageResponse respond_with_page(StringView)
{
    return { .body = "<!DOCTYPE html><title>loaded</title>"sv };
}

Utf16String new_navigation_id()
{
    auto uuid = generate_random_uuid();
    return Utf16String::from_utf8_without_validation(uuid.bytes());
}

NonnullOwnPtr<WebView::HeadlessWebView> load(Test::PageServer const& server, StringView host)
{
    auto view = Test::create_view();
    Utf16String title;
    view->on_title_change = [&](Utf16String const& new_title) { title = new_title; };
    view->load_from_browser_ui(server.url(host, "/"sv));
    VERIFY(Test::spin_until([&] { return title == "loaded"sv; }));
    view->on_title_change = nullptr;
    return view;
}

}

// A page learns the permissions of the top-level origin that the Hub holds for an environment it hosts.
TEST_CASE(permission_snapshot_is_of_a_hosted_environment)
{
    Test::HeadlessTestEnvironment environment { "TestRendererPermissionSnapshots"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    Test::PageServer server { respond_with_page };

    auto view = load(server, "localhost"sv);
    auto other_view = load(server, "127.0.0.1"sv);
    auto& page = view->page();
    VERIFY(&page.client() != &other_view->page().client());

    auto const& document = view->traversable().active_document();
    auto const& other_document = other_view->traversable().active_document();
    auto site = document.top_level_origin().release_value();
    auto other_site = other_document.top_level_origin().release_value();
    auto knows_permissions_of = [&](URL::Origin const& origin) { return page.client().permission_origins().contains_slow(origin); };
    VERIFY(!knows_permissions_of(site) && !knows_permissions_of(other_site));

    // The page names an environment that only another process hosts.
    (void)stub_of(page).did_request_permission_snapshot(page.id(), environment_of(other_document));
    EXPECT(!knows_permissions_of(other_site));

    (void)stub_of(page).did_request_permission_snapshot(page.id(), environment_of(document));
    EXPECT(knows_permissions_of(site));
    EXPECT(!knows_permissions_of(other_site));
    EXPECT(page.client().is_open());
}

// A document the Hub holds as awaiting activation learns the permissions of its top-level origin.
TEST_CASE(permission_snapshot_is_of_a_document_awaiting_activation)
{
    Test::HeadlessTestEnvironment environment { "TestRendererPermissionSnapshotsAwaitingActivation"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    Test::PageServer server { respond_with_page };

    auto view = load(server, "localhost"sv);
    auto& page = view->page();
    auto& stub = stub_of(page);
    auto& traversable = view->traversable();
    auto const& active_document = traversable.active_document();
    auto site = active_document.top_level_origin().release_value();

    auto navigation_id = new_navigation_id();
    stub.did_request_navigation_start(page.id(), traversable.id(), URL::Parser::basic_parse("javascript:void(0)"sv).release_value(), navigation_id, {});
    auto navigation = traversable.navigation_with_id(navigation_id);
    VERIFY(navigation);

    Web::JavaScriptURLHistoryEntry history_entry {
        .initiator_origin = active_document.origin(),
        .entry_to_replace = traversable.active_session_history_entry()->identity(),
        .document_state_id = Test::next_renderer_allocated_id(page.client()),
        .navigation_api_key = new_navigation_id(),
        .navigation_api_id = new_navigation_id(),
        .directive_state_id = Test::next_renderer_allocated_id(page.client()),
    };
    auto document_id = Test::next_renderer_allocated_id(page.client());
    stub.request_history_operation(page.id(), Test::next_renderer_allocated_id(page.client()),
        Web::FinalizeCrossDocumentNavigationHistoryOperationParameters {
            .navigable_id = traversable.id(),
            .javascript_url_history_entry = move(history_entry),
            .navigation_id = navigation_id,
            .user_involvement = Web::HTML::UserNavigationInvolvement::None,
            .environment_id = {},
            .document_id = document_id,
        });

    VERIFY(navigation->history_entry);
    auto& document = *navigation->history_entry->document_state->populated_document;
    VERIFY(document.id() == document_id);
    document.set_host(page);
    VERIFY(&traversable.active_document() != &document);
    VERIFY(environment_of(document) != environment_of(traversable.active_document()));
    VERIFY(!page.client().permission_origins().contains_slow(site));

    (void)stub.did_request_permission_snapshot(page.id(), environment_of(document));
    EXPECT(page.client().permission_origins().contains_slow(site));
    EXPECT(page.client().is_open());
}
