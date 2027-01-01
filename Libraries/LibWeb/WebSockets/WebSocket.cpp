/*
 * Copyright (c) 2021-2022, Dex♪ <dexes.ttp@gmail.com>
 * Copyright (c) 2023, Kenneth Myhra <kennethmyhra@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibFetch/ContentSecurityPolicy/FetchIntegration.h>
#include <LibFetch/Fetch/Fetching/RequestHeaders.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Requests.h>
#include <LibFetch/Fetch/Infrastructure/NetworkPartitionKey.h>
#include <LibFetch/Fetch/Infrastructure/PortBlocking.h>
#include <LibFetch/Loader/LoaderConfig.h>
#include <LibFetch/MixedContent/AbstractOperations.h>
#include <LibFetch/UpgradeInsecureRequests/AbstractOperations.h>
#include <LibGC/Heap.h>
#include <LibGC/WeakInlines.h>
#include <LibRequests/RequestClient.h>
#include <LibRequests/WebSocket.h>
#include <LibURL/Origin.h>
#include <LibURL/URL.h>
#include <LibWeb/ContentSecurityPolicy/BlockingAlgorithms.h>
#include <LibWeb/Fetch/Fetching/ClientContextSnapshots.h>
#include <LibWeb/Fetch/Fetching/Fetching.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/Loader/ResourceLoader.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/Platform/EventLoopPlugin.h>
#include <LibWebCommon/HTML/PolicyContainers.h>
#include <LibWebSocket/WebSocket.h>

namespace Web::WebSockets {

// https://websockets.spec.whatwg.org/#websocket
// The state and the algorithms of a WebSocket are in Rust, in Bindings/Rust/src/web_sockets/web_socket.rs. This cell
// holds its connection to the RequestServer, which the WebSocket keeps, and which keeps the WebSocket in turn. It tells
// the WebSocket what the protocol reports for as long as it lives.
class WebSocketConnection final : public GC::Cell {
    GC_CELL(WebSocketConnection, GC::Cell);
    GC_DECLARE_ALLOCATOR(WebSocketConnection);

public:
    explicit WebSocketConnection(GC::Ref<GC::Cell> web_socket)
        : m_web_socket(web_socket)
    {
    }

    void establish(URL::URL const& url_record, Vector<Utf16String> protocols, HTML::EnvironmentSettingsObject& client);
    void fail_to_connect();

    bool has_websocket() const { return m_websocket; }
    Requests::WebSocket& websocket() { return *m_websocket; }

    void close(u16 code, ByteString reason)
    {
        m_close_requested = true;
        if (m_websocket)
            m_websocket->close(code, move(reason));
        else
            fail_to_connect();
    }

private:
    virtual void visit_edges(Cell::Visitor&) override;
    virtual void finalize() override;

    ErrorOr<void> establish_web_socket_connection(URL::URL const& url_record, Vector<Utf16String> const& protocols, HTML::EnvironmentSettingsObject& client);
    ErrorOr<void> connect(NonnullRefPtr<Fetch::Infrastructure::Request> const&, Vector<Utf16String> const& protocols, HTML::EnvironmentSettingsObject& client, NonnullRefPtr<LoaderConfigSnapshot const> const&);
    void connect_through(Requests::RequestClient&, URL::URL const& connection_url, Optional<HTTP::NetworkIsolationKey> const&, ByteString const& origin_string, Vector<ByteString> const& protocols, Fetch::Infrastructure::Request const&, HTML::EnvironmentSettingsObject& client);

    GC::Ref<GC::Cell> m_web_socket;
    RefPtr<Requests::WebSocket> m_websocket;
    bool m_close_requested { false };
    bool m_failed_to_connect { false };
};

GC_DEFINE_ALLOCATOR(WebSocketConnection);

// Whether C++ may connect a WebSocket to the RequestServer, see MayConnect in Bindings/Rust/src/web_sockets/web_socket.rs.
enum class MayConnect : u8 {
    Yes,
    ClosedBeforeConnecting,
    Disappeared,
};

extern "C" {

// Defined in Bindings/Rust/src/web_sockets/web_socket.rs.
MayConnect web_web_socket_may_connect(void* web_socket);
void web_web_socket_on_open(void* web_socket);
void web_web_socket_on_message(void* web_socket, ReadonlyBytes message, bool is_text);
void web_web_socket_on_message_bytes_transmitted(void* web_socket, u64 byte_count);
void web_web_socket_on_closing_handshake_started(void* web_socket);
void web_web_socket_on_error(void* web_socket);
void web_web_socket_on_close(void* web_socket, u16 code, size_t reason, bool was_clean);

// Called by Bindings/Rust/src/web_sockets/web_socket.rs.
void* web_web_socket_create_connection(void* web_socket);
void web_web_socket_establish_connection(void* connection, HTML::EnvironmentSettingsObject* settings, URL::FFI::RustUrl const* url, ReadonlyBytes protocols);
bool web_web_socket_has_connection(void* connection);
size_t web_web_socket_subprotocol_in_use(void* connection);
void web_web_socket_close(void* connection, u16 code, ReadonlyBytes reason);
void web_web_socket_send(void* connection, ReadonlyBytes bytes, bool is_text);
}

static WebSocketConnection& connection_from_abi(void* connection)
{
    return *static_cast<WebSocketConnection*>(static_cast<GC::Cell*>(connection));
}

void* web_web_socket_create_connection(void* web_socket)
{
    return static_cast<GC::Cell*>(GC::Heap::the().allocate<WebSocketConnection>(*static_cast<GC::Cell*>(web_socket)).ptr());
}

void web_web_socket_establish_connection(void* connection, HTML::EnvironmentSettingsObject* settings, URL::FFI::RustUrl const* url, ReadonlyBytes protocol_bytes)
{
    URL::URL url_record;
    url_record.set_from_rust(*url);

    Vector<Utf16String> protocols;
    StringView { protocol_bytes }.for_each_split_view(' ', SplitBehavior::Nothing, [&](StringView protocol) {
        protocols.append(Utf16String::from_utf8(protocol));
    });

    connection_from_abi(connection).establish(url_record, move(protocols), *settings);
}

bool web_web_socket_has_connection(void* connection)
{
    return connection_from_abi(connection).has_websocket();
}

size_t web_web_socket_subprotocol_in_use(void* connection)
{
    auto subprotocol = connection_from_abi(connection).websocket().subprotocol_in_use();
    return Utf16String::from_utf8(StringView { subprotocol.bytes() }).into_raw();
}

void web_web_socket_close(void* connection, u16 code, ReadonlyBytes reason)
{
    connection_from_abi(connection).close(code, ByteString { reason });
}

void web_web_socket_send(void* connection, ReadonlyBytes bytes, bool is_text)
{
    auto& websocket = connection_from_abi(connection).websocket();
    if (is_text)
        websocket.send(StringView { bytes });
    else
        websocket.send(bytes, false);
}

void WebSocketConnection::visit_edges(Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(m_web_socket);
}

// https://html.spec.whatwg.org/multipage/server-sent-events.html#garbage-collection
void WebSocketConnection::finalize()
{
    Base::finalize();

    // If a WebSocket object is garbage collected while its connection is still open, the user agent must start the
    // WebSocket closing handshake, with no status code for the Close message. [WSP]
    // NB: The WebSocket dies with this cell, so the state of the connection says whether it is still open.
    if (!m_websocket || m_close_requested)
        return;
    auto ready_state = m_websocket->ready_state();
    if (ready_state != Requests::WebSocket::ReadyState::Closing && ready_state != Requests::WebSocket::ReadyState::Closed) {
        // FIXME: LibProtocol does not yet support sending empty Close messages, so we use default values for now
        m_websocket->close(1000);
    }
}

// https://websockets.spec.whatwg.org/#dom-websocket-websocket
void WebSocketConnection::establish(URL::URL const& url_record, Vector<Utf16String> protocols, HTML::EnvironmentSettingsObject& client)
{
    // 12. Run this step in parallel:
    Platform::EventLoopPlugin::the().deferred_invoke(GC::create_function(GC::Heap::the(), GC::captures(GC::Ref { *this }, url_record, move(protocols), GC::Ref { client }), [](auto& connection, auto& url_record, auto& protocols, auto& client) {
        // 1. Establish a WebSocket connection given urlRecord, protocols, and client. [FETCH]
        // AD-HOC: We don't yet implement this method to spec, so it's possible for the connection to fail before we
        //         make a Requests::WebSocket. If so, we need to manually error and close it.
        if (connection->establish_web_socket_connection(url_record, protocols, *client).is_error())
            connection->fail_to_connect();
    }));
}

ErrorOr<void> WebSocketConnection::establish_web_socket_connection(URL::URL const& url_record, Vector<Utf16String> const& protocols, HTML::EnvironmentSettingsObject& client)
{
    // 1. Let requestURL be a copy of url, with its scheme set to "http", if url's scheme is "ws"; otherwise to "https".
    auto request_url = url_record;
    request_url.set_scheme(url_record.scheme() == "ws"sv ? "http"sv : "https"sv);

    // 2. Let request be a new request, whose URL is requestURL, client is client, service-workers mode is "none",
    //    referrer is "no-referrer", mode is "websocket", credentials mode is "include", cache mode is "no-store", and
    //    redirect mode is "error".
    auto request = Fetch::Infrastructure::Request::create();
    request->set_url(move(request_url));
    request->set_client(client.address());
    request->set_service_workers_mode(Fetch::Infrastructure::Request::ServiceWorkersMode::None);
    request->set_referrer(Fetch::Infrastructure::Request::Referrer::NoReferrer);
    request->set_mode(Fetch::Infrastructure::Request::Mode::WebSocket);
    request->set_credentials_mode(Fetch::Infrastructure::Request::CredentialsMode::Include);
    request->set_cache_mode(HTTP::CacheMode::NoStore);
    request->set_redirect_mode(Fetch::Infrastructure::Request::RedirectMode::Error);

    // FIXME: Fetch request as per the remaining steps of https://websockets.spec.whatwg.org/#concept-websocket-establish
    // AD-HOC: Until the opening handshake goes through fetch, append `Accept-Language` and run the blocking checks
    //         and the HSTS upgrade of main fetch here.
    auto loader_config = current_loader_config();
    Fetch::Fetching::append_accept_language_header_if_missing(*request, loader_config->config);

    request->set_policy_container(client.policy_container()->clone());
    request->set_client_snapshot(Fetch::Fetching::snapshot_client_context(client));
    auto report_violation = ContentSecurityPolicy::violation_reporter_for_request(client, request);
    ContentSecurityPolicy::report_content_security_policy_violations_for_request(request, report_violation);
    UpgradeInsecureRequests::upgrade_request_to_a_potentially_trustworthy_url_if_appropriate(request);
    if (Fetch::Infrastructure::block_bad_port(request) == Fetch::Infrastructure::RequestOrResponseBlocking::Blocked
        || MixedContent::should_fetching_request_be_blocked_as_mixed_content(request) == Fetch::Infrastructure::RequestOrResponseBlocking::Blocked
        || ContentSecurityPolicy::should_request_be_blocked_by_content_security_policy(request, report_violation) == ContentSecurityPolicy::Directives::Directive::Result::Blocked) {
        return Error::from_string_literal("WebSocket connection was blocked");
    }

    auto host = Fetch::Fetching::host_to_match_against_known_hsts_hosts(request->current_url());
    if (!host.has_value())
        return connect(request, protocols, client, loader_config);
    if (ResourceLoader::is_preloaded_hsts_host(*host)) {
        Fetch::Fetching::upgrade_request_to_https(*request);
        return connect(request, protocols, client, loader_config);
    }

    auto network_isolation_key = Fetch::Fetching::determine_the_network_partition_key(client);
    ResourceLoader::the().look_up_known_hsts_host(network_isolation_key, *host, [connection = GC::make_root(*this), request, protocols, client = GC::make_root(client), loader_config](bool is_known_hsts_host) {
        if (is_known_hsts_host)
            Fetch::Fetching::upgrade_request_to_https(*request);
        if (connection->connect(request, protocols, *client, loader_config).is_error())
            connection->fail_to_connect();
    });
    return {};
}

ErrorOr<void> WebSocketConnection::connect(NonnullRefPtr<Fetch::Infrastructure::Request> const& request, Vector<Utf16String> const& protocols, HTML::EnvironmentSettingsObject& client, NonnullRefPtr<LoaderConfigSnapshot const> const& loader_config)
{
    auto may_connect = web_web_socket_may_connect(m_web_socket.ptr());
    if (may_connect == MayConnect::ClosedBeforeConnecting)
        return Error::from_string_literal("The WebSocket was closed before it connected");

    // AD-HOC: Connect to the URL that the request was upgraded to, if any, with its scheme mapped back to "ws" or
    //         "wss".
    auto connection_url = request->current_url();
    connection_url.set_scheme(connection_url.scheme() == "http"sv ? "ws"sv : "wss"sv);

    if (may_connect == MayConnect::Disappeared)
        return Error::from_string_literal("The document of the WebSocket was unloaded before it connected");

    auto origin_string = client.origin().serialize().to_byte_string();

    Vector<ByteString> protocol_byte_strings;
    for (auto const& protocol : protocols)
        TRY(protocol_byte_strings.try_append(protocol.to_utf8().to_byte_string()));

    auto user_agent = Fetch::Infrastructure::default_user_agent_value(loader_config->config, request);
    request->header_list()->append({ "User-Agent"sv, user_agent.to_byte_string() });

    if (ResourceLoader::proxy_autoconfig_url().has_value()) {
        dbgln("FIXME: Evaluate the PAC file to find the proxy for {}; failing the WebSocket connection", connection_url);
        return Error::from_string_literal("PAC proxy configurations are not supported");
    }

    auto network_isolation_key = Fetch::Fetching::determine_the_network_partition_key(client);
    ResourceLoader::the().with_request_client(network_isolation_key, [connection = GC::make_root(*this), connection_url, network_isolation_key, origin_string, protocol_byte_strings = move(protocol_byte_strings), request, client = GC::make_root(client)](auto request_client) {
        // NB: The WebSocket may have been closed, or its document unloaded, while this waited.
        if (!request_client || web_web_socket_may_connect(connection->m_web_socket.ptr()) != MayConnect::Yes) {
            connection->fail_to_connect();
            return;
        }
        connection->connect_through(*request_client, connection_url, network_isolation_key, origin_string, protocol_byte_strings, *request, *client);
    });
    return {};
}

void WebSocketConnection::connect_through(Requests::RequestClient& request_client, URL::URL const& connection_url, Optional<HTTP::NetworkIsolationKey> const& network_isolation_key, ByteString const& origin_string, Vector<ByteString> const& protocols, Fetch::Infrastructure::Request const& request, HTML::EnvironmentSettingsObject& client)
{
    // NB: As for its requests, a worker's page has no top-level traversable or browser page ID.
    auto& page = client.page();
    auto originating_page_id = page.has_top_level_traversable() ? page.client().id().value() : 0;

    // NB: The webRequest listeners of extensions see the connection as a request of the document that opens it.
    auto client_context = Fetch::Fetching::snapshot_client_context(client);
    auto document_id = client_context->document_id;
    m_websocket = request_client.websocket_connect(connection_url, network_isolation_key, origin_string, protocols, {}, *request.header_list(), originating_page_id, { .status = request.same_site_status(), .is_safe_method = true }, HTTP::Cookie::IncludeCredentials::Yes, "websocket"sv, client_context->content_blocker_source_url, document_id.map([](auto id) { return id.namespace_id; }), document_id.map([](auto id) { return id.local_id; }));

    m_websocket->on_open = GC::weak_callback(*this, [](auto& self) {
        web_web_socket_on_open(self.m_web_socket.ptr());
    });
    m_websocket->on_message = GC::weak_callback(*this, [](auto& self, auto message) {
        web_web_socket_on_message(self.m_web_socket.ptr(), message.data, message.is_text);
    });
    m_websocket->on_message_bytes_transmitted = GC::weak_callback(*this, [](auto& self, u64 byte_count) {
        web_web_socket_on_message_bytes_transmitted(self.m_web_socket.ptr(), byte_count);
    });
    m_websocket->on_close = GC::weak_callback(*this, [](auto& self, auto code, auto reason, bool was_clean) {
        web_web_socket_on_close(self.m_web_socket.ptr(), code, Utf16String::from_utf8(StringView { reason.bytes() }).into_raw(), was_clean);
    });
    m_websocket->on_error = GC::weak_callback(*this, [](auto& self, auto) {
        web_web_socket_on_error(self.m_web_socket.ptr());
    });
    m_websocket->on_ready_state_change = GC::weak_callback(*this, [](auto& self) {
        if (self.m_websocket->ready_state() == Requests::WebSocket::ReadyState::Closing)
            web_web_socket_on_closing_handshake_started(self.m_web_socket.ptr());
    });
}

void WebSocketConnection::fail_to_connect()
{
    if (exchange(m_failed_to_connect, true))
        return;
    web_web_socket_on_error(m_web_socket.ptr());
    web_web_socket_on_close(m_web_socket.ptr(), to_underlying(::WebSocket::CloseStatusCode::AbnormalClosure), Utf16String {}.into_raw(), false);
}

}
