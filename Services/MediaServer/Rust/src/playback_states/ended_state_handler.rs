/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::playback_manager::PlaybackManagerCore;
use crate::playback_states::paused_state_handler::PausedStateHandler;
use crate::playback_states::playback_state_handler::{PlaybackStateHandler, Transition};
use crate::playback_states::playing_state_handler::PlayingStateHandler;
use crate::playback_states::seeking_state_handler::SeekingStateHandler;
use ak::time::Duration;
use libmedia_rust::pipeline_status::PipelineStatus;
use libmedia_rust::playback_mode::PlaybackMode;
use libmedia_rust::playback_states::available_data::AvailableData;
use libmedia_rust::playback_states::playback_state::PlaybackState;
use libmedia_rust::seek_mode::SeekMode;

pub struct EndedStateHandler {
    was_playing: bool,
    position_before_end: Duration,
    pipeline_is_at_end: bool,
}

impl EndedStateHandler {
    pub(crate) fn new(was_playing: bool) -> Self {
        Self {
            was_playing,
            position_before_end: Duration::zero(),
            pipeline_is_at_end: false,
        }
    }
}

impl PlaybackStateHandler for EndedStateHandler {
    fn on_enter(&mut self, manager: &mut PlaybackManagerCore) {
        self.position_before_end = manager.time_reader.current_time();
        manager.pause_clock();
    }

    fn on_exit(&mut self, _manager: &mut PlaybackManagerCore) {}

    fn current_time(&self, manager: &PlaybackManagerCore) -> Duration {
        // Live media has no end to be at, so it stays where it ended.
        if manager.mode == PlaybackMode::Live {
            return self.position_before_end;
        }
        manager.duration()
    }

    fn play(&mut self, manager: &mut PlaybackManagerCore) -> Option<Transition> {
        self.was_playing = true;
        // Live media goes on from what is being captured now, as it does after a pause.
        if manager.mode == PlaybackMode::Live {
            manager.catch_up_with_live_media(&|manager| manager.current_time(self.current_time(manager)));
            // Live media's sources may all have ended with no sink to report it, so the state is looked at again. The
            // owner hears of playing first, as play() asked for it.
            return Some(Transition {
                next: Box::new(PlayingStateHandler::new()),
                updates_pipeline_state: true,
            });
        }
        None
    }

    fn pause(&mut self) -> Option<Transition> {
        self.was_playing = false;
        None
    }

    fn seek(&mut self, _manager: &mut PlaybackManagerCore, timestamp: Duration, mode: SeekMode) -> Option<Transition> {
        Some(Transition::to(SeekingStateHandler::new(
            self.was_playing,
            timestamp,
            mode,
        )))
    }

    fn is_playing(&self) -> bool {
        false
    }

    fn state(&self) -> PlaybackState {
        PlaybackState::Ended
    }

    fn available_data(&self) -> AvailableData {
        AvailableData::Current
    }

    fn on_pipeline_status_changed(
        &mut self,
        _manager: &mut PlaybackManagerCore,
        _status: PipelineStatus,
    ) -> Option<Transition> {
        None
    }

    fn as_ended_state_handler(&mut self) -> Option<&mut EndedStateHandler> {
        Some(self)
    }
}

impl EndedStateHandler {
    // Puts the pipeline at the duration, where an owner that observed the end expects a newly attached sink to be.
    pub(crate) fn move_pipeline_to_end(&mut self, manager: &mut PlaybackManagerCore) {
        if self.pipeline_is_at_end {
            return;
        }
        if manager.mode == PlaybackMode::Live {
            return;
        }
        self.pipeline_is_at_end = true;
        if manager.duration() > self.position_before_end {
            manager.seek_clock_and_video_sinks(manager.duration());
        }
    }

    // Continues playback as it was before the end, for an owner that never observed the end.
    pub(crate) fn resume_from_position_before_end(&mut self, manager: &mut PlaybackManagerCore) -> Transition {
        let was_playing = self.was_playing;
        let position_before_end = self.position_before_end;

        if self.pipeline_is_at_end {
            return Transition::to(SeekingStateHandler::new(
                was_playing,
                position_before_end,
                SeekMode::Accurate,
            ));
        }
        if !was_playing {
            return Transition::to(PausedStateHandler::new());
        }
        // Live media goes on from what is being captured now, as it does when played.
        if manager.mode == PlaybackMode::Live {
            manager.catch_up_with_live_media(&|manager| manager.current_time(self.current_time(manager)));
        }
        Transition::to(PlayingStateHandler::new())
    }
}
