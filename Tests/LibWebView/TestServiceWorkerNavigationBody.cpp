/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCore/EventLoop.h>
#include <LibCore/Timer.h>
#include <LibFetch/ServiceWorker/ServiceWorkerResponseBodySinkEndpoint.h>
#include <LibFetch/ServiceWorker/ServiceWorkerResponseBodySourceEndpoint.h>
#include <LibIPC/ConnectionFromClient.h>
#include <LibIPC/TransportHandle.h>
#include <LibTest/TestCase.h>
#include <LibWebView/ServiceWorkerNavigationBody.h>

using WebView::ServiceWorkerNavigationBody;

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

struct BodyAndSource {
    NonnullRefPtr<ServiceWorkerNavigationBody> body;
    NonnullRefPtr<BodySource> source;
};

// What the steps given to read_prefix() were run with.
struct ReadPrefix {
    bool has_run { false };
    Optional<ByteBuffer> prefix;
};

}

static BodyAndSource create_body_and_source()
{
    auto handles = MUST(IPC::TransportHandle::create_pair());
    auto body = MUST(ServiceWorkerNavigationBody::create(handles.first));
    auto source = adopt_ref(*new BodySource(MUST(handles.second.create_transport())));
    return { move(body), move(source) };
}

static bool spin_until(Function<bool()> condition)
{
    bool timed_out = false;
    auto timer = Core::Timer::create_single_shot(AK::Duration::from_seconds(10), [&] { timed_out = true; });
    timer->start();
    Core::EventLoop::current().spin_until([&] { return condition() || timed_out; });
    return condition();
}

static void read_prefix(ServiceWorkerNavigationBody& body, size_t byte_count, ReadPrefix& read)
{
    body.read_prefix(byte_count, [&read](Optional<ReadonlyBytes> prefix) {
        read.has_run = true;
        if (prefix.has_value())
            read.prefix = MUST(ByteBuffer::copy(*prefix));
    });
}

TEST_CASE(a_source_may_deliver_what_it_was_allowed)
{
    Core::EventLoop loop;
    auto [body, source] = create_body_and_source();
    ReadPrefix read;
    read_prefix(*body, 4, read);
    EXPECT(spin_until([&] { return source->allowed_byte_count() == 4; }));

    source->async_did_read_bytes("abcd"sv.bytes());
    EXPECT(spin_until([&] { return read.has_run; }));
    EXPECT(read.prefix.has_value() && read.prefix->bytes() == "abcd"sv.bytes());
    EXPECT(!source->reader_went_away());
}

TEST_CASE(a_source_that_delivers_more_than_it_was_allowed_fails_the_body)
{
    Core::EventLoop loop;
    auto [body, source] = create_body_and_source();
    ReadPrefix read;
    read_prefix(*body, 4, read);
    EXPECT(spin_until([&] { return source->allowed_byte_count() == 4; }));

    source->async_did_read_bytes("abcde"sv.bytes());
    EXPECT(spin_until([&] { return read.has_run && source->reader_went_away(); }));
    EXPECT(!read.prefix.has_value());
}

TEST_CASE(a_source_that_delivers_before_it_is_allowed_to_fails_the_body)
{
    Core::EventLoop loop;
    auto [body, source] = create_body_and_source();

    source->async_did_read_bytes("a"sv.bytes());
    EXPECT(spin_until([&] { return source->reader_went_away(); }));

    ReadPrefix read;
    read_prefix(*body, 4, read);
    EXPECT(spin_until([&] { return read.has_run; }));
    EXPECT(!read.prefix.has_value());
    EXPECT_EQ(source->allowed_byte_count(), 0u);
}

TEST_CASE(a_cancelled_body_ends_as_failed_and_closes_its_channel)
{
    Core::EventLoop loop;
    auto [body, source] = create_body_and_source();
    size_t byte_count_read = 0;
    Optional<bool> ended;
    body->read_to_end([&](ReadonlyBytes bytes) { byte_count_read += bytes.size(); }, [&](bool succeeded) { ended = succeeded; });
    EXPECT(spin_until([&] { return source->allowed_byte_count() > 0; }));
    source->async_did_read_bytes("abc"sv.bytes());
    EXPECT(spin_until([&] { return byte_count_read == 3; }));

    body->cancel();
    EXPECT(ended.has_value() && !*ended);
    EXPECT(spin_until([&] { return source->reader_went_away(); }));
}

TEST_CASE(a_body_cancelled_by_the_steps_for_its_bytes_ends_once)
{
    Core::EventLoop loop;
    auto [body, source] = create_body_and_source();
    ReadPrefix read;
    read_prefix(*body, 3, read);
    EXPECT(spin_until([&] { return source->allowed_byte_count() == 3; }));
    source->async_did_read_bytes("abc"sv.bytes());
    EXPECT(spin_until([&] { return read.has_run; }));

    // The steps for the bytes read before cancel the body, as a download that fails to write them does.
    Vector<bool> ends;
    body->read_to_end([&](ReadonlyBytes) { body->cancel(); }, [&](bool succeeded) { ends.append(succeeded); });
    EXPECT(spin_until([&] { return !ends.is_empty(); }));
    EXPECT(spin_until([&] { return source->reader_went_away(); }));
    EXPECT_EQ(ends.size(), 1u);
    EXPECT(!ends.first());
}
