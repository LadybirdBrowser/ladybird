/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibRequests/RequestControlClient.h>
#include <LibURL/Site.h>
#include <LibWebView/Application.h>
#include <LibWebView/CanonicalDocument.h>
#include <LibWebView/CanonicalEnvironmentSettingsObject.h>
#include <LibWebView/CanonicalWindow.h>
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

// NB: A document of a child navigable that is not in the navigable tree yet, which is the initial about:blank of a new
//     child navigable, gives no grants here. Its process hosts its container document, whose origin it has and whose
//     grants cover it.
static bool may_be_without_cross_site_ancestor(CanonicalDocument const& document)
{
    return document.is_top_level() || !document.relevant_global_object().relevant_settings_object().has_cross_site_ancestor();
}

// Whether the document's "site for cookies" is its top-level origin rather than an opaque origin.
static bool may_be_same_site(CanonicalDocument const& document)
{
    return document.is_top_level() || !document.site_for_cookies().is_opaque();
}

RequestServer::SiteGrant RequestServerSiteBindings::Site::grant() const
{
    return { .top_level_site = top_level_site, .frame_site = frame_site, .may_be_without_cross_site_ancestor = may_be_without_cross_site_ancestor, .may_be_same_site = may_be_same_site };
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
    if (m_client_id == client_id || host_permission_client(client_id).has_value())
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

bool RequestServerSiteBindings::is_bound_as_first_party(Utf16String const& site) const
{
    return any_of(m_sites, [&](auto const& bound) {
        return bound.top_level_site == site && bound.frame_site == site && bound.may_be_without_cross_site_ancestor;
    });
}

ErrorOr<RequestServerClientConnection> RequestServerSiteBindings::connect_for_host_permission(Utf16String const& site, Utf16String extension_site)
{
    auto session = m_session.strong_ref();
    if (!session)
        return Error::from_string_literal("The process's browsing session is gone");

    auto connection = TRY(RequestServerManager::the().connect_host_permission_client(*session, site, extension_site));

    m_host_permission_clients.remove_all_matching([&](auto const& client) { return client.site == site || !RequestServerManager::the().instance_for_client(client.client_id); });
    m_host_permission_clients.append({ connection.client_id, site, move(extension_site) });
    return connection;
}

Optional<RequestServerSiteBindings::HostPermissionClient const&> RequestServerSiteBindings::host_permission_client(int client_id) const
{
    return m_host_permission_clients.first_matching([&](auto const& client) { return client.client_id == client_id; });
}

bool RequestServerSiteBindings::may_use_cookies_under(int client_id, Utf16String const& top_level_site) const
{
    if (auto client = host_permission_client(client_id); client.has_value())
        return client->site == top_level_site;
    return m_site_client_ids.get(top_level_site) == client_id;
}

ErrorOr<void> RequestServerSiteBindings::reconnect_lost_clients(RequestServerInstance& instance, HashTable<int> const& lost_client_ids)
{
    m_host_permission_clients.remove_all_matching([&](auto const& client) { return lost_client_ids.contains(client.client_id); });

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

    Vector<RequestServer::SiteGrant> grants;
    for (auto const& site : m_sites) {
        if (site.top_level_site == top_level_site)
            grants.append(site.grant());
    }
    auto connection = TRY(RequestServerManager::the().connect_new_client(instance, *session, RequestServer::SiteBinding::Bound, top_level_site, grants));
    if (top_level_site.has_value()) {
        m_site_client_ids.set(*top_level_site, connection.client_id);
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

    (void)send_sync_to_helper<Messages::RequestServerControl::BindClientToSite>(instance->control_client(), *client_id, site.grant());
}

}
