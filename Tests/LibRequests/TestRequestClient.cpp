/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCore/EventLoop.h>
#include <LibCore/System.h>
#include <LibIPC/File.h>
#include <LibIPC/Transport.h>
#include <LibRequests/Request.h>
#include <LibRequests/RequestClient.h>
#include <LibTest/TestCase.h>
#include <LibThreading/Thread.h>
#include <LibURL/Parser.h>

#if defined(AK_OS_WINDOWS)
#    include <AK/Windows.h>
#endif

namespace {

// A client whose RequestServer end of the connection is held, and never read.
struct ConnectedClient {
    NonnullRefPtr<Requests::RequestClient> client;
    IPC::TransportHandle request_server;
};

// Held by a request's callbacks, so that its reference count shows whether they are gone.
struct HeldByCallbacks : public RefCounted<HeldByCallbacks> {
};

}

static ConnectedClient connect_client(int client_id)
{
    auto pair = MUST(IPC::Transport::create_paired());
    auto client = make_ref_counted<Requests::RequestClient>(move(pair.local), client_id);
    return { move(client), move(pair.remote_handle) };
}

// A response pipe holding a body, whose write end stays open as long as it is held.
struct ResponsePipe {
    IPC::File reader;
#if defined(AK_OS_WINDOWS)
    Core::Handle writer;
#else
    Core::SocketHandle writer;
#endif
};

#if defined(AK_OS_WINDOWS)
static ResponsePipe response_pipe_holding(StringView body)
{
    auto ends = MUST(Core::System::unnamed_pipe(Core::System::PipeDirection::OneWay, 4 * KiB));
    OVERLAPPED overlapped {};
    overlapped.hEvent = CreateEventW(nullptr, TRUE, FALSE, nullptr);
    VERIFY(overlapped.hEvent);
    VERIFY(WriteFile(ends[1].native(), body.characters_without_null_termination(), static_cast<DWORD>(body.length()), nullptr, &overlapped) || GetLastError() == ERROR_IO_PENDING);
    DWORD written = 0;
    VERIFY(GetOverlappedResult(ends[1].native(), &overlapped, &written, TRUE));
    VERIFY(written == body.length());
    CloseHandle(overlapped.hEvent);
    return { IPC::File::adopt_handle(move(ends[0])), move(ends[1]) };
}
#else
static ResponsePipe response_pipe_holding(StringView body)
{
    auto body_sockets = MUST(Core::System::socketpair(AF_LOCAL, SOCK_STREAM, 0));
    MUST(Core::System::set_socket_blocking(body_sockets[0].native(), false));
    MUST(Core::System::send(body_sockets[1].native(), body.bytes(), MSG_NOSIGNAL));
    return { IPC::File::adopt_socket(move(body_sockets[0])), move(body_sockets[1]) };
}
#endif

static NonnullRefPtr<Requests::Request> start_request(Requests::RequestClient& client)
{
    auto url = URL::Parser::basic_parse("https://example.com/"sv);
    VERIFY(url.has_value());
    auto request = client.start_request("GET"sv, *url, HTTP::Cookie::SameSiteContext {});
    VERIFY(request);
    return request.release_nonnull();
}

TEST_CASE(known_hsts_host_lookups_answer_that_the_host_is_known_after_request_server_dies)
{
    Core::EventLoop event_loop;

    auto connected = connect_client(1);
    Vector<StringView> events;
    connected.client->on_request_server_died = [&] { events.append("died"sv); };
    connected.client->look_up_known_hsts_host("example.com"_string, [&](bool is_known) {
        events.append(is_known ? "known"sv : "not known"sv);
    });

    (void)MUST(connected.request_server.create_transport());

    event_loop.spin_until([&] { return events.size() == 2; });
    EXPECT_EQ(events, (Vector<StringView> { "died"sv, "known"sv }));
}

TEST_CASE(known_hsts_host_lookups_made_after_request_server_dies_answer_that_the_host_is_known)
{
    Core::EventLoop event_loop;

    auto connected = connect_client(1);
    Vector<StringView> events;
    connected.client->on_request_server_died = [&] { events.append("died"sv); };

    (void)MUST(connected.request_server.create_transport());
    event_loop.spin_until([&] { return events.size() == 1; });

    connected.client->look_up_known_hsts_host("example.com"_string, [&](bool is_known) {
        events.append(is_known ? "known"sv : "not known"sv);
    });

    event_loop.spin_until([&] { return events.size() == 2; });
    EXPECT_EQ(events, (Vector<StringView> { "died"sv, "known"sv }));
}

TEST_CASE(requests_made_after_request_server_dies_end)
{
    Core::EventLoop event_loop;

    auto connected = connect_client(1);
    auto died = false;
    connected.client->on_request_server_died = [&] { died = true; };

    (void)MUST(connected.request_server.create_transport());
    event_loop.spin_until([&] { return died; });

    Vector<NonnullRefPtr<Requests::Request>> requests {
        start_request(*connected.client),
        connected.client->adopt_request(2, 1).release_nonnull(),
    };
    Vector<Optional<Requests::NetworkError>> errors;
    for (auto& request : requests) {
        request->set_unbuffered_request_callbacks(
            [](auto&&...) { },
            [](auto&&...) { },
            [](auto&&...) { },
            [&](auto, auto const&, auto error) { errors.append(error); });
    }
    EXPECT(errors.is_empty());

    event_loop.spin_until([&] { return errors.size() == requests.size(); });
    for (auto const& error : errors)
        EXPECT(error == Requests::NetworkError::RequestServerDied);
}

TEST_CASE(websockets_made_after_request_server_dies_fail)
{
    Core::EventLoop event_loop;

    auto connected = connect_client(1);
    auto died = false;
    connected.client->on_request_server_died = [&] { died = true; };
    (void)MUST(connected.request_server.create_transport());
    event_loop.spin_until([&] { return died; });

    auto url = URL::Parser::basic_parse("ws://example.com/"sv);
    VERIFY(url.has_value());
    auto websocket = connected.client->websocket_connect(*url, {}, "https://example.com"sv, {}, {}, HTTP::HeaderList::create(), 0, HTTP::Cookie::SameSiteContext {});
    VERIFY(websocket);
    Optional<Requests::WebSocket::Error> websocket_error;
    Optional<bool> closed_cleanly;
    websocket->on_error = [&](Requests::WebSocket::Error error) { websocket_error = error; };
    websocket->on_close = [&](u16, ByteString, bool was_clean) { closed_cleanly = was_clean; };

    event_loop.pump(Core::EventLoop::WaitMode::PollForEvents);

    EXPECT(websocket_error == Requests::WebSocket::Error::CouldNotEstablishConnection);
    EXPECT(closed_cleanly == false);
    EXPECT(websocket->ready_state() == Requests::WebSocket::ReadyState::Closed);
    EXPECT_EQ(Requests::RequestClient::count_with_unfinished_websockets(), 0u);
}

// LeakSanitizer reports what a joined thread allocated to read a response body and did not free.
TEST_CASE(a_thread_that_read_a_response_body_can_exit)
{
    IGNORE_USE_IN_ESCAPING_LAMBDA ByteString received_body;
    auto thread = Threading::Thread::construct("ResponseReader"sv, [&received_body] {
        Core::EventLoop event_loop;

        auto connected = connect_client(1);
        auto request_server = MUST(connected.request_server.create_transport());
        auto request = start_request(*connected.client);
        bool finished = false;
        request->set_buffered_request_finished_callback([&](u64, Requests::RequestTimingInfo const&, Optional<Requests::NetworkError> const&, NonnullRefPtr<HTTP::HeaderList>, Optional<u32>, Optional<String>, Requests::CacheState, Core::ImmutableBytes payload) {
            received_body = ByteString { payload.bytes() };
            finished = true;
        });

        auto body = "body"sv;
        auto send = [&](IPC::MessageBuffer message) { MUST(message.transfer_message(*request_server)); };
        send(MUST(Messages::RequestClient::RequestStarted::static_encode(request->id(), response_pipe_holding(body).reader)));
        send(MUST(Messages::RequestClient::HeadersBecameAvailable::static_encode(request->id(), URL::about_blank(), Vector<HTTP::Header> {}, 200, Optional<String> {}, Requests::CacheState::NotCached, ByteString {}, false)));
        send(MUST(Messages::RequestClient::RequestFinished::static_encode(request->id(), body.length(), Requests::RequestTimingInfo {}, Optional<Requests::NetworkError> {})));

        event_loop.spin_until([&] { return finished; });
        return static_cast<intptr_t>(0);
    });
    thread->start();
    MUST(thread->join());

    EXPECT_EQ(received_body, "body"sv);
}

TEST_CASE(a_transferred_request_lets_go_of_its_callbacks_before_it_reports_the_transfer)
{
    Core::EventLoop event_loop;

    auto connected = connect_client(1);
    auto request_server = MUST(connected.request_server.create_transport());
    auto request = start_request(*connected.client);
    auto held = make_ref_counted<HeldByCallbacks>();
    request->set_unbuffered_request_callbacks(
        [held](NonnullRefPtr<HTTP::HeaderList>, Optional<u32>, Optional<String> const&, Requests::CacheState) { },
        [held](Requests::ResponseData) { },
        [held](Core::ImmutableBytes) { },
        [held](u64, Requests::RequestTimingInfo const&, Optional<Requests::NetworkError>) { });
    Optional<Requests::Request::TeardownReason> teardown_reason;
    bool callbacks_were_gone = false;
    request->on_teardown = [&](Requests::Request::TeardownReason reason) {
        teardown_reason = reason;
        callbacks_were_gone = held->ref_count() == 1;
    };

    MUST(MUST(Messages::RequestClient::RequestTransferred::static_encode(request->id())).transfer_message(*request_server));

    event_loop.spin_until([&] { return teardown_reason.has_value(); });
    EXPECT(teardown_reason == Requests::Request::TeardownReason::Transferred);
    EXPECT(callbacks_were_gone);
}

TEST_CASE(a_request_stopped_by_its_upload_progress_callback_lives_until_the_callback_returns)
{
    Core::EventLoop event_loop;

    auto connected = connect_client(1);
    auto request_server = MUST(connected.request_server.create_transport());
    u64 request_id = 0;
    bool stopped = false;
    {
        auto request = start_request(*connected.client);
        request_id = request->id();
        request->on_upload_progress = [&stopped, &request = *request](u64) {
            request.stop();
            stopped = true;
        };
    }

    MUST(MUST(Messages::RequestClient::RequestUploadProgress::static_encode(request_id, 1)).transfer_message(*request_server));

    event_loop.spin_until([&] { return stopped; });
}

TEST_CASE(a_request_stopped_by_its_data_callback_reports_nothing_more)
{
    Core::EventLoop event_loop;

    auto connected = connect_client(1);
    auto request_server = MUST(connected.request_server.create_transport());
    auto request = start_request(*connected.client);
    bool received_data = false;
    bool finished = false;
    request->set_unbuffered_request_callbacks(
        [](NonnullRefPtr<HTTP::HeaderList>, Optional<u32>, Optional<String> const&, Requests::CacheState) { },
        [&](Requests::ResponseData) {
            received_data = true;
            request->stop();
        },
        [](Core::ImmutableBytes) { },
        [&](u64, Requests::RequestTimingInfo const&, Optional<Requests::NetworkError>) { finished = true; });

    auto body = "body"sv;
    auto send = [&](IPC::MessageBuffer message) { MUST(message.transfer_message(*request_server)); };
    send(MUST(Messages::RequestClient::RequestStarted::static_encode(request->id(), response_pipe_holding(body).reader)));
    send(MUST(Messages::RequestClient::HeadersBecameAvailable::static_encode(request->id(), URL::about_blank(), Vector<HTTP::Header> {}, 200, Optional<String> {}, Requests::CacheState::NotCached, ByteString {}, false)));
    send(MUST(Messages::RequestClient::RequestFinished::static_encode(request->id(), body.length(), Requests::RequestTimingInfo {}, Optional<Requests::NetworkError> {})));

    event_loop.spin_until([&] { return received_data; });
    EXPECT(!finished);
}

TEST_CASE(a_request_stopped_before_its_whole_body_is_delivered_reports_the_stop_after_request_server_finished_it)
{
    Core::EventLoop event_loop;

    auto connected = connect_client(1);
    auto request_server = MUST(connected.request_server.create_transport());
    auto request = start_request(*connected.client);
    bool finished = false;
    size_t stop_count = 0;
    request->set_body_delivery_paused(true);
    request->set_unbuffered_request_callbacks(
        [](NonnullRefPtr<HTTP::HeaderList>, Optional<u32>, Optional<String> const&, Requests::CacheState) { },
        [](Requests::ResponseData) { },
        [](Core::ImmutableBytes) { },
        [&](u64, Requests::RequestTimingInfo const&, Optional<Requests::NetworkError>) { finished = true; });
    request->set_stop_callback([&] { ++stop_count; });

    auto body = "body"sv;
    auto pipe = response_pipe_holding(body);
    auto send = [&](IPC::MessageBuffer message) { MUST(message.transfer_message(*request_server)); };
    send(MUST(Messages::RequestClient::RequestStarted::static_encode(request->id(), move(pipe.reader))));
    send(MUST(Messages::RequestClient::HeadersBecameAvailable::static_encode(request->id(), URL::about_blank(), Vector<HTTP::Header> {}, 200, Optional<String> {}, Requests::CacheState::NotCached, ByteString {}, false)));
    send(MUST(Messages::RequestClient::RequestFinished::static_encode(request->id(), body.length(), Requests::RequestTimingInfo {}, Optional<Requests::NetworkError> {})));

    event_loop.spin_until([&] { return request->is_finished(); });
    EXPECT(!finished);

    request->stop();
    request->stop();
    EXPECT_EQ(stop_count, 1u);
    EXPECT(!finished);
}

TEST_CASE(a_buffered_request_finishes_once_its_body_is_read_while_its_pipe_stays_open)
{
    Core::EventLoop event_loop;

    auto connected = connect_client(1);
    auto request_server = MUST(connected.request_server.create_transport());
    auto request = start_request(*connected.client);
    ByteString received_body;
    bool finished = false;
    request->set_buffered_request_finished_callback([&](u64, Requests::RequestTimingInfo const&, Optional<Requests::NetworkError> const&, NonnullRefPtr<HTTP::HeaderList>, Optional<u32>, Optional<String>, Requests::CacheState, Core::ImmutableBytes payload) {
        received_body = ByteString { payload.bytes() };
        finished = true;
    });

    auto body = "body"sv;
    auto pipe = response_pipe_holding(body);
    auto send = [&](IPC::MessageBuffer message) { MUST(message.transfer_message(*request_server)); };
    send(MUST(Messages::RequestClient::RequestStarted::static_encode(request->id(), move(pipe.reader))));
    send(MUST(Messages::RequestClient::HeadersBecameAvailable::static_encode(request->id(), URL::about_blank(), Vector<HTTP::Header> {}, 200, Optional<String> {}, Requests::CacheState::NotCached, ByteString {}, false)));
    send(MUST(Messages::RequestClient::RequestFinished::static_encode(request->id(), body.length(), Requests::RequestTimingInfo {}, Optional<Requests::NetworkError> {})));

    event_loop.spin_until([&] { return finished; });
    EXPECT_EQ(received_body, "body"sv);
}

static NonnullRefPtr<Requests::WebSocket> open_websocket(Requests::RequestClient& client, Optional<HTTP::NetworkIsolationKey> const& network_isolation_key = {})
{
    auto url = URL::Parser::basic_parse("ws://example.com/"sv);
    VERIFY(url.has_value());
    auto websocket = client.websocket_connect(*url, network_isolation_key, "https://example.com"sv, {}, {}, HTTP::HeaderList::create(), 0, HTTP::Cookie::SameSiteContext {});
    VERIFY(websocket);
    websocket->set_ready_state(Requests::WebSocket::ReadyState::Open);
    return websocket.release_nonnull();
}

TEST_CASE(a_websocket_that_closes_before_its_messages_are_written_does_not_close_cleanly)
{
    Core::EventLoop event_loop;

    for (auto is_written : { false, true }) {
        auto connected = connect_client(1);
        auto request_server = MUST(connected.request_server.create_transport());
        auto websocket = open_websocket(*connected.client);
        Optional<bool> closed_cleanly;
        websocket->on_close = [&](u16, ByteString, bool was_clean) { closed_cleanly = was_clean; };

        auto message = "message"sv;
        websocket->send(message);
        auto send = [&](IPC::MessageBuffer message) { MUST(message.transfer_message(*request_server)); };
        if (is_written)
            send(MUST(Messages::RequestClient::WebsocketTransmitted::static_encode(websocket->id(), message.length(), 1)));
        send(MUST(Messages::RequestClient::WebsocketClosed::static_encode(websocket->id(), 1000, ByteString {}, true)));

        event_loop.spin_until([&] { return closed_cleanly.has_value(); });
        EXPECT_EQ(*closed_cleanly, is_written);
    }
}

TEST_CASE(a_websocket_that_handed_over_its_messages_closes_cleanly_only_once_all_of_them_are_written)
{
    Core::EventLoop event_loop;

    auto message = MUST(ByteBuffer::create_zeroed(2 * MiB));
    for (auto is_written : { false, true }) {
        auto connected = connect_client(1);
        auto request_server = MUST(connected.request_server.create_transport());
        auto websocket = open_websocket(*connected.client);
        Optional<bool> closed_cleanly;
        websocket->on_close = [&](u16, ByteString, bool was_clean) { closed_cleanly = was_clean; };

        // RequestServer takes three fragments of 256 KiB before the rest is handed over.
        websocket->send(message, false);
        connected.client->finish_websockets(MonotonicTime::now() + AK::Duration::from_seconds(60));
        auto fragment_count = is_written ? 8 : 3;
        auto send = [&](IPC::MessageBuffer message) { MUST(message.transfer_message(*request_server)); };
        send(MUST(Messages::RequestClient::WebsocketTransmitted::static_encode(websocket->id(), fragment_count * 256 * KiB, fragment_count)));
        send(MUST(Messages::RequestClient::WebsocketClosed::static_encode(websocket->id(), 1001, ByteString {}, true)));

        event_loop.spin_until([&] { return closed_cleanly.has_value(); });
        EXPECT_EQ(*closed_cleanly, is_written);
    }
}

TEST_CASE(finishing_websockets_waits_no_longer_than_it_may_for_a_request_server_that_does_not_read)
{
    Core::EventLoop event_loop;

    // Either a queue of any size, or more messages than the system holds for a connection whose other end doesn't read.
    for (auto has_backlog : { false, true }) {
        auto connected = connect_client(1);
        auto large_message = MUST(ByteBuffer::create_zeroed(8 * MiB));
        auto websocket = open_websocket(*connected.client);
        websocket->send(large_message, false);
        if (has_backlog) {
            auto websocket_with_small_messages = open_websocket(*connected.client);
            for (size_t i = 0; i < 12'000; ++i)
                websocket_with_small_messages->send("message"sv);
            open_websocket(*connected.client)->send(large_message, false);
        }
        EXPECT_EQ(Requests::RequestClient::count_with_unfinished_websockets(), 1u);

        auto start = MonotonicTime::now();
        auto time_limit = has_backlog ? AK::Duration::from_milliseconds(200) : AK::Duration::from_seconds(60);
        connected.client->finish_websockets(start + time_limit);
        auto elapsed = MonotonicTime::now() - start;
        EXPECT_EQ(elapsed >= time_limit, has_backlog);
        EXPECT(elapsed < AK::Duration::from_seconds(60));
        EXPECT_EQ(Requests::RequestClient::count_with_unfinished_websockets(), 0u);
    }
}

TEST_CASE(what_websockets_hand_over_arrives_although_their_client_is_gone_before_request_server_takes_it)
{
    Core::EventLoop event_loop;

    // There's room for one of these for each frame site, and for two of them in all.
    auto large_message = MUST(ByteBuffer::create_zeroed(25 * MiB));
    auto request_server = [&] {
        auto connected = connect_client(1);
        // The transport reads on its own thread, which makes room for more than a pipe holds on Windows.
        auto request_server = MUST(connected.request_server.create_transport());
        for (auto frame_site : { "https://a.example"sv, "https://a.example"sv, "https://b.example"sv, "https://c.example"sv }) {
            HTTP::NetworkIsolationKey key { .top_level_site = "https://a.example"_utf16, .frame_site = Utf16String::from_utf8(frame_site) };
            open_websocket(*connected.client, key)->send(large_message, false);
        }
        connected.client->finish_websockets(MonotonicTime::now() + AK::Duration::from_seconds(60));
        EXPECT_EQ(connected.client->ref_count(), 1u);
        return request_server;
    }();

    size_t received_size = 0;
    auto should_shutdown = IPC::Transport::ShouldShutdown::No;
    while (should_shutdown == IPC::Transport::ShouldShutdown::No) {
        request_server->wait_until_readable();
        should_shutdown = request_server->read_as_many_messages_as_possible_without_blocking([&](auto&& message) {
            received_size += message.bytes.bytes().size();
        });
    }
    EXPECT(received_size >= 2 * large_message.size());
    EXPECT(received_size < 3 * large_message.size());
}
