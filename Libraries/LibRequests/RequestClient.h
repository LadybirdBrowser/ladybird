/*
 * Copyright (c) 2018-2020, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/HashMap.h>
#include <AK/Time.h>
#include <LibCore/AnonymousBuffer.h>
#include <LibHTTP/Cache/CacheMode.h>
#include <LibHTTP/Cache/Utilities.h>
#include <LibHTTP/Cookie/IncludeCredentials.h>
#include <LibHTTP/HeaderList.h>
#include <LibHTTP/NetworkIsolationKey.h>
#include <LibIPC/ConnectionToServer.h>
#include <LibRequests/CacheState.h>
#include <LibRequests/ExportedRequest.h>
#include <LibRequests/Request.h>
#include <LibRequests/RequestTimingInfo.h>
#include <LibRequests/RequestTransferLease.h>
#include <LibRequests/WebSocket.h>
#include <LibWebSocket/WebSocket.h>
#include <RequestServer/IsPrivate.h>
#include <RequestServer/RequestClientEndpoint.h>
#include <RequestServer/RequestServerEndpoint.h>

namespace Requests {

class Request;

class RequestClient final
    : public IPC::ConnectionToServer<RequestClientEndpoint, RequestServerEndpoint>
    , public RequestClientEndpoint {
    C_OBJECT_ABSTRACT(RequestClient)

public:
    enum class TransferLease : u8 {
        No,
        Yes,
    };

    enum class CacheMissNotification {
        No,
        Yes,
    };

    explicit RequestClient(NonnullOwnPtr<IPC::Transport>);
    // For a client whose ID the process that connected it already knows, so that no round trip is needed.
    RequestClient(NonnullOwnPtr<IPC::Transport>, int client_id);
    virtual ~RequestClient() override;

    // Best-effort index into the resolved address pool.
    // web_request_type: the type of the request as the webRequest API of extensions names it, or nothing for a request
    // that extensions do not see. web_request_document_url: the URL of the document that the request is for, if any.
    // web_request_document_namespace_id and web_request_document_local_id: the ID of the document that asks, if any.
    // web_request_chain_id: the random ID that the request keeps across its redirects, or 0.
    // authentication_entry_id: the authentication entry that the request sends the stored credentials of.
    RefPtr<Request> start_request(ByteString const& method, URL::URL const&, HTTP::Cookie::SameSiteContext, Optional<HTTP::HeaderList const&> request_headers = {}, ReadonlyBytes request_body = {}, HTTP::CacheMode = HTTP::CacheMode::Default, HTTP::Cookie::IncludeCredentials = HTTP::Cookie::IncludeCredentials::Yes, TransferLease = TransferLease::No, Optional<u32> address_selection_hint = {}, CacheMissNotification = CacheMissNotification::No, u64 originating_page_id = 0, Optional<HTTP::NetworkIsolationKey> = {}, StringView web_request_type = {}, Optional<URL::URL> web_request_document_url = {}, Optional<u64> web_request_document_namespace_id = {}, Optional<u64> web_request_document_local_id = {}, u64 web_request_chain_id = 0, bool allows_http_authentication = false, Optional<u64> authentication_entry_id = {});
    RefPtr<Request> adopt_request(int source_client_id, u64 source_request_id, TransferLease = TransferLease::No, Optional<int> owner_client_id = {});

    // Moves a response between RequestServers. The request leaves this client on export; the imported one is a new
    // request of the importing client.
    ErrorOr<ExportedRequest> export_request(Request&);
    RefPtr<Request> import_request(ExportedRequest, TransferLease = TransferLease::No);
    bool stop_request(Badge<Request>, Request&, StopReason);
    void release_request_transfer_lease(Badge<Request>, Request&, RequestTransferLeaseKey);
    void release_request_transfer_lease(RequestTransferLeaseKey);
    void ensure_connection(URL::URL const&, RequestServer::CacheLevel);
    // Calls back with no addresses when the lookup fails or a proxy is configured.
    // Looks up the addresses of the host, and the name that its aliases lead to, which is the host itself without any.
    enum class HostCacheUse : u8 {
        Normal,
        // Answers only from what the resolver remembers.
        Only,
        // Looks up again past what the resolver remembers.
        Bypass,
    };
    void probe_host(ByteString const& host, Function<void(Vector<ByteString>, ByteString)> on_resolved);
    void resolve_host(ByteString const& host, HostCacheUse, Function<void(Vector<ByteString> addresses, ByteString canonical_name)> on_resolved);
    // Answers each host lookup that waits for an answer with no addresses, as for a client that is being replaced.
    void fail_host_lookups();
    void look_up_known_hsts_host(String const& host, Function<void(bool is_known)> on_answer);

    void look_up_authentication_entry(URL::URL const&, Optional<HTTP::NetworkIsolationKey> const&, ByteString const& realm, Function<void(Optional<u64> entry_id)> on_answer);
    // Returns steps that close the prompt, after which the given steps do not run.
    Function<void()> prompt_for_credentials(URL::URL const&, Optional<HTTP::NetworkIsolationKey> const&, ByteString const& realm, u64 page_id, Function<void(Optional<u64> entry_id)> on_complete);
    void store_url_credentials(URL::URL const&, Optional<HTTP::NetworkIsolationKey> const&, ByteString const& realm);
    int request_server_client_id() const { return m_request_server_client_id; }

    RefPtr<WebSocket> websocket_connect(URL::URL const&, Optional<HTTP::NetworkIsolationKey> const&, ByteString const& origin, Vector<ByteString> const& protocols, Vector<ByteString> const& extensions, HTTP::HeaderList const& request_headers, u64 originating_page_id, HTTP::Cookie::SameSiteContext, HTTP::Cookie::IncludeCredentials = HTTP::Cookie::IncludeCredentials::Yes, StringView web_request_type = {}, Optional<URL::URL> web_request_document_url = {}, Optional<u64> web_request_document_namespace_id = {}, Optional<u64> web_request_document_local_id = {});

    // Has every WebSocket close, and hands what they still have to send over to RequestServer. That's on its way when
    // this returns, so the client can go away then, and so can the process. This is only for a client that is about to.
    // It only waits, until the deadline at most, if RequestServer is behind with reading what this client sent.
    void finish_websockets(MonotonicTime deadline);
    // How many clients of this process, on any thread, have WebSockets that didn't finish yet.
    static size_t count_with_unfinished_websockets();

    // Stores the data in the HTTP cache, and returns it mapped read-only from the cache's file, or nothing when it wasn't stored.

    Function<void()> on_request_server_died;

private:
    virtual void die() override;

    void update_count_with_unfinished_websockets();

    // RequestServer has no room for more than this from the WebSockets of a client that finishes.
    // NB: These must match MAXIMUM_FINISHING_WEBSOCKET_SIZE_PER_TOP_LEVEL_SITE and _PER_SITE there.
    static constexpr u64 MAXIMUM_FINISHING_WEBSOCKET_SIZE = 64 * MiB;
    static constexpr u64 MAXIMUM_FINISHING_WEBSOCKET_SIZE_PER_FRAME_SITE = 32 * MiB;

    virtual void request_requires_network(u64 request_id) override;
    virtual void request_upload_progress(u64 request_id, u64 bytes_sent) override;
    virtual void request_started(u64 request_id, IPC::File) override;
    virtual void request_body_file_available(u64 request_id, IPC::File, u64 offset, u64 size) override;
    virtual void request_cached_body_file_available(u64 request_id, IPC::File, u64 offset, u64 size) override;
    virtual void request_finished(u64 request_id, u64, RequestTimingInfo, Optional<NetworkError>) override;
    virtual void headers_became_available(u64 request_id, URL::URL, Vector<HTTP::Header>, Optional<u32>, Optional<String>, CacheState, ByteString http_version) override;
    virtual void request_transferred(u64 request_id) override;
    virtual void host_resolved(u64 lookup_id, Vector<ByteString> addresses, ByteString canonical_name) override;
    virtual void looked_up_known_hsts_host(u64 lookup_id, bool is_known) override;
    virtual void looked_up_authentication_entry(u64 lookup_id, Optional<u64> entry_id) override;
    virtual void prompted_for_credentials(u64 prompt_id, Optional<u64> entry_id) override;

    virtual void websocket_connected(u64 websocket_id) override;
    virtual void websocket_received(u64 websocket_id, bool, ByteBuffer) override;
    virtual void websocket_received_shared(u64 websocket_id, bool, Core::AnonymousBuffer) override;
    virtual void websocket_transmitted(u64 websocket_id, u64 message_byte_count, u64 fragment_count) override;
    virtual void websocket_errored(u64 websocket_id, i32) override;
    virtual void websocket_closed(u64 websocket_id, u16, ByteString, bool) override;
    virtual void websocket_ready_state_changed(u64 websocket_id, u32 ready_state) override;
    virtual void websocket_subprotocol(u64 websocket_id, ByteString subprotocol) override;

    HashMap<u64, RefPtr<Request>> m_requests;
    u64 m_next_request_id { 0 };
    int m_request_server_client_id { -1 };

    HashMap<u64, NonnullRefPtr<WebSocket>> m_websockets;
    bool m_has_finished_websockets { false };
    bool m_counts_as_having_unfinished_websockets { false };
    u64 m_next_websocket_id { 0 };

    HashMap<u64, Function<void(Vector<ByteString>, ByteString)>> m_host_lookups;
    u64 m_next_host_lookup_id { 0 };

    HashMap<u64, Function<void(bool)>> m_known_hsts_host_lookups;
    u64 m_next_known_hsts_host_lookup_id { 0 };
    HashMap<u64, Function<void(Optional<u64>)>> m_authentication_entry_lookups;
    u64 m_next_authentication_entry_lookup_id { 0 };
    HashMap<u64, Function<void(Optional<u64>)>> m_prompts_for_credentials;
    u64 m_next_prompt_for_credentials_id { 0 };
};

}
