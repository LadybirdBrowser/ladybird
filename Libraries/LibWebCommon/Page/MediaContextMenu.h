/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibURL/URL.h>

namespace Web {

struct MediaContextMenu {
    Optional<URL::URL> media_url;
    bool is_video { false };
    bool is_playing { false };
    bool is_muted { false };
    bool has_user_agent_controls { false };
    bool is_looping { false };
    bool is_showing_statistics { false };
    bool is_fullscreen { false };
    bool is_picture_in_picture { false };
    bool can_enter_picture_in_picture { false };
    // Empty when the element ignores changes to its playback rate.
    Optional<double> playback_rate;
};

// Mirrored in LibWeb's Bindings/Rust/src/page/media_context_menu.rs.
enum class MediaContextMenuAction : u8 {
    TogglePlay,
    ToggleMute,
    ToggleControls,
    ToggleLoop,
    ToggleStatistics,
    TogglePictureInPicture,
    ToggleFullscreen,
};

}

#include <LibWebCommon/Page/MediaContextMenuCodecs.h>
