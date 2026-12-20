/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Debug.h>
#include <LibCore/EventLoop.h>
#include <LibGC/WeakInlines.h>
#include <LibWeb/MediaCapture/MediaStreamTrack.h>
#include <LibWeb/MediaCapture/VideoPictureSource.h>
#include <LibWeb/MediaClient/Client.h>
#include <LibWeb/MediaClient/HeldVideoPicture.h>
#include <LibWeb/MediaClient/RemoteLivePictureSource.h>

namespace Web::MediaCapture {

VideoPictureSource::VideoPictureSource() = default;
VideoPictureSource::~VideoPictureSource() = default;

VideoPictureSource::Subscription::~Subscription()
{
    unsubscribe();
}

void VideoPictureSource::Subscription::subscribe(VideoPictureSource& source)
{
    VERIFY(!m_source);
    m_source = source;
    source.m_subscriptions.append(this);
    source.ensure_remote_source(this);
}

void VideoPictureSource::Subscription::unsubscribe()
{
    if (auto source = move(m_source)) {
        source->m_subscriptions.remove_first_matching([&](auto* subscription) { return subscription == this; });
        if (source->m_subscriptions.is_empty()) {
            source->m_remote_source = nullptr;
            source->m_has_unsent_picture = false;
        }
    }
}

void VideoPictureSource::ensure_remote_source(Subscription* joining)
{
    if (m_subscriptions.is_empty())
        return;
    auto client = MediaClient::Client::acquire();
    if (client.is_error()) {
        if (!m_reported_connection_failure) {
            dbgln("VideoPictureSource: Unable to reach the media server: {}", client.error());
            m_reported_connection_failure = true;
        }
        m_remote_source = nullptr;
        return;
    }

    if (!m_remote_source || m_remote_source->has_lost_connection() || m_remote_source->generation() != client.value()->generation()) {
        m_remote_source = MediaClient::RemoteLivePictureSource::create(*client.value());
        for (auto* subscription : m_subscriptions)
            subscription->on_subscribe(*m_remote_source);
        if (!m_has_unsent_picture)
            m_captured_at = MonotonicTime::now();
        m_has_unsent_picture = m_latest_frame.has_value();
    } else if (joining) {
        joining->on_subscribe(*m_remote_source);
    }
    send_latest_picture();
}

void VideoPictureSource::send_latest_picture()
{
    if (m_picture_in_flight || !m_remote_source || !m_has_unsent_picture || !m_latest_frame.has_value())
        return;
    m_has_unsent_picture = false;
    if (!MediaClient::HeldVideoPicture::can_lend(*m_latest_frame)) {
        if (!m_reported_unlendable_picture) {
            dbgln("VideoPictureSource: Dropping pictures that can't be lent to the media server");
            m_reported_unlendable_picture = true;
        }
        return;
    }
    m_picture_in_flight = true;
    m_remote_source->add_picture(*m_latest_frame, m_captured_at, [weak_self = make_weak_ptr()] {
        if (auto self = weak_self.strong_ref()) {
            self->m_picture_in_flight = false;
            self->send_latest_picture();
        }
    });
}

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
    if (!has_tracks() && m_subscriptions.is_empty())
        return;
    auto size_changed = !m_latest_frame.has_value() || m_latest_frame->size() != frame.size();
    auto tracks = m_tracks;
    m_latest_frame = move(frame);
    m_captured_at = captured_at;
    m_has_unsent_picture = !m_subscriptions.is_empty();
    ensure_remote_source();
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
