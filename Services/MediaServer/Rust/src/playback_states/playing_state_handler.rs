/*
 * Copyright (c) 2026-present, the Ladybird developers.
 * Copyright (c) 2025-2026, Gregory Bertilson <gregory@ladybird.org>
 * Copyright (c) 2025, Gregory Bertilson <zaggy1024@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::playback_manager::PlaybackManagerCore;
use crate::playback_states::buffering_state_handler::BufferingStateHandler;
use crate::playback_states::ended_state_handler::EndedStateHandler;
use crate::playback_states::paused_state_handler::PausedStateHandler;
use crate::playback_states::playback_state_handler::{PlaybackStateHandler, Transition};
use ak::time::Duration;
use libcore_rust::event_loop_handle::Timer;
use libmedia_rust::pipeline_status::{PipelineStatus, is_terminal};
use libmedia_rust::playback_states::available_data::AvailableData;
use libmedia_rust::playback_states::playback_state::PlaybackState;
use libmedia_rust::sinks::video_sink_ticking::VideoSinkTicking;

pub struct PlayingStateHandler {
    unticked_end_of_stream_timer: Option<Timer>,
}

impl PlayingStateHandler {
    pub(crate) fn new() -> Self {
        Self {
            unticked_end_of_stream_timer: None,
        }
    }
}

impl PlaybackStateHandler for PlayingStateHandler {
    fn on_enter(&mut self, manager: &mut PlaybackManagerCore) {
        manager.resume_clock_and_notify_video_sinks();
        self.update_unticked_end_of_stream_timer(manager);
    }

    fn on_exit(&mut self, manager: &mut PlaybackManagerCore) {
        manager.pause_clock();
    }

    fn play(&mut self, _manager: &mut PlaybackManagerCore) -> Option<Transition> {
        None
    }

    fn pause(&mut self) -> Option<Transition> {
        Some(Transition::to(PausedStateHandler::new()))
    }

    fn is_playing(&self) -> bool {
        true
    }

    fn state(&self) -> PlaybackState {
        PlaybackState::Playing
    }

    fn available_data(&self) -> AvailableData {
        AvailableData::Future
    }

    fn on_pipeline_status_changed(
        &mut self,
        manager: &mut PlaybackManagerCore,
        status: PipelineStatus,
    ) -> Option<Transition> {
        self.update_unticked_end_of_stream_timer(manager);

        if status == PipelineStatus::Blocked {
            return Some(Transition::to(BufferingStateHandler::new(true)));
        }

        if status == PipelineStatus::EndOfStream {
            return Some(Transition::to(EndedStateHandler::new(true)));
        }
        None
    }
}

impl PlayingStateHandler {
    fn update_unticked_end_of_stream_timer(&mut self, manager: &PlaybackManagerCore) {
        let now = manager.current_time(self.current_time(manager));

        let mut latest_verified_end_time = now;
        for track_data in &manager.video_track_datas {
            if track_data.handle.is_none() || track_data.ticking != VideoSinkTicking::No {
                continue;
            }
            if is_terminal(track_data.sink_status) {
                continue;
            }
            let verified_end_time = manager.verified_end_time_for_source(&*track_data.demuxer);
            if verified_end_time.is_none_or(|verified_end_time| verified_end_time <= latest_verified_end_time) {
                continue;
            }
            latest_verified_end_time = verified_end_time.unwrap();
        }
        if !manager.has_audio_sink() {
            for track_data in &manager.audio_track_datas {
                if !track_data.enabled {
                    continue;
                }
                let verified_end_time = manager.verified_end_time_for_source(&*track_data.demuxer);
                if verified_end_time.is_none_or(|verified_end_time| verified_end_time <= latest_verified_end_time) {
                    continue;
                }
                latest_verified_end_time = verified_end_time.unwrap();
            }
        }

        let playback_rate = manager.playback_rate;
        if latest_verified_end_time == now || playback_rate <= 0.0 {
            if let Some(unticked_end_of_stream_timer) = &self.unticked_end_of_stream_timer {
                unticked_end_of_stream_timer.stop();
            }
            return;
        }

        let unticked_end_of_stream_timer = self.unticked_end_of_stream_timer.get_or_insert_with(|| {
            let weak_manager = manager.weak();
            Timer::create_single_shot(manager.event_loop.clone(), Duration::from_milliseconds(0), move || {
                if let Some(manager) = weak_manager.upgrade() {
                    manager.borrow_mut().update_pipeline_state();
                }
            })
        });

        let delay_seconds = (latest_verified_end_time - now).to_seconds_f64() / f64::from(playback_rate);
        unticked_end_of_stream_timer.restart_with_interval(Duration::from_seconds_f64(delay_seconds));
    }
}
