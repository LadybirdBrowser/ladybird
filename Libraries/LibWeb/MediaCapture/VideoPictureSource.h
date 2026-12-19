/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/NonnullRefPtr.h>
#include <AK/Optional.h>
#include <AK/RefCounted.h>
#include <AK/Vector.h>
#include <LibGC/Weak.h>
#include <LibMediaCodecs/VideoFrame.h>
#include <LibWeb/Forward.h>
#include <LibWeb/MediaCapture/VideoTrackEncoder.h>

namespace Web::MediaCapture {

// Something that video comes from as pictures, like a camera or a canvas, and the tracks it is the source of. A track
// and its clones share a source, which does its work for as long as any of them is live.
// However many tracks, encoders and sinks there are, at most MAX_HELD_FRAME_COUNT frames are held: the latest, one that
// an encoder is copying, and one lent to the sinks that take pictures, which another process has not copied yet. A
// producer lending frames from a pool needs that many, plus those on their way and one to make.
// https://w3c.github.io/mediacapture-main/#track-source
class VideoPictureSource : public RefCounted<VideoPictureSource> {
public:
    static constexpr size_t MAX_HELD_FRAME_COUNT = 3;

    virtual ~VideoPictureSource();

    void add_track(MediaStreamTrack&);
    void remove_track(MediaStreamTrack&);
    bool has_tracks() const { return !m_tracks.is_empty(); }

    void deliver(Media::VideoFrame, MonotonicTime captured_at);
    void end_tracks();
    void set_tracks_muted(bool);
    // End tracks for a lost source and notify their pages in a task.
    void end_tracks_for_lost_source();

    Optional<Media::VideoFrame> const& latest_frame() const { return m_latest_frame; }
    NonnullRefPtr<VideoFrameCopyLock> const& frame_copy_lock() const { return m_frame_copy_lock; }

    // The sinks that take pictures are lent the latest frame, and only while they hold no other.
    bool may_lend_latest_frame() const { return m_lent_frame_count == 0 || m_latest_frame_is_lent; }
    void did_lend_latest_frame();
    // A sink let go of a frame it was lent. The sinks that want the latest are given it in a task.
    void lent_frame_returned();

protected:
    VideoPictureSource();

    virtual void did_gain_first_track() { }
    virtual void did_lose_last_track() { }

private:
    Vector<GC::Weak<MediaStreamTrack>> m_tracks;
    Optional<Media::VideoFrame> m_latest_frame;
    NonnullRefPtr<VideoFrameCopyLock> m_frame_copy_lock;
    size_t m_lent_frame_count { 0 };
    bool m_latest_frame_is_lent { false };
    bool m_lending_is_scheduled { false };
};

}
