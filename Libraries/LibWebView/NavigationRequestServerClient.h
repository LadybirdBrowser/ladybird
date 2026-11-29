/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/NonnullRefPtr.h>
#include <AK/Optional.h>
#include <AK/RefCounted.h>
#include <LibRequests/RequestClient.h>
#include <LibWebView/Export.h>
#include <LibWebView/Forward.h>
#include <LibWebView/RequestServerManager.h>

namespace WebView {

// A RequestServer client for the requests of a navigation the UI process fetches, bound to the sites of one network
// partition key, or to none for requests without a key. Its RequestServer counts it until it is dropped.
class WEBVIEW_API NavigationRequestServerClient : public RefCounted<NavigationRequestServerClient> {
public:
    static ErrorOr<NonnullRefPtr<NavigationRequestServerClient>> connect(BrowsingSession&, Optional<NavigationRequestSites>, Optional<u64> performance_owner);
    static NonnullRefPtr<NavigationRequestServerClient> create_for_testing(NonnullRefPtr<Requests::RequestClient>, int client_id, Optional<NavigationRequestSites>);

    Requests::RequestClient& client() { return *m_client; }
    int client_id() const { return m_client_id; }
    Optional<NavigationRequestSites> const& sites() const { return m_sites; }

private:
    NavigationRequestServerClient(NonnullRefPtr<Requests::RequestClient>, int client_id, Optional<NavigationRequestSites>);

    NonnullRefPtr<Requests::RequestClient> m_client;
    int m_client_id { 0 };
    Optional<NavigationRequestSites> m_sites;
};

}
