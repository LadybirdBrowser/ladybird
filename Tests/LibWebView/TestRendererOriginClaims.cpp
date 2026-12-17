/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "HeadlessTest.h"
#include <AK/LexicalPath.h>
#include <AK/Random.h>
#include <LibCore/EventLoop.h>
#include <LibGfx/SystemTheme.h>
#include <LibTest/TestCase.h>
#include <LibURL/Parser.h>
#include <LibWebCommon/HTML/NavigationPopulationRequest.h>
#include <LibWebCommon/Page/NavigationTarget.h>
#include <LibWebView/Application.h>
#include <LibWebView/CanonicalBrowsingContext.h>
#include <LibWebView/CanonicalBrowsingContextGroup.h>
#include <LibWebView/CanonicalDocument.h>
#include <LibWebView/CanonicalEnvironmentSettingsObject.h>
#include <LibWebView/CanonicalSessionHistoryEntry.h>
#include <LibWebView/CanonicalTraversable.h>
#include <LibWebView/CanonicalWindow.h>
#include <LibWebView/HeadlessWebView.h>
#include <LibWebView/Utilities.h>
#include <LibWebView/WebContentClient.h>
#include <LibWebView/WebContentPage.h>

namespace {

// Neither WebDriver nor the test harness drives this application, so its renderers get no HTTP-like cookie access.
class TestApplication : public Test::HeadlessApplication {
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
        web_content_options.is_test_mode = WebView::IsTestMode::No;
    }
};

Web::HTML::NavigationSourceSnapshot source_snapshot_of(WebView::CanonicalDocument const& document)
{
    auto source_snapshot_params = Web::HTML::create_navigation_source_snapshot_without_a_source_document();
    source_snapshot_params.fetch_client = Web::HTML::SerializedEnvironmentSettingsObject {
        .id = document.relevant_global_object().relevant_settings_object().id(),
        .environment = { .creation_url = URL::about_blank(), .top_level_creation_url = URL::about_blank(), .top_level_origin = document.origin() },
        .api_base_url = URL::about_blank(),
        .origin = document.origin(),
        .has_cross_site_ancestor = false,
        .is_part_of_the_browser = false,
        .policy_container = {},
        .cross_origin_isolated_capability = Web::HTML::CanUseCrossOriginIsolatedAPIs::No,
        .prohibits_mixed_security_contexts = Web::MixedContent::ProhibitsMixedSecurityContexts::DoesNotRestrictMixedSecurityContexts,
        .agent_cluster_id = {},
        .agent_cluster_cross_origin_isolation_mode = Web::HTML::CrossOriginIsolationMode::None,
        .time_origin = 0,
        .global = Web::HTML::SerializedWindow {
            .associated_document = { .url = URL::about_blank(), .site_for_cookies = document.origin(), .relevant_settings_object_is_secure_context = false, .relevant_settings_object_policy_container = {} },
            .navigable_is_top_level = true,
        },
    };
    return source_snapshot_params;
}

}

// A navigation's initiator origin is its source document's origin. The UI process holds every document's origin, and
// a renderer names a source document for every navigation it starts, so a navigation takes its source document's origin
// whatever origin the renderer claims, and a navigation that names no source document is refused.

TEST_CASE(renderer_origin_claims)
{
    Test::HeadlessTestEnvironment environment { "TestRendererOriginClaims"sv };

    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());

    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));

    auto view = WebView::HeadlessWebView::create(theme, { 800, 600 });
    auto& stub = static_cast<WebContentClientStub&>(view->page().client());
    auto page_id = view->page().id();
    auto& traversable = view->traversable();

    auto start_navigation = [&](URL::Origin initiator_origin, Web::HTML::NavigationSourceSnapshot source_snapshot_params = Web::HTML::create_navigation_source_snapshot_without_a_source_document(), URL::URL url = URL::about_blank()) {
        auto uuid = generate_random_uuid();
        auto navigation_id = Utf16String::from_utf8_without_validation(uuid.bytes());
        Web::HTML::NavigationStartRequest request {
            .navigable_id = traversable.id(),
            .url = url,
            .document_resource = {},
            .request_referrer = Web::Fetch::Infrastructure::RequestReferrer::Client,
            .request_referrer_policy = Web::ReferrerPolicy::ReferrerPolicy::EmptyString,
            .initiator_origin = move(initiator_origin),
            .initiator_base_url = {},
            .source_snapshot_params = move(source_snapshot_params),
            .target_snapshot_params = {},
            .csp_navigation_type = Web::ContentSecurityPolicy::Directives::NavigationType::Other,
            .history_handling = Web::HTML::HistoryHandlingBehavior::Replace,
            .user_involvement = Web::HTML::UserNavigationInvolvement::None,
            .navigation_id = navigation_id,
        };
        stub.did_request_navigation_start(page_id, traversable.id(), Web::NavigationTarget::TopLevel, url, navigation_id, move(request));
        return traversable.navigation_with_id(navigation_id);
    };

    // An about:blank document takes its initiator origin, so a victim's would give the renderer a document of its origin.
    auto victim_origin = URL::Parser::basic_parse("https://victim.example/"sv)->origin();
    VERIFY(!start_navigation(victim_origin));

    // So would the origin of a document the UI process already holds.
    VERIFY(!start_navigation(traversable.active_document().origin()));

    // A navigation without a source document is one from the browser's UI, which the renderer does not start.
    VERIFY(!start_navigation(URL::Origin::create_opaque()));

    // A navigation that names its source document starts as that document's origin, not the one the renderer claims.
    auto const& document = traversable.active_document();
    auto navigation = start_navigation(victim_origin, source_snapshot_of(document), URL::Parser::basic_parse("http://a.test/"sv).release_value());
    VERIFY(navigation);
    auto const* checking = navigation->state.get_pointer<WebView::CanonicalNavigation::CheckingIfUnloadingIsCanceled>();
    VERIFY(checking);
    VERIFY(checking->start_request.initiator_origin == document.origin());

    outln("PASS: renderers cannot start a navigation as another origin");
}

TEST_CASE(renderer_download_permission_claims)
{
    Test::HeadlessTestEnvironment environment { "TestRendererDownloadPermissionClaims"sv };

    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());

    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));

    auto view = WebView::HeadlessWebView::create(theme, { 800, 600 });
    auto& stub = static_cast<WebContentClientStub&>(view->page().client());
    auto page_id = view->page().id();
    auto& traversable = view->traversable();
    auto const& document = traversable.active_document();
    VERIFY(document.allows_downloading());

    auto source_snapshot_params = source_snapshot_of(document);
    source_snapshot_params.allows_downloading = false;

    auto uuid = generate_random_uuid();
    auto navigation_id = Utf16String::from_utf8_without_validation(uuid.bytes());
    auto url = URL::Parser::basic_parse("http://a.test/"sv).release_value();
    Web::HTML::NavigationStartRequest request {
        .navigable_id = traversable.id(),
        .url = url,
        .document_resource = {},
        .request_referrer = Web::Fetch::Infrastructure::RequestReferrer::Client,
        .request_referrer_policy = Web::ReferrerPolicy::ReferrerPolicy::EmptyString,
        .initiator_origin = document.origin(),
        .initiator_base_url = {},
        .source_snapshot_params = move(source_snapshot_params),
        .target_snapshot_params = {},
        .csp_navigation_type = Web::ContentSecurityPolicy::Directives::NavigationType::Other,
        .history_handling = Web::HTML::HistoryHandlingBehavior::Replace,
        .user_involvement = Web::HTML::UserNavigationInvolvement::None,
        .navigation_id = navigation_id,
    };
    stub.did_request_navigation_start(page_id, traversable.id(), Web::NavigationTarget::TopLevel, url, navigation_id, move(request));

    auto navigation = traversable.navigation_with_id(navigation_id);
    VERIFY(navigation);
    auto const* checking = navigation->state.get_pointer<WebView::CanonicalNavigation::CheckingIfUnloadingIsCanceled>();
    VERIFY(checking);
    VERIFY(checking->start_request.source_snapshot_params.allows_downloading);

    outln("PASS: renderers cannot say whether a navigation's source allows downloading");
}

TEST_CASE(renderer_document_domain_reports)
{
    using Web::HTML::CrossOriginIsolationMode;
    using Web::HTML::SandboxingFlagSet;

    Test::HeadlessTestEnvironment environment { "TestRendererDocumentDomainReports"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());
    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));
    auto view = WebView::HeadlessWebView::create(move(theme), { 800, 600 });
    auto& traversable = view->traversable();
    auto& page = view->page();
    WebContentClientPageStub& reporter = page;
    auto other_page = TRY_OR_FAIL(traversable.obtain_page_to_host_traversable(nullptr));
    VERIFY(&other_page->client() != &page.client());

    auto initial_entry = traversable.active_session_history_entry();
    auto& context = traversable.active_browsing_context();
    auto url = URL::Parser::basic_parse("https://a.example.com/"sv).release_value();
    Web::HTML::CrossProcessIdAllocator ids { .namespace_id = 0xfeed0000 };
    auto host_document = [&](SandboxingFlagSet flags = {}, bool origin_keyed = false, CrossOriginIsolationMode isolation = CrossOriginIsolationMode::None) {
        auto agent = WebView::CanonicalSimilarOriginWindowAgent::create(isolation, origin_keyed);
        auto window = WebView::CanonicalWindow::create(move(agent));
        window->set_up_a_window_environment_settings_object({}, url);
        auto document = WebView::CanonicalDocument::create(ids.allocate(), url, url.origin(), context, move(window), flags, WebView::CanonicalDocument::IsInitialAboutBlank::No);
        document->set_host(page);
        traversable.set_active_session_history_entry(WebView::CanonicalSessionHistoryEntry::create(WebView::CanonicalDocumentState::create(ids.allocate(), document)));
        return document;
    };

    auto sandboxed = host_document(SandboxingFlagSet::SandboxedDocumentDomain);
    reporter.did_set_document_domain(sandboxed->id(), "example.com"_utf16);
    EXPECT(!sandboxed->origin().domain().has_value());

    auto origin_keyed = host_document({}, true);
    reporter.did_set_document_domain(origin_keyed->id(), "example.com"_utf16);
    EXPECT(!origin_keyed->origin().domain().has_value());

    auto isolated = host_document({}, false, CrossOriginIsolationMode::Concrete);
    reporter.did_set_document_domain(isolated->id(), "example.com"_utf16);
    EXPECT(!isolated->origin().domain().has_value());

    auto opaque = host_document();
    auto opaque_origin = URL::Origin::create_opaque();
    opaque->set_origin_for_testing(opaque_origin);
    reporter.did_set_document_domain(opaque->id(), "example.com"_utf16);
    EXPECT(opaque->origin().is_same_origin(opaque_origin));

    auto reported_domain = [&](WebContentClientPageStub& sender, Utf16String domain) {
        auto document = host_document();
        sender.did_set_document_domain(document->id(), move(domain));
        return document->origin().domain();
    };
    EXPECT(!reported_domain(*other_page, "example.com"_utf16).has_value());
    EXPECT(!reported_domain(reporter, "other.com"_utf16).has_value());
    EXPECT(!reported_domain(reporter, "b.example.com"_utf16).has_value());
    EXPECT(!reported_domain(reporter, "com"_utf16).has_value());
    EXPECT(!reported_domain(reporter, "invalid host"_utf16).has_value());
    EXPECT(reported_domain(reporter, "a.example.com"_utf16) == URL::Host { "a.example.com"_string });

    auto document = host_document();
    auto child = WebView::CanonicalBrowsingContext::create_a_new_browsing_context_and_document(document.ptr(), Web::HTML::ReplicatedContainerState {}, *context.group(), ids.allocate(), {}).document;
    reporter.did_set_document_domain(document->id(), "example.com"_utf16);
    EXPECT(document->origin().domain() == URL::Host { "example.com"_string });
    EXPECT(child->origin().domain() == URL::Host { "example.com"_string });

    reporter.did_set_document_domain(document->id(), "a.example.com"_utf16);
    EXPECT(document->origin().domain() == URL::Host { "example.com"_string });

    traversable.set_active_session_history_entry(move(initial_entry));
    traversable.release_page_if_unused(other_page);
    Core::EventLoop::current().spin_until([&] { return !other_page->detached_close_pending(); });
}
