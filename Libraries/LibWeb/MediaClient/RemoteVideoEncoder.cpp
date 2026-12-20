/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/MediaClient/RemoteLivePictureSource.h>
#include <LibWeb/MediaClient/RemoteVideoEncoder.h>

namespace MediaClient {

NonnullOwnPtr<RemoteVideoEncoder> RemoteVideoEncoder::create(RemoteLivePictureSource const& source, Media::CodecID codec, OnFrame on_frame)
{
    auto const* encoder = RustFFI::media_client_video_encoder_create(
        &source.rust_source(), to_underlying(codec), new OnFrame(move(on_frame)),
        [](void* context, bool is_keyframe, i64 captured_at, ReadonlyBytes data) {
            (*static_cast<OnFrame*>(context))(is_keyframe, MonotonicTime {} + AK::Duration::from_nanoseconds(captured_at), MUST(ByteBuffer::copy(data)));
        },
        [](void* context) { delete static_cast<OnFrame*>(context); });
    VERIFY(encoder);
    return adopt_own(*new RemoteVideoEncoder(encoder));
}

RemoteVideoEncoder::RemoteVideoEncoder(RustFFI::RemoteVideoEncoder const* encoder)
    : m_encoder(encoder)
{
}

RemoteVideoEncoder::~RemoteVideoEncoder()
{
    RustFFI::media_client_video_encoder_destroy(m_encoder);
}

void RemoteVideoEncoder::request_keyframe()
{
    RustFFI::media_client_video_encoder_request_keyframe(m_encoder);
}

}
