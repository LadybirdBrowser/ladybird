/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibFetch/Fetch/Infrastructure/HTTP.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Requests.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/Fetch/Fetching/ClientContextSnapshots.h>
#include <LibWeb/HTML/BrowsingContext.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Scripting/WorkerEnvironmentSettingsObject.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/HTML/WorkerGlobalScope.h>
#include <LibWeb/MixedContent/SettingsObject.h>

namespace Web::Fetch::Fetching {

GC::Ptr<HTML::EnvironmentSettingsObject> resolve_client(Infrastructure::Request const& request)
{
    auto const& client = request.client();
    if (!client.has_value())
        return nullptr;
    auto const* address = client->get_pointer<HTML::EnvironmentSettingsObjectAddress>();
    if (!address)
        return nullptr;
    auto settings_object = HTML::environment_settings_object_at(*address);
    VERIFY(settings_object);
    return settings_object;
}

RefPtr<HTML::RemoteEnvironmentSettings const> remote_client(Infrastructure::Request const& request)
{
    auto const& client = request.client();
    if (!client.has_value())
        return nullptr;
    if (auto const* settings = client->get_pointer<NonnullRefPtr<HTML::RemoteEnvironmentSettings const>>())
        return *settings;
    return nullptr;
}

Optional<HTML::FetchClient> resolve_fetch_client(Infrastructure::Request const& request)
{
    if (auto settings_object = resolve_client(request))
        return HTML::FetchClient { *settings_object };
    if (auto settings = remote_client(request))
        return HTML::FetchClient { settings.release_nonnull() };
    return {};
}

Infrastructure::Request::ClientType request_client(HTML::FetchClient const& fetch_client)
{
    return fetch_client.visit(
        [](GC::Ref<HTML::EnvironmentSettingsObject> const& settings_object) -> Infrastructure::Request::ClientType {
            return settings_object->address();
        },
        [](NonnullRefPtr<HTML::RemoteEnvironmentSettings const> const& settings) -> Infrastructure::Request::ClientType {
            return settings;
        });
}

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

// https://w3c.github.io/webappsec-referrer-policy/#determine-requests-referrer
// NB: The steps of the "client" case that read environment, which is non-null.
static Optional<URL::URL> referrer_source_of_client(HTML::EnvironmentSettingsObject& environment)
{
    // 2. If environment’s global object is a Window object, then
    if (auto const* window = Bindings::window_from_global_object(environment.global_object())) {
        // 1. Let document be the associated Document of environment’s global object.
        auto const& document = window->associated_document();

        // 2. If document’s origin is an opaque origin, return no referrer.
        if (document.origin().is_opaque())
            return {};

        // FIXME: 3. While document is an iframe srcdoc document, let document be document’s browsing context’s
        //           browsing context container’s node document.

        // 4. Let referrerSource be document’s URL.
        return document.url();
    }

    // 3. Otherwise, let referrerSource be environment’s creation URL.
    return environment.creation_url;
}

static bool is_one_of_the_pages_of_the_browser(DOM::Document const& document)
{
    return document.is_pdf_viewer() || HTML::is_url_of_an_about_page_of_the_browser(document.url());
}

bool is_part_of_the_browser(HTML::EnvironmentSettingsObject const& client)
{
    if (auto const* window = Bindings::window_from_global_object(client.global_object()))
        return is_one_of_the_pages_of_the_browser(window->associated_document());
    if (auto const* worker_settings = as_if<HTML::WorkerEnvironmentSettingsObject>(client))
        return worker_settings->outside_settings_is_part_of_the_browser();
    return false;
}

NonnullRefPtr<Infrastructure::ClientContextSnapshot const> snapshot_client_context(HTML::EnvironmentSettingsObject& client)
{
    using Context = Infrastructure::ClientContext;

    auto& global = client.global_object();
    auto const* window = Bindings::window_from_global_object(global);
    auto global_kind = Context::GlobalKind::Other;
    if (window)
        global_kind = Context::GlobalKind::Window;
    else if (Bindings::worker_global_scope_from_global_object(global))
        global_kind = Context::GlobalKind::Worker;
    auto navigable = window ? window->navigable() : nullptr;
    auto document = client.responsible_document();
    auto const* worker = Bindings::worker_global_scope_from_global_object(global);
    auto site_for_cookies = URL::Origin::create_opaque();
    if (document)
        site_for_cookies = document->site_for_cookies();
    else if (worker)
        site_for_cookies = worker->site_for_cookies();

    return make_ref_counted<Infrastructure::ClientContextSnapshot>(Context {
        .origin = client.origin(),
        .site_for_cookies = move(site_for_cookies),
        .environment = client.serialized_environment(),
        .global_kind = global_kind,
        .is_window_of_a_top_level_navigable = navigable && navigable->is_top_level_traversable() ? Context::IsWindowOfATopLevelNavigable::Yes : Context::IsWindowOfATopLevelNavigable::No,
        .is_window_of_a_decoded_svg_image = window && window->associated_document().is_decoded_svg() ? Context::IsWindowOfADecodedSVGImage::Yes : Context::IsWindowOfADecodedSVGImage::No,
        .is_part_of_the_browser = is_part_of_the_browser(client) ? Context::IsPartOfTheBrowser::Yes : Context::IsPartOfTheBrowser::No,
        .has_cross_site_ancestor = client.has_cross_site_ancestor() ? Infrastructure::HasCrossSiteAncestor::Yes : Infrastructure::HasCrossSiteAncestor::No,
        .cross_origin_isolated_capability = client.cross_origin_isolated_capability(),
        .is_secure_context = HTML::is_secure_context(client) ? Context::IsSecureContext::Yes : Context::IsSecureContext::No,
        .prohibits_mixed_security_contexts = MixedContent::does_settings_prohibit_mixed_security_contexts(client),
        .cache_mode_while_loading = window ? window->associated_document().cache_mode_while_loading() : HTTP::CacheMode::Default,
        .time_origin = client.time_origin(),
        .navigable_id = navigable ? navigable->id() : Optional<HTML::CrossProcessId> {},
        .top_level_traversable_id = navigable ? navigable->top_level_traversable()->id() : Optional<HTML::CrossProcessId> {},
        .referrer_source = referrer_source_of_client(client),
        .content_blocker_source_url = document ? document->fallback_base_url() : client.api_base_url(),
        .keepalive_quota_accountant = client.keepalive_quota_accountant(),
    });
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
        .has_cross_site_ancestor = settings.has_cross_site_ancestor ? Infrastructure::HasCrossSiteAncestor::Yes : Infrastructure::HasCrossSiteAncestor::No,
        .cross_origin_isolated_capability = settings.cross_origin_isolated_capability,
        .is_secure_context = relevant_settings_object_is_secure_context ? Context::IsSecureContext::Yes : Context::IsSecureContext::No,
        .prohibits_mixed_security_contexts = settings.prohibits_mixed_security_contexts,
        .time_origin = settings.time_origin,
        .navigable_id = {},
        .top_level_traversable_id = {},
        .referrer_source = referrer_source_of_client(settings),
        .content_blocker_source_url = window ? window->associated_document.url : settings.api_base_url,
        .keepalive_quota_accountant = Infrastructure::KeepaliveQuotaAccountant::create(),
    });
}

static Optional<Infrastructure::SettingsObjectContext> settings_object_context(HTML::Environment const& environment)
{
    auto const* settings_object = as_if<HTML::EnvironmentSettingsObject>(environment);
    if (!settings_object)
        return {};
    return Infrastructure::SettingsObjectContext {
        .origin = settings_object->origin(),
        .has_cross_site_ancestor = settings_object->has_cross_site_ancestor() ? Infrastructure::HasCrossSiteAncestor::Yes : Infrastructure::HasCrossSiteAncestor::No,
    };
}

static Variant<Infrastructure::ReservedClientContext::Environment, Infrastructure::SettingsObjectContext> reserved_client_kind(HTML::Environment const& reserved_client)
{
    using Context = Infrastructure::ReservedClientContext;

    if (auto context = settings_object_context(reserved_client); context.has_value())
        return context.release_value();

    Context::Environment environment;
    auto const& target_browsing_context = reserved_client.target_browsing_context;
    if (!target_browsing_context)
        return environment;
    environment.target_browsing_context = target_browsing_context->is_top_level() ? Context::TargetBrowsingContext::TopLevel : Context::TargetBrowsingContext::Nested;

    auto const* document = target_browsing_context->active_document();
    auto navigable = document ? document->navigable() : nullptr;
    if (auto parent = navigable ? navigable->parent() : nullptr) {
        environment.parent = Context::Parent {
            .active_document_origin = parent->active_document_origin(),
            .active_document_has_cross_site_ancestor = parent->active_document_has_cross_site_ancestor() ? Infrastructure::HasCrossSiteAncestor::Yes : Infrastructure::HasCrossSiteAncestor::No,
        };
    }
    return environment;
}

NonnullRefPtr<Infrastructure::ReservedClientContextSnapshot const> snapshot_reserved_client_context(HTML::Environment const& reserved_client)
{
    using Context = Infrastructure::ReservedClientContext;

    return make_ref_counted<Infrastructure::ReservedClientContextSnapshot>(Context {
        .environment = reserved_client.serialized_environment(),
        .is_secure_context = HTML::is_secure_context(reserved_client) ? Context::IsSecureContext::Yes : Context::IsSecureContext::No,
        .kind = reserved_client_kind(reserved_client),
    });
}

// https://fetch.spec.whatwg.org/#determine-the-network-partition-key
Optional<Infrastructure::NetworkPartitionKey> determine_the_network_partition_key(HTML::Environment const& environment)
{
    return Infrastructure::determine_the_network_partition_key(environment.serialized_environment(), settings_object_context(environment));
}

// https://fetch.spec.whatwg.org/#environment-default-user-agent-value
String environment_default_user_agent_value(LoaderConfig const& loader_config, HTML::EnvironmentSettingsObject const& environment)
{
    // FIXME: Honor WebDriver BiDi emulated User-Agent.
    return Infrastructure::default_user_agent_value(loader_config, environment.serialized_environment(), environment.origin());
}

}
