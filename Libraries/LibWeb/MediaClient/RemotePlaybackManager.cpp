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

void RemotePlaybackManager::set_audio_group(Audio::PlaybackGroupId audio_group) const
{
    RustFFI::media_client_playback_manager_set_audio_group(m_playback_manager, audio_group.value());
}

}
