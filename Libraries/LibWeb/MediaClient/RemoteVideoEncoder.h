/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/Noncopyable.h>
#include <AK/NonnullOwnPtr.h>
#include <AK/Span.h>
#include <AK/Time.h>
#include <LibMediaCodecs/CodecID.h>
#include <LibWeb/MediaClient/Forward.h>

namespace MediaClient {

class RemoteVideoEncoder {
    AK_MAKE_NONCOPYABLE(RemoteVideoEncoder);
    AK_MAKE_NONMOVABLE(RemoteVideoEncoder);
    AK_ALLOC_WITH_KMALLOC;

public:
    // The bytes are only valid during the call.
    using OnFrame = Function<void(bool is_keyframe, MonotonicTime captured_at, ReadonlyBytes)>;

    static NonnullOwnPtr<RemoteVideoEncoder> create(RemoteLivePictureSource const&, Media::CodecID, OnFrame);
    ~RemoteVideoEncoder();

    void request_keyframe();

private:
    explicit RemoteVideoEncoder(RustFFI::RemoteVideoEncoder const*);

    RustFFI::RemoteVideoEncoder const* m_encoder;
};

}
