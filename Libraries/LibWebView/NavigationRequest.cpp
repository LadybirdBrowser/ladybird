/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibFetch/HTML/NavigationRequest.h>
#include <LibFetch/HTML/Scripting/RemoteEnvironmentSettings.h>
#include <LibWebCommon/HTML/POSTResource.h>
#include <LibWebCommon/HTML/PolicyContainers.h>
#include <LibWebCommon/SecureContexts/AbstractOperations.h>
#include <LibWebView/CanonicalDocument.h>
#include <LibWebView/CanonicalEnvironmentSettingsObject.h>
#include <LibWebView/CanonicalNavigable.h>
#include <LibWebView/CanonicalTraversable.h>
#include <LibWebView/CanonicalWindow.h>
#include <LibWebView/NavigationRequest.h>

namespace WebView {

static bool is_potentially_trustworthy(URL::Origin const& origin)
{
    return Web::SecureContexts::is_origin_potentially_trustworthy(origin) == Web::SecureContexts::Trustworthiness::PotentiallyTrustworthy;
}

// https://html.spec.whatwg.org/multipage/webappapis.html#secure-context
static Web::Fetch::Infrastructure::ClientContext::IsSecureContext is_secure_context(URL::URL const& top_level_creation_url)
{
    // 2. If environment's top-level creation URL's scheme is "data", then return false.
    if (top_level_creation_url.scheme() == "data"sv)
        return Web::Fetch::Infrastructure::ClientContext::IsSecureContext::No;

    // 3. If the result of Is url potentially trustworthy? given environment's top-level creation URL is "Potentially
    //    Trustworthy", then return true.
    if (Web::SecureContexts::is_url_potentially_trustworthy(top_level_creation_url) == Web::SecureContexts::Trustworthiness::PotentiallyTrustworthy)
        return Web::Fetch::Infrastructure::ClientContext::IsSecureContext::Yes;

    // 4. Return false.
    return Web::Fetch::Infrastructure::ClientContext::IsSecureContext::No;
}

// https://datatracker.ietf.org/doc/html/draft-ietf-httpbis-rfc6265bis-22#document-requests
static URL::Origin site_for_cookies(CanonicalNavigable const& navigable)
{
    auto origin_for_cookies = [](CanonicalNavigable const& navigable) {
        auto const& document = navigable.active_document();
        if (has_flag(document.active_sandboxing_flag_set(), Web::HTML::SandboxingFlagSet::SandboxedOrigin))
            return navigable.active_document_url().origin();
        return document.origin();
    };

    // 1. Let top-document be the active document in document's navigable's top-level traversable.
    // 2. Let top-origin be the origin of top-document's URI if top-document's sandboxed origin browsing context flag
    //    is set, and top-document's origin otherwise.
    auto top_origin = origin_for_cookies(navigable.top_level_traversable());

    // 3. Let documents be a list consisting of the active documents of document's inclusive ancestor navigables.
    // 4. For each item in documents:
    for (auto const* item = &navigable; item; item = item->parent()) {
        // 1. Let origin be the origin of item's URI if item's sandboxed origin browsing context flag is set, and
        //    item's origin otherwise.
        // 2. If origin is not same-site with top-origin, return an origin set to an opaque origin.
        if (!origin_for_cookies(*item).is_same_site(top_origin))
            return URL::Origin::create_opaque();
    }

    // 5. Return top-origin.
    return top_origin;
}

// https://w3c.github.io/webappsec-mixed-content/#categorize-settings-object
static Web::MixedContent::ProhibitsMixedSecurityContexts does_settings_prohibit_mixed_security_contexts(CanonicalNavigable const& navigable)
{
    // 1. If settings' origin is a potentially trustworthy origin, then return "Prohibits Mixed Security Contexts".
    if (is_potentially_trustworthy(navigable.active_document().origin()))
        return Web::MixedContent::ProhibitsMixedSecurityContexts::ProhibitsMixedSecurityContexts;

    // 2. If settings' global object is a window, then:
    //    1. Set document to settings' global object's associated Document.
    //    2. For each navigable navigable in document's ancestor navigables:
    for (auto const* ancestor = navigable.parent(); ancestor; ancestor = ancestor->parent()) {
        // 1. If navigable's active document's origin is a potentially trustworthy origin, then return "Prohibits Mixed
        //    Security Contexts".
        if (is_potentially_trustworthy(ancestor->active_document().origin()))
            return Web::MixedContent::ProhibitsMixedSecurityContexts::ProhibitsMixedSecurityContexts;
    }

    // 3. Return "Does Not Restrict Mixed Security Contexts".
    return Web::MixedContent::ProhibitsMixedSecurityContexts::DoesNotRestrictMixedSecurityContexts;
}

// The context of the environment of the source navigable's active document. Values the UI process does not record
// come from the source snapshot params.
static NonnullRefPtr<Web::Fetch::Infrastructure::ClientContextSnapshot const> client_context_of(CanonicalNavigable const& source_navigable, Web::HTML::SerializedEnvironmentSettingsObject const& fetch_client)
{
    auto const& document = source_navigable.active_document();
    auto const& settings_object = document.relevant_global_object().relevant_settings_object();
    auto top_level_creation_url = settings_object.top_level_creation_url();
    VERIFY(top_level_creation_url.has_value());

    // https://w3c.github.io/webappsec-referrer-policy/#determine-requests-referrer
    // 2.2. If document's origin is an opaque origin, return no referrer.
    // 2.4. Let referrerSource be document's URL.
    auto referrer_source = document.origin().is_opaque() ? Optional<URL::URL> {} : source_navigable.active_document_url();

    return make_ref_counted<Web::Fetch::Infrastructure::ClientContextSnapshot>(Web::Fetch::Infrastructure::ClientContext {
        .origin = document.origin(),
        .site_for_cookies = site_for_cookies(source_navigable),
        .environment = {
            .creation_url = document.creation_url(),
            .top_level_creation_url = top_level_creation_url,
            .top_level_origin = settings_object.top_level_origin(),
        },
        .global_kind = Web::Fetch::Infrastructure::ClientContext::GlobalKind::Window,
        .is_window_of_a_top_level_navigable = source_navigable.parent() ? Web::Fetch::Infrastructure::ClientContext::IsWindowOfATopLevelNavigable::No : Web::Fetch::Infrastructure::ClientContext::IsWindowOfATopLevelNavigable::Yes,
        .is_window_of_a_decoded_svg_image = Web::Fetch::Infrastructure::ClientContext::IsWindowOfADecodedSVGImage::No,
        .has_cross_site_ancestor = source_navigable.active_document_has_cross_site_ancestor() ? Web::Fetch::Infrastructure::HasCrossSiteAncestor::Yes : Web::Fetch::Infrastructure::HasCrossSiteAncestor::No,
        .cross_origin_isolated_capability = fetch_client.cross_origin_isolated_capability,
        .is_secure_context = is_secure_context(*top_level_creation_url),
        .prohibits_mixed_security_contexts = does_settings_prohibit_mixed_security_contexts(source_navigable),
        .cache_mode_while_loading = HTTP::CacheMode::Default,
        .time_origin = fetch_client.time_origin,
        .navigable_id = {},
        .top_level_traversable_id = {},
        .referrer_source = move(referrer_source),
        .content_blocker_source_url = source_navigable.active_document_url(),
        .keepalive_quota_accountant = Web::Fetch::Infrastructure::KeepaliveQuotaAccountant::create(),
    });
}

// What creating a navigation's request reads of the document state.
static Web::HTML::NavigationRequestDocumentState navigation_request_document_state(Web::HTML::SessionHistoryDocumentStateDescriptor const& document_state)
{
    Optional<Web::HTML::NavigationRequestPOSTResource> post_resource;
    if (auto const* resource = document_state.resource.get_pointer<Web::HTML::POSTResource>()) {
        post_resource = Web::HTML::NavigationRequestPOSTResource {
            .request_body = resource->request_body.value(),
            .request_content_type = Web::HTML::request_content_type_header_value(*resource),
        };
    }

    return {
        .request_referrer = document_state.request_referrer,
        .request_referrer_policy = document_state.request_referrer_policy,
        .initiator_origin = document_state.initiator_origin,
        .post_resource = move(post_resource),
        .reload_pending = document_state.reload_pending,
        .reload_bypasses_cache = document_state.reload_bypasses_cache,
        .navigation_same_site_status = document_state.navigation_same_site_status,
        .ever_populated = document_state.ever_populated,
        .user_agent_initiated = document_state.user_agent_initiated,
    };
}

ErrorOr<NonnullRefPtr<Web::Fetch::Infrastructure::Request>> create_a_navigation_request(CanonicalNavigable const& navigable, Web::HTML::NavigationPopulationRequest const& request, CanonicalNavigable const* source_navigable)
{
    auto const& source_snapshot_params = request.source_snapshot_params;
    auto const& fetch_client = source_snapshot_params.fetch_client;

    Optional<Web::Fetch::Infrastructure::Request::ClientType> client;
    RefPtr<Web::Fetch::Infrastructure::ClientContextSnapshot const> client_snapshot;
    if (fetch_client.has_value()) {
        if (!source_navigable || fetch_client->id != source_navigable->active_document().relevant_global_object().relevant_settings_object().id())
            return Error::from_string_literal("The fetch client is not the source document's environment");
        client = Web::HTML::RemoteEnvironmentSettings::create(*fetch_client);
        client_snapshot = client_context_of(*source_navigable, *fetch_client);
    }

    Optional<Web::HTML::NavigationRequestContainer> container;
    if (navigable.parent() && navigable.hosted_state().has_value()) {
        auto const& container_state = navigable.hosted_state()->container;
        if (container_state.local_name.has_value()) {
            auto const* container_document = navigable.container_document();
            container = Web::HTML::NavigationRequestContainer {
                .local_name = *container_state.local_name,
                .fetch_client_is_container_document = container_document && fetch_client.has_value() && fetch_client->id == container_document->relevant_global_object().relevant_settings_object().id(),
                .container_document_csp_list = Web::ContentSecurityPolicy::PolicyList { container_state.document_policy_container.csp_list },
            };
        }
    }

    Optional<HTTP::CacheMode> container_document_cache_mode_while_loading;
    if (navigable.parent() && navigable.hosted_state().has_value())
        container_document_cache_mode_while_loading = navigable.hosted_state()->container.document_cache_mode_while_loading;

    auto navigation_request = Web::HTML::create_a_navigation_request(
        request.history_entry.url,
        navigation_request_document_state(request.history_entry.document_state),
        Web::HTML::NavigationRequestSource {
            .fetch_client = move(client),
            .source_policy_container = Web::HTML::create_a_policy_container_from_serialized_policy_container(source_snapshot_params.source_policy_container),
            .has_transient_activation = source_snapshot_params.has_transient_activation,
            .text_directive_user_activation = source_snapshot_params.text_directive_user_activation,
            .browsing_context_group_has_multiple_contexts = source_snapshot_params.browsing_context_group_has_multiple_contexts,
        },
        Web::HTML::NavigationRequestNavigable {
            .id = navigable.id(),
            .top_level_traversable_id = navigable.top_level_traversable().id(),
            .is_top_level_traversable = navigable.is_top_level_traversable(),
            .active_document_settings_object_id = navigable.active_document().relevant_global_object().relevant_settings_object().id(),
            .container_document_cache_mode_while_loading = container_document_cache_mode_while_loading,
            .container = move(container),
        },
        request.navigation_id.is_empty() ? Optional<Utf16String> {} : Optional<Utf16String> { request.navigation_id },
        request.csp_navigation_type,
        request.user_involvement);
    navigation_request->set_client_snapshot(move(client_snapshot));
    return navigation_request;
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#create-navigation-params-by-fetching
NavigationReservedClient create_a_navigation_reserved_client(CanonicalNavigable const& navigable, URL::URL const& current_url)
{
    using Context = Web::Fetch::Infrastructure::ReservedClientContext;

    // 1. Let topLevelCreationURL be currentURL.
    Optional<URL::URL> top_level_creation_url = current_url;

    // 2. Let topLevelOrigin be null.
    Optional<URL::Origin> top_level_origin;

    // 3. If navigable is not a top-level traversable, then:
    auto const* parent = navigable.parent();
    if (parent) {
        // 1. Let parentEnvironment be navigable's parent's active document's relevant settings object.
        auto const& parent_environment = parent->active_document().relevant_global_object().relevant_settings_object();

        // 2. Set topLevelCreationURL to parentEnvironment's top-level creation URL.
        top_level_creation_url = parent_environment.top_level_creation_url();

        // 3. Set topLevelOrigin to parentEnvironment's top-level origin.
        top_level_origin = parent_environment.top_level_origin();
    }
    VERIFY(top_level_creation_url.has_value());

    // 4. Set request's reserved client to a new environment whose id is a unique opaque string, target browsing context
    //    is navigable's active browsing context, creation URL is currentURL, top-level creation URL is
    //    topLevelCreationURL, and top-level origin is topLevelOrigin.
    Context::Environment environment {
        .target_browsing_context = parent ? Context::TargetBrowsingContext::Nested : Context::TargetBrowsingContext::TopLevel,
        .parent = {},
    };
    if (parent) {
        environment.parent = Context::Parent {
            .active_document_origin = parent->active_document().origin(),
            .active_document_has_cross_site_ancestor = parent->active_document_has_cross_site_ancestor() ? Web::Fetch::Infrastructure::HasCrossSiteAncestor::Yes : Web::Fetch::Infrastructure::HasCrossSiteAncestor::No,
        };
    }
    auto is_secure = is_secure_context(*top_level_creation_url);
    return NavigationReservedClient {
        .id = Web::HTML::EnvironmentId::generate(),
        .context = make_ref_counted<Web::Fetch::Infrastructure::ReservedClientContextSnapshot>(Context {
            .environment = {
                .creation_url = current_url,
                .top_level_creation_url = move(top_level_creation_url),
                .top_level_origin = move(top_level_origin),
            },
            .is_secure_context = is_secure,
            .kind = move(environment),
        }),
    };
}

}
