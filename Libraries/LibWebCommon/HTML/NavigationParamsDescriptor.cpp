/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibIPC/Decoder.h>
#include <LibIPC/Encoder.h>
#include <LibWebCommon/HTML/NavigationParamsDescriptor.h>
#include <LibWebCommon/HTML/NavigationResponseCodecs.h>

namespace IPC {

template<>
ErrorOr<void> encode(Encoder& encoder, Web::HTML::OpenerPolicy const& policy)
{
    TRY(encoder.encode(policy.value));
    TRY(encoder.encode(policy.reporting_endpoint));
    TRY(encoder.encode(policy.report_only_value));
    TRY(encoder.encode(policy.report_only_reporting_endpoint));
    return {};
}

template<>
ErrorOr<Web::HTML::OpenerPolicy> decode(Decoder& decoder)
{
    return Web::HTML::OpenerPolicy {
        .value = TRY(decoder.decode<Web::HTML::OpenerPolicyValue>()),
        .reporting_endpoint = TRY(decoder.decode<Optional<Utf16String>>()),
        .report_only_value = TRY(decoder.decode<Web::HTML::OpenerPolicyValue>()),
        .report_only_reporting_endpoint = TRY(decoder.decode<Optional<Utf16String>>()),
    };
}

template<>
ErrorOr<void> encode(Encoder& encoder, Web::HTML::NavigationResponseBodyHandle const& handle)
{
    TRY(encoder.encode(handle.request_server_client_id));
    TRY(encoder.encode(handle.request_server_request_id));
    TRY(encoder.encode(handle.request_server_top_level_site));
    TRY(encoder.encode(handle.devtools_request_id));
    return {};
}

template<>
ErrorOr<Web::HTML::NavigationResponseBodyHandle> decode(Decoder& decoder)
{
    return Web::HTML::NavigationResponseBodyHandle {
        .request_server_client_id = TRY(decoder.decode<int>()),
        .request_server_request_id = TRY(decoder.decode<u64>()),
        .request_server_top_level_site = TRY(decoder.decode<Optional<Utf16String>>()),
        .devtools_request_id = TRY(decoder.decode<Optional<u64>>()),
    };
}

template<>
ErrorOr<void> encode(Encoder& encoder, Web::Fetch::Infrastructure::ConnectionTimingInfo const& timing_info)
{
    TRY(encoder.encode(timing_info.domain_lookup_start_time));
    TRY(encoder.encode(timing_info.domain_lookup_end_time));
    TRY(encoder.encode(timing_info.connection_start_time));
    TRY(encoder.encode(timing_info.connection_end_time));
    TRY(encoder.encode(timing_info.secure_connection_start_time));
    TRY(encoder.encode(timing_info.alpn_negotiated_protocol));
    return {};
}

template<>
ErrorOr<Web::Fetch::Infrastructure::ConnectionTimingInfo> decode(Decoder& decoder)
{
    return Web::Fetch::Infrastructure::ConnectionTimingInfo {
        .domain_lookup_start_time = TRY(decoder.decode<double>()),
        .domain_lookup_end_time = TRY(decoder.decode<double>()),
        .connection_start_time = TRY(decoder.decode<double>()),
        .connection_end_time = TRY(decoder.decode<double>()),
        .secure_connection_start_time = TRY(decoder.decode<double>()),
        .alpn_negotiated_protocol = TRY(decoder.decode<ByteString>()),
    };
}

template<>
ErrorOr<void> encode(Encoder& encoder, Web::HTML::NavigationFetchTimingInfoDescriptor const& timing_info)
{
    TRY(encoder.encode(timing_info.start_time));
    TRY(encoder.encode(timing_info.redirect_start_time));
    TRY(encoder.encode(timing_info.redirect_end_time));
    TRY(encoder.encode(timing_info.post_redirect_start_time));
    TRY(encoder.encode(timing_info.final_service_worker_start_time));
    TRY(encoder.encode(timing_info.final_network_request_start_time));
    TRY(encoder.encode(timing_info.first_interim_network_response_start_time));
    TRY(encoder.encode(timing_info.final_network_response_start_time));
    TRY(encoder.encode(timing_info.end_time));
    TRY(encoder.encode(timing_info.final_connection_timing_info));
    TRY(encoder.encode(timing_info.server_timing_headers));
    TRY(encoder.encode(timing_info.render_blocking));
    return {};
}

template<>
ErrorOr<Web::HTML::NavigationFetchTimingInfoDescriptor> decode(Decoder& decoder)
{
    return Web::HTML::NavigationFetchTimingInfoDescriptor {
        .start_time = TRY(decoder.decode<double>()),
        .redirect_start_time = TRY(decoder.decode<double>()),
        .redirect_end_time = TRY(decoder.decode<double>()),
        .post_redirect_start_time = TRY(decoder.decode<double>()),
        .final_service_worker_start_time = TRY(decoder.decode<double>()),
        .final_network_request_start_time = TRY(decoder.decode<double>()),
        .first_interim_network_response_start_time = TRY(decoder.decode<double>()),
        .final_network_response_start_time = TRY(decoder.decode<double>()),
        .end_time = TRY(decoder.decode<double>()),
        .final_connection_timing_info = TRY(decoder.decode<Optional<Web::Fetch::Infrastructure::ConnectionTimingInfo>>()),
        .server_timing_headers = TRY(decoder.decode<Vector<String>>()),
        .render_blocking = TRY(decoder.decode<bool>()),
    };
}

template<>
ErrorOr<void> encode(Encoder& encoder, Web::HTML::DocumentInitialization const& initialization)
{
    TRY(encoder.encode(initialization.document_id));
    TRY(encoder.encode(initialization.creation_url));
    TRY(encoder.encode(initialization.origin));
    TRY(encoder.encode(initialization.sandboxing_flags));
    TRY(encoder.encode(initialization.opener_policy));
    TRY(encoder.encode(initialization.permissions_policy));
    TRY(encoder.encode(initialization.reused_window_document_id));
    TRY(encoder.encode(initialization.environment_id));
    TRY(encoder.encode(initialization.has_reserved_environment));
    TRY(encoder.encode(initialization.top_level_creation_url));
    TRY(encoder.encode(initialization.top_level_origin));
    TRY(encoder.encode(initialization.agent_cluster_id));
    TRY(encoder.encode(initialization.agent_cluster_is_origin_keyed));
    TRY(encoder.encode(initialization.cross_origin_isolation_mode));
    TRY(encoder.encode(initialization.new_browsing_context_group_id));
    TRY(encoder.encode(initialization.referrer));
    TRY(encoder.encode(initialization.navigation_cache_mode));
    TRY(encoder.encode(initialization.text_directive_user_activation));
    TRY(encoder.encode(initialization.browsing_context_group_has_multiple_contexts));
    return encoder.encode(initialization.redirect_count);
}

template<>
ErrorOr<Web::HTML::DocumentInitialization> decode(Decoder& decoder)
{
    return Web::HTML::DocumentInitialization {
        .document_id = TRY(decoder.decode<Web::HTML::CrossProcessId>()),
        .creation_url = TRY(decoder.decode<URL::URL>()),
        .origin = TRY(decoder.decode<URL::Origin>()),
        .sandboxing_flags = TRY(decoder.decode<Web::HTML::SandboxingFlagSet>()),
        .opener_policy = TRY(decoder.decode<Web::HTML::OpenerPolicy>()),
        .permissions_policy = TRY(decoder.decode<Web::PermissionsPolicy::PermissionsPolicy>()),
        .reused_window_document_id = TRY(decoder.decode<Optional<Web::HTML::CrossProcessId>>()),
        .environment_id = TRY(decoder.decode<Web::HTML::EnvironmentId>()),
        .has_reserved_environment = TRY(decoder.decode<bool>()),
        .top_level_creation_url = TRY(decoder.decode<URL::URL>()),
        .top_level_origin = TRY(decoder.decode<URL::Origin>()),
        .agent_cluster_id = TRY(decoder.decode<Optional<u64>>()),
        .agent_cluster_is_origin_keyed = TRY(decoder.decode<bool>()),
        .cross_origin_isolation_mode = TRY(decoder.decode<Web::HTML::CrossOriginIsolationMode>()),
        .new_browsing_context_group_id = TRY(decoder.decode<Optional<u64>>()),
        .referrer = TRY(decoder.decode<Optional<URL::URL>>()),
        .navigation_cache_mode = TRY(decoder.decode<Optional<HTTP::CacheMode>>()),
        .text_directive_user_activation = TRY(decoder.decode<bool>()),
        .browsing_context_group_has_multiple_contexts = TRY(decoder.decode<bool>()),
        .redirect_count = TRY(decoder.decode<u16>()),
    };
}

}
