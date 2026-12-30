/*
 * Copyright (c) 2022-2023, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2023, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2023, Sam Atkins <atkinssj@serenityos.org>
 * Copyright (c) 2024, Jamie Mansfield <jmansfield@cadixdev.org>
 * Copyright (c) 2025, Shannon Booth <shannon@serenityos.org>
 * Copyright (c) 2025, Kenneth Myhra <kennethmyhra@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Debug.h>
#include <AK/NeverDestroyed.h>
#include <AK/kmalloc.h>
#include <LibCore/EventLoop.h>
#include <LibCore/ImmutableBytes.h>
#include <LibFetch/Fetch/Engine/FetchBodyDeliveryGate.h>
#include <LibFetch/Fetch/Engine/FetchByteChannel.h>
#include <LibFetch/Fetch/Engine/FetchExecutor.h>
#include <LibFetch/Fetch/Engine/InlineFetchExecutor.h>
#include <LibFetch/Fetch/Engine/NetworkTransportHandle.h>
#include <LibFetch/Fetch/Fetching/FetchEngine.h>
#include <LibFetch/Fetch/Fetching/NetworkBodyPump.h>
#include <LibFetch/Fetch/Fetching/NetworkObserverHooks.h>
#include <LibFetch/Fetch/Fetching/RefCountedFlag.h>
#include <LibFetch/Fetch/Fetching/RequestHeaders.h>
#include <LibFetch/Fetch/Infrastructure/FetchParams.h>
#include <LibFetch/Fetch/Infrastructure/FetchTimingInfo.h>
#include <LibFetch/Fetch/Infrastructure/HTTP.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/CORS.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Requests.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Responses.h>
#include <LibFetch/Fetch/Infrastructure/NetworkPartitionKey.h>
#include <LibFetch/Loader/LoaderConfig.h>
#include <LibFetch/MixedContent/AbstractOperations.h>
#include <LibFetch/ReferrerPolicy/AbstractOperations.h>
#include <LibFetch/UpgradeInsecureRequests/AbstractOperations.h>
#include <LibGC/Heap.h>
#include <LibHTTP/Cache/Utilities.h>
#include <LibHTTP/Method.h>
#include <LibRequests/Request.h>
#include <LibRequests/RequestTimingInfo.h>
#include <LibTextCodec/Encoder.h>
#include <LibWeb/ContentSecurityPolicy/BlockingAlgorithms.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/RustFFI.h>
#include <LibWeb/DOMURL/DOMURL.h>
#include <LibWeb/Fetch/Fetching/BodyStreamPullSource.h>
#include <LibWeb/Fetch/Fetching/ClientContextSnapshots.h>
#include <LibWeb/Fetch/Fetching/FetchEventSink.h>
#include <LibWeb/Fetch/Fetching/Fetching.h>
#include <LibWeb/Fetch/Infrastructure/FetchAlgorithms.h>
#include <LibWeb/Fetch/Infrastructure/FetchController.h>
#include <LibWeb/Fetch/Infrastructure/FetchRecord.h>
#include <LibWeb/Fetch/Infrastructure/HTTP/ResponseView.h>
#include <LibWeb/Fetch/Infrastructure/Task.h>
#include <LibWeb/FileAPI/BlobURLStore.h>
#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/Scripting/Agent.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Scripting/TemporaryExecutionContext.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/HTML/WorkerGlobalScope.h>
#include <LibWeb/Infra/SerializedURL.h>
#include <LibWeb/Loader/ResourceLoader.h>
#include <LibWeb/MediaClient/RustFFI.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/Page/RenderingStats.h>
#include <LibWeb/ResourceTiming/PerformanceResourceTiming.h>
#include <LibWeb/Streams/ReadableStream.h>
#include <LibWeb/Streams/ReadableStreamDefaultReader.h>
#include <LibWebCommon/Fetch/Infrastructure/HTTP/MIME.h>
#include <LibWebCommon/Fetch/Infrastructure/HTTP/Statuses.h>
#include <LibWebCommon/Fetch/Infrastructure/URL.h>
#include <LibWebCommon/HighResolutionTime/Clocks.h>
#include <LibWebCommon/Loader/UserAgent.h>
#include <LibWebCommon/SecureContexts/AbstractOperations.h>

namespace Web::Fetch::Fetching {

extern "C" {

// Defined in Bindings/Rust/src/fetch/fetching.rs.
void* web_fetch_response_body_stream_for_consumer(Streams::ReadableStream* stream, GC::Function<void()>* process_response_end_of_body);
void web_fetch_process_request_body_chunk_length(GC::Cell& process_request_body, u64 bytes_length);
void web_fetch_process_request_end_of_body(GC::Cell& process_request_body);
void web_fetch_process_response(GC::Cell& process_response, Infrastructure::ResponseView&);
void web_fetch_process_response_consume_body(GC::Cell& process_response_consume_body, Infrastructure::ResponseView&, bool is_failure, Core::ImmutableBytes const* body_bytes);

// Called by Bindings/Rust/src/fetch/fetching.rs.
Infrastructure::FetchController* web_fetch_fetch(HTML::EnvironmentSettingsObject&, Infrastructure::Request&, Engine::BodyIntent, GC::Cell* process_request_body, GC::Cell* process_response, GC::Cell* process_response_consume_body, bool use_parallel_queue);

// Defined in Bindings/Rust/src/html/preload_entry.rs.
bool web_html_consume_a_preloaded_resource(DOM::Document&, Infrastructure::Request*, GC::Cell& on_response_available, bool consumer_is_sync_xhr, bool& preload_reports_timing);

// Defined in Bindings/Rust/src/html/shared_responses.rs.
bool web_html_use_shared_response(DOM::Document&, Infrastructure::Request*, GC::Cell& on_response_available);
GC::Cell* web_html_share_response(DOM::Document&, Infrastructure::Request*);
void web_html_shared_response_did_receive_headers(GC::Cell& entry, Infrastructure::ResponseView&);
void web_html_shared_response_did_receive_body(GC::Cell& entry, Infrastructure::ResponseView&, Core::ImmutableBytes const* body_bytes);

// Called by Bindings/Rust/src/html/preload_entry.rs and shared_responses.rs.
void web_fetch_call_on_preloaded_response_available(GC::Function<void(RefPtr<Infrastructure::Response>)>& on_response_available, Infrastructure::Response* response);
void web_fetch_request_fields_to_match_with_vary(Infrastructure::Request const&, void* fields, void (*on_field)(void* fields, ReadonlyBytes name, ReadonlyBytes value));
}

void web_fetch_call_on_preloaded_response_available(GC::Function<void(RefPtr<Infrastructure::Response>)>& on_response_available, Infrastructure::Response* response)
{
    on_response_available.function()(response);
}

// The header fields that fetching the request now would send, as far as they can differ from those of an earlier request
// of the same client that has the same preload key.
void web_fetch_request_fields_to_match_with_vary(Infrastructure::Request const& original_request, void* fields, void (*on_field)(void* fields, ReadonlyBytes name, ReadonlyBytes value))
{
    auto request = original_request.clone();
    if (!request->client_snapshot())
        populate_request_from_client(request, resolve_fetch_client(request));
    auto loader_config = current_loader_config();

    // https://fetch.spec.whatwg.org/#concept-main-fetch
    // 5. Upgrade request to a potentially trustworthy URL, if appropriate.
    UpgradeInsecureRequests::upgrade_request_to_a_potentially_trustworthy_url_if_appropriate(request);

    // 6. Upgrade a mixed content request to a potentially trustworthy URL, if appropriate.
    MixedContent::upgrade_a_mixed_content_request_to_a_potentially_trustworthy_url_if_appropriate(request);

    // 8. If request’s referrer policy is the empty string, then set request’s referrer policy to request’s policy
    //    container’s referrer policy.
    if (request->referrer_policy() == ReferrerPolicy::ReferrerPolicy::EmptyString)
        request->set_referrer_policy(request->policy_container().get<NonnullRefPtr<HTML::PolicyContainer const>>()->referrer_policy);

    // 9. If request’s referrer is not "no-referrer", then set request’s referrer to the result of invoking determine
    //    request’s referrer.
    auto const* referrer = request->referrer().get_pointer<Infrastructure::Request::Referrer>();
    if (!referrer || *referrer != Infrastructure::Request::Referrer::NoReferrer) {
        if (auto determined_referrer = ReferrerPolicy::determine_requests_referrer(request); determined_referrer.has_value())
            request->header_list()->append({ "Referer"sv, TextCodec::isomorphic_encode(determined_referrer->serialize()) });
    }

    append_accept_header_if_missing(request);
    append_accept_language_header_if_missing(request, loader_config->config);
    if (!request->header_list()->contains("User-Agent"sv))
        request->header_list()->append({ "User-Agent"sv, Infrastructure::default_user_agent_value(loader_config->config, *request).to_byte_string() });
    if (loader_config->config.enable_global_privacy_control)
        request->header_list()->append({ "Sec-GPC"sv, "1"sv });
    append_fetch_metadata_headers_for_request(*request);
    update_request_headers_for_webdriver_bidi(*HTML::surrounding_agent().network_activity_observers, *request);

    for (auto const& header : *request->header_list())
        on_field(fields, header.name.bytes(), header.value.bytes());
}

// The view of the body of response, for the document that loads it, which takes the channel the body's bytes arrive
// through.
static GC::Ptr<Infrastructure::Body> create_body_view(HTML::EnvironmentSettingsObject& settings_object, Infrastructure::Response& response)
{
    auto body = response.body();
    if (!body.has_value())
        return {};

    auto stream = Streams::ReadableStream::create(settings_object);
    if (auto const* bytes = body->bytes().get_pointer<Core::ImmutableBytes>())
        return Infrastructure::Body::create_over_bytes(stream, *bytes);

    auto channel = body->bytes().get<NonnullRefPtr<Engine::FetchByteChannel>>();
    auto length = body->length();
    response.set_body(Infrastructure::ResponseBody { Infrastructure::ResponseBody::ReadThroughStream {}, length });
    return create_body_from_channel(stream, nullptr, move(channel));
}

using CreateBodyStreamSteps = Infrastructure::FetchController::CreateBodyStreamSteps;

static GC::Ref<Infrastructure::FetchController> fetch_with_body_streams(HTML::EnvironmentSettingsObject&, Infrastructure::Request&, Infrastructure::FetchAlgorithms const&, UseParallelQueue, CreateResponseBodyTransferLease, GC::Ptr<CreateBodyStreamSteps>);

GC::Ref<Infrastructure::FetchController> fetch(HTML::EnvironmentSettingsObject& settings_object, Infrastructure::Request& request, Infrastructure::FetchAlgorithms const& algorithms, UseParallelQueue use_parallel_queue, CreateResponseBodyTransferLease create_response_body_transfer_lease)
{
    return fetch_with_body_streams(settings_object, request, algorithms, use_parallel_queue, create_response_body_transfer_lease, nullptr);
}

GC::Ref<Infrastructure::FetchController> fetch(HTML::EnvironmentSettingsObject& settings_object, Infrastructure::Request& request, Infrastructure::FetchAlgorithms const& algorithms, GC::Ref<CreateBodyStreamSteps> create_body_stream_steps)
{
    return fetch_with_body_streams(settings_object, request, algorithms, UseParallelQueue::No, CreateResponseBodyTransferLease::No, create_body_stream_steps);
}

GC::Ref<ProcessResponseConsumeBodyFunction> create_process_response_consume_body(GC::Cell& steps)
{
    return GC::create_function(GC::Heap::the(), GC::captures(GC::Ref { steps }), [](GC::Ref<GC::Cell>& steps, GC::Ref<Infrastructure::ResponseView> response, Infrastructure::FetchAlgorithms::BodyBytes body_bytes) {
        auto is_failure = body_bytes.has<Infrastructure::FetchAlgorithms::ConsumeBodyFailureTag>();
        web_fetch_process_response_consume_body(steps, response, is_failure, body_bytes.get_pointer<Core::ImmutableBytes>());
    });
}

Infrastructure::FetchController* web_fetch_fetch(HTML::EnvironmentSettingsObject& settings_object, Infrastructure::Request& request, Engine::BodyIntent body_intent, GC::Cell* process_request_body, GC::Cell* process_response, GC::Cell* process_response_consume_body, bool use_parallel_queue)
{
    Infrastructure::FetchAlgorithms::Input fetch_algorithms_input { body_intent };
    if (process_request_body) {
        fetch_algorithms_input.process_request_body_chunk_length = GC::create_function<void(u64)>(GC::Heap::the(), GC::captures(GC::Ref { *process_request_body }), [](GC::Ref<GC::Cell>& steps, u64 bytes_length) {
            web_fetch_process_request_body_chunk_length(steps, bytes_length);
        });
        fetch_algorithms_input.process_request_end_of_body = GC::create_function<void()>(GC::Heap::the(), GC::captures(GC::Ref { *process_request_body }), [](GC::Ref<GC::Cell>& steps) {
            web_fetch_process_request_end_of_body(steps);
        });
    }
    if (process_response) {
        fetch_algorithms_input.process_response = GC::create_function(GC::Heap::the(), GC::captures(GC::Ref { *process_response }), [](GC::Ref<GC::Cell>& steps, GC::Ref<Infrastructure::ResponseView> response) {
            web_fetch_process_response(steps, response);
        });
    }
    if (process_response_consume_body)
        fetch_algorithms_input.process_response_consume_body = create_process_response_consume_body(*process_response_consume_body);
    return fetch(settings_object, request, Infrastructure::FetchAlgorithms::create(move(fetch_algorithms_input)), use_parallel_queue ? UseParallelQueue::Yes : UseParallelQueue::No).ptr();
}

// AD-HOC: Whether a document that is still loading fetches the resource only once for all of its equal requests, see
//         Bindings/Rust/src/html/shared_responses.rs. A request that script makes with fetch() or XMLHttpRequest has no
//         destination, so it always gets a response of its own.
static bool document_may_share_response(Infrastructure::Request const& request, Infrastructure::FetchAlgorithms const& algorithms, UseParallelQueue use_parallel_queue)
{
    using Destination = Infrastructure::Request::Destination;
    return request.destination().has_value()
        && first_is_one_of(*request.destination(), Destination::Font, Destination::Script, Destination::Style)
        && request.cache_mode() == HTTP::CacheMode::Default
        && algorithms.body_intent() == Engine::BodyIntent::ConsumeForCallback
        && algorithms.process_response_consume_body()
        && use_parallel_queue == UseParallelQueue::No;
}

// The algorithms, which also hand the response over to the entry that shares it.
static GC::Ref<Infrastructure::FetchAlgorithms> algorithms_sharing_response(Infrastructure::FetchAlgorithms const& algorithms, GC::Ref<GC::Cell> entry)
{
    Infrastructure::FetchAlgorithms::Input input { algorithms.body_intent() };
    input.process_request_body_chunk_length = algorithms.process_request_body_chunk_length();
    input.process_request_end_of_body = algorithms.process_request_end_of_body();
    input.process_early_hints_response = algorithms.process_early_hints_response();
    input.process_response = GC::create_function(GC::Heap::the(), GC::captures(entry, algorithms.process_response()), [](auto& entry, auto& process_response, GC::Ref<Infrastructure::ResponseView> response) {
        web_html_shared_response_did_receive_headers(entry, response);
        if (process_response)
            process_response->function()(response);
    });
    input.process_response_end_of_body = algorithms.process_response_end_of_body();
    input.process_response_consume_body = GC::create_function(GC::Heap::the(), GC::captures(entry, algorithms.process_response_consume_body()), [](auto& entry, auto& process_response_consume_body, GC::Ref<Infrastructure::ResponseView> response, Infrastructure::FetchAlgorithms::BodyBytes body_bytes) {
        web_html_shared_response_did_receive_body(entry, response, body_bytes.get_pointer<Core::ImmutableBytes>());
        process_response_consume_body->function()(response, move(body_bytes));
    });
    input.request_body_reader = algorithms.request_body_reader();
    return Infrastructure::FetchAlgorithms::create(move(input));
}

// https://fetch.spec.whatwg.org/#concept-fetch
static GC::Ref<Infrastructure::FetchController> fetch_with_body_streams(HTML::EnvironmentSettingsObject& settings_object, Infrastructure::Request& request, Infrastructure::FetchAlgorithms const& algorithms, UseParallelQueue use_parallel_queue, CreateResponseBodyTransferLease create_response_body_transfer_lease, GC::Ptr<CreateBodyStreamSteps> create_body_stream_steps)
{
    dbgln_if(WEB_FETCH_DEBUG, "Fetch: Running 'fetch' with: request @ {}", &request);

    // 1. Assert: request’s mode is "navigate" or processEarlyHintsResponse is null.
    VERIFY(request.mode() == Infrastructure::Request::Mode::Navigate || !algorithms.process_early_hints_response());

    // 2. Let taskDestination be null.
    Infrastructure::TaskDestination task_destination;

    // 3. Let crossOriginIsolatedCapability be false.
    auto cross_origin_isolated_capability = HTML::CanUseCrossOriginIsolatedAPIs::No;

    auto client = resolve_fetch_client(request);

    // 4. Populate request from client given request.
    populate_request_from_client(request, client);

    // 5. If request’s client is non-null, then:
    if (client.has_value()) {
        // 1. Set taskDestination to request’s client’s global object.
        // AD-HOC: A client another process hosts has its global object there, so the fetch's tasks run in the realm
        //         that started it.
        task_destination = client->visit(
            [](GC::Ref<HTML::EnvironmentSettingsObject> const& settings_object) { return settings_object; },
            [&](NonnullRefPtr<HTML::RemoteEnvironmentSettings const> const&) { return GC::Ref { settings_object }; });

        // 2. Set crossOriginIsolatedCapability to request’s client’s cross-origin isolated capability.
        cross_origin_isolated_capability = request.client_snapshot()->cross_origin_isolated_capability;
    }

    // 6. If useParallelQueue is true, then set taskDestination to the result of starting a new parallel queue.
    if (use_parallel_queue == UseParallelQueue::Yes)
        task_destination = HTML::ParallelQueue::create();

    // 7. Let timingInfo be a new fetch timing info whose start time and post-redirect start time are the coarsened
    //    shared current time given crossOriginIsolatedCapability, and render-blocking is set to request’s
    //    render-blocking.
    auto timing_info = Infrastructure::FetchTimingInfo::create();
    auto now = HighResolutionTime::coarsened_shared_current_time(cross_origin_isolated_capability);
    timing_info->set_start_time(now);
    timing_info->set_post_redirect_start_time(now);
    timing_info->set_render_blocking(request.render_blocking());

    // 8. Let fetchParams be a new fetch params whose request is request, timing info is timingInfo, process request
    //    body chunk length is processRequestBodyChunkLength, process request end-of-body is processRequestEndOfBody,
    //    process early hints response is processEarlyHintsResponse, process response is processResponse, process
    //    response consume body is processResponseConsumeBody, process response end-of-body is processResponseEndOfBody,
    //    task destination is taskDestination, and cross-origin isolated capability is crossOriginIsolatedCapability.
    auto& agent = HTML::relevant_agent(settings_object);
    VERIFY(agent.fetch_executor);
    auto controller = Infrastructure::FetchController::create(agent.fetch_controller_registry);
    auto fetch_params = controller->create_fetch_params(request, algorithms, timing_info, current_loader_config());
    controller->set_settings_object(settings_object);
    controller->set_create_body_stream_steps(create_body_stream_steps);
    controller->set_task_destination(task_destination);
    controller->set_keepalive(request.keepalive());
    // AD-HOC: A fetch's network requests are loaded and reported for the page of the realm that starts it.
    auto& page = *controller->page();
    // NB: Workers have a Page shim without a navigable or a browser page ID. Their requests are attributed through the
    //     worker's browser-level owners.
    if (page.has_top_level_traversable())
        fetch_params->set_originating_page_id(page.client().id());
    fetch_params->set_cross_origin_isolated_capability(cross_origin_isolated_capability);
    fetch_params->set_has_response_body_transfer_lease(create_response_body_transfer_lease == CreateResponseBodyTransferLease::Yes);

    // 9. If request’s body is a byte sequence, then set request’s body to request’s body as a body.
    if (auto* buffer = request.body().get_pointer<ByteBuffer>())
        request.set_body(Infrastructure::FetchBody::from_bytes(Core::ImmutableBytes::adopt(move(*buffer))));

    // AD-HOC: The blob URL entry of request’s URL is resolved here, when the fetch starts, so that scheme fetch needs no
    //         page. It is the entry of request’s current URL there, since no redirect leads to a blob URL.
    if (request.url().scheme() == "blob"sv) {
        auto& page = settings_object.page();
        auto blob_url_entry = FileAPI::blob_url_entry_in_the_user_agent_store(page, request.url());
        fetch_params->set_blob_url_entry(move(blob_url_entry));
    }

    // 10. Run the WebDriver BiDi clone network request body steps with request.
    // FIXME: Run the WebDriver BiDi clone network request body steps.

    auto local_client = HTML::settings_object_of_fetch_client(client);
    auto* client_window = local_client ? as_if<HTML::Window>(local_client->global_object_impl()) : nullptr;

    // 11. If all of the following conditions are true:
    if (
        // - request’s URL’s scheme is an HTTP(S) scheme
        Infrastructure::is_http_or_https_scheme(request.url().scheme())
        // - request’s mode is "same-origin", "cors", or "no-cors"
        && (request.mode() == Infrastructure::Request::Mode::SameOrigin || request.mode() == Infrastructure::Request::Mode::CORS || request.mode() == Infrastructure::Request::Mode::NoCORS)
        // - request’s client is not null, and request’s client’s global object is a Window object
        // AD-HOC: A request whose Window client another process hosts consumes no preloaded resource: the client's
        //         document, which holds its preloads, is in that process.
        && client_window
        // - request’s method is `GET`
        && request.method().equals_ignoring_ascii_case("GET"sv)
        // - request’s unsafe-request flag is not set or request’s header list is empty
        && (!request.unsafe_request() || request.header_list()->is_empty())) {
        // 1. Assert: request’s origin is same origin with request’s client’s origin.
        VERIFY(request.origin().has<URL::Origin>() && request.origin().get<URL::Origin>().is_same_origin(request.client_snapshot()->origin));

        // 2. Let onPreloadedResponseAvailable be an algorithm that runs the following step given a response
        //    response: set fetchParams’s preloaded response candidate to response.
        auto on_preloaded_response_available = GC::create_function(GC::Heap::the(), GC::captures(fetch_params, controller), [](auto& fetch_params, auto& controller, RefPtr<Infrastructure::Response> response) {
            controller->set_waits_for_preloaded_response(false);

            // AD-HOC: A fetch whose preload was cancelled reports its own timing, as one that found no preload does.
            if (!response)
                controller->set_preload_reports_timing(false);

            // NB: Once the fetch has started, its engine runs main fetch, which waits for the response there.
            if (auto fetch_id = controller->started_fetch_id(); fetch_id.has_value()) {
                controller->started_fetch_executor().post(Engine::Command::PreloadResponseResolved { *fetch_id, move(response) });
                return;
            }
            if (response)
                fetch_params->set_preloaded_response_candidate(response.release_nonnull());
            else
                fetch_params->set_preloaded_response_candidate(Empty {});
        });

        // 3. Let foundPreloadedResource be the result of invoking consume a preloaded resource for request’s
        //    window, given request’s URL, request’s destination, request’s mode, request’s credentials mode,
        //    request’s integrity metadata, and onPreloadedResponseAvailable.
        bool preload_reports_timing = false;
        auto found_preloaded_resource = web_html_consume_a_preloaded_resource(
            client_window->associated_document(),
            &NonnullRefPtr { request }.leak_ref(),
            on_preloaded_response_available,
            fetch_params->control_block().body_intent() == Engine::BodyIntent::SyncAccumulate,
            preload_reports_timing);
        controller->set_preload_reports_timing(preload_reports_timing);

        // AD-HOC: Without a preloaded resource, the response of an equal request of the document will do while it loads.
        auto may_share_response = document_may_share_response(request, algorithms, use_parallel_queue);
        if (!found_preloaded_resource && may_share_response) {
            found_preloaded_resource = web_html_use_shared_response(
                client_window->associated_document(),
                &NonnullRefPtr { request }.leak_ref(),
                on_preloaded_response_available);
        }

        // 4. If foundPreloadedResource is true and fetchParams’s preloaded response candidate is null, then set
        //    fetchParams’s preloaded response candidate to "pending".
        if (found_preloaded_resource && fetch_params->preloaded_response_candidate().has<Empty>()) {
            fetch_params->set_preloaded_response_candidate(Infrastructure::FetchParams::PreloadedResponseCandidatePendingTag {});
            controller->set_waits_for_preloaded_response(true);
        }

        // AD-HOC: Share the response of this fetch, unless one for the same requests is shared already.
        if (may_share_response) {
            if (auto* entry = web_html_share_response(client_window->associated_document(), &NonnullRefPtr { request }.leak_ref())) {
                controller->set_shared_response(*entry);
                controller->set_algorithms(algorithms_sharing_response(algorithms, *entry));
            }
        }
    }

    // 12. If request’s header list does not contain `Accept`, then:
    append_accept_header_if_missing(request);

    // 13. If request’s header list does not contain `Accept-Language` and request’s client is non-null:
    // FIXME: Append the WebDriver BiDi emulated language for request’s client.

    // 14. If request’s header list does not contain `Accept-Language`, then user agents should append
    //     (`Accept-Language, an appropriate header value) to request’s header list.
    append_accept_language_header_if_missing(request, fetch_params->loader_config());

    // 15. If request’s internal priority is null, then use request’s priority, initiator, destination, and
    //     render-blocking in an implementation-defined manner to set request’s internal priority to an
    //     implementation-defined object.
    // NOTE: The user-agent-defined object could encompass stream weight and dependency for HTTP/2, and equivalent
    //       information used to prioritize dispatch and processing of HTTP/1 fetches.

    // 16. If request is a subresource request, then:
    if (request.is_subresource_request()) {
        // 1. Let record be a new fetch record whose request is request and controller is fetchParams’s controller.
        auto record = Infrastructure::FetchRecord::create(request, controller);

        // 2. Append record to request’s client’s fetch group’s fetch records.
        // AD-HOC: A client another process hosts has its fetch group there.
        if (local_client)
            local_client->fetch_group().append(record);

        // AD-HOC: A keepalive request's body length counts toward its fetch group's keepalive quota from here until
        //         its done flag is set, its body is null or the request is destroyed, since its fetch record can be
        //         collected before then.
        if (request.keepalive()) {
            auto body_length = request.body().visit(
                [](Empty) -> u64 { return 0; },
                [](ByteBuffer const& buffer) -> u64 { return buffer.size(); },
                [](Infrastructure::FetchBody const& body) -> u64 { return body.length().value_or(0); });
            request.set_keepalive_quota_reservation(request.client_snapshot()->keepalive_quota_accountant->reserve(body_length));
        }
    }

    if (Core::StatsLog::the() && client_window && request.is_subresource_request())
        begin_rendering_pending_operation(controller.ptr(), client_window->associated_document(), RenderingPendingReason::ResourceFetchesInFlight);

    // 17. Run main fetch given fetchParams.
    main_fetch(fetch_params, ContentSecurityPolicy::violation_reporter_for_request(settings_object, request), agent.fetch_executor->known_hsts_host_provider());

    // 18. Return fetchParams’s controller.
    return controller;
}

// https://fetch.spec.whatwg.org/#populate-request-from-client
void populate_request_from_client(Infrastructure::Request& request, Optional<HTML::FetchClient> const& client)
{
    auto local_client = HTML::settings_object_of_fetch_client(client);

    // 1. If request’s traversable for user prompts is "client":
    auto const* traversable_for_user_prompts = request.traversable_for_user_prompts().get_pointer<Infrastructure::Request::TraversableForUserPrompts>();
    if (traversable_for_user_prompts && *traversable_for_user_prompts == Infrastructure::Request::TraversableForUserPrompts::Client) {
        // 1. Set request’s traversable for user prompts to "no-traversable".
        request.set_traversable_for_user_prompts(Infrastructure::Request::TraversableForUserPrompts::NoTraversable);

        // 2. If request’s client is non-null:
        // AD-HOC: The settings of a client another process hosts do not name its global object's navigable, so its
        //         requests have no traversable for user prompts.
        if (local_client) {
            // 1. Let global be request’s client’s global object.
            auto& global = local_client->global_object_impl();

            // 2. If global is a Window object and global’s navigable is not null, then set request’s traversable for
            //    user prompts to global’s navigable’s traversable navigable.
            if (auto const* window = as_if<HTML::Window>(global)) {
                if (window->navigable())
                    request.set_traversable_for_user_prompts(window->navigable()->traversable_navigable()->id());
            }
        }
    }

    // 2. If request’s origin is "client":
    auto const* origin = request.origin().get_pointer<Infrastructure::Request::Origin>();
    if (origin && *origin == Infrastructure::Request::Origin::Client) {
        // 1. Assert: request’s client is non-null.
        VERIFY(client.has_value());

        // 2. Set request’s origin to request’s client’s origin.
        request.set_origin(HTML::origin_of_fetch_client(*client));
    }

    // 3. If request’s policy container is "client":
    auto const* policy_container = request.policy_container().get_pointer<Infrastructure::Request::PolicyContainer>();
    if (policy_container && *policy_container == Infrastructure::Request::PolicyContainer::Client) {
        // 1. If request’s client is non-null, then set request’s policy container to a clone of request’s client’s
        //    policy container.
        if (client.has_value()) {
            request.set_policy_container(client->visit(
                [](GC::Ref<HTML::EnvironmentSettingsObject> const& settings_object) { return settings_object->policy_container()->clone(); },
                [](NonnullRefPtr<HTML::RemoteEnvironmentSettings const> const& settings) {
                    return HTML::create_a_policy_container_from_serialized_policy_container(settings->settings.policy_container);
                }));
        }
        // 2. Otherwise, set request’s policy container to a new policy container.
        else {
            request.set_policy_container(HTML::PolicyContainer::create());
        }
    }

    // AD-HOC: Take a snapshot of the client for main fetch and the steps under it, which reach the client itself only
    //         through its global object, to queue tasks and to report violations and timing.
    if (client.has_value())
        request.set_client_snapshot(client->visit([](auto const& client) { return snapshot_client_context(*client); }));
}

GC::Ref<Infrastructure::FetchController> fetch_controller_of(Infrastructure::FetchParams const& fetch_params)
{
    auto controller = HTML::surrounding_agent().fetch_controller_registry.find(fetch_params.controller_token().value());
    VERIFY(controller);
    return *controller;
}

// https://fetch.spec.whatwg.org/#concept-main-fetch
// Main fetch given recursive false continues at step 11.
static void continue_main_fetch_in_parallel(Infrastructure::FetchParams const& fetch_params, RefPtr<Infrastructure::Response> response)
{
    auto request = fetch_params.request();

    // 11. If recursive is false, then run the remaining steps in parallel.
    auto controller = fetch_controller_of(fetch_params);

    auto& agent = HTML::surrounding_agent();
    auto fetch_id = Engine::FetchEngineRecords::next_fetch_id();
    agent.fetch_controller_registry.root_fetch(fetch_id, controller);
    auto& fetch_executor = *agent.fetch_executor;
    controller->set_started_fetch(fetch_id, fetch_executor);
    controller->set_observed_request(observed_request(request, fetch_params.timing_info()));
    auto start_fetch_input = fetch_params.start_fetch_input(fetch_id, response, make<FetchEventSink>(*controller), PageNetworkLoader::create(controller->page()));
    fetch_executor.post(Engine::Command::StartFetch { move(start_fetch_input) });

    // NB: A fetch stopped, aborted or terminated before it started is stopped once it starts.
    if (!fetch_params.control_block().is_ongoing())
        controller->stop_request();
}

// https://fetch.spec.whatwg.org/#concept-main-fetch
// NB: This is main fetch given recursive false, which the agent runs for a fetch.
void main_fetch(Infrastructure::FetchParams const& fetch_params, ContentSecurityPolicy::ViolationReporter const& report_violation, Engine::KnownHSTSHostProvider& known_hsts_host_provider)
{
    auto steps = prepare_main_fetch(fetch_params, report_violation, known_hsts_host_provider);
    if (!steps.host_to_look_up.has_value()) {
        continue_main_fetch_in_parallel(fetch_params, move(steps.response));
        return;
    }

    auto controller = GC::make_root(fetch_controller_of(fetch_params));
    known_hsts_host_provider.look_up(fetch_params, *steps.host_to_look_up, [fetch_params = NonnullRefPtr { fetch_params }, response = move(steps.response), controller = move(controller)](bool is_known_hsts_host) mutable {
        if (is_known_hsts_host)
            upgrade_request_to_https(fetch_params->request());
        continue_main_fetch_in_parallel(*fetch_params, move(response));
    });
}

// https://mimesniff.spec.whatwg.org/#minimize-a-supported-mime-type
// NB: Which MIME types the user agent supports is left to the user agent. These are HTML, CSS, plain text, WebVTT, the
//     image types that are decoded and the audio and video containers that are demuxed.
static bool is_supported_by_the_user_agent(MimeSniff::MimeType const& mime_type)
{
    if (mime_type.is_html() || mime_type.essence().is_one_of("text/css"sv, "text/plain"sv, "text/vtt"sv))
        return true;
    if (mime_type.is_image()) {
        // NB: The essence of a MIME type is ASCII, so its bytes are its Latin-1 code units.
        auto essence = mime_type.essence().bytes();
        return DOM::RustFFI::rust_html_is_supported_image_type(essence.data(), nullptr, essence.size());
    }
    if (mime_type.is_audio_or_video())
        return MediaClient::RustFFI::media_client_is_supported_file_container(mime_type.type().bytes(), mime_type.subtype().bytes());
    return false;
}

// https://fetch.spec.whatwg.org/#fetch-finale
void finish_fetch_response_handover(GC::Ref<Infrastructure::FetchController> controller, Engine::Event::ResponseDelivery delivery)
{
    auto& settings_object = controller->settings_object();
    auto request = controller->request();
    auto const& response = *delivery.response;

    // NB: Only a navigation processes a manual redirect, and the UI process fetches navigations.
    VERIFY(!delivery.manual_redirect.has_value());

    // NB: The body view takes the channel that the internal response's body arrives through.
    auto body_view = delivery.body.visit(
        [](Engine::NullBody) -> GC::Ptr<Infrastructure::Body> { return {}; },
        [&](Engine::Delivered<Engine::NonNullLocalBodyHandle> const& delivered) {
            return delivered.handle().visit(
                [&](Core::ImmutableBytes const& bytes) -> GC::Ptr<Infrastructure::Body> { return Infrastructure::Body::create_over_bytes(controller->create_body_stream(), bytes); },
                [&](NonnullRefPtr<Engine::FetchByteChannel> const& channel) -> GC::Ptr<Infrastructure::Body> { return create_body_from_channel(controller->create_body_stream(), controller, channel); });
        });
    auto response_view = Infrastructure::ResponseView::create(delivery.response, body_view);

    // AD-HOC: timingInfo belongs to the fetch's engine, so the steps below use the agent's own copy of it, made of the
    //         fields settled so far, the network phases settled last and the end time last set for the fetch. Those
    //         settled or set later reach the latest handover's copy.
    auto agent_timing_info = controller->control_block().hand_over_timing(delivery.timing_seed);

    // https://html.spec.whatwg.org/multipage/document-lifecycle.html#initialise-the-document-object
    // NOTE: The create and initialize a Document object algorithm extracts full timing info for navigation requests
    //       whose destination can also be "embed", "frame", "iframe", or "object".

    // 3. If fetchParams's request's destination is "document", then set fetchParams's controller's full timing info
    //    to fetchParams's timing info.
    if (request->is_navigation_request())
        controller->control_block().set_full_timing_info(agent_timing_info);

    // AD-HOC: We extract step 2 of processResponseEndOfBody into a separate lambda, given unsafeEndTime, so that the
    //         error path and network completion can also run it. The fetch spec only runs processResponseEndOfBody on
    //         successful body read (via the transform stream's flush algorithm). However, processResponseConsumeBody
    //         is called for both success and failure, and specs like HTML's preload algorithm expect to be able to
    //         call reportTiming from within processResponseConsumeBody. So we ensure report_timing_steps is set on
    //         error too, which allows reportTiming to work without asserting, and still produces useful timing data
    //         for failed fetches.
    auto timing_reported = RefCountedFlag::create(false);
    auto setup_report_timing_steps = GC::create_function(GC::Heap::the(), GC::captures(response_view->record(), request, controller, agent_timing_info, timing_reported), [](auto& response, auto& request, auto& controller, auto& timing_info, auto& timing_reported, HighResolutionTime::DOMHighResTimeStamp unsafe_end_time) {
        // 2. Set fetchParams’s controller’s report timing steps to the following steps given a global object global:
        NonnullRefPtr control_block = controller->control_block();
        controller->set_report_timing_steps(GC::create_function(GC::Heap::the(), GC::captures(response, request, control_block, timing_info, unsafe_end_time, timing_reported), [](auto& response, auto& request, auto& control_block, auto& timing_info, auto& unsafe_end_time, auto& timing_reported, HTML::EnvironmentSettingsObject& global_settings_object) {
            // NB: Network completion and consuming the response body can both request a timing report.
            if (timing_reported->value())
                return;
            timing_reported->set_value(true);

            // 1. If fetchParams’s request’s URL’s scheme is not an HTTP(S) scheme, then return.
            if (!Infrastructure::is_http_or_https_scheme(request->url().scheme()))
                return;

            // 2. Set timingInfo’s end time to the relative high resolution time given unsafeEndTime and global.
            // FIXME: Spec issue: Using relative time here is incorrect, as end time is converted to relative time by
            //        Resource Timing, causing it to take a relative time of an already relative time, effectively make
            //        it always a negative value approximately the value of the time origin.
            //        https://github.com/whatwg/fetch/issues/1812
            timing_info->set_end_time(unsafe_end_time);
            // AD-HOC: The agent keeps this as the end time last set for the fetch, which later handovers and WebDriver
            //         BiDi's events take.
            control_block->set_end_time(unsafe_end_time);

            // 3. Let cacheState be response’s cache state.
            auto cache_state = response->cache_state();

            // 4. Let bodyInfo be response’s body info.
            auto body_info = response->body_info();

            // 5. If response’s timing allow passed flag is not set, then set timingInfo to the result of creating an
            //    opaque timing info for timingInfo, set bodyInfo to a new response body info, and set cacheState to
            //    the empty string.
            // NOTE: This covers the case of response being a network error.
            if (!response->timing_allow_passed()) {
                timing_info = Infrastructure::create_opaque_timing_info(timing_info);
                body_info = Infrastructure::Response::BodyInfo {};
                cache_state = {};
            }

            // 6. Let responseStatus be 0.
            auto response_status = 0;

            // 7. If fetchParams’s request’s mode is not "navigate" or response’s redirect taint is "same-origin":
            if (request->mode() != Infrastructure::Request::Mode::Navigate || response->redirect_taint() == Infrastructure::RedirectTaint::SameOrigin) {
                // 1. Set responseStatus to response’s status.
                response_status = response->status();

                // 2. Let mimeType be the result of extracting a MIME type from response’s header list.
                auto mime_type = Infrastructure::extract_mime_type(response->header_list());

                // 3. If mimeType is non-null, then set bodyInfo’s content type to the result of minimizing a supported MIME type given mimeType.
                if (mime_type.has_value())
                    body_info.content_type = Utf16String::from_utf8(MimeSniff::minimise_a_supported_mime_type(mime_type.value(), is_supported_by_the_user_agent(mime_type.value())));
            }

            // 8. If fetchParams’s request’s initiator type is not null, then mark resource timing given timingInfo,
            //    request’s URL, request’s initiator type, global, cacheState, bodyInfo, and responseStatus.
            if (request->initiator_type().has_value()) {
                auto initiator_type = Infrastructure::initiator_type_to_string(request->initiator_type().value());
                ResourceTiming::mark_resource_timing(timing_info, utf16_string_from_url_ascii(request->url().serialize()), initiator_type, global_settings_object, cache_state, body_info, response_status);
            }
        }));
    });

    // NB: Share step 3 of processResponseEndOfBodyTask with the network-completion timing path.
    auto report_timing_if_appropriate = GC::create_function(GC::Heap::the(), GC::captures(request, controller), [](NonnullRefPtr<Infrastructure::Request>& request, GC::Ref<Infrastructure::FetchController>& controller) {
        // 3. If fetchParams’s request’s initiator type is non-null and fetchParams’s request’s client’s global
        //    object is fetchParams’s task destination, then run fetchParams’s controller’s report timing steps
        //    given fetchParams’s request’s client’s global object.
        // AD-HOC: Not when this fetch consumed a preload that reports its own timing. Other engines report a single
        //         entry for a preloaded resource and its consumer.
        // AD-HOC: The global object of a client another process hosts is in that process, so the fetch reports its
        //         timing to the global object of the realm that started it.
        auto const* task_destination_settings_object = controller->task_destination().get_pointer<GC::Ref<HTML::EnvironmentSettingsObject>>();
        if (task_destination_settings_object != nullptr && request->initiator_type().has_value() && !controller->preload_reports_timing()) {
            auto client = resolve_fetch_client(request);
            auto client_global_is_task_destination = client.has_value()
                && client->visit(
                    [&](GC::Ref<HTML::EnvironmentSettingsObject> const& settings_object) { return settings_object == *task_destination_settings_object; },
                    [](NonnullRefPtr<HTML::RemoteEnvironmentSettings const> const&) { return true; });
            if (client_global_is_task_destination)
                controller->report_timing(**task_destination_settings_object);
        }
    });

    // 4. Let processResponseEndOfBody be the following steps:
    auto process_response_end_of_body = GC::create_function(GC::Heap::the(), GC::captures(request, controller, response_view, agent_timing_info, setup_report_timing_steps, report_timing_if_appropriate), [](auto& request, auto& controller, auto& response_view, auto& agent_timing_info, auto& setup_report_timing_steps, auto& report_timing_if_appropriate) {
        // 1. Let unsafeEndTime be the unsafe shared current time.
        auto unsafe_end_time = HighResolutionTime::unsafe_shared_current_time();

        // 2. (See setup_report_timing_steps above)
        setup_report_timing_steps->function()(unsafe_end_time);
        if (!response_view->is_network_error())
            report_response_completed_to_observers(controller, *response_view->record()->unsafe_response(), *agent_timing_info);

        // 3. Let processResponseEndOfBodyTask be the following steps:
        auto process_response_end_of_body_task = GC::create_function(GC::Heap::the(), GC::captures(request, controller, response_view, report_timing_if_appropriate), [](auto& request, auto& controller, auto& response_view, auto& report_timing_if_appropriate) {
            // 1. Set fetchParams’s request’s done flag.
            request->set_done(true);
            end_rendering_pending_operation(controller.ptr());

            // 2. If fetchParams’s process response end-of-body is non-null, then run fetchParams’s process response
            //    end-of-body given response.
            auto algorithms = controller->algorithms();
            if (algorithms->process_response_end_of_body())
                algorithms->process_response_end_of_body()->function()(response_view);

            report_timing_if_appropriate->function()();
        });

        // 4. Queue a fetch task to run processResponseEndOfBodyTask with fetchParams’s task destination.
        controller->queue_fetch_task(move(process_response_end_of_body_task));
    });

    // 5. If fetchParams’s process response is non-null, then queue a fetch task to run fetchParams’s process response
    //    given response, with fetchParams’s task destination.
    if (auto process_response = controller->algorithms()->process_response()) {
        // AD-HOC: For a sync XHR's body, run processResponse directly (see read_body_in_parallel below).
        if (controller->control_block().body_intent() == Engine::BodyIntent::SyncAccumulate) {
            process_response->function()(response_view);
        } else {
            controller->queue_fetch_task(GC::create_function(GC::Heap::the(), GC::captures(controller, response_view), [](auto& controller, auto& response_view) {
                controller->algorithms()->process_response()->function()(response_view);
            }));
        }
    }

    // 6. Let internalResponse be response, if response is a network error; otherwise response’s internal response.
    auto internal_response = response.is_network_error() ? delivery.response : response.unsafe_response();

    // AD-HOC: Report a body's timing once the network has delivered it. Fetch reports it from the flush of the
    //         transform the body is piped through, which backpressure on an unread body can hold back.
    if (!delivery.body.has<Engine::NullBody>()) {
        GC::Ptr<GC::Function<void(HighResolutionTime::DOMHighResTimeStamp)>> network_completion_steps;
        auto observes_fetches = HTML::surrounding_agent().network_activity_observers->observes_fetches();
        if (request->initiator_type().has_value() || (observes_fetches && !request->is_navigation_request())) {
            network_completion_steps = GC::create_function(GC::Heap::the(), GC::captures(controller, response_view, agent_timing_info, setup_report_timing_steps, report_timing_if_appropriate), [](auto& controller, auto& response_view, auto& agent_timing_info, auto& setup_report_timing_steps, auto& report_timing_if_appropriate, HighResolutionTime::DOMHighResTimeStamp unsafe_end_time) {
                setup_report_timing_steps->function()(unsafe_end_time);
                report_timing_if_appropriate->function()();
                report_response_completed_to_observers(controller, *response_view->record()->unsafe_response(), *agent_timing_info);
            });
        }
        // NB: Only a channel still being written at the handover has a delivery id, which its EndOfBody carries.
        auto const& handle = delivery.body.get<Engine::Delivered<Engine::NonNullLocalBodyHandle>>().handle();
        auto const* channel = handle.get_pointer<NonnullRefPtr<Engine::FetchByteChannel>>();
        auto delivery_id = channel ? (*channel)->delivery_id() : Optional<Engine::DeliveryId> {};
        if (delivery_id.has_value())
            controller->when_body_ends(*delivery_id, network_completion_steps);
        else if (network_completion_steps)
            network_completion_steps->function()(HighResolutionTime::unsafe_shared_current_time());
    }

    if (Core::StatsLog::the() && body_view)
        track_rendering_pending_stream(controller.ptr(), *body_view->stream());

    auto algorithms = controller->algorithms();

    // NB: Nobody reads the body of a fetch stopped before its handover.
    auto body_intent = controller->control_block().is_stopped()
        ? Engine::BodyIntent::DrainAndDiscard
        : controller->control_block().body_intent();

    // AD-HOC: A fetch whose body intent is SyncAccumulate is a sync XHR send()
    //         (https://xhr.spec.whatwg.org/#the-send()-method, step 12) — or a preload fetch that "consume a preloaded
    //         resource" re-targeted for one. While that send() is blocked, the HTML event loop is
    //         paused (https://html.spec.whatwg.org/multipage/#pause): It runs no tasks and performs no microtask
    //         checkpoints. But the identity-TransformStream pipe in step 7 and Body::fully_read() in step 8.4 progress
    //         only thru promise-reaction microtasks — so they'd never complete. Nor could they when send() was invoked
    //         from within a microtask: Performing a microtask checkpoint is non-reentrant. The spec runs all of this in
    //         parallel, off the event loop. So, for such a fetch, read the internal response's stream directly (chunk
    //         delivery and stream close fulfill pending read requests synchronously), and once the read completes, run
    //         processResponseEndOfBody — which the pipe's flush algorithm would otherwise have — and then processBody,
    //         in the order the parallel queue would have run them.
    bool read_body_in_parallel = body_intent == Engine::BodyIntent::SyncAccumulate;

    // AD-HOC: That direct read runs processResponseEndOfBody and processBody itself. processResponseEndOfBody's task
    //         (step 3 above) is queued either way — onto a parallel queue backed by the event loop's task queue
    //         (ParallelQueue::enqueue) — so it'd stay frozen til send() unpauses the loop, and run after the body it
    //         precedes was consumed. No caller sets it; assert it, so that adding one fails here instead of silently
    //         reordering the algorithms.
    if (read_body_in_parallel) {
        VERIFY(algorithms->process_response_consume_body());
        VERIFY(!algorithms->process_response_end_of_body());
    }

    // 7. If internalResponse’s body is null, then run processResponseEndOfBody.
    if (!internal_response->body().has_value()) {
        process_response_end_of_body->function()();
    }
    // 8. Otherwise:
    else {
        switch (body_intent) {
        case Engine::BodyIntent::DeliverStreamToConsumerAgent:
        case Engine::BodyIntent::ConsumeForCallback: {
            // 1. Let transformStream be a new TransformStream.
            // 2. Let identityTransformAlgorithm be an algorithm which, given chunk, enqueues chunk in transformStream.
            // 3. Set up transformStream with transformAlgorithm set to identityTransformAlgorithm and flushAlgorithm set
            //    to processResponseEndOfBody.
            // 4. Set internalResponse’s body’s stream to the result of internalResponse’s body’s stream piped through transformStream.
            // NB: The stream for the consumer is set up in Bindings/Rust/src/fetch/fetching.rs.
            body_view->set_stream(*static_cast<Streams::ReadableStream*>(web_fetch_response_body_stream_for_consumer(body_view->stream().ptr(), process_response_end_of_body.ptr())));
            break;
        }
        case Engine::BodyIntent::DrainAndDiscard: {
            // AD-HOC: No algorithm reads this body, so the pipe above would never flush, and a body larger than the
            //         transport's credit would stall its transfer. Read the body to its end and drop it, then run
            //         processResponseEndOfBody as the flush would have.
            VERIFY(!algorithms->process_response_consume_body());
            auto discard_chunk = GC::create_function(GC::Heap::the(), [](ByteBuffer) { });
            auto end_of_body = GC::create_function(GC::Heap::the(), GC::captures(process_response_end_of_body), [](auto& process_response_end_of_body) {
                process_response_end_of_body->function()();
            });
            auto discard_error = GC::create_function(GC::Heap::the(), [](Streams::StreamError) { });
            body_view->incrementally_read(settings_object, discard_chunk, end_of_body, discard_error, controller->task_destination());
            break;
        }
        case Engine::BodyIntent::SyncAccumulate:
            // AD-HOC: processResponseEndOfBody runs once the direct read of the stream below completes (see
            //         read_body_in_parallel above).
            break;
        }
    }

    // 9. If fetchParams’s process response consume body is non-null, then:
    if (algorithms->process_response_consume_body()) {
        // 1. Let processBody given nullOrBytes be this step: run fetchParams’s process response consume body given
        //    response and nullOrBytes.
        auto process_body = GC::create_function(GC::Heap::the(), GC::captures(algorithms, internal_response, response_view), [](auto& algorithms, auto& internal_response, auto& response_view, ByteBuffer bytes) {
            if (auto body = internal_response->body(); body.has_value()) {
                if (auto source = body->source(); source.has_value()) {
                    algorithms->process_response_consume_body()->function()(response_view, *source);
                    return;
                }
            }
            // A body the transport delivered as slices of one mapping keeps that mapping instead of the bytes read.
            if (auto const& network_transport = internal_response->network_transport(); network_transport.has_value()) {
                if (auto whole_body = network_transport->body_channel->whole_body(); whole_body.has_value()) {
                    algorithms->process_response_consume_body()->function()(response_view, whole_body.release_value());
                    return;
                }
            }
            algorithms->process_response_consume_body()->function()(response_view, Core::ImmutableBytes::adopt(move(bytes)));
        });

        // 2. Let processBodyError be this step: run fetchParams’s process response consume body given response and
        //    failure.
        auto process_body_error = GC::create_function(GC::Heap::the(), GC::captures(algorithms, response_view, controller, setup_report_timing_steps), [](auto& algorithms, auto& response_view, auto& controller, auto& setup_report_timing_steps, Streams::StreamError) {
            // AD-HOC: See comment on setup_report_timing_steps above.
            setup_report_timing_steps->function()(HighResolutionTime::unsafe_shared_current_time());
            // NB: A failed read does not always close or error the body's stream, which would otherwise end this.
            end_rendering_pending_operation(controller.ptr());
            algorithms->process_response_consume_body()->function()(response_view, Infrastructure::FetchAlgorithms::ConsumeBodyFailureTag {});
        });

        // 3. If internalResponse's body is null, then queue a fetch task to run processBody given null, with
        //    fetchParams’s task destination.
        if (!internal_response->body().has_value()) {
            // AD-HOC: For a sync XHR's body, run processBody directly (see read_body_in_parallel above;
            //         processResponseEndOfBody already ran, right after it).
            if (read_body_in_parallel) {
                algorithms->process_response_consume_body()->function()(response_view, Empty {});
            } else {
                controller->queue_fetch_task(GC::create_function(GC::Heap::the(), GC::captures(algorithms, response_view), [](auto& algorithms, auto& response_view) {
                    // NB: We have to provide fully_read a callback which accepts a ByteBuffer. Since that's not
                    //     nullable, we just invoke process_response_consume_body with a null value manually here.
                    algorithms->process_response_consume_body()->function()(response_view, Empty {});
                }));
            }
        }
        // 4. Otherwise, fully read internalResponse body given processBody, processBodyError, and fetchParams’s task
        //    destination.
        // AD-HOC: For a sync XHR's body, read the stream directly, without the event loop (see the comment at
        //         read_body_in_parallel above).
        else if (read_body_in_parallel) {
            HTML::TemporaryExecutionContext const execution_context { settings_object, HTML::TemporaryExecutionContext::CallbacksEnabled::Yes };

            auto success_steps = GC::create_function(GC::Heap::the(), GC::captures(process_body, process_response_end_of_body), [](auto& process_body, auto& process_response_end_of_body, ByteBuffer bytes) {
                // NB: processResponseEndOfBody runs first, as step 8's flush algorithm would have: It sets up the fetch
                //     controller's report timing steps, which the caller may invoke as soon as processBody has run.
                process_response_end_of_body->function()();
                process_body->function()(move(bytes));
            });

            // NB: A body that carries its full contents as an in-memory source (data: URLs, cached responses, and such)
            //     is read from that directly: Its stream may be populated thru the event loop (a Blob's get stream
            //     enqueues from a queued global task, e.g.) — which can't happen while the loop is paused.
            auto const& network_transport = internal_response->network_transport();
            auto has_whole_body = network_transport.has_value() && network_transport->body_channel->whole_body().has_value();
            if (internal_response->body()->source().has_value() || has_whole_body) {
                // NB: process_body() reads the body's source itself and ignores the bytes passed here.
                success_steps->function()({});
                if (network_transport.has_value())
                    network_transport->handle->post_stop();
            } else {
                // NB: Getting a reader throws only a TypeError.
                auto reader = body_view->stream()->get_a_reader();
                if (reader.is_exception()) {
                    WebIDL::discard_exception(reader.exception());
                    process_body_error->function()(Streams::StreamError::Other);
                } else {
                    reader.value()->read_all_bytes(success_steps, process_body_error);
                }
            }
        } else {
            body_view->fully_read(settings_object, process_body, process_body_error, controller->task_destination());
        }
    }
}

GC::Ptr<Infrastructure::Body> adopt_navigation_response_body(HTML::EnvironmentSettingsObject& settings_object, Infrastructure::Response& response, Optional<Utf16String> const& request_server_top_level_site, Requests::RequestTransferLeaseKey transfer_lease, RefPtr<Infrastructure::FetchTimingInfo> timing_info, GC::Ref<GC::Function<void(Optional<StringView> error)>> on_network_settled, GC::Ptr<GC::Function<void(Engine::Event::TransportActivity::Activity)>> report_network_activity)
{
    if (!ResourceLoader::is_initialized())
        return {};

    // The UI process moved the response to the RequestServer of the given top-level site.
    auto request_client = ResourceLoader::the().request_client_for_top_level_site(request_server_top_level_site);
    if (!request_client)
        return {};

    auto request = request_client->adopt_request(transfer_lease.source_client_id, transfer_lease.source_request_id, Requests::RequestClient::TransferLease::No);
    if (!request)
        return {};

    HTML::TemporaryExecutionContext execution_context { settings_object, HTML::TemporaryExecutionContext::CallbacksEnabled::Yes };

    // Every document reads the whole body of its navigation response, so holding that body back saves no memory. It
    // only makes the rest of the body wait until the document gets to read the start of it.
    static constexpr Engine::FetchByteChannel::Watermarks navigation_body_watermarks { .low = 4 * MiB, .high = 16 * MiB };

    // No bytes are delivered until the document is created.
    auto body_pump = NetworkBodyPump::create(nullptr, Engine::FetchBodyDeliveryGate::NavigationHold::Held, navigation_body_watermarks);
    body_pump->set_response(response);

    auto network_transport = Engine::NetworkTransportHandle::create(*request);
    body_pump->delivery_gate()->attach_transport(network_transport);
    auto& fetch_executor = *HTML::relevant_agent(settings_object).fetch_executor;
    network_transport->set_control_executor(fetch_executor);
    Engine::Command::NavigationBodyAdopted adopted { network_transport, body_pump->delivery_gate() };
    fetch_executor.post(move(adopted));

    // The observer hears the body's end at most once. A stop the agent requests is reported in the call, unless the
    // body ended first.
    auto network_settled = GC::make_root(on_network_settled);
    network_transport->set_on_stop_requested([network_settled] {
        network_settled->function()("Transferred navigation response was stopped"sv);
    });
    auto weak_network_transport = network_transport->make_weak_ptr<Engine::NetworkTransportHandle>();
    auto take_stopped_report = [weak_network_transport]() -> Function<void()> {
        auto handle = weak_network_transport.strong_ref();
        if (!handle)
            return {};
        return handle->take_on_stop_requested();
    };
    network_transport->set_on_teardown([body_pump, take_stopped_report](Requests::Request::TeardownReason reason) {
        body_pump->handle_network_teardown(reason);
        auto report_stopped = take_stopped_report();
        // A body that moves to another owner is reported there.
        if (reason == Requests::Request::TeardownReason::Stopped && report_stopped)
            report_stopped();
    });

    // Until a stop the agent requested reaches the request, the body takes none of its data, and ends as stopped if the
    // request finishes first.
    auto is_stop_requested = [weak_network_transport] {
        auto handle = weak_network_transport.strong_ref();
        return handle && handle->is_stop_requested();
    };

    auto cross_origin_isolated_capability = settings_object.cross_origin_isolated_capability();
    // NB: The Hub gives DevTools' id for the request only to a response whose request DevTools shows, which another
    //     process than this one can display.
    auto devtools_report = GC::make_root(report_network_activity);
    auto reports_to_devtools = [devtools_report] { return static_cast<bool>(devtools_report); };
    request->set_unbuffered_request_callbacks(
        [](NonnullRefPtr<HTTP::HeaderList>, Optional<u32>, Optional<String> const&, Requests::CacheState) { },
        [body_pump, is_stop_requested, devtools_report, reports_to_devtools](Requests::ResponseData data) {
            if (is_stop_requested())
                return;
            if (reports_to_devtools()) {
                auto const* file_backed_slice = data.file_backed_slice();
                auto bytes = file_backed_slice ? file_backed_slice->slice : MUST(Core::ImmutableBytes::copy(data.bytes()));
                devtools_report->function()(Engine::Event::TransportActivity::ResponseBodyBytes { move(bytes) });
            }
            body_pump->handle_network_data(move(data));
        },
        [body_pump](Core::ImmutableBytes data) {
            body_pump->set_cached_response_body(move(data));
        },
        [body_pump, timing_info, cross_origin_isolated_capability, network_settled, is_stop_requested, take_stopped_report, devtools_report, reports_to_devtools](u64 total_size, Requests::RequestTimingInfo const& request_timing_info, Optional<Requests::NetworkError> network_error) {
            // A stop requested after the body ended reports nothing.
            (void)take_stopped_report();
            if (is_stop_requested()) {
                body_pump->handle_network_teardown(Requests::Request::TeardownReason::Stopped);
                return;
            }
            if (reports_to_devtools()) {
                devtools_report->function()(Engine::Event::TransportActivity::RequestFinished {
                    .total_size = total_size,
                    .timing_info = request_timing_info,
                    .network_error = network_error,
                });
            }
            if (network_error.has_value()) {
                network_settled->function()("Transferred navigation response failed"sv);
                body_pump->handle_network_error("Transferred navigation response failed"sv);
            } else {
                // AD-HOC: Nothing reports timing for a navigation fetch, so record the network phases and end time
                //         here for the Document's navigation timing entry.
                if (timing_info) {
                    timing_info->update_final_timings(request_timing_info, cross_origin_isolated_capability);
                    timing_info->set_end_time(HighResolutionTime::unsafe_shared_current_time());
                }
                body_pump->handle_network_complete(request_timing_info.encoded_body_size);
                network_settled->function()({});
            }
        });

    response.set_body(Infrastructure::ResponseBody { body_pump->channel(), {} });
    response.set_network_transport({
        .handle = move(network_transport),
        .body_delivery_gate = body_pump->delivery_gate(),
        .body_channel = body_pump->channel(),
    });
    return create_body_view(settings_object, response);
}

// NB: Implemented in Libraries/LibWeb/Bindings/Rust/src/html/script_compilation.rs.
extern "C" void web_html_compiled_script_cache_clear();

void clear_http_memory_cache()
{
    clear_http_memory_cache_entries();
    web_html_compiled_script_cache_clear();
}

class ResourceLoaderKnownHSTSHostProvider final : public Engine::KnownHSTSHostProvider {
public:
    virtual Optional<bool> known_answer(String const& host) const override
    {
        if (ResourceLoader::is_preloaded_hsts_host(host))
            return true;
        if (!ResourceLoader::is_initialized())
            return false;
        return {};
    }

    virtual void look_up(Infrastructure::FetchParams const& fetch_params, String const& host, Function<void(bool is_known)> on_answer) override
    {
        auto network_isolation_key = Infrastructure::determine_the_network_partition_key(fetch_params.request());
        ResourceLoader::the().look_up_known_hsts_host(network_isolation_key, host, move(on_answer));
    }
};

class ResourceLoaderAuthenticationEntries final : public Engine::AuthenticationEntries {
public:
    virtual void look_up(Infrastructure::FetchParams const& fetch_params, URL::URL const& url, ByteString const& realm, Function<void(Optional<u64> entry_id)> on_answer) override
    {
        auto network_isolation_key = Infrastructure::determine_the_network_partition_key(fetch_params.request());
        ResourceLoader::the().look_up_authentication_entry(network_isolation_key, url, realm, move(on_answer));
    }

    virtual Function<void()> prompt(Infrastructure::FetchParams const& fetch_params, URL::URL const& url, ByteString const& realm, Function<void(Optional<u64> entry_id)> on_complete) override
    {
        auto page_id = fetch_params.originating_page_id();
        if (!page_id.has_value()) {
            on_complete({});
            return [] { };
        }
        auto network_isolation_key = Infrastructure::determine_the_network_partition_key(fetch_params.request());
        return ResourceLoader::the().prompt_for_credentials(network_isolation_key, url, realm, page_id->value(), move(on_complete));
    }

    virtual void store_url_credentials(Infrastructure::FetchParams const& fetch_params, URL::URL const& url, ByteString const& realm) override
    {
        auto network_isolation_key = Infrastructure::determine_the_network_partition_key(fetch_params.request());
        ResourceLoader::the().store_url_credentials(network_isolation_key, url, realm);
    }
};

NonnullRefPtr<Engine::FetchExecutor> create_inline_fetch_executor(NonnullRefPtr<Engine::NetworkActivityObservers const> network_activity_observers)
{
    static NeverDestroyed<NonnullRefPtr<Infrastructure::PreflightCache>> session_preflight_cache { make_ref_counted<Infrastructure::PreflightCache>() };
    Engine::FetchExecutorServices services {
        .event_loop = Core::EventLoop::current_weak(),
        .known_hsts_host_provider = make_ref_counted<ResourceLoaderKnownHSTSHostProvider>(),
        .authentication_entries = make_ref_counted<ResourceLoaderAuthenticationEntries>(),
        .preflight_cache = *session_preflight_cache,
    };
    return Engine::InlineFetchExecutor::create(move(services), make<FetchEngine>(move(network_activity_observers), make<Engine::FetchEngineRecords::Agent>()));
}

}
