/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#[cfg(test)]
use libaudio_rust::null_playback_stream::NullPlaybackStream;
use libaudio_rust::output_session::OutputSession;
use libaudio_rust::playback_stream;
use libaudio_rust::playback_stream::OutputState;
use std::sync::Arc;

use libaudio_rust::playback_stream::{AudioDataRequestCallback, PlaybackStreamCreationCompletion};

#[cfg(test)]
pub mod test_support;

pub type OpenOutput =
    Box<dyn Fn(OutputState, u32, AudioDataRequestCallback, PlaybackStreamCreationCompletion) + Send + Sync>;

// Opens the audio outputs of one source of sound. A playback manager hands its factory to every sink it creates, and a
// sink opens another output with it after losing one.
pub struct AudioOutputFactory {
    open_output: OpenOutput,
}

impl AudioOutputFactory {
    // The outputs are whatever the function opens, such as streams that a test drives itself.
    #[cfg(test)]
    pub fn create(open_output: OpenOutput) -> Arc<AudioOutputFactory> {
        Arc::new(AudioOutputFactory { open_output })
    }

    // The outputs play as part of the session.
    pub fn create_for_session(session: Arc<OutputSession>) -> Arc<AudioOutputFactory> {
        Arc::new(AudioOutputFactory {
            open_output: Box::new(
                move |initial_output_state, target_latency_ms, data_request_callback, completion| {
                    playback_stream::create(
                        initial_output_state,
                        target_latency_ms,
                        session.clone(),
                        data_request_callback,
                        completion,
                    );
                },
            ),
        })
    }

    // The outputs discard what they are given, at the pace a device would play it.
    #[cfg(test)]
    pub fn create_null() -> Arc<AudioOutputFactory> {
        Arc::new(AudioOutputFactory {
            open_output: Box::new(
                |initial_output_state, target_latency_ms, data_request_callback, completion| {
                    completion(Ok(NullPlaybackStream::create(
                        initial_output_state,
                        target_latency_ms,
                        data_request_callback,
                    )));
                },
            ),
        })
    }

    pub fn open_output(
        &self,
        initial_output_state: OutputState,
        target_latency_ms: u32,
        data_request_callback: AudioDataRequestCallback,
        completion: PlaybackStreamCreationCompletion,
    ) {
        (self.open_output)(
            initial_output_state,
            target_latency_ms,
            data_request_callback,
            completion,
        );
    }
}

#[cfg(all(test, cpp_audio_test_support, unix))]
mod tests;
