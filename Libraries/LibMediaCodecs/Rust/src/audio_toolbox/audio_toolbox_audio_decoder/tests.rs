/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::AudioToolboxAudioDecoder;
use crate::tests::platform_aac_decoding::{self, PlatformAACDecoder};

const DECODER: PlatformAACDecoder = PlatformAACDecoder {
    try_create: AudioToolboxAudioDecoder::try_create,
    outputs_a_packet_once_it_has_the_next: false,
};

#[test]
fn decodes_aac_lc() {
    platform_aac_decoding::decodes_aac_lc(DECODER);
}

#[test]
fn aac_output_stops_at_the_mp4_edit_end() {
    platform_aac_decoding::aac_output_stops_at_the_mp4_edit_end(DECODER);
}

#[test]
fn discarded_output_is_dropped() {
    platform_aac_decoding::discarded_output_is_dropped(DECODER);
}

#[test]
fn he_aac_output_stays_contiguous_across_the_frames_that_sbr_delays() {
    platform_aac_decoding::he_aac_output_stays_contiguous_across_the_frames_that_sbr_delays(DECODER);
}

#[test]
fn flushing_restarts_output_at_the_next_packet() {
    platform_aac_decoding::flushing_restarts_output_at_the_next_packet(DECODER);
}

#[test]
fn a_new_configuration_takes_over_once_the_previous_output_is_written() {
    platform_aac_decoding::a_new_configuration_takes_over_once_the_previous_output_is_written(DECODER);
}

#[test]
fn surround_channels_are_written_in_the_order_of_their_channel_map() {
    platform_aac_decoding::surround_channels_are_written_in_the_order_of_their_channel_map(DECODER);
}

#[test]
fn aac_without_a_configuration_is_left_to_another_decoder() {
    platform_aac_decoding::aac_without_a_configuration_is_left_to_another_decoder(DECODER);
}

#[test]
fn input_after_the_end_of_stream_is_rejected_until_flushed() {
    platform_aac_decoding::input_after_the_end_of_stream_is_rejected_until_flushed(DECODER);
}

#[test]
fn delayed_output_is_trimmed_before_overlapping_input() {
    platform_aac_decoding::delayed_output_is_trimmed_before_overlapping_input(DECODER);
}
