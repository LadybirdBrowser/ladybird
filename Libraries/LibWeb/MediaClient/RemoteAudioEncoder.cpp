/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/MediaClient/RemoteAudioEncoder.h>
#include <LibWeb/MediaClient/RemoteLiveAudioSource.h>

namespace MediaClient {

NonnullOwnPtr<RemoteAudioEncoder> RemoteAudioEncoder::create(RemoteLiveAudioSource const& source, Media::CodecID codec, OnFrame on_frame, Function<void()> on_refused)
{
    struct Callbacks {
        AK_ALLOC_WITH_KMALLOC;

        OnFrame on_frame;
        Function<void()> on_refused;
    };
    auto const* encoder = RustFFI::media_client_audio_encoder_create(
        &source.rust_source(), to_underlying(codec), new Callbacks { move(on_frame), move(on_refused) },
        [](void* context, u64 first_sample_index, ReadonlyBytes data) {
            static_cast<Callbacks*>(context)->on_frame(first_sample_index, MUST(ByteBuffer::copy(data)));
        },
        [](void* context) { static_cast<Callbacks*>(context)->on_refused(); },
        [](void* context) { delete static_cast<Callbacks*>(context); });
    VERIFY(encoder);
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
