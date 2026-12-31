/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "HeadlessTest.h"
#include <AK/LexicalPath.h>
#include <LibCore/AnonymousBuffer.h>
#include <LibCore/EventLoop.h>
#include <LibCore/File.h>
#include <LibCore/Timer.h>
#include <LibFetch/Fetch/Fetching/EngineFetching.h>
#include <LibHTTP/HSTS/ParsedHSTSPolicy.h>
#include <LibIPC/Transport.h>
#include <LibRequests/RequestClient.h>
#include <LibTest/TemporaryDirectory.h>
#include <LibTest/TestCase.h>
#include <LibURL/Parser.h>
#include <LibWebCommon/ContentSecurityPolicy/Policy.h>
#include <LibWebCommon/HTML/PolicyContainers.h>
#include <LibWebView/Application.h>
#include <LibWebView/BlobURLStore.h>
#include <LibWebView/BrowsingSession.h>
#include <LibWebView/CanonicalBrowsingContext.h>
#include <LibWebView/CanonicalBrowsingContextGroup.h>
#include <LibWebView/CanonicalDocument.h>
#include <LibWebView/CanonicalEnvironmentSettingsObject.h>
#include <LibWebView/CanonicalSessionHistoryEntry.h>
#include <LibWebView/CanonicalTraversable.h>
#include <LibWebView/CanonicalWindow.h>
#include <LibWebView/FetchController.h>
#include <LibWebView/HSTSStore.h>
#include <LibWebView/NavigationLoader.h>
#include <LibWebView/NavigationParamsCreation.h>
#include <LibWebView/NavigationRequest.h>
#include <LibWebView/WebContentClient.h>

namespace {

using Web::Fetch::Infrastructure::Request;
using Web::Fetch::Infrastructure::Response;
using WebView::FetchController;
using WebView::MayReadLocalFile;
using WebView::NavigationRequestSites;
using WebView::NetworkLoader;

class TestApplication : public Test::HeadlessApplication {
    WEB_VIEW_APPLICATION(TestApplication)

public:
    explicit TestApplication(Optional<ByteString> ladybird_binary_path)
        : Test::HeadlessApplication(move(ladybird_binary_path))
    {
    }

    virtual void create_platform_options(WebView::BrowserOptions& browser_options, WebView::RequestServerOptions&, WebView::WebContentOptions&) override
    {
        browser_options.headless_mode = WebView::HeadlessMode::Test;
        browser_options.disable_sql_database = WebView::DisableSQLDatabase::Yes;
    }
};

static bool has_reserved_environment(Web::HTML::DocumentInitialization const& initialization)
{
    auto const* new_window = initialization.window.get_pointer<Web::HTML::NewWindow>();
    return new_window && new_window->has_reserved_environment;
}

// Runs the event loop until the condition holds. The stand-in RequestServers are not part of it, so a timer keeps the
// loop from sleeping until they have news.
void spin_until(Function<bool()> condition)
{
    auto wake_timer = Core::Timer::create_repeating(AK::Duration::from_milliseconds(10), [] { });
    wake_timer->start();
    Core::EventLoop::current().spin_until(move(condition));
}

// Runs the event loop for a while. What has not happened by then is taken not to happen.
void settle()
{
    bool settled = false;
    auto timer = Core::Timer::create_single_shot(AK::Duration::from_milliseconds(200), [&] { settled = true; });
    timer->start();
    spin_until([&] { return settled; });
}

// The RequestServer end of one client, which records what the client sends and answers only as the test says.
class StandInRequestServer {
public:
    AK_ALLOC_WITH_KMALLOC;

    StandInRequestServer()
    {
        auto pair = MUST(IPC::Transport::create_paired());
        m_client = make_ref_counted<Requests::RequestClient>(move(pair.local), 1);
        m_request_server = MUST(pair.remote_handle.create_transport());
    }

    NonnullRefPtr<Requests::RequestClient> client() const { return *m_client; }

    u64 wait_for_request(StringView method)
    {
        spin_until([&] {
            read();
            return m_started.size() > m_taken_count;
        });
        auto const& started = m_started[m_taken_count++];
        EXPECT_EQ(started.method, method);
        return started.request_id;
    }

    void wait_for_message(StringView message)
    {
        spin_until([&] {
            read();
            return m_messages.contains_slow(message);
        });
    }

    Optional<ByteString> header_of(u64 request_id, StringView name) const
    {
        auto started = m_started.first_matching([&](auto const& started) { return started.request_id == request_id; });
        VERIFY(started.has_value());
        auto header = started->headers.first_matching([&](auto const& header) { return header.name.equals_ignoring_ascii_case(name); });
        return header.map([](auto const& header) { return header.value; });
    }

    ByteBuffer const& body_of(u64 request_id) const
    {
        auto started = m_started.first_matching([&](auto const& started) { return started.request_id == request_id; });
        VERIFY(started.has_value());
        return started->body;
    }

    void disconnect() { m_request_server = nullptr; }

    URL::URL const& url_of(u64 request_id) const
    {
        auto started = m_started.first_matching([&](auto const& started) { return started.request_id == request_id; });
        VERIFY(started.has_value());
        return started->url;
    }

    void send_headers(u64 request_id, u32 status_code, Vector<HTTP::Header> headers = {})
    {
        send(MUST(Messages::RequestClient::HeadersBecameAvailable::static_encode(request_id, URL::about_blank(), move(headers), status_code, Optional<String> {}, Requests::CacheState::NotCached, ByteString {}, false)));
    }

    void send_finished(u64 request_id)
    {
        send(MUST(Messages::RequestClient::RequestFinished::static_encode(request_id, 0, Requests::RequestTimingInfo {}, Optional<Requests::NetworkError> {})));
    }

private:
    struct StartedRequest {
        u64 request_id { 0 };
        ByteString method;
        URL::URL url;
        Vector<HTTP::Header> headers;
        ByteBuffer body;
    };

    void read()
    {
        (void)m_request_server->read_as_many_messages_as_possible_without_blocking([this](auto&& raw_message) {
            auto message = MUST(RequestServerEndpoint::decode_message(raw_message.bytes.bytes(), raw_message.attachments));
            if (message->message_id() == Messages::RequestServer::StartRequest::static_message_id()) {
                auto const& start = static_cast<Messages::RequestServer::StartRequest&>(*message);
                m_started.append({ start.request_id(), start.method(), start.url(), start.request_headers(), start.request_body() });
                m_messages.append(ByteString::formatted("start {}", start.request_id()));
            } else if (message->message_id() == Messages::RequestServer::StopRequest::static_message_id()) {
                auto const& stop = static_cast<Messages::RequestServer::StopRequest&>(*message);
                m_messages.append(ByteString::formatted("stop {}", stop.request_id()));
            } else {
                m_messages.append(message->message_name());
            }
        });
    }

    void send(IPC::MessageBuffer message)
    {
        MUST(message.transfer_message(*m_request_server));
    }

    RefPtr<Requests::RequestClient> m_client;
    OwnPtr<IPC::Transport> m_request_server;
    Vector<StartedRequest> m_started;
    size_t m_taken_count { 0 };
    Vector<ByteString> m_messages;
};

// The stand-in RequestServer of each client the loader asks for, in the order it asks.
struct Clients {
    Vector<Optional<NavigationRequestSites>> sites;
    Vector<NonnullOwnPtr<StandInRequestServer>> request_servers;

    NonnullRefPtr<NetworkLoader> loader(NetworkLoader::ContentBlocking content_blocking = NetworkLoader::ContentBlocking::Disabled, MayReadLocalFile may_read_local_file = MayReadLocalFile::No)
    {
        auto provider = [this](Optional<NavigationRequestSites> const& requested_sites) -> ErrorOr<NonnullRefPtr<WebView::PartitionedRequestServerClient>> {
            sites.append(requested_sites);
            auto request_server = make<StandInRequestServer>();
            auto client = WebView::PartitionedRequestServerClient::create_for_testing(request_server->client(), static_cast<int>(request_servers.size()) + 1, requested_sites);
            request_servers.append(move(request_server));
            return client;
        };
        return NetworkLoader::create(move(provider), content_blocking, may_read_local_file);
    }

    StandInRequestServer& wait_for_request_server(size_t index)
    {
        spin_until([&] { return request_servers.size() > index; });
        return *request_servers[index];
    }
};

struct Outcome : RefCounted<Outcome> {
    Vector<NonnullRefPtr<Response const>> responses;
};

FetchController::FetchAlgorithms recording(NonnullRefPtr<Outcome> const& outcome)
{
    return {
        .process_response = [outcome](auto response, auto) { outcome->responses.append(move(response)); },
        .on_violation = {},
        .on_transport_activity = {},
    };
}

NonnullRefPtr<Request> navigation_request(StringView url)
{
    auto request = Request::create();
    request->set_url_list({ URL::Parser::basic_parse(url).release_value() });
    request->set_mode(Request::Mode::Navigate);
    request->set_destination(Request::Destination::Document);
    request->set_redirect_mode(Request::RedirectMode::Manual);
    request->set_credentials_mode(Request::CredentialsMode::Include);
    request->set_origin(URL::Origin::create_opaque());
    request->set_policy_container(Web::HTML::PolicyContainer::create());
    request->set_referrer(Request::Referrer::NoReferrer);
    return request;
}

NavigationRequestSites sites_of(StringView site)
{
    return { .top_level_site = Utf16String::from_utf8(site), .frame_site = Utf16String::from_utf8(site) };
}

NavigationRequestSites sites_of(StringView top_level_site, StringView frame_site)
{
    return { .top_level_site = Utf16String::from_utf8(top_level_site), .frame_site = Utf16String::from_utf8(frame_site) };
}

URL::Origin origin_of(StringView url)
{
    return URL::Parser::basic_parse(url)->origin();
}

NonnullRefPtr<WebView::CanonicalSessionHistoryEntry> initial_history_entry()
{
    return MUST(WebView::CanonicalSessionHistoryEntry::create_from_descriptor(Web::HTML::create_initial_session_history_entry_descriptor({}, {}, {}, {})));
}

WebView::CanonicalBrowsingContext::BrowsingContextAndDocument give_active_document(WebView::CanonicalTraversable& traversable, URL::Origin origin)
{
    auto top_level = WebView::CanonicalBrowsingContext::create_a_new_top_level_browsing_context_and_document({});
    top_level.document->set_origin_for_testing(move(origin));
    traversable.set_active_session_history_entry(WebView::CanonicalSessionHistoryEntry::create(WebView::CanonicalDocumentState::create({}, top_level.document)));
    return top_level;
}

WebView::CanonicalNavigable& append_iframe(WebView::CanonicalTraversable& traversable, WebView::CanonicalBrowsingContext::BrowsingContextAndDocument const& container, Vector<Web::ContentSecurityPolicy::SerializedPolicy> container_document_csp_list = {})
{
    WebView::CanonicalNavigableContainer embedder {
        .node_document = container.document,
        .element = { .is_in_document_tree = true, .local_name = "iframe"_utf16_fly_string },
        .reported_node_document_policy_container = { .csp_list = move(container_document_csp_list), .embedder_policy = {}, .referrer_policy = {}, .force_load_at_top = false, .insecure_requests_policy = {}, .upgrade_insecure_navigations_set = {} },
    };
    auto frame_document = WebView::CanonicalBrowsingContext::create_a_new_browsing_context_and_document(container.document.ptr(), embedder, *container.browsing_context->group(), {}, {}).document;
    auto& frame = traversable.append_child(make<WebView::CanonicalNavigable>(Web::HTML::CrossProcessId { 2, 1 }, move(embedder)));
    frame.set_active_session_history_entry(WebView::CanonicalSessionHistoryEntry::create(WebView::CanonicalDocumentState::create({}, frame_document)));
    frame.set_hosted_state({
        .active_document_is_fully_active = true,
        .is_closing = false,
        .delays_the_load_event_of_its_container = false,
        .compositor_context_id = {},
    });
    return frame;
}

// The settings of the document as its process would serialize them, but with an origin of its own choosing.
Web::HTML::SerializedEnvironmentSettingsObject settings_claiming_an_origin(WebView::CanonicalDocument const& document, URL::Origin const& claimed_origin)
{
    auto claimed_url = URL::Parser::basic_parse(claimed_origin.serialize()).release_value();
    return {
        .id = document.relevant_global_object().relevant_settings_object().id(),
        .environment = { .creation_url = claimed_url, .top_level_creation_url = claimed_url, .top_level_origin = claimed_origin },
        .api_base_url = claimed_url,
        .origin = claimed_origin,
        .has_cross_site_ancestor = false,
        .is_part_of_the_browser = false,
        .policy_container = {},
        .cross_origin_isolated_capability = Web::HTML::CanUseCrossOriginIsolatedAPIs::No,
        .prohibits_mixed_security_contexts = Web::MixedContent::ProhibitsMixedSecurityContexts::DoesNotRestrictMixedSecurityContexts,
        .agent_cluster_id = {},
        .agent_cluster_cross_origin_isolation_mode = Web::HTML::CrossOriginIsolationMode::None,
        .time_origin = 0,
        .global = Web::HTML::SerializedWindow {
            .associated_document = { .url = claimed_url, .fallback_base_url = claimed_url, .site_for_cookies = claimed_origin, .relevant_settings_object_is_secure_context = false, .relevant_settings_object_policy_container = {} },
            .navigable_is_top_level = true,
        },
    };
}

Web::HTML::NavigationPopulationRequest population_request(WebView::CanonicalNavigable const& navigable, StringView url, Web::HTML::NavigationSourceSnapshot source_snapshot_params = Web::HTML::create_navigation_source_snapshot_without_a_source_document())
{
    auto history_entry = Web::HTML::create_pending_session_history_entry_descriptor(Web::HTML::create_initial_session_history_entry_descriptor({}, {}, {}, {}));
    history_entry.url = URL::Parser::basic_parse(url).release_value();
    return {
        .navigable_id = navigable.id(),
        .history_entry = move(history_entry),
        .source_snapshot_params = move(source_snapshot_params),
        .target_snapshot_params = {},
        .csp_navigation_type = Web::ContentSecurityPolicy::Directives::NavigationType::Other,
        .history_handling = Web::HTML::HistoryHandlingBehavior::Push,
        .user_involvement = Web::HTML::UserNavigationInvolvement::None,
        .navigation_id = Utf16String::from_utf8("navigation"sv),
        .navigation_timing_type = Web::Bindings::NavigationTimingType::Navigate,
    };
}

WebView::OngoingNavigation expected_ongoing_navigation(Web::HTML::NavigationPopulationRequest const& request)
{
    if (request.navigation_id.has_value())
        return *request.navigation_id;
    return Empty {};
}

// Creates the navigation's request, with the reserved client of its first hop, as the UI process would.
// What the UI process records of the source navigable's active document when it admits a navigation.
RefPtr<Web::Fetch::Infrastructure::ClientContextSnapshot const> source_client_context(WebView::CanonicalNavigable const& source_navigable, Web::HTML::NavigationSourceSnapshot const& source_snapshot_params)
{
    return WebView::navigation_source_client_context(source_navigable, *source_snapshot_params.fetch_client);
}

NonnullRefPtr<Request> canonical_navigation_request(WebView::CanonicalNavigable const& navigable, Web::HTML::NavigationPopulationRequest const& population_request, WebView::CanonicalNavigable const* source_navigable = nullptr)
{
    auto request = MUST(WebView::create_a_navigation_request(navigable, population_request, source_navigable ? source_client_context(*source_navigable, population_request.source_snapshot_params) : nullptr));
    request->set_reserved_client_snapshot(WebView::create_a_navigation_reserved_client(navigable, request->current_url()).context);
    return request;
}

Vector<Optional<NavigationRequestSites>> sites_of_a_redirected_fetch(NonnullRefPtr<Request> request, StringView redirect_url)
{
    Clients clients;
    auto outcome = make_ref_counted<Outcome>();
    auto fetch = WebView::fetch(WebView::Application::default_session(), move(request), clients.loader(), FetchController::ResponseBody::LeftInRequestServer, FetchController::ManualRedirects::Processed, recording(outcome));

    auto& first = clients.wait_for_request_server(0);
    first.send_headers(first.wait_for_request("GET"sv), 302, { { "Location"sv, redirect_url } });
    spin_until([&] { return outcome->responses.size() == 1; });

    fetch->process_the_next_manual_redirect();
    auto second_request = first.wait_for_request("GET"sv);
    first.send_headers(second_request, 200);
    first.send_finished(second_request);
    spin_until([&] { return outcome->responses.size() == 2; });
    return clients.sites;
}

NonnullRefPtr<WebView::NavigationParamsCreation> fetch_navigation_params(WebView::CanonicalNavigable& traversable, StringView url, Clients& clients, Vector<WebView::NavigationPopulationResult>& results, Web::HTML::SandboxingFlagSet target_sandboxing_flags = {}, Web::HTML::DocumentResource resource = {}, WebView::NavigationParamsCreation::OtherProcessSteps other_process_steps = {}, WebView::AllowPOST allow_POST = WebView::AllowPOST::Yes)
{
    auto request = population_request(traversable, url);
    request.target_snapshot_params.sandboxing_flags = target_sandboxing_flags;
    request.history_entry.document_state.resource = move(resource);
    return WebView::NavigationParamsCreation::start(WebView::Application::default_session(), traversable, request, expected_ongoing_navigation(request), nullptr, allow_POST, move(other_process_steps), clients.loader(), [&results](auto result) { results.append(move(result)); }).release_nonnull();
}

void redirect(StandInRequestServer& request_server, StringView location, Vector<HTTP::Header> headers = {})
{
    headers.append({ "Location"sv, location });
    request_server.send_headers(request_server.wait_for_request("GET"sv), 302, move(headers));
}

}

TEST_CASE(a_cross_site_redirect_gets_a_client_for_each_site)
{
    Test::HeadlessTestEnvironment environment { "TestNavigationFetchRedirect"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());

    Clients clients;
    auto outcome = make_ref_counted<Outcome>();
    auto fetch = WebView::fetch(WebView::Application::default_session(), navigation_request("http://a.test/"sv), clients.loader(), FetchController::ResponseBody::LeftInRequestServer, FetchController::ManualRedirects::Processed, recording(outcome));

    auto& a = clients.wait_for_request_server(0);
    auto a_request = a.wait_for_request("GET"sv);
    EXPECT_EQ(a.header_of(a_request, "Accept"sv), Optional<ByteString> { "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8"sv });
    EXPECT(a.header_of(a_request, "Accept-Language"sv).has_value());
    a.send_headers(a_request, 302, { { "Location"sv, "http://b.test/next"sv } });
    spin_until([&] { return outcome->responses.size() == 1; });
    EXPECT_EQ(outcome->responses[0]->status(), 302);

    fetch->process_the_next_manual_redirect();
    auto& b = clients.wait_for_request_server(1);
    auto b_request = b.wait_for_request("GET"sv);
    EXPECT_EQ(b.url_of(b_request).serialize_path(), "/next"sv);
    b.send_headers(b_request, 200);
    b.send_finished(b_request);
    spin_until([&] { return outcome->responses.size() == 2; });

    EXPECT_EQ(outcome->responses[1]->status(), 200);
    EXPECT(clients.sites == (Vector<Optional<NavigationRequestSites>> { sites_of("http://a.test"sv), sites_of("http://b.test"sv) }));
}

TEST_CASE(a_redirect_after_its_request_server_dies_gets_another_client)
{
    Test::HeadlessTestEnvironment environment { "TestNavigationFetchRedirectAfterDisconnect"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());

    Clients clients;
    auto outcome = make_ref_counted<Outcome>();
    auto fetch = WebView::fetch(WebView::Application::default_session(), navigation_request("http://a.test/"sv), clients.loader(), FetchController::ResponseBody::LeftInRequestServer, FetchController::ManualRedirects::Processed, recording(outcome));

    auto& a = clients.wait_for_request_server(0);
    auto a_request = a.wait_for_request("GET"sv);
    a.send_headers(a_request, 302, { { "Location"sv, "http://a.test/next"sv } });
    a.send_finished(a_request);
    spin_until([&] { return outcome->responses.size() == 1; });
    a.disconnect();
    settle();

    fetch->process_the_next_manual_redirect();
    auto& replacement = clients.wait_for_request_server(1);
    auto next_request = replacement.wait_for_request("GET"sv);
    EXPECT_EQ(replacement.url_of(next_request).serialize_path(), "/next"sv);
    replacement.send_headers(next_request, 200);
    replacement.send_finished(next_request);
    spin_until([&] { return outcome->responses.size() == 2; });
    EXPECT_EQ(outcome->responses[1]->status(), 200);
}

TEST_CASE(a_redirect_that_http_redirect_fetch_turns_down_ends_the_fetch_with_its_response)
{
    Test::HeadlessTestEnvironment environment { "TestNavigationFetchRedirectLimit"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());

    Clients clients;
    auto outcome = make_ref_counted<Outcome>();
    auto fetch = WebView::fetch(WebView::Application::default_session(), navigation_request("http://a.test/"sv), clients.loader(), FetchController::ResponseBody::LeftInRequestServer, FetchController::ManualRedirects::Processed, recording(outcome));

    // The 21st redirect is one more than HTTP-redirect fetch follows.
    auto& request_server = clients.wait_for_request_server(0);
    for (size_t redirect_count = 1; redirect_count <= 21; ++redirect_count) {
        request_server.send_headers(request_server.wait_for_request("GET"sv), 302, { { "Location"sv, "http://a.test/"sv } });
        spin_until([&] { return outcome->responses.size() == redirect_count; });
        fetch->process_the_next_manual_redirect();
    }
    spin_until([&] { return outcome->responses.size() == 22; });
    EXPECT(outcome->responses[21]->is_network_error());
}

TEST_CASE(a_navigation_upgraded_by_hsts_obtains_its_responses_opener_policy)
{
    Test::HeadlessTestEnvironment environment { "TestNavigationParamsCreationHSTS"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());
    auto& session = WebView::Application::default_session();
    VERIFY(session.hsts_store);
    session.hsts_store->store_policy("hsts.test"_string, { .max_age = AK::Duration::from_seconds(3600) });

    WebView::CanonicalTraversable traversable { { 1, 1 }, initial_history_entry() };
    (void)give_active_document(traversable, URL::Origin::create_opaque());

    Clients clients;
    Vector<WebView::NavigationPopulationResult> results;
    auto creation = fetch_navigation_params(traversable, "http://hsts.test/"sv, clients, results);
    auto& request_server = clients.wait_for_request_server(0);
    auto request_id = request_server.wait_for_request("GET"sv);
    EXPECT_EQ(request_server.url_of(request_id).scheme(), "https"sv);
    EXPECT(clients.sites == (Vector<Optional<NavigationRequestSites>> { sites_of("https://hsts.test"sv) }));
    request_server.send_headers(request_id, 200, { { "Cross-Origin-Opener-Policy"sv, "same-origin"sv } });
    spin_until([&] { return results.size() == 1; });

    auto const* params = results[0].navigation_params.get_pointer<WebView::NavigationParams>();
    VERIFY(params);
    EXPECT(params->opener_policy.value == Web::HTML::OpenerPolicyValue::SameOrigin);
    VERIFY(params->reserved_environment.has_value());
    EXPECT_EQ(params->reserved_environment->creation_url.scheme(), "https"sv);
}

TEST_CASE(the_window_of_a_fetched_document_takes_the_navigations_reserved_environment_id)
{
    Test::HeadlessTestEnvironment environment { "TestNavigationParamsReservedEnvironment"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());

    WebView::CanonicalTraversable traversable { { 1, 1 }, initial_history_entry() };
    (void)give_active_document(traversable, URL::Origin::create_opaque());

    Clients clients;
    Vector<WebView::NavigationPopulationResult> results;
    auto creation = fetch_navigation_params(traversable, "http://a.test/"sv, clients, results);
    auto& request_server = clients.wait_for_request_server(0);
    request_server.send_headers(request_server.wait_for_request("GET"sv), 200);
    spin_until([&] { return results.size() == 1; });
    auto const* params = results[0].navigation_params.get_pointer<WebView::NavigationParams>();
    VERIFY(params);
    VERIFY(params->reserved_environment.has_value());
    auto reserved_environment_id = params->reserved_environment->id;

    auto loader = WebView::NavigationLoader::create(population_request(traversable, "http://a.test/"sv));
    loader->did_finish_navigation_params_creation(move(results[0]), {});
    auto const& navigation_params = loader->choose_the_document(Web::HTML::NavigationResponseLoadsADocument { Web::HTML::DocumentLoadingAlgorithm::HTML, "text/html"_string }, WebView::NavigationLoader::IsNavigationFailure::No, {}).navigation_params;
    auto [document, initialization] = traversable.create_and_initialize_a_document(navigation_params, { 1, 2 });
    loader->did_place_document(*document, move(initialization));

    EXPECT(document->relevant_global_object().relevant_settings_object().id() == reserved_environment_id);
    auto population = loader->take_population();
    VERIFY(population.document.has_value());
    EXPECT(has_reserved_environment(population.document->initialization));
    EXPECT(population.document->initialization.environment_id == reserved_environment_id);
}

TEST_CASE(the_pdf_viewer_uses_its_own_document_params_and_keeps_the_pdf_response)
{
    Test::HeadlessTestEnvironment environment { "TestPDFNavigationParams"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());

    WebView::CanonicalTraversable traversable { { 1, 1 }, initial_history_entry() };
    (void)give_active_document(traversable, origin_of("https://a.test/"sv));

    auto request = population_request(traversable, "https://b.test/file.pdf"sv);
    Clients clients;
    Vector<WebView::NavigationPopulationResult> results;
    auto creation = fetch_navigation_params(traversable, "https://b.test/file.pdf"sv, clients, results);
    auto& request_server = clients.wait_for_request_server(0);
    request_server.send_headers(request_server.wait_for_request("GET"sv), 200, {
                                                                                   { "Content-Type"sv, "application/pdf"sv },
                                                                                   { "Content-Security-Policy"sv, "sandbox"sv },
                                                                                   { "Cross-Origin-Opener-Policy"sv, "same-origin"sv },
                                                                                   { "Origin-Agent-Cluster"sv, "?1"sv },
                                                                               });
    spin_until([&] { return results.size() == 1; });

    auto const& fetched = results[0].navigation_params.get<WebView::NavigationParams>();
    VERIFY(fetched.reserved_environment.has_value());
    auto reserved_environment_id = fetched.reserved_environment->id;
    VERIFY(!fetched.policy_container->csp_list.policies().is_empty());
    VERIFY(fetched.opener_policy.value == Web::HTML::OpenerPolicyValue::SameOrigin);
    VERIFY(fetched.request);
    auto fetched_request_referrer = fetched.request->referrer();

    auto loader = WebView::NavigationLoader::create(request);
    loader->did_finish_navigation_params_creation(move(results[0]), {});
    auto const& navigation_params = loader->choose_the_document(Web::HTML::NavigationResponseLoadsADocument { Web::HTML::DocumentLoadingAlgorithm::PDF, "application/pdf"_string }, WebView::NavigationLoader::IsNavigationFailure::No, {}).navigation_params;
    auto [document, initialization] = traversable.create_and_initialize_a_document(navigation_params, { 1, 2 });
    loader->did_place_document(*document, move(initialization));

    EXPECT(document->origin().is_opaque());
    EXPECT(document->active_sandboxing_flag_set() == Web::HTML::SandboxingFlagSet {});
    EXPECT_EQ(&document->browsing_context(), &traversable.active_browsing_context());
    EXPECT(document->opener_policy().value == Web::HTML::OpenerPolicyValue::UnsafeNone);

    auto population = loader->take_population();
    VERIFY(population.document.has_value());
    auto const& handed_over = *population.document;
    EXPECT(handed_over.initialization.origin.is_same_origin(document->origin()));
    EXPECT(handed_over.initialization.sandboxing_flags == document->active_sandboxing_flag_set());
    EXPECT(handed_over.policy_container.csp_list.is_empty());
    EXPECT(!has_reserved_environment(handed_over.initialization));
    EXPECT(handed_over.initialization.environment_id == document->relevant_global_object().relevant_settings_object().id());
    EXPECT(handed_over.initialization.environment_id != reserved_environment_id);
    EXPECT(!handed_over.initialization.referrer.has_value());
    EXPECT(handed_over.fetch_timing_info.has_value());
    EXPECT(handed_over.response.headers.is_empty());
    EXPECT(handed_over.response.body.has<Empty>());
    EXPECT_EQ(handed_over.initialization.creation_url.serialize(), "https://b.test/file.pdf"sv);
    auto const& pdf = population.document->content.get<Web::HTML::NavigationPDFViewer>();
    EXPECT(pdf.response.body.has<Web::HTML::NavigationResponseBodyHandle>());
    EXPECT_EQ(pdf.response.url_list.last().serialize(), "https://b.test/file.pdf"sv);
    VERIFY(loader->history_entry_updates().request_referrer.has_value());
    EXPECT_EQ(*loader->history_entry_updates().request_referrer, fetched_request_referrer);
}

TEST_CASE(a_rewritten_url_needs_its_own_read_permission)
{
    Test::HeadlessTestEnvironment environment { "TestRewrittenURLPermission"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());

    class ReadableURLs final : public Web::Fetch::Fetching::URLSet {
    public:
        virtual bool contains(URL::URL const& url) const override { return url.serialize() == "https://a.test/page?ref=x"sv; }
    };

    auto origin = URL::Parser::basic_parse("https://b.test/"sv)->origin();
    Web::Fetch::Fetching::set_urls_readable_by_origin(origin, adopt_ref(*new ReadableURLs));
    WebView::Application::settings().apply_changes(R"({"contentBlockers":{"customFilters":"/page$removeparam=ref"}})"sv);
    ScopeGuard clear_settings = [&] {
        WebView::Application::settings().apply_changes(R"({"contentBlockers":{"customFilters":""}})"sv);
        Web::Fetch::Fetching::set_urls_readable_by_origin(origin, nullptr);
    };

    auto request = Request::create();
    request->set_url_list({ URL::Parser::basic_parse("https://a.test/page?ref=x"sv).release_value() });
    request->set_origin(origin);
    request->set_mode(Request::Mode::CORS);
    request->set_initiator_type(Request::InitiatorType::Fetch);
    request->set_use_cors_preflight(true);
    request->set_policy_container(Web::HTML::PolicyContainer::create());
    request->set_referrer(Request::Referrer::NoReferrer);

    Clients clients;
    auto outcome = make_ref_counted<Outcome>();
    auto fetch = WebView::fetch(WebView::Application::default_session(), move(request), clients.loader(NetworkLoader::ContentBlocking::Enabled), FetchController::ResponseBody::Delivered, FetchController::ManualRedirects::NotProcessed, recording(outcome));
    auto& server = clients.wait_for_request_server(0);
    auto id = server.wait_for_request("OPTIONS"sv);
    EXPECT_EQ(server.url_of(id).serialize(), "https://a.test/page"sv);
    server.send_headers(id, 200);
    server.send_finished(id);
    spin_until([&] { return outcome->responses.size() == 1; });
    EXPECT(outcome->responses[0]->is_network_error());
}

TEST_CASE(a_blocked_request_gets_no_client)
{
    Test::HeadlessTestEnvironment environment { "TestNavigationFetchBlocked"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());

    WebView::Application::settings().apply_changes(R"({"contentBlockers":{"customFilters":"||blocked.test^"}})"sv);
    ScopeGuard clear_filters = [] { WebView::Application::settings().apply_changes(R"({"contentBlockers":{"customFilters":""}})"sv); };

    Clients clients;
    auto outcome = make_ref_counted<Outcome>();
    auto fetch = WebView::fetch(WebView::Application::default_session(), navigation_request("http://blocked.test/"sv), clients.loader(NetworkLoader::ContentBlocking::Enabled), FetchController::ResponseBody::LeftInRequestServer, FetchController::ManualRedirects::Processed, recording(outcome));
    spin_until([&] { return outcome->responses.size() == 1; });

    EXPECT(outcome->responses[0]->is_network_error());
    EXPECT(clients.sites.is_empty());
}

TEST_CASE(a_request_under_a_proxy_autoconfig_fails_without_a_client)
{
    Test::HeadlessTestEnvironment environment { "TestNavigationFetchProxyAutoconfig"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());

    Clients clients;
    auto loader = clients.loader();
    loader->set_uses_proxy_autoconfig();
    auto outcome = make_ref_counted<Outcome>();
    auto fetch = WebView::fetch(WebView::Application::default_session(), navigation_request("http://a.test/"sv), loader, FetchController::ResponseBody::LeftInRequestServer, FetchController::ManualRedirects::Processed, recording(outcome));
    spin_until([&] { return outcome->responses.size() == 1; });

    EXPECT(outcome->responses[0]->is_network_error());
    EXPECT(clients.sites.is_empty());
}

TEST_CASE(a_request_under_a_site_without_content_blocking_is_not_filtered)
{
    Test::HeadlessTestEnvironment environment { "TestNavigationFetchUnblockedSite"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());

    WebView::Application::settings().apply_changes(R"({"contentBlockers":{"customFilters":"||blocked.test^"}})"sv);
    ScopeGuard clear_filters = [] { WebView::Application::settings().apply_changes(R"({"contentBlockers":{"customFilters":""}})"sv); };

    WebView::CanonicalTraversable traversable { { 1, 1 }, initial_history_entry() };
    (void)give_active_document(traversable, origin_of("http://a.test/"sv));

    Clients clients;
    auto loader = clients.loader(NetworkLoader::ContentBlocking::Enabled);
    HashTable<String> sites_without_content_blocking;
    sites_without_content_blocking.set("blocked.test"_string);
    loader->set_sites_without_content_blocking(move(sites_without_content_blocking));

    auto outcome = make_ref_counted<Outcome>();
    auto fetch = WebView::fetch(WebView::Application::default_session(), canonical_navigation_request(traversable, population_request(traversable, "http://blocked.test/"sv)), loader, FetchController::ResponseBody::LeftInRequestServer, FetchController::ManualRedirects::Processed, recording(outcome));
    (void)clients.wait_for_request_server(0).wait_for_request("GET"sv);
    EXPECT(clients.sites == (Vector<Optional<NavigationRequestSites>> { sites_of("http://blocked.test"sv) }));
}

TEST_CASE(a_navigation_to_a_local_file_reads_it_only_when_it_may)
{
    Test::HeadlessTestEnvironment environment { "TestNavigationFetchFile"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());

    Test::TemporaryDirectory directory { "TestNavigationFetchFile"sv };
    auto path = directory.path().append("page.html"sv).string();
    auto file = TRY_OR_FAIL(Core::File::open(path, Core::File::OpenMode::Write));
    TRY_OR_FAIL(file->write_until_depleted("<p>local</p>"sv.bytes()));
    file->close();
    auto url = ByteString::formatted("file://{}", path);
    auto directory_url = ByteString::formatted("file://{}", directory.path().string());

    auto create_with = [&](StringView url, MayReadLocalFile may_read_local_file) {
        WebView::CanonicalTraversable traversable { { 1, 1 }, initial_history_entry() };
        (void)give_active_document(traversable, URL::Origin::create_opaque());

        Clients clients;
        Vector<WebView::NavigationPopulationResult> results;
        auto request = population_request(traversable, url);
        auto creation = WebView::NavigationParamsCreation::start(WebView::Application::default_session(), traversable, request, expected_ongoing_navigation(request), nullptr, WebView::AllowPOST::Yes, {}, clients.loader(NetworkLoader::ContentBlocking::Disabled, may_read_local_file), [&results](auto result) { results.append(move(result)); });
        spin_until([&] { return results.size() == 1; });
        EXPECT(clients.sites.is_empty());
        return move(results[0].navigation_params);
    };

    auto allowed = create_with(url, MayReadLocalFile::Yes);
    auto const* params = allowed.get_pointer<WebView::NavigationParams>();
    VERIFY(params);
    EXPECT_EQ(StringView { params->response_body.get<ByteBuffer>().bytes() }, "<p>local</p>"sv);
    auto headers = params->response->header_list();
    EXPECT_EQ(headers->get("Content-Type"sv), Optional<ByteString> { "text/html"sv });
    EXPECT(headers->get("Last-Modified"sv).has_value());

    EXPECT(create_with(url, MayReadLocalFile::No).has<Web::HTML::NavigationParamsNullOrError>());
    EXPECT(create_with(directory_url, MayReadLocalFile::Yes).has<Web::HTML::NavigationParamsNullOrError>());
}

TEST_CASE(navigation_to_a_local_file_with_an_unknown_type)
{
    Test::HeadlessTestEnvironment environment { "TestNavigationFetchFileType"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());
    Test::TemporaryDirectory directory { "TestNavigationFetchFileType"sv };

    auto check = [&](StringView name, StringView contents, StringView expected_type) {
        auto path = directory.path().append(name).string();
        auto file = TRY_OR_FAIL(Core::File::open(path, Core::File::OpenMode::Write));
        TRY_OR_FAIL(file->write_until_depleted(contents.bytes()));
        file->close();

        Clients clients;
        auto loader = clients.loader(NetworkLoader::ContentBlocking::Disabled, MayReadLocalFile::Yes);
        auto request = navigation_request(ByteString::formatted("file://{}", path));
        auto outcome = make_ref_counted<Outcome>();
        auto fetch = WebView::fetch(WebView::Application::default_session(), move(request), loader, FetchController::ResponseBody::Delivered, FetchController::ManualRedirects::Processed, recording(outcome));
        spin_until([&] { return outcome->responses.size() == 1; });
        EXPECT_EQ(outcome->responses[0]->header_list()->get("Content-Type"sv), Optional<ByteString> { expected_type });
    };

    check("text.log"sv, "one\ntwo\n"sv, "text/plain"sv);
    check("binary.log"sv, "one\0two"sv, "application/octet-stream"sv);
    check("text.xyz"sv, "<!DOCTYPE html><b>text</b>"sv, "text/plain"sv);
    check("binary.xyz"sv, "\x01\x02"sv, "application/octet-stream"sv);
    check("text.BIN"sv, "one\n"sv, "application/octet-stream"sv);
    check("binary.txt"sv, "one\0two"sv, "text/plain"sv);
}

TEST_CASE(a_navigation_to_a_bundled_resource_is_fetched_only_for_one_of_the_browsers_own_pages)
{
    Test::HeadlessTestEnvironment environment { "TestNavigationFetchResource"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());

    auto create_from = [&](StringView source_url, URL::Origin origin) {
        WebView::CanonicalTraversable traversable { { 1, 1 }, initial_history_entry() };
        (void)give_active_document(traversable, URL::Origin::create_opaque());
        auto url = URL::Parser::basic_parse(source_url).release_value();
        auto top_level = WebView::CanonicalBrowsingContext::create_a_new_top_level_browsing_context_and_document({});
        auto document = WebView::CanonicalDocument::create({ 1, 3 }, url, origin, top_level.browsing_context, top_level.document->relevant_global_object(), {}, WebView::CanonicalDocument::IsInitialAboutBlank::No);
        traversable.set_active_session_history_entry(WebView::CanonicalSessionHistoryEntry::create(WebView::CanonicalDocumentState::create({}, document)));

        auto source_snapshot_params = Web::HTML::create_navigation_source_snapshot_without_a_source_document();
        source_snapshot_params.fetch_client = settings_claiming_an_origin(*document, origin_of("http://a.test/"sv));
        auto request = population_request(traversable, "resource://ladybird/ladybird.css"sv, source_snapshot_params);

        Clients clients;
        Vector<WebView::NavigationPopulationResult> results;
        auto creation = WebView::NavigationParamsCreation::start(WebView::Application::default_session(), traversable, request, expected_ongoing_navigation(request), source_client_context(traversable, request.source_snapshot_params), WebView::AllowPOST::Yes, {}, clients.loader(), [&results](auto result) { results.append(move(result)); });
        spin_until([&] { return results.size() == 1; });
        EXPECT(clients.sites.is_empty());
        return move(results[0].navigation_params);
    };

    EXPECT(create_from("about:version"sv, URL::Origin::create_opaque()).has<WebView::NavigationParams>());
    EXPECT(create_from("about:blank"sv, URL::Origin::create_opaque()).has<Web::HTML::NavigationParamsNullOrError>());
    EXPECT(create_from("http://a.test/"sv, origin_of("http://a.test/"sv)).has<Web::HTML::NavigationParamsNullOrError>());
}

TEST_CASE(a_blob_url_is_fetched_from_the_sessions_store)
{
    Test::HeadlessTestEnvironment environment { "TestNavigationFetchBlob"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());
    auto& session = WebView::Application::default_session();
    VERIFY(session.blob_url_store);

    auto origin = URL::Parser::basic_parse("http://a.test/"sv)->origin();
    auto data = TRY_OR_FAIL(Core::AnonymousBuffer::create_with_size(4));
    "blob"sv.bytes().copy_to(Bytes { data.data<u8>(), data.size() });
    Web::FileAPI::SerializedBlobURLEntry entry {
        .object = Web::FileAPI::SerializedBlobURLEntry::Blob { .token = 0, .type = "text/plain"_string, .data = move(data) },
        .origin = origin,
        .environment_policy_container = {},
    };
    auto url_string = session.blob_url_store->add_an_entry(move(entry), { origin }, WeakPtr<WebView::WebContentClient> {}).url.to_utf8();
    auto url = url_string.bytes_as_string_view();

    Clients clients;
    auto outcome = make_ref_counted<Outcome>();
    auto fetch = WebView::fetch(session, navigation_request(url), clients.loader(), FetchController::ResponseBody::LeftInRequestServer, FetchController::ManualRedirects::Processed, recording(outcome));
    spin_until([&] { return outcome->responses.size() == 1; });

    EXPECT(!outcome->responses[0]->is_network_error());
    EXPECT_EQ(outcome->responses[0]->header_list()->get("Content-Type"sv), Optional<ByteString> { "text/plain"sv });
    EXPECT(clients.sites.is_empty());
}

TEST_CASE(the_hub_bounds_shared_worker_files_and_leaves_blobs_in_their_entries)
{
    Test::HeadlessTestEnvironment environment { "TestLocalSharedWorkerScripts"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());
    auto& session = WebView::Application::default_session();
    WebView::CanonicalTraversable traversable { { 1, 1 }, initial_history_entry() };
    auto origin = origin_of("http://a.test/"sv);
    (void)give_active_document(traversable, origin);

    auto fetch_script = [&](StringView url) {
        auto request = Request::create();
        request->set_url_list({ URL::Parser::basic_parse(url).release_value() });
        request->set_destination(Request::Destination::SharedWorker);
        request->set_origin(request->current_url().origin());
        request->set_policy_container(Web::HTML::PolicyContainer::create());
        request->set_referrer(Request::Referrer::NoReferrer);
        request->set_reserved_client_snapshot(WebView::create_a_navigation_reserved_client(traversable, request->current_url()).context);
        Clients clients;
        auto loader = clients.loader(NetworkLoader::ContentBlocking::Disabled, MayReadLocalFile::Yes);
        auto outcome = make_ref_counted<Outcome>();
        auto fetch = WebView::fetch(session, move(request), loader, FetchController::ResponseBody::LeftAtSource, FetchController::ManualRedirects::NotProcessed, recording(outcome));
        spin_until([&] { return outcome->responses.size() == 1; });
        return outcome->responses[0];
    };

    Test::TemporaryDirectory directory { "TestLocalSharedWorkerScripts"sv };
    auto path = directory.path().append("worker.js"sv).string();
    for (auto size : { 1uz, WebView::maximum_worker_script_size + 1 }) {
        auto file = TRY_OR_FAIL(Core::File::open(path, Core::File::OpenMode::Write));
        TRY_OR_FAIL(file->truncate(size));
        file->close();
        auto file_response = fetch_script(ByteString::formatted("file://{}", path));
        EXPECT_EQ(file_response->is_network_error(), size > WebView::maximum_worker_script_size);

        auto data = TRY_OR_FAIL(Core::AnonymousBuffer::create_with_size(size));
        Web::FileAPI::SerializedBlobURLEntry entry {
            .object = Web::FileAPI::SerializedBlobURLEntry::Blob { .token = 0, .type = "text/javascript"_string, .data = move(data) },
            .origin = origin,
            .environment_policy_container = {},
        };
        auto url = session.blob_url_store->add_an_entry(move(entry), { origin }, WeakPtr<WebView::WebContentClient> {}).url.to_utf8();
        auto blob_response = fetch_script(url.bytes_as_string_view());
        EXPECT(!blob_response->is_network_error());
        EXPECT(!blob_response->body().has_value());
        EXPECT_EQ(blob_response->body_info().decoded_size, size);
    }
}

TEST_CASE(a_fetch_cancelled_while_its_redirect_waits_stops_and_runs_no_hop)
{
    Test::HeadlessTestEnvironment environment { "TestNavigationFetchCancel"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());

    Clients clients;
    auto outcome = make_ref_counted<Outcome>();
    auto fetch = WebView::fetch(WebView::Application::default_session(), navigation_request("http://a.test/"sv), clients.loader(), FetchController::ResponseBody::LeftInRequestServer, FetchController::ManualRedirects::Processed, recording(outcome));

    auto& a = clients.wait_for_request_server(0);
    auto request_id = a.wait_for_request("GET"sv);
    a.send_headers(request_id, 302, { { "Location"sv, "http://b.test/"sv } });
    spin_until([&] { return outcome->responses.size() == 1; });

    fetch->cancel();
    a.wait_for_message(ByteString::formatted("stop {}", request_id));

    // The navigation's answer to the redirect comes too late to run a hop, and the fetch tells it nothing more.
    fetch->process_the_next_manual_redirect();
    settle();
    EXPECT_EQ(clients.sites.size(), 1u);
    EXPECT_EQ(outcome->responses.size(), 1u);
}

TEST_CASE(a_srcdoc_navigation_gets_its_resource_and_its_container_documents_policies)
{
    Test::HeadlessTestEnvironment environment { "TestNavigationParamsSrcdoc"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());

    auto policy = Web::ContentSecurityPolicy::Policy::parse_a_serialized_csp(u"img-src 'none'"sv, Web::ContentSecurityPolicy::Policy::Source::Header, Web::ContentSecurityPolicy::Policy::Disposition::Enforce);
    policy->set_self_origin(origin_of("http://a.test/"sv));
    Web::ContentSecurityPolicy::PolicyList csp_list;
    csp_list.enforce_policy(policy);

    WebView::CanonicalTraversable traversable { { 1, 1 }, initial_history_entry() };
    auto top_level = give_active_document(traversable, origin_of("http://a.test/"sv));
    auto& frame = append_iframe(traversable, top_level, csp_list.serialize());

    auto request = population_request(frame, "about:srcdoc"sv);
    request.history_entry.document_state.resource = "<p>srcdoc</p>"_utf16;
    request.history_entry.document_state.origin = origin_of("http://a.test/"sv);
    Clients clients;
    Vector<WebView::NavigationPopulationResult> results;
    auto fetch = WebView::NavigationParamsCreation::start(WebView::Application::default_session(), frame, request, expected_ongoing_navigation(request), nullptr, WebView::AllowPOST::Yes, {}, clients.loader(), [&results](auto result) { results.append(move(result)); });
    spin_until([&] { return results.size() == 1; });

    auto const* params = results[0].navigation_params.get_pointer<WebView::NavigationParams>();
    VERIFY(params);
    EXPECT(params->response->url_list() == Vector<URL::URL> { URL::about_srcdoc() });
    auto const* body = params->response_body.get_pointer<ByteBuffer>();
    VERIFY(body);
    EXPECT_EQ(StringView { body->bytes() }, "<p>srcdoc</p>"sv);
    EXPECT(params->origin.is_same_origin(origin_of("http://a.test/"sv)));
    EXPECT_EQ(params->policy_container->csp_list.policies().size(), 1u);
    EXPECT(clients.sites.is_empty());
}

TEST_CASE(a_srcdoc_documents_window_id_is_given_without_a_reserved_environment)
{
    Test::HeadlessTestEnvironment environment { "TestNavigationParamsSrcdocWindow"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());

    WebView::CanonicalTraversable traversable { { 1, 1 }, initial_history_entry() };
    auto top_level = give_active_document(traversable, origin_of("http://a.test/"sv));
    auto& frame = append_iframe(traversable, top_level);

    auto request = population_request(frame, "about:srcdoc"sv);
    request.history_entry.document_state.resource = "<p>srcdoc</p>"_utf16;
    request.history_entry.document_state.origin = origin_of("http://a.test/"sv);
    Clients clients;
    Vector<WebView::NavigationPopulationResult> results;
    auto fetch = WebView::NavigationParamsCreation::start(WebView::Application::default_session(), frame, request, expected_ongoing_navigation(request), nullptr, WebView::AllowPOST::Yes, {}, clients.loader(), [&results](auto result) { results.append(move(result)); });
    spin_until([&] { return results.size() == 1; });

    auto loader = WebView::NavigationLoader::create(request);
    loader->did_finish_navigation_params_creation(move(results[0]), {});
    auto const& navigation_params = loader->choose_the_document(Web::HTML::NavigationResponseLoadsADocument { Web::HTML::DocumentLoadingAlgorithm::HTML, "text/html"_string }, WebView::NavigationLoader::IsNavigationFailure::No, {}).navigation_params;
    auto [document, initialization] = frame.create_and_initialize_a_document(navigation_params, { 1, 2 });
    loader->did_place_document(*document, move(initialization));

    auto population = loader->take_population();
    VERIFY(population.document.has_value());
    EXPECT(!has_reserved_environment(population.document->initialization));
    EXPECT(population.document->initialization.environment_id == document->relevant_global_object().relevant_settings_object().id());
}

TEST_CASE(a_top_level_srcdoc_navigation_gets_its_entrys_history_policy_container)
{
    Test::HeadlessTestEnvironment environment { "TestNavigationParamsTopLevelSrcdoc"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());

    auto policy = Web::ContentSecurityPolicy::Policy::parse_a_serialized_csp(u"img-src 'none'"sv, Web::ContentSecurityPolicy::Policy::Source::Header, Web::ContentSecurityPolicy::Policy::Disposition::Enforce);
    policy->set_self_origin(origin_of("http://a.test/"sv));
    auto history_policy_container = Web::HTML::PolicyContainer::create();
    history_policy_container->csp_list.enforce_policy(policy);

    WebView::CanonicalTraversable traversable { { 1, 1 }, initial_history_entry() };
    (void)give_active_document(traversable, origin_of("http://a.test/"sv));

    Clients clients;
    Vector<WebView::NavigationPopulationResult> results;
    auto request = population_request(traversable, "about:srcdoc"sv);
    request.history_entry.document_state.resource = "<p>srcdoc</p>"_utf16;
    request.history_entry.document_state.origin = origin_of("http://a.test/"sv);
    request.history_entry.document_state.history_policy_container = history_policy_container->serialize();
    auto fetch = WebView::NavigationParamsCreation::start(WebView::Application::default_session(), traversable, request, expected_ongoing_navigation(request), nullptr, WebView::AllowPOST::Yes, {}, clients.loader(), [&results](auto result) { results.append(move(result)); });
    spin_until([&] { return results.size() == 1; });

    auto const* params = results[0].navigation_params.get_pointer<WebView::NavigationParams>();
    VERIFY(params);
    EXPECT_EQ(params->policy_container->csp_list.policies().size(), 1u);
}

TEST_CASE(a_srcdoc_navigation_without_an_origin_gets_an_opaque_one)
{
    Test::HeadlessTestEnvironment environment { "TestNavigationParamsSrcdocWithoutOrigin"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());

    WebView::CanonicalTraversable traversable { { 1, 1 }, initial_history_entry() };
    auto top_level = give_active_document(traversable, origin_of("http://a.test/"sv));
    auto& frame = append_iframe(traversable, top_level);

    Clients clients;
    Vector<WebView::NavigationPopulationResult> results;
    auto request = population_request(frame, "about:srcdoc"sv);
    request.history_entry.document_state.resource = "<p>srcdoc</p>"_utf16;
    auto fetch = WebView::NavigationParamsCreation::start(WebView::Application::default_session(), frame, request, expected_ongoing_navigation(request), nullptr, WebView::AllowPOST::Yes, {}, clients.loader(), [&results](auto result) { results.append(move(result)); });
    spin_until([&] { return results.size() == 1; });

    auto const* params = results[0].navigation_params.get_pointer<WebView::NavigationParams>();
    VERIFY(params);
    EXPECT(params->origin.is_opaque());
}

namespace {

struct ResponseCheck {
    bool creates_document { false };
    Vector<Utf16FlyString> violated_directives;
};

ResponseCheck check_the_response(WebView::CanonicalNavigable const& navigable, StringView url, Vector<HTTP::Header> headers, Vector<Web::ContentSecurityPolicy::SerializedPolicy> csp_list = {})
{
    auto response_url = URL::Parser::basic_parse(url).release_value();
    auto loader = WebView::NavigationLoader::create(population_request(navigable, url));
    auto request = Web::Fetch::Infrastructure::Request::create();
    request->set_url_list({ response_url });
    request->set_referrer(Web::Fetch::Infrastructure::RequestReferrer::NoReferrer);
    auto response = Web::Fetch::Infrastructure::Response::create();
    response->set_url_list({ response_url });
    response->set_header_list(HTTP::HeaderList::create(move(headers)));
    auto policy_container = Web::HTML::PolicyContainer::create();
    policy_container->csp_list = Web::ContentSecurityPolicy::PolicyList { csp_list };
    WebView::NavigationParams navigation_params {
        .request = move(request),
        .response = move(response),
        .fetch_timing_info = {},
        .coop_enforcement_result = { .url = response_url, .origin = response_url.origin(), .opener_policy = {} },
        .reserved_environment = {},
        .origin = response_url.origin(),
        .policy_container = move(policy_container),
        .opener_policy = {},
        .about_base_url = {},
    };
    WebView::NavigationPopulationResult population_result {
        .navigation_params = move(navigation_params),

    };
    loader->did_finish_navigation_params_creation(move(population_result), {});

    ResponseCheck check;
    auto blocked = loader->check_whether_the_response_creates_its_document(navigable, [&](auto const&, Utf16FlyString const& directive, URL::URL const&) {
        check.violated_directives.append(directive);
    });
    check.creates_document = !blocked.has_value();
    return check;
}

Web::ContentSecurityPolicy::SerializedPolicy policy_of(Utf16View serialized_policy, Web::ContentSecurityPolicy::Policy::Disposition disposition, StringView self_origin)
{
    auto policy = Web::ContentSecurityPolicy::Policy::parse_a_serialized_csp(serialized_policy, Web::ContentSecurityPolicy::Policy::Source::Header, disposition);
    policy->set_self_origin(origin_of(self_origin));
    return policy->serialize();
}

}

TEST_CASE(a_child_navigation_to_a_response_whose_frame_ancestors_refuses_its_ancestors_creates_no_document)
{
    Test::HeadlessTestEnvironment environment { "TestNavigationResponseFrameAncestors"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());

    WebView::CanonicalTraversable traversable { { 1, 1 }, initial_history_entry() };
    auto top_level = give_active_document(traversable, origin_of("http://a.test/"sv));
    auto& frame = append_iframe(traversable, top_level);

    auto enforced = check_the_response(frame, "http://b.test/"sv, {}, { policy_of(u"frame-ancestors 'none'"sv, Web::ContentSecurityPolicy::Policy::Disposition::Enforce, "http://b.test/"sv) });
    EXPECT(!enforced.creates_document);
    EXPECT(enforced.violated_directives == Vector<Utf16FlyString> { "frame-ancestors"_utf16_fly_string });

    auto allowed = check_the_response(frame, "http://b.test/"sv, {}, { policy_of(u"frame-ancestors http://a.test"sv, Web::ContentSecurityPolicy::Policy::Disposition::Enforce, "http://b.test/"sv) });
    EXPECT(allowed.creates_document);
    EXPECT(allowed.violated_directives.is_empty());

    auto top_level_check = check_the_response(traversable, "http://b.test/"sv, {}, { policy_of(u"frame-ancestors 'none'"sv, Web::ContentSecurityPolicy::Policy::Disposition::Enforce, "http://b.test/"sv) });
    EXPECT(top_level_check.creates_document);
}

TEST_CASE(a_report_only_frame_ancestors_violation_is_reported_before_x_frame_options_refuses_the_response)
{
    Test::HeadlessTestEnvironment environment { "TestNavigationResponseXFrameOptions"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());

    WebView::CanonicalTraversable traversable { { 1, 1 }, initial_history_entry() };
    auto top_level = give_active_document(traversable, origin_of("http://a.test/"sv));
    auto& frame = append_iframe(traversable, top_level);
    Vector<HTTP::Header> deny { { "X-Frame-Options"sv, "DENY"sv } };

    auto report_only = check_the_response(frame, "http://b.test/"sv, deny, { policy_of(u"frame-ancestors 'none'"sv, Web::ContentSecurityPolicy::Policy::Disposition::Report, "http://b.test/"sv) });
    EXPECT(!report_only.creates_document);
    EXPECT(report_only.violated_directives == Vector<Utf16FlyString> { "frame-ancestors"_utf16_fly_string });

    auto same_origin = check_the_response(frame, "http://a.test/frame"sv, { { "X-Frame-Options"sv, "SAMEORIGIN"sv } });
    EXPECT(same_origin.creates_document);

    auto cross_origin = check_the_response(frame, "http://b.test/"sv, { { "X-Frame-Options"sv, "SAMEORIGIN"sv } });
    EXPECT(!cross_origin.creates_document);

    EXPECT(check_the_response(traversable, "http://b.test/"sv, deny).creates_document);
}

TEST_CASE(a_navigation_to_a_non_fetch_scheme_gets_non_fetch_scheme_navigation_params)
{
    Test::HeadlessTestEnvironment environment { "TestNavigationParamsNonFetchScheme"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());

    WebView::CanonicalTraversable traversable { { 1, 1 }, initial_history_entry() };
    (void)give_active_document(traversable, origin_of("http://a.test/"sv));

    Clients clients;
    Vector<WebView::NavigationPopulationResult> results;
    auto fetch = fetch_navigation_params(traversable, "mailto:someone@a.test"sv, clients, results, Web::HTML::SandboxingFlagSet::SandboxedNavigation);
    spin_until([&] { return results.size() == 1; });

    auto const* params = results[0].navigation_params.get_pointer<Web::HTML::NonFetchSchemeNavigationParams>();
    VERIFY(params);
    EXPECT_EQ(params->url.serialize(), "mailto:someone@a.test"sv);
    EXPECT(clients.sites.is_empty());
}

TEST_CASE(a_traversal_population_fetches_while_its_traversal_is_the_ongoing_navigation)
{
    Test::HeadlessTestEnvironment environment { "TestNavigationParamsTraversalOngoingNavigation"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());

    WebView::CanonicalTraversable traversable { { 1, 1 }, initial_history_entry() };
    (void)give_active_document(traversable, origin_of("http://a.test/"sv));
    traversable.set_ongoing_navigation_to_traversal({ 1, 9 });

    Clients clients;
    Vector<WebView::NavigationPopulationResult> results;
    auto request = population_request(traversable, "http://a.test/"sv);
    request.navigation_id = {};
    auto fetch = WebView::NavigationParamsCreation::start(WebView::Application::default_session(), traversable, request, WebView::OngoingTraversal { { 1, 9 } }, nullptr, WebView::AllowPOST::Yes, {}, clients.loader(), [&results](auto result) { results.append(move(result)); });
    VERIFY(fetch);
    (void)clients.wait_for_request_server(0).wait_for_request("GET"sv);

    fetch->ongoing_navigation_changed();
    EXPECT(results.is_empty());

    traversable.set_ongoing_navigation_to_traversal({ 1, 10 });
    fetch->ongoing_navigation_changed();
    VERIFY(results.size() == 1);
    auto const* error = results[0].navigation_params.get_pointer<Web::HTML::NavigationParamsNullOrError>();
    VERIFY(error);
    EXPECT(!error->has_value());
}

TEST_CASE(a_redirect_to_a_non_fetch_scheme_uses_the_redirecting_responses_origin)
{
    Test::HeadlessTestEnvironment environment { "TestNavigationParamsRedirectToNonFetchScheme"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());

    WebView::CanonicalTraversable traversable { { 1, 1 }, initial_history_entry() };
    (void)give_active_document(traversable, origin_of("http://a.test/"sv));

    Clients clients;
    Vector<WebView::NavigationPopulationResult> results;
    auto fetch = fetch_navigation_params(traversable, "http://b.test/"sv, clients, results);
    redirect(clients.wait_for_request_server(0), "mailto:someone@b.test"sv);
    spin_until([&] { return results.size() == 1; });

    auto const* params = results[0].navigation_params.get_pointer<Web::HTML::NonFetchSchemeNavigationParams>();
    VERIFY(params);
    EXPECT_EQ(params->url.serialize(), "mailto:someone@b.test"sv);
    EXPECT(params->initiator_origin.is_same_origin(origin_of("http://b.test/"sv)));
}

TEST_CASE(a_child_navigation_under_an_opaque_top_level_origin_has_no_network_partition_key)
{
    Test::HeadlessTestEnvironment environment { "TestNavigationFetchOpaqueTopLevel"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());

    WebView::CanonicalTraversable traversable { { 1, 1 }, initial_history_entry() };
    auto top_level = give_active_document(traversable, URL::Origin::create_opaque());
    auto& frame = append_iframe(traversable, top_level);

    auto request = canonical_navigation_request(frame, population_request(frame, "http://b.test/"sv));
    auto sites = sites_of_a_redirected_fetch(move(request), "http://c.test/"sv);
    EXPECT(sites == (Vector<Optional<NavigationRequestSites>> { {} }));
}

TEST_CASE(the_client_of_a_navigation_request_is_made_from_the_source_documents_records)
{
    Test::HeadlessTestEnvironment environment { "TestNavigationFetchClient"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());

    WebView::CanonicalTraversable traversable { { 1, 1 }, initial_history_entry() };
    auto top_level = give_active_document(traversable, origin_of("http://a.test/"sv));
    auto& frame = append_iframe(traversable, top_level);

    auto source_snapshot_params = Web::HTML::create_navigation_source_snapshot_without_a_source_document();
    source_snapshot_params.fetch_client = settings_claiming_an_origin(*top_level.document, origin_of("http://evil.test/"sv));
    auto request = canonical_navigation_request(frame, population_request(frame, "http://b.test/"sv, source_snapshot_params), &traversable);
    EXPECT(request->destination() == Request::Destination::IFrame);

    auto const& client = request->client_snapshot();
    VERIFY(client);
    EXPECT(client->origin.is_same_origin(origin_of("http://a.test/"sv)));
    EXPECT(client->site_for_cookies.is_same_origin(origin_of("http://a.test/"sv)));
    EXPECT(client->environment.top_level_origin->is_same_origin(origin_of("http://a.test/"sv)));

    // A fetch client that the UI process has no record of makes no request.
    EXPECT(WebView::create_a_navigation_request(frame, population_request(frame, "http://b.test/"sv, source_snapshot_params), nullptr).is_error());
}

TEST_CASE(a_navigation_that_fetches_sends_the_text_directive_user_activation_of_the_navigables_document)
{
    Test::HeadlessTestEnvironment environment { "TestNavigationParamsCreationTextDirectiveUserActivation"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());

    WebView::CanonicalTraversable traversable { { 1, 1 }, initial_history_entry() };
    (void)give_active_document(traversable, origin_of("http://a.test/"sv));

    Function<void(bool)> take_steps;
    size_t takes = 0;
    auto other_process_steps = [&] {
        return WebView::NavigationParamsCreation::OtherProcessSteps {
            .report_source_violation = {},
            .report_container_document_violation = {},
            .clear_container_pending_resource_timing_start_time = {},
            .take_text_directive_user_activation = [&](Function<void(bool)> steps) {
                ++takes;
                take_steps = move(steps);
            },
        };
    };

    Clients clients;
    Vector<WebView::NavigationPopulationResult> results;
    auto creation = fetch_navigation_params(traversable, "http://b.test/"sv, clients, results, {}, {}, other_process_steps());
    settle();
    EXPECT_EQ(takes, 1u);
    EXPECT(clients.sites.is_empty());

    take_steps(true);
    auto& request_server = clients.wait_for_request_server(0);
    request_server.send_headers(request_server.wait_for_request("GET"sv), 200);
    spin_until([&] { return results.size() == 1; });
    auto const* params = results[0].navigation_params.get_pointer<WebView::NavigationParams>();
    VERIFY(params);
    EXPECT(params->request->text_directive_user_activation());

    Vector<WebView::NavigationPopulationResult> non_fetch_results;
    auto non_fetch = fetch_navigation_params(traversable, "mailto:someone@a.test"sv, clients, non_fetch_results, {}, {}, other_process_steps());
    spin_until([&] { return non_fetch_results.size() == 1; });
    EXPECT_EQ(takes, 1u);
}

TEST_CASE(a_navigation_without_a_record_of_its_source_document_fetches_nothing_but_still_creates_srcdoc_params)
{
    Test::HeadlessTestEnvironment environment { "TestNavigationParamsCreationLostSource"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());

    WebView::CanonicalTraversable traversable { { 1, 1 }, initial_history_entry() };
    auto top_level = give_active_document(traversable, origin_of("http://a.test/"sv));
    auto& frame = append_iframe(traversable, top_level);

    auto source_snapshot_params = Web::HTML::create_navigation_source_snapshot_without_a_source_document();
    source_snapshot_params.fetch_client = settings_claiming_an_origin(*top_level.document, origin_of("http://a.test/"sv));
    auto start = [&](StringView url, Web::HTML::DocumentResource resource, Vector<WebView::NavigationPopulationResult>& results) {
        auto request = population_request(frame, url, source_snapshot_params);
        request.history_entry.document_state.resource = move(resource);
        request.history_entry.document_state.origin = origin_of("http://a.test/"sv);
        Clients clients;
        return WebView::NavigationParamsCreation::start(WebView::Application::default_session(), frame, request, expected_ongoing_navigation(request), nullptr, WebView::AllowPOST::Yes, {}, clients.loader(), [&results](auto result) { results.append(move(result)); });
    };

    Vector<WebView::NavigationPopulationResult> srcdoc_results;
    auto srcdoc = start("about:srcdoc"sv, "<p>srcdoc</p>"_utf16, srcdoc_results);
    VERIFY(srcdoc);
    spin_until([&] { return srcdoc_results.size() == 1; });
    EXPECT(srcdoc_results[0].navigation_params.has<WebView::NavigationParams>());

    Vector<WebView::NavigationPopulationResult> fetch_results;
    EXPECT(!start("http://b.test/"sv, {}, fetch_results));
    settle();
    EXPECT(fetch_results.is_empty());
}

TEST_CASE(navigation_params_name_the_body_of_the_last_response_of_a_redirect_chain)
{
    Test::HeadlessTestEnvironment environment { "TestNavigationParamsCreationChain"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());

    WebView::CanonicalTraversable traversable { { 1, 1 }, initial_history_entry() };
    (void)give_active_document(traversable, URL::Origin::create_opaque());

    auto request = population_request(traversable, "http://a.test/"sv);
    request.history_entry.document_state.initiator_origin = origin_of("http://initiator.test/"sv);
    request.history_entry.document_state.about_base_url = URL::Parser::basic_parse("http://initiator.test/base/"sv);
    Clients clients;
    Vector<WebView::NavigationPopulationResult> results;
    auto fetch = WebView::NavigationParamsCreation::start(WebView::Application::default_session(), traversable, request, expected_ongoing_navigation(request), nullptr, WebView::AllowPOST::Yes, {}, clients.loader(), [&results](auto result) { results.append(move(result)); });
    redirect(clients.wait_for_request_server(0), "http://b.test/"sv);
    redirect(clients.wait_for_request_server(1), "http://c.test/page"sv);
    auto& c = clients.wait_for_request_server(2);
    auto c_request = c.wait_for_request("GET"sv);
    c.send_headers(c_request, 200, { { "Content-Type"sv, "text/html"sv } });
    spin_until([&] { return results.size() == 1; });

    auto const& result = results[0];
    auto const* params = result.navigation_params.get_pointer<WebView::NavigationParams>();
    VERIFY(params);
    EXPECT_EQ(params->response->url_list().last().serialize(), "http://c.test/page"sv);
    auto const* body = params->response_body.get_pointer<Web::HTML::NavigationResponseBodyHandle>();
    VERIFY(body);
    EXPECT_EQ(body->request_server_request_id, c_request);
    EXPECT_EQ(result.history_entry_updates.url->serialize(), "http://c.test/page"sv);
    auto const& replacement = result.history_entry_updates.replacement_document_state;
    VERIFY(replacement.has_value());
    EXPECT(replacement->initiator_origin.has_value() && replacement->initiator_origin->is_same_origin(origin_of("http://initiator.test/"sv)));
    EXPECT_EQ(replacement->about_base_url.map([](auto const& url) { return url.serialize(); }), Optional<String> { "http://initiator.test/base/"_string });
    EXPECT(params->origin.is_same_origin(origin_of("http://c.test/"sv)));
    EXPECT(params->fetch_timing_info->start_time() > 0);
    EXPECT(clients.sites == (Vector<Optional<NavigationRequestSites>> { sites_of("http://a.test"sv), sites_of("http://b.test"sv), sites_of("http://c.test"sv) }));
    EXPECT_EQ(fetch->response_body_client()->client_id(), 3);
}

TEST_CASE(a_redirect_without_a_location_is_accepted_as_the_navigations_response)
{
    Test::HeadlessTestEnvironment environment { "TestNavigationParamsCreationRedirectWithoutLocation"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());

    WebView::CanonicalTraversable traversable { { 1, 1 }, initial_history_entry() };
    (void)give_active_document(traversable, URL::Origin::create_opaque());

    Clients clients;
    Vector<WebView::NavigationPopulationResult> results;
    auto creation = fetch_navigation_params(traversable, "http://a.test/"sv, clients, results);
    auto& request_server = clients.wait_for_request_server(0);
    auto request_id = request_server.wait_for_request("GET"sv);
    request_server.send_headers(request_id, 302);
    spin_until([&] { return results.size() == 1; });

    auto const* params = results[0].navigation_params.get_pointer<WebView::NavigationParams>();
    VERIFY(params);
    EXPECT_EQ(params->response->status(), 302);
    EXPECT_EQ(params->response_body.get<Web::HTML::NavigationResponseBodyHandle>().request_server_request_id, request_id);
    EXPECT_EQ(clients.sites.size(), 1u);
}

TEST_CASE(the_opener_policy_of_a_redirect_is_enforced)
{
    Test::HeadlessTestEnvironment environment { "TestNavigationParamsCreationCOOP"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());

    auto needs_a_browsing_context_group_switch = [](Vector<HTTP::Header> redirect_headers) {
        WebView::CanonicalTraversable traversable { { 1, 1 }, initial_history_entry() };
        (void)give_active_document(traversable, URL::Origin::create_opaque());

        Clients clients;
        Vector<WebView::NavigationPopulationResult> results;
        auto fetch = fetch_navigation_params(traversable, "https://a.test/"sv, clients, results);
        redirect(clients.wait_for_request_server(0), "https://a.test/final"sv, move(redirect_headers));
        auto& request_server = clients.wait_for_request_server(0);
        request_server.send_headers(request_server.wait_for_request("GET"sv), 200);
        spin_until([&] { return results.size() == 1; });

        auto const* params = results[0].navigation_params.get_pointer<WebView::NavigationParams>();
        VERIFY(params);
        EXPECT(params->opener_policy.value == Web::HTML::OpenerPolicyValue::UnsafeNone);
        return params->coop_enforcement_result.needs_a_browsing_context_group_switch;
    };

    EXPECT(!needs_a_browsing_context_group_switch({}));
    EXPECT(needs_a_browsing_context_group_switch({ { "Cross-Origin-Opener-Policy"sv, "same-origin"sv } }));
}

TEST_CASE(a_sandboxed_navigation_to_a_response_with_an_opener_policy_fails)
{
    Test::HeadlessTestEnvironment environment { "TestNavigationParamsCreationSandbox"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());

    WebView::CanonicalTraversable traversable { { 1, 1 }, initial_history_entry() };
    (void)give_active_document(traversable, URL::Origin::create_opaque());

    Clients clients;
    Vector<WebView::NavigationPopulationResult> results;
    auto fetch = fetch_navigation_params(traversable, "https://a.test/"sv, clients, results, Web::HTML::SandboxingFlagSet::SandboxedNavigation);
    auto& request_server = clients.wait_for_request_server(0);
    auto request_id = request_server.wait_for_request("GET"sv);
    request_server.send_headers(request_id, 200, { { "Cross-Origin-Opener-Policy"sv, "same-origin"sv } });
    spin_until([&] { return results.size() == 1; });

    auto const* error = results[0].navigation_params.get_pointer<Web::HTML::NavigationParamsNullOrError>();
    VERIFY(error);
    EXPECT_EQ(*error, Optional<Utf16String> { Utf16String::from_utf8("Opener policy on a sandboxed navigation response"sv) });
    request_server.wait_for_message(ByteString::formatted("stop {}", request_id));
    // The stopped request lets go of its callbacks in a later task.
    settle();
}

TEST_CASE(a_form_submission_that_its_sources_form_action_blocks_is_reported_and_not_fetched)
{
    Test::HeadlessTestEnvironment environment { "TestNavigationParamsCreationFormAction"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());

    WebView::CanonicalTraversable traversable { { 1, 1 }, initial_history_entry() };
    auto top_level = give_active_document(traversable, origin_of("http://a.test/"sv));

    auto policy = Web::ContentSecurityPolicy::Policy::parse_a_serialized_csp(u"form-action 'none'"sv, Web::ContentSecurityPolicy::Policy::Source::Header, Web::ContentSecurityPolicy::Policy::Disposition::Enforce);
    policy->set_self_origin(origin_of("http://a.test/"sv));
    Web::ContentSecurityPolicy::PolicyList csp_list;
    csp_list.enforce_policy(policy);
    auto source_snapshot_params = Web::HTML::create_navigation_source_snapshot_without_a_source_document();
    source_snapshot_params.fetch_client = settings_claiming_an_origin(*top_level.document, origin_of("http://a.test/"sv));
    source_snapshot_params.source_policy_container.csp_list = csp_list.serialize();
    auto request = population_request(traversable, "http://b.test/"sv, source_snapshot_params);
    request.csp_navigation_type = Web::ContentSecurityPolicy::Directives::NavigationType::FormSubmission;

    Clients clients;
    Vector<WebView::NavigationPopulationResult> results;
    Vector<u64> reported_policies;
    auto fetch = WebView::NavigationParamsCreation::start(
        WebView::Application::default_session(), traversable, request, expected_ongoing_navigation(request), source_client_context(traversable, source_snapshot_params), WebView::AllowPOST::Yes,
        {
            .report_source_violation = [&](auto directive, u64 policy_index, URL::URL const& url) {
                EXPECT(directive == Web::ContentSecurityPolicy::RemoteViolationDirective::FormAction);
                EXPECT_EQ(url.serialize(), "http://b.test/"sv);
                reported_policies.append(policy_index);
            },
            .report_container_document_violation = {},
            .clear_container_pending_resource_timing_start_time = {},
            .take_text_directive_user_activation = {},
        },
        clients.loader(), [&](auto result) { results.append(move(result)); });

    // The caller holds the fetch before its completion steps run, even for a request blocked before it is fetched.
    EXPECT(results.is_empty());
    spin_until([&] { return results.size() == 1; });

    auto const* error = results[0].navigation_params.get_pointer<Web::HTML::NavigationParamsNullOrError>();
    VERIFY(error);
    EXPECT_EQ(*error, Optional<Utf16String> { Utf16String::from_utf8("Blocked by Content Security Policy"sv) });
    EXPECT(reported_policies == Vector<u64> { 0 });
    EXPECT(clients.sites.is_empty());
}

static Web::HTML::POSTResource form_data(StringView body)
{
    return {
        .request_body = MUST(ByteBuffer::copy(body.bytes())),
        .request_content_type = Web::HTML::POSTResource::RequestContentType::ApplicationXWWWFormUrlencoded,
        .request_content_type_directives = {},
    };
}

TEST_CASE(a_post_navigation_follows_the_redirect_rules_of_fetch)
{
    Test::HeadlessTestEnvironment environment { "TestNavigationParamsCreationPOST"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());

    struct Hop {
        ByteString method;
        ByteBuffer body;
        bool resource_cleared { false };
    };
    auto second_hop_after = [](u32 status) {
        WebView::CanonicalTraversable traversable { { 1, 1 }, initial_history_entry() };
        (void)give_active_document(traversable, URL::Origin::create_opaque());

        Clients clients;
        Vector<WebView::NavigationPopulationResult> results;
        auto fetch = fetch_navigation_params(traversable, "http://a.test/form"sv, clients, results, {}, form_data("a=1"sv));
        auto& request_server = clients.wait_for_request_server(0);
        auto first = request_server.wait_for_request("POST"sv);
        EXPECT_EQ(request_server.body_of(first).bytes(), "a=1"sv.bytes());
        EXPECT_EQ(request_server.header_of(first, "Content-Type"sv), Optional<ByteString> { "application/x-www-form-urlencoded"sv });
        request_server.send_headers(first, status, { { "Location"sv, "http://a.test/next"sv } });

        auto method = status == 303 ? "GET"sv : "POST"sv;
        auto second = request_server.wait_for_request(method);
        request_server.send_headers(second, 200);
        spin_until([&] { return results.size() == 1; });
        return Hop { method, request_server.body_of(second), results[0].history_entry_updates.clear_resource };
    };

    auto after_303 = second_hop_after(303);
    EXPECT(after_303.body.is_empty());
    EXPECT(after_303.resource_cleared);

    auto after_307 = second_hop_after(307);
    EXPECT_EQ(after_307.body.bytes(), "a=1"sv.bytes());
    EXPECT(!after_307.resource_cleared);
}

TEST_CASE(a_post_navigation_whose_request_server_dies_is_not_sent_again)
{
    Test::HeadlessTestEnvironment environment { "TestNavigationParamsCreationPOSTDisconnect"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());

    WebView::CanonicalTraversable traversable { { 1, 1 }, initial_history_entry() };
    (void)give_active_document(traversable, URL::Origin::create_opaque());

    Clients clients;
    Vector<WebView::NavigationPopulationResult> results;
    auto fetch = fetch_navigation_params(traversable, "http://a.test/form"sv, clients, results, {}, form_data("a=1"sv));
    auto& request_server = clients.wait_for_request_server(0);
    (void)request_server.wait_for_request("POST"sv);
    request_server.disconnect();
    spin_until([&] { return results.size() == 1; });
    settle();

    EXPECT(results[0].navigation_params.has<Web::HTML::NavigationParamsNullOrError>());
    EXPECT_EQ(clients.sites.size(), 1u);
}

TEST_CASE(a_post_navigation_that_may_not_send_its_body_again_has_null_navigation_params)
{
    Test::HeadlessTestEnvironment environment { "TestNavigationParamsCreationPOSTNotAllowed"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());

    WebView::CanonicalTraversable traversable { { 1, 1 }, initial_history_entry() };
    (void)give_active_document(traversable, URL::Origin::create_opaque());

    Clients clients;
    Vector<WebView::NavigationPopulationResult> results;
    auto fetch = fetch_navigation_params(traversable, "http://a.test/form"sv, clients, results, {}, form_data("a=1"sv), {}, WebView::AllowPOST::No);
    spin_until([&] { return results.size() == 1; });

    EXPECT(results[0].navigation_params.has<Web::HTML::NavigationParamsNullOrError>());
    EXPECT(clients.sites.is_empty());
}

TEST_CASE(a_post_navigation_whose_request_body_is_failure_has_null_navigation_params)
{
    Test::HeadlessTestEnvironment environment { "TestNavigationParamsCreationPOSTFailure"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());

    WebView::CanonicalTraversable traversable { { 1, 1 }, initial_history_entry() };
    (void)give_active_document(traversable, URL::Origin::create_opaque());

    auto resource = form_data("a=1"sv);
    resource.request_body = {};
    Clients clients;
    Vector<WebView::NavigationPopulationResult> results;
    auto fetch = fetch_navigation_params(traversable, "http://a.test/form"sv, clients, results, {}, move(resource));
    spin_until([&] { return results.size() == 1; });

    EXPECT(results[0].navigation_params.has<Web::HTML::NavigationParamsNullOrError>());
    EXPECT(clients.sites.is_empty());
}

TEST_CASE(a_post_navigation_with_an_empty_request_body_sends_it)
{
    Test::HeadlessTestEnvironment environment { "TestNavigationParamsCreationPOSTEmpty"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());

    WebView::CanonicalTraversable traversable { { 1, 1 }, initial_history_entry() };
    (void)give_active_document(traversable, URL::Origin::create_opaque());

    Clients clients;
    Vector<WebView::NavigationPopulationResult> results;
    auto fetch = fetch_navigation_params(traversable, "http://a.test/form"sv, clients, results, {}, form_data(""sv));
    auto& request_server = clients.wait_for_request_server(0);
    auto request = request_server.wait_for_request("POST"sv);
    EXPECT(request_server.body_of(request).is_empty());
    request_server.send_headers(request, 200);
    spin_until([&] { return results.size() == 1; });

    EXPECT(results[0].navigation_params.has<WebView::NavigationParams>());
}

TEST_CASE(a_child_navigation_redirected_across_sites_keeps_its_top_level_site)
{
    Test::HeadlessTestEnvironment environment { "TestNavigationParamsCreationChild"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());

    WebView::CanonicalTraversable traversable { { 1, 1 }, initial_history_entry() };
    auto top_level = give_active_document(traversable, origin_of("http://a.test/"sv));
    auto& frame = append_iframe(traversable, top_level);

    Clients clients;
    Vector<WebView::NavigationPopulationResult> results;
    auto fetch = fetch_navigation_params(frame, "http://b.test/"sv, clients, results);
    redirect(clients.wait_for_request_server(0), "http://c.test/"sv);
    auto& c = clients.wait_for_request_server(1);
    auto c_request = c.wait_for_request("GET"sv);
    c.send_headers(c_request, 200);
    spin_until([&] { return results.size() == 1; });

    auto const* params = results[0].navigation_params.get_pointer<WebView::NavigationParams>();
    VERIFY(params);
    EXPECT(clients.sites == (Vector<Optional<NavigationRequestSites>> { sites_of("http://a.test"sv, "http://b.test"sv), sites_of("http://a.test"sv, "http://c.test"sv) }));
    EXPECT(params->origin.is_same_origin(origin_of("http://c.test/"sv)));
    EXPECT(params->reserved_environment->top_level_origin->is_same_origin(origin_of("http://a.test/"sv)));
    EXPECT_EQ(params->response_body.get<Web::HTML::NavigationResponseBodyHandle>().request_server_request_id, c_request);
}

TEST_CASE(a_child_navigation_to_a_response_its_cross_origin_resource_policy_refuses_fails)
{
    Test::HeadlessTestEnvironment environment { "TestNavigationParamsCreationChildCORP"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());

    // A navigation's response meets its Cross-Origin-Resource-Policy check only under an embedder policy.
    WebView::CanonicalTraversable traversable { { 1, 1 }, initial_history_entry() };
    auto top_level = give_active_document(traversable, origin_of("http://a.test/"sv));
    top_level.document->set_embedder_policy({ .value = Web::HTML::EmbedderPolicyValue::RequireCorp, .report_only_value = Web::HTML::EmbedderPolicyValue::UnsafeNone, .reporting_endpoint = {}, .report_only_reporting_endpoint = {} });
    auto& frame = append_iframe(traversable, top_level);

    Clients clients;
    Vector<WebView::NavigationPopulationResult> results;
    auto fetch = fetch_navigation_params(frame, "http://b.test/"sv, clients, results);
    auto& request_server = clients.wait_for_request_server(0);
    auto request_id = request_server.wait_for_request("GET"sv);
    (void)give_active_document(traversable, origin_of("http://b.test/"sv));
    request_server.send_headers(request_id, 200, { { "Cross-Origin-Resource-Policy"sv, "same-origin"sv } });
    spin_until([&] { return results.size() == 1; });

    auto const* error = results[0].navigation_params.get_pointer<Web::HTML::NavigationParamsNullOrError>();
    VERIFY(error);
    EXPECT_EQ(*error, Optional<Utf16String> { Utf16String::from_utf8("Blocked by Cross-Origin-Resource-Policy"sv) });
}

TEST_CASE(a_child_navigation_that_its_container_documents_frame_src_blocks_is_reported_to_it)
{
    Test::HeadlessTestEnvironment environment { "TestNavigationParamsCreationFrameSrc"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());

    auto policy = Web::ContentSecurityPolicy::Policy::parse_a_serialized_csp(u"frame-src 'self'"sv, Web::ContentSecurityPolicy::Policy::Source::Header, Web::ContentSecurityPolicy::Policy::Disposition::Enforce);
    policy->set_self_origin(origin_of("http://a.test/"sv));
    Web::ContentSecurityPolicy::PolicyList csp_list;
    csp_list.enforce_policy(policy);

    WebView::CanonicalTraversable traversable { { 1, 1 }, initial_history_entry() };
    auto top_level = give_active_document(traversable, origin_of("http://a.test/"sv));
    auto& frame = append_iframe(traversable, top_level, csp_list.serialize());

    Clients clients;
    Vector<WebView::NavigationPopulationResult> results;
    Vector<u64> reported_policies;
    WebView::NavigationParamsCreation::OtherProcessSteps other_process_steps {
        .report_source_violation = {},
        .report_container_document_violation = [&](auto directive, u64 policy_index, URL::URL const& url) {
            EXPECT(directive == Web::ContentSecurityPolicy::RemoteViolationDirective::FrameSrc);
            EXPECT_EQ(url.serialize(), "http://b.test/"sv);
            reported_policies.append(policy_index);
        },
        .clear_container_pending_resource_timing_start_time = {},
        .take_text_directive_user_activation = {},
    };
    auto fetch = fetch_navigation_params(frame, "http://b.test/"sv, clients, results, {}, {}, move(other_process_steps));
    spin_until([&] { return results.size() == 1; });

    EXPECT(results[0].navigation_params.has<Web::HTML::NavigationParamsNullOrError>());
    EXPECT(reported_policies == Vector<u64> { 0 });
    EXPECT(clients.sites.is_empty());
}

TEST_CASE(a_child_navigation_that_a_report_only_frame_src_matches_is_reported_by_each_check)
{
    Test::HeadlessTestEnvironment environment { "TestNavigationParamsCreationReportOnlyFrameSrc"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());

    auto policy = Web::ContentSecurityPolicy::Policy::parse_a_serialized_csp(u"frame-src 'self'"sv, Web::ContentSecurityPolicy::Policy::Source::Header, Web::ContentSecurityPolicy::Policy::Disposition::Report);
    policy->set_self_origin(origin_of("http://a.test/"sv));
    Web::ContentSecurityPolicy::PolicyList csp_list;
    csp_list.enforce_policy(policy);

    WebView::CanonicalTraversable traversable { { 1, 1 }, initial_history_entry() };
    auto top_level = give_active_document(traversable, origin_of("http://a.test/"sv));
    auto& frame = append_iframe(traversable, top_level, csp_list.serialize());

    Clients clients;
    Vector<WebView::NavigationPopulationResult> results;
    size_t reports = 0;
    WebView::NavigationParamsCreation::OtherProcessSteps other_process_steps {
        .report_source_violation = {},
        .report_container_document_violation = [&](auto directive, u64, URL::URL const& url) {
            EXPECT(directive == Web::ContentSecurityPolicy::RemoteViolationDirective::FrameSrc);
            EXPECT_EQ(url.serialize(), "http://b.test/"sv);
            ++reports;
        },
        .clear_container_pending_resource_timing_start_time = {},
        .take_text_directive_user_activation = {},
    };
    auto fetch = fetch_navigation_params(frame, "http://b.test/"sv, clients, results, {}, {}, move(other_process_steps));

    // The request check reports the violation, and the response check reports it again.
    auto& request_server = clients.wait_for_request_server(0);
    request_server.send_headers(request_server.wait_for_request("GET"sv), 200, { { "Content-Type"sv, "text/html"sv } });
    spin_until([&] { return results.size() == 1; });
    settle();
    EXPECT(results[0].navigation_params.has<WebView::NavigationParams>());
    EXPECT_EQ(reports, 2u);
}

TEST_CASE(an_iframe_navigation_that_passes_the_timing_allow_check_clears_its_containers_pending_resource_timing)
{
    Test::HeadlessTestEnvironment environment { "TestNavigationParamsCreationIFrameTiming"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());

    auto clears_after = [](Vector<HTTP::Header> headers) {
        WebView::CanonicalTraversable traversable { { 1, 1 }, initial_history_entry() };
        auto top_level = give_active_document(traversable, origin_of("http://a.test/"sv));
        auto& frame = append_iframe(traversable, top_level);

        Clients clients;
        Vector<WebView::NavigationPopulationResult> results;
        size_t clears = 0;
        WebView::NavigationParamsCreation::OtherProcessSteps other_process_steps {
            .report_source_violation = {},
            .report_container_document_violation = {},
            .clear_container_pending_resource_timing_start_time = [&](Utf16String const& navigation_id) {
                EXPECT_EQ(navigation_id, "navigation"sv);
                ++clears;
            },
            .take_text_directive_user_activation = {},
        };
        auto fetch = fetch_navigation_params(frame, "http://b.test/"sv, clients, results, {}, {}, move(other_process_steps));
        auto& request_server = clients.wait_for_request_server(0);
        request_server.send_headers(request_server.wait_for_request("GET"sv), 200, move(headers));
        spin_until([&] { return results.size() == 1; });
        return clears;
    };

    EXPECT_EQ(clears_after({ { "Timing-Allow-Origin"sv, "*"sv } }), 1u);
    EXPECT_EQ(clears_after({}), 0u);
}

TEST_CASE(a_blob_response_keeps_its_policy_container_and_creator_after_revocation)
{
    Test::HeadlessTestEnvironment environment { "TestNavigationParamsBlobPolicy"sv };
    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());
    auto& session = WebView::Application::default_session();
    VERIFY(session.blob_url_store);

    auto policy = Web::ContentSecurityPolicy::Policy::parse_a_serialized_csp(u"sandbox"sv, Web::ContentSecurityPolicy::Policy::Source::Header, Web::ContentSecurityPolicy::Policy::Disposition::Enforce);
    policy->set_self_origin(origin_of("http://a.test/"sv));
    Web::HTML::SerializedPolicyContainer environment_policy_container;
    environment_policy_container.csp_list.append(policy->serialize());
    auto data = TRY_OR_FAIL(Core::AnonymousBuffer::create_with_size(4));
    "blob"sv.bytes().copy_to(Bytes { data.data<u8>(), data.size() });
    Web::FileAPI::SerializedBlobURLEntry entry {
        .object = Web::FileAPI::SerializedBlobURLEntry::Blob { .token = 0, .type = "text/html"_string, .data = move(data) },
        .origin = origin_of("http://a.test/"sv),
        .environment_policy_container = move(environment_policy_container),
    };
    auto creator_origin = origin_of("http://a.test/"sv);
    WebView::IsolationKey creator_key { creator_origin };
    auto url_string = session.blob_url_store->add_an_entry(move(entry), { creator_origin, creator_key }, WeakPtr<WebView::WebContentClient> {}).url.to_utf8();
    auto url = url_string.bytes_as_string_view();

    WebView::CanonicalTraversable traversable { { 1, 1 }, initial_history_entry() };
    (void)give_active_document(traversable, URL::Origin::create_opaque());

    Clients clients;
    Vector<WebView::NavigationPopulationResult> results;
    auto creation = fetch_navigation_params(traversable, url, clients, results);
    Core::deferred_invoke([store = session.blob_url_store->make_weak_ptr(), url = Utf16String::from_utf8(url)] {
        if (store)
            store->remove_entries_added_by({ url }, WeakPtr<WebView::WebContentClient> {});
    });
    spin_until([&] { return results.size() == 1; });

    auto const* params = results[0].navigation_params.get_pointer<WebView::NavigationParams>();
    VERIFY(params);
    EXPECT(has_flag(params->final_sandboxing_flag_set, Web::HTML::SandboxingFlagSet::SandboxedScripts));

    auto const& source = results[0].blob_url_source;
    VERIFY(source.has_value());
    EXPECT(source->creator.origin.is_same_origin(creator_origin));
    EXPECT(source->creator.isolation_key == creator_key);
    EXPECT(!source->is_local_file_content);
}
