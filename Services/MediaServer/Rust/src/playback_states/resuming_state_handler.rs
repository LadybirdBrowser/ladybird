/*
 * Copyright (c) 2026-present, the Ladybird developers.
 * Copyright (c) 2025-2026, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::playback_manager::{PlaybackManagerCore, ReadCurrentTimeFromStateHandler};
use crate::playback_states::paused_state_handler::PausedStateHandler;
use crate::playback_states::playback_state_handler::Transition;
use crate::playback_states::playing_state_handler::PlayingStateHandler;
use crate::playback_states::suspended_state_handler::SuspendedStateHandler;
use libmedia_rust::pipeline_status::PipelineStatus;

pub struct ResumingStateHandler {
    playing: bool,
}

impl ResumingStateHandler {
    pub(crate) fn new(playing: bool) -> Self {
        Self { playing }
    }

    pub(crate) fn on_enter(&mut self, _manager: &mut PlaybackManagerCore) {}

    pub(crate) fn on_exit(&mut self, _manager: &mut PlaybackManagerCore) {}

    pub(crate) fn play(&mut self) -> Option<Transition> {
        self.playing = true;
        None
    }

    pub(crate) fn pause(&mut self) -> Option<Transition> {
        self.playing = false;
        None
    }

    pub(crate) fn is_playing(&self) -> bool {
        self.playing
    }

    pub(crate) fn resume(
        &self,
        manager: &PlaybackManagerCore,
        current_time: ReadCurrentTimeFromStateHandler<'_>,
    ) -> Transition {
        if self.playing {
            Transition::to(PlayingStateHandler::new())
        } else if manager.combined_pipeline_status(current_time) == PipelineStatus::Suspended {
            Transition::to(SuspendedStateHandler::new())
        } else {
            Transition::to(PausedStateHandler::new())
        }
    }
}
