/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "HeadlessTest.h"
#include <AK/LexicalPath.h>
#include <LibCore/EventLoop.h>
#include <LibGfx/SystemTheme.h>
#include <LibTest/TestCase.h>
#include <LibWebView/CanonicalBrowsingContext.h>
#include <LibWebView/CanonicalDocument.h>
#include <LibWebView/CanonicalEnvironmentSettingsObject.h>
#include <LibWebView/CanonicalNavigable.h>
#include <LibWebView/CanonicalSessionHistoryEntry.h>
#include <LibWebView/CanonicalTraversable.h>
#include <LibWebView/CanonicalWindow.h>
#include <LibWebView/HeadlessWebView.h>
#include <LibWebView/Utilities.h>
#include <LibWebView/WebContentPage.h>

static Web::HTML::EnvironmentId const& environment_id_of(WebView::CanonicalDocument const& document)
{
    return document.relevant_global_object().relevant_settings_object().id();
}

// A page standing in for a lost document hosts its navigable, but not the document, whose environment none of the
// page's lookups finds. A document populated for the page to host is one that they find.
TEST_CASE(page_standing_in_for_a_lost_document)
{
    Test::HeadlessTestEnvironment environment { "TestLostDocumentHosting"sv };
    auto app = TRY_OR_FAIL(environment.create_application());

    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));
    auto view = WebView::HeadlessWebView::create(move(theme), { 800, 600 });
    auto& page = view->page();
    auto& traversable = view->traversable();

    bool loaded = false;
    view->on_load_finish = [&](auto const&) { loaded = true; };
    view->load_html("<!DOCTYPE html><iframe srcdoc=\"<!DOCTYPE html>\"></iframe>"sv);
    WebView::CanonicalNavigable* iframe = nullptr;
    Core::EventLoop::current().spin_until([&] {
        traversable.for_each_in_subtree([&](WebView::CanonicalNavigable& navigable) {
            iframe = &navigable;
            return IterationDecision::Break;
        });
        return loaded && iframe && page.hosts_active_document_of(*iframe);
    });
    auto lost_environment_id = environment_id_of(iframe->active_document());
    EXPECT(page.hosted_environment(lost_environment_id).has_value());

    // A crashed process leaves this, with the page of the iframe's container standing in for the lost document.
    iframe->did_lose_active_document();
    EXPECT(traversable.hosts(*iframe, page));
    EXPECT(!page.hosted_environment(lost_environment_id).has_value());

    // A history job populates a document for the page to host, which it has not activated yet.
    auto populated_document = WebView::CanonicalBrowsingContext::create_a_new_top_level_browsing_context_and_document({}).document;
    populated_document->set_host(page);
    iframe->populate_document(WebView::CanonicalDocumentState::create({}), populated_document);
    EXPECT(page.hosted_environment(environment_id_of(*populated_document)).has_value());
}
