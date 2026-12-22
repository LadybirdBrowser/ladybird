/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/Noncopyable.h>
#include <AK/NonnullOwnPtr.h>
#include <AK/NonnullRefPtr.h>
#include <AK/kmalloc.h>
#include <CameraServer/CameraBackend.h>
#include <LibIPC/ChannelEnd.h>

class PictureFeedServerEndpoint;

namespace CameraServer {

namespace RustFFI {

struct CaptureSession;

}

// One client's camera stream. The session decides which of the camera's frames to keep, converts them into buffers
// that the stream's reader is not reading and lends them to it.
class CaptureSession {
    AK_MAKE_NONCOPYABLE(CaptureSession);
    AK_MAKE_NONMOVABLE(CaptureSession);

public:
    AK_ALLOC_WITH_KMALLOC;

    // These run on the event loop of the thread that made the session, and never after close().
    struct Callbacks {
        AK_ALLOC_WITH_KMALLOC;

        Function<void(u32 width, u32 height, u32 frame_rate)> on_ready;
        Function<void(Camera::CaptureFailure)> on_ended;
    };

    static NonnullOwnPtr<CaptureSession> create(Callbacks, Camera::StreamRequest);
    ~CaptureSession();

    // What the camera's backend tells the session, from any thread. The backend may hold it after the session is gone.
    NonnullRefPtr<CameraStreamListener> listener() const;

    // Lets go of the reader before, even if the new one cannot be connected. A reader of a session that is not ready yet
    // is let go of too.
    void attach_reader(IPC::ChannelEnd<PictureFeedServerEndpoint>);
    void close();

private:
    explicit CaptureSession(RustFFI::CaptureSession const*);

    RustFFI::CaptureSession const* m_session;
};

void prepare_frame_conversion();

}
