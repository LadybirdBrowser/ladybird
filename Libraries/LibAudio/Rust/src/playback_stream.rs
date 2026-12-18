/*
 * Copyright (c) 2026-present, the Ladybird developers.
 * Copyright (c) 2023-2025, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::client_connection::ClientConnection;
use crate::null_playback_stream::NullPlaybackStream;
use crate::output_session::OutputSession;
use crate::sample_specification::SampleSpecification;
use ak::error::{Error, ErrorOr};
use ak::time::MonotonicTime;
use std::sync::{Arc, Mutex};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(i32)]
pub enum OutputState {
    Playing,
    Suspended,
}

// Returns how many interleaved samples it wrote to the start of the buffer.
// It runs on one thread at a time, which may be any thread.
// It is not running once a drain or discard has completed, and isn't called again until the stream is resumed.
// It may still run once more after the stream is dropped.
pub type AudioDataRequestCallback = Box<dyn FnMut(&mut [f32], MonotonicTime) -> usize + Send>;

// Called once with whether the request succeeded. The stream calls it on any thread, which may be the thread that made
// the request before the request returns.
pub type PlaybackStreamRequestCompletion = Box<dyn FnOnce(ErrorOr<()>) + Send>;

// Called once with the stream or the reason there is none, on the thread that opened the output: either before
// open_output() returns, or later from that thread's event loop.
pub type PlaybackStreamCreationCompletion = Box<dyn FnOnce(Result<Arc<dyn PlaybackStream>, Error>) + Send>;

// This class implements high-level audio playback behavior. It is primarily intended as an abstract cross-platform
// interface to be used by Ladybird (and its dependent libraries) for playback.
//
// The interface is designed to be simple and robust. All control functions can be called safely from any thread.
pub trait PlaybackStream: Send + Sync {
    fn sample_specification(&self) -> SampleSpecification;
    // Describes where the stream plays, for people diagnosing playback.
    fn name(&self) -> String;

    // Resume playback from the suspended state, requesting new data for audio buffers as soon as possible.
    fn resume(&self, completion: PlaybackStreamRequestCompletion);
    // Completes playback of any buffered audio data and then suspends playback and buffering.
    fn drain_buffer_and_suspend(&self, completion: PlaybackStreamRequestCompletion);
    // Drops any buffered audio data and then suspends playback and buffering. This can used be to stop playback
    // as soon as possible instead of waiting for remaining audio to play.
    fn discard_buffer_and_suspend(&self, completion: PlaybackStreamRequestCompletion);

    // Notifies the stream that the data request callback may be able to provide data now. This is used to
    // wake playback streams that have stopped requesting data due to an underrun.
    fn notify_data_available(&self);

    fn set_volume(&self, volume: f64, completion: PlaybackStreamRequestCompletion);

    // Unlike the control functions, this must be called on the creating thread, where the callback runs once when the
    // output device can no longer play this stream. The data callback is not running then, and is not invoked again.
    // Streams whose device is never lost may drop it.
    fn set_on_output_lost(&self, on_output_lost: Option<Box<dyn FnOnce() + Send>>);
}

// The null fallback needs the callback the failed AudioServer stream was given, and a callback is not copyable. Only
// one of the two ever calls it.
type SharedDataRequestCallback = Arc<Mutex<AudioDataRequestCallback>>;

fn make_data_request_callback(shared_callback: &SharedDataRequestCallback) -> AudioDataRequestCallback {
    let shared_callback = shared_callback.clone();
    Box::new(move |buffer, buffer_starts_playing_at| {
        (shared_callback.lock().unwrap())(buffer, buffer_starts_playing_at)
    })
}

fn fall_back_to_null(
    error: Error,
    initial_output_state: OutputState,
    target_latency_ms: u32,
    shared_callback: &SharedDataRequestCallback,
    completion: PlaybackStreamCreationCompletion,
) {
    ak::warnln!("Failed to create playback stream: {error}; falling back to null output");
    completion(Ok(NullPlaybackStream::create(
        initial_output_state,
        target_latency_ms,
        make_data_request_callback(shared_callback),
    )));
}

// Begins creating a new audio output and calls the completion once it is ready. The output is the AudioServer when this
// process can reach one, which plays it as part of the session, and otherwise a null stream that discards what it is
// given. The initial output state determines whether playback begins immediately. The data callback is only invoked on
// one thread at a time.
pub fn create(
    initial_output_state: OutputState,
    target_latency_ms: u32,
    session: Arc<OutputSession>,
    data_request_callback: AudioDataRequestCallback,
    completion: PlaybackStreamCreationCompletion,
) {
    let shared_callback = Arc::new(Mutex::new(data_request_callback));

    // Only the AudioServer opens devices. A process with no server to reach plays into nothing.
    if !ClientConnection::has_transport_factory() {
        let no_server = Error::from_string_literal("No AudioServer to reach");
        fall_back_to_null(
            no_server,
            initial_output_state,
            target_latency_ms,
            &shared_callback,
            completion,
        );
        return;
    }

    ClientConnection::acquire_asynchronously(Box::new(move |connection| {
        let connection = match connection {
            Ok(connection) => connection,
            Err(error) => {
                fall_back_to_null(
                    error,
                    initial_output_state,
                    target_latency_ms,
                    &shared_callback,
                    completion,
                );
                return;
            }
        };
        connection.create_stream(
            initial_output_state,
            target_latency_ms,
            session,
            make_data_request_callback(&shared_callback),
            Box::new(move |stream| match stream {
                Ok(stream) => completion(Ok(stream)),
                Err(error) => fall_back_to_null(
                    error,
                    initial_output_state,
                    target_latency_ms,
                    &shared_callback,
                    completion,
                ),
            }),
        );
    }));
}
