/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::client_connection::{ClientConnection, StreamRequest};
use crate::control_loop::run_on_control_loop;
use crate::ipc_types::audio_server::messages;
use crate::output_session::OutputSession;
use crate::playback_stream::{AudioDataRequestCallback, OutputState, PlaybackStream, PlaybackStreamRequestCompletion};
use crate::sample_specification::SampleSpecification;
use crate::shared_audio_frame_ring::SharedAudioFrameRingWriter;
use ak::time::{Duration, MonotonicTime};
use libcore_rust::event_loop_handle::{EventLoopHandle, ThreadBound};
use std::sync::{Arc, Mutex, Weak};

fn frames_for_latency(latency_ms: u32, sample_rate: u32) -> usize {
    (latency_ms as usize)
        .wrapping_mul(sample_rate as usize)
        .checked_div(1000)
        .unwrap()
        .max(1)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Suspended,
    Playing,
    Lost,
}

struct LockedState {
    ring: Option<SharedAudioFrameRingWriter>,
    state: State,
    waiting_for_data: bool,
    // Counts notify_data_available() calls, so a notification that lands while the callback is running is not lost
    // when the callback then comes back empty.
    data_notification_count: u64,
    // Set and cleared by the pump thread around the data callback. The stream is marked lost under the same lock, so a
    // loss either finds the callback running or keeps it from starting.
    callback_is_running: bool,
    // The drains and discards that have yet to complete. No data is asked for until they have, even after a resume.
    incomplete_suspension_count: usize,
}

#[expect(dead_code, reason = "the callbacks are only dropped")]
struct OwnerCallbacks {
    callback: Option<AudioDataRequestCallback>,
    on_output_lost: Option<Box<dyn FnOnce() + Send>>,
}

// A PlaybackStream whose output device lives in the AudioServer: frames through a shared ring, control over IPC.
pub struct RemotePlaybackStream {
    weak_self: Weak<RemotePlaybackStream>,
    // Only ever referenced and released on the control thread; see the destructor.
    connection: Option<Arc<ClientConnection>>,
    session: Option<Arc<OutputSession>>,
    stream_id: u64,
    sample_specification: SampleSpecification,
    fill_target_frames: usize,
    // None once the output is lost and the callback has returned for the last time.
    callback: Mutex<Option<AudioDataRequestCallback>>,
    on_output_lost: Mutex<Option<Box<dyn FnOnce() + Send>>>,

    mutex: Mutex<LockedState>,
}

impl RemotePlaybackStream {
    // Control thread, once the server has reported the device format for this stream.
    pub(crate) fn create(
        connection: &Arc<ClientConnection>,
        stream_id: u64,
        session: Arc<OutputSession>,
        specification: SampleSpecification,
        ring_latency_ms: u32,
        initial_state: OutputState,
        callback: AudioDataRequestCallback,
    ) -> Arc<RemotePlaybackStream> {
        let stream = Arc::new_cyclic(|weak_self| RemotePlaybackStream {
            weak_self: weak_self.clone(),
            connection: Some(connection.clone()),
            session: Some(session),
            stream_id,
            sample_specification: specification,
            fill_target_frames: frames_for_latency(ring_latency_ms, specification.sample_rate()),
            callback: Mutex::new(Some(callback)),
            on_output_lost: Mutex::new(None),
            mutex: Mutex::new(LockedState {
                ring: None,
                state: State::Suspended,
                waiting_for_data: false,
                data_notification_count: 0,
                callback_is_running: false,
                incomplete_suspension_count: 0,
            }),
        });
        stream.connection().register_stream(stream_id, Arc::downgrade(&stream));
        if initial_state == OutputState::Playing {
            stream.resume(Box::new(|_| {}));
        }
        stream
    }

    fn connection(&self) -> &Arc<ClientConnection> {
        self.connection.as_ref().unwrap()
    }

    fn control_loop(&self) -> &EventLoopHandle {
        self.connection().event_loop()
    }

    pub fn stream_id(&self) -> u64 {
        self.stream_id
    }

    fn strong_self(&self) -> Arc<RemotePlaybackStream> {
        self.weak_self
            .upgrade()
            .expect("the stream is alive while it is called")
    }

    // Returns the message that tells the server of the ring if this made one.
    fn ensure_ring_locked(&self, locked: &mut LockedState) -> Option<messages::AttachStreamRing> {
        if locked.ring.is_some() {
            return None;
        }
        // Room for the fill target plus the slack of one pump period before the ring is full.
        let ring = SharedAudioFrameRingWriter::create(
            self.sample_specification.sample_rate(),
            u32::from(self.sample_specification.channel_count()),
            self.fill_target_frames
                .wrapping_add(self.fill_target_frames.checked_div(4).unwrap()),
        )
        .unwrap();
        let attach_ring = messages::AttachStreamRing {
            stream_id: self.stream_id,
            ring: ring.duplicate_ring().unwrap(),
        };
        locked.ring = Some(ring);
        Some(attach_ring)
    }

    // Pump thread, which keeps the data callback from running meanwhile. The control thread then sends the request to
    // the server, or completes it if there is nothing for the server to do.
    pub(crate) fn apply_request(&self, request: StreamRequest, completion: PlaybackStreamRequestCompletion) {
        let mut attach_ring = None;
        let server_is_needed;
        {
            let mut locker = self.mutex.lock().unwrap();
            server_is_needed = match request {
                StreamRequest::Resume => locker.state != State::Lost,
                StreamRequest::Drain | StreamRequest::Discard => locker.state != State::Lost && locker.ring.is_some(),
            };
            if server_is_needed {
                match request {
                    StreamRequest::Resume => {
                        attach_ring = self.ensure_ring_locked(&mut locker);
                        locker.state = State::Playing;
                        locker.waiting_for_data = false;
                    }
                    StreamRequest::Drain | StreamRequest::Discard => {
                        locker.state = State::Suspended;
                        locker.incomplete_suspension_count = locker.incomplete_suspension_count.checked_add(1).unwrap();
                    }
                }
            }
        }

        let stream = self.weak_self.clone();
        self.control_loop().deferred_invoke(move || {
            // The server no longer knows the stream if it was dropped.
            let Some(stream) = stream.upgrade().filter(|_| server_is_needed) else {
                completion(Ok(()));
                return;
            };
            if let Some(attach_ring) = attach_ring {
                stream.connection().post(attach_ring);
            }
            stream.connection().send_request(
                stream.stream_id,
                request,
                Box::new(move |stream| {
                    completion(Ok(()));
                    if request != StreamRequest::Resume
                        && let Some(stream) = stream
                    {
                        stream.suspension_completed();
                    }
                }),
            );
        });
    }

    // Pump thread. Tops the ring up to the target latency; stops asking after an empty return until notified.
    pub(crate) fn fill(&self, scratch: &mut Vec<f32>) {
        let room_frames;
        let channel_count;
        let notifications_before_request;
        let now = MonotonicTime::now();
        let buffer_starts_playing_at;
        {
            let mut locker = self.mutex.lock().unwrap();
            if locker.state != State::Playing || locker.waiting_for_data || locker.incomplete_suspension_count > 0 {
                return;
            }
            let ring = locker.ring.as_ref().expect("a playing stream has a ring");
            let buffered_frames = ring.frame_capacity().wrapping_sub(ring.frames_free());
            if buffered_frames >= self.fill_target_frames {
                return;
            }
            room_frames = self.fill_target_frames.wrapping_sub(buffered_frames);
            channel_count = ring.channel_count() as usize;
            notifications_before_request = locker.data_notification_count;
            let unplayed_frames = ring
                .frames_written()
                .wrapping_sub(ring.estimate_frames_played(now.nanoseconds()));
            buffer_starts_playing_at =
                now + Duration::from_time_units(unplayed_frames as i64, 1, self.sample_specification.sample_rate());
            locker.callback_is_running = true;
        }

        // The callback runs unlocked so control calls never block on it. The ring's producer side is only touched here,
        // and the ring itself lives as long as this stream does.
        scratch.resize(room_frames.wrapping_mul(channel_count), 0.0);
        let written = {
            let mut callback = self.callback.lock().unwrap();
            let callback = callback.as_mut().expect("a playing stream has its data callback");
            callback(scratch, buffer_starts_playing_at)
        };
        assert!(written <= scratch.len());
        let mut locker = self.mutex.lock().unwrap();
        locker.callback_is_running = false;
        if locker.state == State::Lost {
            drop(locker);
            // The loss waited for the callback to return. The control thread finishes it.
            let this = self.strong_self();
            self.control_loop().deferred_invoke(move || this.finish_loss());
            return;
        }
        if written == 0 {
            // Data that was announced while the callback ran gets asked for on the next round instead of waiting on a
            // notification that already came.
            if locker.data_notification_count == notifications_before_request {
                locker.waiting_for_data = true;
            }
            return;
        }
        let ring = locker.ring.as_ref().expect("a playing stream has a ring");
        ring.try_push(&scratch[..written]);
    }

    // Control thread.
    fn suspension_completed(&self) {
        {
            let mut locker = self.mutex.lock().unwrap();
            locker.incomplete_suspension_count = locker.incomplete_suspension_count.checked_sub(1).unwrap();
        }
        self.connection().wake_pump();
    }

    // Control thread. The connection died or the server lost the stream's device. The owner is told now, or once
    // the data callback that is running has returned.
    pub(crate) fn connection_lost(&self) {
        {
            let mut locker = self.mutex.lock().unwrap();
            if locker.state == State::Lost {
                return;
            }
            locker.state = State::Lost;
            if let Some(ring) = &locker.ring {
                ring.publish_consumption(MonotonicTime::now().nanoseconds(), false);
            }
            if locker.callback_is_running {
                return;
            }
        }
        self.finish_loss();
    }

    // Control thread, once the stream is lost and its data callback is not running.
    fn finish_loss(&self) {
        let callback = self.callback.lock().unwrap().take();
        drop(callback);
        let on_output_lost = self.on_output_lost.lock().unwrap().take();
        if let Some(on_output_lost) = on_output_lost {
            on_output_lost();
        }
    }
}

impl Drop for RemotePlaybackStream {
    fn drop(&mut self) {
        self.connection().unregister_stream(self);
        let connection = self.connection.take().unwrap();
        let session = self.session.take().unwrap();
        let control_loop = connection.event_loop().clone();
        let stream_id = self.stream_id;
        // The callbacks are the owner's, whose captures are not for the pump thread to destroy.
        let callbacks = ThreadBound::new_for(
            OwnerCallbacks {
                callback: self.callback.get_mut().unwrap().take(),
                on_output_lost: self.on_output_lost.get_mut().unwrap().take(),
            },
            control_loop.thread(),
        );
        // The last reference may go on the pump thread. The connection is reference counted on its own thread only, so
        // the reference moves into the deferred call and is released there, along with the goodbye. The session goes
        // after it, so the server hears of the stream's end first.
        run_on_control_loop(&control_loop, move || {
            drop(callbacks);
            connection.stream_destroyed(stream_id);
            drop(session);
            drop(connection);
        });
    }
}

impl PlaybackStream for RemotePlaybackStream {
    fn sample_specification(&self) -> SampleSpecification {
        self.sample_specification
    }

    fn name(&self) -> String {
        "Remote".into()
    }

    fn resume(&self, completion: PlaybackStreamRequestCompletion) {
        if self.mutex.lock().unwrap().state == State::Lost {
            run_on_control_loop(self.control_loop(), move || completion(Ok(())));
            return;
        }
        self.connection()
            .queue_request(self.weak_self.clone(), StreamRequest::Resume, completion);
    }

    fn drain_buffer_and_suspend(&self, completion: PlaybackStreamRequestCompletion) {
        self.connection()
            .queue_request(self.weak_self.clone(), StreamRequest::Drain, completion);
    }

    fn discard_buffer_and_suspend(&self, completion: PlaybackStreamRequestCompletion) {
        self.connection()
            .queue_request(self.weak_self.clone(), StreamRequest::Discard, completion);
    }

    fn notify_data_available(&self) {
        {
            let mut locker = self.mutex.lock().unwrap();
            locker.waiting_for_data = false;
            locker.data_notification_count = locker.data_notification_count.wrapping_add(1);
        }
        self.connection().wake_pump();
    }

    fn set_volume(&self, volume: f64, completion: PlaybackStreamRequestCompletion) {
        let this = self.strong_self();
        run_on_control_loop(self.control_loop(), move || {
            let lost = this.mutex.lock().unwrap().state == State::Lost;
            if !lost {
                this.connection().post(messages::SetStreamVolume {
                    stream_id: this.stream_id,
                    volume: volume as f32,
                });
            }
            completion(Ok(()));
        });
    }

    fn set_on_output_lost(&self, on_output_lost: Option<Box<dyn FnOnce() + Send>>) {
        *self.on_output_lost.lock().unwrap() = on_output_lost;
    }
}

#[cfg(all(test, cpp_audio_test_support, unix))]
mod tests;
