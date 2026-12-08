/*
 * Copyright (c) 2026-present, the Ladybird developers.
 * Copyright (c) 2025, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::audio_block::AudioBlock;
use crate::coded_frame::CodedFrame;
use crate::decoder_error::DecoderErrorOr;

pub trait AudioDecoder: Send {
    fn receive_coded_data(&mut self, coded_frame: &CodedFrame) -> DecoderErrorOr<()>;
    fn signal_end_of_stream(&mut self);
    // Writes buffered audio samples to the provided block, up to its capacity.
    fn write_next_block(&mut self, block: &mut AudioBlock) -> DecoderErrorOr<()>;

    fn flush(&mut self);

    // Describes the implementation that decodes, for people diagnosing playback.
    fn name(&self) -> String;
}
