/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibMedia/PlaybackManager.h>
#include <LibMedia/PlaybackStates/EndedStateHandler.h>
#include <LibMedia/PlaybackStates/PausedStateHandler.h>
#include <LibMedia/PlaybackStates/PlayingStateHandler.h>
#include <LibMedia/PlaybackStates/SeekingStateHandler.h>

namespace Media {

EndedStateHandler::EndedStateHandler(PlaybackManager& manager, bool was_playing)
    : PlaybackStateHandler(manager)
    , m_was_playing(was_playing)
{
}

EndedStateHandler::~EndedStateHandler() = default;

void EndedStateHandler::on_enter()
{
    m_position_before_end = manager().m_time_reader.current_time();
    manager().pause_clock();
}

AK::Duration EndedStateHandler::current_time() const
{
    // Live media has no end to be at, so it stays where it ended.
    if (manager().m_mode == PlaybackMode::Live)
        return m_position_before_end;
    return manager().duration();
}

void EndedStateHandler::play()
{
    m_was_playing = true;
    // Live media goes on from what is being captured now, as it does after a pause.
    if (manager().m_mode == PlaybackMode::Live) {
        auto& manager = this->manager();
        manager.catch_up_with_live_media();
        manager.replace_state_handler<PlayingStateHandler>();
        // Live media's sources may all have ended with no sink to report it, so the state is looked at again. The
        // owner hears of playing first, as play() asked for it.
        manager.update_pipeline_state();
    }
}

void EndedStateHandler::seek(AK::Duration timestamp, SeekMode mode)
{
    manager().replace_state_handler<SeekingStateHandler>(m_was_playing, timestamp, mode);
}

void EndedStateHandler::move_pipeline_to_end()
{
    if (m_pipeline_is_at_end)
        return;
    if (manager().m_mode == PlaybackMode::Live)
        return;
    m_pipeline_is_at_end = true;
    if (manager().duration() > m_position_before_end)
        manager().seek_clock_and_video_sinks(manager().duration());
}

void EndedStateHandler::resume_from_position_before_end()
{
    auto was_playing = m_was_playing;
    auto position_before_end = m_position_before_end;

    if (m_pipeline_is_at_end) {
        manager().replace_state_handler<SeekingStateHandler>(was_playing, position_before_end, SeekMode::Accurate);
        return;
    }
    if (!was_playing) {
        manager().replace_state_handler<PausedStateHandler>();
        return;
    }
    // Live media goes on from what is being captured now, as it does when played.
    if (manager().m_mode == PlaybackMode::Live)
        manager().catch_up_with_live_media();
    manager().replace_state_handler<PlayingStateHandler>();
}

}
