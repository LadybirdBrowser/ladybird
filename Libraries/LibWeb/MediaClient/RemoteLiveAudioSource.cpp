/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/MediaClient/Client.h>
#include <LibWeb/MediaClient/RemoteLiveAudioSource.h>

namespace MediaClient {

OwnPtr<RemoteLiveAudioSource> RemoteLiveAudioSource::create(Client const& client, Function<void()> on_connection_lost)
{
    auto* source = RustFFI::media_client_live_audio_source_create(
        client.m_client, new Function<void()>(move(on_connection_lost)),
        [](void* context) { (*static_cast<Function<void()>*>(context))(); },
        [](void* context) { delete static_cast<Function<void()>*>(context); });
    if (!source)
        return {};
    return adopt_own(*new RemoteLiveAudioSource(source));
}

RemoteLiveAudioSource::RemoteLiveAudioSource(RustFFI::RemoteLiveAudioSource const* source)
    : m_source(source)
{
}

RemoteLiveAudioSource::~RemoteLiveAudioSource()
{
    RustFFI::media_client_live_audio_source_destroy(m_source);
}

NonnullOwnPtr<LiveAudioFeed> RemoteLiveAudioSource::acquire_feed() const
{
    return adopt_own(*new LiveAudioFeed(RustFFI::media_client_live_audio_source_acquire_feed(m_source)));
}

LiveAudioFeed::LiveAudioFeed(RustFFI::LiveAudioFeed const* feed)
    : m_feed(feed)
{
}

LiveAudioFeed::~LiveAudioFeed()
{
    RustFFI::media_client_live_audio_feed_release(m_feed);
}

void LiveAudioFeed::add_samples(MonotonicTime captured_at, AK::Duration start_time, u32 sample_rate, u8 channel_count, ReadonlyBytes samples)
{
    RustFFI::media_client_live_audio_feed_add_samples(m_feed, captured_at.nanoseconds(), start_time.to_nanoseconds(), sample_rate, channel_count, samples);
}

}
