/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCore/EventLoop.h>
#include <LibGC/WeakInlines.h>
#include <LibWeb/MediaCapture/MediaStreamTrack.h>
#include <LibWeb/MediaCapture/VideoPictureSource.h>

namespace Web::MediaCapture {

VideoPictureSource::VideoPictureSource()
    : m_frame_lending_queue(VideoFrameLendingQueue::create())
{
}

VideoPictureSource::~VideoPictureSource() = default;

void VideoPictureSource::add_track(MediaStreamTrack& track)
{
    m_tracks.append(track);
    if (m_tracks.size() == 1)
        did_gain_first_track();
}

void VideoPictureSource::remove_track(MediaStreamTrack& track)
{
    auto had_tracks = !m_tracks.is_empty();
    m_tracks.remove_all_matching([&](auto const& existing) { return !existing || existing.ptr().ptr() == &track; });
    if (had_tracks && m_tracks.is_empty()) {
        m_latest_frame = {};
        m_latest_frame_is_lent = false;
        did_lose_last_track();
    }
}

void VideoPictureSource::deliver(Media::VideoFrame frame, MonotonicTime captured_at)
{
    if (!has_tracks())
        return;
    auto size_changed = !m_latest_frame.has_value() || m_latest_frame->size() != frame.size();
    auto tracks = m_tracks;
    // NB: The encoders let go of the latest frame before it is replaced, so that at most MAX_HELD_FRAME_COUNT are held.
    for (auto const& track : tracks) {
        if (track)
            track->media().discard_pending_video_frames();
    }
    m_latest_frame = move(frame);
    m_latest_frame_is_lent = false;
    // A track may stop, and so leave, while it is given the frame.
    for (auto const& track : tracks) {
        if (track)
            track->media().source_delivered_video_picture(captured_at, size_changed);
    }
}

void VideoPictureSource::did_lend_latest_frame()
{
    VERIFY(may_lend_latest_frame());
    ++m_lent_frame_count;
    m_latest_frame_is_lent = true;
}

void VideoPictureSource::lent_frame_returned()
{
    VERIFY(m_lent_frame_count > 0);
    --m_lent_frame_count;
    // NB: A sink can let go of a frame while it is given one.
    if (m_lending_is_scheduled)
        return;
    m_lending_is_scheduled = true;
    Core::deferred_invoke([self = NonnullRefPtr { *this }] {
        self->m_lending_is_scheduled = false;
        auto tracks = self->m_tracks;
        for (auto const& track : tracks) {
            if (track)
                track->media().give_latest_video_picture_to_sinks();
        }
    });
}

void VideoPictureSource::end_tracks_for_lost_source()
{
    // NB: The tracks leave the source as they end, which can be in a task. The frames go before that.
    m_latest_frame = {};
    m_latest_frame_is_lent = false;
    auto tracks = m_tracks;
    for (auto const& track : tracks) {
        if (track)
            track->media().video_source_ended();
    }
}

void VideoPictureSource::set_tracks_muted(bool muted)
{
    auto tracks = m_tracks;
    for (auto const& track : tracks) {
        if (track)
            track->set_muted(muted);
    }
}

void VideoPictureSource::end_tracks()
{
    m_latest_frame = {};
    m_latest_frame_is_lent = false;
    auto tracks = move(m_tracks);
    for (auto const& track : tracks) {
        if (track)
            track->end();
    }
    if (!tracks.is_empty())
        did_lose_last_track();
}

}
