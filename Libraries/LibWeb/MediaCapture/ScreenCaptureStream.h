/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Error.h>
#include <AK/Function.h>
#include <AK/NonnullRefPtr.h>
#include <AK/RefCounted.h>
#include <AK/Weakable.h>
#include <LibGfx/Size.h>
#include <LibIPC/ChannelEnd.h>
#include <LibScreenCapture/ScreenCaptureTypes.h>
#include <LibWeb/Export.h>
#include <LibWeb/MediaCapture/ScreenCaptureRustFFI.h>

class PictureFeedServerEndpoint;
class ScreenCaptureServerEndpoint;

namespace Web::MediaCapture {

// A stream of the frames of a display capture session that Hub granted this process, which the client in Rust holds on
// the connection of this thread to the process's ScreenCaptureServer (Libraries/LibScreenCapture/Rust). It says what
// happens on the event loop of the thread that opened it, until it has failed to open, has ended, or is closed.
class WEB_API ScreenCaptureStream final
    : public RefCounted<ScreenCaptureStream>
    , public Weakable<ScreenCaptureStream> {
public:
    using ServerConnector = Function<void(IPC::ChannelEnd<ScreenCaptureServerEndpoint>)>;

    // Installed by the process that reaches Hub, which passes one client on to each ScreenCaptureServer of the process, and
    // drops the client if there is no server.
    static void set_server_connector(ServerConnector);
    // For the client in Rust. False if this thread has no connector.
    static bool connect_to_server(IPC::ChannelEnd<ScreenCaptureServerEndpoint> client);

    enum class OpenFailure : u8 {
        // The session ended before the stream could open, such as when Hub ended it or its source went away.
        SessionEnded,
        TooManyStreams,
        Failed,
        // No server could be reached, or it went away before it answered.
        ServerGone,
    };

    // Fails for a configuration that the server would not take.
    static ErrorOr<NonnullRefPtr<ScreenCaptureStream>> open(u64 session_id, ScreenCapture::StreamConfiguration const&);
    ~ScreenCaptureStream();

    // Closing the last stream of a session ends the session.
    void close();

    // The reader is the end of a picture feed, which gets the stream's frames in place of the reader attached before.
    ErrorOr<void> attach_reader(IPC::ChannelEnd<PictureFeedServerEndpoint> reader);

    // The stream captures its frames at the frame rate for as long as it is open.
    Function<void(ScreenCapture::SurfaceKind, double frame_rate)> on_opened;
    Function<void(OpenFailure)> on_open_failed;
    // From the stream's first frame on, and again whenever the size of its frames changes.
    Function<void(Gfx::IntSize frame_size)> on_size_changed;
    // A muted source shows nothing for now, and the stream has no frames until it is unmuted.
    Function<void(bool muted)> on_muted_changed;
    Function<void()> on_ended;

private:
    ScreenCaptureStream() = default;

    ScreenCapture::RustFFI::CaptureStream const* m_stream { nullptr };
};

}
