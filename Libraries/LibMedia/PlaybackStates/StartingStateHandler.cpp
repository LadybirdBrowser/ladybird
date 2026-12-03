/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "StartingStateHandler.h"

#include <LibMedia/PlaybackManager.h>
#include <LibMedia/PlaybackStates/EndedStateHandler.h>

namespace Media {

void StartingStateHandler::start()
{
    m_started = true;

    if (m_reached_end) {
        manager().replace_state_handler<EndedStateHandler>(is_playing());
        return;
    }
    if (m_data_available)
        resume();
}

void StartingStateHandler::on_pipeline_status_changed(PipelineStatus status)
{
    m_data_available = resolves_seek(status);
    // Like buffering, playback that has reached its end before starting ends without playing.
    m_reached_end = status == PipelineStatus::EndOfStream;

    if (m_started && m_reached_end) {
        manager().replace_state_handler<EndedStateHandler>(is_playing());
        return;
    }
    if (m_started && m_data_available)
        resume();
}

}
