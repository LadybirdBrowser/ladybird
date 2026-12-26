/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibURL/Site.h>
#include <LibWebView/Application.h>
#include <LibWebView/HelperProcess.h>
#include <LibWebView/PartitionedRequestServerClient.h>

namespace WebView {

Optional<HTTP::NetworkIsolationKey> first_party_network_isolation_key(URL::URL const& url)
{
    auto site = URL::Site::serialize_for_partitioning(url.origin());
    if (!site.has_value())
        return {};
    return HTTP::NetworkIsolationKey { .top_level_site = *site, .frame_site = site };
}

ErrorOr<NonnullRefPtr<PartitionedRequestServerClient>> PartitionedRequestServerClient::connect(BrowsingSession& session, Optional<NavigationRequestSites> sites, Optional<u64> performance_owner, Optional<NavigationFrame> frame)
{
    auto connection = TRY(RequestServerManager::the().connect_navigation_client(session, sites, performance_owner, frame));
    auto transport = TRY(connection.handle.create_transport());
    auto client = make_ref_counted<Requests::RequestClient>(move(transport), connection.client_id);
    return adopt_ref(*new PartitionedRequestServerClient(move(client), connection.client_id, move(sites)));
}

NonnullRefPtr<PartitionedRequestServerClient> PartitionedRequestServerClient::create_for_testing(NonnullRefPtr<Requests::RequestClient> client, int client_id, Optional<NavigationRequestSites> sites)
{
    return adopt_ref(*new PartitionedRequestServerClient(move(client), client_id, move(sites)));
}

PartitionedRequestServerClient::PartitionedRequestServerClient(NonnullRefPtr<Requests::RequestClient> client, int client_id, Optional<NavigationRequestSites> sites)
    : m_client(move(client))
    , m_client_id(client_id)
    , m_sites(move(sites))
{
}

}
