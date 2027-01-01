/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::WindowsMediaFoundationAudioDecoder;
use crate::tests::platform_aac_decoding::{self, PlatformAACDecoder};

const DECODER: PlatformAACDecoder = PlatformAACDecoder {
    try_create: WindowsMediaFoundationAudioDecoder::try_create,
    outputs_a_packet_once_it_has_the_next: true,
};

fn with_decoder(test: fn(PlatformAACDecoder)) {
    if !crate::windows_media_foundation::ladybird_media_load_mfplat() {
        crate::tests::skip_unless_decoders_are_required("Media Foundation is unavailable");
        return;
    }
    test(DECODER);
}

#[test]
fn decodes_aac_lc() {
    with_decoder(platform_aac_decoding::decodes_aac_lc);
}

#[test]
fn aac_output_stops_at_the_mp4_edit_end() {
    with_decoder(platform_aac_decoding::aac_output_stops_at_the_mp4_edit_end);
}

#[test]
fn discarded_output_is_dropped() {
    with_decoder(platform_aac_decoding::discarded_output_is_dropped);
}

#[test]
fn he_aac_output_stays_contiguous_across_the_frames_that_sbr_delays() {
    with_decoder(platform_aac_decoding::he_aac_output_stays_contiguous_across_the_frames_that_sbr_delays);
}

#[test]
fn flushing_restarts_output_at_the_next_packet() {
    with_decoder(platform_aac_decoding::flushing_restarts_output_at_the_next_packet);
}

#[test]
fn a_new_configuration_takes_over_once_the_previous_output_is_written() {
    with_decoder(platform_aac_decoding::a_new_configuration_takes_over_once_the_previous_output_is_written);
}

#[test]
fn surround_channels_are_written_in_the_order_of_their_channel_map() {
    with_decoder(platform_aac_decoding::surround_channels_are_written_in_the_order_of_their_channel_map);
}

#[test]
fn aac_without_a_configuration_is_left_to_another_decoder() {
    with_decoder(platform_aac_decoding::aac_without_a_configuration_is_left_to_another_decoder);
}

#[test]
fn input_after_the_end_of_stream_is_rejected_until_flushed() {
    with_decoder(platform_aac_decoding::input_after_the_end_of_stream_is_rejected_until_flushed);
}

#[test]
fn delayed_output_is_trimmed_before_overlapping_input() {
    with_decoder(platform_aac_decoding::delayed_output_is_trimmed_before_overlapping_input);
}
