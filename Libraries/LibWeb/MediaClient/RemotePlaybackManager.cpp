/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/MediaClient/RemotePlaybackManager.h>

namespace MediaClient {

AK::Duration duration_from_ffi(AK::SharedMemoryCodec<AK::Duration>::Representation duration)
{
    return AK::SharedMemoryCodec<AK::Duration>::decode(duration).value_or(AK::Duration::zero());
}

OwnedRemotePlaybackManager OwnedRemotePlaybackManager::create(Audio::PlaybackGroupId audio_group, PlaybackMode mode)
{
    return OwnedRemotePlaybackManager(RustFFI::media_client_playback_manager_create(audio_group.value(), mode));
}

OwnedRemotePlaybackManager::~OwnedRemotePlaybackManager()
{
    if (m_playback_manager)
        RustFFI::media_client_playback_manager_destroy(m_playback_manager);
}

Compositing::VideoSinkHandle RemotePlaybackManager::reserve_video_sink_handle(u64 video_track_identifier) const
{
    return Compositing::VideoSinkHandle { RustFFI::media_client_playback_manager_reserve_video_sink_handle(m_playback_manager, video_track_identifier) };
}

void RemotePlaybackManager::disable_video_sink_by_handle(Compositing::VideoSinkHandle handle) const
{
    RustFFI::media_client_playback_manager_disable_video_sink_by_handle(m_playback_manager, handle.value());
}

void RemotePlaybackManager::set_video_sink_ticking(Compositing::VideoSinkHandle handle, bool ticking) const
{
    RustFFI::media_client_playback_manager_set_video_sink_ticking(m_playback_manager, handle.value(), ticking);
}

void RemotePlaybackManager::set_video_resize_handler(Compositing::VideoSinkHandle handle, Function<void(Gfx::Size<u32>)> handler) const
{
    using Handler = Function<void(Gfx::Size<u32>)>;
    auto* context = handler ? new Handler(move(handler)) : nullptr;
    RustFFI::media_client_playback_manager_set_video_resize_handler(
        m_playback_manager, handle.value(), context,
        [](void* context, u32 width, u32 height) { (*static_cast<Handler*>(context))(Gfx::Size<u32> { width, height }); },
        [](void* context) { delete static_cast<Handler*>(context); });
}

void RemotePlaybackManager::set_audio_group(Audio::PlaybackGroupId audio_group) const
{
    RustFFI::media_client_playback_manager_set_audio_group(m_playback_manager, audio_group.value());
}

}
