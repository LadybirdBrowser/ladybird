/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/JsonObject.h>
#include <LibCore/EventLoop.h>
#include <LibCore/Timer.h>
#include <LibFetch/ServiceWorker/ServiceWorkerResponseBodySinkEndpoint.h>
#include <LibFetch/ServiceWorker/ServiceWorkerResponseBodySourceEndpoint.h>
#include <LibIPC/ConnectionFromClient.h>
#include <LibIPC/TransportHandle.h>
#include <LibTest/TestCase.h>
#include <LibURL/Parser.h>
#include <LibWebView/CanonicalBrowsingContext.h>
#include <LibWebView/CanonicalBrowsingContextGroup.h>
#include <LibWebView/CanonicalDocument.h>
#include <LibWebView/CanonicalEnvironmentSettingsObject.h>
#include <LibWebView/CanonicalSessionHistoryEntry.h>
#include <LibWebView/CanonicalTraversable.h>
#include <LibWebView/CanonicalWindow.h>
#include <LibWebView/NavigationLoader.h>
#include <LibWebView/ServiceWorkerNavigationBody.h>

static WebView::NavigationParams navigation_params_for(URL::URL const& url, u16 status = 200)
{
    auto response = Web::Fetch::Infrastructure::Response::create();
    response->set_url_list({ url });
    response->set_status(status);
    WebView::NavigationParams params {
        .request = {},
        .response = move(response),
        .fetch_timing_info = {},
        .coop_enforcement_result = { .url = url, .origin = url.origin(), .opener_policy = {} },
        .reserved_environment = {},
        .origin = url.origin(),
        .policy_container = Web::HTML::PolicyContainer::create(),
        .opener_policy = {},
        .about_base_url = {},
    };
    return params;
}

static bool has_reserved_environment(Web::HTML::DocumentInitialization const& initialization)
{
    auto const* new_window = initialization.window.get_pointer<Web::HTML::NewWindow>();
    return new_window && new_window->has_reserved_environment;
}

static Web::HTML::NavigationDocumentContent html_document()
{
    return Web::HTML::NavigationResponseLoadsADocument { Web::HTML::DocumentLoadingAlgorithm::HTML, "text/html"_string };
}

static Web::HTML::NavigationPopulation populate_document(WebView::NavigationLoader& loader, WebView::CanonicalNavigable& navigable, Web::HTML::NavigationDocumentContent content = html_document(), WebView::NavigationLoader::IsNavigationFailure is_navigation_failure = WebView::NavigationLoader::IsNavigationFailure::No)
{
    auto const& params = loader.choose_the_document(move(content), is_navigation_failure).navigation_params;
    auto [document, initialization] = navigable.create_and_initialize_a_document(params, { 1, 4 });
    loader.did_place_document(*document, move(initialization));
    auto population = loader.take_population();
    VERIFY(population.document.has_value());
    EXPECT_EQ(population.document->initialization.document_id, document->id());
    EXPECT_EQ(population.document->initialization.creation_url, document->creation_url());
    EXPECT(population.document->initialization.origin.is_same_origin(document->origin()));
    EXPECT_EQ(population.document->initialization.environment_id, document->relevant_global_object().relevant_settings_object().id());
    EXPECT(loader.history_entry_updates().ever_populated);
    return population;
}

static Web::HTML::NavigationPopulation populate_document(WebView::NavigationLoader& loader, Web::HTML::NavigationDocumentContent content = html_document(), NonnullRefPtr<WebView::CanonicalDocument> initial_document = WebView::CanonicalBrowsingContext::create_a_new_top_level_browsing_context_and_document({ 1, 1 }).document)
{
    auto initial_entry = WebView::CanonicalSessionHistoryEntry::create(WebView::CanonicalDocumentState::create({ 1, 2 }, initial_document));
    WebView::CanonicalTraversable traversable { { 1, 3 }, initial_entry };
    traversable.set_active_session_history_entry(initial_entry);

    return populate_document(loader, traversable, move(content));
}

TEST_CASE(a_response_without_urls_has_no_response_url)
{
    Web::HTML::NavigationResponseDescriptor response {};
    EXPECT(!response.url().has_value());
}

TEST_CASE(response_document_uses_last_response_url_after_redirects)
{
    auto initial_url = URL::Parser::basic_parse("https://ladybird.org/"sv).release_value();
    auto final_url = URL::Parser::basic_parse("https://example.com/"sv).release_value();
    Web::HTML::NavigationPopulationRequest request {};
    request.history_entry.url = initial_url;
    auto loader = WebView::NavigationLoader::create(move(request));
    auto params = navigation_params_for(initial_url);
    auto response = Web::Fetch::Infrastructure::Response::create();
    response->set_url_list({ initial_url, final_url });
    params.response = move(response);
    WebView::NavigationPopulationResult population_result {
        .navigation_params = move(params),
    };
    loader->did_finish_navigation_params_creation(move(population_result), {});

    auto population = populate_document(*loader);
    EXPECT_EQ(population.document->initialization.creation_url, final_url);
}

TEST_CASE(response_document_keeps_the_opaque_origin_its_navigation_params_were_created_with)
{
    auto url = URL::Parser::basic_parse("https://ladybird.org/"sv).release_value();
    Web::HTML::NavigationPopulationRequest request {};
    request.history_entry.url = url;
    request.target_snapshot_params.sandboxing_flags = Web::HTML::SandboxingFlagSet::SandboxedOrigin;
    auto loader = WebView::NavigationLoader::create(move(request));
    auto origin = URL::Origin::create_opaque();
    auto params = navigation_params_for(url);
    params.origin = origin;
    params.final_sandboxing_flag_set = Web::HTML::SandboxingFlagSet::SandboxedOrigin;
    WebView::NavigationPopulationResult population_result {
        .navigation_params = move(params),
    };
    loader->did_finish_navigation_params_creation(move(population_result), {});

    auto population = populate_document(*loader);
    EXPECT(population.document->initialization.origin.is_same_origin(origin));
}

TEST_CASE(document_initialization_carries_the_reused_window_and_request_values)
{
    using namespace Web::HTML;
    auto initial_document = WebView::CanonicalBrowsingContext::create_a_new_top_level_browsing_context_and_document({ 1, 1 }).document;
    auto response_url = URL::Parser::basic_parse("https://ladybird.org/response"sv).release_value();
    auto request_url = URL::Parser::basic_parse("https://ladybird.org/request"sv).release_value();
    NavigationPopulationRequest request {};
    request.history_entry.url = response_url;
    auto loader = WebView::NavigationLoader::create(move(request));

    auto params = navigation_params_for(response_url);
    params.origin = initial_document->origin();
    auto fetch_request = Web::Fetch::Infrastructure::Request::create();
    fetch_request->set_url_list({ request_url });
    fetch_request->set_referrer(response_url);
    fetch_request->set_redirect_count(2);
    fetch_request->set_text_directive_user_activation(true);
    fetch_request->set_browsing_context_group_has_multiple_contexts(true);
    fetch_request->set_cache_mode(HTTP::CacheMode::Reload);
    params.request = move(fetch_request);
    auto reserved_id = EnvironmentId::generate();
    params.reserved_environment = NavigationEnvironmentDescriptor { .id = reserved_id, .creation_url = request_url, .top_level_creation_url = {}, .top_level_origin = {}, .is_secure_context = true };
    loader->did_finish_navigation_params_creation({
                                                      .navigation_params = move(params),
                                                  },
        {});

    auto population = populate_document(*loader, html_document(), initial_document);
    auto const& initialization = population.document->initialization;
    VERIFY(initialization.window.has<ReusedWindow>());
    EXPECT_EQ(initialization.window.get<ReusedWindow>().document_id, initial_document->id());
    EXPECT_EQ(initialization.environment_id, initial_document->relevant_global_object().relevant_settings_object().id());
    EXPECT_NE(initialization.environment_id, reserved_id);
    EXPECT_EQ(initialization.creation_url, request_url);
    EXPECT_EQ(initialization.referrer, Optional<URL::URL> { response_url });
    EXPECT_EQ(initialization.redirect_count, 2u);
    EXPECT(initialization.navigation_cache_mode == HTTP::CacheMode::Reload);
    EXPECT(initialization.text_directive_user_activation);
    EXPECT(initialization.browsing_context_group_has_multiple_contexts);
}

TEST_CASE(origin_agent_cluster_uses_the_reserved_environments_secure_context_flag)
{
    using namespace Web::HTML;
    auto url = URL::Parser::basic_parse("https://example.com/"sv).release_value();

    for (auto is_secure_context : { false, true }) {
        NavigationPopulationRequest request {};
        request.history_entry.url = url;
        auto loader = WebView::NavigationLoader::create(move(request));

        auto params = navigation_params_for(url);
        params.response->header_list()->append({ "Origin-Agent-Cluster"sv, "?1"sv });
        params.reserved_environment = NavigationEnvironmentDescriptor {
            .id = EnvironmentId::generate(),
            .creation_url = url,
            .top_level_creation_url = url,
            .top_level_origin = url.origin(),
            .is_secure_context = is_secure_context,
        };
        loader->did_finish_navigation_params_creation({
                                                          .navigation_params = move(params),
                                                      },
            {});

        auto population = populate_document(*loader);
        EXPECT_EQ(population.document->initialization.agent_cluster_is_origin_keyed, is_secure_context);
    }
}

TEST_CASE(a_pdf_viewer_uses_its_own_origin_and_policy_for_placement)
{
    using namespace Web::HTML;
    auto url = URL::Parser::basic_parse("https://example.com/file.pdf"sv).release_value();
    NavigationPopulationRequest request {};
    request.history_entry.url = url;
    request.target_snapshot_params.sandboxing_flags = SandboxingFlagSet::SandboxedDownloads;
    auto loader = WebView::NavigationLoader::create(move(request));

    auto params = navigation_params_for(url);
    params.response->header_list()->append({ "Origin-Agent-Cluster"sv, "?1"sv });
    params.coop_enforcement_result.needs_a_browsing_context_group_switch = true;
    params.opener_policy.value = OpenerPolicyValue::SameOrigin;
    auto policy_container = PolicyContainer::create();
    policy_container->embedder_policy.value = EmbedderPolicyValue::RequireCorp;
    params.policy_container = move(policy_container);
    params.final_sandboxing_flag_set = SandboxingFlagSet::SandboxedOrigin | SandboxingFlagSet::SandboxedDownloads;
    loader->did_finish_navigation_params_creation({
                                                      .navigation_params = move(params),
                                                  },
        {});

    auto population = populate_document(*loader, NavigationResponseLoadsADocument { DocumentLoadingAlgorithm::PDF, "application/pdf"_string });
    auto const& viewer = *population.document;
    EXPECT(viewer.initialization.origin.is_opaque());
    EXPECT_EQ(viewer.policy_container.embedder_policy.value, EmbedderPolicyValue::UnsafeNone);
    EXPECT_EQ(viewer.initialization.creation_url, url);
    EXPECT_EQ(viewer.initialization.sandboxing_flags, SandboxingFlagSet::SandboxedDownloads);
    EXPECT_EQ(viewer.initialization.opener_policy.value, OpenerPolicyValue::UnsafeNone);
    EXPECT(!viewer.initialization.new_browsing_context_group_id.has_value());
    EXPECT(!has_reserved_environment(viewer.initialization));
    EXPECT(viewer.response.headers.is_empty());
    VERIFY(viewer.content.has<NavigationPDFViewer>());
    EXPECT_EQ(viewer.content.get<NavigationPDFViewer>().response.url().value(), url);
    EXPECT(!viewer.content.get<NavigationPDFViewer>().response.headers.is_empty());
    VERIFY(loader->history_entry_updates().origin.has_value());
    EXPECT(loader->history_entry_updates().origin->is_same_origin(viewer.initialization.origin));
}

TEST_CASE(an_empty_http_error_is_placed_as_an_opaque_about_error_document)
{
    using namespace Web::HTML;
    auto url = URL::Parser::basic_parse("https://example.com/missing"sv).release_value();
    NavigationPopulationRequest request {};
    request.history_entry.url = url;
    request.navigation_id = "navigation"_utf16;
    auto loader = WebView::NavigationLoader::create(move(request));
    loader->did_finish_navigation_params_creation({
                                                      .navigation_params = NavigationParamsNullOrError { "HTTP error: 404 Not Found"_utf16 },
                                                  },
        {});

    auto population = populate_document(*loader, NavigationErrorPage { .failed_url = url, .message = "HTTP error: 404 Not Found"_utf16 });
    auto const& error_document = *population.document;
    EXPECT_EQ(population.navigation_id, Optional<Utf16String> { "navigation"_utf16 });
    EXPECT_EQ(error_document.navigation_id, Optional<Utf16String> { "navigation"_utf16 });
    EXPECT_EQ(error_document.initialization.creation_url, URL::about_error());
    EXPECT(error_document.initialization.origin.is_opaque());
    EXPECT(!has_reserved_environment(error_document.initialization));
    EXPECT(error_document.response.headers.is_empty());
    VERIFY(error_document.content.has<NavigationErrorPage>());
    auto const& error = error_document.content.get<NavigationErrorPage>();
    EXPECT_EQ(error.failed_url, url);
    EXPECT_EQ(loader->request().history_entry.url, url);
}

TEST_CASE(a_handoff_refused_before_adopting_the_response_body_leaves_the_response_end_to_the_loader)
{
    using namespace Web::HTML;
    auto url = URL::Parser::basic_parse("https://example.com/"sv).release_value();
    for (auto refused : { false, true }) {
        NavigationPopulationRequest request {};
        request.history_entry.url = url;
        request.navigation_id = "navigation"_utf16;
        auto loader = WebView::NavigationLoader::create(move(request));
        auto params = navigation_params_for(url);
        params.webdriver_bidi_network_response = JsonObject {};
        // The rest of the body arrives in the document's process from RequestServer.
        params.response_body = NavigationResponseBodyHandle {};
        loader->did_finish_navigation_params_creation({
                                                          .navigation_params = move(params),
                                                      },
            "context"_string);

        (void)populate_document(*loader);
        if (refused)
            loader->did_refuse_handoff_before_adopting_response_body();
        auto end = loader->take_webdriver_bidi_response_end();
        EXPECT_EQ(end.has_value(), refused);
        if (end.has_value())
            EXPECT_EQ(end->context, "context"sv);
    }
}

TEST_CASE(a_policy_blocked_response_saves_the_request_referrer_and_keeps_the_history_origin)
{
    using namespace Web::HTML;
    auto container = WebView::CanonicalBrowsingContext::create_a_new_top_level_browsing_context_and_document({ 1, 1 });
    auto initial_entry = WebView::CanonicalSessionHistoryEntry::create(WebView::CanonicalDocumentState::create({ 1, 2 }, container.document));
    WebView::CanonicalTraversable traversable { { 1, 3 }, initial_entry };
    traversable.set_active_session_history_entry(initial_entry);
    ReplicatedContainerState embedder { .is_in_document_tree = true, .local_name = "iframe"_utf16_fly_string };
    auto frame_document = WebView::CanonicalBrowsingContext::create_a_new_browsing_context_and_document(container.document.ptr(), embedder, *container.browsing_context->group(), {}, {}).document;
    auto& frame = traversable.append_child(make<WebView::CanonicalNavigable>(CrossProcessId { 1, 5 }, container.document));
    frame.set_active_session_history_entry(WebView::CanonicalSessionHistoryEntry::create(WebView::CanonicalDocumentState::create({ 1, 6 }, frame_document)));

    auto url = URL::Parser::basic_parse("https://example.com/"sv).release_value();
    auto referrer = URL::Parser::basic_parse("https://ladybird.org/"sv).release_value();
    auto history_origin = frame_document->origin();
    NavigationPopulationRequest request {};
    request.history_entry.url = url;
    request.history_entry.document_state.origin = history_origin;
    request.navigation_id = "navigation"_utf16;
    auto loader = WebView::NavigationLoader::create(move(request));

    auto params = navigation_params_for(url);
    auto fetch_request = Web::Fetch::Infrastructure::Request::create();
    fetch_request->set_url_list({ url });
    fetch_request->set_referrer(referrer);
    params.request = move(fetch_request);
    params.response->header_list()->append({ "X-Frame-Options"sv, "DENY"sv });
    loader->did_finish_navigation_params_creation({
                                                      .navigation_params = move(params),
                                                  },
        {});

    auto blocked = loader->check_whether_the_response_creates_its_document(frame, [](auto const&, auto const&, auto const&) { });
    VERIFY(blocked.has_value());
    EXPECT(loader->result().navigation_params.has<WebView::NavigationParams>());
    auto population = populate_document(*loader, frame, blocked.release_value(), WebView::NavigationLoader::IsNavigationFailure::Yes);
    EXPECT(population.document->content.has<NavigationErrorPage>());
    EXPECT(!population.document->navigation_id.has_value());
    EXPECT_EQ(population.navigation_id, Optional<Utf16String> { "navigation"_utf16 });

    auto const& updates = loader->history_entry_updates();
    EXPECT(!updates.origin.has_value());
    VERIFY(updates.request_referrer.has_value());
    EXPECT_EQ(updates.request_referrer->get<URL::URL>(), referrer);
}

TEST_CASE(a_no_content_response_keeps_the_entry_and_has_no_document)
{
    using namespace Web::HTML;
    auto url = URL::Parser::basic_parse("https://example.com/no-content"sv).release_value();

    for (auto status : { u16 { 204 }, u16 { 205 } }) {
        NavigationPopulationRequest request {};
        request.history_entry.url = url;
        auto loader = WebView::NavigationLoader::create(move(request));

        auto params = navigation_params_for(url, status);
        loader->did_finish_navigation_params_creation({
                                                          .navigation_params = move(params),
                                                      },
            {});

        auto population = loader->take_population();
        EXPECT(!population.document.has_value());
        EXPECT(!loader->history_entry_updates().ever_populated);
        EXPECT_EQ(loader->request().history_entry.url, url);
    }
}

TEST_CASE(reload_activation_preserves_history_fields_population_did_not_change)
{
    auto url = URL::Parser::basic_parse("https://example.test/initial"sv).release_value();
    auto replacement_url = URL::Parser::basic_parse("https://example.test/replaced"sv).release_value();
    auto entry = WebView::CanonicalSessionHistoryEntry::create(WebView::CanonicalDocumentState::create({ 1, 2 }));
    WebView::CanonicalTraversable navigable { { 1, 3 }, entry };
    Web::HTML::NavigationPopulationRequest request {};
    request.history_entry.url = url;
    auto loader = WebView::NavigationLoader::create(move(request));
    loader->did_finish_navigation_params_creation({
                                                      .navigation_params = navigation_params_for(url),
                                                  },
        {});
    (void)populate_document(*loader);

    // A synchronous history replacement occupied the target slot while the reload was being populated.
    entry->url = replacement_url;
    entry->classic_history_api_state = Web::HTML::storage_serialization_record_for_undefined();
    entry->directive_state_value = "text=replaced"_string;
    navigable.apply_history_entry_updates(*entry, loader->history_entry_updates());
    EXPECT_EQ(entry->url, replacement_url);
    EXPECT_EQ(entry->classic_history_api_state, Web::HTML::storage_serialization_record_for_undefined());
    EXPECT_EQ(entry->directive_state_value, Optional<String> { "text=replaced"_string });
    EXPECT(entry->document_state->ever_populated);
}

namespace {

// The service worker's end of a navigation body's channel.
class BodySource final
    : public IPC::ConnectionFromClient<ServiceWorkerResponseBodySinkEndpoint, ServiceWorkerResponseBodySourceEndpoint> {
    C_OBJECT_ABSTRACT(BodySource);

public:
    explicit BodySource(NonnullOwnPtr<IPC::Transport> transport)
        : IPC::ConnectionFromClient<ServiceWorkerResponseBodySinkEndpoint, ServiceWorkerResponseBodySourceEndpoint>(*this, move(transport), 1)
    {
    }

    u64 allowed_byte_count() const { return m_allowed_byte_count; }

private:
    virtual void die() override { }
    virtual void allow_delivery_up_to(u64 total_byte_count) override { m_allowed_byte_count = max(m_allowed_byte_count, total_byte_count); }

    u64 m_allowed_byte_count { 0 };
};

enum class ServiceWorkerBodyState {
    Arriving,
    Ended,
    EndedEmpty,
    Failed,
};

struct ServiceWorkerBody {
    NonnullRefPtr<WebView::ServiceWorkerNavigationBody> body;
    NonnullRefPtr<BodySource> source;
};

}

static bool spin_until(Function<bool()> condition)
{
    bool timed_out = false;
    auto timer = Core::Timer::create_single_shot(AK::Duration::from_seconds(10), [&] { timed_out = true; });
    timer->start();
    Core::EventLoop::current().spin_until([&] { return condition() || timed_out; });
    return condition();
}

// A service worker's navigation body, which ended or failed while the loader read its prefix unless it still arrives.
static ServiceWorkerBody service_worker_body(ServiceWorkerBodyState state)
{
    auto handles = MUST(IPC::TransportHandle::create_pair());
    ServiceWorkerBody worker_body {
        .body = MUST(WebView::ServiceWorkerNavigationBody::create(handles.first)),
        .source = adopt_ref(*new BodySource(MUST(handles.second.create_transport()))),
    };
    if (state == ServiceWorkerBodyState::Arriving)
        return worker_body;

    bool prefix_read = false;
    worker_body.body->read_prefix(1445, [&](Optional<ReadonlyBytes>) { prefix_read = true; });
    VERIFY(spin_until([&] { return worker_body.source->allowed_byte_count() > 0; }));
    if (state == ServiceWorkerBodyState::Ended)
        worker_body.source->async_did_read_bytes("<!DOCTYPE html>"sv.bytes());
    worker_body.source->async_did_end(state != ServiceWorkerBodyState::Failed);
    VERIFY(spin_until([&] { return prefix_read; }));
    return worker_body;
}

TEST_CASE(the_document_reports_the_end_of_a_service_worker_body_only_if_the_body_still_arrives)
{
    using namespace Web::HTML;
    Core::EventLoop loop;
    auto url = URL::Parser::basic_parse("https://example.com/"sv).release_value();
    for (auto state : { ServiceWorkerBodyState::Arriving, ServiceWorkerBodyState::Ended, ServiceWorkerBodyState::EndedEmpty, ServiceWorkerBodyState::Failed }) {
        // A PDF viewer's document is inline content, so the PDF's body is the one that ends the response.
        for (auto algorithm : { DocumentLoadingAlgorithm::HTML, DocumentLoadingAlgorithm::PDF }) {
            NavigationPopulationRequest request {};
            request.history_entry.url = url;
            request.navigation_id = "navigation"_utf16;
            auto loader = WebView::NavigationLoader::create(move(request));
            auto params = navigation_params_for(url);
            params.webdriver_bidi_network_response = JsonObject {};
            auto worker_body = service_worker_body(state);
            params.service_worker_response_body = worker_body.body;
            loader->did_finish_navigation_params_creation({
                                                              .navigation_params = move(params),
                                                          },
                "context"_string);

            auto population = populate_document(*loader, NavigationResponseLoadsADocument { algorithm, algorithm == DocumentLoadingAlgorithm::PDF ? "application/pdf"_string : "text/html"_string });
            auto const* viewer = population.document->content.get_pointer<NavigationPDFViewer>();
            auto const& body = viewer ? viewer->response.body : population.document->response.body;
            switch (state) {
            case ServiceWorkerBodyState::Arriving:
                EXPECT(body.has<NavigationResponseBodyStream>());
                break;
            case ServiceWorkerBodyState::Ended:
                EXPECT(body.has<ByteBuffer>() && body.get<ByteBuffer>().bytes() == "<!DOCTYPE html>"sv.bytes());
                break;
            case ServiceWorkerBodyState::EndedEmpty:
            case ServiceWorkerBodyState::Failed:
                EXPECT(body.has<ByteBuffer>() && body.get<ByteBuffer>().is_empty());
                break;
            }

            // A handoff that the document's process refuses gives a handed-off end back to the loader.
            loader->did_refuse_handoff_before_adopting_response_body();
            EXPECT_EQ(loader->take_webdriver_bidi_response_end().has_value(), state == ServiceWorkerBodyState::Arriving);
        }
    }
}
