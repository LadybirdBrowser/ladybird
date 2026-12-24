/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Noncopyable.h>
#include <AK/StdLibExtras.h>
#include <AK/Types.h>
#include <LibWeb/MediaClient/RustFFI.h>

namespace MediaClient {

// The playback manager of a media element, which libweb_rust sets, laid out as its PlaybackManagerField (see
// Rust/src/html/media.rs). The generation tells each playback manager the element had from the ones before it.
class PlaybackManagerField {
    AK_MAKE_NONCOPYABLE(PlaybackManagerField);
    AK_MAKE_NONMOVABLE(PlaybackManagerField);

public:
    PlaybackManagerField() = default;
    ~PlaybackManagerField()
    {
        if (m_playback_manager)
            RustFFI::media_client_playback_manager_destroy(m_playback_manager);
    }

    RustFFI::RemotePlaybackManager const* playback_manager() const { return m_playback_manager; }
    u64 generation() const { return m_generation; }

private:
    RustFFI::RemotePlaybackManager const* m_playback_manager { nullptr };
    u64 m_generation { 0 };
};

static_assert(sizeof(PlaybackManagerField) == 16);

}
