/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteBuffer.h>
#include <AK/Function.h>
#include <AK/Noncopyable.h>
#include <AK/NonnullOwnPtr.h>
#include <AK/Time.h>
#include <LibMediaCodecs/CodecID.h>
#include <LibWeb/MediaClient/Forward.h>

namespace Media {

class VideoFrame;

}

namespace MediaClient {

class RemoteVideoEncoder {
    AK_MAKE_NONCOPYABLE(RemoteVideoEncoder);
    AK_MAKE_NONMOVABLE(RemoteVideoEncoder);
    AK_ALLOC_WITH_KMALLOC;

public:
    using OnFrame = Function<void(bool is_keyframe, MonotonicTime captured_at, ByteBuffer)>;

    static NonnullOwnPtr<RemoteVideoEncoder> create(Client const&, Media::CodecID, OnFrame);
    ~RemoteVideoEncoder();

    u64 generation() const { return m_generation; }
    bool has_lost_connection() const;

    static bool takes_picture(Media::VideoFrame const&);
    void encode(Media::VideoFrame const&, MonotonicTime captured_at, bool as_keyframe, Function<void()> on_released);

private:
    RemoteVideoEncoder(RustFFI::RemoteVideoEncoder const*, u64 generation);

    RustFFI::RemoteVideoEncoder const* m_encoder;
    u64 m_generation;
};

}
