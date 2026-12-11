/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::codec_id::CodecID;
use crate::codec_parameters::{
    ParsedCodec, codec_parameters_string, parse_configuration_record, parsed_codec_for_coded_frame,
};
use crate::codecs::nal_unit::{NALUnitFraming, NALUnitIterator};
use crate::codecs::stream_format_tracker::StreamFormatTracker;
use crate::codecs::video_bitstream_metadata_tracker::VideoBitstreamMetadataTracker;
use crate::codecs::{h264, h265, vp9};
use crate::coded_frame::CodedFrame;
use crate::color::coding_independent_code_points::{
    CodingIndependentCodePoints, ColorPrimaries, MatrixCoefficients, TransferCharacteristics, VideoFullRangeFlag,
};
use crate::color::color_metadata::ColorMetadata;
use crate::decoder_error::DecoderErrorCategory;
use crate::demuxer_registry::create_demuxer;
use crate::incrementally_populated_stream::IncrementallyPopulatedStream;
use crate::media_stream::MediaStream;
use crate::subsampling::Subsampling;
use crate::test_support::{HEVC_DOLBY_VISION_RPUS_SCENE_PEAKS, ScenePeakChecker, read_test_file};
use crate::track_type::TrackType;
use std::sync::Arc;

#[test]
fn a_stream_neither_the_frame_nor_the_container_describes_is_read_from_its_bitstream() {
    let stream: Arc<dyn MediaStream> =
        IncrementallyPopulatedStream::create_from_data(&read_test_file("./vp9_in_webm.webm"));
    let demuxer = create_demuxer(&stream).unwrap();
    let track = demuxer.get_preferred_track_for_type(TrackType::Video).unwrap();
    assert!(track.is_some());
    let mut reader = demuxer.create_context_for_track(track.as_ref().unwrap()).unwrap();
    let coded_frame = reader.get_next_sample_for_track().unwrap();

    // Nothing but the bitstream is offered, so the profile can only have come from the frame header.
    let parsed = parsed_codec_for_coded_frame(&coded_frame, &ParsedCodec::new(CodecID::VP9));
    assert!(parsed.vp9_parameters().is_some());
    assert_eq!(parsed.vp9_parameters().unwrap().profile, 0);
    assert_eq!(parsed.vp9_parameters().unwrap().bit_depth, 8);
}

fn first_video_frame_of(path: &str) -> CodedFrame {
    let stream: Arc<dyn MediaStream> = IncrementallyPopulatedStream::create_from_data(&read_test_file(path));
    let demuxer = create_demuxer(&stream).unwrap();
    let track = demuxer.get_preferred_track_for_type(TrackType::Video).unwrap().unwrap();
    let mut reader = demuxer.create_context_for_track(&track).unwrap();
    reader.get_next_sample_for_track().unwrap()
}

fn copy_of_frame_with_data(frame: &CodedFrame, data: &[u8]) -> CodedFrame {
    CodedFrame::new(
        frame.codec_id(),
        frame.presentation_timestamp(),
        frame.decode_timestamp(),
        frame.duration(),
        frame.flags(),
        data.into(),
        None,
    )
}

#[test]
fn an_in_band_sequence_header_describes_the_codec_like_the_configuration_record() {
    let frame = first_video_frame_of("./av1_in_webm.webm");
    let configured_codec = parse_configuration_record(frame.codec_id(), frame.new_codec_configuration().unwrap());
    assert!(configured_codec.is_some());

    let mut tracker =
        StreamFormatTracker::create(&ParsedCodec::new(frame.codec_id()), &[], NALUnitFraming::LengthPrefixed).unwrap();
    assert!(!tracker.parsed_codec().has_parameters());
    let frame_without_configuration = copy_of_frame_with_data(&frame, frame.data());
    assert!(tracker.apply_coded_frame(&frame_without_configuration).unwrap());
    assert_eq!(
        codec_parameters_string(tracker.parsed_codec()),
        codec_parameters_string(configured_codec.as_ref().unwrap())
    );
    assert!(!tracker.apply_coded_frame(&frame_without_configuration).unwrap());
}

struct ParameterSetsForTest<'a> {
    sequence: Vec<&'a [u8]>,
    nal_unit_length_size: u8,
}

fn h264_parameter_sets(configuration: &[u8]) -> Option<ParameterSetsForTest<'_>> {
    h264::parse_parameter_sets_from_configuration_record(configuration).map(|sets| ParameterSetsForTest {
        sequence: sets.sequence,
        nal_unit_length_size: sets.nal_unit_length_size,
    })
}

fn h265_parameter_sets(configuration: &[u8]) -> Option<ParameterSetsForTest<'_>> {
    h265::parse_parameter_sets_from_configuration_record(configuration).map(|sets| ParameterSetsForTest {
        sequence: sets.sequence,
        nal_unit_length_size: sets.nal_unit_length_size,
    })
}

// A stream may repeat its parameter sets in band, so a frame is given the configuration record's own ahead of its
// slices.
fn check_in_band_sequence_parameter_set(
    parse_parameter_sets_from_configuration_record: fn(&[u8]) -> Option<ParameterSetsForTest<'_>>,
    path: &str,
) {
    let frame = first_video_frame_of(path);
    let configuration = frame.new_codec_configuration().unwrap();
    let configured_codec = parse_configuration_record(frame.codec_id(), configuration);
    assert!(configured_codec.is_some());
    let parameter_sets = parse_parameter_sets_from_configuration_record(configuration);
    assert!(parameter_sets.is_some() && !parameter_sets.as_ref().unwrap().sequence.is_empty());
    let parameter_sets = parameter_sets.unwrap();

    // Without a configuration, the tracker reads NAL units with four-byte lengths.
    let mut data: Vec<u8> = Vec::new();
    let append_nal_unit = |data: &mut Vec<u8>, nal_unit: &[u8]| {
        for shift in [24, 16, 8, 0] {
            data.push((nal_unit.len() >> shift) as u8);
        }
        data.extend_from_slice(nal_unit);
    };
    let append_frame_nal_units = |data: &mut Vec<u8>| {
        let mut iterator = NALUnitIterator::new(frame.data(), parameter_sets.nal_unit_length_size);
        for nal_unit in iterator.by_ref() {
            append_nal_unit(data, nal_unit);
        }
        assert!(!iterator.has_error());
    };

    let mut tracker =
        StreamFormatTracker::create(&ParsedCodec::new(frame.codec_id()), &[], NALUnitFraming::LengthPrefixed).unwrap();
    append_frame_nal_units(&mut data);
    assert!(
        !tracker
            .apply_coded_frame(&copy_of_frame_with_data(&frame, &data))
            .unwrap()
    );
    assert!(!tracker.parsed_codec().has_parameters());

    data.clear();
    append_nal_unit(&mut data, parameter_sets.sequence[0]);
    append_frame_nal_units(&mut data);
    assert!(
        tracker
            .apply_coded_frame(&copy_of_frame_with_data(&frame, &data))
            .unwrap()
    );
    assert_eq!(
        codec_parameters_string(tracker.parsed_codec()),
        codec_parameters_string(configured_codec.as_ref().unwrap())
    );

    let configured_tracker = StreamFormatTracker::create(
        &ParsedCodec::new(frame.codec_id()),
        configuration,
        NALUnitFraming::LengthPrefixed,
    )
    .unwrap();
    assert_eq!(
        codec_parameters_string(configured_tracker.parsed_codec()),
        codec_parameters_string(configured_codec.as_ref().unwrap())
    );
}

#[test]
fn an_in_band_sequence_parameter_set_describes_the_codec_like_the_configuration_record() {
    check_in_band_sequence_parameter_set(h264_parameter_sets, "./avc.mp4");
    check_in_band_sequence_parameter_set(h265_parameter_sets, "./hevc_10bit.mp4");
    check_in_band_sequence_parameter_set(h265_parameter_sets, "./hevc_open_gop.mp4");
}

#[test]
fn vp9_frame_headers_keep_the_configured_values_they_cannot_carry() {
    let frame = first_video_frame_of("./vp9_in_webm.webm");
    let configured_codec = ParsedCodec::from_vp9(vp9::Parameters {
        profile: 2,
        level: Some(31),
        bit_depth: 10,
        color_parameters: vp9::ColorParameters {
            subsampling: Subsampling::yuv420(),
            cicp: CodingIndependentCodePoints::new(
                ColorPrimaries::BT2020,
                TransferCharacteristics::SMPTE2084,
                MatrixCoefficients::BT2020NonConstantLuminance,
                VideoFullRangeFlag::Full,
            ),
        },
    });
    let mut tracker = StreamFormatTracker::create(&configured_codec, &[], NALUnitFraming::LengthPrefixed).unwrap();
    assert!(tracker.apply_coded_frame(&frame).unwrap());

    let parameters = tracker.parsed_codec().vp9_parameters().unwrap();
    assert_eq!(parameters.profile, 0);
    assert_eq!(parameters.bit_depth, 8);
    assert_eq!(parameters.level.unwrap(), 31);
    assert_eq!(
        parameters.color_parameters.cicp.color_primaries(),
        ColorPrimaries::BT2020
    );
    assert_eq!(
        parameters.color_parameters.cicp.transfer_characteristics(),
        TransferCharacteristics::SMPTE2084
    );
    assert_eq!(
        parameters.color_parameters.cicp.video_full_range_flag(),
        VideoFullRangeFlag::Studio
    );
}

fn declares_enhancement_layers(configuration_record: &[u8]) -> bool {
    let sets = h265::parse_parameter_sets_from_configuration_record(configuration_record).unwrap();
    sets.video
        .iter()
        .any(|nal_unit| h265::video_parameter_set_declares_enhancement_layers(nal_unit))
}

#[test]
fn h265_streams_are_only_copied_to_restrict_them_where_they_declare_more_layers() {
    let mut restriction = h265::BaseLayerRestriction::default();
    let opaque_sample = first_video_frame_of("./hevc_10bit.mp4");
    assert!(
        restriction
            .restricted_configuration(opaque_sample.new_codec_configuration().unwrap())
            .unwrap()
            .is_none()
    );
    assert!(restriction.restricted_frame(&opaque_sample).unwrap().is_none());

    let sample_with_alpha = first_video_frame_of("./hevc_alpha_ramp_premultiplied.mp4");
    let configuration = sample_with_alpha.new_codec_configuration().unwrap();
    assert!(declares_enhancement_layers(configuration));

    let restricted_configuration = restriction.restricted_configuration(configuration).unwrap();
    assert!(restricted_configuration.is_some());
    if let Some(restricted_configuration) = &restricted_configuration {
        assert_eq!(restricted_configuration.len(), configuration.len());
        assert!(!declares_enhancement_layers(restricted_configuration));
    }

    // The frame brings the configuration, so it is copied with that restricted and its data as it was.
    let restricted_frame = restriction.restricted_frame(&sample_with_alpha).unwrap();
    assert!(restricted_frame.is_some());
    if let Some(restricted_frame) = &restricted_frame {
        assert_eq!(
            restricted_frame.new_codec_configuration().unwrap(),
            restricted_configuration.as_deref().unwrap()
        );
        assert_eq!(restricted_frame.data().len(), sample_with_alpha.data().len());
        assert_eq!(
            restricted_frame.presentation_timestamp(),
            sample_with_alpha.presentation_timestamp()
        );
    }
}

#[test]
fn h265_dolby_vision_rpus_of_every_kind_give_their_scene_peaks() {
    let mut scene_peaks = ScenePeakChecker::new(&HEVC_DOLBY_VISION_RPUS_SCENE_PEAKS);
    let stream: Arc<dyn MediaStream> =
        IncrementallyPopulatedStream::create_from_data(&read_test_file("./hevc_dolby_vision_rpus.mkv"));
    let demuxer = create_demuxer(&stream).unwrap();
    let track = demuxer.get_preferred_track_for_type(TrackType::Video).unwrap().unwrap();
    let mut reader = demuxer.create_context_for_track(&track).unwrap();

    let mut nal_unit_length_size: u8 = 4;
    let mut sample_count: usize = 0;
    loop {
        let sample = match reader.get_next_sample_for_track() {
            Ok(sample) => sample,
            Err(error) => {
                assert_eq!(error.category(), DecoderErrorCategory::EndOfStream);
                break;
            }
        };
        if let Some(configuration) = sample.new_codec_configuration() {
            nal_unit_length_size = h265::parse_parameter_sets_from_configuration_record(configuration)
                .unwrap()
                .nal_unit_length_size;
        }

        let mut metadata = ColorMetadata::default();
        for nal_unit in NALUnitIterator::new(sample.data(), nal_unit_length_size) {
            metadata.adopt_specified_values(&h265::high_dynamic_range_metadata_of_nal_unit(nal_unit));
        }
        scene_peaks.check(sample.presentation_timestamp(), metadata.maximum_scene_luminance);
        sample_count = sample_count.wrapping_add(1);
    }
    assert_eq!(sample_count, 6);
    scene_peaks.expect_every_frame_checked();
}

#[test]
fn a_format_tracker_follows_the_metadata_of_each_frame() {
    for path in [
        "./hevc_hdr_metadata_in_sei.mp4",
        "./hevc_hdr10_plus_in_sei.mkv",
        "./hevc_dolby_vision_rpus.mkv",
        "./hevc_alpha_ramp_premultiplied.mp4",
        "./av1_hdr_metadata_in_webm.webm",
        "./avc.mp4",
    ] {
        let stream: Arc<dyn MediaStream> = IncrementallyPopulatedStream::create_from_data(&read_test_file(path));
        let demuxer = create_demuxer(&stream).unwrap();
        let track = demuxer.get_preferred_track_for_type(TrackType::Video).unwrap().unwrap();
        let mut reader = demuxer.create_context_for_track(&track).unwrap();

        let mut format_tracker: Option<Box<StreamFormatTracker>> = None;
        let mut metadata_tracker: Option<VideoBitstreamMetadataTracker> = None;
        while let Ok(sample) = reader.get_next_sample_for_track() {
            let format_tracker = format_tracker.get_or_insert_with(|| {
                let mut tracker = StreamFormatTracker::create(
                    &ParsedCodec::new(sample.codec_id()),
                    &[],
                    NALUnitFraming::LengthPrefixed,
                )
                .unwrap();
                tracker.follow_bitstream_metadata();
                tracker
            });
            let metadata_tracker =
                metadata_tracker.get_or_insert_with(|| VideoBitstreamMetadataTracker::new(sample.codec_id(), &[]));
            format_tracker.apply_coded_frame(&sample).unwrap();
            let expected_metadata = *metadata_tracker.apply_coded_frame(&sample);
            let followed_tracker = format_tracker.bitstream_metadata_tracker();
            assert_eq!(*followed_tracker.metadata(), expected_metadata, "{path}");
            assert_eq!(
                followed_tracker.alpha_type_declared_by_frame(),
                metadata_tracker.alpha_type_declared_by_frame(),
                "{path}"
            );
            assert_eq!(
                followed_tracker.alpha_type_of_configuration(),
                metadata_tracker.alpha_type_of_configuration(),
                "{path}"
            );
        }
        assert!(format_tracker.is_some(), "{path}");
    }
}
