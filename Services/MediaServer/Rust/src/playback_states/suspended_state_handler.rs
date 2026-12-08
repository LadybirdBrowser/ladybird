/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::playback_manager::PlaybackManagerCore;
use crate::playback_states::ended_state_handler::EndedStateHandler;
use crate::playback_states::paused_state_handler::PausedStateHandler;
use crate::playback_states::playback_state_handler::{PlaybackStateHandler, Transition};
use crate::playback_states::seeking_state_handler::SeekingStateHandler;
use libmedia_rust::pipeline_status::PipelineStatus;
use libmedia_rust::playback_mode::PlaybackMode;
use libmedia_rust::playback_states::available_data::AvailableData;
use libmedia_rust::playback_states::playback_state::PlaybackState;
use libmedia_rust::seek_mode::SeekMode;

pub struct SuspendedStateHandler;

impl SuspendedStateHandler {
    pub(crate) fn new() -> Self {
        Self
    }
}

impl PlaybackStateHandler for SuspendedStateHandler {
    fn on_enter(&mut self, _manager: &mut PlaybackManagerCore) {}

    fn on_exit(&mut self, _manager: &mut PlaybackManagerCore) {}

    fn play(&mut self, manager: &mut PlaybackManagerCore) -> Option<Transition> {
        Some(Transition::to(SeekingStateHandler::new(
            true,
            self.current_time(manager),
            SeekMode::Accurate,
        )))
    }

    fn pause(&mut self) -> Option<Transition> {
        None
    }

    fn is_playing(&self) -> bool {
        false
    }

    fn state(&self) -> PlaybackState {
        PlaybackState::Suspended
    }

    fn available_data(&self) -> AvailableData {
        AvailableData::Future
    }

    fn on_pipeline_status_changed(
        &mut self,
        manager: &mut PlaybackManagerCore,
        status: PipelineStatus,
    ) -> Option<Transition> {
        if manager.mode == PlaybackMode::Live && manager.all_live_sources_have_ended() {
            return Some(Transition::to(EndedStateHandler::new(false)));
        }
        if status == PipelineStatus::Suspended {
            return None;
        }
        if status == PipelineStatus::EndOfStream {
            return Some(Transition::to(EndedStateHandler::new(false)));
        }
        Some(Transition::to(PausedStateHandler::new()))
    }
}
