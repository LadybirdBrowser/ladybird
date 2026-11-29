/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibFetch/Fetch/Engine/NetworkTransportHandle.h>
#include <LibFetch/Fetch/Infrastructure/FetchTimingInfo.h>
#include <LibGC/Heap.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/Fetch/Fetching/ClientContextSnapshots.h>
#include <LibWeb/Fetch/Fetching/Fetching.h>
#include <LibWeb/Fetch/Infrastructure/FetchController.h>
#include <LibWeb/Fetch/Infrastructure/HTTP/Bodies.h>
#include <LibWeb/Fetch/Infrastructure/HTTP/ResponseView.h>
#include <LibWeb/FileAPI/Blob.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/NavigationParamsDescriptor.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/WebDriver/BiDi/Network.h>
#include <LibWebCommon/HTML/PolicyContainers.h>

namespace Web::HTML {

static SerializedPolicyContainer serialize_request_policy_container(Fetch::Infrastructure::Request const& request)
{
    return request.policy_container().visit(
        [&request](Fetch::Infrastructure::Request::PolicyContainer) {
            auto client = Fetch::Fetching::resolve_fetch_client(request);
            VERIFY(client.has_value());
            return client->visit(
                [](GC::Ref<EnvironmentSettingsObject> const& settings_object) { return settings_object->policy_container()->serialize(); },
                [](NonnullRefPtr<RemoteEnvironmentSettings const> const& settings) { return settings->settings.policy_container; });
        },
        [](NonnullRefPtr<PolicyContainer const> const& policy_container) {
            return policy_container->serialize();
        });
}

static NavigationRequestDescriptor create_navigation_request_descriptor(Fetch::Infrastructure::Request const& request)
{
    return {
        .url_list = request.url_list(),
        .method = request.method(),
        .client_is_null = !request.client().has_value(),
        .referrer = request.referrer(),
        .referrer_policy = request.referrer_policy(),
        .policy_container = serialize_request_policy_container(request),
        .redirect_count = request.redirect_count(),
        .text_directive_user_activation = request.text_directive_user_activation(),
        .browsing_context_group_has_multiple_contexts = request.browsing_context_group_has_multiple_contexts(),
        .cache_mode = request.cache_mode(),
    };
}

static NavigationResponseDescriptor create_navigation_response_descriptor(Fetch::Infrastructure::ResponseView const& response, Fetch::Infrastructure::Request const* request, Fetch::Infrastructure::FetchTimingInfo const* timing_info)
{
    Vector<HTTP::Header> headers;
    headers.ensure_capacity(response.header_list()->headers().size());
    for (auto const& header : *response.header_list())
        headers.unchecked_append(header);

    NavigationResponseBody body;
    if (auto const& network_transport = response.network_transport(); network_transport.has_value()) {
        auto const& lease = network_transport->handle->transfer_lease();
        VERIFY(lease.has_value());
        body = NavigationResponseBodyHandle {
            .request_server_client_id = lease->source_client_id,
            .request_server_request_id = lease->source_request_id,
            .request_server_top_level_site = {},
            .devtools_request_id = {},
        };
    }

    if (body.has<Empty>()) {
        if (auto source = response.body_source(); source.has_value())
            body = MUST(source->copy_to_byte_buffer());
    }

    auto network_response = request && timing_info && response.network_transport().has_value() ? WebDriver::BiDi::network_response_for_navigation(*request, *timing_info, *response.record()) : Optional<JsonObject> {};
    return {
        .url_list = response.url_list(),
        .status = response.status(),
        .status_message = response.status_message(),
        .headers = move(headers),
        .network_error_message = response.network_error_message(),
        .timing_allow_passed = response.timing_allow_passed(),
        .cache_state = response.cache_state(),
        .navigation_timing_allow_values_list = response.navigation_timing_allow_values_list(),
        .redirect_taint = response.redirect_taint(),
        .body = move(body),
        .encoded_body_size = response.body_info().encoded_size,
        .decoded_body_size = response.body_info().decoded_size,
        .webdriver_bidi_network_response = network_response.has_value() ? JsonValue(network_response.release_value()) : JsonValue {},
    };
}

static NonnullRefPtr<Fetch::Infrastructure::FetchTimingInfo> create_navigation_fetch_timing_info_from_descriptor(NavigationFetchTimingInfoDescriptor const& descriptor)
{
    auto timing_info = Fetch::Infrastructure::FetchTimingInfo::create();
    timing_info->set_start_time(descriptor.start_time);
    timing_info->set_redirect_start_time(descriptor.redirect_start_time);
    timing_info->set_redirect_end_time(descriptor.redirect_end_time);
    timing_info->set_post_redirect_start_time(descriptor.post_redirect_start_time);
    timing_info->set_final_service_worker_start_time(descriptor.final_service_worker_start_time);
    timing_info->set_final_network_request_start_time(descriptor.final_network_request_start_time);
    timing_info->set_first_interim_network_response_start_time(descriptor.first_interim_network_response_start_time);
    timing_info->set_final_network_response_start_time(descriptor.final_network_response_start_time);
    timing_info->set_end_time(descriptor.end_time);
    if (descriptor.final_connection_timing_info.has_value())
        timing_info->set_final_connection_timing_info(*descriptor.final_connection_timing_info);
    timing_info->set_server_timing_headers(descriptor.server_timing_headers);
    timing_info->set_render_blocking(descriptor.render_blocking);
    return timing_info;
}

static NavigationParamsDescriptor create_navigation_params_descriptor(NavigationParams const& params)
{
    Optional<NavigationRequestDescriptor> request;
    if (params.request)
        request = create_navigation_request_descriptor(*params.request);

    Optional<NavigationFetchTimingInfoDescriptor> fetch_timing_info;
    if (params.fetch_controller && params.fetch_controller->full_timing_info())
        fetch_timing_info = create_navigation_fetch_timing_info_descriptor(*params.fetch_controller->full_timing_info());
    else if (params.fetch_timing_info)
        fetch_timing_info = create_navigation_fetch_timing_info_descriptor(*params.fetch_timing_info);

    Optional<NavigationEnvironmentDescriptor> reserved_environment;
    if (params.reserved_environment) {
        reserved_environment = NavigationEnvironmentDescriptor {
            .id = params.reserved_environment->id,
            .creation_url = params.reserved_environment->creation_url,
            .top_level_creation_url = params.reserved_environment->top_level_creation_url,
            .top_level_origin = params.reserved_environment->top_level_origin,
        };
    }

    VERIFY(params.navigable);
    VERIFY(params.response);
    VERIFY(params.policy_container);
    return {
        .id = params.id,
        .navigable_id = params.navigable->id(),
        .request = move(request),
        .response = create_navigation_response_descriptor(*params.response, params.request.ptr(), params.fetch_controller ? params.fetch_controller->full_timing_info().ptr() : params.fetch_timing_info.ptr()),
        .fetch_timing_info = move(fetch_timing_info),
        .coop_enforcement_result = params.coop_enforcement_result,
        .reserved_environment = move(reserved_environment),
        .origin = params.origin,
        .policy_container = params.policy_container->serialize(),
        .final_sandboxing_flag_set = params.final_sandboxing_flag_set,
        .iframe_element_referrer_policy = params.iframe_element_referrer_policy,
        .opener_policy = params.opener_policy,
        .navigation_timing_type = params.navigation_timing_type,
        .about_base_url = params.about_base_url,
        .user_involvement = params.user_involvement,
        .agent_cluster_id = params.agent_cluster_id,
        .agent_cluster_is_origin_keyed = params.agent_cluster_is_origin_keyed,
        .agent_cluster_cross_origin_isolation_mode = params.agent_cluster_cross_origin_isolation_mode,
        .new_browsing_context_group_id = params.new_browsing_context_group_id,
        .permissions_policy = params.permissions_policy,
    };
}

void create_navigation_params_descriptor(JS::Realm& realm, NavigationParamsVariant params, GC::Ref<NavigationParamsDescriptorCompletion> completion_steps)
{
    if (params.has<NavigationParamsNullOrError>()) {
        completion_steps->function()(params.get<NavigationParamsNullOrError>());
        return;
    }

    if (params.has<GC::Ref<NonFetchSchemeNavigationParams>>()) {
        auto const& non_fetch_params = params.get<GC::Ref<NonFetchSchemeNavigationParams>>();
        VERIFY(non_fetch_params->navigable);
        completion_steps->function()(NonFetchSchemeNavigationParamsDescriptor {
            .id = non_fetch_params->id,
            .navigable_id = non_fetch_params->navigable->id(),
            .url = non_fetch_params->url,
            .target_snapshot_sandboxing_flags = non_fetch_params->target_snapshot_sandboxing_flags,
            .source_snapshot_has_transient_activation = non_fetch_params->source_snapshot_has_transient_activation,
            .initiator_origin = non_fetch_params->initiator_origin,
            .navigation_timing_type = non_fetch_params->navigation_timing_type,
            .user_involvement = non_fetch_params->user_involvement,
        });
        return;
    }

    auto navigation_params = params.get<GC::Ref<NavigationParams>>();

    // A request that another client adopted has no lease to hand over.
    auto const& network_transport = navigation_params->response->network_transport();
    if (network_transport.has_value() && !network_transport->handle->transfer_lease().has_value()) {
        stop_body_delivery(navigation_params->body_delivery());
        completion_steps->function()(NavigationParamsNullOrError { "Unable to transfer response body"_utf16 });
        return;
    }

    auto descriptor = create_navigation_params_descriptor(navigation_params);
    auto body = navigation_params->response->body();
    if (!body || !descriptor.response.body.has<Empty>()) {
        completion_steps->function()(move(descriptor));
        return;
    }

    body->fully_read(
        realm,
        GC::create_function(realm.heap(), GC::captures(move(descriptor), completion_steps, navigation_params->response), [](auto& descriptor, auto& completion_steps, auto& response, ByteBuffer bytes) {
            descriptor.response.body = move(bytes);
            descriptor.response.encoded_body_size = response->body_info().encoded_size;
            descriptor.response.decoded_body_size = response->body_info().decoded_size;
            completion_steps->function()(move(descriptor));
        }),
        GC::create_function(realm.heap(), GC::captures(completion_steps), [](auto& completion_steps, JS::Value) {
            completion_steps->function()(NavigationParamsNullOrError { "Unable to transfer response body"_utf16 });
        }),
        GC::Ref { realm.global_object() });
}

static RefPtr<Fetch::Infrastructure::Request> create_navigation_request_from_descriptor(LocalNavigable& navigable, Optional<NavigationRequestDescriptor> const& descriptor)
{
    if (!descriptor.has_value())
        return nullptr;

    auto request = Fetch::Infrastructure::Request::create();
    request->set_url_list(descriptor->url_list);
    request->set_method(descriptor->method);
    if (!descriptor->client_is_null)
        request->set_client(navigable.active_document()->relevant_settings_object().address());
    request->set_referrer(descriptor->referrer);
    request->set_referrer_policy(descriptor->referrer_policy);
    request->set_policy_container(create_a_policy_container_from_serialized_policy_container(descriptor->policy_container));
    request->set_redirect_count(descriptor->redirect_count);
    request->set_text_directive_user_activation(descriptor->text_directive_user_activation);
    request->set_browsing_context_group_has_multiple_contexts(descriptor->browsing_context_group_has_multiple_contexts);
    request->set_cache_mode(descriptor->cache_mode);
    return request;
}

// Reports the WebDriver BiDi event that ends an adopted navigation response, unless a download has taken it over.
static GC::Ref<GC::Function<void(Optional<StringView>)>> network_navigation_response_observer(LocalNavigable& navigable, Fetch::Infrastructure::Response& response, RefPtr<Fetch::Infrastructure::FetchTimingInfo> timing_info, Optional<JsonObject> network_response, RefPtr<NavigationResponseNetworkEventState> network_response_state)
{
    auto observed_navigable = network_response.has_value() ? GC::Weak<LocalNavigable> { navigable } : GC::Weak<LocalNavigable> {};

    // NB: Observing its navigable must not keep the navigable alive.
    return GC::create_function(GC::Heap::the(), GC::captures(NonnullRefPtr { response }, move(observed_navigable), move(timing_info), move(network_response), move(network_response_state)), [](auto& response, auto& observed_navigable, auto& timing_info, auto& network_response, auto& network_response_state, Optional<StringView> error) {
        if (!network_response.has_value() || !observed_navigable || network_response_state->owner != NavigationResponseNetworkEventState::Owner::Renderer)
            return;
        network_response_state->owner = NavigationResponseNetworkEventState::Owner::Completed;
        WebDriver::BiDi::network_navigation_response_finished(*observed_navigable, *network_response, *response, timing_info, error);
    });
}

static GC::Ptr<GC::Function<void(Fetch::Engine::Event::TransportActivity::Activity)>> devtools_navigation_response_reporter(LocalNavigable& navigable, Optional<u64> devtools_request_id)
{
    if (!devtools_request_id.has_value())
        return {};

    // NB: The page reports the response's end even once its navigable is destroyed.
    return GC::create_function(GC::Heap::the(), GC::captures(GC::Weak<Page> { navigable.page() }, *devtools_request_id), [](auto& page, auto& devtools_request_id, Fetch::Engine::Event::TransportActivity::Activity activity) {
        if (!page)
            return;
        page->did_receive_network_activity({ .request_id = Fetch::Engine::RequestId { devtools_request_id }, .activity = move(activity) });
    });
}

static ErrorOr<GC::Ref<Fetch::Infrastructure::ResponseView>> create_navigation_response_from_descriptor(JS::Realm& realm, LocalNavigable& navigable, NavigationResponseDescriptor descriptor, RefPtr<Fetch::Infrastructure::FetchTimingInfo> timing_info, RefPtr<NavigationResponseNetworkEventState> network_response_state)
{
    auto response = descriptor.network_error_message.has_value()
        ? Fetch::Infrastructure::Response::network_error(move(*descriptor.network_error_message))
        : Fetch::Infrastructure::Response::create();
    response->set_url_list(move(descriptor.url_list));
    response->set_status(descriptor.status);
    response->set_status_message(move(descriptor.status_message));
    response->set_header_list(HTTP::HeaderList::create(move(descriptor.headers)));
    response->set_timing_allow_passed(descriptor.timing_allow_passed);
    response->set_cache_state(descriptor.cache_state);
    response->set_navigation_timing_allow_values_list(move(descriptor.navigation_timing_allow_values_list));
    response->set_redirect_taint(descriptor.redirect_taint);

    if (descriptor.body.has<NavigationResponseBodyHandle>()) {
        auto const& handle = descriptor.body.get<NavigationResponseBodyHandle>();
        Requests::RequestTransferLeaseKey transfer_lease { handle.request_server_client_id, handle.request_server_request_id };
        auto network_response = descriptor.webdriver_bidi_network_response.is_object() ? Optional<JsonObject>(descriptor.webdriver_bidi_network_response.as_object()) : Optional<JsonObject> {};
        auto on_network_settled = network_navigation_response_observer(navigable, response, timing_info, move(network_response), move(network_response_state));
        auto report_network_activity = devtools_navigation_response_reporter(navigable, handle.devtools_request_id);
        auto body_view = Fetch::Fetching::adopt_navigation_response_body(realm, response, handle.request_server_top_level_site, transfer_lease, timing_info, on_network_settled, report_network_activity);
        if (!body_view) {
            if (report_network_activity)
                report_network_activity->function()(Fetch::Engine::Event::TransportActivity::RequestFinished { .total_size = 0, .timing_info = {}, .network_error = Requests::NetworkError::Unknown });
            return Error::from_string_literal("Unable to adopt transferred navigation response body");
        }
        return Fetch::Infrastructure::ResponseView::create(response, body_view);
    }

    if (descriptor.body.has<ByteBuffer>()) {
        auto bytes = Core::ImmutableBytes::adopt(move(descriptor.body.get<ByteBuffer>()));
        response->set_body(Fetch::Infrastructure::ResponseBody::from_bytes(move(bytes)));
        response->set_body_sizes(descriptor.encoded_body_size, descriptor.decoded_body_size);
    }
    return Fetch::Infrastructure::ResponseView::create(realm, response);
}

ErrorOr<NavigationParamsVariant> create_navigation_params_from_descriptor(JS::Realm& realm, LocalNavigable& navigable, NavigationParamsVariantDescriptor descriptor)
{
    if (descriptor.has<NavigationParamsNullOrError>())
        return descriptor.get<NavigationParamsNullOrError>();

    if (descriptor.has<NonFetchSchemeNavigationParamsDescriptor>()) {
        auto params = descriptor.get<NonFetchSchemeNavigationParamsDescriptor>();
        VERIFY(params.navigable_id == navigable.id());
        return realm.heap().allocate<NonFetchSchemeNavigationParams>(
            move(params.id),
            &navigable,
            move(params.url),
            params.target_snapshot_sandboxing_flags,
            params.source_snapshot_has_transient_activation,
            move(params.initiator_origin),
            params.navigation_timing_type,
            params.user_involvement);
    }

    auto params = descriptor.get<NavigationParamsDescriptor>();
    VERIFY(params.navigable_id == navigable.id());
    auto request = create_navigation_request_from_descriptor(navigable, params.request);
    RefPtr<Fetch::Infrastructure::FetchTimingInfo> fetch_timing_info;
    if (params.fetch_timing_info.has_value())
        fetch_timing_info = create_navigation_fetch_timing_info_from_descriptor(*params.fetch_timing_info);
    auto network_response = params.response.webdriver_bidi_network_response;
    RefPtr<NavigationResponseNetworkEventState> network_response_state;
    if (network_response.is_object())
        network_response_state = adopt_ref(*new NavigationResponseNetworkEventState);
    auto response = TRY(create_navigation_response_from_descriptor(realm, navigable, move(params.response), fetch_timing_info, network_response_state));
    GC::Ptr<Environment> reserved_environment;
    if (params.reserved_environment.has_value()) {
        reserved_environment = Environment::create(
            move(params.reserved_environment->id),
            move(params.reserved_environment->creation_url),
            move(params.reserved_environment->top_level_creation_url),
            move(params.reserved_environment->top_level_origin),
            navigable.active_browsing_context());
    }

    auto navigation_params = realm.heap().allocate<NavigationParams>(
        move(params.id),
        &navigable,
        request,
        response,
        nullptr,
        nullptr,
        move(params.coop_enforcement_result),
        reserved_environment,
        move(params.origin),
        create_a_policy_container_from_serialized_policy_container(params.policy_container),
        params.final_sandboxing_flag_set,
        params.iframe_element_referrer_policy,
        move(params.opener_policy),
        params.navigation_timing_type,
        move(params.about_base_url),
        params.user_involvement);
    navigation_params->fetch_timing_info = fetch_timing_info;
    navigation_params->webdriver_bidi_network_response = move(network_response);
    navigation_params->webdriver_bidi_network_response_state = move(network_response_state);
    navigation_params->agent_cluster_id = params.agent_cluster_id;
    navigation_params->agent_cluster_is_origin_keyed = params.agent_cluster_is_origin_keyed;
    navigation_params->agent_cluster_cross_origin_isolation_mode = params.agent_cluster_cross_origin_isolation_mode;
    navigation_params->new_browsing_context_group_id = params.new_browsing_context_group_id;
    navigation_params->permissions_policy = move(params.permissions_policy);
    return navigation_params;
}

}
