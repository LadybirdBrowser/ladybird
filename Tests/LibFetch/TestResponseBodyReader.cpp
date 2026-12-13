/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCore/EventLoop.h>
#include <LibCore/Timer.h>
#include <LibFetch/Fetch/Fetching/NetworkBodyPump.h>
#include <LibFetch/Fetch/Infrastructure/FetchParams.h>
#include <LibFetch/ServiceWorker/ResponseBodyReader.h>
#include <LibFetch/ServiceWorker/ServiceWorkerResponseBodySinkEndpoint.h>
#include <LibFetch/ServiceWorker/ServiceWorkerResponseBodySourceEndpoint.h>
#include <LibIPC/ConnectionFromClient.h>
#include <LibIPC/TransportHandle.h>
#include <LibTest/TestCase.h>

using Web::Fetch::Engine::FetchByteChannel;
using Web::ServiceWorker::ResponseBodyReader;

namespace {

// The service worker's end of a body's channel.
class BodySource final
    : public IPC::ConnectionFromClient<ServiceWorkerResponseBodySinkEndpoint, ServiceWorkerResponseBodySourceEndpoint> {
    C_OBJECT_ABSTRACT(BodySource);

public:
    explicit BodySource(NonnullOwnPtr<IPC::Transport> transport)
        : IPC::ConnectionFromClient<ServiceWorkerResponseBodySinkEndpoint, ServiceWorkerResponseBodySourceEndpoint>(*this, move(transport), 1)
    {
    }

    u64 allowed_byte_count() const { return m_allowed_byte_count; }
    bool reader_went_away() const { return m_reader_went_away; }

private:
    virtual void die() override { m_reader_went_away = true; }
    virtual void allow_delivery_up_to(u64 total_byte_count) override { m_allowed_byte_count = max(m_allowed_byte_count, total_byte_count); }

    u64 m_allowed_byte_count { 0 };
    bool m_reader_went_away { false };
};

struct ReaderAndSource {
    NonnullRefPtr<ResponseBodyReader> reader;
    NonnullRefPtr<BodySource> source;
};

}

static ReaderAndSource create_reader_and_source(ByteBuffer bytes_read_before = {}, u64 byte_count_allowed_before = 0)
{
    auto handles = MUST(IPC::TransportHandle::create_pair());
    auto reader = MUST(ResponseBodyReader::create(handles.first, nullptr, move(bytes_read_before), byte_count_allowed_before));
    auto source = adopt_ref(*new BodySource(MUST(handles.second.create_transport())));
    return { move(reader), move(source) };
}

static bool spin_until(Function<bool()> condition)
{
    bool timed_out = false;
    auto timer = Core::Timer::create_single_shot(AK::Duration::from_seconds(10), [&] { timed_out = true; });
    timer->start();
    Core::EventLoop::current().spin_until([&] { return condition() || timed_out; });
    return condition();
}

static ByteBuffer bytes_of_size(size_t size)
{
    auto bytes = MUST(ByteBuffer::create_uninitialized(size));
    bytes.bytes().fill('x');
    return bytes;
}

static void deliver(BodySource& source, size_t byte_count)
{
    auto bytes = bytes_of_size(byte_count);
    source.async_did_read_bytes(bytes);
}

static FetchByteChannel::State channel_state(ResponseBodyReader const& reader)
{
    return reader.channel()->peek_up_to(0).state;
}

TEST_CASE(a_source_may_deliver_what_it_was_allowed)
{
    Core::EventLoop loop;
    auto [reader, source] = create_reader_and_source();
    EXPECT(spin_until([&] { return source->allowed_byte_count() > 0; }));

    deliver(*source, source->allowed_byte_count());
    source->async_did_end(true);
    EXPECT(spin_until([&] { return channel_state(*reader).has<FetchByteChannel::Closed>(); }));
    EXPECT_EQ(reader->channel()->peek_up_to(0).buffered_byte_count, source->allowed_byte_count());
}

TEST_CASE(a_source_that_delivers_more_than_it_was_allowed_fails_the_body)
{
    Core::EventLoop loop;
    auto [reader, source] = create_reader_and_source();
    EXPECT(spin_until([&] { return source->allowed_byte_count() > 0; }));

    deliver(*source, source->allowed_byte_count() + 1);
    EXPECT(spin_until([&] { return source->reader_went_away(); }));
    EXPECT(channel_state(*reader).has<FetchByteChannel::Errored>());
}

static u64 byte_count_taken(FetchByteChannel& channel)
{
    u64 byte_count = 0;
    for (auto const& bytes : channel.take_all().taken)
        byte_count += bytes.size();
    return byte_count;
}

TEST_CASE(a_source_may_deliver_what_the_previous_reader_of_its_channel_allowed_and_no_more)
{
    // The bytes read before fill the channel, so the reader allows its source nothing more itself.
    u64 const byte_count_read_before = Web::Fetch::Fetching::NetworkBodyPump::network_body_watermarks.high;
    u64 const byte_count_allowed_before = byte_count_read_before + 5;

    for (u64 byte_count_delivered : { 5u, 6u }) {
        Core::EventLoop loop;
        auto [reader, source] = create_reader_and_source(bytes_of_size(byte_count_read_before), byte_count_allowed_before);

        deliver(*source, byte_count_delivered);
        source->async_did_end(true);
        EXPECT(spin_until([&] { return source->reader_went_away(); }));
        if (byte_count_read_before + byte_count_delivered > byte_count_allowed_before) {
            EXPECT(channel_state(*reader).has<FetchByteChannel::Errored>());
            continue;
        }

        // The consumer takes the bytes read before, which lets the reader deliver the rest.
        EXPECT_EQ(byte_count_taken(*reader->channel()), byte_count_read_before);
        EXPECT(spin_until([&] { return channel_state(*reader).has<FetchByteChannel::Closed>(); }));
        EXPECT_EQ(byte_count_taken(*reader->channel()), byte_count_delivered);
    }
}

TEST_CASE(a_stopped_reader_cancels_its_body_and_is_let_go)
{
    Core::EventLoop loop;
    auto reader_and_source = create_reader_and_source();
    RefPtr<ResponseBodyReader> reader = move(reader_and_source.reader);
    auto& source = reader_and_source.source;
    EXPECT(spin_until([&] { return source->allowed_byte_count() > 0; }));
    deliver(*source, 16);
    EXPECT(spin_until([&] { return reader->channel()->peek_up_to(0).buffered_byte_count == 16; }));

    auto channel = reader->channel();
    auto weak_reader = reader->make_weak_ptr();
    reader->stop();
    reader = nullptr;

    EXPECT(!weak_reader);
    EXPECT(channel->peek_up_to(0).state.has<FetchByteChannel::ConsumerCancelled>());
    EXPECT(spin_until([&] { return source->reader_went_away(); }));
}
