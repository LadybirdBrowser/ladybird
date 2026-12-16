/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/MediaClient/RemoteMediaStream.h>

namespace MediaClient {

NonnullRefPtr<RemoteMediaStream> RemoteMediaStream::create()
{
    return adopt_ref(*new RemoteMediaStream(RustFFI::media_client_media_stream_create()));
}

RemoteMediaStream::RemoteMediaStream(RustFFI::RemoteMediaStream const* stream)
    : m_stream(stream)
{
}

RemoteMediaStream::~RemoteMediaStream()
{
    RustFFI::media_client_media_stream_destroy(m_stream);
}

void RemoteMediaStream::set_data_request_callback(DataRequestCallback callback)
{
    auto* context = callback ? new DataRequestCallback(move(callback)) : nullptr;
    RustFFI::media_client_media_stream_set_data_request_callback(
        m_stream, context,
        [](void* context, bool has_offset, u64 offset) {
            Optional<u64> requested_offset;
            if (has_offset)
                requested_offset = offset;
            (*static_cast<DataRequestCallback*>(context))(requested_offset);
        },
        [](void* context) { delete static_cast<DataRequestCallback*>(context); });
}

void RemoteMediaStream::set_may_idle(bool may_idle)
{
    RustFFI::media_client_media_stream_set_may_idle(m_stream, may_idle);
}

ErrorOr<void> RemoteMediaStream::add_chunk_at(u64 offset, ReadonlyBytes bytes)
{
    if (!RustFFI::media_client_media_stream_add_chunk_at(m_stream, offset, bytes))
        return Error::from_string_literal("Media data would end past the largest byte offset");
    return {};
}

void RemoteMediaStream::set_expected_size(u64 size)
{
    RustFFI::media_client_media_stream_set_expected_size(m_stream, size);
}

void RemoteMediaStream::close()
{
    RustFFI::media_client_media_stream_close(m_stream);
}

}
