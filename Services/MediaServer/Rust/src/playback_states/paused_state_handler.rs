/*
 * Copyright (c) 2026-present, the Ladybird developers.
 * Copyright (c) 2025, Gregory Bertilson <zaggy1024@gmail.com>
 * Copyright (c) 2025-2026, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::playback_manager::PlaybackManagerCore;
use crate::playback_states::ended_state_handler::EndedStateHandler;
use crate::playback_states::playback_state_handler::{self, PlaybackStateHandler, Transition};
use crate::playback_states::playing_state_handler::PlayingStateHandler;
use crate::playback_states::suspended_state_handler::SuspendedStateHandler;
use libmedia_rust::pipeline_status::PipelineStatus;
use libmedia_rust::playback_mode::PlaybackMode;
use libmedia_rust::playback_states::available_data::AvailableData;
use libmedia_rust::playback_states::playback_state::PlaybackState;

pub struct PausedStateHandler;

impl PausedStateHandler {
    pub(crate) fn new() -> Self {
        Self
    }
}

impl PlaybackStateHandler for PausedStateHandler {
    fn on_enter(&mut self, _manager: &mut PlaybackManagerCore) {}

    fn on_exit(&mut self, _manager: &mut PlaybackManagerCore) {}

    fn play(&mut self, manager: &mut PlaybackManagerCore) -> Option<Transition> {
        if manager.mode == PlaybackMode::Live {
            manager.catch_up_with_live_media(&|manager| manager.current_time(self.current_time(manager)));
        }
        Some(Transition::to(PlayingStateHandler::new()))
    }

    fn pause(&mut self) -> Option<Transition> {
        None
    }

    fn on_pipeline_status_changed(
        &mut self,
        manager: &mut PlaybackManagerCore,
        status: PipelineStatus,
    ) -> Option<Transition> {
        if status == PipelineStatus::Suspended {
            return Some(Transition::to(SuspendedStateHandler::new()));
        }
        // Paused live media that has all been given has ended, as playing would go on from after all of it.
        if manager.mode == PlaybackMode::Live && manager.all_live_sources_have_ended() {
            return Some(Transition::to(EndedStateHandler::new(false)));
        }
        playback_state_handler::on_pipeline_status_changed(self.is_playing(), status)
    }

    fn is_playing(&self) -> bool {
        false
    }

    fn state(&self) -> PlaybackState {
        PlaybackState::Paused
    }

    fn available_data(&self) -> AvailableData {
        AvailableData::Future
    }
}
