/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibFetch/HTML/NavigationRequest.h>
#include <LibHTTP/Header.h>

namespace Web::HTML {

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#create-navigation-params-by-fetching
NonnullRefPtr<Fetch::Infrastructure::Request> create_a_navigation_request(
    URL::URL const& entry_url,
    NavigationRequestDocumentState const& document_state,
    NavigationRequestSource const& source_snapshot_params,
    NavigationRequestNavigable const& navigable,
    Optional<Utf16String> const& navigation_id,
    ContentSecurityPolicy::Directives::NavigationType csp_navigation_type,
    UserNavigationInvolvement user_involvement)
{
    // 3. Let request be a new request, with
    //    url: entry's URL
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
    auto request = Fetch::Infrastructure::Request::create();
    request->set_url(entry_url);
    if (source_snapshot_params.fetch_client.has_value()) {
        auto const& fetch_client = *source_snapshot_params.fetch_client;
        request->set_client(fetch_client);
        if (fetch_client.has<NonnullRefPtr<RemoteEnvironmentSettings const>>() && navigation_id.has_value())
            request->set_remote_client_navigation(RemoteClientNavigation { navigable.id, *navigation_id });
    }
    request->set_destination(Fetch::Infrastructure::Request::Destination::Document);
    request->set_credentials_mode(Fetch::Infrastructure::Request::CredentialsMode::Include);
    request->set_use_url_credentials(true);
    request->set_redirect_mode(Fetch::Infrastructure::Request::RedirectMode::Manual);
    request->set_replaces_client_id(navigable.active_document_settings_object_id);
    request->set_mode(Fetch::Infrastructure::Request::Mode::Navigate);
    request->set_observed_navigation(Fetch::Infrastructure::Request::ObservedNavigation {
        .navigable_id = navigable.id,
        .navigation_id = navigation_id.map([](auto const& id) { return id.to_utf8(); }),
    });
    request->set_referrer(document_state.request_referrer);
    request->set_referrer_policy(document_state.request_referrer_policy);
    request->set_policy_container(source_snapshot_params.source_policy_container);
    request->set_traversable_for_user_prompts(navigable.top_level_traversable_id);
    request->set_text_directive_user_activation(source_snapshot_params.text_directive_user_activation);
    request->set_browsing_context_group_has_multiple_contexts(source_snapshot_params.browsing_context_group_has_multiple_contexts);

    // 4. If navigable is a top-level traversable, then set request's top-level navigation initiator origin to entry's
    //    document state's initiator origin.
    if (navigable.is_top_level_traversable)
        request->set_top_level_navigation_initiator_origin(document_state.initiator_origin);

    // 5. If request's client is null:
    if (!request->client().has_value()) {
        // Note: This only occurs in the case of a browser UI-initiated navigation.

        // 1. Set request's origin to a new opaque origin.
        request->set_origin(URL::Origin::create_opaque());

        // 2. Set request's service-workers mode to "all".
        request->set_service_workers_mode(Fetch::Infrastructure::Request::ServiceWorkersMode::All);

        // 3. Set request's referrer to "no-referrer".
        request->set_referrer(Fetch::Infrastructure::Request::Referrer::NoReferrer);
    }

    // AD-HOC: A traversal or reload is fetched with the document that asked for it as the request's client — or, when
    //         none did, navigable's active document (see "apply the history step") — so the request's origin would be
    //         that document's, rather than that of the document whose navigation created the entry. We make the
    //         entry's initiator origin the request's instead, so Sec-Fetch-Site, and a resubmitted POST's Origin, go
    //         out as they did the first time.
    //         See https://github.com/whatwg/html/issues/13003.
    //
    //         Blink and Gecko do the same — Blink ConstructCommonNavigationParams() passes the navigation entry's
    //         frame_entry.initiator_origin(), and Gecko SessionHistoryInfo gives the load the entry's triggering
    //         principal — while WebKit follows HTML here.
    // NB: For any other navigation, the entry's initiator origin is its source document's — the fetch client's. An
    //     opaque one is left to HTML's behavior: It's what a navigation from the browser's UI records — which sends
    //     Sec-Fetch-Site:none anyway, and must still reach a file: URL — as well as what a sandboxed document does.
    if (document_state.initiator_origin.has_value() && !document_state.initiator_origin->is_opaque())
        request->set_origin(*document_state.initiator_origin);

    // 6. If documentResource is a POST resource:
    if (auto const& post_resource = document_state.post_resource; post_resource.has_value()) {
        // 1. Set request's method to `POST`.
        request->set_method("POST"sv);

        // 2. Set request's body to documentResource's request body.
        request->set_body(post_resource->request_body);

        // 3. Set `Content-Type` to documentResource's request content-type in request's header list.
        request->header_list()->append(HTTP::Header::isomorphic_encode("Content-Type"sv, post_resource->request_content_type));
    }

    // 7. If entry's document state's reload pending is true, then set request's reload-navigation flag.
    if (document_state.reload_pending) {
        request->set_reload_navigation(true);
        if (user_involvement == UserNavigationInvolvement::BrowserUI)
            request->set_reloaded_document_same_site_status(document_state.navigation_same_site_status);

        // AD-HOC: The specs don't define HTTP cache behavior for reloads. But every major engine forces at least re-
        //         validation of the reloaded document rather than serving it straight from cache. Use the "no-cache"
        //         cache mode, which per Fetch "creates a conditional request if there is a response in the HTTP cache
        //         and a normal request otherwise. It then updates the HTTP cache with the response." This matches
        //         Chromium (FetchCacheMode::kValidateCache) and Firefox (nsIRequest::VALIDATE_ALWAYS); WebKit goes
        //         further, and bypasses the cache entirely (ReloadIgnoringCacheData).
        request->set_cache_mode(HTTP::CacheMode::NoCache);

        // AD-HOC: A reload that bypasses the HTTP cache uses the "reload" cache mode instead, with which "Fetch behaves
        //         as if there is no HTTP cache on the way to the network. Ergo, it creates a normal request and updates
        //         the HTTP cache with the response."
        if (document_state.reload_bypasses_cache)
            request->set_cache_mode(HTTP::CacheMode::Reload);
    }

    // 8. Otherwise, if entry's document state's ever populated is true, then set request's history-navigation flag.
    else if (document_state.ever_populated) {
        request->set_history_navigation(true);

        // INTEROP: The specs don't define HTTP cache behavior for history traversals. But RFC 9111 says that a history
        //          mechanism shows the representation as it was when it was retrieved, and that freshness doesn't apply
        //          to it, and every major engine uses a stored response here without revalidating it. Use the
        //          "force-cache" cache mode, with which Fetch "uses any response in the HTTP cache matching the
        //          request, not paying attention to staleness. If there was no response, it creates a normal request
        //          and updates the HTTP cache with the response."
        //          https://httpwg.org/specs/rfc9111.html#history.lists
        request->set_cache_mode(HTTP::CacheMode::ForceCache);
    }

    // AD-HOC: While a document loads bypassing the HTTP cache, or using it without revalidation, so do the documents
    //         of its child navigables. Bypassing the cache wins over a history traversal of the child navigable too.
    //         The container state carries the mode when the container document is in another process.
    if (auto container_cache_mode = navigable.container_document_cache_mode_while_loading; container_cache_mode.has_value()) {
        if (request->cache_mode() == HTTP::CacheMode::Default
            || (request->cache_mode() == HTTP::CacheMode::ForceCache && container_cache_mode == HTTP::CacheMode::Reload))
            request->set_cache_mode(*container_cache_mode);
    }

    // 9. If sourceSnapshotParams's has transient activation is true, then set request's user-activation to true.
    if (source_snapshot_params.has_transient_activation)
        request->set_user_activation(true);

    // NB: What step 4 of Fetch Metadata's "set site" asks about. Only a top-level navigation can be one the user
    // caused through the user agent itself, so a subframe never qualifies however its parent was reached.
    // https://w3c.github.io/webappsec-fetch-metadata/#abstract-opdef-set-site
    //
    // AD-HOC: A traversal or reload replays what its entry recorded, whoever started it. A page's own history.back() or
    //         location.reload() isn't "explicitly caused by a user's interaction with the user agent", and replaying
    //         none for it lets the page have a URL it steers (through a redirect, e.g.) sent as none. But Fetch
    //         Metadata doesn't say what a traversal sends, and Blink and Gecko replay it whoever started the traversal.
    //         See https://github.com/w3c/webappsec-fetch-metadata/issues/100 and
    //         https://github.com/whatwg/html/issues/13003.
    //
    //         Blink GetInitiatorRelation() finds that the entry has no initiator, and Gecko
    //         IsUserTriggeredForSecFetchSite() that its triggering principal is the system's.
    if (document_state.user_agent_initiated == UserAgentInitiated::Yes && navigable.is_top_level_traversable)
        request->set_user_agent_initiated(true);

    // NB: What step 2.1 of Upgrade Insecure Requests' "upgrade request to a potentially trustworthy URL, if
    //     appropriate" asks about.
    // https://w3c.github.io/webappsec-upgrade-insecure-requests/#upgrade-request
    if (csp_navigation_type == ContentSecurityPolicy::Directives::NavigationType::FormSubmission)
        request->set_form_submission(true);

    // 10. If navigable's container is non-null:
    if (auto const& container = navigable.container; container.has_value()) {
        // 1. If the navigable's container has a browsing context scope origin, then set request's origin to that browsing context scope origin.
        // FIXME: From "browsing context scope origin": This definition is broken and needs investigation to see what it was intended to express: see issue #4703.
        //        The referenced issue suggests that it is a no-op to retrieve the browsing context scope origin.

        // 2. Set request's destination to navigable's container's local name.
        auto container_is_embed = container->local_name == "embed"sv;
        auto container_is_frame = container->local_name == "frame"sv;
        auto container_is_iframe = container->local_name == "iframe"sv;
        request->set_destination(container_is_iframe ? Fetch::Infrastructure::Request::Destination::IFrame
                : container_is_frame                 ? Fetch::Infrastructure::Request::Destination::Frame
                : container_is_embed                 ? Fetch::Infrastructure::Request::Destination::Embed
                                                     : Fetch::Infrastructure::Request::Destination::Object);

        // 3. If sourceSnapshotParams's fetch client is navigable's container document's relevant settings object,
        //    then set request's initiator type to navigable's container's local name.
        // NOTE: This ensure that only container-initiated navigations are reported to resource timing.
        if (container->fetch_client_is_container_document) {
            request->set_initiator_type(container_is_iframe ? Fetch::Infrastructure::Request::InitiatorType::IFrame
                    : container_is_frame                    ? Fetch::Infrastructure::Request::InitiatorType::Frame
                    : container_is_embed                    ? Fetch::Infrastructure::Request::InitiatorType::Embed
                                                            : Fetch::Infrastructure::Request::InitiatorType::Object);
        }

        // AD-HOC: The navigable's container's node document's frame-src governs where the navigable can be navigated
        //         to, rather than that of the source document, which isn't the container document when, e.g., the
        //         navigable's own document navigates it. See https://github.com/w3c/webappsec-csp/issues/624.
        request->set_child_navigable_navigation(Fetch::Infrastructure::Request::ChildNavigableNavigation {
            .navigable_id = navigable.id,
            .navigation_id = navigation_id,
            .container_document_csp_list = container->container_document_csp_list,
        });
    }

    return request;
}

}
