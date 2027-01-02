/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <AK/Types.h>
#include <LibGC/Forward.h>
#include <LibGfx/Forward.h>
#include <LibWeb/Forward.h>
#include <LibWebCommon/Bindings/MediaSession.h>
#include <LibWebCommon/MediaSession/MediaSessionState.h>

// Media sessions are implemented in Bindings/Rust/src/media_session/, which shares the layouts of these types.
namespace Web::MediaSession {

struct StateABI {
    u64 activation_counter;
    FlatPtr title;
    FlatPtr artist;
    FlatPtr album;
    Gfx::DecodedImageFrame const* artwork;
    // A bit for each action.
    u32 supported_actions;
    Bindings::MediaSessionPlaybackState playback_state;
    bool has_position;
    double duration;
    double playback_rate;
    double position;
    i64 last_position_updated_time_ns;
};

Optional<MediaSessionState> state_from_abi(StateABI const*);

extern "C" {
size_t web_rust_media_session_action_to_string(Bindings::MediaSessionAction);
}

}
