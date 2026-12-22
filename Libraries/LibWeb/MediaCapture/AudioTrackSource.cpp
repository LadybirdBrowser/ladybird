/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Atomic.h>
#include <AK/AtomicRefCounted.h>
#include <AK/Mutex.h>
#include <LibCore/EventLoop.h>
#include <LibMediaCodecs/Limits.h>
#include <LibWeb/MediaCapture/AudioTrackSource.h>
#include <LibWeb/MediaCapture/TrackMedia.h>
#include <LibWeb/MediaClient/Client.h>
#include <LibWeb/MediaClient/RemoteLiveAudioSource.h>

namespace Web::MediaCapture {

// What the producing thread needs to give the samples to the MediaServer without waiting for the main thread.
struct AudioDeliveryState final : public AtomicRefCounted<AudioDeliveryState> {
    AK_ALLOC_WITH_KMALLOC;

    RefPtr<Core::WeakEventLoopReference> main_loop;
    // Only the main thread looks up the source.
    WeakPtr<AudioTrackSource> source;

    // Only the producing thread advances the clock.
    AK::Duration next_start;
    Atomic<bool> has_asked_for_feed { false };

    Mutex feed_mutex;
    OwnPtr<MediaClient::LiveAudioFeed> feed;
};

AudioTrackSource::AudioTrackSource(AudioFrameFanout& fanout)
    : m_fanout(fanout)
    , m_sink(adopt_ref(*new AudioFrameSink))
    , m_delivery_state(adopt_ref(*new AudioDeliveryState))
{
    m_delivery_state->main_loop = Core::EventLoop::current_weak();
    m_delivery_state->source = make_weak_ptr();
    m_sink->on_frames = [state = m_delivery_state](float const* samples, size_t frames, u8 channels, u32 rate, MonotonicTime captured_at) {
        if (Media::audio_sample_rate_is_outside_limits(rate) || channels == 0 || channels > 32)
            return;

        auto start = state->next_start;
        state->next_start += AK::Duration::from_time_units(static_cast<i64>(frames), 1, rate);

        {
            MutexLocker locker(state->feed_mutex);
            if (state->feed) {
                state->feed->add_samples(captured_at, start, rate, channels, { samples, frames * channels * sizeof(float) });
                return;
            }
        }

        // There was no MediaServer to connect to when the main thread last tried.
        if (state->has_asked_for_feed.exchange(true))
            return;
        state->main_loop->deferred_invoke([state] {
            state->has_asked_for_feed = false;
            if (auto source = state->source.strong_ref())
                source->ensure_remote_source();
        });
    };
    m_fanout->add_sink(m_sink);
}

AudioTrackSource::~AudioTrackSource()
{
    m_fanout->remove_sink(m_sink);
}

AudioTrackSource::Subscription::Subscription(AudioTrackSource& source, Function<void(MediaClient::RemoteLiveAudioSource const&)> on_subscribe)
    : m_source(source)
    , m_on_subscribe(move(on_subscribe))
{
    source.m_subscriptions.append(this);
    source.ensure_remote_source(this);
}

AudioTrackSource::Subscription::~Subscription()
{
    m_source->m_subscriptions.remove_first_matching([this](auto* subscription) { return subscription == this; });
}

void AudioTrackSource::set_remote_source(OwnPtr<MediaClient::RemoteLiveAudioSource> remote_source)
{
    m_remote_source = move(remote_source);
    OwnPtr<MediaClient::LiveAudioFeed> feed;
    if (m_remote_source)
        feed = m_remote_source->acquire_feed();
    MutexLocker locker(m_delivery_state->feed_mutex);
    swap(m_delivery_state->feed, feed);
}

void AudioTrackSource::ensure_remote_source(Subscription* joining)
{
    if (m_remote_source) {
        if (joining)
            joining->m_on_subscribe(*m_remote_source);
        return;
    }
    auto client = MediaClient::Client::acquire();
    if (client.is_error())
        return;

    set_remote_source(MediaClient::RemoteLiveAudioSource::create(*client.value(), [weak_self = make_weak_ptr(), client = client.value()] {
        // NB: This callback goes with the source.
        auto may_reconnect = client->did_server_start();
        if (auto self = weak_self.strong_ref()) {
            self->set_remote_source(nullptr);
            if (may_reconnect)
                self->ensure_remote_source();
        }
    }));
    if (!m_remote_source)
        return;
    for (auto* subscription : m_subscriptions)
        subscription->m_on_subscribe(*m_remote_source);
}

}
