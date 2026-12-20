/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibIPC/TransportHandle.h>
#include <LibIPC/TransportHandleFFI.h>
#include <LibMediaCodecs/Limits.h>
#include <LibWeb/MediaClient/Client.h>
#include <LibWeb/MediaClient/HeldVideoPicture.h>
#include <LibWeb/MediaClient/RemoteLivePictureSource.h>

namespace MediaClient {

NonnullOwnPtr<RemoteLivePictureSource> RemoteLivePictureSource::create(Client const& client, Function<void()> on_connection_lost)
{
    auto* source = RustFFI::media_client_live_picture_source_create(
        client.m_client, new Function<void()>(move(on_connection_lost)),
        [](void* context) { (*static_cast<Function<void()>*>(context))(); },
        [](void* context) { delete static_cast<Function<void()>*>(context); });
    return adopt_own(*new RemoteLivePictureSource(source, client.generation()));
}

RemoteLivePictureSource::RemoteLivePictureSource(RustFFI::RemoteLivePictureSource const* source, u64 generation)
    : m_source(source)
    , m_generation(generation)
{
}

RemoteLivePictureSource::~RemoteLivePictureSource()
{
    RustFFI::media_client_live_picture_source_destroy(m_source);
}

bool RemoteLivePictureSource::has_lost_connection() const
{
    return RustFFI::media_client_live_picture_source_has_lost_connection(m_source);
}

ErrorOr<IPC::TransportHandle> RemoteLivePictureSource::create_feed()
{
    auto channel = TRY(IPC::TransportHandle::create_pair());
    TRY(channel.first.hand_over_to_rust([this](LadybirdIPCTransportHandle handle) {
        RustFFI::media_client_live_picture_source_set_feed(m_source, handle);
    }));
    return move(channel.second);
}

void RemoteLivePictureSource::add_black_picture(Gfx::IntSize size)
{
    if (size.is_empty() || Media::video_frame_exceeds_limits(size.width(), size.height()))
        return;
    RustFFI::media_client_live_picture_source_add_black_picture(m_source, size.width(), size.height());
}

void RemoteLivePictureSource::add_picture(Media::VideoFrame const& picture, MonotonicTime captured_at, Function<void()> on_released)
{
    VERIFY(HeldVideoPicture::can_lend(picture));
    auto* held = new HeldVideoPicture { picture, move(on_released) };
    auto ffi_picture = held->to_ffi();
    RustFFI::media_client_live_picture_source_add_picture(m_source, captured_at.nanoseconds(), &ffi_picture, held, HeldVideoPicture::release);
}

}
