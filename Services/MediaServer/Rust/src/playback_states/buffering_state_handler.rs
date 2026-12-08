/*
 * Copyright (c) 2026-present, the Ladybird developers.
 * Copyright (c) 2025-2026, Gregory Bertilson <gregory@ladybird.org>
 * Copyright (c) 2025, Gregory Bertilson <zaggy1024@gmail.com>
 * Copyright (c) 2025, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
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

pub struct BufferingStateHandler {
    resuming: ResumingStateHandler,
}

impl BufferingStateHandler {
    pub(crate) fn new(playing: bool) -> Self {
        Self {
            resuming: ResumingStateHandler::new(playing),
        }
    }
}

impl PlaybackStateHandler for BufferingStateHandler {
    fn on_enter(&mut self, manager: &mut PlaybackManagerCore) {
        self.resuming.on_enter(manager);
    }

    fn on_exit(&mut self, manager: &mut PlaybackManagerCore) {
        self.resuming.on_exit(manager);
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
        PlaybackState::Buffering
    }

    fn available_data(&self) -> AvailableData {
        AvailableData::Current
    }

    fn on_pipeline_status_changed(
        &mut self,
        manager: &mut PlaybackManagerCore,
        status: PipelineStatus,
    ) -> Option<Transition> {
        if status == PipelineStatus::EndOfStream {
            return Some(Transition::to(EndedStateHandler::new(self.is_playing())));
        }

        if !resolves_seek(status) {
            return None;
        }
        Some(
            self.resuming
                .resume(manager, &|manager| manager.current_time(self.current_time(manager))),
        )
    }
}
