/*
 * Copyright (c) 2026-present, the Ladybird developers.
 * Copyright (c) 2025, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use ak::error::ErrorOr;
use libaudio_rust::sample_specification::SampleSpecification;
use libmedia_rust::audio_block::AudioBlock;
use libmedia_rust::decoder_error::DecoderErrorOr;

pub trait AudioConverter: Send {
    fn set_output_sample_specification(&mut self, sample_specification: SampleSpecification) -> ErrorOr<()>;

    fn push_block(&mut self, block: &AudioBlock) -> ErrorOr<()>;
    fn retrieve_block(&mut self, into: &mut AudioBlock) -> DecoderErrorOr<()>;
    fn signal_end_of_stream(&mut self);
    fn flush(&mut self);
}
