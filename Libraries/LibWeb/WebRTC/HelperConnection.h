/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/NonnullRefPtr.h>
#include <AK/Optional.h>
#include <AK/Span.h>
#include <AK/Types.h>
#include <LibIPC/ThreadSafeMessagePoster.h>

namespace Web::WebRTC {

// The connection to the WebRTC helper, as the media of a peer connection uses it. Any thread may send through it, and
// what it sends once the helper is gone is dropped.
class HelperConnection {
public:
    // The connection to the helper that is running, if there is one. Only the thread of the peer connections may ask.
    static Optional<HelperConnection> existing();

    void add_audio_track(u64 pc_id, u64 sender_id) const;
    void add_video_track(u64 pc_id, u64 sender_id, ReadonlySpan<StringView> sendable_codecs) const;
    void remove_track(u64 pc_id, u64 sender_id) const;
    void send_encoded_audio_frame(u64 sender_id, u32 duration_micros, ReadonlyBytes payload) const;
    void send_encoded_video_frame(u64 sender_id, u32 duration_micros, ReadonlyBytes payload) const;
    void request_key_frame(u64 pc_id, u64 receiver_id) const;

private:
    explicit HelperConnection(NonnullRefPtr<IPC::ThreadSafeMessagePoster> message_poster)
        : m_message_poster(move(message_poster))
    {
    }

    NonnullRefPtr<IPC::ThreadSafeMessagePoster> m_message_poster;
};

}
