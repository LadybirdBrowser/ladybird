/*
 * Copyright (c) 2026-present, the Ladybird developers.
 * Copyright (c) 2025, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::media_clock::MediaClock;
use crate::media_pipeline_node::MediaPipelineNode;
use crate::media_time::{MediaTimeProgression, MediaTimeReader, MediaTimeWriter};
use ak::error::ErrorOr;
use ak::time::{Duration, MonotonicTime};
use std::sync::{Arc, Mutex};

struct State {
    time_writer: MediaTimeWriter,
    time_reader: MediaTimeReader,
    playing: bool,
    playback_rate: f32,
}

pub struct MonotonicMediaClock {
    state: Mutex<State>,
}

impl MonotonicMediaClock {
    pub fn try_create() -> ErrorOr<Arc<MonotonicMediaClock>> {
        let time_writer = MediaTimeWriter::create()?;
        let time_reader = MediaTimeReader::create(time_writer.duplicate_buffer()?)?;
        Ok(Arc::new(MonotonicMediaClock::new(time_writer, time_reader)))
    }

    fn new(time_writer: MediaTimeWriter, time_reader: MediaTimeReader) -> Self {
        Self {
            state: Mutex::new(State {
                time_writer,
                time_reader,
                playing: false,
                playback_rate: 1.0,
            }),
        }
    }
}

impl MediaPipelineNode for MonotonicMediaClock {}

impl MediaClock for MonotonicMediaClock {
    fn time_reader(&self) -> MediaTimeReader {
        self.state.lock().unwrap().time_reader.clone()
    }

    fn resume(&self) {
        let mut state = self.state.lock().unwrap();
        let state = &mut *state;
        let now = MonotonicTime::now();
        let time = state.time_reader.current_time_at(now);
        state
            .time_writer
            .publish_monotonic_anchor(now, time, state.playback_rate, MediaTimeProgression::Advancing);
        state.playing = true;
    }

    fn pause(&self) {
        let mut state = self.state.lock().unwrap();
        let state = &mut *state;
        if !state.playing {
            return;
        }
        let now = MonotonicTime::now();
        let time = state.time_reader.current_time_at(now);
        state
            .time_writer
            .publish_monotonic_anchor(now, time, state.playback_rate, MediaTimeProgression::Stopped);
        state.playing = false;
    }

    fn seek(&self, time: Duration) {
        let mut state = self.state.lock().unwrap();
        let state = &mut *state;
        state.time_writer.seek(time);
        if state.playing {
            state.time_writer.publish_monotonic_anchor(
                MonotonicTime::now(),
                time,
                state.playback_rate,
                MediaTimeProgression::Advancing,
            );
        }
    }

    fn set_playback_rate(&self, rate: f32) {
        let mut state = self.state.lock().unwrap();
        let state = &mut *state;
        assert!(rate >= 0.0);
        if state.playback_rate == rate {
            return;
        }
        state.playback_rate = rate;
        if state.playing {
            let now = MonotonicTime::now();
            let time = state.time_reader.current_time_at(now);
            state
                .time_writer
                .publish_monotonic_anchor(now, time, rate, MediaTimeProgression::Advancing);
        }
    }
}

#[cfg(test)]
mod tests;
