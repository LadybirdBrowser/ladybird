/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGfx/DecodedImageFrame.h>
#include <LibWeb/MediaSession/MediaSession.h>
#include <LibWeb/Page/Page.h>

namespace Web::MediaSession {

static_assert(to_underlying(Bindings::MediaSessionAction::Voiceactivity) == 16);
static_assert(sizeof(Bindings::MediaSessionAction) == 1);
static_assert(sizeof(Bindings::MediaSessionPlaybackState) == 1);

Optional<MediaSessionState> state_from_abi(StateABI const* state)
{
    if (!state)
        return {};

    MediaSessionState result;
    result.activation_counter = state->activation_counter;
    result.title = Utf16String::from_raw(state->title).to_utf8();
    result.artist = Utf16String::from_raw(state->artist).to_utf8();
    result.album = Utf16String::from_raw(state->album).to_utf8();
    result.playback_state = state->playback_state;
    if (state->artwork)
        result.artwork = state->artwork->bitmap_sharing_pixels();
    if (state->has_position)
        result.position = MediaSessionPositionState { state->duration, state->playback_rate, state->position, MonotonicTime {} + AK::Duration::from_nanoseconds(state->last_position_updated_time_ns) };
    for (u8 action = 0; action < 32; ++action) {
        if (state->supported_actions & (1u << action))
            result.supported_actions.append(static_cast<Bindings::MediaSessionAction>(action));
    }
    return result;
}

extern "C" void web_page_did_change_media_session_state(Page&, StateABI const*);

void web_page_did_change_media_session_state(Page& page, StateABI const* state)
{
    page.client().page_did_change_media_session_state(state_from_abi(state));
}

}
