/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::playback_debug_info::AudioOutputDebugInfo;
use crate::sinks::audio_sink::AudioSink;
use ak::error::Error;
use ak::time::Duration;

pub type AudioOutputErrorHandler = Box<dyn FnMut(Error) + Send>;

// An audio sink that plays what it pulls through an audio output.
pub trait AudioOutputSink: AudioSink {
    // Opens the output, which nothing is heard from before.
    fn start(&self);
    fn set_volume(&self, volume: f64);

    // Replaces the output's queued audio with audio read again from the input, from the clock's current time.
    fn reseek_input(&self);

    // A sink that drives the playback's clock changes along with it, so only a sink that follows the clock needs
    // these.
    fn clock_paused(&self) {}
    fn clock_resumed(&self) {}
    fn clock_seeked(&self, _timestamp: Duration) {}

    // Describes the stream that the output plays through, once it has been opened.
    fn debug_info(&self) -> AudioOutputDebugInfo;

    fn set_on_audio_output_error(&self, handler: Option<AudioOutputErrorHandler>);
}
