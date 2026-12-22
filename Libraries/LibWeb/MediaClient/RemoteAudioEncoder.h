/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteBuffer.h>
#include <AK/Function.h>
#include <AK/Noncopyable.h>
#include <AK/OwnPtr.h>
#include <LibMediaCodecs/CodecID.h>
#include <LibWeb/MediaClient/Forward.h>

namespace MediaClient {

class RemoteAudioEncoder {
    AK_MAKE_NONCOPYABLE(RemoteAudioEncoder);
    AK_MAKE_NONMOVABLE(RemoteAudioEncoder);
    AK_ALLOC_WITH_KMALLOC;

public:
    // Runs on a thread that sends audio, and may run once more while the encoder is destroyed. What it captures is
    // released on either thread.
    using OnPacket = Function<void(u64 first_sample_index, ByteBuffer)>;

    static OwnPtr<RemoteAudioEncoder> create(RemoteLiveAudioSource const&, Media::CodecID, OnPacket, Function<void()> on_refused);
    ~RemoteAudioEncoder();

private:
    explicit RemoteAudioEncoder(RustFFI::RemoteAudioEncoder const*);

    RustFFI::RemoteAudioEncoder const* m_encoder;
};

}
