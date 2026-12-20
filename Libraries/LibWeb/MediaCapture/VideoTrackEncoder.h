/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteBuffer.h>
#include <AK/Function.h>
#include <AK/NonnullRefPtr.h>
#include <AK/Optional.h>
#include <AK/OwnPtr.h>
#include <AK/RefCounted.h>
#include <AK/Span.h>
#include <AK/Time.h>
#include <AK/Vector.h>
#include <AK/WeakPtr.h>
#include <LibMediaCodecs/CodecID.h>
#include <LibMediaCodecs/VideoFrame.h>

namespace MediaClient {

class RemoteVideoEncoder;

}

namespace Web::MediaCapture {

class VideoTrackEncoder;

// The encoders of a source's tracks take turns to lend the MediaServer a frame, so that between them they have at most
// one of the source's frames on its way there.
class VideoFrameLendingQueue final : public RefCounted<VideoFrameLendingQueue> {
public:
    static NonnullRefPtr<VideoFrameLendingQueue> create() { return adopt_ref(*new VideoFrameLendingQueue); }

    // The encoder's turn comes once no frame is on its way, after the encoders that waited before it.
    void wait_for_turn(VideoTrackEncoder&);
    void stop_waiting(VideoTrackEncoder&);
    // The frame that was lent in the last turn has come back.
    void frame_came_back();

private:
    VideoFrameLendingQueue() = default;

    void give_turns();

    Vector<WeakPtr<VideoTrackEncoder>> m_waiting_encoders;
    bool m_a_frame_is_lent { false };
    bool m_is_giving_turns { false };
};

// Has a track's pictures encoded in the MediaServer. A picture that waits for its turn is replaced by the one after
// it, so that there is no backlog.
class VideoTrackEncoder final
    : public RefCounted<VideoTrackEncoder>
    , public Weakable<VideoTrackEncoder> {
public:
    // Called on the thread the encoder was created on, with each frame in turn.
    using OnFrame = Function<void(Media::CodecID, bool is_key_frame, MonotonicTime captured_at, ByteBuffer)>;

    // Supported codecs, in preference order.
    static ReadonlySpan<Media::CodecID> supported_codecs();

    static NonnullRefPtr<VideoTrackEncoder> create(Media::CodecID, NonnullRefPtr<VideoFrameLendingQueue>, OnFrame);
    ~VideoTrackEncoder();

    void encode(Media::VideoFrame, MonotonicTime captured_at);
    void discard_pending_frame();
    void request_key_frame();
    // Stops frame delivery. Call on the creating thread before releasing the last reference.
    void stop();

private:
    VideoTrackEncoder(Media::CodecID, NonnullRefPtr<VideoFrameLendingQueue>, OnFrame);

    friend class VideoFrameLendingQueue;
    // Called when the encoder's turn comes. Returns whether a frame is on its way to the MediaServer now.
    bool lend_pending_frame();

    Media::CodecID const m_codec;
    NonnullRefPtr<VideoFrameLendingQueue> const m_lending_queue;

    OwnPtr<MediaClient::RemoteVideoEncoder> m_remote_encoder;
    Optional<Media::VideoFrame> m_pending_frame;
    MonotonicTime m_pending_captured_at;
    bool m_key_frame_is_wanted { true };
    bool m_reported_unlendable_picture { false };
    bool m_reported_connection_failure { false };
    OnFrame m_on_frame;
};

}
