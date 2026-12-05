/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/TemporaryChange.h>
#include <LibCore/EventLoop.h>
#include <LibFetch/ServiceWorker/ServiceWorkerResponseBodySinkEndpoint.h>
#include <LibFetch/ServiceWorker/ServiceWorkerResponseBodySourceEndpoint.h>
#include <LibIPC/ConnectionFromClient.h>
#include <LibWeb/Fetch/Infrastructure/HTTP/Bodies.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Scripting/TemporaryExecutionContext.h>
#include <LibWeb/Streams/ReadableStream.h>
#include <LibWeb/Streams/ReadableStreamDefaultReader.h>
#include <WebContent/Worker/ServiceWorkerResponseBodySource.h>

namespace WebWorker {

class ServiceWorkerResponseBodySource::Connection final
    : public IPC::ConnectionFromClient<ServiceWorkerResponseBodySinkEndpoint, ServiceWorkerResponseBodySourceEndpoint> {
    C_OBJECT_ABSTRACT(Connection);

public:
    Connection(NonnullOwnPtr<IPC::Transport> transport, ServiceWorkerResponseBodySource& source)
        : IPC::ConnectionFromClient<ServiceWorkerResponseBodySinkEndpoint, ServiceWorkerResponseBodySourceEndpoint>(*this, move(transport), 1)
        , m_source(source)
    {
    }

    void forget_source() { m_source = nullptr; }

private:
    virtual void die() override
    {
        if (auto source = m_source.strong_ref())
            source->reader_went_away();
    }

    virtual void allow_delivery_up_to(u64 total_byte_count) override
    {
        if (auto source = m_source.strong_ref())
            source->allow_delivery_up_to(total_byte_count);
    }

    WeakPtr<ServiceWorkerResponseBodySource> m_source;
};

// https://w3c.github.io/ServiceWorker/#fetch-event-respondwith
// 10.2.5.2.1. Let readRequest be a new read request with the following items:
class ServiceWorkerResponseBodySource::ChunkReadRequest final : public Web::Streams::ReadRequest {
    GC_CELL(ServiceWorkerResponseBodySource::ChunkReadRequest, Web::Streams::ReadRequest);
    GC_DECLARE_ALLOCATOR(ChunkReadRequest);

public:
    explicit ChunkReadRequest(ServiceWorkerResponseBodySource& source)
        : m_source(source)
    {
    }

    virtual void on_chunk(Optional<ByteBuffer> bytes) override
    {
        auto source = m_source.strong_ref();
        if (!source)
            return;

        // chunk steps, given chunk
        // 1. Assert: chunk is a Uint8Array.
        // AD-HOC: The service worker can respond with a stream of any chunks, so newStream is errored for one that is
        //         not a Uint8Array.
        if (!bytes.has_value()) {
            source->did_reach_the_end(false);
            return;
        }

        // 2. Append the bytes represented by chunk to bytes.
        // 3. Increment potentialResponse's body info's encoded size by bytes's byte length.
        // 4. Increment potentialResponse's body info's decoded size by bytes's byte length.
        // NB: The process that reads the body counts the bytes that reach it.
        // FIXME: 5. Perform ! DetachArrayBuffer(chunk.[[ViewedArrayBuffer]]).
        source->did_read_chunk(bytes.release_value());
    }

    // close steps
    virtual void on_close() override
    {
        // 1. Set end-of-body to true.
        if (auto source = m_source.strong_ref())
            source->did_reach_the_end(true);
    }

    // error steps
    virtual void on_error(Web::Streams::StreamError) override
    {
        // 1. error newStream with a TypeError.
        if (auto source = m_source.strong_ref())
            source->did_reach_the_end(false);
    }

private:
    WeakPtr<ServiceWorkerResponseBodySource> m_source;
};

GC_DEFINE_ALLOCATOR(ServiceWorkerResponseBodySource::ChunkReadRequest);

ErrorOr<ServiceWorkerResponseBodySource::Started> ServiceWorkerResponseBodySource::start(Web::Streams::ReadableStreamDefaultReader& reader, Function<void()> on_finished)
{
    auto channel = TRY(IPC::TransportHandle::create_pair());
    auto transport = TRY(channel.first.create_transport());
    auto source = adopt_ref(*new ServiceWorkerResponseBodySource(move(on_finished)));
    source->m_connection = adopt_ref(*new Connection(move(transport), source));

    // 10.2.5.1. Let reader be the result of getting a reader from response's body's stream.
    // NB: The steps that respondWith() was fulfilled with got the reader.
    source->m_stream_reader = GC::make_root(reader);
    return Started { .source = move(source), .reader_end = move(channel.second) };
}

ServiceWorkerResponseBodySource::ServiceWorkerResponseBodySource(Function<void()> on_finished)
    : m_on_finished(move(on_finished))
{
}

ServiceWorkerResponseBodySource::~ServiceWorkerResponseBodySource()
{
    if (auto connection = move(m_connection)) {
        connection->forget_source();
        connection->shutdown();
    }
}

void ServiceWorkerResponseBodySource::stop()
{
    m_on_finished = nullptr;
    m_finished = true;
    m_stream_reader = nullptr;
    if (m_connection)
        m_connection->shutdown();
}

void ServiceWorkerResponseBodySource::stop_and_cancel_stream()
{
    NonnullRefPtr protect = *this;
    auto stream_reader = move(m_stream_reader);
    stop();
    if (stream_reader)
        Web::Fetch::Infrastructure::cancel_incremental_read(*stream_reader);
}

void ServiceWorkerResponseBodySource::allow_delivery_up_to(u64 total_byte_count)
{
    m_allowed_byte_count = max(m_allowed_byte_count, total_byte_count);
    deliver();
}

void ServiceWorkerResponseBodySource::reader_went_away()
{
    if (m_finished)
        return;
    NonnullRefPtr protect = *this;
    if (auto stream_reader = m_stream_reader.ptr())
        Web::Fetch::Infrastructure::cancel_incremental_read(*stream_reader);
    finish();
}

void ServiceWorkerResponseBodySource::did_read_chunk(ByteBuffer bytes)
{
    m_is_reading_a_chunk = false;
    if (m_finished)
        return;
    m_undelivered_bytes.append(bytes.bytes());
    deliver();
}

void ServiceWorkerResponseBodySource::did_reach_the_end(bool succeeded)
{
    m_is_reading_a_chunk = false;
    if (m_finished)
        return;
    m_ended = succeeded;
    deliver();
}

void ServiceWorkerResponseBodySource::deliver()
{
    // Reading a chunk that the stream has queued runs the chunk steps before the read returns, and they deliver again.
    // The next chunk is read here, so that a stream of many queued chunks is not read at a depth of one call for each.
    if (m_delivering) {
        m_deliver_again = true;
        return;
    }
    NonnullRefPtr protect = *this;
    TemporaryChange delivering { m_delivering, true };
    do {
        m_deliver_again = false;
        deliver_what_the_reader_allows();
    } while (m_deliver_again);
}

void ServiceWorkerResponseBodySource::deliver_what_the_reader_allows()
{
    if (m_finished || m_reader_was_told_the_end || !m_connection || !m_connection->is_open())
        return;

    auto allowance = m_allowed_byte_count - min(m_allowed_byte_count, m_delivered_byte_count);
    if (auto byte_count = static_cast<size_t>(min<u64>(m_undelivered_bytes.size(), allowance)); byte_count > 0) {
        auto bytes = m_undelivered_bytes.take(byte_count);
        m_connection->async_did_read_bytes(bytes);
        m_delivered_byte_count += byte_count;
        allowance -= byte_count;
    }

    // 10.2.5.8. Run these subsubsteps repeatedly in parallel while done is false:
    //           1. If newStream is errored, then set done to true.
    //           2. Otherwise, if bytes is empty and end-of-body is true, then close newStream and set done to true.
    // NB: The process that reads the body closes or errors newStream once it is told how the body ended.
    if (m_ended.has_value()) {
        if (!*m_ended || m_undelivered_bytes.is_empty()) {
            m_connection->async_did_end(*m_ended);

            // NB: The reader closes the channel once it is told how the body ended, which finishes the source. A source
            //     that closed the channel here would close it under the messages that the reader has yet to handle.
            m_reader_was_told_the_end = true;
            m_stream_reader = nullptr;
            m_undelivered_bytes.clear();
        }
        return;
    }

    // 10.2.5.2. Let pullAlgorithm be an action that runs these steps:
    //           2. Read a chunk from reader given readRequest.
    // NB: The process that reads the body allows more bytes when newStream pulls, so the stream is read only then.
    if (allowance == 0 || !m_undelivered_bytes.is_empty() || m_is_reading_a_chunk || !m_stream_reader)
        return;
    m_is_reading_a_chunk = true;
    auto& stream_reader = *m_stream_reader;
    Web::HTML::TemporaryExecutionContext const execution_context { stream_reader.closed_promise_settings_object(), Web::HTML::TemporaryExecutionContext::CallbacksEnabled::Yes };
    stream_reader.read_a_chunk(GC::Heap::the().allocate<ChunkReadRequest>(*this));
}

void ServiceWorkerResponseBodySource::finish()
{
    if (m_finished)
        return;
    m_finished = true;
    m_stream_reader = nullptr;
    m_undelivered_bytes.clear();
    if (auto on_finished = move(m_on_finished))
        on_finished();
}

}
