/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibFetch/Fetch/Fetching/RemoteClientContext.h>
#include <LibFetch/Fetch/Infrastructure/KeepaliveQuotaAccountant.h>

namespace Web::Fetch::Fetching {

// https://w3c.github.io/webappsec-referrer-policy/#determine-requests-referrer
// NB: The steps of the "client" case that read environment, for a client another process hosts.
static Optional<URL::URL> referrer_source_of_client(HTML::SerializedEnvironmentSettingsObject const& settings)
{
    // 2. If environment’s global object is a Window object, then
    if (auto const* window = settings.global.get_pointer<HTML::SerializedWindow>()) {
        // 1. Let document be the associated Document of environment’s global object.
        auto const& document = window->associated_document;

        // 2. If document’s origin is an opaque origin, return no referrer.
        // NB: document's origin is environment's origin.
        if (settings.origin.is_opaque())
            return {};

        // FIXME: 3. While document is an iframe srcdoc document, let document be document’s browsing context’s
        //           browsing context container’s node document.

        // 4. Let referrerSource be document’s URL.
        return document.url;
    }

    // 3. Otherwise, let referrerSource be environment’s creation URL.
    return settings.environment.creation_url;
}

NonnullRefPtr<Infrastructure::ClientContextSnapshot const> snapshot_client_context(HTML::RemoteEnvironmentSettings const& client)
{
    using Context = Infrastructure::ClientContext;

    auto const& settings = client.settings;
    auto const* window = settings.global.get_pointer<HTML::SerializedWindow>();
    auto relevant_settings_object_is_secure_context = window
        ? window->associated_document.relevant_settings_object_is_secure_context
        : settings.global.get<HTML::SerializedWorkerGlobalScope>().relevant_settings_object_is_secure_context;

    // NB: A client another process hosts is never treated as loading with the cache mode of its navigation.
    return make_ref_counted<Infrastructure::ClientContextSnapshot>(Context {
        .origin = settings.origin,
        .site_for_cookies = window ? window->associated_document.site_for_cookies : settings.global.get<HTML::SerializedWorkerGlobalScope>().site_for_cookies,
        .environment = settings.environment,
        .global_kind = window ? Context::GlobalKind::Window : Context::GlobalKind::Worker,
        .is_window_of_a_top_level_navigable = window && window->navigable_is_top_level ? Context::IsWindowOfATopLevelNavigable::Yes : Context::IsWindowOfATopLevelNavigable::No,
        // NB: Only its own process fetches for the document of a decoded SVG image.
        .is_window_of_a_decoded_svg_image = Context::IsWindowOfADecodedSVGImage::No,
        .is_part_of_the_browser = settings.is_part_of_the_browser ? Context::IsPartOfTheBrowser::Yes : Context::IsPartOfTheBrowser::No,
        // A service worker fetches in its own process.
        .is_service_worker = Context::IsServiceWorker::No,
        .has_cross_site_ancestor = settings.has_cross_site_ancestor ? Infrastructure::HasCrossSiteAncestor::Yes : Infrastructure::HasCrossSiteAncestor::No,
        .cross_origin_isolated_capability = settings.cross_origin_isolated_capability,
        .is_secure_context = relevant_settings_object_is_secure_context ? Context::IsSecureContext::Yes : Context::IsSecureContext::No,
        .prohibits_mixed_security_contexts = settings.prohibits_mixed_security_contexts,
        .time_origin = settings.time_origin,
        .navigable_id = {},
        .top_level_traversable_id = {},
        .document_id = {},
        .id = settings.id,
        // A client another process hosts makes no subresource requests here, which alone read this.
        .active_service_worker = {},
        .referrer_source = referrer_source_of_client(settings),
        .content_blocker_source_url = window ? window->associated_document.fallback_base_url : settings.api_base_url,
        .web_request_document_url = window ? window->associated_document.url : settings.api_base_url,
        .keepalive_quota_accountant = Infrastructure::KeepaliveQuotaAccountant::create(),
    });
}

}
