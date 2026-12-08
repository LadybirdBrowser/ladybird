/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use ak::time::Duration;
use libmedia_rust::audio_block::AudioBlock;
use libmedia_rust::decoder_error::DecoderErrorOr;

pub trait TimeStretcher: Send {
    fn preroll_frame_count(&self) -> i64;
    fn flush(&mut self, media_start_timestamp: Duration, output_start_frame_index: i64);

    fn set_rate(&mut self, rate: f32);

    fn push_block(&mut self, block: &AudioBlock);
    fn retrieve_block(&mut self, into: &mut AudioBlock) -> DecoderErrorOr<()>;
    fn signal_end_of_stream(&mut self);
}
