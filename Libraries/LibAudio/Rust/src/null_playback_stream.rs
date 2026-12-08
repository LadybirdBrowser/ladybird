/*
 * Copyright (c) 2026-present, the Ladybird developers.
 * Copyright (c) 2026, Jelle Raaijmakers <jelle@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::channel_map::ChannelMap;
use crate::playback_stream::{AudioDataRequestCallback, OutputState, PlaybackStream, PlaybackStreamRequestCompletion};
use crate::sample_specification::SampleSpecification;
use ak::error::Error;
use ak::time::{Duration, MonotonicTime};
use std::sync::{Arc, Condvar, Mutex};

const NULL_OUTPUT_SAMPLE_RATE: u32 = 44100;
const PERIOD_MS: u32 = 10;

#[derive(Clone, Copy, PartialEq, Eq)]
enum StreamState {
    Playing,
    Draining,
    Suspended,
    Underrun,
    Stopped,
}

struct LockedState {
    state: StreamState,
    drain_promises: Vec<PlaybackStreamRequestCompletion>,
    // NB: Keep all ready controls in one queue so a resume cannot overtake the drain it completes.
    ready_completions: Vec<Box<dyn FnOnce() + Send>>,

    frames_written: i64,
    anchor_frames_played: i64,
    anchor_time: MonotonicTime,
    awaiting_data: bool,
    data_notified: bool,
    signal_count: u64,
}

// The played position is derived from the wall clock on demand, advancing from an anchor while the stream is playing
// or draining, and never passing the frames that have been written. Data is requested one period at a time to keep a
// target amount written ahead of the played position, like a device buffer.
struct State {
    sample_specification: SampleSpecification,
    period_frames: i64,
    target_lookahead_frames: i64,

    mutex: Mutex<LockedState>,
    wake_condition: Condvar,
}

struct DataRequest {
    frame_count: i64,
    buffer_starts_playing_at: MonotonicTime,
}

impl State {
    fn new(
        sample_specification: SampleSpecification,
        initial_output_state: OutputState,
        target_latency_ms: u32,
    ) -> Self {
        let period_frames =
            (i64::from(sample_specification.sample_rate()).saturating_mul(i64::from(PERIOD_MS)) / 1000).max(1);
        let target_lookahead_frames = period_frames
            .max(i64::from(sample_specification.sample_rate()).saturating_mul(i64::from(target_latency_ms)) / 1000);
        Self {
            sample_specification,
            period_frames,
            target_lookahead_frames,
            mutex: Mutex::new(LockedState {
                state: if initial_output_state == OutputState::Playing {
                    StreamState::Playing
                } else {
                    StreamState::Suspended
                },
                drain_promises: Vec::new(),
                ready_completions: Vec::new(),
                frames_written: 0,
                anchor_frames_played: 0,
                anchor_time: MonotonicTime::now(),
                awaiting_data: false,
                data_notified: false,
                signal_count: 0,
            }),
            wake_condition: Condvar::new(),
        }
    }

    fn start(self: &Arc<Self>, data_request_callback: AudioDataRequestCallback) {
        let state = self.clone();
        std::thread::Builder::new()
            .name("Null Audio Output".into())
            .spawn(move || state.thread_main(data_request_callback))
            .expect("the null audio output thread to start");
    }

    fn sample_specification(&self) -> SampleSpecification {
        self.sample_specification
    }

    fn resume(&self, completion: PlaybackStreamRequestCompletion) {
        let mut locker = self.mutex.lock().unwrap();
        let locked = &mut *locker;
        if locked.state == StreamState::Stopped {
            drop(locker);
            completion(Err(Error::from_string_literal("Null playback stream has stopped")));
            return;
        }
        Self::complete_pending_drains_while_locked(locked);
        self.set_state_while_locked(locked, StreamState::Playing);
        locked.awaiting_data = false;
        locked.ready_completions.push(Box::new(move || completion(Ok(()))));
        self.signal_while_locked(locked);
    }

    fn drain_buffer_and_suspend(&self, completion: PlaybackStreamRequestCompletion) {
        let mut locker = self.mutex.lock().unwrap();
        let locked = &mut *locker;
        if locked.state == StreamState::Stopped {
            drop(locker);
            completion(Err(Error::from_string_literal("Null playback stream has stopped")));
            return;
        }
        self.set_state_while_locked(locked, StreamState::Draining);
        locked.drain_promises.push(completion);
        self.signal_while_locked(locked);
    }

    fn discard_buffer_and_suspend(&self, completion: PlaybackStreamRequestCompletion) {
        let mut locker = self.mutex.lock().unwrap();
        let locked = &mut *locker;
        if locked.state == StreamState::Stopped {
            drop(locker);
            completion(Err(Error::from_string_literal("Null playback stream has stopped")));
            return;
        }
        self.set_state_while_locked(locked, StreamState::Suspended);
        locked.frames_written = locked.anchor_frames_played;
        Self::complete_pending_drains_while_locked(locked);
        locked.ready_completions.push(Box::new(move || completion(Ok(()))));
        self.signal_while_locked(locked);
    }

    fn notify_data_available(&self) {
        let mut locker = self.mutex.lock().unwrap();
        let locked = &mut *locker;
        locked.awaiting_data = false;
        locked.data_notified = true;
        if locked.state == StreamState::Underrun {
            self.set_state_while_locked(locked, StreamState::Playing);
        }
        self.signal_while_locked(locked);
    }

    fn set_volume(&self, _volume: f64, completion: PlaybackStreamRequestCompletion) {
        let mut locker = self.mutex.lock().unwrap();
        let locked = &mut *locker;
        if locked.state == StreamState::Stopped {
            drop(locker);
            completion(Err(Error::from_string_literal("Null playback stream has stopped")));
            return;
        }
        locked.ready_completions.push(Box::new(move || completion(Ok(()))));
        self.signal_while_locked(locked);
    }

    fn stop(&self) {
        let mut locker = self.mutex.lock().unwrap();
        let locked = &mut *locker;
        if locked.state == StreamState::Stopped {
            return;
        }
        self.set_state_while_locked(locked, StreamState::Stopped);
        Self::complete_pending_drains_while_locked(locked);
        locked.signal_count = locked.signal_count.wrapping_add(1);
        self.wake_condition.notify_all();
    }

    fn complete_pending_drains_while_locked(locked: &mut LockedState) {
        for completion in locked.drain_promises.drain(..) {
            locked.ready_completions.push(Box::new(move || completion(Ok(()))));
        }
    }

    fn signal_while_locked(&self, locked: &mut LockedState) {
        locked.signal_count = locked.signal_count.wrapping_add(1);
        self.wake_condition.notify_one();
    }

    fn is_advancing_while_locked(locked: &LockedState) -> bool {
        locked.state == StreamState::Playing || locked.state == StreamState::Draining
    }

    fn elapsed_frames_since_anchor_while_locked(&self, locked: &LockedState, now: MonotonicTime) -> i64 {
        let elapsed_nanoseconds = (now - locked.anchor_time).to_nanoseconds().max(0);
        elapsed_nanoseconds.saturating_mul(i64::from(self.sample_specification.sample_rate())) / 1_000_000_000
    }

    fn frames_played_while_locked(&self, locked: &LockedState, now: MonotonicTime) -> i64 {
        if !Self::is_advancing_while_locked(locked) {
            return locked.anchor_frames_played;
        }
        locked.frames_written.min(
            locked
                .anchor_frames_played
                .saturating_add(self.elapsed_frames_since_anchor_while_locked(locked, now)),
        )
    }

    fn reanchor_while_locked(&self, locked: &mut LockedState, now: MonotonicTime) {
        if !Self::is_advancing_while_locked(locked) {
            locked.anchor_time = now;
            return;
        }
        let elapsed_frames = self.elapsed_frames_since_anchor_while_locked(locked, now);
        if locked.anchor_frames_played.saturating_add(elapsed_frames) < locked.frames_written {
            // Advance by whole frames, keeping the remainder in the anchor time so that reanchoring doesn't drift.
            locked.anchor_time += Duration::from_time_units(elapsed_frames, 1, self.sample_specification.sample_rate());
            locked.anchor_frames_played = locked.anchor_frames_played.saturating_add(elapsed_frames);
            return;
        }
        // Everything written has been played, so the time since then was spent in underrun.
        locked.anchor_frames_played = locked.frames_written;
        locked.anchor_time = now;
    }

    fn set_state_while_locked(&self, locked: &mut LockedState, state: StreamState) {
        self.reanchor_while_locked(locked, MonotonicTime::now());
        locked.state = state;
    }

    fn thread_main(&self, mut data_request_callback: AudioDataRequestCallback) {
        let channel_count = usize::from(self.sample_specification().channel_count());
        let mut request_buffer: Vec<f32> = Vec::new();
        loop {
            let mut data_request: Option<DataRequest> = None;
            let mut wake_at_played_frame: Option<i64> = None;
            let ready_completions;
            let mut stopped = false;
            let signal_count_at_decision;

            {
                let mut locker = self.mutex.lock().unwrap();
                let locked = &mut *locker;
                signal_count_at_decision = locked.signal_count;

                let now = MonotonicTime::now();
                let frames_played = self.frames_played_while_locked(locked, now);
                match locked.state {
                    StreamState::Stopped => {
                        Self::complete_pending_drains_while_locked(locked);
                        stopped = true;
                    }
                    StreamState::Playing => {
                        if locked.awaiting_data {
                            // Like a device underrun, stop requesting data until more is available, but keep playing
                            // out what was already written.
                            if frames_played >= locked.frames_written {
                                self.set_state_while_locked(locked, StreamState::Underrun);
                            } else {
                                wake_at_played_frame = Some(locked.frames_written);
                            }
                        } else if locked.frames_written.saturating_sub(frames_played)
                            <= self.target_lookahead_frames.saturating_sub(self.period_frames)
                        {
                            let queued_frames = locked.frames_written.saturating_sub(frames_played);
                            data_request = Some(DataRequest {
                                frame_count: self.target_lookahead_frames.saturating_sub(queued_frames),
                                buffer_starts_playing_at: now
                                    + Duration::from_time_units(
                                        queued_frames,
                                        1,
                                        self.sample_specification.sample_rate(),
                                    ),
                            });
                            locked.data_notified = false;
                        } else {
                            wake_at_played_frame = Some(
                                locked
                                    .frames_written
                                    .saturating_sub(self.target_lookahead_frames)
                                    .saturating_add(self.period_frames),
                            );
                        }
                    }
                    StreamState::Draining => {
                        if frames_played >= locked.frames_written {
                            self.set_state_while_locked(locked, StreamState::Suspended);
                            Self::complete_pending_drains_while_locked(locked);
                        } else {
                            wake_at_played_frame = Some(locked.frames_written);
                        }
                    }
                    StreamState::Suspended | StreamState::Underrun => {}
                }
                ready_completions = std::mem::take(&mut locked.ready_completions);
            }

            for completion in ready_completions {
                completion();
            }

            if stopped {
                return;
            }

            if let Some(data_request) = data_request {
                let requested_frames = usize::try_from(data_request.frame_count).unwrap_or(0);
                request_buffer.resize(requested_frames.wrapping_mul(channel_count), 0.0);
                let written_samples = data_request_callback(&mut request_buffer, data_request.buffer_starts_playing_at);
                let written_frames = requested_frames.min(written_samples.checked_div(channel_count).unwrap());

                let mut locker = self.mutex.lock().unwrap();
                let locked = &mut *locker;
                if Self::is_advancing_while_locked(locked) {
                    self.reanchor_while_locked(locked, MonotonicTime::now());
                    locked.frames_written = locked
                        .frames_written
                        .saturating_add(i64::try_from(written_frames).unwrap_or(i64::MAX));
                    // A notification that arrived during the request means that more data may already be available.
                    if locked.state == StreamState::Playing
                        && written_frames < requested_frames
                        && !locked.data_notified
                    {
                        locked.awaiting_data = true;
                    }
                }
                continue;
            }

            let locker = self.mutex.lock().unwrap();
            // Anything signaled since the decision above may have changed what to do next.
            if locker.signal_count != signal_count_at_decision {
                continue;
            }
            if let Some(wake_at_played_frame) = wake_at_played_frame {
                // If this wakes before the frame is reached, the next iteration waits for the remainder.
                let frames_until_wake =
                    wake_at_played_frame.saturating_sub(self.frames_played_while_locked(&locker, MonotonicTime::now()));
                if frames_until_wake > 0 {
                    let wait = Duration::from_time_units(frames_until_wake, 1, self.sample_specification.sample_rate());
                    drop(
                        self.wake_condition
                            .wait_timeout(locker, wait.to_std_duration())
                            .unwrap(),
                    );
                }
            } else if locker.state == StreamState::Suspended || locker.state == StreamState::Underrun {
                drop(self.wake_condition.wait(locker).unwrap());
            }
        }
    }
}

impl Drop for State {
    fn drop(&mut self) {
        self.stop();
    }
}

// A virtual audio output device which pulls audio at wall-clock pace and discards it. This keeps media pipelines
// running without requiring an audio server or hardware output device.
pub struct NullPlaybackStream {
    state: Arc<State>,
}

impl NullPlaybackStream {
    pub fn create(
        initial_output_state: OutputState,
        target_latency_ms: u32,
        data_request_callback: AudioDataRequestCallback,
    ) -> Arc<dyn PlaybackStream> {
        Self::create_with_sample_specification(
            SampleSpecification::new(NULL_OUTPUT_SAMPLE_RATE, ChannelMap::stereo()),
            initial_output_state,
            target_latency_ms,
            data_request_callback,
        )
    }

    // For a stream that stands in for a device, in that device's format.
    pub fn create_with_sample_specification(
        sample_specification: SampleSpecification,
        initial_output_state: OutputState,
        target_latency_ms: u32,
        data_request_callback: AudioDataRequestCallback,
    ) -> Arc<dyn PlaybackStream> {
        let state = Arc::new(State::new(
            sample_specification,
            initial_output_state,
            target_latency_ms,
        ));
        state.start(data_request_callback);
        Arc::new(NullPlaybackStream { state })
    }
}

impl Drop for NullPlaybackStream {
    fn drop(&mut self) {
        self.state.stop();
    }
}

impl PlaybackStream for NullPlaybackStream {
    fn sample_specification(&self) -> SampleSpecification {
        self.state.sample_specification()
    }

    fn name(&self) -> String {
        "Null".into()
    }

    fn resume(&self, completion: PlaybackStreamRequestCompletion) {
        self.state.resume(completion);
    }

    fn drain_buffer_and_suspend(&self, completion: PlaybackStreamRequestCompletion) {
        self.state.drain_buffer_and_suspend(completion);
    }

    fn discard_buffer_and_suspend(&self, completion: PlaybackStreamRequestCompletion) {
        self.state.discard_buffer_and_suspend(completion);
    }

    fn notify_data_available(&self) {
        self.state.notify_data_available();
    }

    fn set_volume(&self, volume: f64, completion: PlaybackStreamRequestCompletion) {
        self.state.set_volume(volume, completion);
    }

    fn set_on_output_lost(&self, _on_output_lost: Option<Box<dyn FnOnce() + Send>>) {}
}

#[cfg(test)]
mod tests;
