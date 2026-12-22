/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteBuffer.h>
#include <AK/Function.h>
#include <AK/RefCounted.h>
#include <AK/Weakable.h>
#include <LibFetch/ServiceWorker/UndeliveredBytes.h>
#include <LibGC/Root.h>
#include <LibIPC/ChannelEnd.h>
#include <LibJS/Forward.h>
#include <LibWeb/Forward.h>

class ServiceWorkerResponseBodySinkEndpoint;

namespace WebWorker {

// Reads the body of a response that the service worker gave a fetch event, and delivers its bytes through a channel of
// the body's own to whichever process reads the response.
class ServiceWorkerResponseBodySource final
    : public RefCounted<ServiceWorkerResponseBodySource>
    , public Weakable<ServiceWorkerResponseBodySource> {
public:
    struct Started {
        NonnullRefPtr<ServiceWorkerResponseBodySource> source;
        IPC::ChannelEnd<ServiceWorkerResponseBodySinkEndpoint> reader_end;
    };

    // The steps run once the reader of the channel has closed it.
    static ErrorOr<Started> start(Web::Streams::ReadableStreamDefaultReader&, Function<void()> on_finished);

    ~ServiceWorkerResponseBodySource();

    void stop();
    void stop_and_cancel_stream();

private:
    class Connection;
    class ChunkReadRequest;

    explicit ServiceWorkerResponseBodySource(Function<void()> on_finished);

    void allow_delivery_up_to(u64 total_byte_count);
    void reader_went_away();
    void did_read_chunk(ByteBuffer);
    void did_reach_the_end(bool succeeded);
    void deliver();
    void deliver_what_the_reader_allows();
    void finish();

    RefPtr<Connection> m_connection;
    GC::Root<Web::Streams::ReadableStreamDefaultReader> m_stream_reader;
    Function<void()> m_on_finished;

    Web::ServiceWorker::UndeliveredBytes m_undelivered_bytes;
    u64 m_allowed_byte_count { 0 };
    u64 m_delivered_byte_count { 0 };
    bool m_is_reading_a_chunk { false };
    bool m_delivering { false };
    bool m_deliver_again { false };
    Optional<bool> m_ended;
    bool m_reader_was_told_the_end { false };
    bool m_finished { false };
};

}
