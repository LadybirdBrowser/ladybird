/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/NeverDestroyed.h>
#include <LibFetch/HTML/Scripting/RemoteEnvironmentSettings.h>
#include <LibHTTP/Header.h>
#include <LibWebCommon/ContentSecurityPolicy/PolicyList.h>
#include <LibWebCommon/HTML/BrowsingContext.h>
#include <LibWebCommon/HTML/POSTResource.h>
#include <LibWebCommon/HTML/PolicyContainers.h>
#include <LibWebCommon/SecureContexts/AbstractOperations.h>
#include <LibWebView/CanonicalDocument.h>
#include <LibWebView/CanonicalEnvironmentSettingsObject.h>
#include <LibWebView/CanonicalNavigable.h>
#include <LibWebView/CanonicalTraversable.h>
#include <LibWebView/CanonicalWindow.h>
#include <LibWebView/NavigationRequest.h>
#include <LibWebView/ServiceWorkerRegistry.h>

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

// NB: Values the UI process does not record come from the fetch client's description.
NonnullRefPtr<Web::Fetch::Infrastructure::ClientContextSnapshot const> navigation_source_client_context(CanonicalNavigable const& source_navigable, Web::HTML::SerializedEnvironmentSettingsObject const& fetch_client)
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
        .is_part_of_the_browser = Web::HTML::is_url_of_an_about_page_of_the_browser(document.creation_url()) ? Web::Fetch::Infrastructure::ClientContext::IsPartOfTheBrowser::Yes : Web::Fetch::Infrastructure::ClientContext::IsPartOfTheBrowser::No,
        .is_service_worker = Web::Fetch::Infrastructure::ClientContext::IsServiceWorker::No,
        .has_cross_site_ancestor = source_navigable.active_document_has_cross_site_ancestor() ? Web::Fetch::Infrastructure::HasCrossSiteAncestor::Yes : Web::Fetch::Infrastructure::HasCrossSiteAncestor::No,
        .cross_origin_isolated_capability = fetch_client.cross_origin_isolated_capability,
        .is_secure_context = is_secure_context(*top_level_creation_url),
        .prohibits_mixed_security_contexts = does_settings_prohibit_mixed_security_contexts(source_navigable),
        .cache_mode_while_loading = HTTP::CacheMode::Default,
        .time_origin = fetch_client.time_origin,
        .navigable_id = source_navigable.id(),
        .top_level_traversable_id = source_navigable.top_level_traversable().id(),
        .document_id = document.id(),
        .id = settings_object.id(),
        // Only a subresource request that service workers may handle reads this, which neither a navigation request
        // nor a service worker job's script request is.
        .active_service_worker = {},
        .referrer_source = move(referrer_source),
        .content_blocker_source_url = source_navigable.active_document_url(),
        .keepalive_quota_accountant = Web::Fetch::Infrastructure::KeepaliveQuotaAccountant::create(),
    });
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#create-navigation-params-by-fetching
ErrorOr<NonnullRefPtr<Web::Fetch::Infrastructure::Request>> create_a_navigation_request(CanonicalNavigable const& navigable, Web::HTML::NavigationPopulationRequest const& population_request, RefPtr<Web::Fetch::Infrastructure::ClientContextSnapshot const> source_client_context)
{
    auto const& entry = population_request.history_entry;
    auto const& document_state = entry.document_state;
    auto const& source_snapshot_params = population_request.source_snapshot_params;
    auto const& fetch_client = source_snapshot_params.fetch_client;
    auto const& hosted_state = navigable.hosted_state();
    auto const& navigation_id = population_request.navigation_id;
    if (fetch_client.has_value() && !source_client_context)
        return Error::from_string_literal("The UI process has no record of the fetch client");

    // 3. Let request be a new request, with
    //    URL: entry's URL
    //    client: sourceSnapshotParams's fetch client
    //    destination: "document"
    //    credentials mode: "include"
    //    use-URL-credentials flag: set
    //    redirect mode: "manual"
    //    replaces client id: navigable's active document's relevant settings object's id
    //    mode: "navigate"
    //    referrer: entry's document state's request referrer
    //    referrer policy: entry's document state's request referrer policy
    //    policy container: sourceSnapshotParams's source policy container
    //    traversable for user prompts: navigable's top-level traversable
    auto request = Web::Fetch::Infrastructure::Request::create();
    request->set_url(entry.url);
    if (fetch_client.has_value())
        request->set_client(Web::HTML::RemoteEnvironmentSettings::create(*fetch_client));
    request->set_destination(Web::Fetch::Infrastructure::Request::Destination::Document);
    request->set_credentials_mode(Web::Fetch::Infrastructure::Request::CredentialsMode::Include);
    request->set_use_url_credentials(true);
    request->set_redirect_mode(Web::Fetch::Infrastructure::Request::RedirectMode::Manual);
    request->set_replaces_client_id(navigable.active_document().relevant_global_object().relevant_settings_object().id());
    request->set_mode(Web::Fetch::Infrastructure::Request::Mode::Navigate);
    request->set_observed_navigation(Web::Fetch::Infrastructure::Request::ObservedNavigation {
        .navigable_id = navigable.id(),
        .navigation_id = navigation_id.map([](auto const& id) { return id.to_utf8(); }),
    });
    request->set_referrer(document_state.request_referrer);
    request->set_referrer_policy(document_state.request_referrer_policy);
    request->set_policy_container(Web::HTML::create_a_policy_container_from_serialized_policy_container(source_snapshot_params.source_policy_container));
    request->set_traversable_for_user_prompts(navigable.top_level_traversable().id());
    request->set_browsing_context_group_has_multiple_contexts(source_snapshot_params.browsing_context_group_has_multiple_contexts);

    // 4. If navigable is a top-level traversable, then set request's top-level navigation initiator origin to entry's
    //    document state's initiator origin.
    if (navigable.is_top_level_traversable())
        request->set_top_level_navigation_initiator_origin(document_state.initiator_origin);

    // 5. If request's client is null:
    if (!request->client().has_value()) {
        // Note: This only occurs in the case of a browser UI-initiated navigation.

        // 1. Set request's origin to a new opaque origin.
        request->set_origin(URL::Origin::create_opaque());

        // 2. Set request's service-workers mode to "all".
        request->set_service_workers_mode(Web::Fetch::Infrastructure::Request::ServiceWorkersMode::All);

        // 3. Set request's referrer to "no-referrer".
        request->set_referrer(Web::Fetch::Infrastructure::Request::Referrer::NoReferrer);
    }

    // AD-HOC: A traversal or reload is fetched with the document that asked for it, or navigable's active document, as
    //         the request's client, whose origin need not be that of the document whose navigation created the entry.
    //         Use the entry's initiator origin, so Sec-Fetch-Site and a resubmitted POST's Origin go out as they did
    //         the first time. See https://github.com/whatwg/html/issues/13003.
    // NB: For any other navigation, the entry's initiator origin is its source document's. An opaque one, which a
    //     navigation from the browser's UI or a sandboxed document records, is left to HTML's behavior.
    if (document_state.initiator_origin.has_value() && !document_state.initiator_origin->is_opaque())
        request->set_origin(*document_state.initiator_origin);

    // 6. If documentResource is a POST resource:
    if (auto const* post_resource = document_state.resource.get_pointer<Web::HTML::POSTResource>()) {
        // 1. Set request's method to `POST`.
        request->set_method("POST"sv);

        // 2. Set request's body to documentResource's request body.
        request->set_body(post_resource->request_body.value());

        // 3. Set `Content-Type` to documentResource's request content-type in request's header list.
        request->header_list()->append(HTTP::Header::isomorphic_encode("Content-Type"sv, Web::HTML::request_content_type_header_value(*post_resource)));
    }

    // 7. If entry's document state's reload pending is true, then set request's reload-navigation flag.
    if (document_state.reload_pending) {
        request->set_reload_navigation(true);
        if (population_request.user_involvement == Web::HTML::UserNavigationInvolvement::BrowserUI)
            request->set_reloaded_document_same_site_status(document_state.navigation_same_site_status);

        // AD-HOC: The specs don't define HTTP cache behavior for reloads. A reload revalidates the document rather than
        //         serving it straight from the HTTP cache, as every major engine does.
        request->set_cache_mode(HTTP::CacheMode::NoCache);

        if (document_state.reload_bypasses_cache)
            request->set_cache_mode(HTTP::CacheMode::Reload);
    }

    // 8. Otherwise, if entry's document state's ever populated is true, then set request's history-navigation flag.
    else if (document_state.ever_populated) {
        request->set_history_navigation(true);

        // INTEROP: The specs don't define HTTP cache behavior for history traversals. A traversal uses a stored response
        //          whatever its freshness, as a history mechanism does per RFC 9111, and as every major engine does.
        //          https://httpwg.org/specs/rfc9111.html#history.lists
        request->set_cache_mode(HTTP::CacheMode::ForceCache);
    }

    // AD-HOC: While a document loads bypassing the HTTP cache, or using it without revalidation, so do the documents
    //         of its child navigables. Bypassing the cache wins over a history traversal of the child navigable too.
    //         The container state carries the mode when the container document is in another process.
    if (hosted_state.has_value() && navigable.parent()) {
        auto container_cache_mode = hosted_state->container.document_cache_mode_while_loading;
        if (request->cache_mode() == HTTP::CacheMode::Default
            || (request->cache_mode() == HTTP::CacheMode::ForceCache && container_cache_mode == HTTP::CacheMode::Reload))
            request->set_cache_mode(container_cache_mode);
    }

    // 9. If sourceSnapshotParams's has transient activation is true, then set request's user-activation to true.
    if (source_snapshot_params.has_transient_activation)
        request->set_user_activation(true);

    // NB: What step 4 of Fetch Metadata's "set site" asks about, which only a top-level navigation can be.
    // https://w3c.github.io/webappsec-fetch-metadata/#abstract-opdef-set-site
    // AD-HOC: A traversal or reload replays what its entry recorded, whoever started it.
    //         See https://github.com/w3c/webappsec-fetch-metadata/issues/100.
    if (document_state.user_agent_initiated == Web::HTML::UserAgentInitiated::Yes && navigable.is_top_level_traversable())
        request->set_user_agent_initiated(true);

    // NB: What step 2.1 of Upgrade Insecure Requests' "upgrade request to a potentially trustworthy URL, if
    //     appropriate" asks about.
    // https://w3c.github.io/webappsec-upgrade-insecure-requests/#upgrade-request
    if (population_request.csp_navigation_type == Web::ContentSecurityPolicy::Directives::NavigationType::FormSubmission)
        request->set_form_submission(true);

    // 10. If navigable's container is non-null:
    auto const* container_state = hosted_state.has_value() && navigable.parent() ? &hosted_state->container : nullptr;
    if (container_state && container_state->local_name.has_value()) {
        auto const& local_name = *container_state->local_name;

        // 1. If the navigable's container has a browsing context scope origin, then set request's origin to that browsing context scope origin.
        // FIXME: From "browsing context scope origin": This definition is broken and needs investigation to see what it was intended to express: see issue #4703.
        //        The referenced issue suggests that it is a no-op to retrieve the browsing context scope origin.

        // 2. Set request's destination to navigable's container's local name.
        auto container_is_embed = local_name == "embed"sv;
        auto container_is_frame = local_name == "frame"sv;
        auto container_is_iframe = local_name == "iframe"sv;
        request->set_destination(container_is_iframe ? Web::Fetch::Infrastructure::Request::Destination::IFrame
                : container_is_frame                 ? Web::Fetch::Infrastructure::Request::Destination::Frame
                : container_is_embed                 ? Web::Fetch::Infrastructure::Request::Destination::Embed
                                                     : Web::Fetch::Infrastructure::Request::Destination::Object);

        // 3. If sourceSnapshotParams's fetch client is navigable's container document's relevant settings object,
        //    then set request's initiator type to navigable's container's local name.
        // NOTE: This ensure that only container-initiated navigations are reported to resource timing.
        auto const* container_document = navigable.container_document();
        if (container_document && fetch_client.has_value() && fetch_client->id == container_document->relevant_global_object().relevant_settings_object().id()) {
            request->set_initiator_type(container_is_iframe ? Web::Fetch::Infrastructure::Request::InitiatorType::IFrame
                    : container_is_frame                    ? Web::Fetch::Infrastructure::Request::InitiatorType::Frame
                    : container_is_embed                    ? Web::Fetch::Infrastructure::Request::InitiatorType::Embed
                                                            : Web::Fetch::Infrastructure::Request::InitiatorType::Object);
        }

        // AD-HOC: The navigable's container's node document's frame-src governs where the navigable can be navigated
        //         to, rather than that of the source document, which isn't the container document when, e.g., the
        //         navigable's own document navigates it. See https://github.com/w3c/webappsec-csp/issues/624.
        request->set_child_navigable_navigation(Web::Fetch::Infrastructure::Request::ChildNavigableNavigation {
            .container_document_csp_list = Web::ContentSecurityPolicy::PolicyList { container_state->document_policy_container.csp_list },
        });
    }

    if (fetch_client.has_value())
        request->set_client_snapshot(source_client_context.release_nonnull());
    return request;
}

static Vector<Web::HTML::EnvironmentId>& reserved_clients()
{
    static NeverDestroyed<Vector<Web::HTML::EnvironmentId>> reserved_clients;
    return *reserved_clients;
}

ReservedClientLifetime::ReservedClientLifetime(Web::HTML::EnvironmentId id)
    : m_id(move(id))
{
    reserved_clients().append(m_id);
}

bool ReservedClientLifetime::is_reserved(Web::HTML::EnvironmentId const& id)
{
    return reserved_clients().contains_slow(id);
}

void ReservedClientLifetime::did_become_window() const
{
    m_became_window = true;
    reserved_clients().remove_first_matching([&](auto const& id) { return id == m_id; });
}

ReservedClientLifetime::~ReservedClientLifetime()
{
    reserved_clients().remove_first_matching([&](auto const& id) { return id == m_id; });
    if (!m_became_window)
        ServiceWorkerRegistry::environment_was_discarded(m_id);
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
    auto id = Web::HTML::EnvironmentId::generate();
    return NavigationReservedClient {
        .id = id,
        .context = make_ref_counted<Web::Fetch::Infrastructure::ReservedClientContextSnapshot>(Context {
            .id = id,
            .environment = {
                .creation_url = current_url,
                .top_level_creation_url = move(top_level_creation_url),
                .top_level_origin = move(top_level_origin),
            },
            .is_secure_context = is_secure,
            .kind = move(environment),
        }),
        .lifetime = ReservedClientLifetime::create(id),
    };
}

}
