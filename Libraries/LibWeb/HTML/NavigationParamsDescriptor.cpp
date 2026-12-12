/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibFetch/Fetch/Infrastructure/FetchTimingInfo.h>
#include <LibFetch/ServiceWorker/ResponseBodyReader.h>
#include <LibGC/Heap.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/Fetch/Fetching/BodyStreamPullSource.h>
#include <LibWeb/Fetch/Fetching/Fetching.h>
#include <LibWeb/Fetch/Infrastructure/HTTP/Bodies.h>
#include <LibWeb/Fetch/Infrastructure/HTTP/ResponseView.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/NavigationParamsDescriptor.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/WebDriver/BiDi/Network.h>
#include <LibWebCommon/HTML/PolicyContainers.h>
#include <LibWebCommon/HighResolutionTime/Clocks.h>

namespace Web::HTML {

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

// Reports the WebDriver BiDi event that ends an adopted navigation response, once.
static GC::Ref<GC::Function<void(Optional<StringView>)>> network_navigation_response_observer(LocalNavigable& navigable, Fetch::Infrastructure::Response& response, RefPtr<Fetch::Infrastructure::FetchTimingInfo> timing_info, Optional<JsonObject> network_response)
{
    auto observed_navigable = network_response.has_value() ? GC::Weak<LocalNavigable> { navigable } : GC::Weak<LocalNavigable> {};

    // NB: Observing its navigable must not keep the navigable alive.
    return GC::create_function(GC::Heap::the(), GC::captures(NonnullRefPtr { response }, move(observed_navigable), move(timing_info), move(network_response)), [](auto& response, auto& observed_navigable, auto& timing_info, auto& network_response, Optional<StringView> error) {
        if (!network_response.has_value() || !observed_navigable)
            return;
        auto finished_network_response = network_response.release_value();
        WebDriver::BiDi::network_navigation_response_finished(*observed_navigable, finished_network_response, *response, timing_info, error);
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

static ErrorOr<GC::Ref<Fetch::Infrastructure::ResponseView>> create_navigation_response_from_descriptor(EnvironmentSettingsObject& settings_object, LocalNavigable& navigable, NavigationResponseDescriptor descriptor, RefPtr<Fetch::Infrastructure::FetchTimingInfo> timing_info)
{
    auto response = Fetch::Infrastructure::Response::create();
    response->set_url_list(move(descriptor.url_list));
    response->set_status(descriptor.status);
    response->set_status_message(move(descriptor.status_message));
    response->set_header_list(HTTP::HeaderList::create(move(descriptor.headers)));
    response->set_timing_allow_passed(descriptor.timing_allow_passed);
    response->set_cache_state(descriptor.cache_state);
    response->set_redirect_taint(descriptor.redirect_taint);

    if (descriptor.body.has<NavigationResponseBodyHandle>()) {
        auto const& handle = descriptor.body.get<NavigationResponseBodyHandle>();
        Requests::RequestTransferLeaseKey transfer_lease { handle.request_server_client_id, handle.request_server_request_id };
        auto network_response = descriptor.webdriver_bidi_network_response.is_object() ? Optional<JsonObject>(descriptor.webdriver_bidi_network_response.as_object()) : Optional<JsonObject> {};
        auto on_network_settled = network_navigation_response_observer(navigable, response, timing_info, move(network_response));
        auto report_network_activity = devtools_navigation_response_reporter(navigable, handle.devtools_request_id);
        auto body_view = Fetch::Fetching::adopt_navigation_response_body(settings_object, response, handle.request_server_top_level_site, transfer_lease, timing_info, on_network_settled, report_network_activity);
        if (!body_view) {
            on_network_settled->function()("Unable to adopt transferred navigation response body"sv);
            if (report_network_activity)
                report_network_activity->function()(Fetch::Engine::Event::TransportActivity::RequestFinished { .total_size = 0, .timing_info = {}, .network_error = Requests::NetworkError::Unknown });
            return Error::from_string_literal("Unable to adopt transferred navigation response body");
        }
        return Fetch::Infrastructure::ResponseView::create(response, body_view);
    }

    if (auto* stream = descriptor.body.get_pointer<NavigationResponseBodyStream>()) {
        auto network_response = descriptor.webdriver_bidi_network_response.is_object() ? Optional<JsonObject>(descriptor.webdriver_bidi_network_response.as_object()) : Optional<JsonObject> {};
        auto network_settled = GC::make_root(network_navigation_response_observer(navigable, response, timing_info, move(network_response)));
        auto reader_or_error = ServiceWorker::ResponseBodyReader::create(stream->channel, nullptr, move(stream->bytes_read), stream->allowed_byte_count);
        if (reader_or_error.is_error()) {
            network_settled->function()("Unable to read the service worker's response body"sv);
            return reader_or_error.release_error();
        }
        auto reader = reader_or_error.release_value();
        reader->set_response(response);
        response->set_body_delivery(Fetch::Infrastructure::Response::ServiceWorkerBodyReader { reader->make_weak_ptr<ServiceWorker::ResponseBodyReader>() });
        reader->set_on_end([network_settled, timing_info](Optional<StringView> error) {
            // AD-HOC: Nothing reports timing for a navigation fetch, so record the end time here for the Document's
            //         navigation timing entry.
            if (!error.has_value() && timing_info)
                timing_info->set_end_time(HighResolutionTime::unsafe_shared_current_time());
            network_settled->function()(error);
        });
        auto channel = reader->channel();
        response->set_body(Fetch::Infrastructure::ResponseBody { Fetch::Infrastructure::ResponseBody::ReadThroughStream {}, {} });
        return Fetch::Infrastructure::ResponseView::create(response, Fetch::Fetching::create_body_from_channel(Streams::ReadableStream::create(settings_object), nullptr, move(channel)));
    }

    if (descriptor.body.has<ByteBuffer>()) {
        auto bytes = Core::ImmutableBytes::adopt(move(descriptor.body.get<ByteBuffer>()));
        response->set_body(Fetch::Infrastructure::ResponseBody::from_bytes(move(bytes)));
        response->set_body_sizes(descriptor.encoded_body_size, descriptor.decoded_body_size);
    }
    return Fetch::Infrastructure::ResponseView::create(settings_object, response);
}

ErrorOr<GC::Ref<Fetch::Infrastructure::ResponseView>> create_pdf_navigation_response_from_descriptor(EnvironmentSettingsObject& settings_object, LocalNavigable& navigable, NavigationResponseDescriptor response, Optional<NavigationFetchTimingInfoDescriptor> fetch_timing)
{
    RefPtr<Fetch::Infrastructure::FetchTimingInfo> timing_info;
    if (fetch_timing.has_value())
        timing_info = create_navigation_fetch_timing_info_from_descriptor(*fetch_timing);
    return create_navigation_response_from_descriptor(settings_object, navigable, move(response), move(timing_info));
}

ErrorOr<GC::Ref<NavigationParams>> create_navigation_params_from_document(EnvironmentSettingsObject& settings_object, LocalNavigable& navigable, Bindings::NavigationTimingType navigation_timing_type, NavigationDocument& document)
{
    // NB: The caller checked that the document whose window the navigation reuses is still active.
    GC::Ptr<Window> window_to_reuse;
    if (document.initialization.window.has<ReusedWindow>())
        window_to_reuse = navigable.active_window();

    RefPtr<Fetch::Infrastructure::FetchTimingInfo> fetch_timing_info;
    if (document.fetch_timing_info.has_value())
        fetch_timing_info = create_navigation_fetch_timing_info_from_descriptor(*document.fetch_timing_info);
    auto response = TRY(create_navigation_response_from_descriptor(settings_object, navigable, move(document.response), fetch_timing_info));
    auto navigation_params = GC::Heap::the().allocate<NavigationParams>(
        move(document.navigation_id),
        &navigable,
        move(document.initialization),
        response,
        create_a_policy_container_from_serialized_policy_container(document.policy_container),
        document.iframe_element_referrer_policy,
        navigation_timing_type,
        move(document.about_base_url));
    navigation_params->window_to_reuse = window_to_reuse;
    if (auto const* new_window = navigation_params->initialization.window.get_pointer<NewWindow>(); new_window && new_window->has_reserved_environment)
        navigation_params->reserved_environment_target_browsing_context = navigable.active_browsing_context();
    navigation_params->fetch_timing_info = move(fetch_timing_info);
    return navigation_params;
}

}
