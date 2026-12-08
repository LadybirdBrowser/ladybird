/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::playback_manager::PlaybackManagerCore;
use crate::playback_states::ended_state_handler::EndedStateHandler;
use crate::playback_states::playback_state_handler::{PlaybackStateHandler, Transition};
use crate::playback_states::resuming_state_handler::ResumingStateHandler;
use libmedia_rust::pipeline_status::{PipelineStatus, resolves_seek};
use libmedia_rust::playback_states::available_data::AvailableData;
use libmedia_rust::playback_states::playback_state::PlaybackState;

pub struct StartingStateHandler {
    resuming: ResumingStateHandler,
    started: bool,
    data_available: bool,
    reached_end: bool,
}

impl StartingStateHandler {
    pub(crate) fn new() -> Self {
        Self {
            resuming: ResumingStateHandler::new(false),
            started: false,
            data_available: false,
            reached_end: false,
        }
    }
}

impl PlaybackStateHandler for StartingStateHandler {
    fn on_enter(&mut self, manager: &mut PlaybackManagerCore) {
        self.resuming.on_enter(manager);
    }

    fn on_exit(&mut self, manager: &mut PlaybackManagerCore) {
        self.resuming.on_exit(manager);
    }

    fn start(&mut self, manager: &mut PlaybackManagerCore) -> Option<Transition> {
        self.started = true;

        if self.reached_end {
            return Some(Transition::to(EndedStateHandler::new(self.is_playing())));
        }
        if self.data_available {
            return Some(
                self.resuming
                    .resume(manager, &|manager| manager.current_time(self.current_time(manager))),
            );
        }
        None
    }

    fn play(&mut self, _manager: &mut PlaybackManagerCore) -> Option<Transition> {
        self.resuming.play()
    }

    fn pause(&mut self) -> Option<Transition> {
        self.resuming.pause()
    }

    fn is_playing(&self) -> bool {
        self.resuming.is_playing()
    }

    fn state(&self) -> PlaybackState {
        PlaybackState::Starting
    }

    fn available_data(&self) -> AvailableData {
        AvailableData::None
    }

    fn on_pipeline_status_changed(
        &mut self,
        manager: &mut PlaybackManagerCore,
        status: PipelineStatus,
    ) -> Option<Transition> {
        self.data_available = resolves_seek(status);
        // Like buffering, playback that has reached its end before starting ends without playing.
        self.reached_end = status == PipelineStatus::EndOfStream;

        if self.started && self.reached_end {
            return Some(Transition::to(EndedStateHandler::new(self.is_playing())));
        }
        if self.started && self.data_available {
            return Some(
                self.resuming
                    .resume(manager, &|manager| manager.current_time(self.current_time(manager))),
            );
        }
        None
    }
}
