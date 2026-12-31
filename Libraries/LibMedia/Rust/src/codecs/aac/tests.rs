/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::codec_parameters::parse_codec_parameters_string;
use libaudio_rust::limits::{MAX_AUDIO_SAMPLE_RATE, MIN_AUDIO_SAMPLE_RATE};

#[test]
fn aac_configuration_record_matches_its_codec_string() {
    // AAC-LC at 44100 Hz, stereo.
    let audio_specific_config: [u8; 2] = [0x12, 0x10];

    let parameters = parse_configuration_record(&audio_specific_config, 0x40);
    assert!(parameters.is_some());

    let codec = parse_codec_parameters_string("mp4a.40.2");
    assert!(codec.is_some());
    assert_eq!(parameters.unwrap(), *codec.unwrap().aac_parameters().unwrap());
}

#[test]
fn aac_configuration_record_reads_an_escaped_audio_object_type() {
    // An audio object type of 31 escapes to six further bits holding the type less 32.
    let audio_specific_config: [u8; 2] = [0xf8, 0x20];

    let parameters = parse_configuration_record(&audio_specific_config, 0x40);
    assert!(parameters.is_some());
    assert_eq!(parameters.unwrap().audio_object_type, Some(33));
}

#[test]
fn aac_configuration_record_carries_the_object_type_indication_it_is_given() {
    let audio_specific_config: [u8; 2] = [0x12, 0x10];

    let parameters = parse_configuration_record(&audio_specific_config, 0x67);
    assert!(parameters.is_some());
    assert_eq!(parameters.unwrap().object_type_indication, 0x67);
    assert!(parameters.unwrap().is_fully_specified());
}

#[test]
fn aac_configuration_record_rejects_a_truncated_config() {
    assert!(parse_configuration_record(&[], 0x40).is_none());

    // The escape needs six more bits than the single byte holds.
    let escaped_without_extension: [u8; 1] = [0xf8];
    assert!(parse_configuration_record(&escaped_without_extension, 0x40).is_none());
}

#[test]
fn aac_explicit_spectral_band_replication_is_read_from_hierarchical_signaling() {
    // SBR at 48000 Hz over an AAC-LC core at 48000 Hz, stereo, as hls.js 0.12.4 writes for Chromium.
    let spectral_band_replication: [u8; 4] = [0x29, 0x91, 0x88, 0x00];
    let parameters = parse_explicit_spectral_band_replication(&spectral_band_replication);
    assert!(parameters.is_some());
    let parameters = parameters.unwrap();
    assert_eq!(parameters.core_audio_object_type, LOW_COMPLEXITY_AUDIO_OBJECT_TYPE);
    assert_eq!(parameters.core_sample_rate, 48000);
    assert_eq!(parameters.channel_count, 2);
    assert_eq!(
        parameters.general_audio_specific_config,
        GeneralAudioSpecificConfig::default()
    );
    assert_eq!(parameters.output_sample_rate, 48000);

    // Parametric stereo at 48000 Hz over a mono AAC-LC core at 24000 Hz.
    let parametric_stereo: [u8; 4] = [0xeb, 0x09, 0x88, 0x00];
    let parameters = parse_explicit_spectral_band_replication(&parametric_stereo);
    assert!(parameters.is_some());
    let parameters = parameters.unwrap();
    assert_eq!(parameters.core_sample_rate, 24000);
    assert_eq!(parameters.channel_count, 1);
    assert_eq!(parameters.output_sample_rate, 48000);
}

#[test]
fn aac_explicit_spectral_band_replication_is_read_from_backward_compatible_signaling() {
    let created = create_configuration_record(
        LOW_COMPLEXITY_AUDIO_OBJECT_TYPE,
        24000,
        2,
        Some(48000),
        &GeneralAudioSpecificConfig::default(),
    )
    .unwrap();
    let parameters = parse_explicit_spectral_band_replication(&created);
    assert!(parameters.is_some());
    let parameters = parameters.unwrap();
    assert_eq!(parameters.core_audio_object_type, LOW_COMPLEXITY_AUDIO_OBJECT_TYPE);
    assert_eq!(parameters.core_sample_rate, 24000);
    assert_eq!(parameters.channel_count, 2);
    assert_eq!(
        parameters.general_audio_specific_config,
        GeneralAudioSpecificConfig::default()
    );
    assert_eq!(parameters.output_sample_rate, 48000);

    // A core coder delay lengthens the GASpecificConfig before the sync extension.
    let depends_on_core_coder: [u8; 7] = [0x13, 0x92, 0x91, 0xa1, 0x5b, 0x96, 0x80];
    let parameters = parse_explicit_spectral_band_replication(&depends_on_core_coder);
    assert!(parameters.is_some());
    let parameters = parameters.unwrap();
    assert_eq!(parameters.core_sample_rate, 22050);
    assert_eq!(parameters.general_audio_specific_config.core_coder_delay, Some(0x1234));
    assert_eq!(parameters.output_sample_rate, 44100);

    let escaped_output_sample_rate: [u8; 8] = [0x11, 0x90, 0x56, 0xe5, 0xf8, 0x06, 0x1a, 0x80];
    let parameters = parse_explicit_spectral_band_replication(&escaped_output_sample_rate);
    assert!(parameters.is_some());
    assert_eq!(parameters.unwrap().output_sample_rate, 50000);
}

#[test]
fn aac_explicit_spectral_band_replication_is_absent_or_not_understood() {
    let low_complexity: [u8; 2] = [0x11, 0x90];
    assert!(parse_explicit_spectral_band_replication(&low_complexity).is_none());

    // The sync extension declares that SBR is not present.
    let declared_absent: [u8; 5] = [0x11, 0x90, 0x56, 0xe5, 0x00];
    assert!(parse_explicit_spectral_band_replication(&declared_absent).is_none());

    // A channel configuration of zero carries a program config element.
    let program_config_element: [u8; 4] = [0x29, 0x81, 0x88, 0x00];
    assert!(parse_explicit_spectral_band_replication(&program_config_element).is_none());

    // An AAC-LD core.
    let low_delay_core: [u8; 4] = [0x29, 0x91, 0xdc, 0x00];
    assert!(parse_explicit_spectral_band_replication(&low_delay_core).is_none());

    let truncated: [u8; 3] = [0x29, 0x91, 0x88];
    assert!(parse_explicit_spectral_band_replication(&truncated).is_none());
}

fn core_configuration_record(audio_specific_config: &[u8]) -> Option<Box<[u8]>> {
    let parameters = parse_explicit_spectral_band_replication(audio_specific_config)?;
    Some(
        create_configuration_record(
            parameters.core_audio_object_type,
            parameters.core_sample_rate,
            parameters.channel_count,
            None,
            &parameters.general_audio_specific_config,
        )
        .unwrap(),
    )
}

#[test]
fn aac_configuration_record_is_recreated_from_its_core() {
    let expected_low_complexity: [u8; 2] = [0x11, 0x90];

    let hierarchical: [u8; 4] = [0x29, 0x91, 0x88, 0x00];
    assert_eq!(
        &*core_configuration_record(&hierarchical).unwrap(),
        &expected_low_complexity
    );

    let backward_compatible = create_configuration_record(
        LOW_COMPLEXITY_AUDIO_OBJECT_TYPE,
        48000,
        2,
        Some(48000),
        &GeneralAudioSpecificConfig::default(),
    )
    .unwrap();
    assert_eq!(
        &*core_configuration_record(&backward_compatible).unwrap(),
        &expected_low_complexity
    );

    // The GASpecificConfig is carried over: 960-sample frames, a core coder delay, and the third extension flag.
    let frame_length_flag: [u8; 4] = [0x29, 0x91, 0x8a, 0x00];
    let expected_frame_length_flag: [u8; 2] = [0x11, 0x94];
    assert_eq!(
        &*core_configuration_record(&frame_length_flag).unwrap(),
        &expected_frame_length_flag
    );

    let depends_on_core_coder: [u8; 7] = [0x13, 0x92, 0x91, 0xa1, 0x5b, 0x96, 0x80];
    let expected_depends_on_core_coder: [u8; 4] = [0x13, 0x92, 0x91, 0xa0];
    assert_eq!(
        &*core_configuration_record(&depends_on_core_coder).unwrap(),
        &expected_depends_on_core_coder
    );

    let extension_flag_3: [u8; 4] = [0x29, 0x91, 0x88, 0xc0];
    let expected_extension_flag_3: [u8; 3] = [0x11, 0x91, 0x80];
    assert_eq!(
        &*core_configuration_record(&extension_flag_3).unwrap(),
        &expected_extension_flag_3
    );
}

#[test]
fn aac_configuration_record_is_created_from_stream_parameters() {
    let low_complexity = create_configuration_record(
        LOW_COMPLEXITY_AUDIO_OBJECT_TYPE,
        48000,
        2,
        None,
        &GeneralAudioSpecificConfig::default(),
    )
    .unwrap();
    let expected_low_complexity: [u8; 2] = [0x11, 0x90];
    assert_eq!(&*low_complexity, &expected_low_complexity);

    // A stream that upsamples names its extension's rate after the core configuration.
    let spectral_band_replication = create_configuration_record(
        LOW_COMPLEXITY_AUDIO_OBJECT_TYPE,
        24000,
        2,
        Some(48000),
        &GeneralAudioSpecificConfig::default(),
    )
    .unwrap();
    let expected_spectral_band_replication: [u8; 5] = [0x13, 0x10, 0x56, 0xe5, 0x98];
    assert_eq!(&*spectral_band_replication, &expected_spectral_band_replication);
}

#[test]
fn aac_configuration_record_escapes_a_sample_rate_it_cannot_name() {
    let configuration = create_configuration_record(
        LOW_COMPLEXITY_AUDIO_OBJECT_TYPE,
        37800,
        1,
        None,
        &GeneralAudioSpecificConfig::default(),
    )
    .unwrap();

    // The escaped index is followed by the rate itself, then the channel configuration.
    let expected: [u8; 5] = [0x17, 0x80, 0x49, 0xd4, 0x08];
    assert_eq!(&*configuration, &expected);
}

#[test]
fn aac_configuration_record_rejects_channel_counts_it_cannot_describe() {
    let default_config = GeneralAudioSpecificConfig::default();
    assert!(create_configuration_record(LOW_COMPLEXITY_AUDIO_OBJECT_TYPE, 48000, 7, None, &default_config).is_err());
    assert!(create_configuration_record(LOW_COMPLEXITY_AUDIO_OBJECT_TYPE, 48000, 0, None, &default_config).is_err());
}

#[test]
fn aac_configuration_record_refuses_sample_rates_outside_the_supported_range() {
    let create = |sample_rate: u32, spectral_band_replication_sample_rate: Option<u32>| {
        create_configuration_record(
            LOW_COMPLEXITY_AUDIO_OBJECT_TYPE,
            sample_rate,
            2,
            spectral_band_replication_sample_rate,
            &GeneralAudioSpecificConfig::default(),
        )
    };

    assert!(create(MIN_AUDIO_SAMPLE_RATE, None).is_ok());
    assert!(create(MAX_AUDIO_SAMPLE_RATE / 2, Some(MAX_AUDIO_SAMPLE_RATE)).is_ok());

    assert_eq!(
        create(MIN_AUDIO_SAMPLE_RATE - 1, None).unwrap_err().category(),
        DecoderErrorCategory::NotImplemented
    );
    assert_eq!(
        create(MAX_AUDIO_SAMPLE_RATE + 1, None).unwrap_err().category(),
        DecoderErrorCategory::NotImplemented
    );
    assert_eq!(
        create(MAX_AUDIO_SAMPLE_RATE / 2, Some(MAX_AUDIO_SAMPLE_RATE + 2))
            .unwrap_err()
            .category(),
        DecoderErrorCategory::NotImplemented
    );
    assert_eq!(
        create(MIN_AUDIO_SAMPLE_RATE - 1, Some((MIN_AUDIO_SAMPLE_RATE - 1) * 2))
            .unwrap_err()
            .category(),
        DecoderErrorCategory::NotImplemented
    );
}

#[test]
fn aac_configuration_record_is_wrapped_in_an_elementary_stream_descriptor() {
    // AAC-LC at 48000 Hz, stereo.
    let audio_specific_config: [u8; 2] = [0x11, 0x90];

    let descriptor = elementary_stream_descriptor_for_configuration_record(&audio_specific_config).unwrap();

    #[rustfmt::skip]
    let expected: [u8; 39] = [
        0x03, 0x80, 0x80, 0x80, 0x22,
        0x00, 0x00, 0x00,
        0x04, 0x80, 0x80, 0x80, 0x14,
        0x40, 0x15, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x05, 0x80, 0x80, 0x80, 0x02,
        0x11, 0x90,
        0x06, 0x80, 0x80, 0x80, 0x01,
        0x02,
    ];
    assert_eq!(*descriptor, expected);
}

#[test]
fn aac_elementary_stream_descriptor_omits_an_empty_configuration_record() {
    let descriptor = elementary_stream_descriptor_for_configuration_record(&[]).unwrap();

    #[rustfmt::skip]
    let expected: [u8; 32] = [
        0x03, 0x80, 0x80, 0x80, 0x1b,
        0x00, 0x00, 0x00,
        0x04, 0x80, 0x80, 0x80, 0x0d,
        0x40, 0x15, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x06, 0x80, 0x80, 0x80, 0x01,
        0x02,
    ];
    assert_eq!(*descriptor, expected);
}

#[test]
fn packet_duration_uses_the_core_rate_and_frame_length() {
    assert_eq!(packet_samples_and_rate(&[0x12, 0x10]), Some((1024, 44100)));
    assert_eq!(packet_samples_and_rate(&[0x12, 0x14]), Some((960, 44100)));
    assert_eq!(packet_samples_and_rate(&[0x2b, 0x11, 0x88, 0x00]), Some((1024, 24000)));
    assert_eq!(packet_samples_and_rate(&[0x12]), None);
}
