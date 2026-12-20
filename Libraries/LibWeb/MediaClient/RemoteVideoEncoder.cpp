/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/MediaClient/Client.h>
#include <LibWeb/MediaClient/HeldVideoPicture.h>
#include <LibWeb/MediaClient/RemoteVideoEncoder.h>

namespace MediaClient {

NonnullOwnPtr<RemoteVideoEncoder> RemoteVideoEncoder::create(Client const& client, Media::CodecID codec, OnFrame on_frame)
{
    auto const* encoder = RustFFI::media_client_video_encoder_create(
        client.m_client, to_underlying(codec), new OnFrame(move(on_frame)),
        [](void* context, bool is_keyframe, i64 captured_at, ReadonlyBytes data) {
            (*static_cast<OnFrame*>(context))(is_keyframe, MonotonicTime {} + AK::Duration::from_nanoseconds(captured_at), MUST(ByteBuffer::copy(data)));
        },
        [](void* context) { delete static_cast<OnFrame*>(context); });
    VERIFY(encoder);
    return adopt_own(*new RemoteVideoEncoder(encoder, client.generation()));
}

RemoteVideoEncoder::RemoteVideoEncoder(RustFFI::RemoteVideoEncoder const* encoder, u64 generation)
    : m_encoder(encoder)
    , m_generation(generation)
{
}

RemoteVideoEncoder::~RemoteVideoEncoder()
{
    RustFFI::media_client_video_encoder_destroy(m_encoder);
}

bool RemoteVideoEncoder::has_lost_connection() const
{
    return RustFFI::media_client_video_encoder_has_lost_connection(m_encoder);
}

bool RemoteVideoEncoder::takes_picture(Media::VideoFrame const& picture)
{
    return HeldVideoPicture::can_lend(picture);
}

void RemoteVideoEncoder::encode(Media::VideoFrame const& picture, MonotonicTime captured_at, bool as_keyframe, Function<void()> on_released)
{
    VERIFY(takes_picture(picture));
    auto* held = new HeldVideoPicture { picture, move(on_released) };
    auto ffi_picture = held->to_ffi();
    RustFFI::media_client_video_encoder_encode(m_encoder, captured_at.nanoseconds(), as_keyframe, &ffi_picture, held, HeldVideoPicture::release);
}

}
