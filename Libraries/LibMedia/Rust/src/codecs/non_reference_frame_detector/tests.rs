/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::frame_flags::FrameFlags;
use ak::time::Duration;

fn length_prefixed_nal_units(nal_units: &[&[u8]]) -> Box<[u8]> {
    let mut data: Vec<u8> = Vec::new();
    for nal_unit in nal_units {
        let size = nal_unit.len() as u32;
        data.push((size >> 24) as u8);
        data.push((size >> 16) as u8);
        data.push((size >> 8) as u8);
        data.push(size as u8);
        data.extend_from_slice(nal_unit);
    }
    data.into_boxed_slice()
}

fn coded_frame(codec_id: CodecID, nal_units: &[&[u8]], configuration: Option<&[u8]>) -> CodedFrame {
    let configuration_storage = configuration.map(Box::<[u8]>::from);
    CodedFrame::new(
        codec_id,
        Duration::zero(),
        Duration::zero(),
        Duration::zero(),
        FrameFlags::None,
        length_prefixed_nal_units(nal_units),
        configuration_storage,
    )
}

// The slice data after each header is irrelevant, since only the headers are read.
const H264_REFERENCE_SLICE: [u8; 2] = [0x41, 0x9a];
const H264_NON_REFERENCE_SLICE: [u8; 2] = [0x01, 0x9e];
const H264_IDR_SLICE: [u8; 2] = [0x65, 0x88];
const H264_SUPPLEMENTAL_ENHANCEMENT_INFORMATION: [u8; 2] = [0x06, 0x05];

fn h264_configuration() -> &'static [u8] {
    h264::representative_configuration_record_for_profile(h264::Profile::High)
}

#[test]
fn h264_reports_frames_whose_slices_are_all_non_reference() {
    let mut detector = NonReferenceFrameDetector::default();
    assert!(!detector.frame_is_non_reference(&coded_frame(
        CodecID::H264,
        &[&H264_IDR_SLICE],
        Some(h264_configuration())
    )));
    assert!(!detector.frame_is_non_reference(&coded_frame(CodecID::H264, &[&H264_REFERENCE_SLICE], None)));
    assert!(detector.frame_is_non_reference(&coded_frame(CodecID::H264, &[&H264_NON_REFERENCE_SLICE], None)));
    assert!(detector.frame_is_non_reference(&coded_frame(
        CodecID::H264,
        &[
            &H264_SUPPLEMENTAL_ENHANCEMENT_INFORMATION,
            &H264_NON_REFERENCE_SLICE,
            &H264_NON_REFERENCE_SLICE
        ],
        None
    )));
    assert!(!detector.frame_is_non_reference(&coded_frame(
        CodecID::H264,
        &[&H264_NON_REFERENCE_SLICE, &H264_REFERENCE_SLICE],
        None
    )));
    assert!(!detector.frame_is_non_reference(&coded_frame(
        CodecID::H264,
        &[&H264_SUPPLEMENTAL_ENHANCEMENT_INFORMATION],
        None
    )));
}

#[test]
fn h264_passes_non_reference_frames_carrying_parameter_sets() {
    let mut detector = NonReferenceFrameDetector::default();
    let sets = h264::parse_parameter_sets_from_configuration_record(h264_configuration()).unwrap();
    assert!(!detector.frame_is_non_reference(&coded_frame(
        CodecID::H264,
        &[&H264_IDR_SLICE],
        Some(h264_configuration())
    )));
    assert!(!detector.frame_is_non_reference(&coded_frame(
        CodecID::H264,
        &[sets.sequence[0], &H264_NON_REFERENCE_SLICE],
        None
    )));
    assert!(!detector.frame_is_non_reference(&coded_frame(
        CodecID::H264,
        &[sets.picture[0], &H264_NON_REFERENCE_SLICE],
        None
    )));
    assert!(detector.frame_is_non_reference(&coded_frame(CodecID::H264, &[&H264_NON_REFERENCE_SLICE], None)));
}

#[test]
fn h264_reports_nothing_without_a_usable_configuration() {
    let mut detector = NonReferenceFrameDetector::default();
    assert!(!detector.frame_is_non_reference(&coded_frame(CodecID::H264, &[&H264_NON_REFERENCE_SLICE], None)));

    let truncated_configuration: [u8; 1] = [0x01];
    assert!(!detector.frame_is_non_reference(&coded_frame(
        CodecID::H264,
        &[&H264_NON_REFERENCE_SLICE],
        Some(&truncated_configuration)
    )));
}

#[test]
fn h264_reports_nothing_for_frames_that_cannot_be_split() {
    let mut detector = NonReferenceFrameDetector::default();
    assert!(!detector.frame_is_non_reference(&coded_frame(
        CodecID::H264,
        &[&H264_IDR_SLICE],
        Some(h264_configuration())
    )));

    let frame_data = length_prefixed_nal_units(&[&H264_NON_REFERENCE_SLICE]);
    let mut overrunning_data = frame_data;
    overrunning_data[3] = 0xff;
    assert!(!detector.frame_is_non_reference(&CodedFrame::new(
        CodecID::H264,
        Duration::zero(),
        Duration::zero(),
        Duration::zero(),
        FrameFlags::None,
        overrunning_data,
        None
    )));
}

#[test]
fn a_codec_change_without_a_configuration_stops_reports() {
    let mut detector = NonReferenceFrameDetector::default();
    assert!(!detector.frame_is_non_reference(&coded_frame(
        CodecID::H264,
        &[&H264_IDR_SLICE],
        Some(h264_configuration())
    )));
    assert!(detector.frame_is_non_reference(&coded_frame(CodecID::H264, &[&H264_NON_REFERENCE_SLICE], None)));
    assert!(!detector.frame_is_non_reference(&coded_frame(CodecID::VP9, &[&H264_NON_REFERENCE_SLICE], None)));
    assert!(!detector.frame_is_non_reference(&coded_frame(CodecID::H264, &[&H264_NON_REFERENCE_SLICE], None)));
}

// Two-byte headers: the type in bits 1 to 6 of the first byte, and TemporalId + 1 in the low bits of the second.
const H265_IDR_SLICE: [u8; 3] = [0x26, 0x01, 0xaf];
const H265_TRAIL_R_SLICE: [u8; 3] = [0x02, 0x01, 0xd0];
const H265_TRAIL_N_SLICE: [u8; 3] = [0x00, 0x01, 0xd0];
const H265_TRAIL_N_SLICE_AT_TEMPORAL_ID_1: [u8; 3] = [0x00, 0x02, 0xd0];
const H265_RASL_N_SLICE: [u8; 3] = [0x10, 0x01, 0xd0];

fn h265_configuration() -> &'static [u8] {
    h265::representative_configuration_record_for_profile(h265::Profile::Main)
}

#[test]
fn h265_reports_sub_layer_non_reference_frames_at_the_highest_temporal_id() {
    let mut detector = NonReferenceFrameDetector::default();
    assert!(!detector.frame_is_non_reference(&coded_frame(
        CodecID::H265,
        &[&H265_IDR_SLICE],
        Some(h265_configuration())
    )));
    assert!(!detector.frame_is_non_reference(&coded_frame(CodecID::H265, &[&H265_TRAIL_R_SLICE], None)));
    assert!(detector.frame_is_non_reference(&coded_frame(CodecID::H265, &[&H265_TRAIL_N_SLICE], None)));
    assert!(detector.frame_is_non_reference(&coded_frame(CodecID::H265, &[&H265_RASL_N_SLICE], None)));
    assert!(!detector.frame_is_non_reference(&coded_frame(
        CodecID::H265,
        &[&H265_TRAIL_N_SLICE, &H265_TRAIL_R_SLICE],
        None
    )));
    // The configuration's SPS allows a single sub-layer, so a picture above it says nothing about what references it.
    assert!(!detector.frame_is_non_reference(&coded_frame(
        CodecID::H265,
        &[&H265_TRAIL_N_SLICE_AT_TEMPORAL_ID_1],
        None
    )));
}

#[test]
fn h265_passes_non_reference_frames_carrying_parameter_sets() {
    let mut detector = NonReferenceFrameDetector::default();
    let sets = h265::parse_parameter_sets_from_configuration_record(h265_configuration()).unwrap();
    assert!(!detector.frame_is_non_reference(&coded_frame(
        CodecID::H265,
        &[&H265_IDR_SLICE],
        Some(h265_configuration())
    )));
    assert!(!detector.frame_is_non_reference(&coded_frame(CodecID::H265, &[sets.video[0], &H265_TRAIL_N_SLICE], None)));
    assert!(!detector.frame_is_non_reference(&coded_frame(
        CodecID::H265,
        &[sets.sequence[0], &H265_TRAIL_N_SLICE],
        None
    )));
    assert!(!detector.frame_is_non_reference(&coded_frame(
        CodecID::H265,
        &[sets.picture[0], &H265_TRAIL_N_SLICE],
        None
    )));
    assert!(detector.frame_is_non_reference(&coded_frame(CodecID::H265, &[&H265_TRAIL_N_SLICE], None)));
}

#[test]
fn h264_frames_without_a_configuration_record_are_read_in_the_format_of_annex_b() {
    let annex_b_frame = |nal_unit: &[u8], configuration: Option<&[u8]>| {
        let mut data: Vec<u8> = vec![0, 0, 0, 1];
        data.extend_from_slice(nal_unit);
        CodedFrame::new(
            CodecID::H264,
            Duration::zero(),
            Duration::zero(),
            Duration::zero(),
            FrameFlags::None,
            data.into_boxed_slice(),
            configuration.map(Box::<[u8]>::from),
        )
    };
    let mut detector = NonReferenceFrameDetector::default();
    assert!(!detector.frame_is_non_reference(&annex_b_frame(&H264_IDR_SLICE, Some(&[]))));
    assert!(!detector.frame_is_non_reference(&annex_b_frame(&H264_REFERENCE_SLICE, None)));
    assert!(detector.frame_is_non_reference(&annex_b_frame(&H264_NON_REFERENCE_SLICE, None)));
}

#[test]
fn h265_reports_nothing_in_the_format_of_annex_b_until_an_sps_arrives() {
    let annex_b_frame = |nal_units: &[&[u8]], configuration: Option<&[u8]>| {
        let mut data: Vec<u8> = Vec::new();
        for nal_unit in nal_units {
            data.extend_from_slice(&[0, 0, 0, 1]);
            data.extend_from_slice(nal_unit);
        }
        CodedFrame::new(
            CodecID::H265,
            Duration::zero(),
            Duration::zero(),
            Duration::zero(),
            FrameFlags::None,
            data.into_boxed_slice(),
            configuration.map(Box::<[u8]>::from),
        )
    };
    let sets = h265::parse_parameter_sets_from_configuration_record(h265_configuration()).unwrap();
    let mut detector = NonReferenceFrameDetector::default();
    assert!(!detector.frame_is_non_reference(&annex_b_frame(&[&H265_IDR_SLICE], Some(&[]))));
    assert!(!detector.frame_is_non_reference(&annex_b_frame(&[&H265_TRAIL_N_SLICE], None)));
    assert!(!detector.frame_is_non_reference(&annex_b_frame(&[sets.sequence[0], &H265_IDR_SLICE], None)));
    assert!(detector.frame_is_non_reference(&annex_b_frame(&[&H265_TRAIL_N_SLICE], None)));
}
