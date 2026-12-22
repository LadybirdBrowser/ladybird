/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCamera/CaptureStream.h>
#include <LibCamera/ClientConnection.h>

namespace Camera {

NonnullRefPtr<CaptureStream::CreatePromise> CaptureStream::create(StringView device_id, u64 page_label, StreamRequest request)
{
    auto connection = ClientConnection::acquire();
    if (connection.is_error())
        return CreatePromise::rejected(connection.release_error());
    return connection.value()->create_capture_stream(device_id, page_label, request);
}

CaptureStream::CaptureStream(ClientConnection& connection, u64 stream_id, u32 width, u32 height, u32 frame_rate)
    : m_connection(connection)
    , m_stream_id(stream_id)
    , m_width(width)
    , m_height(height)
    , m_frame_rate(frame_rate)
{
}

CaptureStream::~CaptureStream()
{
    if (m_connection)
        m_connection->capture_stream_destroyed({}, m_stream_id);
}

void CaptureStream::attach_reader(IPC::ChannelEnd<PictureFeedServerEndpoint> reader)
{
    if (m_connection)
        m_connection->async_attach_capture_stream_reader(m_stream_id, reader);
}

void CaptureStream::connection_lost()
{
    m_connection = nullptr;
    if (on_capture_lost)
        on_capture_lost();
}

void CaptureStream::capture_ended()
{
    m_connection = nullptr;
    if (on_capture_ended)
        on_capture_ended();
}

}
