/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibHTTP/NetworkIsolationKey.h>
#include <LibRequests/Request.h>
#include <LibRequests/RequestClient.h>
#include <LibWebView/Application.h>
#include <LibWebView/PartitionedRequestServerClient.h>

namespace WebView {

// A UI request may start without a private view. Give it its own session in that case, so a later
// private window cannot pick it up. Requests made for an open window must not prolong its session.
class UIRequestSession {
    AK_ALLOC_WITH_KMALLOC;

public:
    explicit UIRequestSession(IsPrivate is_private)
        : UIRequestSession(is_private, is_private == IsPrivate::Yes ? Application::private_session_if_open().ptr() : nullptr)
    {
    }

    UIRequestSession(IsPrivate is_private, BrowsingSession* private_session)
    {
        if (is_private == IsPrivate::No) {
            m_session = Application::default_session().make_weak_ptr();
        } else if (private_session) {
            m_session = private_session->make_weak_ptr();
        } else {
            m_standalone_session = BrowsingSession::create(IsPrivate::Yes);
            m_session = m_standalone_session->make_weak_ptr();
        }
    }

    ErrorOr<NonnullRefPtr<Requests::RequestClient>> client(Optional<HTTP::NetworkIsolationKey> const& key = {})
    {
        auto session = m_session.strong_ref();
        if (!session)
            return Error::from_string_literal("The browsing session has ended");
        if (key.has_value()) {
            NavigationRequestSites sites { .top_level_site = key->top_level_site, .frame_site = key->frame_site };
            if (!m_partitioned_client || m_partitioned_client->sites() != sites || !m_partitioned_client->client().is_open())
                m_partitioned_client = TRY(PartitionedRequestServerClient::connect(*session, move(sites), {}));
            return m_partitioned_client->client();
        }
        // Request only holds its client weakly. Keep it alive to receive completion or disconnection.
        m_client = TRY(Application::request_server_client(*session));
        return *m_client;
    }

    // Only a request that's bound to the site it's for has cookies and HTTP credentials.
    RefPtr<Requests::Request> start_request(ByteString const& method, URL::URL const& url, HTTP::HeaderList const& headers, ReadonlyBytes body, HTTP::CacheMode cache_mode, HTTP::Cookie::IncludeCredentials include_credentials)
    {
        Optional<HTTP::NetworkIsolationKey> key;
        if (include_credentials == HTTP::Cookie::IncludeCredentials::Yes)
            key = first_party_network_isolation_key(url);
        auto client = this->client(key);
        if (client.is_error())
            return nullptr;
        return client.value()->start_request(method, url, HTTP::Cookie::SameSiteContext::same_site(), headers, body, cache_mode, include_credentials, Requests::RequestClient::TransferLease::No, {}, Requests::RequestClient::CacheMissNotification::No, 0, move(key));
    }

private:
    RefPtr<BrowsingSession> m_standalone_session;
    WeakPtr<BrowsingSession> m_session;
    RefPtr<Requests::RequestClient> m_client;
    RefPtr<PartitionedRequestServerClient> m_partitioned_client;
};

}
