/*
 * Copyright (c) 2026-present, the Ladybird developers.
 * Copyright (c) 2025-2026, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::playback_manager::PlaybackManagerCore;
use crate::playback_states::ended_state_handler::EndedStateHandler;
use crate::playback_states::seeking_state_handler::SeekingStateHandler;
use ak::time::Duration;
use libmedia_rust::pipeline_status::PipelineStatus;
use libmedia_rust::playback_states::available_data::AvailableData;
use libmedia_rust::playback_states::playback_state::PlaybackState;
use libmedia_rust::seek_mode::SeekMode;

// The manager installs the next handler once the method of the current one has returned.
pub struct Transition {
    pub(crate) next: Box<dyn PlaybackStateHandler>,
    pub(crate) updates_pipeline_state: bool,
}

impl Transition {
    pub(crate) fn to(next: impl PlaybackStateHandler + 'static) -> Transition {
        Transition {
            next: Box::new(next),
            updates_pipeline_state: false,
        }
    }
}

pub(crate) trait PlaybackStateHandler {
    fn on_enter(&mut self, manager: &mut PlaybackManagerCore);
    fn on_exit(&mut self, manager: &mut PlaybackManagerCore);

    fn current_time(&self, manager: &PlaybackManagerCore) -> Duration {
        manager.time_reader.current_time()
    }

    fn start(&mut self, _manager: &mut PlaybackManagerCore) -> Option<Transition> {
        None
    }
    fn play(&mut self, manager: &mut PlaybackManagerCore) -> Option<Transition>;
    fn pause(&mut self) -> Option<Transition>;
    fn seek(&mut self, _manager: &mut PlaybackManagerCore, timestamp: Duration, mode: SeekMode) -> Option<Transition> {
        Some(Transition::to(SeekingStateHandler::new(
            self.is_playing(),
            timestamp,
            mode,
        )))
    }

    fn is_playing(&self) -> bool;
    fn state(&self) -> PlaybackState;
    fn available_data(&self) -> AvailableData;

    fn on_pipeline_status_changed(
        &mut self,
        _manager: &mut PlaybackManagerCore,
        status: PipelineStatus,
    ) -> Option<Transition> {
        on_pipeline_status_changed(self.is_playing(), status)
    }

    fn as_ended_state_handler(&mut self) -> Option<&mut EndedStateHandler> {
        None
    }
}

pub(crate) fn on_pipeline_status_changed(is_playing: bool, status: PipelineStatus) -> Option<Transition> {
    if status == PipelineStatus::EndOfStream {
        return Some(Transition::to(EndedStateHandler::new(is_playing)));
    }
    None
}
