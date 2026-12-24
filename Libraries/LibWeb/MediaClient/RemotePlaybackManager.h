/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/SharedMemoryValue.h>
#include <AK/Time.h>
#include <LibAudio/PlaybackGroupId.h>
#include <LibCompositing/Video/VideoSinkHandle.h>
#include <LibGfx/Size.h>
#include <LibWeb/Export.h>
#include <LibWeb/MediaClient/Forward.h>
#include <LibWeb/MediaClient/RustFFI.h>

namespace MediaClient {

// A reference to a playback manager, which is let go of as this is destroyed unless it is leaked first.
class WEB_API OwnedRemotePlaybackManager {
    AK_MAKE_NONCOPYABLE(OwnedRemotePlaybackManager);

public:
    // The audio plays as part of the group.
    static OwnedRemotePlaybackManager create(Audio::PlaybackGroupId audio_group, PlaybackMode = PlaybackMode::Default);

    OwnedRemotePlaybackManager(OwnedRemotePlaybackManager&& other)
        : m_playback_manager(exchange(other.m_playback_manager, nullptr))
    {
    }
    ~OwnedRemotePlaybackManager();

    RustFFI::RemotePlaybackManager const* leak() { return exchange(m_playback_manager, nullptr); }

private:
    explicit OwnedRemotePlaybackManager(RustFFI::RemotePlaybackManager const* playback_manager)
        : m_playback_manager(playback_manager)
    {
    }

    RustFFI::RemotePlaybackManager const* m_playback_manager { nullptr };
};

// The renderer's face of a playback session in the media server, which the client in Rust mirrors. This borrows a
// playback manager that something else holds.
class WEB_API RemotePlaybackManager {
public:
    explicit RemotePlaybackManager(RustFFI::RemotePlaybackManager const& playback_manager)
        : m_playback_manager(&playback_manager)
    {
    }

    Compositing::VideoSinkHandle reserve_video_sink_handle(u64 video_track_identifier) const;
    void disable_video_sink_by_handle(Compositing::VideoSinkHandle) const;
    void set_video_sink_ticking(Compositing::VideoSinkHandle, bool) const;
    void set_video_resize_handler(Compositing::VideoSinkHandle, Function<void(Gfx::Size<u32>)>) const;

    void set_audio_group(Audio::PlaybackGroupId) const;

private:
    RustFFI::RemotePlaybackManager const* m_playback_manager { nullptr };
};

AK::Duration duration_from_ffi(AK::SharedMemoryCodec<AK::Duration>::Representation);

}
