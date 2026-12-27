/*
 * Copyright (c) 2018-2020, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Atomic.h>
#include <LibCore/EventLoop.h>
#include <LibCore/Promise.h>
#include <LibRequests/Request.h>
#include <LibRequests/RequestClient.h>

namespace Requests {

static Atomic<size_t> s_count_with_unfinished_websockets { 0 };

RequestClient::RequestClient(NonnullOwnPtr<IPC::Transport> transport)
    : IPC::ConnectionToServer<RequestClientEndpoint, RequestServerEndpoint>(*this, move(transport))
{
    m_request_server_client_id = send_sync<Messages::RequestServer::GetClientId>()->client_id();
}

RequestClient::RequestClient(NonnullOwnPtr<IPC::Transport> transport, int client_id)
    : IPC::ConnectionToServer<RequestClientEndpoint, RequestServerEndpoint>(*this, move(transport))
    , m_request_server_client_id(client_id)
{
}

RequestClient::~RequestClient()
{
    if (m_counts_as_having_unfinished_websockets)
        --s_count_with_unfinished_websockets;
}

void RequestClient::die()
{
    auto requests = move(m_requests);
    for (auto& [id, request] : requests) {
        if (request)
            request->did_finish({}, {}, {}, NetworkError::RequestServerDied);
    }

    auto websockets = move(m_websockets);

    m_websockets.clear();
    update_count_with_unfinished_websockets();

    fail_host_lookups();

    auto authentication_entry_lookups = move(m_authentication_entry_lookups);
    for (auto& [id, on_answer] : authentication_entry_lookups)
        on_answer({});
    auto prompts_for_credentials = move(m_prompts_for_credentials);
    for (auto& [id, on_complete] : prompts_for_credentials)
        on_complete({});

    for (auto& [id, websocket] : websockets) {
        auto ready_state = websocket->ready_state();
        websocket->detach_from_client({});
        websocket->set_ready_state(WebSocket::ReadyState::Closed);

        auto error = ready_state == WebSocket::ReadyState::Connecting
            ? WebSocket::Error::CouldNotEstablishConnection
            : WebSocket::Error::ServerClosedSocket;
        websocket->did_error({}, to_underlying(error));
        websocket->did_close({}, to_underlying(::WebSocket::CloseStatusCode::AbnormalClosure), {}, false);
    }

    if (auto request_server_died_callback = move(on_request_server_died)) {
        Core::deferred_invoke([request_server_died_callback = move(request_server_died_callback)]() mutable {
            request_server_died_callback();
        });
    }

    if (!m_known_hsts_host_lookups.is_empty()) {
        Core::deferred_invoke([known_hsts_host_lookups = move(m_known_hsts_host_lookups)]() mutable {
            for (auto& [id, on_answer] : known_hsts_host_lookups)
                on_answer(true);
        });
    }

    if (!m_authentication_entry_lookups.is_empty()) {
        Core::deferred_invoke([authentication_entry_lookups = move(m_authentication_entry_lookups)]() mutable {
            for (auto& [id, on_answer] : authentication_entry_lookups)
                on_answer({});
        });
    }
}

RefPtr<Request> RequestClient::start_request(ByteString const& method, URL::URL const& url, HTTP::Cookie::SameSiteContext same_site_context, Optional<HTTP::HeaderList const&> request_headers, ReadonlyBytes request_body, HTTP::CacheMode cache_mode, HTTP::Cookie::IncludeCredentials include_credentials, TransferLease transfer_lease, Optional<u32> address_selection_hint, CacheMissNotification cache_miss_notification, u64 originating_page_id, Optional<HTTP::NetworkIsolationKey> network_isolation_key, StringView web_request_type, Optional<URL::URL> web_request_document_url, Optional<u64> web_request_document_namespace_id, Optional<u64> web_request_document_local_id, u64 web_request_chain_id, bool allows_http_authentication, Optional<u64> authentication_entry_id)
{
    auto request_id = m_next_request_id++;
    auto headers = request_headers.map([](auto const& headers) { return headers.headers().span(); }).value_or({});

    auto transfer_lease_key = transfer_lease == TransferLease::Yes
        ? Optional<RequestTransferLeaseKey> { { m_request_server_client_id, request_id } }
        : Optional<RequestTransferLeaseKey> {};
    IPCProxy::async_start_request(request_id, method, url, headers, request_body, cache_mode, move(network_isolation_key), include_credentials, transfer_lease_key.has_value(), address_selection_hint, cache_miss_notification == CacheMissNotification::Yes, originating_page_id, same_site_context, web_request_type, move(web_request_document_url), web_request_document_namespace_id, web_request_document_local_id, web_request_chain_id, allows_http_authentication, authentication_entry_id);
    auto request = Request::create_from_id({}, *this, request_id, move(transfer_lease_key));
    m_requests.set(request_id, request);
    return request;
}

RefPtr<Request> RequestClient::adopt_request(int source_client_id, u64 source_request_id, TransferLease transfer_lease, Optional<int> owner_client_id)
{
    auto request_id = m_next_request_id++;

    auto transfer_lease_key = transfer_lease == TransferLease::Yes
        ? Optional<RequestTransferLeaseKey> { { source_client_id, source_request_id } }
        : Optional<RequestTransferLeaseKey> {};
    IPCProxy::async_adopt_request(source_client_id, source_request_id, request_id, transfer_lease_key.has_value(), owner_client_id);
    auto request = Request::create_from_id({}, *this, request_id, move(transfer_lease_key));
    m_requests.set(request_id, request);
    return request;
}

ErrorOr<ExportedRequest> RequestClient::export_request(Request& request)
{
    auto exported = IPCProxy::export_request(request.id());
    if (!exported.has_value())
        return Error::from_string_literal("RequestServer refused to export the request");
    m_requests.remove(request.id());
    return exported.release_value();
}

RefPtr<Request> RequestClient::import_request(ExportedRequest exported, TransferLease transfer_lease)
{
    auto request_id = m_next_request_id++;

    auto transfer_lease_key = transfer_lease == TransferLease::Yes
        ? Optional<RequestTransferLeaseKey> { { m_request_server_client_id, request_id } }
        : Optional<RequestTransferLeaseKey> {};
    IPCProxy::async_import_request(request_id, move(exported), transfer_lease_key.has_value());
    auto request = Request::create_from_id({}, *this, request_id, move(transfer_lease_key));
    m_requests.set(request_id, request);
    return request;
}

bool RequestClient::stop_request(Badge<Request>, Request& request, StopReason reason)
{
    auto stopped_request = m_requests.take(request.id());
    if (!stopped_request.has_value())
        return false;

    // This is sent asynchronously so that stopping a request whose RequestServer connection has been lost does not
    // crash on a synchronous send to a dead connection.
    async_stop_request(request.id(), reason == StopReason::RedirectIsFollowed);
    return true;
}

void RequestClient::release_request_transfer_lease(Badge<Request>, Request& request, RequestTransferLeaseKey transfer_lease)
{
    release_request_transfer_lease(transfer_lease);

    // A request that has finished stays registered only for the sake of its lease — so it goes along with the lease.
    if (request.is_finished())
        m_requests.remove(request.id());
}

void RequestClient::release_request_transfer_lease(RequestTransferLeaseKey transfer_lease)
{
    async_release_request_transfer_lease(transfer_lease.source_client_id, transfer_lease.source_request_id);
}

void RequestClient::ensure_connection(URL::URL const& url, RequestServer::CacheLevel cache_level)
{
    auto request_id = m_next_request_id++;
    async_ensure_connection(request_id, url, cache_level);
}

void RequestClient::resolve_host(ByteString const& host, HostCacheUse cache_use, Function<void(Vector<ByteString>, ByteString)> on_resolved)
{
    auto lookup_id = m_next_host_lookup_id++;
    m_host_lookups.set(lookup_id, move(on_resolved));
    async_resolve_host(lookup_id, host, cache_use == HostCacheUse::Only, cache_use == HostCacheUse::Bypass);
}

void RequestClient::probe_host(ByteString const& host, Function<void(Vector<ByteString>, ByteString)> on_resolved)
{
    auto lookup_id = m_next_host_lookup_id++;
    m_host_lookups.set(lookup_id, move(on_resolved));
    async_probe_host(lookup_id, host);
}

void RequestClient::fail_host_lookups()
{
    auto host_lookups = move(m_host_lookups);
    for (auto& [id, on_resolved] : host_lookups)
        on_resolved({}, {});
}

void RequestClient::host_resolved(u64 lookup_id, Vector<ByteString> addresses, ByteString canonical_name)
{
    if (auto on_resolved = m_host_lookups.take(lookup_id); on_resolved.has_value())
        (*on_resolved)(move(addresses), move(canonical_name));
}

void RequestClient::look_up_known_hsts_host(String const& host, Function<void(bool is_known)> on_answer)
{
    if (!is_open()) {
        Core::deferred_invoke([on_answer = move(on_answer)] { on_answer(true); });
        return;
    }

    auto lookup_id = m_next_known_hsts_host_lookup_id++;
    m_known_hsts_host_lookups.set(lookup_id, move(on_answer));
    async_look_up_known_hsts_host(lookup_id, host);
}

void RequestClient::looked_up_known_hsts_host(u64 lookup_id, bool is_known)
{
    if (auto on_answer = m_known_hsts_host_lookups.take(lookup_id); on_answer.has_value())
        (*on_answer)(is_known);
}

void RequestClient::look_up_authentication_entry(URL::URL const& url, Optional<HTTP::NetworkIsolationKey> const& network_isolation_key, ByteString const& realm, Function<void(Optional<u64> entry_id)> on_answer)
{
    if (!is_open()) {
        Core::deferred_invoke([on_answer = move(on_answer)] { on_answer({}); });
        return;
    }

    auto lookup_id = m_next_authentication_entry_lookup_id++;
    m_authentication_entry_lookups.set(lookup_id, move(on_answer));
    async_look_up_authentication_entry(lookup_id, url, network_isolation_key, realm);
}

void RequestClient::looked_up_authentication_entry(u64 lookup_id, Optional<u64> entry_id)
{
    if (auto on_answer = m_authentication_entry_lookups.take(lookup_id); on_answer.has_value())
        (*on_answer)(entry_id);
}

Function<void()> RequestClient::prompt_for_credentials(URL::URL const& url, Optional<HTTP::NetworkIsolationKey> const& network_isolation_key, ByteString const& realm, u64 page_id, Function<void(Optional<u64> entry_id)> on_complete)
{
    auto prompt_id = m_next_prompt_for_credentials_id++;
    m_prompts_for_credentials.set(prompt_id, move(on_complete));
    if (is_open()) {
        async_prompt_for_credentials(prompt_id, page_id, url, network_isolation_key, realm);
    } else {
        Core::deferred_invoke([self = NonnullRefPtr { *this }, prompt_id] {
            self->prompted_for_credentials(prompt_id, {});
        });
    }

    return [weak_this = make_weak_ptr<RequestClient>(), prompt_id] {
        auto self = weak_this.strong_ref();
        if (self && self->m_prompts_for_credentials.remove(prompt_id) && self->is_open())
            self->async_close_prompt_for_credentials(prompt_id);
    };
}

void RequestClient::prompted_for_credentials(u64 prompt_id, Optional<u64> entry_id)
{
    if (auto on_complete = m_prompts_for_credentials.take(prompt_id); on_complete.has_value())
        (*on_complete)(entry_id);
}

void RequestClient::store_url_credentials(URL::URL const& url, Optional<HTTP::NetworkIsolationKey> const& network_isolation_key, ByteString const& realm)
{
    if (is_open())
        async_store_url_credentials(url, network_isolation_key, realm);
}

void RequestClient::request_requires_network(u64 request_id)
{
    RefPtr<Request> request = m_requests.get(request_id).value_or(nullptr);
    if (request && request->on_requires_network)
        request->on_requires_network();
}

void RequestClient::request_upload_progress(u64 request_id, u64 bytes_sent)
{
    RefPtr<Request> request = m_requests.get(request_id).value_or(nullptr);
    if (request && request->on_upload_progress)
        request->on_upload_progress(bytes_sent);
}

// NB: RequestServer may send a message for a request that this client already let go of, as when it stops a request
//     while the message is on its way. Only an ID that this client never gave out is worth a warning.
static bool is_unknown_request_id(u64 request_id, u64 next_request_id)
{
    return request_id >= next_request_id;
}

void RequestClient::request_started(u64 request_id, IPC::File response_file)
{
    auto request = m_requests.get(request_id);
    if (!request.has_value()) {
        if (is_unknown_request_id(request_id, m_next_request_id))
            warnln("Received response for non-existent request {}", request_id);
        return;
    }

    request.value()->set_response_pipe({}, move(response_file));
}

void RequestClient::request_body_file_available(u64 request_id, IPC::File response_file, u64 offset, u64 size)
{
    auto request = m_requests.get(request_id);
    if (!request.has_value()) {
        if (is_unknown_request_id(request_id, m_next_request_id))
            warnln("Received response body file for non-existent request {}", request_id);
        return;
    }

    request.value()->set_request_body_file({}, response_file.take_handle(), offset, size);
}

void RequestClient::request_cached_body_file_available(u64 request_id, IPC::File response_file, u64 offset, u64 size)
{
    auto request = m_requests.get(request_id);
    if (!request.has_value()) {
        if (is_unknown_request_id(request_id, m_next_request_id))
            warnln("Received cached response body file for non-existent request {}", request_id);
        return;
    }

    request.value()->set_request_cached_body_file({}, response_file.take_handle(), offset, size);
}

void RequestClient::request_finished(u64 request_id, u64 total_size, RequestTimingInfo timing_info, Optional<NetworkError> network_error)
{
    RefPtr<Request> request = m_requests.get(request_id).value_or(nullptr);
    if (!request)
        return;

    request->did_finish({}, total_size, timing_info, network_error);

    // A leased request stays registered after it finishes — just as RequestServer keeps a leased request alive after
    // completion: Another client may still adopt it — and the request_transferred that follows has to find the request
    // here to tear it down. It's unregistered when it's transferred, when its lease is released, or when it's stopped.
    // Gecko and WebKit work the same way: The process a navigation response is taken away from keeps its state for the
    // request until the one notification telling it to let go — and nothing tears it down before that notification.
    if (!request->has_transfer_lease())
        m_requests.remove(request_id);
}

void RequestClient::headers_became_available(u64 request_id, URL::URL url, Vector<HTTP::Header> response_headers, Optional<u32> status_code, Optional<String> reason_phrase, CacheState cache_state, ByteString http_version)
{
    RefPtr<Request> request = m_requests.get(request_id).value_or(nullptr);
    if (request)
        request->did_receive_headers({}, move(url), HTTP::HeaderList::create(move(response_headers)), status_code, reason_phrase, cache_state, move(http_version));
    else if (is_unknown_request_id(request_id, m_next_request_id))
        warnln("Received headers for non-existent request {}", request_id);
}

void RequestClient::request_transferred(u64 request_id)
{
    auto request = m_requests.take(request_id);
    if (!request.has_value())
        return;

    (*request)->did_transfer({});
}

RefPtr<WebSocket> RequestClient::websocket_connect(URL::URL const& url, Optional<HTTP::NetworkIsolationKey> const& network_isolation_key, ByteString const& origin, Vector<ByteString> const& protocols, Vector<ByteString> const& extensions, HTTP::HeaderList const& request_headers, u64 originating_page_id, HTTP::Cookie::SameSiteContext same_site_context, HTTP::Cookie::IncludeCredentials include_credentials, StringView web_request_type, Optional<URL::URL> web_request_document_url, Optional<u64> web_request_document_namespace_id, Optional<u64> web_request_document_local_id)
{
    auto websocket_id = m_next_websocket_id++;
    IPCProxy::async_websocket_connect(websocket_id, url, network_isolation_key, origin, protocols, extensions, request_headers.headers(), originating_page_id, same_site_context, include_credentials, web_request_type, move(web_request_document_url), web_request_document_namespace_id, web_request_document_local_id);
    auto connection = WebSocket::create_from_id({}, *this, websocket_id, network_isolation_key.has_value() ? network_isolation_key->frame_site : Optional<Utf16String> {});
    m_websockets.set(websocket_id, connection);
    update_count_with_unfinished_websockets();
    return connection;
}

void RequestClient::finish_websockets(MonotonicTime deadline)
{
    if (m_websockets.is_empty())
        return;
    auto websockets = m_websockets;
    u64 total_size = 0;
    HashMap<Optional<Utf16String>, u64> sizes_of_frame_sites;
    for (auto& [id, websocket] : websockets) {
        auto size = websocket->finishing_size();
        auto& size_of_frame_site = sizes_of_frame_sites.ensure(websocket->frame_site());
        auto has_room = total_size + size <= MAXIMUM_FINISHING_WEBSOCKET_SIZE
            && size_of_frame_site + size <= MAXIMUM_FINISHING_WEBSOCKET_SIZE_PER_FRAME_SITE;
        if (has_room) {
            total_size += size;
            size_of_frame_site += size;
        }
        websocket->finish({}, has_room);
    }
    transport().flush(deadline);
    m_has_finished_websockets = true;
    update_count_with_unfinished_websockets();
}

size_t RequestClient::count_with_unfinished_websockets()
{
    return s_count_with_unfinished_websockets;
}

void RequestClient::update_count_with_unfinished_websockets()
{
    auto counts = !m_websockets.is_empty() && !m_has_finished_websockets;
    if (m_counts_as_having_unfinished_websockets == counts)
        return;
    m_counts_as_having_unfinished_websockets = counts;
    if (counts)
        ++s_count_with_unfinished_websockets;
    else
        --s_count_with_unfinished_websockets;
}

void RequestClient::websocket_connected(u64 websocket_id)
{
    if (auto connection = m_websockets.get(websocket_id); connection.has_value())
        (*connection)->did_open({});
}

void RequestClient::websocket_received(u64 websocket_id, bool is_text, ByteBuffer data)
{
    if (auto connection = m_websockets.get(websocket_id); connection.has_value())
        (*connection)->did_receive({}, move(data), is_text);
}

void RequestClient::websocket_transmitted(u64 websocket_id, u64 message_byte_count, u64 fragment_count)
{
    if (auto connection = m_websockets.get(websocket_id); connection.has_value())
        (*connection)->did_transmit({}, message_byte_count, fragment_count);
}

void RequestClient::websocket_received_shared(u64 websocket_id, bool is_text, Core::AnonymousBuffer data)
{
    auto connection = m_websockets.get(websocket_id);
    if (!connection.has_value())
        return;

    auto byte_buffer_or_error = ByteBuffer::copy(data.bytes());
    if (byte_buffer_or_error.is_error()) {
        // NB: A WebSocket can't skip a message — so, the connection closes with 1009 (message too big) instead. And the
        // Closing state keeps the messages that are already on their way here from reaching the page.
        dbgln("websocket_received_shared: failed to copy {} bytes from shared buffer: {}", data.size(), byte_buffer_or_error.error());
        (*connection)->set_ready_state(WebSocket::ReadyState::Closing);
        (*connection)->did_error({}, to_underlying(WebSocket::Error::ServerClosedSocket));
        (*connection)->close(1009, "Message too big");
        return;
    }
    (*connection)->did_receive({}, byte_buffer_or_error.release_value(), is_text);
}

void RequestClient::websocket_errored(u64 websocket_id, i32 message)
{
    if (auto connection = m_websockets.get(websocket_id); connection.has_value())
        (*connection)->did_error({}, message);
}

void RequestClient::websocket_closed(u64 websocket_id, u16 code, ByteString reason, bool clean)
{
    if (auto connection = m_websockets.take(websocket_id); connection.has_value()) {
        update_count_with_unfinished_websockets();
        (*connection)->set_ready_state(WebSocket::ReadyState::Closed);
        (*connection)->did_close({}, code, move(reason), clean);
    }
}

void RequestClient::websocket_ready_state_changed(u64 websocket_id, u32 ready_state)
{
    VERIFY(ready_state <= static_cast<u32>(WebSocket::ReadyState::Closed));

    if (auto connection = m_websockets.get(websocket_id); connection.has_value())
        (*connection)->set_ready_state(static_cast<WebSocket::ReadyState>(ready_state));
}

void RequestClient::websocket_subprotocol(u64 websocket_id, ByteString subprotocol)
{
    if (auto connection = m_websockets.get(websocket_id); connection.has_value()) {
        (*connection)->set_subprotocol_in_use(move(subprotocol));
    }
}

}
