/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ScopeGuard.h>
#include <LibCore/EventLoop.h>
#include <LibCore/Timer.h>
#include <LibHTTP/Cache/DiskCache.h>
#include <LibHTTP/NetworkIsolationKey.h>
#include <LibIPC/Transport.h>
#include <LibTest/TemporaryDirectory.h>
#include <LibTest/TestCase.h>
#include <LibURL/Parser.h>
#include <RequestServer/CURL.h>
#include <RequestServer/ConnectionFromClient.h>
#include <RequestServer/ControlConnectionFromClient.h>
#include <RequestServer/Resolver.h>
#include <RequestServer/ResourceSubstitutionMap.h>

namespace {

enum class Navigation {
    None,
    TopLevel,
    CrossSiteTopLevel,
    Subframe,
};

HTTP::NetworkIsolationKey key(StringView top_level_site, Optional<StringView> frame_site, Navigation navigation = Navigation::None)
{
    return HTTP::NetworkIsolationKey {
        .top_level_site = Utf16String::from_utf8(top_level_site),
        .frame_site = frame_site.map([](auto site) { return Utf16String::from_utf8(site); }),
        .is_subframe_document = navigation == Navigation::Subframe,
        .is_cross_site_main_frame_navigation = navigation == Navigation::CrossSiteTopLevel,
    };
}

enum class ConnectClient {
    No,
    Yes,
};

struct TestServer {
    explicit TestServer(ConnectClient connect = ConnectClient::Yes, RequestServer::SiteBinding site_binding = RequestServer::SiteBinding::Bound)
    {
        static bool libcurl_initialized = [] {
            MUST(RequestServer::initialize_libcurl());
            return true;
        }();
        (void)libcurl_initialized;

        static Test::TemporaryDirectory const cache_root { "TestSiteBinding"sv };
        disk_cache = MUST(HTTP::DiskCache::create(HTTP::DiskCache::Mode::Testing, cache_root.path()));

        auto control_pair = MUST(IPC::Transport::create_paired());
        control_remote_transport = MUST(control_pair.remote_handle.create_transport());
        control_connection = RequestServer::ControlConnectionFromClient::construct(
            move(control_pair.local), connections, request_transfer_leases, Optional<HTTP::DiskCache&> {});

        if (connect == ConnectClient::Yes)
            connect_client(site_binding);
    }

    void connect_client(RequestServer::SiteBinding site_binding = RequestServer::SiteBinding::Bound)
    {
        auto pair = MUST(IPC::Transport::create_paired());
        remote_transport = MUST(pair.remote_handle.create_transport());
        connection = RequestServer::ConnectionFromClient::construct(
            move(pair.local), RequestServer::IsPrivate::No, site_binding,
            connections, request_transfer_leases, *disk_cache);
    }

    ~TestServer()
    {
        if (connection && connection->is_open())
            connection->shutdown();
        if (control_connection->is_open())
            control_connection->shutdown();
    }

    void set_top_level_site(StringView top_level_site)
    {
        auto message = make<Messages::RequestServerControl::SetTopLevelSite>(Utf16String::from_utf8(top_level_site));
        VERIFY(!MUST(static_cast<RequestServerControlEndpoint::Stub&>(*control_connection).handle(move(message))));
    }

    void bind_to_site(StringView top_level_site, Optional<StringView> frame_site)
    {
        auto message = make<Messages::RequestServerControl::BindClientToSite>(
            connection->client_id(), Utf16String::from_utf8(top_level_site), frame_site.map([](auto site) { return Utf16String::from_utf8(site); }));
        auto response = MUST(static_cast<RequestServerControlEndpoint::Stub&>(*control_connection).handle(move(message)));
        VERIFY(response);
    }

    void start_request(u64 request_id, StringView url, HTTP::NetworkIsolationKey const& network_isolation_key)
    {
        auto message = make<Messages::RequestServer::StartRequest>(
            request_id, ByteString { "GET" }, URL::Parser::basic_parse(url).release_value(), Vector<HTTP::Header> {}, ByteBuffer {},
            HTTP::CacheMode::NoStore, network_isolation_key, HTTP::Cookie::IncludeCredentials::No, false, Optional<u32> {}, false, 0, HTTP::Cookie::SameSiteContext {});
        VERIFY(!MUST(static_cast<RequestServerEndpoint::Stub&>(*connection).handle(move(message))));
    }

    // Runs the event loop until RequestServer reports the request as finished, and returns its network error.
    Optional<Requests::NetworkError> wait_for_request_finished(u64 request_id)
    {
        // The client transport is not part of the event loop here, so keep the loop from sleeping until it has news.
        auto wake_timer = Core::Timer::create_repeating(AK::Duration::from_milliseconds(10), [] { });
        wake_timer->start();

        Optional<Optional<Requests::NetworkError>> network_error;
        event_loop.spin_until([&] {
            (void)remote_transport->read_as_many_messages_as_possible_without_blocking([&](auto&& raw_message) {
                auto message = MUST(RequestClientEndpoint::decode_message(raw_message.bytes.bytes(), raw_message.attachments));
                if (message->message_id() != Messages::RequestClient::RequestFinished::static_message_id())
                    return;
                auto& finished = static_cast<Messages::RequestClient::RequestFinished&>(*message);
                if (finished.request_id() == request_id)
                    network_error = finished.network_error();
            });
            return network_error.has_value();
        });
        return network_error.release_value();
    }

    Core::EventLoop event_loop;
    RequestServer::ConnectionFromClient::ConnectionMap connections;
    RequestServer::ConnectionFromClient::RequestTransferLeaseMap request_transfer_leases;
    Optional<HTTP::DiskCache> disk_cache;
    OwnPtr<IPC::Transport> control_remote_transport;
    RefPtr<RequestServer::ControlConnectionFromClient> control_connection;
    OwnPtr<IPC::Transport> remote_transport;
    RefPtr<RequestServer::ConnectionFromClient> connection;
};

}

TEST_CASE(bound_client_uses_only_the_network_isolation_keys_of_its_sites)
{
    TestServer server;
    u64 request_id = 0;

    // NB: Port 2 has no listener, so a request the client may make fails to connect, and one it may not make fails
    //     before that.
    auto can_use_key = [&](HTTP::NetworkIsolationKey const& network_isolation_key) {
        server.start_request(++request_id, "http://localhost:2/"sv, network_isolation_key);
        return server.wait_for_request_finished(request_id) == Requests::NetworkError::UnableToConnect;
    };

    EXPECT(!can_use_key(key("https://a.example"sv, "https://a.example"sv)));

    server.bind_to_site("https://a.example"sv, "https://a.example"sv);
    EXPECT(can_use_key(key("https://a.example"sv, "https://a.example"sv)));

    // Neither another top-level site nor another frame site under the bound one is reachable.
    EXPECT(!can_use_key(key("https://b.example"sv, "https://b.example"sv)));
    EXPECT(!can_use_key(key("https://b.example"sv, "https://a.example"sv)));
    EXPECT(!can_use_key(key("https://a.example"sv, "https://b.example"sv)));

    server.bind_to_site("https://a.example"sv, "https://b.example"sv);
    EXPECT(can_use_key(key("https://a.example"sv, "https://b.example"sv)));
}

TEST_CASE(bound_client_requests_only_for_its_sites)
{
    TestServer server;
    server.bind_to_site("http://localhost"sv, "http://localhost"sv);

    // NB: Port 2 has no listener. Port 1 would fail the bad-port check before reaching the network.
    server.start_request(1, "http://localhost:2/"sv, key("http://localhost"sv, "http://localhost"sv));
    EXPECT(server.wait_for_request_finished(1) == Requests::NetworkError::UnableToConnect);

    // A subresource request for a site the client is not bound to is refused.
    server.start_request(2, "http://localhost:2/"sv, key("https://b.example"sv, "https://c.example"sv));
    EXPECT(server.wait_for_request_finished(2) == Requests::NetworkError::Unknown);

    // A cross-site navigation request may be made for the site of its URL, as the process of the navigating document
    // makes it.
    server.start_request(3, "http://127.0.0.1:2/"sv, key("http://127.0.0.1"sv, "http://127.0.0.1"sv, Navigation::CrossSiteTopLevel));
    EXPECT(server.wait_for_request_finished(3) == Requests::NetworkError::UnableToConnect);

    // ...but a key without the cross-site flag, which the site's own documents use for their subresources, is refused.
    server.start_request(6, "http://127.0.0.1:2/"sv, key("http://127.0.0.1"sv, "http://127.0.0.1"sv, Navigation::TopLevel));
    EXPECT(server.wait_for_request_finished(6) == Requests::NetworkError::Unknown);

    // A child navigable's navigation request may be made under a bound top-level site, for the site of its URL.
    server.start_request(4, "http://127.0.0.1:2/"sv, key("http://localhost"sv, "http://127.0.0.1"sv, Navigation::Subframe));
    EXPECT(server.wait_for_request_finished(4) == Requests::NetworkError::UnableToConnect);

    // ...but not under a top-level site the client is not bound to.
    server.start_request(5, "http://127.0.0.1:2/"sv, key("https://b.example"sv, "http://127.0.0.1"sv, Navigation::Subframe));
    EXPECT(server.wait_for_request_finished(5) == Requests::NetworkError::Unknown);
}

TEST_CASE(exact_client_requests_only_with_its_bound_keys)
{
    TestServer server { ConnectClient::Yes, RequestServer::SiteBinding::Exact };
    server.bind_to_site("http://localhost"sv, "http://localhost"sv);

    // NB: Port 2 has no listener, so a request the client may make fails to connect, and one it may not make fails
    //     before that.
    server.start_request(1, "http://localhost:2/"sv, key("http://localhost"sv, "http://localhost"sv));
    EXPECT(server.wait_for_request_finished(1) == Requests::NetworkError::UnableToConnect);

    // Neither a cross-site navigation request nor a child navigable's navigation request for the site of its URL may
    // be made outside the bound keys.
    server.start_request(2, "http://127.0.0.1:2/"sv, key("http://127.0.0.1"sv, "http://127.0.0.1"sv, Navigation::CrossSiteTopLevel));
    EXPECT(server.wait_for_request_finished(2) == Requests::NetworkError::Unknown);
    server.start_request(3, "http://127.0.0.1:2/"sv, key("http://localhost"sv, "http://127.0.0.1"sv, Navigation::Subframe));
    EXPECT(server.wait_for_request_finished(3) == Requests::NetworkError::Unknown);
}

TEST_CASE(site_of_a_request_server_arrives_before_any_client)
{
    // The process-wide site outlives the test server, so the other tests get it back unset.
    ScopeGuard unset_site = [] { RequestServer::set_process_top_level_site({}); };

    TestServer server { ConnectClient::No };
    server.set_top_level_site("http://localhost"sv);
    EXPECT(server.control_connection->is_open());
    EXPECT_EQ(RequestServer::process_top_level_site(), Optional<Utf16String> { "http://localhost"_utf16 });

    server.connect_client();
    server.bind_to_site("http://localhost"sv, "http://localhost"sv);
    server.bind_to_site("http://127.0.0.1"sv, "http://127.0.0.1"sv);

    // NB: Port 2 has no listener, so a request the client may make fails to connect, and one it may not make fails
    //     before that.
    server.start_request(1, "http://localhost:2/"sv, key("http://localhost"sv, "http://localhost"sv));
    EXPECT(server.wait_for_request_finished(1) == Requests::NetworkError::UnableToConnect);

    // A site's RequestServer makes no requests under another top-level site, even for a client bound to that site.
    server.start_request(2, "http://127.0.0.1:2/"sv, key("http://127.0.0.1"sv, "http://127.0.0.1"sv));
    EXPECT(server.wait_for_request_finished(2) == Requests::NetworkError::Unknown);

    // And the site can't change once it's set.
    server.set_top_level_site("http://127.0.0.1"sv);
    EXPECT(!server.control_connection->is_open());
    EXPECT_EQ(RequestServer::process_top_level_site(), Optional<Utf16String> { "http://localhost"_utf16 });
}

TEST_CASE(site_of_a_request_server_is_refused_after_a_client_connects)
{
    TestServer server;
    server.set_top_level_site("http://localhost"sv);
    EXPECT(!server.control_connection->is_open());
    EXPECT(!RequestServer::process_top_level_site().has_value());
}
