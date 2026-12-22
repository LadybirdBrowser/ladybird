/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/Noncopyable.h>
#include <AK/Optional.h>
#include <AK/Span.h>
#include <AK/StdLibExtras.h>
#include <AK/Types.h>
#include <LibIPC/ChannelEnd.h>
#include <LibWeb/Export.h>

class WebRTCClientServerEndpoint;

namespace Web::WebRTC {

struct RustHelperConnection;

// The connection to the WebRTC helper, as the media of a peer connection uses it. Any thread may send through it, and
// what it sends once the helper is gone is dropped.
class HelperConnection {
    AK_MAKE_NONCOPYABLE(HelperConnection);

public:
    // Has the Browser launch a helper that serves the client. If it does not, the client is dropped, which this process
    // hears of as of a helper that died.
    using Launcher = Function<void(IPC::ChannelEnd<WebRTCClientServerEndpoint> client)>;
    WEB_API static void set_launcher(Launcher);

    // The connection to the helper that is running, if there is one. Only the thread of the peer connections may ask.
    static Optional<HelperConnection> existing();

    HelperConnection(HelperConnection&& other)
        : m_connection(exchange(other.m_connection, nullptr))
    {
    }

    ~HelperConnection();

    void add_audio_track(u64 pc_id, u64 sender_id) const;
    void add_video_track(u64 pc_id, u64 sender_id, ReadonlySpan<StringView> sendable_codecs) const;
    void remove_track(u64 pc_id, u64 sender_id) const;
    void send_encoded_audio_frame(u64 sender_id, u32 duration_micros, ReadonlyBytes payload) const;
    void send_encoded_video_frame(u64 sender_id, u32 duration_micros, ReadonlyBytes payload) const;
    void request_key_frame(u64 pc_id, u64 receiver_id) const;

private:
    explicit HelperConnection(RustHelperConnection const* connection_with_one_reference)
        : m_connection(connection_with_one_reference)
    {
    }

    RustHelperConnection const* m_connection { nullptr };
};

}
