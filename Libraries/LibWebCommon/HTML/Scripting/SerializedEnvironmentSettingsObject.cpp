/*
 * Copyright (c) 2024, Andrew Kaster <akaster@serenityos.org>
 * Copyright (c) 2026, Shannon Booth <shannon@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibIPC/Decoder.h>
#include <LibIPC/Encoder.h>
#include <LibWebCommon/HTML/Scripting/SerializedEnvironmentSettingsObject.h>

namespace IPC {

template<>
ErrorOr<void> encode(Encoder& encoder, Web::HTML::SerializedWindow const& window)
{
    TRY(encoder.encode(window.associated_document.url));
    TRY(encoder.encode(window.associated_document.fallback_base_url));
    TRY(encoder.encode(window.associated_document.site_for_cookies));
    TRY(encoder.encode(window.associated_document.relevant_settings_object_is_secure_context));
    TRY(encoder.encode(window.associated_document.relevant_settings_object_policy_container));
    TRY(encoder.encode(window.navigable_is_top_level));

    return {};
}

template<>
ErrorOr<Web::HTML::SerializedWindow> decode(Decoder& decoder)
{
    return Web::HTML::SerializedWindow {
        .associated_document {
            .url = TRY(decoder.decode<URL::URL>()),
            .fallback_base_url = TRY(decoder.decode<URL::URL>()),
            .site_for_cookies = TRY(decoder.decode<URL::Origin>()),
            .relevant_settings_object_is_secure_context = TRY(decoder.decode<bool>()),
            .relevant_settings_object_policy_container = TRY(decoder.decode<Web::HTML::SerializedPolicyContainer>()),
        },
        .navigable_is_top_level = TRY(decoder.decode<bool>()),
    };
}

template<>
ErrorOr<void> encode(Encoder& encoder, Web::HTML::SerializedWorkerGlobalScope const& worker_global_scope)
{
    TRY(encoder.encode(worker_global_scope.site_for_cookies));
    TRY(encoder.encode(worker_global_scope.relevant_settings_object_is_secure_context));
    TRY(encoder.encode(worker_global_scope.relevant_settings_object_policy_container));
    TRY(encoder.encode(worker_global_scope.is_supported_animation_frame_provider));
    return {};
}

template<>
ErrorOr<Web::HTML::SerializedWorkerGlobalScope> decode(Decoder& decoder)
{
    return Web::HTML::SerializedWorkerGlobalScope {
        .site_for_cookies = TRY(decoder.decode<URL::Origin>()),
        .relevant_settings_object_is_secure_context = TRY(decoder.decode<bool>()),
        .relevant_settings_object_policy_container = TRY(decoder.decode<Web::HTML::SerializedPolicyContainer>()),
        .is_supported_animation_frame_provider = TRY(decoder.decode<bool>()),
    };
}

template<>
ErrorOr<void> encode(Encoder& encoder, Web::HTML::SerializedEnvironmentSettingsObject const& object)
{
    TRY(encoder.encode(object.id));
    TRY(encoder.encode(object.environment.creation_url));
    TRY(encoder.encode(object.environment.top_level_creation_url));
    TRY(encoder.encode(object.environment.top_level_origin));
    TRY(encoder.encode(object.api_base_url));
    TRY(encoder.encode(object.origin));
    TRY(encoder.encode(object.has_cross_site_ancestor));
    TRY(encoder.encode(object.is_part_of_the_browser));
    TRY(encoder.encode(object.policy_container));
    TRY(encoder.encode(object.cross_origin_isolated_capability));
    TRY(encoder.encode(object.prohibits_mixed_security_contexts));
    TRY(encoder.encode(object.agent_cluster_id));
    TRY(encoder.encode(object.agent_cluster_cross_origin_isolation_mode));
    TRY(encoder.encode(object.time_origin));
    TRY(encoder.encode(object.global));

    return {};
}

template<>
ErrorOr<Web::HTML::SerializedEnvironmentSettingsObject> decode(Decoder& decoder)
{
    return Web::HTML::SerializedEnvironmentSettingsObject {
        .id = TRY(decoder.decode<Web::HTML::EnvironmentId>()),
        .environment = {
            .creation_url = TRY(decoder.decode<URL::URL>()),
            .top_level_creation_url = TRY(decoder.decode<Optional<URL::URL>>()),
            .top_level_origin = TRY(decoder.decode<Optional<URL::Origin>>()),
        },
        .api_base_url = TRY(decoder.decode<URL::URL>()),
        .origin = TRY(decoder.decode<URL::Origin>()),
        .has_cross_site_ancestor = TRY(decoder.decode<bool>()),
        .is_part_of_the_browser = TRY(decoder.decode<bool>()),
        .policy_container = TRY(decoder.decode<Web::HTML::SerializedPolicyContainer>()),
        .cross_origin_isolated_capability = TRY(decoder.decode<Web::HTML::CanUseCrossOriginIsolatedAPIs>()),
        .prohibits_mixed_security_contexts = TRY(decoder.decode<Web::MixedContent::ProhibitsMixedSecurityContexts>()),
        .agent_cluster_id = TRY(decoder.decode<Optional<u64>>()),
        .agent_cluster_cross_origin_isolation_mode = TRY(decoder.decode<Web::HTML::CrossOriginIsolationMode>()),
        .time_origin = TRY(decoder.decode<double>()),
        .global = TRY(decoder.decode<Web::HTML::SerializedGlobal>()),
    };
}

template<>
ErrorOr<void> encode(Encoder& encoder, Web::HTML::HostedEnvironmentSettings::Window const& window)
{
    TRY(encoder.encode(window.document_url));
    return {};
}

template<>
ErrorOr<Web::HTML::HostedEnvironmentSettings::Window> decode(Decoder& decoder)
{
    return Web::HTML::HostedEnvironmentSettings::Window {
        .document_url = TRY(decoder.decode<URL::URL>()),
    };
}

template<>
ErrorOr<void> encode(Encoder& encoder, Web::HTML::HostedEnvironmentSettings::Worker const& worker)
{
    TRY(encoder.encode(worker.agent_cluster_cross_origin_isolation_mode));
    TRY(encoder.encode(worker.is_supported_animation_frame_provider));
    return {};
}

template<>
ErrorOr<Web::HTML::HostedEnvironmentSettings::Worker> decode(Decoder& decoder)
{
    return Web::HTML::HostedEnvironmentSettings::Worker {
        .agent_cluster_cross_origin_isolation_mode = TRY(decoder.decode<Web::HTML::CrossOriginIsolationMode>()),
        .is_supported_animation_frame_provider = TRY(decoder.decode<bool>()),
    };
}

template<>
ErrorOr<void> encode(Encoder& encoder, Web::HTML::HostedEnvironmentSettings const& settings)
{
    TRY(encoder.encode(settings.id));
    TRY(encoder.encode(settings.api_base_url));
    TRY(encoder.encode(settings.policy_container));
    TRY(encoder.encode(settings.cross_origin_isolated_capability));
    TRY(encoder.encode(settings.agent_cluster_id));
    TRY(encoder.encode(settings.time_origin));
    TRY(encoder.encode(settings.global));
    return {};
}

template<>
ErrorOr<Web::HTML::HostedEnvironmentSettings> decode(Decoder& decoder)
{
    return Web::HTML::HostedEnvironmentSettings {
        .id = TRY(decoder.decode<Web::HTML::EnvironmentId>()),
        .api_base_url = TRY(decoder.decode<URL::URL>()),
        .policy_container = TRY(decoder.decode<Web::HTML::SerializedPolicyContainer>()),
        .cross_origin_isolated_capability = TRY(decoder.decode<Web::HTML::CanUseCrossOriginIsolatedAPIs>()),
        .agent_cluster_id = TRY(decoder.decode<Optional<u64>>()),
        .time_origin = TRY(decoder.decode<double>()),
        .global = TRY(decoder.decode<Variant<Web::HTML::HostedEnvironmentSettings::Window, Web::HTML::HostedEnvironmentSettings::Worker>>()),
    };
}

}
