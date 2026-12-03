/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibIPC/Decoder.h>
#include <LibIPC/Encoder.h>
#include <LibWebCommon/HTML/NavigationParamsDescriptor.h>
#include <LibWebCommon/HTML/ReplicatedNavigableState.h>

namespace IPC {

template<>
ErrorOr<void> encode(Encoder& encoder, Web::HTML::ReplicatedContainerState const& state)
{
    TRY(encoder.encode(state.is_in_document_tree));
    TRY(encoder.encode(state.suppresses_viewport_scrolling));
    TRY(encoder.encode(state.iframe_sandboxing_flag_set));
    TRY(encoder.encode(state.document_active_sandboxing_flag_set));
    TRY(encoder.encode(state.document_policy_container));
    TRY(encoder.encode(state.document_permissions_policy));
    TRY(encoder.encode(state.local_name));
    TRY(encoder.encode(state.name));
    TRY(encoder.encode(state.iframe_referrer_policy));
    TRY(Web::PermissionsPolicy::encode_policy_directive(encoder, state.container_policy));
    TRY(encoder.encode(to_underlying(state.used_color_scheme)));
    TRY(encoder.encode(to_underlying(state.document_cache_mode_while_loading)));
    return {};
}

// A container's used color scheme is light or dark, never auto.
static ErrorOr<Web::CSS::PreferredColorScheme> decode_used_color_scheme(Decoder& decoder)
{
    auto value = static_cast<Web::CSS::PreferredColorScheme>(TRY(decoder.decode<UnderlyingType<Web::CSS::PreferredColorScheme>>()));
    if (value != Web::CSS::PreferredColorScheme::Light && value != Web::CSS::PreferredColorScheme::Dark)
        return Error::from_string_literal("Invalid used color scheme");
    return value;
}

// A document loads with the default cache mode, or after a navigation that bypassed the HTTP cache or used it without
// revalidation.
static ErrorOr<HTTP::CacheMode> decode_document_cache_mode_while_loading(Decoder& decoder)
{
    auto value = static_cast<HTTP::CacheMode>(TRY(decoder.decode<UnderlyingType<HTTP::CacheMode>>()));
    if (value != HTTP::CacheMode::Default && value != HTTP::CacheMode::Reload && value != HTTP::CacheMode::ForceCache)
        return Error::from_string_literal("Invalid document cache mode");
    return value;
}

template<>
ErrorOr<Web::HTML::ReplicatedContainerState> decode(Decoder& decoder)
{
    return Web::HTML::ReplicatedContainerState {
        .is_in_document_tree = TRY(decoder.decode<bool>()),
        .suppresses_viewport_scrolling = TRY(decoder.decode<bool>()),
        .iframe_sandboxing_flag_set = TRY(decoder.decode<Web::HTML::SandboxingFlagSet>()),
        .document_active_sandboxing_flag_set = TRY(decoder.decode<Web::HTML::SandboxingFlagSet>()),
        .document_policy_container = TRY(decoder.decode<Web::HTML::SerializedPolicyContainer>()),
        .document_permissions_policy = TRY(decoder.decode<Web::PermissionsPolicy::PermissionsPolicy>()),
        .local_name = TRY(decoder.decode<Optional<Utf16FlyString>>()),
        .name = TRY(decoder.decode<Optional<Utf16FlyString>>()),
        .iframe_referrer_policy = TRY(decoder.decode<Web::ReferrerPolicy::ReferrerPolicy>()),
        .container_policy = TRY(Web::PermissionsPolicy::decode_policy_directive(decoder)),
        .used_color_scheme = TRY(decode_used_color_scheme(decoder)),
        .document_cache_mode_while_loading = TRY(decode_document_cache_mode_while_loading(decoder)),
    };
}

static ErrorOr<void> encode_natural_size(Encoder& encoder, Web::CSS::SizeWithAspectRatio const& size)
{
    auto raw_value = [](Optional<Web::CSSPixels> value) { return value.map([](auto pixels) { return pixels.raw_value(); }); };
    TRY(encoder.encode(raw_value(size.width)));
    TRY(encoder.encode(raw_value(size.height)));
    TRY(encoder.encode(raw_value(size.aspect_ratio.map([](auto ratio) { return ratio.numerator(); }))));
    TRY(encoder.encode(raw_value(size.aspect_ratio.map([](auto ratio) { return ratio.denominator(); }))));
    return {};
}

static ErrorOr<Web::CSS::SizeWithAspectRatio> decode_natural_size(Decoder& decoder)
{
    auto pixels = [](Optional<int> raw_value) { return raw_value.map([](int value) { return Web::CSSPixels::from_raw(value); }); };
    Web::CSS::SizeWithAspectRatio size;
    size.width = pixels(TRY(decoder.decode<Optional<int>>()));
    size.height = pixels(TRY(decoder.decode<Optional<int>>()));
    auto numerator = pixels(TRY(decoder.decode<Optional<int>>()));
    auto denominator = pixels(TRY(decoder.decode<Optional<int>>()));
    if (numerator.has_value() != denominator.has_value() || (denominator.has_value() && *denominator == 0))
        return Error::from_string_literal("Invalid natural aspect ratio");
    if (numerator.has_value())
        size.aspect_ratio = Web::CSSPixelFraction(*numerator, *denominator);
    return size;
}

template<>
ErrorOr<void> encode(Encoder& encoder, Web::HTML::HostedNavigableState const& state)
{
    TRY(encoder.encode(state.active_document_is_fully_active));
    TRY(encoder.encode(state.is_closing));
    TRY(encoder.encode(state.container));
    TRY(encoder.encode(state.delays_the_load_event_of_its_container));
    TRY(encoder.encode(state.compositor_context_id));
    TRY(encode_natural_size(encoder, state.natural_size_of_active_document));
    return {};
}

template<>
ErrorOr<Web::HTML::HostedNavigableState> decode(Decoder& decoder)
{
    return Web::HTML::HostedNavigableState {
        .active_document_is_fully_active = TRY(decoder.decode<bool>()),
        .is_closing = TRY(decoder.decode<bool>()),
        .container = TRY(decoder.decode<Web::HTML::ReplicatedContainerState>()),
        .delays_the_load_event_of_its_container = TRY(decoder.decode<bool>()),
        .compositor_context_id = TRY(decoder.decode<Optional<Web::CompositorContextId>>()),
        .natural_size_of_active_document = TRY(decode_natural_size(decoder)),
    };
}

template<>
ErrorOr<void> encode(Encoder& encoder, Web::HTML::ReplicatedNavigableState const& state)
{
    TRY(encoder.encode(state.target_name));
    TRY(encoder.encode(state.active_document_url));
    TRY(encoder.encode(state.active_document_origin));
    TRY(encoder.encode(state.active_document_sandboxing_flag_set));
    TRY(encoder.encode(state.active_document_iframe_referrer_policy));
    TRY(encoder.encode(state.active_document_is_fully_active));
    TRY(encoder.encode(state.active_window_has_sticky_activation));
    TRY(encoder.encode(state.top_level_creation_url));
    TRY(encoder.encode(state.top_level_origin));
    TRY(encoder.encode(state.top_level_is_created_by_web_content));
    TRY(encoder.encode(state.top_level_session_history_entry_count));
    TRY(encoder.encode(state.has_cross_site_ancestor));
    TRY(encoder.encode(state.browsing_context_group_id));
    TRY(encoder.encode(state.opener_policy));
    TRY(encoder.encode(state.active_browsing_context_is_auxiliary));
    TRY(encoder.encode(state.opener_navigable_id));
    TRY(encoder.encode(state.one_permitted_sandboxed_navigator_navigable_id));
    TRY(encoder.encode(state.active_document_is_completely_loaded));
    TRY(encoder.encode(state.is_closing));
    TRY(encoder.encode(state.container));
    TRY(encoder.encode(state.delays_the_load_event_of_its_container));
    TRY(encoder.encode(state.has_session_history_entry_and_ready_for_navigation));
    TRY(encoder.encode(state.compositor_context_id));
    TRY(encode_natural_size(encoder, state.natural_size_of_active_document));
    return {};
}

template<>
ErrorOr<Web::HTML::ReplicatedNavigableState> decode(Decoder& decoder)
{
    return Web::HTML::ReplicatedNavigableState {
        .target_name = TRY(decoder.decode<Utf16String>()),
        .active_document_url = TRY(decoder.decode<URL::URL>()),
        .active_document_origin = TRY(decoder.decode<URL::Origin>()),
        .active_document_sandboxing_flag_set = TRY(decoder.decode<Web::HTML::SandboxingFlagSet>()),
        .active_document_iframe_referrer_policy = TRY(decoder.decode<Web::ReferrerPolicy::ReferrerPolicy>()),
        .active_document_is_fully_active = TRY(decoder.decode<bool>()),
        .active_window_has_sticky_activation = TRY(decoder.decode<bool>()),
        .top_level_creation_url = TRY(decoder.decode<URL::URL>()),
        .top_level_origin = TRY(decoder.decode<URL::Origin>()),
        .top_level_is_created_by_web_content = TRY(decoder.decode<bool>()),
        .top_level_session_history_entry_count = TRY(decoder.decode<u64>()),
        .has_cross_site_ancestor = TRY(decoder.decode<bool>()),
        .browsing_context_group_id = TRY(decoder.decode<Optional<u64>>()),
        .opener_policy = TRY(decoder.decode<Web::HTML::OpenerPolicy>()),
        .active_browsing_context_is_auxiliary = TRY(decoder.decode<bool>()),
        .opener_navigable_id = TRY(decoder.decode<Optional<Web::HTML::CrossProcessId>>()),
        .one_permitted_sandboxed_navigator_navigable_id = TRY(decoder.decode<Optional<Web::HTML::CrossProcessId>>()),
        .active_document_is_completely_loaded = TRY(decoder.decode<bool>()),
        .is_closing = TRY(decoder.decode<bool>()),
        .container = TRY(decoder.decode<Web::HTML::ReplicatedContainerState>()),
        .delays_the_load_event_of_its_container = TRY(decoder.decode<bool>()),
        .has_session_history_entry_and_ready_for_navigation = TRY(decoder.decode<bool>()),
        .compositor_context_id = TRY(decoder.decode<Optional<Web::CompositorContextId>>()),
        .natural_size_of_active_document = TRY(decode_natural_size(decoder)),
    };
}

template<>
ErrorOr<void> encode(Encoder& encoder, Web::HTML::RemoteNavigableDescriptor const& descriptor)
{
    TRY(encoder.encode(descriptor.id));
    TRY(encoder.encode(descriptor.parent_id));
    TRY(encoder.encode(descriptor.replicated_state));
    return {};
}

template<>
ErrorOr<Web::HTML::RemoteNavigableDescriptor> decode(Decoder& decoder)
{
    return Web::HTML::RemoteNavigableDescriptor {
        .id = TRY(decoder.decode<Web::HTML::CrossProcessId>()),
        .parent_id = TRY(decoder.decode<Optional<Web::HTML::CrossProcessId>>()),
        .replicated_state = TRY(decoder.decode<Web::HTML::ReplicatedNavigableState>()),
    };
}

}
