/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "HeadlessTest.h"
#include "PageServer.h"
#include <AK/LexicalPath.h>
#include <AK/Random.h>
#include <LibCore/AnonymousBuffer.h>
#include <LibCore/EventLoop.h>
#include <LibCore/File.h>
#include <LibCore/Timer.h>
#include <LibGfx/SystemTheme.h>
#include <LibTest/TestCase.h>
#include <LibURL/Parser.h>
#include <LibWebCommon/FileAPI/SerializedBlobURLEntry.h>
#include <LibWebCommon/HTML/HistoryOperation.h>
#include <LibWebCommon/HTML/NavigationPopulationRequest.h>
#include <LibWebView/Application.h>
#include <LibWebView/BlobURLStore.h>
#include <LibWebView/BrowsingSession.h>
#include <LibWebView/CanonicalDocument.h>
#include <LibWebView/CanonicalEnvironmentSettingsObject.h>
#include <LibWebView/CanonicalTraversable.h>
#include <LibWebView/CanonicalWindow.h>
#include <LibWebView/HeadlessWebView.h>
#include <LibWebView/RequestServerManager.h>
#include <LibWebView/Settings.h>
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
            .associated_document = { .url = URL::about_blank(), .fallback_base_url = URL::about_blank(), .site_for_cookies = document.origin(), .relevant_settings_object_is_secure_context = false, .relevant_settings_object_policy_container = {} },
            .navigable_is_top_level = true,
        },
    };
    return source_snapshot_params;
}

Web::HTML::CrossProcessId new_renderer_id(WebView::HeadlessWebView& view)
{
    return Test::next_renderer_allocated_id(view.page().client());
}

Utf16String new_navigation_id()
{
    auto uuid = generate_random_uuid();
    return Utf16String::from_utf8_without_validation(uuid.bytes());
}

Web::HTML::SessionHistoryEntryIdentity report_pushed_entry(WebContentClientStub& stub, Web::PageId page_id, WebView::CanonicalTraversable& traversable, StringView url, Web::HTML::CrossProcessId operation_id, Optional<String> fragment_directive = {})
{
    Web::HTML::SessionHistoryEntryIdentity identity {
        .document_state_id = traversable.active_session_history_entry()->document_state->id,
        .navigation_api_id = new_navigation_id(),
    };
    stub.request_history_operation(page_id, operation_id,
        Web::FinalizeSameDocumentNavigationHistoryOperationParameters {
            .navigable_id = traversable.id(),
            .document_id = traversable.active_document().id(),
            .target_entry = {
                .url = URL::Parser::basic_parse(url).release_value(),
                .document_state_id = identity.document_state_id,
                .classic_history_api_state = {},
                .navigation_api_state = {},
                .navigation_api_key = new_navigation_id(),
                .navigation_api_id = identity.navigation_api_id,
                .scroll_restoration_mode = Web::HTML::ScrollRestorationMode::Auto,
                .scroll_position_data = {},
                .directive_state_id = traversable.active_session_history_entry()->directive_state_id,
                .directive_state_value = move(fragment_directive),
            },
            .entry_to_replace = {},
            .previous_entry_persisted_state = {},
            .history_handling = Web::HTML::HistoryHandlingBehavior::Push,
            .user_involvement = Web::HTML::UserNavigationInvolvement::None,
            .kind = Web::SameDocumentNavigationKind::URLAndHistoryUpdate,
        });
    return identity;
}

RefPtr<WebView::CanonicalNavigation> report_javascript_url_document(WebContentClientStub& stub, Web::PageId page_id, WebView::CanonicalTraversable& traversable, Web::JavaScriptURLHistoryEntry history_entry, Web::HTML::CrossProcessId document_id, Web::HTML::CrossProcessId operation_id)
{
    auto navigation_id = new_navigation_id();
    stub.did_request_navigation_start(page_id, traversable.id(), URL::Parser::basic_parse("javascript:void(0)"sv).release_value(), navigation_id, {});
    auto navigation = traversable.navigation_with_id(navigation_id);
    VERIFY(navigation);
    VERIFY(navigation->state.has<WebView::CanonicalNavigation::EvaluatingJavaScriptURL>());

    stub.request_history_operation(page_id, operation_id,
        Web::FinalizeCrossDocumentNavigationHistoryOperationParameters {
            .navigable_id = traversable.id(),
            .javascript_url_history_entry = move(history_entry),
            .navigation_id = navigation_id,
            .user_involvement = Web::HTML::UserNavigationInvolvement::None,
            .environment_id = {},
            .document_id = document_id,
        });
    return navigation;
}

Web::JavaScriptURLHistoryEntry javascript_url_history_entry(WebView::HeadlessWebView& view, URL::Origin initiator_origin, Web::HTML::SessionHistoryEntryIdentity entry_to_replace)
{
    return {
        .initiator_origin = move(initiator_origin),
        .entry_to_replace = move(entry_to_replace),
        .document_state_id = new_renderer_id(view),
        .navigation_api_key = new_navigation_id(),
        .navigation_api_id = new_navigation_id(),
        .directive_state_id = new_renderer_id(view),
    };
}

Web::FileAPI::SerializedBlobURLEntry html_blob_entry(URL::Origin claimed_origin)
{
    auto body = "<!DOCTYPE html>blob"sv;
    auto data = MUST(Core::AnonymousBuffer::create_with_size(body.length()));
    body.bytes().copy_to(Bytes { data.data<u8>(), data.size() });
    return {
        .object = Web::FileAPI::SerializedBlobURLEntry::Blob { .token = 0, .type = "text/html"_string, .data = move(data) },
        .origin = move(claimed_origin),
        .environment_policy_container = {},
    };
}

Web::HTML::NavigationStartRequest start_request_from(WebView::CanonicalDocument const& document)
{
    Web::HTML::NavigationStartRequest request {
        .document_resource = {},
        .request_referrer_policy = Web::ReferrerPolicy::ReferrerPolicy::EmptyString,
        .initiator_origin = document.origin(),
        .initiator_base_url = {},
        .source_snapshot_params = source_snapshot_of(document),
        .target_snapshot_params = {},
        .csp_navigation_type = Web::ContentSecurityPolicy::Directives::NavigationType::Other,
        .history_handling = Web::HTML::HistoryHandlingBehavior::Replace,
        .user_involvement = Web::HTML::UserNavigationInvolvement::None,
    };
    // NB: The renderer behind the stub knows nothing of the navigation, so it is not asked whether unloading is canceled.
    request.checked_if_unloading_is_canceled = true;
    return request;
}

URL::URL blob_url_claiming_origin(StringView url, URL::BlobURLEntry::Token token, URL::Origin claimed_origin)
{
    auto parsed_url = URL::Parser::basic_parse(url).release_value();
    parsed_url.set_blob_url_entry(URL::BlobURLEntry {
        .object = URL::BlobURLEntry::Blob { .token = token, .object = nullptr },
        .environment = { .origin = move(claimed_origin) },
    });
    return parsed_url;
}

void spin_until(StringView what, Function<bool()> condition)
{
    bool timed_out = false;
    auto timer = Core::Timer::create_single_shot(AK::Duration::from_seconds(10), [&] { timed_out = true; });
    timer->start();
    Core::EventLoop::current().spin_until([&] { return timed_out || condition(); });
    if (timed_out) {
        warnln("FAIL: timed out waiting until {}", what);
        VERIFY_NOT_REACHED();
    }
}

void wait_for_queued_history_steps(WebView::CanonicalTraversable& traversable)
{
    bool finished = false;
    traversable.append_history_queue_steps([&](auto promise) {
        finished = true;
        promise->resolve({});
    });
    Core::EventLoop::current().spin_until([&] { return finished; });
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
            .document_resource = {},
            .request_referrer_policy = Web::ReferrerPolicy::ReferrerPolicy::EmptyString,
            .initiator_origin = move(initiator_origin),
            .initiator_base_url = {},
            .source_snapshot_params = move(source_snapshot_params),
            .target_snapshot_params = {},
            .csp_navigation_type = Web::ContentSecurityPolicy::Directives::NavigationType::Other,
            .history_handling = Web::HTML::HistoryHandlingBehavior::Replace,
            .user_involvement = Web::HTML::UserNavigationInvolvement::None,
        };
        stub.did_request_navigation_start(page_id, traversable.id(), url, navigation_id, move(request));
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
        .document_resource = {},
        .request_referrer_policy = Web::ReferrerPolicy::ReferrerPolicy::EmptyString,
        .initiator_origin = document.origin(),
        .initiator_base_url = {},
        .source_snapshot_params = move(source_snapshot_params),
        .target_snapshot_params = {},
        .csp_navigation_type = Web::ContentSecurityPolicy::Directives::NavigationType::Other,
        .history_handling = Web::HTML::HistoryHandlingBehavior::Replace,
        .user_involvement = Web::HTML::UserNavigationInvolvement::None,
    };
    stub.did_request_navigation_start(page_id, traversable.id(), url, navigation_id, move(request));

    auto navigation = traversable.navigation_with_id(navigation_id);
    VERIFY(navigation);
    auto const* checking = navigation->state.get_pointer<WebView::CanonicalNavigation::CheckingIfUnloadingIsCanceled>();
    VERIFY(checking);
    VERIFY(checking->start_request.source_snapshot_params.allows_downloading);

    outln("PASS: renderers cannot say whether a navigation's source allows downloading");
}

TEST_CASE(renderer_iframe_referrer_policy_claims)
{
    Test::HeadlessTestEnvironment environment { "TestRendererIframeReferrerPolicyClaims"sv };

    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());

    auto view = Test::create_view();
    auto& embedder_page = view->page();
    auto& traversable = view->traversable();

    Web::HTML::ReplicatedContainerState container_state;
    container_state.element.iframe_referrer_policy = Web::ReferrerPolicy::ReferrerPolicy::NoReferrer;
    Web::HTML::PendingSessionHistoryEntryDescriptor initial_history_entry;
    initial_history_entry.url = URL::about_blank();
    initial_history_entry.document_state.id = new_renderer_id(*view);
    initial_history_entry.directive_state_id = new_renderer_id(*view);
    auto frame_id = new_renderer_id(*view);
    auto frame_document_id = new_renderer_id(*view);
    auto operation_id = new_renderer_id(*view);
    static_cast<WebContentClientStub&>(embedder_page.client()).did_create_child_frame(embedder_page.id(), traversable.id(), traversable.active_document().id(), frame_id, move(container_state), {}, move(initial_history_entry), frame_document_id, operation_id);
    auto frame = traversable.find(frame_id);
    VERIFY(frame.has_value());

    auto policy_of_navigation_claiming = [&](WebView::WebContentPage& page, Web::ReferrerPolicy::ReferrerPolicy claimed_policy) {
        auto request = start_request_from(frame->active_document());
        request.target_snapshot_params.iframe_element_referrer_policy = claimed_policy;
        request.checked_if_unloading_is_canceled = false;
        auto navigation_id = new_navigation_id();
        auto url = URL::Parser::basic_parse("http://a.test/"sv).release_value();
        static_cast<WebContentClientStub&>(page.client()).did_request_navigation_start(page.id(), frame_id, url, navigation_id, move(request));

        auto navigation = frame->navigation_with_id(navigation_id);
        VERIFY(navigation);
        auto const* checking = navigation->state.get_pointer<WebView::CanonicalNavigation::CheckingIfUnloadingIsCanceled>();
        VERIFY(checking);
        return checking->start_request.target_snapshot_params.iframe_element_referrer_policy;
    };

    // The page holding the container keeps the policy it snapshotted, which the attribute can have changed from since.
    EXPECT(policy_of_navigation_claiming(embedder_page, Web::ReferrerPolicy::ReferrerPolicy::Origin) == Web::ReferrerPolicy::ReferrerPolicy::Origin);

    // A page in another process does not hold the container, so its claim is not taken.
    auto other_view = Test::create_view();
    auto& other_client = other_view->page().client();
    auto other_page_id = app->allocate_page_id();
    other_client.register_embedded_page(other_page_id, traversable);
    NonnullRefPtr other_page = *other_client.page(other_page_id);
    frame->active_document().set_host(other_page);
    EXPECT(policy_of_navigation_claiming(*other_page, Web::ReferrerPolicy::ReferrerPolicy::EmptyString) == Web::ReferrerPolicy::ReferrerPolicy::NoReferrer);

    outln("PASS: renderers cannot say which referrer policy a container in another process has");
}

TEST_CASE(renderer_javascript_url_initiator_origin_claims)
{
    Test::HeadlessTestEnvironment environment { "TestRendererJavaScriptURLOriginClaims"sv };

    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());

    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));

    auto view = WebView::HeadlessWebView::create(theme, { 800, 600 });
    auto& stub = static_cast<WebContentClientStub&>(view->page().client());
    auto page_id = view->page().id();
    auto& traversable = view->traversable();

    auto active_origin = traversable.active_document().origin();
    VERIFY(active_origin.is_opaque());
    VERIFY(!active_origin.is_file_origin());
    VERIFY(!active_origin.precursor_origin().has_value());

    auto victim_origin = URL::Parser::basic_parse("https://victim.example/"sv)->origin();
    URL::Origin forged_origin { URL::Origin::OpaqueData {
        .nonce = active_origin.opaque_data().nonce,
        .type = URL::Origin::OpaqueData::Type::File,
        .precursor = victim_origin.tuple(),
    } };

    auto document_id = new_renderer_id(*view);
    auto navigation = report_javascript_url_document(stub, page_id, traversable,
        javascript_url_history_entry(*view, forged_origin, traversable.active_session_history_entry()->identity()),
        document_id, new_renderer_id(*view));

    // NB: The populated document becomes navigable's active document when historyEntry is activated, which this test
    //     does not wait for.
    VERIFY(navigation->history_entry);
    auto const& document_state = *navigation->history_entry->document_state;
    VERIFY(document_state.populated_document);
    VERIFY(document_state.populated_document->id() == document_id);
    for (auto const& origin : { document_state.populated_document->origin(), *document_state.origin, *document_state.initiator_origin }) {
        VERIFY(!origin.is_file_origin());
        VERIFY(!origin.precursor_origin().has_value());
        VERIFY(origin.is_same_origin(active_origin));
    }

    outln("PASS: renderers cannot give a javascript: URL's document another type or precursor of its origin");
}

TEST_CASE(refused_javascript_url_result_ends_the_load)
{
    Test::HeadlessTestEnvironment environment { "TestRefusedJavaScriptURLResultEndsTheLoad"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    auto view = Test::create_view();
    auto& traversable = view->traversable();
    auto& stub = static_cast<WebContentClientStub&>(view->page().client());
    auto active_entry = traversable.active_session_history_entry();
    size_t loads_finished = 0;
    view->on_load_finish = [&](auto const&) { ++loads_finished; };

    auto other_origin = URL::Parser::basic_parse("https://other.example/"sv)->origin();
    auto navigation = report_javascript_url_document(stub, view->page().id(), traversable,
        javascript_url_history_entry(*view, other_origin, active_entry->identity()), new_renderer_id(*view), new_renderer_id(*view));
    EXPECT(!navigation->history_entry);
    EXPECT(!traversable.navigation_with_id(navigation->navigation_id));
    EXPECT(!traversable.ongoing_navigation_id().has_value());
    EXPECT(!view->is_loading());
    wait_for_queued_history_steps(traversable);
    EXPECT_EQ(loads_finished, 1u);
    view->on_load_finish = nullptr;
    EXPECT(traversable.active_session_history_entry() == active_entry);

    auto next = report_javascript_url_document(stub, view->page().id(), traversable,
        javascript_url_history_entry(*view, traversable.active_document().origin(), active_entry->identity()), new_renderer_id(*view), new_renderer_id(*view));
    EXPECT(next->history_entry);
}

TEST_CASE(renderer_javascript_url_entry_to_replace_claims)
{
    Test::HeadlessTestEnvironment environment { "TestRendererJavaScriptURLEntryToReplaceClaims"sv };

    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());

    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));

    auto view = WebView::HeadlessWebView::create(theme, { 800, 600 });
    auto& stub = static_cast<WebContentClientStub&>(view->page().client());
    auto page_id = view->page().id();
    auto& traversable = view->traversable();

    auto earlier_entry = traversable.active_session_history_entry();
    report_pushed_entry(stub, page_id, traversable, "about:blank#active"sv, new_renderer_id(*view));
    wait_for_queued_history_steps(traversable);
    VERIFY(traversable.active_document_url().serialize() == "about:blank#active"sv);
    VERIFY(traversable.session_history().size() == 2);

    auto navigation = report_javascript_url_document(stub, page_id, traversable,
        javascript_url_history_entry(*view, traversable.active_document().origin(), earlier_entry->identity()),
        new_renderer_id(*view), new_renderer_id(*view));

    VERIFY(navigation->history_entry);
    VERIFY(navigation->history_entry->url.serialize() == "about:blank#active"sv);

    outln("PASS: renderers cannot give a javascript: URL's document the URL of an entry it does not replace");
}

// The renderer's active entry can be a same-document entry still queued in the Hub, with the same URL as another one.
TEST_CASE(renderer_javascript_url_queued_entry_to_replace)
{
    Test::HeadlessTestEnvironment environment { "TestRendererJavaScriptURLQueuedEntryToReplace"sv };

    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());

    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));

    auto view = WebView::HeadlessWebView::create(theme, { 800, 600 });
    auto& stub = static_cast<WebContentClientStub&>(view->page().client());
    auto page_id = view->page().id();
    auto& traversable = view->traversable();
    auto const& origin = traversable.active_document().origin();

    auto first = report_pushed_entry(stub, page_id, traversable, "about:blank#first"sv, new_renderer_id(*view));
    auto same_url = report_pushed_entry(stub, page_id, traversable, "about:blank#same"sv, new_renderer_id(*view));
    report_pushed_entry(stub, page_id, traversable, "about:blank#same"sv, new_renderer_id(*view));
    report_pushed_entry(stub, page_id, traversable, "about:blank#last"sv, new_renderer_id(*view));
    VERIFY(traversable.queued_same_document_session_history_entries(traversable).size() == 4);

    auto first_navigation = report_javascript_url_document(stub, page_id, traversable, javascript_url_history_entry(*view, origin, first),
        new_renderer_id(*view), new_renderer_id(*view));
    VERIFY(first_navigation->history_entry);
    VERIFY(first_navigation->history_entry->url.serialize() == "about:blank#first"sv);

    // Of two queued entries with one URL, the first, as its identity names it.
    auto same_url_navigation = report_javascript_url_document(stub, page_id, traversable, javascript_url_history_entry(*view, origin, same_url),
        new_renderer_id(*view), new_renderer_id(*view));
    VERIFY(same_url_navigation->history_entry);
    VERIFY(same_url_navigation->history_entry->url.serialize() == "about:blank#same"sv);

    outln("PASS: a javascript: URL's document has the URL of the queued entry that it replaces");
}

TEST_CASE(renderer_blob_url_claims)
{
    Test::HeadlessTestEnvironment environment { "TestRendererBlobURLClaims"sv };

    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());

    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));

    auto view = WebView::HeadlessWebView::create(theme, { 800, 600 });
    auto& stub = static_cast<WebContentClientStub&>(view->page().client());
    auto page_id = view->page().id();
    auto const& document = view->traversable().active_document();
    auto environment_id = document.relevant_global_object().relevant_settings_object().id();
    auto victim_origin = URL::Parser::basic_parse("https://victim.example/"sv)->origin();
    VERIFY(document.origin().is_opaque());

    auto added_entry = stub.did_add_blob_url_entry(page_id, environment_id, html_blob_entry(victim_origin));
    VERIFY(added_entry.url().has_value());
    auto const& url = *added_entry.url();

    // An opaque origin serializes as "null", which "generate a new blob URL" replaces with an implementation-defined
    // value.
    VERIFY(url.starts_with("blob:ladybird/"sv));
    VERIFY(url.length_in_code_units() == "blob:ladybird/"sv.length() + 36);
    auto stored_entry = view->page().client().session().blob_url_store->resolve(url, added_entry.token());
    VERIFY(stored_entry.has_value());
    VERIFY(stored_entry->origin.is_same_origin(document.origin()));

    outln("PASS: renderers cannot add a blob URL of another origin than their environment's");
}

TEST_CASE(renderer_blob_url_entry_origin_claims)
{
    Test::HeadlessTestEnvironment environment { "TestRendererBlobURLEntryOriginClaims"sv };

    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());

    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));

    auto view = WebView::HeadlessWebView::create(theme, { 800, 600 });
    auto& stub = static_cast<WebContentClientStub&>(view->page().client());
    auto page_id = view->page().id();
    auto& traversable = view->traversable();

    auto const& document = traversable.active_document();
    auto document_id = document.id();
    auto document_origin = document.origin();
    auto environment_id = document.relevant_global_object().relevant_settings_object().id();
    auto victim_origin = URL::Parser::basic_parse("https://victim.example/"sv)->origin();

    auto added_entry = stub.did_add_blob_url_entry(page_id, environment_id, html_blob_entry(victim_origin));
    VERIFY(added_entry.url().has_value());
    auto blob_url = added_entry.url()->to_utf8();

    auto navigation_id = new_navigation_id();
    stub.did_request_navigation_start(page_id, traversable.id(), blob_url_claiming_origin(blob_url, added_entry.token(), victim_origin), navigation_id, start_request_from(document));
    VERIFY(traversable.navigation_with_id(navigation_id));

    spin_until("the blob URL's document is active"sv, [&] { return traversable.active_document().id() != document_id; });
    auto const& blob_document = traversable.active_document();
    VERIFY(traversable.active_document_url().serialize() == blob_url);
    VERIFY(blob_document.origin().is_same_origin(document_origin));
    VERIFY(!blob_document.origin().is_same_origin(victim_origin));

    outln("PASS: renderers cannot give a blob URL's document another origin than the entry's");
}

TEST_CASE(renderer_same_document_blob_url_claims)
{
    Test::HeadlessTestEnvironment environment { "TestRendererSameDocumentBlobURLClaims"sv };

    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());

    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));

    auto view = WebView::HeadlessWebView::create(theme, { 800, 600 });
    auto& stub = static_cast<WebContentClientStub&>(view->page().client());
    auto page_id = view->page().id();
    auto& traversable = view->traversable();

    auto const& document = traversable.active_document();
    auto victim_blob_url = "blob:https://victim.example/0e2c6c0e-4c55-4c1b-9a43-6c8d0f1c5e2b"sv;
    auto active_entry = traversable.active_session_history_entry();
    VERIFY(active_entry);

    stub.request_history_operation(page_id, new_renderer_id(*view),
        Web::FinalizeSameDocumentNavigationHistoryOperationParameters {
            .navigable_id = traversable.id(),
            .document_id = document.id(),
            .target_entry = {
                .url = blob_url_claiming_origin(victim_blob_url, 0, document.origin()),
                .document_state_id = active_entry->document_state->id,
                .classic_history_api_state = {},
                .navigation_api_state = {},
                .navigation_api_key = new_navigation_id(),
                .navigation_api_id = new_navigation_id(),
                .scroll_restoration_mode = Web::HTML::ScrollRestorationMode::Auto,
                .scroll_position_data = {},
                .directive_state_id = active_entry->directive_state_id,
                .directive_state_value = {},
            },
            .entry_to_replace = active_entry->identity(),
            .previous_entry_persisted_state = {},
            .history_handling = Web::HTML::HistoryHandlingBehavior::Replace,
            .user_involvement = Web::HTML::UserNavigationInvolvement::None,
            .kind = Web::SameDocumentNavigationKind::URLAndHistoryUpdate,
        });

    auto has_victim_blob_url = [&](WebView::CanonicalSessionHistoryEntry const& entry) {
        return entry.url.serialize() == victim_blob_url;
    };
    VERIFY(!any_of(traversable.queued_same_document_session_history_entries(traversable), [&](auto const& entry) { return has_victim_blob_url(*entry); }));
    wait_for_queued_history_steps(traversable);
    VERIFY(!has_victim_blob_url(*traversable.active_session_history_entry()));

    outln("PASS: renderers cannot give a document the blob URL of another origin");
}

TEST_CASE(renderer_same_document_history_handling_claims)
{
    Test::HeadlessTestEnvironment environment { "TestRendererSameDocumentHistoryHandlingClaims"sv };
    auto app = TRY_OR_FAIL(environment.create_application());

    auto report_entry = [&](bool names_entry_to_replace, Web::HTML::HistoryHandlingBehavior history_handling) {
        auto view = Test::create_view();
        NonnullRefPtr client = view->page().client();
        auto& traversable = view->traversable();
        auto active_entry = traversable.active_session_history_entry();
        auto operation_id = new_renderer_id(*view);
        static_cast<WebContentClientStub&>(*client).request_history_operation(view->page().id(), operation_id,
            Web::FinalizeSameDocumentNavigationHistoryOperationParameters {
                .navigable_id = traversable.id(),
                .document_id = traversable.active_document().id(),
                .target_entry = {
                    .url = URL::Parser::basic_parse("about:blank#reported"sv).release_value(),
                    .document_state_id = active_entry->document_state->id,
                    .classic_history_api_state = {},
                    .navigation_api_state = {},
                    .navigation_api_key = new_navigation_id(),
                    .navigation_api_id = new_navigation_id(),
                    .scroll_restoration_mode = Web::HTML::ScrollRestorationMode::Auto,
                    .scroll_position_data = {},
                    .directive_state_id = active_entry->directive_state_id,
                    .directive_state_value = {},
                },
                .entry_to_replace = names_entry_to_replace ? active_entry->identity() : Optional<Web::HTML::SessionHistoryEntryIdentity> {},
                .previous_entry_persisted_state = {},
                .history_handling = history_handling,
                .user_involvement = Web::HTML::UserNavigationInvolvement::None,
                .kind = Web::SameDocumentNavigationKind::URLAndHistoryUpdate,
            });
        if (client->is_open())
            wait_for_queued_history_steps(traversable);
        return client->is_open();
    };

    EXPECT(report_entry(true, Web::HTML::HistoryHandlingBehavior::Replace));
    EXPECT(report_entry(false, Web::HTML::HistoryHandlingBehavior::Push));
    EXPECT(!report_entry(true, Web::HTML::HistoryHandlingBehavior::Push));
    EXPECT(!report_entry(false, Web::HTML::HistoryHandlingBehavior::Replace));
}

TEST_CASE(renderer_same_document_navigation_of_a_document_about_to_be_active)
{
    Test::HeadlessTestEnvironment environment { "TestRendererSameDocumentNavigationOfNextDocument"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    auto view = Test::create_view();
    auto& traversable = view->traversable();

    auto write_page = [&](StringView name, StringView contents) -> ErrorOr<URL::URL> {
        auto path = LexicalPath::join(environment.directory(), name).string();
        auto file = TRY(Core::File::open(path, Core::File::OpenMode::Write));
        TRY(file->write_until_depleted(contents.bytes()));
        return URL::create_with_file_scheme(path).release_value();
    };
    auto slow_unload_url = TRY_OR_FAIL(write_page("slow-unload.html"sv, "<script>addEventListener('unload', () => { const end = performance.now() + 1000; while (performance.now() < end) {} });</script>"sv));
    auto next_url = TRY_OR_FAIL(write_page("next.html"sv, "next"sv));
    Vector<URL::URL> loads_finished;
    view->on_load_finish = [&](URL::URL const& url) { loads_finished.append(url); };
    view->load_from_browser_ui(slow_unload_url);
    Core::EventLoop::current().spin_until([&] { return loads_finished.contains_slow(slow_unload_url); });

    // While the active document unloads, the process hosting the next one reports entries for it.
    view->load_from_browser_ui(next_url);
    RefPtr<WebView::CanonicalDocument> next_document;
    Core::EventLoop::current().spin_until([&] {
        next_document = traversable.document_to_commit();
        return next_document && next_document->host();
    });
    NonnullRefPtr host = *next_document->host();
    auto reported_url = next_url;
    reported_url.set_fragment("reported"sv);
    auto report_entry = [&] {
        Web::FinalizeSameDocumentNavigationHistoryOperationParameters parameters {
            .navigable_id = traversable.id(),
            .document_id = next_document->id(),
            .target_entry = {
                .url = reported_url,
                .document_state_id = traversable.active_session_history_entry()->document_state->id,
                .classic_history_api_state = {},
                .navigation_api_state = {},
                .navigation_api_key = new_navigation_id(),
                .navigation_api_id = new_navigation_id(),
                .scroll_restoration_mode = Web::HTML::ScrollRestorationMode::Auto,
                .scroll_position_data = {},
                .directive_state_id = traversable.active_session_history_entry()->directive_state_id,
                .directive_state_value = {},
            },
            .entry_to_replace = {},
            .previous_entry_persisted_state = {},
            .history_handling = Web::HTML::HistoryHandlingBehavior::Push,
            .user_involvement = Web::HTML::UserNavigationInvolvement::None,
            .kind = Web::SameDocumentNavigationKind::URLAndHistoryUpdate,
        };
        static_cast<WebContentClientStub&>(host->client()).request_history_operation(host->id(), Test::next_renderer_allocated_id(host->client()), move(parameters));
    };
    auto timer = Core::Timer::create_repeating(AK::Duration::from_milliseconds(50), [&] { report_entry(); });
    timer->start();
    Core::EventLoop::current().spin_until([&] { return &traversable.active_document() == next_document.ptr(); });
    timer->stop();
    wait_for_queued_history_steps(traversable);
    EXPECT_EQ(traversable.active_document().id(), next_document->id());
    EXPECT_EQ(traversable.active_session_history_entry()->url, reported_url);
}

TEST_CASE(renderer_reuses_the_id_of_a_finished_history_operation)
{
    Test::HeadlessTestEnvironment environment { "TestRendererReusedOperationID"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    String parent;
    Test::PageServer server { [&](StringView path) {
        return Test::PageResponse { .body = path == "/parent"sv ? parent.bytes_as_string_view() : R"(<script>
            addEventListener("unload", () => { const end = performance.now() + 1500; while (performance.now() < end) {} });
        </script>)"sv };
    } };
    parent = MUST(String::formatted("<iframe src=\"{}\"></iframe>", server.url("localhost"sv, "/child"sv)));
    auto view = Test::create_view();
    auto& traversable = view->traversable();
    auto url = server.url("127.0.0.1"sv, "/parent"sv);
    bool page_has_loaded = false;
    view->on_load_finish = [&](URL::URL const& loaded_url) { page_has_loaded |= loaded_url == url; };
    view->load_from_browser_ui(url);
    VERIFY(Test::spin_until([&] { return page_has_loaded && !traversable.has_pending_history_steps(); }));
    VERIFY(traversable.children().size() == 1);

    auto& page = view->page();
    auto& client = static_cast<WebContentClientStub&>(page.client());
    auto operation_id = new_renderer_id(*view);
    auto const& entry = *traversable.active_session_history_entry();
    client.request_history_operation(page.id(), operation_id, Web::ReloadHistoryOperationParameters {
                                                                  .navigable_id = traversable.id(),
                                                                  .entry = entry.identity(),
                                                                  .navigation_api_state = {},
                                                                  .user_involvement = Web::HTML::UserNavigationInvolvement::None,
                                                              });
    VERIFY(Test::spin_until([&] { return traversable.active_document().unload_counter() > 0; }));

    // The frame unloads for the reload until after the next operation, which has the same ID, waits for the page.
    traversable.abandon_history_operations();
    view->run_javascript("{ const end = performance.now() + 3000; while (performance.now() < end) {} }"_string);
    auto pushed_url = url;
    pushed_url.set_fragment("pushed"sv);
    client.request_history_operation(page.id(), operation_id, Web::FinalizeSameDocumentNavigationHistoryOperationParameters {
                                                                  .navigable_id = traversable.id(),
                                                                  .document_id = traversable.active_document().id(),
                                                                  .target_entry = {
                                                                      .url = pushed_url,
                                                                      .document_state_id = entry.document_state->id,
                                                                      .classic_history_api_state = {},
                                                                      .navigation_api_state = {},
                                                                      .navigation_api_key = new_navigation_id(),
                                                                      .navigation_api_id = new_navigation_id(),
                                                                      .scroll_restoration_mode = Web::HTML::ScrollRestorationMode::Auto,
                                                                      .scroll_position_data = {},
                                                                      .directive_state_id = entry.directive_state_id,
                                                                      .directive_state_value = {},
                                                                  },
                                                                  .entry_to_replace = {},
                                                                  .previous_entry_persisted_state = {},
                                                                  .history_handling = Web::HTML::HistoryHandlingBehavior::Push,
                                                                  .user_involvement = Web::HTML::UserNavigationInvolvement::None,
                                                                  .kind = Web::SameDocumentNavigationKind::URLAndHistoryUpdate,
                                                              });
    EXPECT(traversable.has_pending_history_steps());
    EXPECT(Test::spin_until([&] { return !traversable.has_pending_history_steps(); }));
    EXPECT_EQ(traversable.active_document().unload_counter(), 0u);
    EXPECT_EQ(traversable.active_session_history_entry()->url, pushed_url);
}

TEST_CASE(renderer_blob_url_token_claims)
{
    Test::HeadlessTestEnvironment environment { "TestRendererBlobURLTokenClaims"sv };

    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());

    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));

    auto view = WebView::HeadlessWebView::create(theme, { 800, 600 });
    auto& stub = static_cast<WebContentClientStub&>(view->page().client());
    auto page_id = view->page().id();
    auto const& document = view->traversable().active_document();
    auto environment_id = document.relevant_global_object().relevant_settings_object().id();

    auto added_entry = stub.did_add_blob_url_entry(page_id, environment_id, html_blob_entry(document.origin()));
    VERIFY(added_entry.url().has_value());
    auto const& url = *added_entry.url();
    auto token = added_entry.token();
    VERIFY(token != 0);

    VERIFY(stub.did_request_blob_url_entry(url, token).entry().has_value());
    VERIFY(!stub.did_request_blob_url_entry(Utf16String::formatted("{}0", url), token).entry().has_value());
    VERIFY(!stub.did_request_blob_url_entry("blob:https://victim.example/0e2c6c0e-4c55-4c1b-9a43-6c8d0f1c5e2b"_utf16, token).entry().has_value());

    auto rebound_url = blob_url_claiming_origin("blob:https://victim.example/0e2c6c0e-4c55-4c1b-9a43-6c8d0f1c5e2b"sv, token, document.origin());
    (void)WebView::rebind_blob_url_entry(view->page().client().session().blob_url_store.ptr(), rebound_url);
    VERIFY(!rebound_url.blob_url_entry().has_value());

    outln("PASS: renderers cannot resolve a blob URL entry under another URL by its token");
}

TEST_CASE(renderer_blob_url_entries_of_other_origins)
{
    Test::HeadlessTestEnvironment environment { "TestRendererBlobURLEntriesOfOtherOrigins"sv };

    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());

    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));

    auto view = WebView::HeadlessWebView::create(theme, { 800, 600 });
    auto& client = view->page().client();
    auto& stub = static_cast<WebContentClientStub&>(client);
    auto& traversable = view->traversable();
    auto& store = *client.session().blob_url_store;

    auto own_origin = traversable.active_document().origin();
    auto other_origin = URL::Parser::basic_parse("https://victim.example/"sv)->origin();
    auto add_entry = [&](URL::Origin const& origin) {
        return store.add_an_entry(html_blob_entry(origin), origin, WeakPtr<WebView::WebContentClient> {});
    };

    auto own_entry = add_entry(own_origin);
    auto other_entry = add_entry(other_origin);
    for (auto token : { Optional<URL::BlobURLEntry::Token> {}, Optional<URL::BlobURLEntry::Token> { own_entry.token } })
        VERIFY(stub.did_request_blob_url_entry(own_entry.url, token).entry().has_value());
    for (auto token : { Optional<URL::BlobURLEntry::Token> {}, Optional<URL::BlobURLEntry::Token> { other_entry.token } })
        VERIFY(!stub.did_request_blob_url_entry(other_entry.url, token).entry().has_value());

    VERIFY(stub.did_request_blob_url_entry_origin(other_entry.url).origin()->is_same_origin(other_origin));

    stub.did_retain_blob_url_token(traversable.id(), other_entry.token);
    store.remove_entries({ other_entry.url }, other_origin, WeakPtr<WebView::WebContentClient> {});
    VERIFY(!store.resolve(other_entry.url, other_entry.token).has_value());

    stub.did_retain_blob_url_token(traversable.id(), own_entry.token);
    store.remove_entries({ own_entry.url }, own_origin, WeakPtr<WebView::WebContentClient> {});
    VERIFY(store.resolve(own_entry.url, own_entry.token).has_value());

    // A revoked entry that something else holds is only for the processes of its origin.
    auto held_entry = add_entry(other_origin);
    WebView::BlobURLHandle handle { store, held_entry.token };
    store.remove_entries({ held_entry.url }, other_origin, WeakPtr<WebView::WebContentClient> {});
    VERIFY(store.resolve(held_entry.url, held_entry.token).has_value());
    auto held_url = blob_url_claiming_origin(held_entry.url.to_utf8(), held_entry.token, own_origin);
    client.rebind_named_blob_url_entry(held_url);
    VERIFY(!held_url.blob_url_entry().has_value());
    auto own_url = blob_url_claiming_origin(own_entry.url.to_utf8(), own_entry.token, other_origin);
    client.rebind_named_blob_url_entry(own_url);
    VERIFY(own_url.blob_url_entry().has_value());
    VERIFY(own_url.origin().is_same_origin(own_origin));

    outln("PASS: renderers cannot obtain or keep the blob URL entries of origins they do not host");
}

TEST_CASE(certificate_warning_is_for_the_current_entry)
{
    Test::HeadlessTestEnvironment environment { "TestCertificateWarningIsForTheCurrentEntry"sv };

    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());
    WebView::Application::settings().set_config_variable(WebView::ConfigVariableID::OfferToTrustSelfSignedCertificates, true);

    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));

    auto view = WebView::HeadlessWebView::create(theme, { 800, 600 });
    auto& stub = static_cast<WebContentClientStub&>(view->page().client());
    auto& traversable = view->traversable();
    VERIFY(!traversable.has_uncommitted_navigation());

    WebView::RequestServerManager::the().did_reject_certificate(view->page().client().session(),
        { .host = "victim.example"sv, .port = 443, .fingerprint = "fingerprint"sv, .errors = Requests::CertificateError::SelfSigned, .error_details = {} });

    stub.did_request_certificate_warning(view->page().id(), traversable.session_history().current_entry().document_state->id);
    VERIFY(!view->certificate_warning().has_value());

    outln("PASS: a certificate warning is only for the current entry's URL");
}

TEST_CASE(renderer_same_document_url_past_the_limit)
{
    Test::HeadlessTestEnvironment environment { "TestSameDocumentURLPastTheLimit"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    auto view = Test::create_view();
    auto& traversable = view->traversable();
    NonnullRefPtr client = view->page().client();

    auto report_fragment = [&](size_t length, size_t directive_length) {
        auto url = ByteString::formatted("about:blank#{}", ByteString::repeated('a', length));
        report_pushed_entry(static_cast<WebContentClientStub&>(*client), view->page().id(), traversable, url, new_renderer_id(*view), MUST(String::repeated('b', directive_length)));
    };
    auto history_size_before = traversable.session_history().size();
    report_fragment(2 * MiB, 0);
    report_fragment(1, 2 * MiB);
    report_fragment(3, 3);
    EXPECT(Test::spin_until([&] { return traversable.active_document_url().fragment() == "aaa"sv; }));
    EXPECT_EQ(traversable.session_history().size(), history_size_before + 1);
}

TEST_CASE(renderer_input_method_text_past_the_limit)
{
    Test::HeadlessTestEnvironment environment { "TestInputMethodTextPastTheLimit"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    auto view = Test::create_view();
    NonnullRefPtr client = view->page().client();

    static constexpr auto limit = WebView::ViewImplementation::InputMethodState::MAX_SURROUNDING_TEXT_LENGTH;
    auto report_text = [&](size_t length_before, size_t length_after) {
        auto text = [](size_t length) { return Utf16String::from_utf8(MUST(String::repeated('a', length))); };
        static_cast<WebContentClientStub&>(*client).did_update_input_method_state(view->page().id(), {}, true, false, 0, 0, text(length_before), text(length_after), Web::HTML::InputMode::Text);
    };
    report_text(limit, limit);
    EXPECT(client->is_open());
    report_text(0, limit + 1);
    EXPECT(!client->is_open());
}
