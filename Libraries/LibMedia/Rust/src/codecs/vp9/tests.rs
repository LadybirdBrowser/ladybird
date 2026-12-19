/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::codec_parameters::parse_codec_parameters_string;
use crate::codecs::av1;
use crate::containers::matroska::matroska_demuxer::MatroskaDemuxer;
use crate::incrementally_populated_stream::IncrementallyPopulatedStream;
use crate::media_stream::MediaStream;
use crate::test_support::read_test_file;
use crate::track_type::TrackType;
use std::sync::Arc;

#[test]
fn vp9_configuration_record_matches_its_codec_string() {
    let record: [u8; 8] = [2, 31, (10 << 4) | (1 << 1), 9, 16, 9, 0, 0];

    let parameters = parse_configuration_record(&record);
    assert!(parameters.is_some());

    let codec = parse_codec_parameters_string("vp09.02.31.10.01.09.16.09.00");
    assert!(codec.is_some());
    assert_eq!(parameters.unwrap(), *codec.unwrap().vp9_parameters().unwrap());
}

#[test]
fn vp9_configuration_record_rejects_invalid_records() {
    let record: [u8; 8] = [2, 31, (10 << 4) | (1 << 1), 9, 16, 9, 0, 0];

    assert!(parse_configuration_record(&record[..7]).is_none());

    // The record carries no initialization data for VP9.
    let mut with_initialization_data = record;
    with_initialization_data[7] = 4;
    assert!(parse_configuration_record(&with_initialization_data).is_none());
}

#[test]
fn vp9_configuration_record_rejects_impossible_color_configurations() {
    let record: [u8; 8] = [2, 31, (10 << 4) | (1 << 1), 9, 16, 9, 0, 0];

    // Profile 2 cannot be 8-bit.
    let mut mismatched_bit_depth = record;
    mismatched_bit_depth[2] = (8 << 4) | (1 << 1);
    assert!(parse_configuration_record(&mismatched_bit_depth).is_none());

    // Reserved chroma subsampling values have no mapping.
    let mut reserved_subsampling = record;
    reserved_subsampling[2] = (10 << 4) | (5 << 1);
    assert!(parse_configuration_record(&reserved_subsampling).is_none());

    // Identity matrix coefficients require 4:4:4.
    let mut identity_matrix = record;
    identity_matrix[5] = 0;
    assert!(parse_configuration_record(&identity_matrix).is_none());
}

#[test]
fn vp9_chroma_subsampling_field_has_a_value_for_each_layout_but_4_4_0() {
    for layout in [Subsampling::yuv420(), Subsampling::yuv422(), Subsampling::yuv444()] {
        let value = chroma_subsampling_of(layout);
        assert!(value.is_some());
        if let Some(value) = value {
            assert!(subsampling_of(value) == layout);
        }
    }
    assert!(chroma_subsampling_of(Subsampling::yuv422()) == Some(ChromaSubsampling::Subsampled422));
    assert!(subsampling_of(ChromaSubsampling::Vertical420) == Subsampling::yuv420());
    assert!(chroma_subsampling_of(Subsampling::new(false, true)).is_none());
}

#[test]
fn vp9_frame_header_reads_a_keyframe_format() {
    // The head of vp9_in_webm.webm's keyframe, whose color space field is unknown.
    let keyframe: [u8; 16] = [
        0x82, 0x49, 0x83, 0x42, 0x00, 0x35, 0x50, 0x1d, 0xf6, 0x12, 0x38, 0x24, 0x1c, 0x18, 0xb8, 0x10,
    ];

    let header = parse_frame_header(&keyframe);
    assert!(header.is_some());
    let header = header.unwrap();
    assert_eq!(header.size, IntSize::new(854, 480));
    assert_eq!(header.profile, 0);
    assert_eq!(header.bit_depth, 8);
    assert!(header.color_parameters.subsampling.x());
    assert!(header.color_parameters.subsampling.y());
    assert_eq!(
        header.color_parameters.cicp.matrix_coefficients(),
        MatrixCoefficients::Unspecified
    );

    // VP9 can express neither primaries nor transfer characteristics, so the container supplies them.
    assert_eq!(
        header.color_parameters.cicp.color_primaries(),
        ColorPrimaries::Unspecified
    );
    assert_eq!(
        header.color_parameters.cicp.transfer_characteristics(),
        TransferCharacteristics::Unspecified
    );
}

#[test]
fn vp9_frame_header_reads_a_stated_matrix() {
    // The head of big_buck_bunny_5s.webm's keyframe, which states BT.709.
    let keyframe: [u8; 16] = [
        0x82, 0x49, 0x83, 0x42, 0x40, 0x27, 0xf0, 0x16, 0x76, 0x00, 0x38, 0x24, 0x1c, 0x19, 0x72, 0x10,
    ];

    let header = parse_frame_header(&keyframe);
    assert!(header.is_some());
    let header = header.unwrap();
    assert_eq!(header.size, IntSize::new(640, 360));
    assert_eq!(
        header.color_parameters.cicp.matrix_coefficients(),
        MatrixCoefficients::BT709
    );
}

#[test]
fn vp9_frame_header_of_a_profile_0_intra_only_frame_leaves_primaries_and_transfer_to_the_container() {
    let mut writer = BitWriter::new();
    writer.write(0b10, 2); // frame_marker
    writer.write(0b00, 2); // profile 0
    writer.write(0, 1); // show_existing_frame
    writer.write(1, 1); // frame_type: NON_KEY_FRAME
    writer.write(0, 1); // show_frame
    writer.write(0, 1); // error_resilient_mode
    writer.write(1, 1); // intra_only
    writer.write(0, 2); // reset_frame_context
    writer.write(0x49_83_42, 24);
    writer.write(0b0000_0001, 8); // refresh_frame_flags
    writer.write(640 - 1, 16);
    writer.write(360 - 1, 16);
    let intra_only_frame = writer.finish();

    let header = parse_frame_header(&intra_only_frame);
    assert!(header.is_some());
    let header = header.unwrap();
    assert_eq!(header.size, IntSize::new(640, 360));
    assert_eq!(
        header.color_parameters.cicp.matrix_coefficients(),
        MatrixCoefficients::BT470BG
    );
    assert_eq!(
        header.color_parameters.cicp.color_primaries(),
        ColorPrimaries::Unspecified
    );
    assert_eq!(
        header.color_parameters.cicp.transfer_characteristics(),
        TransferCharacteristics::Unspecified
    );
}

#[test]
fn vp9_frame_header_reads_the_last_frame_of_a_superframe() {
    const FIRST: [u8; 16] = [
        0x82, 0x49, 0x83, 0x42, 0x00, 0x35, 0x50, 0x1d, 0xf6, 0x12, 0x38, 0x24, 0x1c, 0x18, 0xb8, 0x10,
    ];
    const SECOND: [u8; 16] = [
        0x82, 0x49, 0x83, 0x42, 0x40, 0x27, 0xf0, 0x16, 0x76, 0x00, 0x38, 0x24, 0x1c, 0x19, 0x72, 0x10,
    ];

    // Two frames behind an index of one size byte each, so the format is the second frame's.
    let mut superframe = Vec::new();
    superframe.extend_from_slice(&FIRST);
    superframe.extend_from_slice(&SECOND);
    let marker: u8 = 0xc0 | 0x1;
    superframe.push(marker);
    superframe.push(FIRST.len() as u8);
    superframe.push(SECOND.len() as u8);
    superframe.push(marker);

    let header = parse_frame_header(&superframe);
    assert!(header.is_some());
    assert_eq!(header.unwrap().size, IntSize::new(640, 360));
}

#[test]
fn vp9_coded_frames_say_whether_they_start_with_a_keyframe() {
    let keyframe: [u8; 16] = [
        0x82, 0x49, 0x83, 0x42, 0x00, 0x35, 0x50, 0x1d, 0xf6, 0x12, 0x38, 0x24, 0x1c, 0x18, 0xb8, 0x10,
    ];
    let inter_frame: [u8; 4] = [0x86, 0x00, 0x00, 0x00];
    assert!(starts_with_keyframe(&keyframe));
    assert!(!starts_with_keyframe(&inter_frame));
    assert!(!starts_with_keyframe(&[]));

    // A keyframe ahead of an inter frame, behind an index of one size byte each.
    let mut superframe: Vec<u8> = Vec::new();
    superframe.extend_from_slice(&keyframe);
    superframe.extend_from_slice(&inter_frame);
    let marker: u8 = 0xc0 | 0x1;
    superframe.push(marker);
    superframe.push(keyframe.len() as u8);
    superframe.push(inter_frame.len() as u8);
    superframe.push(marker);
    assert!(starts_with_keyframe(&superframe));
}

#[test]
fn vp9_frame_header_rejects_frames_that_describe_no_format() {
    // An inter frame takes its size from a reference rather than coding one.
    let inter_frame: [u8; 4] = [0x86, 0x00, 0x00, 0x00];
    assert!(parse_frame_header(&inter_frame).is_none());

    // A frame that only redisplays a reference. The sync code and trailing bytes are valid so that only the
    // show_existing_frame flag can reject it.
    let show_existing: [u8; 12] = [0x88, 0x49, 0x83, 0x42, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00];
    assert!(parse_frame_header(&show_existing).is_none());

    // Anything whose frame marker is not 2 is not a VP9 frame at all.
    let not_vp9: [u8; 4] = [0x42, 0x49, 0x83, 0x42];
    assert!(parse_frame_header(&not_vp9).is_none());
}

#[test]
fn vp9_and_av1_configuration_records_hold_the_parameters_they_were_built_from() {
    let vp9_parameters = Parameters {
        profile: 2,
        level: Some(0),
        bit_depth: 10,
        color_parameters: ColorParameters {
            subsampling: Subsampling::yuv420(),
            cicp: CodingIndependentCodePoints::new(
                ColorPrimaries::BT2020,
                TransferCharacteristics::SMPTE2084,
                MatrixCoefficients::BT2020NonConstantLuminance,
                VideoFullRangeFlag::Studio,
            ),
        },
    };
    assert!(parse_configuration_record(&configuration_record(&vp9_parameters)) == Some(vp9_parameters));

    let av1_parameters = av1::parse_configuration_record(&[0x81, 0x08, 0x4c, 0x00]).unwrap();
    assert!(av1::parse_configuration_record(&av1::configuration_record(&av1_parameters)) == Some(av1_parameters));
}

struct BitWriter {
    bytes: Vec<u8>,
    bit_count: usize,
}

impl BitWriter {
    fn new() -> Self {
        Self {
            bytes: Vec::new(),
            bit_count: 0,
        }
    }

    fn write(&mut self, value: u32, bits: usize) {
        for bit in (0..bits).rev() {
            if self.bit_count.is_multiple_of(8) {
                self.bytes.push(0);
            }
            if (value >> bit) & 1 != 0 {
                *self.bytes.last_mut().unwrap() |= 0x80 >> (self.bit_count % 8);
            }
            self.bit_count += 1;
        }
    }

    fn finish(mut self) -> Vec<u8> {
        // Stands in for the rest of the header and the compressed data, which nothing here reads.
        self.bytes.extend_from_slice(&[0; 8]);
        self.bytes
    }
}

pub(crate) fn keyframe_of_size(width: u32, height: u32) -> Vec<u8> {
    let mut writer = BitWriter::new();
    writer.write(0b10, 2); // frame_marker
    writer.write(0b00, 2); // profile 0
    writer.write(0, 1); // show_existing_frame
    writer.write(0, 1); // frame_type: KEY_FRAME
    writer.write(1, 1); // show_frame
    writer.write(0, 1); // error_resilient_mode
    writer.write(0x49_83_42, 24);
    writer.write(2, 3); // color_space: BT.709
    writer.write(0, 1); // color_range
    writer.write(width - 1, 16);
    writer.write(height - 1, 16);
    writer.finish()
}

#[derive(PartialEq)]
enum Visibility {
    Shown,
    Hidden,
}

pub(crate) enum InterFrameSize {
    OfFirstReference,
    Explicit(u32, u32),
}

pub(crate) fn inter_frame(reference_slots: [u32; 3], refresh_frame_flags: u32, size: InterFrameSize) -> Vec<u8> {
    inter_frame_with_visibility(Visibility::Shown, reference_slots, refresh_frame_flags, size)
}

fn inter_frame_with_visibility(
    visibility: Visibility,
    reference_slots: [u32; 3],
    refresh_frame_flags: u32,
    size: InterFrameSize,
) -> Vec<u8> {
    let mut writer = BitWriter::new();
    writer.write(0b10, 2); // frame_marker
    writer.write(0b00, 2); // profile 0
    writer.write(0, 1); // show_existing_frame
    writer.write(1, 1); // frame_type: NON_KEY_FRAME
    if visibility == Visibility::Shown {
        writer.write(1, 1); // show_frame
        writer.write(0, 1); // error_resilient_mode
    } else {
        writer.write(0, 1); // show_frame
        writer.write(0, 1); // error_resilient_mode
        writer.write(0, 1); // intra_only
    }
    writer.write(0, 2); // reset_frame_context
    writer.write(refresh_frame_flags, 8);
    for slot in reference_slots {
        writer.write(slot, 3); // ref_frame_idx
        writer.write(0, 1); // ref_frame_sign_bias
    }
    match size {
        InterFrameSize::OfFirstReference => writer.write(1, 1), // found_ref
        InterFrameSize::Explicit(width, height) => {
            writer.write(0b000, 3); // found_ref for each reference
            writer.write(width - 1, 16);
            writer.write(height - 1, 16);
        }
    }
    writer.finish()
}

pub(crate) fn superframe(frames: &[Vec<u8>]) -> Vec<u8> {
    let marker = 0xc0 | (1 << 3) | (frames.len() as u8 - 1);
    let mut superframe: Vec<u8> = frames.concat();
    superframe.push(marker);
    for frame in frames {
        superframe.extend_from_slice(&(frame.len() as u16).to_le_bytes());
    }
    superframe.push(marker);
    superframe
}

fn apply_coded_frame(sizes: &mut ReferenceFrameSizes, coded_frame: &[u8]) -> bool {
    frame_headers(coded_frame, true).fold(false, |scales_a_reference, frame| {
        sizes.apply_frame(&frame) | scales_a_reference
    })
}

#[test]
fn vp9_reference_frame_sizes_find_inter_frames_that_scale_references() {
    let mut sizes = ReferenceFrameSizes::default();
    assert!(!apply_coded_frame(&mut sizes, &keyframe_of_size(1280, 720)));
    assert!(!apply_coded_frame(
        &mut sizes,
        &inter_frame([0, 1, 2], 0b001, InterFrameSize::OfFirstReference)
    ));
    assert!(!apply_coded_frame(
        &mut sizes,
        &inter_frame([0, 1, 2], 0b001, InterFrameSize::Explicit(1280, 720))
    ));

    // Slot 0 takes the new size, so the next frame to predict from slots 0 to 2 sees slots of both sizes.
    assert!(apply_coded_frame(
        &mut sizes,
        &inter_frame([0, 1, 2], 0b001, InterFrameSize::Explicit(640, 360))
    ));
    assert!(apply_coded_frame(
        &mut sizes,
        &inter_frame([0, 1, 2], 0b001, InterFrameSize::OfFirstReference)
    ));

    // A keyframe refreshes every slot, so resizing on one needs no scaling.
    assert!(!apply_coded_frame(&mut sizes, &keyframe_of_size(640, 360)));
    assert!(!apply_coded_frame(
        &mut sizes,
        &inter_frame([0, 1, 2], 0b001, InterFrameSize::OfFirstReference)
    ));
}

#[test]
fn vp9_reference_frame_sizes_leave_unrefreshed_slots_to_the_decoder() {
    let mut sizes = ReferenceFrameSizes::default();
    assert!(!apply_coded_frame(
        &mut sizes,
        &inter_frame([0, 1, 2], 0b001, InterFrameSize::Explicit(640, 360))
    ));
}

#[test]
fn vp9_reference_frame_sizes_follow_each_layer_of_a_spatial_svc_stream() {
    // An L3T1_KEY stream: the key picture's upper layers predict from the layer below, and each layer of the pictures
    // after it predicts only from the slot that its layer refreshes.
    let key_picture = superframe(&[
        keyframe_of_size(320, 180),
        inter_frame([0, 0, 0], 0b010, InterFrameSize::Explicit(640, 360)),
        inter_frame([1, 1, 1], 0b100, InterFrameSize::Explicit(1280, 720)),
    ]);
    let delta_picture = superframe(&[
        inter_frame([0, 0, 0], 0b001, InterFrameSize::OfFirstReference),
        inter_frame([1, 1, 1], 0b010, InterFrameSize::OfFirstReference),
        inter_frame([2, 2, 2], 0b100, InterFrameSize::OfFirstReference),
    ]);

    let mut sizes = ReferenceFrameSizes::default();
    assert!(apply_coded_frame(&mut sizes, &key_picture));
    assert!(!apply_coded_frame(&mut sizes, &delta_picture));
    assert!(!apply_coded_frame(&mut sizes, &delta_picture));
    assert!(apply_coded_frame(&mut sizes, &key_picture));

    // The base layer alone never scales a reference.
    let mut base_layer_sizes = ReferenceFrameSizes::default();
    assert!(!apply_coded_frame(&mut base_layer_sizes, &keyframe_of_size(320, 180)));
    assert!(!apply_coded_frame(
        &mut base_layer_sizes,
        &inter_frame([0, 0, 0], 0b001, InterFrameSize::OfFirstReference)
    ));
}

#[test]
fn vp9_reference_frame_sizes_take_frames_that_are_not_shown() {
    // A hidden frame refreshes slot 1 ahead of the shown frame in the same superframe, which predicts from it.
    let mut sizes = ReferenceFrameSizes::default();
    assert!(!apply_coded_frame(&mut sizes, &keyframe_of_size(640, 360)));
    assert!(!apply_coded_frame(
        &mut sizes,
        &superframe(&[
            inter_frame_with_visibility(Visibility::Hidden, [0, 0, 0], 0b010, InterFrameSize::Explicit(640, 360)),
            inter_frame([0, 1, 1], 0b001, InterFrameSize::OfFirstReference),
        ])
    ));

    assert!(apply_coded_frame(
        &mut sizes,
        &superframe(&[
            inter_frame_with_visibility(Visibility::Hidden, [0, 0, 0], 0b010, InterFrameSize::Explicit(320, 180)),
            inter_frame([0, 0, 0], 0b001, InterFrameSize::OfFirstReference),
        ])
    ));
    assert!(apply_coded_frame(
        &mut sizes,
        &inter_frame([0, 1, 1], 0b001, InterFrameSize::OfFirstReference)
    ));
}

#[test]
fn vp9_shown_frame_count_counts_shown_frames_and_frames_that_show_an_existing_one() {
    // frame_marker, profile 0, show_existing_frame and frame_to_show_map_idx 0.
    let show_existing: Vec<u8> = vec![0x88, 0x00];
    assert_eq!(shown_frame_count(&keyframe_of_size(320, 180)), 1);
    assert_eq!(shown_frame_count(&show_existing), 1);
    assert_eq!(
        shown_frame_count(&superframe(&[
            keyframe_of_size(320, 180),
            inter_frame([0, 0, 0], 0b010, InterFrameSize::Explicit(640, 360)),
            inter_frame([1, 1, 1], 0b100, InterFrameSize::Explicit(1280, 720)),
        ])),
        3
    );
    assert_eq!(
        shown_frame_count(&superframe(&[
            inter_frame_with_visibility(Visibility::Hidden, [0, 0, 0], 0b010, InterFrameSize::OfFirstReference),
            inter_frame([0, 1, 1], 0b001, InterFrameSize::OfFirstReference),
            show_existing,
        ])),
        2
    );
    assert_eq!(shown_frame_count(&[0x42, 0x49, 0x83, 0x42]), 0);
}

fn shown_frame_counts_in(path: &str) -> Vec<u8> {
    let stream: Arc<dyn MediaStream> = IncrementallyPopulatedStream::create_from_data(&read_test_file(path));
    let demuxer = MatroskaDemuxer::from_stream(&stream).unwrap();
    let video_track = demuxer.get_tracks_for_type(TrackType::Video).unwrap().remove(0);
    let mut context = demuxer.create_context_for_track(&video_track).unwrap();

    let mut shown_frame_counts = Vec::new();
    while let Ok(sample) = context.get_next_sample_for_track() {
        shown_frame_counts.push(shown_frame_count(sample.data()));
    }
    shown_frame_counts
}

#[test]
fn vp9_pictures_of_spatial_svc_show_a_frame_for_each_layer() {
    assert_eq!(shown_frame_counts_in("./vp9_spatial_svc.webm"), vec![3; 12]);
}

#[test]
fn vp9_frames_of_a_single_layer_show_one_frame() {
    assert_eq!(shown_frame_counts_in("./vp9_oob_blocks.webm"), vec![1; 240]);

    // Two of the coded frames are superframes that carry a hidden alternate reference frame ahead of the shown one.
    assert_eq!(shown_frame_counts_in("./vp9_in_webm.webm"), vec![1; 25]);
}
