/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibFetch/Fetch/Fetching/EngineFetching.h>
#include <LibHTTP/NetworkIsolationKey.h>
#include <LibRequests/Request.h>
#include <LibRequests/RequestClient.h>
#include <LibWebView/Application.h>
#include <LibWebView/DownloadRequestContext.h>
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

    bool should_upgrade_to_https(URL::URL const& url) const
    {
        auto host = Web::Fetch::Fetching::host_to_match_against_known_hsts_hosts(url);
        auto session = m_session.strong_ref();
        return host.has_value() && session && session->is_known_hsts_host(*host);
    }

    RefPtr<Requests::Request> start_request(ByteString const& method, URL::URL& url, HTTP::HeaderList const& headers, ReadonlyBytes body, HTTP::CacheMode cache_mode, HTTP::Cookie::IncludeCredentials include_credentials, DownloadRequestContext* download = nullptr, Optional<u32> segment_index = {})
    {
        auto session = m_session.strong_ref();
        if (!session)
            return nullptr;

        if (!download && should_upgrade_to_https(url))
            url.set_scheme("https"sv);

        auto same_site_context = HTTP::Cookie::SameSiteContext::same_site();
        Optional<HTTP::NetworkIsolationKey> key;
        if (download) {
            download->set_current_url(url);
            same_site_context = download->same_site_context();
            key = download->network_isolation_key();
        } else if (include_credentials == HTTP::Cookie::IncludeCredentials::Yes) {
            key = first_party_network_isolation_key(url);
        }
        if (!key.has_value())
            include_credentials = HTTP::Cookie::IncludeCredentials::No;

        auto client = this->client(*session, key);
        if (client.is_error())
            return nullptr;
        return client.value()->start_request(method, url, same_site_context, headers, body, cache_mode, include_credentials, Requests::RequestClient::TransferLease::No, segment_index, Requests::RequestClient::CacheMissNotification::No, 0, move(key));
    }

private:
    ErrorOr<NonnullRefPtr<Requests::RequestClient>> client(BrowsingSession& session, Optional<HTTP::NetworkIsolationKey> const& key)
    {
        if (key.has_value()) {
            NavigationRequestSites sites { .top_level_site = key->top_level_site, .frame_site = key->frame_site };
            if (!m_partitioned_client || m_partitioned_client->sites() != sites || !m_partitioned_client->client().is_open())
                m_partitioned_client = TRY(PartitionedRequestServerClient::connect(session, move(sites), {}));
            return m_partitioned_client->client();
        }
        // Request only holds its client weakly. Keep it alive to receive completion or disconnection.
        m_client = TRY(Application::request_server_client(session));
        return *m_client;
    }

    RefPtr<BrowsingSession> m_standalone_session;
    WeakPtr<BrowsingSession> m_session;
    RefPtr<Requests::RequestClient> m_client;
    RefPtr<PartitionedRequestServerClient> m_partitioned_client;
};

}
