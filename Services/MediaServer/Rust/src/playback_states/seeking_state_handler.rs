/*
 * Copyright (c) 2026-present, the Ladybird developers.
 * Copyright (c) 2025-2026, Gregory Bertilson <zaggy1024@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::playback_manager::PlaybackManagerCore;
use crate::playback_states::playback_state_handler::{self, PlaybackStateHandler, Transition};
use crate::playback_states::resuming_state_handler::ResumingStateHandler;
use ak::time::Duration;
use libmedia_rust::pipeline_status::{PipelineStatus, resolves_seek};
use libmedia_rust::playback_states::available_data::AvailableData;
use libmedia_rust::playback_states::playback_state::PlaybackState;
use libmedia_rust::seek_mode::SeekMode;

pub struct SeekingStateHandler {
    resuming: ResumingStateHandler,
    target_timestamp: Duration,
    mode: SeekMode,
    chosen_timestamp: Duration,
}

impl SeekingStateHandler {
    pub(crate) fn new(playing: bool, timestamp: Duration, mode: SeekMode) -> Self {
        Self {
            resuming: ResumingStateHandler::new(playing),
            target_timestamp: timestamp,
            mode,
            chosen_timestamp: Duration::zero(),
        }
    }
}

impl PlaybackStateHandler for SeekingStateHandler {
    fn on_enter(&mut self, manager: &mut PlaybackManagerCore) {
        self.resuming.on_enter(manager);
        self.begin_seek(manager);
    }

    fn on_exit(&mut self, _manager: &mut PlaybackManagerCore) {}

    fn current_time(&self, _manager: &PlaybackManagerCore) -> Duration {
        self.chosen_timestamp
    }

    fn seek(&mut self, manager: &mut PlaybackManagerCore, timestamp: Duration, mode: SeekMode) -> Option<Transition> {
        self.target_timestamp = timestamp;
        self.mode = mode;
        self.begin_seek(manager);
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
        PlaybackState::Seeking
    }

    fn available_data(&self) -> AvailableData {
        AvailableData::Current
    }

    fn on_pipeline_status_changed(
        &mut self,
        manager: &mut PlaybackManagerCore,
        status: PipelineStatus,
    ) -> Option<Transition> {
        if !resolves_seek(status) {
            return None;
        }

        if status == PipelineStatus::EndOfStream {
            return playback_state_handler::on_pipeline_status_changed(self.is_playing(), status);
        }

        Some(
            self.resuming
                .resume(manager, &|manager| manager.current_time(self.current_time(manager))),
        )
    }
}

impl SeekingStateHandler {
    fn choose_timestamp(&self, manager: &PlaybackManagerCore) -> Duration {
        if self.mode == SeekMode::Accurate {
            return self.target_timestamp;
        }
        let mut latest_fast_seek_target: Option<Duration> = None;
        for video_track_data in &manager.video_track_datas {
            if video_track_data.video_sink.is_none() {
                continue;
            }
            let fast_seek_target = video_track_data
                .producer
                .select_fast_seek_target(self.target_timestamp, self.mode);
            if latest_fast_seek_target.is_none() || fast_seek_target > latest_fast_seek_target.unwrap() {
                latest_fast_seek_target = Some(fast_seek_target);
            }
        }
        latest_fast_seek_target.unwrap_or(self.target_timestamp)
    }

    fn begin_seek(&mut self, manager: &mut PlaybackManagerCore) {
        manager.reset_pipeline_state();
        self.chosen_timestamp = self.choose_timestamp(manager);
        manager.seek_clock_and_video_sinks(self.chosen_timestamp);
    }
}
