/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/MediaClient/RemoteAudioEncoder.h>
#include <LibWeb/MediaClient/RemoteLiveAudioSource.h>

namespace MediaClient {

OwnPtr<RemoteAudioEncoder> RemoteAudioEncoder::create(RemoteLiveAudioSource const& source, Media::CodecID codec, OnPacket on_packet, Function<void()> on_refused)
{
    auto const* encoder = RustFFI::media_client_audio_encoder_create(
        &source.rust_source(), to_underlying(codec),
        new OnPacket(move(on_packet)),
        [](void* context, u64 first_sample_index, ReadonlyBytes data) {
            (*static_cast<OnPacket*>(context))(first_sample_index, MUST(ByteBuffer::copy(data)));
        },
        [](void* context) { delete static_cast<OnPacket*>(context); },
        new Function<void()>(move(on_refused)),
        [](void* context) { (*static_cast<Function<void()>*>(context))(); },
        [](void* context) { delete static_cast<Function<void()>*>(context); });
    if (!encoder)
        return {};
    return adopt_own(*new RemoteAudioEncoder(encoder));
}

RemoteAudioEncoder::RemoteAudioEncoder(RustFFI::RemoteAudioEncoder const* encoder)
    : m_encoder(encoder)
{
}

RemoteAudioEncoder::~RemoteAudioEncoder()
{
    RustFFI::media_client_audio_encoder_destroy(m_encoder);
}

}
