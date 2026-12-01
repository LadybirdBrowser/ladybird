/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "HeadlessTest.h"
#include <AK/LexicalPath.h>
#include <AK/Random.h>
#include <LibGfx/SystemTheme.h>
#include <LibTest/TestCase.h>
#include <LibURL/Parser.h>
#include <LibWebCommon/HTML/NavigationPopulationRequest.h>
#include <LibWebCommon/Page/NavigationTarget.h>
#include <LibWebView/Application.h>
#include <LibWebView/CanonicalDocument.h>
#include <LibWebView/CanonicalEnvironmentSettingsObject.h>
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
            .navigable_target_name = {},
            .source_snapshot_params = move(source_snapshot_params),
            .target_snapshot_params = {},
            .csp_navigation_type = Web::ContentSecurityPolicy::Directives::NavigationType::Other,
            .history_handling = Web::Bindings::NavigationHistoryBehavior::Replace,
            .user_involvement = Web::HTML::UserNavigationInvolvement::None,
            .navigation_id = navigation_id,
            .classic_history_api_state = {},
            .navigation_api_state = {},
            .navigation_api_key = {},
            .navigation_api_id = {},
            .directive_state_id = {},
            .directive_state_value = {},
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
        .navigable_target_name = {},
        .source_snapshot_params = move(source_snapshot_params),
        .target_snapshot_params = {},
        .csp_navigation_type = Web::ContentSecurityPolicy::Directives::NavigationType::Other,
        .history_handling = Web::Bindings::NavigationHistoryBehavior::Replace,
        .user_involvement = Web::HTML::UserNavigationInvolvement::None,
        .navigation_id = navigation_id,
        .classic_history_api_state = {},
        .navigation_api_state = {},
        .navigation_api_key = {},
        .navigation_api_id = {},
        .directive_state_id = {},
        .directive_state_value = {},
    };
    stub.did_request_navigation_start(page_id, traversable.id(), Web::NavigationTarget::TopLevel, url, navigation_id, move(request));

    auto navigation = traversable.navigation_with_id(navigation_id);
    VERIFY(navigation);
    auto const* checking = navigation->state.get_pointer<WebView::CanonicalNavigation::CheckingIfUnloadingIsCanceled>();
    VERIFY(checking);
    VERIFY(checking->start_request.source_snapshot_params.allows_downloading);

    outln("PASS: renderers cannot say whether a navigation's source allows downloading");
}
