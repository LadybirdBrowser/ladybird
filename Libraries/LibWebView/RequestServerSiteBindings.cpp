/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibRequests/RequestControlClient.h>
#include <LibURL/Site.h>
#include <LibWebView/Application.h>
#include <LibWebView/CanonicalDocument.h>
#include <LibWebView/CanonicalNavigable.h>
#include <LibWebView/CanonicalTraversable.h>
#include <LibWebView/HelperProcess.h>
#include <LibWebView/RequestServerManager.h>
#include <LibWebView/RequestServerSiteBindings.h>

namespace WebView {

unsigned RequestServerSiteBindings::SiteTraits::hash(Site const& site)
{
    auto hash = site.top_level_site.hash();
    if (site.frame_site.has_value())
        hash = pair_int_hash(hash, site.frame_site->hash());
    return pair_int_hash(hash, (site.may_be_without_cross_site_ancestor ? 1u : 0u) | (site.may_be_same_site ? 2u : 0u));
}

// NB: A document is placed in a process before it is active. A document of a child navigable that is not in the
//     navigable tree yet, which is the initial about:blank of a new child navigable, gives no grants here. Its process
//     hosts its container document, whose origin it has and whose grants cover it.
static CanonicalNavigable const* navigable_of(CanonicalDocument const& document)
{
    return CanonicalTraversable::navigable_with_active_browsing_context(document.browsing_context());
}

// https://html.spec.whatwg.org/multipage/nav-history-apis.html#script-settings-for-window-objects:concept-settings-object-has-cross-site-ancestor
static bool may_be_without_cross_site_ancestor(CanonicalDocument const& document)
{
    if (document.is_top_level())
        return true;
    auto const* navigable = navigable_of(document);
    auto const* parent = navigable ? navigable->parent() : nullptr;
    if (!parent)
        return false;
    return !parent->active_document_has_cross_site_ancestor() && parent->active_document().origin().is_same_site(document.origin());
}

// https://datatracker.ietf.org/doc/html/draft-ietf-httpbis-rfc6265bis-22#section-5.2.1
// Whether the document's "site for cookies" is its top-level origin rather than an opaque origin.
static bool may_be_same_site(CanonicalDocument const& document)
{
    // NB: The URL of a document only changes to one of the same origin.
    auto origin_for_cookies = [](CanonicalDocument const& document) {
        if (has_flag(document.active_sandboxing_flag_set(), Web::HTML::SandboxingFlagSet::SandboxedOrigin))
            return document.creation_url().origin();
        return document.origin();
    };

    if (document.is_top_level())
        return true;
    auto const* navigable = navigable_of(document);
    if (!navigable)
        return false;

    // 1. Let top-document be the active document in document's navigable's top-level traversable.
    // 2. Let top-origin be the origin of top-document's URI if top-document's sandboxed origin browsing context flag
    //    is set, and top-document's origin otherwise.
    auto const& top_document = navigable->top_level_traversable().active_document();
    auto top_origin = origin_for_cookies(top_document);

    // 3. Let documents be a list consisting of the active documents of document's inclusive ancestor navigables.
    // NB: The document is not its navigable's active document yet, so it takes that one's place.
    // 4. For each item in documents:
    //    1. Let origin be the origin of item's URI if item's sandboxed origin browsing context flag is set, and item's
    //       origin otherwise.
    //    2. If origin is not same-site with top-origin, return an origin set to an opaque origin.
    if (!origin_for_cookies(document).is_same_site(top_origin))
        return false;
    for (auto const* ancestor = navigable->parent(); ancestor; ancestor = ancestor->parent()) {
        if (!origin_for_cookies(ancestor->active_document()).is_same_site(top_origin))
            return false;
    }

    // 5. Return top-origin.
    return true;
}

RequestServerSiteBindings::RequestServerSiteBindings(ConnectionHandler connection_handler)
    : m_connection_handler(move(connection_handler))
{
}

RequestServerSiteBindings::~RequestServerSiteBindings() = default;

ErrorOr<void> RequestServerSiteBindings::connect(BrowsingSession& session)
{
    m_session = session.make_weak_ptr();

    auto instance = TRY(RequestServerManager::the().browser_instance(session));
    auto connection = TRY(connect_client(*instance, {}));
    m_connection_handler(connection, {});

    for (auto const& top_level_site : top_level_sites_to_connect())
        TRY(connect_to_site(top_level_site));
    return {};
}

Optional<int> RequestServerSiteBindings::client_id_for(Optional<Utf16String> const& top_level_site) const
{
    if (!top_level_site.has_value())
        return m_client_id;
    return m_site_client_ids.get(*top_level_site);
}

bool RequestServerSiteBindings::has_client(int client_id) const
{
    if (m_client_id == client_id)
        return true;
    return any_of(m_site_client_ids, [&](auto const& entry) { return entry.value == client_id; });
}

void RequestServerSiteBindings::bind_sites_of(CanonicalDocument const& document)
{
    auto top_level_origin = document.top_level_origin();
    if (!top_level_origin.has_value())
        return;

    // NB: A document whose top-level document has an opaque origin makes its requests without a network isolation key.
    auto top_level_site = URL::Site::serialize_for_partitioning(*top_level_origin);
    if (!top_level_site.has_value())
        return;

    bind({ top_level_site.release_value(), URL::Site::serialize_for_partitioning(document.origin()), may_be_without_cross_site_ancestor(document), may_be_same_site(document) });
}

void RequestServerSiteBindings::bind_sites_of_service_worker(URL::Origin const& origin, URL::Origin const& top_level_origin, bool has_cross_site_ancestor)
{
    auto top_level_site = URL::Site::serialize_for_partitioning(top_level_origin);
    if (!top_level_site.has_value())
        return;

    auto may_be_same_site = !has_cross_site_ancestor && origin.is_same_site(top_level_origin);
    bind({ top_level_site.release_value(), URL::Site::serialize_for_partitioning(origin), !has_cross_site_ancestor, may_be_same_site });
}

void RequestServerSiteBindings::bind_sites_of(RequestServerSiteBindings const& other)
{
    for (auto const& site : other.m_sites)
        bind(site);
}

bool RequestServerSiteBindings::may_use_cookies_under(int client_id, Utf16String const& top_level_site) const
{
    // A client of a site's RequestServer makes requests under that site alone.
    for (auto const& [client_top_level_site, site_client_id] : m_site_client_ids) {
        if (site_client_id == client_id && client_top_level_site != top_level_site)
            return false;
    }

    return any_of(m_sites, [&](Site const& site) { return site.top_level_site == top_level_site; });
}

ErrorOr<void> RequestServerSiteBindings::reconnect_lost_clients(RequestServerInstance& instance, HashTable<int> const& lost_client_ids)
{
    // A process whose session is gone has nothing left to fetch for.
    if (!m_session)
        return {};

    if (m_client_id.has_value() && lost_client_ids.contains(*m_client_id)) {
        auto connection = TRY(connect_client(instance, {}));
        m_connection_handler(connection, {});
    }

    for (auto const& top_level_site : top_level_sites()) {
        auto client_id = m_site_client_ids.get(top_level_site);
        if (!client_id.has_value() || !lost_client_ids.contains(*client_id))
            continue;
        auto connection = TRY(connect_client(instance, top_level_site));
        m_connection_handler(connection, top_level_site);
    }
    return {};
}

ErrorOr<RequestServerClientConnection> RequestServerSiteBindings::replace_client(Optional<Utf16String> const& top_level_site)
{
    if (!client_id_for(top_level_site).has_value())
        return Error::from_string_literal("No existing client for this site");

    auto session = m_session.strong_ref();
    if (!session)
        return Error::from_string_literal("The process's browsing session is gone");

    RefPtr<RequestServerInstance> instance;
    if (auto client_id = client_id_for(top_level_site); client_id.has_value())
        instance = RequestServerManager::the().instance_for_client(*client_id);
    if (!instance) {
        instance = top_level_site.has_value()
            ? TRY(RequestServerManager::the().instance_for_site(*session, *top_level_site))
            : TRY(RequestServerManager::the().browser_instance(*session));
    }
    return connect_client(*instance, top_level_site);
}

Vector<Utf16String> RequestServerSiteBindings::top_level_sites() const
{
    Vector<Utf16String> top_level_sites;
    for (auto const& entry : m_site_client_ids)
        top_level_sites.append(entry.key);
    return top_level_sites;
}

Vector<Utf16String> RequestServerSiteBindings::top_level_sites_to_connect() const
{
    HashTable<Utf16String> top_level_sites;
    for (auto const& site : m_sites)
        top_level_sites.set(site.top_level_site);

    Vector<Utf16String> result;
    for (auto const& top_level_site : top_level_sites)
        result.append(top_level_site);
    return result;
}

ErrorOr<RequestServerClientConnection> RequestServerSiteBindings::connect_client(RequestServerInstance& instance, Optional<Utf16String> const& top_level_site)
{
    auto session = m_session.strong_ref();
    VERIFY(session);

    auto connection = TRY(RequestServerManager::the().connect_new_client(instance, *session, RequestServer::SiteBinding::Bound, top_level_site));
    if (top_level_site.has_value()) {
        m_site_client_ids.set(*top_level_site, connection.client_id);
        for (auto const& site : m_sites) {
            if (site.top_level_site == *top_level_site)
                send(site);
        }
    } else {
        m_client_id = connection.client_id;
    }
    return connection;
}

ErrorOr<void> RequestServerSiteBindings::connect_to_site(Utf16String const& top_level_site)
{
    auto session = m_session.strong_ref();
    VERIFY(session);

    auto instance = TRY(RequestServerManager::the().instance_for_site(*session, top_level_site));
    auto connection = TRY(connect_client(*instance, top_level_site));
    m_connection_handler(connection, top_level_site);
    return {};
}

void RequestServerSiteBindings::bind(Site site)
{
    if (m_sites.set(site) != HashSetResult::InsertedNewEntry)
        return;

    // NB: connect() handles sites bound before the process connects.
    if (!m_session || !m_client_id.has_value())
        return;

    if (m_site_client_ids.contains(site.top_level_site)) {
        send(site);
        return;
    }

    if (auto result = connect_to_site(site.top_level_site); result.is_error())
        warnln("Unable to connect a process to the RequestServer for {}: {}", site.top_level_site, result.error());
}

void RequestServerSiteBindings::send(Site const& site) const
{
    // NB: Replacement clients regain their site bindings when they connect.
    auto client_id = m_site_client_ids.get(site.top_level_site);
    if (!client_id.has_value())
        return;
    auto instance = RequestServerManager::the().instance_for_client(*client_id);
    if (!instance)
        return;

    (void)send_sync_to_helper<Messages::RequestServerControl::BindClientToSite>(instance->control_client(), *client_id, site.top_level_site, site.frame_site, site.may_be_without_cross_site_ancestor, site.may_be_same_site);
}

}
