/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWebView/Application.h>
#include <LibWebView/HelperProcess.h>
#include <LibWebView/NavigationRequestServerClient.h>

namespace WebView {

ErrorOr<NonnullRefPtr<NavigationRequestServerClient>> NavigationRequestServerClient::connect(BrowsingSession& session, Optional<NavigationRequestSites> sites, Optional<u64> performance_owner)
{
    auto connection = TRY(RequestServerManager::the().connect_navigation_client(session, sites, performance_owner));
    auto transport = TRY(connection.handle.create_transport());
    auto client = make_ref_counted<Requests::RequestClient>(move(transport), connection.client_id);
    return adopt_ref(*new NavigationRequestServerClient(move(client), connection.client_id, move(sites)));
}

NonnullRefPtr<NavigationRequestServerClient> NavigationRequestServerClient::create_for_testing(NonnullRefPtr<Requests::RequestClient> client, int client_id, Optional<NavigationRequestSites> sites)
{
    return adopt_ref(*new NavigationRequestServerClient(move(client), client_id, move(sites)));
}

NavigationRequestServerClient::NavigationRequestServerClient(NonnullRefPtr<Requests::RequestClient> client, int client_id, Optional<NavigationRequestSites> sites)
    : m_client(move(client))
    , m_client_id(client_id)
    , m_sites(move(sites))
{
}

}
