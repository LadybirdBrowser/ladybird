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
