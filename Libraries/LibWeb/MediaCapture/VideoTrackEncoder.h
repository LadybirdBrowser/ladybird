/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/AtomicRefCounted.h>
#include <AK/ByteBuffer.h>
#include <AK/ConditionVariable.h>
#include <AK/Function.h>
#include <AK/Mutex.h>
#include <AK/NonnullRefPtr.h>
#include <AK/Optional.h>
#include <AK/Span.h>
#include <AK/Time.h>
#include <LibCore/Forward.h>
#include <LibMediaCodecs/CodecID.h>
#include <LibMediaCodecs/VideoFrame.h>
#include <LibThreading/Forward.h>

namespace Web::MediaCapture {

// The encoders of a source's tracks share one, which an encoder holds from taking a frame until it has copied it, so
// that between them they hold at most one of the source's frames besides the latest.
class VideoFrameCopyLock final : public AtomicRefCounted<VideoFrameCopyLock> {
public:
    static NonnullRefPtr<VideoFrameCopyLock> create() { return adopt_ref(*new VideoFrameCopyLock); }

    Mutex& mutex() { return m_mutex; }

private:
    VideoFrameCopyLock() = default;

    Mutex m_mutex;
};

// Encodes off the main thread, replacing any queued frame with the newest one to avoid a backlog.
class VideoTrackEncoder final : public AtomicRefCounted<VideoTrackEncoder> {
public:
    // Called on the thread the encoder was created on, with each frame in turn.
    using OnFrame = Function<void(Media::CodecID, bool is_key_frame, MonotonicTime captured_at, ByteBuffer)>;

    // Supported codecs, in preference order.
    static ReadonlySpan<Media::CodecID> supported_codecs();

    static NonnullRefPtr<VideoTrackEncoder> create(Media::CodecID, NonnullRefPtr<VideoFrameCopyLock>, OnFrame);
    ~VideoTrackEncoder();

    void encode(Media::VideoFrame, MonotonicTime captured_at);
    void discard_pending_frame();
    void request_key_frame();
    // Stops frame delivery. Call on the creating thread before releasing the last reference.
    void stop();

private:
    VideoTrackEncoder(Media::CodecID, NonnullRefPtr<VideoFrameCopyLock>, OnFrame);

    void run();

    Media::CodecID const m_codec;
    NonnullRefPtr<VideoFrameCopyLock> const m_frame_copy_lock;

    Mutex m_mutex;
    ConditionVariable m_wake { m_mutex };
    Optional<Media::VideoFrame> m_pending_frame;
    MonotonicTime m_pending_captured_at;
    bool m_key_frame_is_wanted { true };
    bool m_is_stopping { false };

    // Only used on the thread the encoder was created on.
    OnFrame m_on_frame;

    NonnullRefPtr<Core::WeakEventLoopReference> m_event_loop;
};

}
