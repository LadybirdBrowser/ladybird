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
// However many tracks and encoders there are, at most MAX_HELD_FRAME_COUNT frames are held: the latest, and one that an
// encoder is copying. A producer lending frames from a pool needs that many, plus those on their way and one to make.
// https://w3c.github.io/mediacapture-main/#track-source
class VideoPictureSource : public RefCounted<VideoPictureSource> {
public:
    static constexpr size_t MAX_HELD_FRAME_COUNT = 2;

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

protected:
    VideoPictureSource();

    virtual void did_gain_first_track() { }
    virtual void did_lose_last_track() { }

private:
    Vector<GC::Weak<MediaStreamTrack>> m_tracks;
    Optional<Media::VideoFrame> m_latest_frame;
    NonnullRefPtr<VideoFrameCopyLock> m_frame_copy_lock;
};

}
