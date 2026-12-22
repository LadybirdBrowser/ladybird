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
        if (source->m_subscriptions.is_empty())
            source->m_remote_source = nullptr;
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
        m_remote_source = MediaClient::RemoteLivePictureSource::create(*client.value(), [weak_self = make_weak_ptr(), client = client.value()] {
            // Another attempt right after one that did not start a server would only fail again, over and over.
            if (!client->did_server_start()) {
                dbgln("VideoPictureSource: The media server did not start");
                return;
            }
            Core::EventLoop::current().deferred_invoke([weak_self] {
                if (auto self = weak_self.strong_ref())
                    self->ensure_remote_source();
            });
        });
        did_create_remote_source(*m_remote_source);
        for (auto* subscription : m_subscriptions)
            subscription->on_subscribe(*m_remote_source);
    } else if (joining) {
        joining->on_subscribe(*m_remote_source);
    }
}

void VideoPictureSource::add_track(MediaStreamTrack& track)
{
    m_tracks.append(track);
    // NB: The tracks of a lost source end in tasks, and a clone made of one that has yet to end joins the source.
    if (m_is_lost)
        track.media().video_source_ended();
}

void VideoPictureSource::remove_track(MediaStreamTrack& track)
{
    auto had_tracks = !m_tracks.is_empty();
    m_tracks.remove_all_matching([&](auto const& existing) { return !existing || existing.ptr().ptr() == &track; });
    if (had_tracks && m_tracks.is_empty())
        did_lose_last_track();
}

void VideoPictureSource::end_tracks_for_lost_source()
{
    m_is_lost = true;
    // NB: The tracks leave the source as they end, which can be in a task.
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

}
