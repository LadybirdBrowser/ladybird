/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibMediaClient/Client.h>
#include <LibMediaClient/RemoteLiveSource.h>
#include <LibMediaClient/RemotePlaybackManager.h>

namespace MediaClient {

NonnullRefPtr<RemoteLiveSource> RemoteLiveSource::create(RemotePlaybackManager& playback_manager)
{
    RefPtr<Client> client = playback_manager.client();
    u64 id = client ? client->allocate_id() : 0;
    auto source = adopt_ref(*new RemoteLiveSource(client, playback_manager.session_id(), id));
    if (!source->can_send()) {
        source->m_added->reject(media_server_gone_error());
        return source;
    }
    playback_manager.add_live_source({}, source);
    return source;
}

NonnullRefPtr<RemoteLiveSource> RemoteLiveSource::create_for_audio(RemotePlaybackManager& playback_manager, u32 sample_rate, u8 channel_count, Utf16String const& label)
{
    auto source = create(playback_manager);
    if (source->can_send())
        source->m_client->async_add_live_audio_source(source->m_session_id, source->m_id, sample_rate, channel_count, label);
    return source;
}

NonnullRefPtr<RemoteLiveSource> RemoteLiveSource::create_for_video(RemotePlaybackManager& playback_manager, Utf16String const& label)
{
    auto source = create(playback_manager);
    if (source->can_send())
        source->m_client->async_add_live_video_source(source->m_session_id, source->m_id, label);
    return source;
}

RemoteLiveSource::RemoteLiveSource(RefPtr<Client> client, u64 session_id, u64 id)
    : m_client(move(client))
    , m_session_id(session_id)
    , m_id(id)
    , m_added(AddedPromise::construct())
{
}

RemoteLiveSource::~RemoteLiveSource() = default;

bool RemoteLiveSource::can_send() const
{
    return m_client && m_client->is_open();
}

void RemoteLiveSource::push_audio(MonotonicTime captured_at, ReadonlyBytes interleaved_samples)
{
    if (can_send())
        m_client->async_add_to_live_audio_source(m_session_id, m_id, captured_at, interleaved_samples);
}

void RemoteLiveSource::push_video_frame(Media::CodecID codec_id, bool is_keyframe, MonotonicTime captured_at, ReadonlyBytes data)
{
    if (can_send())
        m_client->async_add_to_live_video_source(m_session_id, m_id, codec_id, is_keyframe, captured_at, data);
}

void RemoteLiveSource::end()
{
    if (can_send())
        m_client->async_end_live_source(m_session_id, m_id);
}

void RemoteLiveSource::set_enabled(bool enabled, Optional<Gfx::IntSize> picture_size)
{
    if (can_send())
        m_client->async_set_live_source_enabled(m_session_id, m_id, enabled, picture_size);
}

void RemoteLiveSource::connection_lost(Badge<RemotePlaybackManager>)
{
    m_client = nullptr;
    if (!m_added->is_resolved() && !m_added->is_rejected())
        m_added->reject(media_server_gone_error());
}

void RemoteLiveSource::removed(Badge<RemotePlaybackManager>)
{
    if (!m_added->is_resolved() && !m_added->is_rejected())
        m_added->reject(Media::DecoderError::with_description(Media::DecoderErrorCategory::Aborted, "The live source was removed"sv));
}

void RemoteLiveSource::track_added(Badge<RemotePlaybackManager>, Media::Track track)
{
    m_added->resolve(move(track));
}

void RemoteLiveSource::failed(Badge<RemotePlaybackManager>, Media::DecoderError error)
{
    m_added->reject(move(error));
}

void RemoteLiveSource::keyframe_needed(Badge<RemotePlaybackManager>)
{
    if (on_keyframe_needed)
        on_keyframe_needed();
}

}
