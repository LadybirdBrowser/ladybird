/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/Noncopyable.h>
#include <AK/NonnullRefPtr.h>
#include <AK/Optional.h>
#include <AK/OwnPtr.h>
#include <AK/RefCounted.h>
#include <AK/RefPtr.h>
#include <AK/Vector.h>
#include <AK/WeakPtr.h>
#include <LibGC/Weak.h>
#include <LibMediaCodecs/VideoFrame.h>
#include <LibWeb/Forward.h>

namespace MediaClient {

class RemoteLivePictureSource;

}

namespace Web::MediaCapture {

// Something that video comes from as pictures, like a camera or a canvas, and the tracks it is the source of. A track
// and its clones share a source, which does its work for as long as any of them is live.
// At most MAX_HELD_FRAME_COUNT frames are held across all tracks. These are the latest, one lent to the MediaServer
// for encoding and one lent to sinks that take pictures. A producer lending frames from a pool needs that many,
// plus those on their way and one to make.
// https://w3c.github.io/mediacapture-main/#track-source
class VideoPictureSource
    : public RefCounted<VideoPictureSource>
    , public Weakable<VideoPictureSource> {
public:
    static constexpr size_t MAX_HELD_FRAME_COUNT = 3;

    class Subscription {
        AK_MAKE_NONCOPYABLE(Subscription);
        AK_MAKE_NONMOVABLE(Subscription);

    public:
        Subscription() = default;
        ~Subscription();

        void subscribe(VideoPictureSource&);
        void unsubscribe();
        VideoPictureSource* source() const { return m_source.ptr(); }

        // Called again when the connection is replaced.
        Function<void(MediaClient::RemoteLivePictureSource const&)> on_subscribe;

    private:
        RefPtr<VideoPictureSource> m_source;
    };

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
    friend class VideoTrackEncoder;
    void ensure_remote_source(Subscription* joining = nullptr);
    void send_latest_picture();

    Vector<GC::Weak<MediaStreamTrack>> m_tracks;
    Optional<Media::VideoFrame> m_latest_frame;
    Vector<Subscription*> m_subscriptions;
    OwnPtr<MediaClient::RemoteLivePictureSource> m_remote_source;
    MonotonicTime m_captured_at;
    bool m_picture_in_flight { false };
    bool m_has_unsent_picture { false };
    bool m_reported_unlendable_picture { false };
    bool m_reported_connection_failure { false };
    size_t m_lent_frame_count { 0 };
    bool m_latest_frame_is_lent { false };
    bool m_lending_is_scheduled { false };
};

}
