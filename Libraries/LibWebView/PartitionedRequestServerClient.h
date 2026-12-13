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

// A RequestServer client bound to the sites of one network partition key, or to none.
class WEBVIEW_API PartitionedRequestServerClient : public RefCounted<PartitionedRequestServerClient> {
public:
    static ErrorOr<NonnullRefPtr<PartitionedRequestServerClient>> connect(BrowsingSession&, Optional<NavigationRequestSites>, Optional<u64> performance_owner, Optional<NavigationFrame> = {});
    static NonnullRefPtr<PartitionedRequestServerClient> create_for_testing(NonnullRefPtr<Requests::RequestClient>, int client_id, Optional<NavigationRequestSites>);

    Requests::RequestClient& client() { return *m_client; }
    int client_id() const { return m_client_id; }
    Optional<NavigationRequestSites> const& sites() const { return m_sites; }

private:
    PartitionedRequestServerClient(NonnullRefPtr<Requests::RequestClient>, int client_id, Optional<NavigationRequestSites>);

    NonnullRefPtr<Requests::RequestClient> m_client;
    int m_client_id { 0 };
    Optional<NavigationRequestSites> m_sites;
};

}
