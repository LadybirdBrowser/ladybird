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
// The source holds its latest frame and one on its way to the MediaServer. A producer needs that many slots,
// plus those on their way to the source and one to fill.
// https://w3c.github.io/mediacapture-main/#track-source
class VideoPictureSource
    : public RefCounted<VideoPictureSource>
    , public Weakable<VideoPictureSource> {
public:
    static constexpr size_t MAX_HELD_FRAME_COUNT = 2;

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

    virtual Optional<Gfx::IntSize> picture_size() const;

protected:
    VideoPictureSource();
    MediaClient::RemoteLivePictureSource* remote_source() const { return m_remote_source.ptr(); }
    void forget_latest_picture();
    void notify_tracks_about_picture(bool size_changed);

    virtual void did_create_remote_source(MediaClient::RemoteLivePictureSource&) { }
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
};

}
