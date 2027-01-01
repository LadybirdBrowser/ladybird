/*
 * Copyright (c) 2026-present, the Ladybird developers.
 * Copyright (c) 2023-2026, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::codecs::hdr10_plus::HDR10_PLUS_MAXIMUM_T35_MESSAGE_SIZE;
use crate::coded_frame::CodedFrame;
use crate::color::coding_independent_code_points::{ColorPrimaries, MatrixCoefficients, TransferCharacteristics};
use crate::containers::matroska::document::{self, Lacing, TrackEntry, TrackType};
use crate::containers::matroska::matroska_demuxer::MatroskaDemuxer;
use crate::containers::matroska::track_block_context::TrackBlockContexts;
use crate::decoder_error::DecoderErrorCategory;
use crate::demuxer::{Demuxer, DemuxerSeekOptions, DemuxerSeekResult};
use crate::demuxer_scan_state::DemuxerScanState;
use crate::incrementally_populated_stream::IncrementallyPopulatedStream;
use crate::limits::{MAX_CODEC_CONFIGURATION_SIZE, MAX_METADATA_STRING_SIZE};
use crate::media_stream::{ByteRange, MediaStream};
use crate::readonly_bytes_cursor::ReadonlyBytesCursor;
use crate::seek_mode::SeekMode;
use crate::test_support::read_test_file;
use crate::test_support::streams::wait_for_buffered_ranges;
use crate::track_type::TrackType as MediaTrackType;
use ak::time::Duration;
use libcore_rust::test_support::ManuallyPumpedEventLoop;
use std::ops::ControlFlow;
use std::sync::Arc;

fn with_streamer_from_bytes<T>(bytes: &[u8], read: impl FnOnce(&mut Streamer<'_>) -> T) -> T {
    let mut cursor = ReadonlyBytesCursor::new(bytes);
    let mut streamer = Streamer::new(&mut cursor);
    read(&mut streamer)
}

fn append_ebml_id(data: &mut Vec<u8>, id: u32) {
    let mut saw_non_zero_byte = false;
    for shift in [24, 16, 8, 0] {
        let byte = (id >> shift) as u8;
        if byte != 0 {
            saw_non_zero_byte = true;
        }
        if saw_non_zero_byte {
            data.push(byte);
        }
    }
}

fn append_big_endian_uint(data: &mut Vec<u8>, value: u64, value_byte_width: usize) {
    assert!(value_byte_width <= 8);
    for i in (0..value_byte_width).rev() {
        data.push((value >> (i * 8)) as u8);
    }
}

fn patch_big_endian_uint(data: &mut [u8], offset: usize, value: u64, value_byte_width: usize) {
    assert!(offset + value_byte_width <= data.len());
    for i in 0..value_byte_width {
        data[offset + i] = (value >> ((value_byte_width - i - 1) * 8)) as u8;
    }
}

fn append_ebml_size(data: &mut Vec<u8>, element_data_size: u64, vint_byte_width: usize) {
    assert!(vint_byte_width >= 1);
    assert!(vint_byte_width <= 8);
    assert!(element_data_size < (1u64 << (vint_byte_width * 7)));

    let size_payload_offset = data.len();
    append_big_endian_uint(data, element_data_size, vint_byte_width);
    data[size_payload_offset] |= 1u8 << (8 - vint_byte_width);
}

fn patch_ebml_size(data: &mut [u8], offset: usize, element_data_size: u64, vint_byte_width: usize) {
    assert!(vint_byte_width >= 1);
    assert!(vint_byte_width <= 8);
    assert!(offset + vint_byte_width <= data.len());
    assert!(element_data_size < (1u64 << (vint_byte_width * 7)));

    patch_big_endian_uint(data, offset, element_data_size, vint_byte_width);
    data[offset] |= 1u8 << (8 - vint_byte_width);
}

#[derive(Clone, Copy)]
struct EBMLMaster {
    size_offset: usize,
    payload_start: usize,
}

fn begin_ebml_master(data: &mut Vec<u8>, id: u32) -> EBMLMaster {
    append_ebml_id(data, id);
    let size_offset = data.len();
    append_ebml_size(data, 0, 8);
    EBMLMaster {
        size_offset,
        payload_start: data.len(),
    }
}

fn finish_ebml_master(data: &mut [u8], master: EBMLMaster) {
    let size = (data.len() - master.payload_start) as u64;
    patch_ebml_size(data, master.size_offset, size, 8);
}

fn append_ebml_uint(data: &mut Vec<u8>, id: u32, value: u64, mut value_byte_width: usize) -> usize {
    append_ebml_id(data, id);
    if value_byte_width == 0 {
        value_byte_width = 1;
        while value_byte_width < 8 && value >= (1u64 << (value_byte_width * 8)) {
            value_byte_width += 1;
        }
    }
    append_ebml_size(data, value_byte_width as u64, 1);
    let payload_position = data.len();
    append_big_endian_uint(data, value, value_byte_width);
    payload_position
}

fn append_ebml_float(data: &mut Vec<u8>, id: u32, value: f64) {
    append_ebml_id(data, id);
    append_ebml_size(data, 8, 1);
    append_big_endian_uint(data, value.to_bits(), 8);
}

fn append_ebml_string(data: &mut Vec<u8>, id: u32, value: &str) {
    append_ebml_id(data, id);
    append_ebml_size(data, value.len() as u64, 1);
    data.extend_from_slice(value.as_bytes());
}

fn append_empty_ebml_master(data: &mut Vec<u8>, id: u32) {
    let master = begin_ebml_master(data, id);
    finish_ebml_master(data, master);
}

fn append_seek_head(data: &mut Vec<u8>, target_id: u32) -> usize {
    let seek_head = begin_ebml_master(data, SEEK_HEAD_ELEMENT_ID);
    let seek = begin_ebml_master(data, SEEK_ELEMENT_ID);
    append_ebml_uint(data, SEEK_ID_ELEMENT_ID, u64::from(target_id), 4);
    let seek_position_payload_offset = append_ebml_uint(data, SEEK_POSITION_ELEMENT_ID, 0, 8);
    finish_ebml_master(data, seek);
    finish_ebml_master(data, seek_head);
    seek_position_payload_offset
}

fn append_ebml_binary(data: &mut Vec<u8>, id: u32, value: &[u8]) {
    append_ebml_id(data, id);
    append_ebml_size(data, value.len() as u64, 1);
    data.extend_from_slice(value);
}

// An AV1 configuration record whose sequence header describes BT.2020 with the SMPTE 2084 transfer function.
const BT2020_PQ_AV1_CONFIGURATION_RECORD: [u8; 21] = [
    0x81, 0x08, 0x0c, 0x00, 0x0a, 0x0f, 0x00, 0x00, 0x00, 0x43, 0xfc, 0x1d, 0xfc, 0x10, 0xdd, 0xc2, 0x79, 0x90, 0x91,
    0x00, 0x90,
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum WithColorElement {
    No,
    Yes,
    WithOnlyHighDynamicRangeMetadata,
    WithInfiniteMasteringLuminance,
    WithTwoByteMasteringLuminance,
    WithOnlyMasteringLuminances,
    WithOutOfRangeMasteringChromaticity,
    WithNineByteMaximumContentLightLevel,
    WithCodePointsWiderThanAByte,
}

type ClusterContentsAppender<'a> = &'a dyn Fn(&mut Vec<u8>);

fn make_matroska_with_av1_track(
    with_color_element: WithColorElement,
    append_cluster_contents: Option<ClusterContentsAppender<'_>>,
    timestamp_scale: u64,
    duration: Option<f64>,
) -> Vec<u8> {
    let mut data = Vec::new();
    let ebml_header = begin_ebml_master(&mut data, EBML_MASTER_ELEMENT_ID);
    append_ebml_string(&mut data, DOCTYPE_ELEMENT_ID, "webm");
    append_ebml_uint(&mut data, DOCTYPE_VERSION_ELEMENT_ID, 4, 0);
    finish_ebml_master(&mut data, ebml_header);

    let segment = begin_ebml_master(&mut data, SEGMENT_ELEMENT_ID);
    let info = begin_ebml_master(&mut data, SEGMENT_INFORMATION_ELEMENT_ID);
    append_ebml_uint(&mut data, TIMESTAMP_SCALE_ID, timestamp_scale, 0);
    if let Some(duration) = duration {
        append_ebml_float(&mut data, DURATION_ID, duration);
    }
    finish_ebml_master(&mut data, info);

    let tracks = begin_ebml_master(&mut data, TRACK_ELEMENT_ID);
    let track_entry = begin_ebml_master(&mut data, TRACK_ENTRY_ID);
    append_ebml_uint(&mut data, TRACK_NUMBER_ID, 1, 0);
    append_ebml_uint(&mut data, TRACK_UID_ID, 1, 0);
    append_ebml_uint(&mut data, TRACK_TYPE_ID, 1, 0);
    append_ebml_string(&mut data, TRACK_CODEC_ID, "V_AV1");
    append_ebml_binary(&mut data, TRACK_CODEC_PRIVATE_ID, &BT2020_PQ_AV1_CONFIGURATION_RECORD);
    let video = begin_ebml_master(&mut data, TRACK_VIDEO_ID);
    append_ebml_uint(&mut data, PIXEL_WIDTH_ID, 1920, 0);
    append_ebml_uint(&mut data, PIXEL_HEIGHT_ID, 1080, 0);
    if with_color_element == WithColorElement::Yes
        || with_color_element == WithColorElement::WithCodePointsWiderThanAByte
    {
        let mut code_point = 1;
        if with_color_element == WithColorElement::WithCodePointsWiderThanAByte {
            code_point = 257;
        }
        let color = begin_ebml_master(&mut data, COLOR_ENTRY_ID);
        append_ebml_uint(&mut data, PRIMARIES_ID, code_point, 0);
        append_ebml_uint(&mut data, TRANSFER_CHARACTERISTICS_ID, code_point, 0);
        append_ebml_uint(&mut data, MATRIX_COEFFICIENTS_ID, code_point, 0);
        finish_ebml_master(&mut data, color);
    } else if with_color_element != WithColorElement::No {
        let color = begin_ebml_master(&mut data, COLOR_ENTRY_ID);
        if with_color_element == WithColorElement::WithNineByteMaximumContentLightLevel {
            append_ebml_binary(&mut data, MAX_CLL_ID, &[0, 0, 0, 0, 0, 0, 0, 0x03, 0xed]);
        } else {
            append_ebml_uint(&mut data, MAX_CLL_ID, 1005, 0);
        }
        append_ebml_uint(&mut data, MAX_FALL_ID, 315, 0);
        let mastering_metadata = begin_ebml_master(&mut data, MASTERING_METADATA_ID);
        if with_color_element != WithColorElement::WithOnlyMasteringLuminances {
            let red_x = if with_color_element == WithColorElement::WithOutOfRangeMasteringChromaticity {
                1.25
            } else {
                0.708
            };
            append_ebml_float(&mut data, PRIMARY_R_CHROMATICITY_X_ID, red_x);
            append_ebml_float(&mut data, PRIMARY_R_CHROMATICITY_Y_ID, 0.292);
            append_ebml_float(&mut data, PRIMARY_G_CHROMATICITY_X_ID, 0.170);
            append_ebml_float(&mut data, PRIMARY_G_CHROMATICITY_Y_ID, 0.797);
            append_ebml_float(&mut data, PRIMARY_B_CHROMATICITY_X_ID, 0.131);
            append_ebml_float(&mut data, PRIMARY_B_CHROMATICITY_Y_ID, 0.046);
            append_ebml_float(&mut data, WHITE_POINT_CHROMATICITY_X_ID, 0.3127);
            append_ebml_float(&mut data, WHITE_POINT_CHROMATICITY_Y_ID, 0.3290);
        }
        if with_color_element == WithColorElement::WithTwoByteMasteringLuminance {
            append_ebml_binary(&mut data, LUMINANCE_MAX_ID, &[0x03, 0xe8]);
        } else {
            let maximum_luminance = if with_color_element == WithColorElement::WithInfiniteMasteringLuminance {
                f64::INFINITY
            } else {
                1000.0
            };
            append_ebml_float(&mut data, LUMINANCE_MAX_ID, maximum_luminance);
        }
        append_ebml_float(&mut data, LUMINANCE_MIN_ID, 0.005);
        finish_ebml_master(&mut data, mastering_metadata);
        finish_ebml_master(&mut data, color);
    }
    finish_ebml_master(&mut data, video);
    finish_ebml_master(&mut data, track_entry);
    finish_ebml_master(&mut data, tracks);

    let cluster = begin_ebml_master(&mut data, CLUSTER_ELEMENT_ID);
    append_ebml_uint(&mut data, TIMESTAMP_ID, 0, 0);
    if let Some(append_cluster_contents) = append_cluster_contents {
        append_cluster_contents(&mut data);
    }
    finish_ebml_master(&mut data, cluster);
    finish_ebml_master(&mut data, segment);
    data
}

struct LinkedSeekHeadsTestFile {
    data: Vec<u8>,
    cluster_end: usize,
    cues_position: usize,
}

fn make_matroska_with_linked_seek_heads(seek_head_count: usize) -> LinkedSeekHeadsTestFile {
    assert!(seek_head_count > 0);

    let mut data = Vec::new();
    let ebml_header = begin_ebml_master(&mut data, EBML_MASTER_ELEMENT_ID);
    append_ebml_string(&mut data, DOCTYPE_ELEMENT_ID, "webm");
    append_ebml_uint(&mut data, DOCTYPE_VERSION_ELEMENT_ID, 4, 0);
    finish_ebml_master(&mut data, ebml_header);

    let segment = begin_ebml_master(&mut data, SEGMENT_ELEMENT_ID);
    let segment_contents_position = data.len();

    let mut seek_head_positions = Vec::new();
    let mut seek_head_position_patch_offsets = Vec::new();

    seek_head_positions.push(data.len());
    let first_target_id = if seek_head_count == 1 {
        CUES_ID
    } else {
        SEEK_HEAD_ELEMENT_ID
    };
    seek_head_position_patch_offsets.push(append_seek_head(&mut data, first_target_id));

    let info = begin_ebml_master(&mut data, SEGMENT_INFORMATION_ELEMENT_ID);
    append_ebml_uint(&mut data, TIMESTAMP_SCALE_ID, 1000000, 0);
    finish_ebml_master(&mut data, info);

    let tracks = begin_ebml_master(&mut data, TRACK_ELEMENT_ID);
    let track_entry = begin_ebml_master(&mut data, TRACK_ENTRY_ID);
    append_ebml_uint(&mut data, TRACK_NUMBER_ID, 1, 0);
    append_ebml_uint(&mut data, TRACK_UID_ID, 1, 0);
    append_ebml_uint(&mut data, TRACK_TYPE_ID, 1, 0);
    append_ebml_string(&mut data, TRACK_CODEC_ID, "V_VP9");
    let video = begin_ebml_master(&mut data, TRACK_VIDEO_ID);
    append_ebml_uint(&mut data, PIXEL_WIDTH_ID, 1, 0);
    append_ebml_uint(&mut data, PIXEL_HEIGHT_ID, 1, 0);
    finish_ebml_master(&mut data, video);
    finish_ebml_master(&mut data, track_entry);
    finish_ebml_master(&mut data, tracks);

    append_empty_ebml_master(&mut data, CLUSTER_ELEMENT_ID);
    let cluster_end = data.len();

    data.push(EBML_VOID_ELEMENT_ID as u8);
    data.push(0x8e);
    data.extend_from_slice(&[0; 14]);

    let cues_position = data.len();
    let cues = begin_ebml_master(&mut data, CUES_ID);
    let cue_point = begin_ebml_master(&mut data, CUE_POINT_ID);
    append_ebml_uint(&mut data, CUE_TIME_ID, 0, 0);
    let cue_track_positions = begin_ebml_master(&mut data, CUE_TRACK_POSITIONS_ID);
    append_ebml_uint(&mut data, CUE_TRACK_ID, 1, 0);
    append_ebml_uint(&mut data, CUE_CLUSTER_POSITION_ID, 0, 0);
    finish_ebml_master(&mut data, cue_track_positions);
    finish_ebml_master(&mut data, cue_point);
    finish_ebml_master(&mut data, cues);

    for i in 1..seek_head_count {
        seek_head_positions.push(data.len());
        let target_id = if i + 1 == seek_head_count {
            CUES_ID
        } else {
            SEEK_HEAD_ELEMENT_ID
        };
        seek_head_position_patch_offsets.push(append_seek_head(&mut data, target_id));
    }

    for i in 0..seek_head_count {
        let target_position = if i + 1 == seek_head_count {
            cues_position
        } else {
            seek_head_positions[i + 1]
        };
        patch_big_endian_uint(
            &mut data,
            seek_head_position_patch_offsets[i],
            (target_position - segment_contents_position) as u64,
            8,
        );
    }

    finish_ebml_master(&mut data, segment);

    LinkedSeekHeadsTestFile {
        data,
        cluster_end,
        cues_position,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SegmentSize {
    Undeclared,
    LongerThanTheStream,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ClusterSize {
    Known,
    Unknown,
}

fn make_matroska_without_cues(segment_size: SegmentSize, cluster_size: ClusterSize) -> Vec<u8> {
    let mut data = Vec::new();
    let ebml_header = begin_ebml_master(&mut data, EBML_MASTER_ELEMENT_ID);
    append_ebml_string(&mut data, DOCTYPE_ELEMENT_ID, "webm");
    append_ebml_uint(&mut data, DOCTYPE_VERSION_ELEMENT_ID, 4, 0);
    finish_ebml_master(&mut data, ebml_header);

    append_ebml_id(&mut data, SEGMENT_ELEMENT_ID);
    let segment_size_offset = data.len();
    append_ebml_size(&mut data, 0, 8);
    let segment_contents_position = data.len();

    let info = begin_ebml_master(&mut data, SEGMENT_INFORMATION_ELEMENT_ID);
    append_ebml_uint(&mut data, TIMESTAMP_SCALE_ID, 1000000, 0);
    finish_ebml_master(&mut data, info);

    let tracks = begin_ebml_master(&mut data, TRACK_ELEMENT_ID);
    let track_entry = begin_ebml_master(&mut data, TRACK_ENTRY_ID);
    append_ebml_uint(&mut data, TRACK_NUMBER_ID, 1, 0);
    append_ebml_uint(&mut data, TRACK_UID_ID, 1, 0);
    append_ebml_uint(&mut data, TRACK_TYPE_ID, 1, 0);
    append_ebml_string(&mut data, TRACK_CODEC_ID, "V_VP9");
    let video = begin_ebml_master(&mut data, TRACK_VIDEO_ID);
    append_ebml_uint(&mut data, PIXEL_WIDTH_ID, 1, 0);
    append_ebml_uint(&mut data, PIXEL_HEIGHT_ID, 1, 0);
    finish_ebml_master(&mut data, video);
    finish_ebml_master(&mut data, track_entry);
    finish_ebml_master(&mut data, tracks);

    if cluster_size == ClusterSize::Unknown {
        append_ebml_id(&mut data, CLUSTER_ELEMENT_ID);
        data.push(0xff);
        append_ebml_uint(&mut data, TIMESTAMP_ID, 0, 0);
    } else {
        let cluster = begin_ebml_master(&mut data, CLUSTER_ELEMENT_ID);
        append_ebml_uint(&mut data, TIMESTAMP_ID, 0, 0);
        finish_ebml_master(&mut data, cluster);
    }

    match segment_size {
        SegmentSize::Undeclared => {
            patch_big_endian_uint(&mut data, segment_size_offset, 0x01ffffffffffffff, 8);
        }
        SegmentSize::LongerThanTheStream => {
            let size = (data.len() - segment_contents_position + 1) as u64;
            patch_ebml_size(&mut data, segment_size_offset, size, 8);
        }
    }

    data
}

fn make_matroska_with_cue_points_for_tracks(track_numbers_of_cue_points: &[Vec<u64>]) -> Vec<u8> {
    let mut data = Vec::new();
    let ebml_header = begin_ebml_master(&mut data, EBML_MASTER_ELEMENT_ID);
    append_ebml_string(&mut data, DOCTYPE_ELEMENT_ID, "webm");
    append_ebml_uint(&mut data, DOCTYPE_VERSION_ELEMENT_ID, 4, 0);
    finish_ebml_master(&mut data, ebml_header);

    let segment = begin_ebml_master(&mut data, SEGMENT_ELEMENT_ID);
    let segment_contents_position = data.len();

    let info = begin_ebml_master(&mut data, SEGMENT_INFORMATION_ELEMENT_ID);
    append_ebml_uint(&mut data, TIMESTAMP_SCALE_ID, 1000000, 0);
    finish_ebml_master(&mut data, info);

    let tracks = begin_ebml_master(&mut data, TRACK_ELEMENT_ID);
    let track_entry = begin_ebml_master(&mut data, TRACK_ENTRY_ID);
    append_ebml_uint(&mut data, TRACK_NUMBER_ID, 1, 0);
    append_ebml_uint(&mut data, TRACK_UID_ID, 1, 0);
    append_ebml_uint(&mut data, TRACK_TYPE_ID, 1, 0);
    append_ebml_string(&mut data, TRACK_CODEC_ID, "V_VP9");
    let video = begin_ebml_master(&mut data, TRACK_VIDEO_ID);
    append_ebml_uint(&mut data, PIXEL_WIDTH_ID, 1, 0);
    append_ebml_uint(&mut data, PIXEL_HEIGHT_ID, 1, 0);
    finish_ebml_master(&mut data, video);
    finish_ebml_master(&mut data, track_entry);
    finish_ebml_master(&mut data, tracks);

    let cluster_position = data.len() - segment_contents_position;
    let cluster = begin_ebml_master(&mut data, CLUSTER_ELEMENT_ID);
    append_ebml_uint(&mut data, TIMESTAMP_ID, 0, 0);
    finish_ebml_master(&mut data, cluster);

    let cues = begin_ebml_master(&mut data, CUES_ID);
    for (i, track_numbers) in track_numbers_of_cue_points.iter().enumerate() {
        let cue_point = begin_ebml_master(&mut data, CUE_POINT_ID);
        append_ebml_uint(&mut data, CUE_TIME_ID, i as u64, 0);
        for &track_number in track_numbers {
            let cue_track_positions = begin_ebml_master(&mut data, CUE_TRACK_POSITIONS_ID);
            append_ebml_uint(&mut data, CUE_TRACK_ID, track_number, 0);
            append_ebml_uint(&mut data, CUE_CLUSTER_POSITION_ID, cluster_position as u64, 0);
            finish_ebml_master(&mut data, cue_track_positions);
        }
        finish_ebml_master(&mut data, cue_point);
    }
    finish_ebml_master(&mut data, cues);

    finish_ebml_master(&mut data, segment);
    data
}

fn make_track_entry_with_element_of_size(id: u32, payload_size: usize) -> Vec<u8> {
    let mut data = Vec::new();
    let track_entry = begin_ebml_master(&mut data, TRACK_ENTRY_ID);
    append_ebml_uint(&mut data, TRACK_NUMBER_ID, 1, 0);
    append_ebml_id(&mut data, id);
    append_ebml_size(&mut data, payload_size as u64, 4);
    let payload_offset = data.len();
    data.resize(payload_offset + payload_size, b'a');
    finish_ebml_master(&mut data, track_entry);
    data
}

fn parse_track_entry(data: &[u8]) -> DecoderErrorOr<Arc<TrackEntry>> {
    // Parsing starts after the element ID.
    with_streamer_from_bytes(&data[1..], Reader::parse_track_entry)
}

fn reader_from_stream(stream: &Arc<IncrementallyPopulatedStream>) -> DecoderErrorOr<Reader> {
    Reader::from_stream(&mut *stream.create_cursor())
}

fn create_demuxer(stream: &Arc<IncrementallyPopulatedStream>) -> DecoderErrorOr<Arc<dyn Demuxer>> {
    let stream: Arc<dyn MediaStream> = stream.clone();
    MatroskaDemuxer::from_stream(&stream)
}

fn first_track_number_of_type(reader: &Reader, r#type: TrackType) -> u64 {
    let mut track_number = 0;
    reader
        .for_each_track_of_type(r#type, &mut |track_entry| {
            track_number = track_entry.track_number();
            Ok(ControlFlow::Break(()))
        })
        .unwrap();
    track_number
}

fn expect_approximate_with_error(value: f64, expected: f64, error: f64) {
    assert!(
        (value - expected).abs() <= error,
        "{value} is not within {error} of {expected}"
    );
}

fn expect_approximate(value: f32, expected: f32) {
    expect_approximate_with_error(f64::from(value), f64::from(expected), 0.0000005);
}

#[test]
fn reader_reads_segment_with_no_declared_size_and_no_cues() {
    let stream = IncrementallyPopulatedStream::create_from_data(&make_matroska_without_cues(
        SegmentSize::Undeclared,
        ClusterSize::Known,
    ));

    let reader = reader_from_stream(&stream).unwrap();
    assert_eq!(reader.track_count().unwrap(), 1);
    reader.load_cues(&mut *stream.create_cursor()).unwrap();
    assert!(reader.cue_points_for_track(1).is_none());
}

#[test]
fn reader_reads_cluster_with_no_declared_size() {
    let stream = IncrementallyPopulatedStream::create_from_data(&make_matroska_without_cues(
        SegmentSize::Undeclared,
        ClusterSize::Unknown,
    ));

    let reader = reader_from_stream(&stream).unwrap();
    assert_eq!(reader.track_count().unwrap(), 1);
    reader.load_cues(&mut *stream.create_cursor()).unwrap();
    assert!(reader.cue_points_for_track(1).is_none());
}

#[test]
fn reader_reads_segment_that_ends_before_its_declared_size() {
    let stream = IncrementallyPopulatedStream::create_from_data(&make_matroska_without_cues(
        SegmentSize::LongerThanTheStream,
        ClusterSize::Known,
    ));

    let reader = reader_from_stream(&stream).unwrap();
    assert_eq!(reader.track_count().unwrap(), 1);
    reader.load_cues(&mut *stream.create_cursor()).unwrap();
    assert!(reader.cue_points_for_track(1).is_none());
}

#[test]
fn reader_follows_linked_seek_heads() {
    let file = make_matroska_with_linked_seek_heads(3);
    let stream = IncrementallyPopulatedStream::create_empty();
    stream.add_chunk_at(0, &file.data[..file.cluster_end]);
    stream.add_chunk_at(file.cues_position as u64, &file.data[file.cues_position..]);
    stream.close();

    let reader = reader_from_stream(&stream).unwrap();
    reader.load_cues(&mut *stream.create_cursor()).unwrap();
    let cue_points = reader.cue_points_for_track(1);
    assert!(cue_points.is_some());
    let cue_points = cue_points.unwrap();
    assert_eq!(cue_points.len(), 1);
    assert_eq!(cue_points[0].timestamp, Duration::zero());
}

#[test]
fn reader_limits_linked_seek_head_traversal() {
    let file = make_matroska_with_linked_seek_heads(9);
    let stream = IncrementallyPopulatedStream::create_from_data(&file.data);

    let reader = reader_from_stream(&stream).unwrap();
    reader.load_cues(&mut *stream.create_cursor()).unwrap();
    let cue_points = reader.cue_points_for_track(1);
    assert!(cue_points.is_some());
    assert_eq!(cue_points.unwrap().len(), 1);
}

#[test]
fn seek_head_skips_unknown_children() {
    let mut data = Vec::new();
    let seek_head = begin_ebml_master(&mut data, SEEK_HEAD_ELEMENT_ID);
    append_ebml_binary(&mut data, 0x4321, &[0x00, 0x00]);
    let seek = begin_ebml_master(&mut data, SEEK_ELEMENT_ID);
    append_ebml_uint(&mut data, SEEK_ID_ELEMENT_ID, u64::from(CUES_ID), 4);
    append_ebml_uint(&mut data, SEEK_POSITION_ELEMENT_ID, 1234, 0);
    finish_ebml_master(&mut data, seek);
    finish_ebml_master(&mut data, seek_head);

    let mut reader = Reader::new();
    let result = with_streamer_from_bytes(&data, |streamer| {
        assert_eq!(streamer.read_element_id().unwrap(), SEEK_HEAD_ELEMENT_ID);
        reader.parse_seek_head(streamer, &mut HashSet::new())
    });
    assert!(result.is_ok());
    assert_eq!(reader.seek_entries.get(&CUES_ID), Some(&1234));
}

#[test]
fn seek_entry_positions_past_the_representable_size_are_corrupted() {
    let mut data = Vec::new();
    let seek_head = begin_ebml_master(&mut data, SEEK_HEAD_ELEMENT_ID);
    let seek = begin_ebml_master(&mut data, SEEK_ELEMENT_ID);
    append_ebml_uint(&mut data, SEEK_ID_ELEMENT_ID, u64::from(CUES_ID), 4);
    append_ebml_uint(&mut data, SEEK_POSITION_ELEMENT_ID, u64::MAX, 8);
    finish_ebml_master(&mut data, seek);
    finish_ebml_master(&mut data, seek_head);

    let mut reader = Reader::new();
    reader.segment_contents_position = 16;
    let result = with_streamer_from_bytes(&data, |streamer| {
        assert_eq!(streamer.read_element_id().unwrap(), SEEK_HEAD_ELEMENT_ID);
        reader.parse_seek_head(streamer, &mut HashSet::new())
    });
    assert_eq!(
        result.err().map(|error| error.category()),
        Some(DecoderErrorCategory::Corrupted)
    );
    assert!(reader.seek_entries.is_empty());
}

fn cue_point_with_cluster_position(cluster_position: usize) -> TrackCuePoint {
    let mut position = document::CueTrackPosition::default();
    position.set_track_number(1);
    position.set_cluster_position(cluster_position);
    TrackCuePoint {
        timestamp: Duration::zero(),
        position,
    }
}

#[test]
fn cue_cluster_positions_past_the_representable_size_are_corrupted() {
    let mut reader = Reader::new();
    reader.segment_contents_position = 16;
    let cues = Cues::from([(1, vec![cue_point_with_cluster_position(usize::MAX)])]);
    assert!(reader.cues.set(cues).is_ok());
    let result = reader.create_sample_iterator_at_byte_position(100, Some(1));
    assert_eq!(
        result.err().map(|error| error.category()),
        Some(DecoderErrorCategory::Corrupted)
    );

    // A cluster at the position that the sum would wrap around to.
    let mut data = vec![0; 15];
    let cluster = begin_ebml_master(&mut data, CLUSTER_ELEMENT_ID);
    append_ebml_uint(&mut data, TIMESTAMP_ID, 0, 0);
    finish_ebml_master(&mut data, cluster);
    let mut cursor = ReadonlyBytesCursor::new(&data);
    let mut iterator = SampleIterator::new(Some(1), TrackBlockContexts::new(), 1_000_000, 16, 0);
    let result = iterator.seek_to_cue_point(
        &mut cursor,
        &cue_point_with_cluster_position(usize::MAX),
        CuePointTarget::Cluster,
    );
    assert_eq!(
        result.err().map(|error| error.category()),
        Some(DecoderErrorCategory::Corrupted)
    );
}

#[test]
fn reader_ignores_cue_positions_for_undeclared_tracks() {
    let stream = IncrementallyPopulatedStream::create_from_data(&make_matroska_with_cue_points_for_tracks(&[
        vec![1, 2],
        vec![3],
        vec![1],
    ]));

    let reader = reader_from_stream(&stream).unwrap();
    reader.load_cues(&mut *stream.create_cursor()).unwrap();
    let cue_points = reader.cue_points_for_track(1);
    assert!(cue_points.is_some());
    assert_eq!(cue_points.unwrap().len(), 2);
    assert!(reader.cue_points_for_track(2).is_none());
    assert!(reader.cue_points_for_track(3).is_none());
}

#[test]
fn doc_type_versions_wider_than_32_bits_are_not_truncated_to_zero() {
    let header_with_doc_type_version = |doc_type_version: u64| {
        let mut data = Vec::new();
        let ebml_header = begin_ebml_master(&mut data, EBML_MASTER_ELEMENT_ID);
        append_ebml_string(&mut data, DOCTYPE_ELEMENT_ID, "webm");
        append_ebml_uint(&mut data, DOCTYPE_VERSION_ELEMENT_ID, doc_type_version, 0);
        finish_ebml_master(&mut data, ebml_header);
        data
    };
    let is_matroska_or_webm = |data: &[u8]| Reader::is_matroska_or_webm(&mut ReadonlyBytesCursor::new(data));

    assert!(!is_matroska_or_webm(&header_with_doc_type_version(0)));
    assert!(is_matroska_or_webm(&header_with_doc_type_version(1u64 << 32)));
}

#[test]
fn reader_rejects_a_zero_timestamp_scale() {
    let mut data = Vec::new();
    let ebml_header = begin_ebml_master(&mut data, EBML_MASTER_ELEMENT_ID);
    append_ebml_string(&mut data, DOCTYPE_ELEMENT_ID, "webm");
    append_ebml_uint(&mut data, DOCTYPE_VERSION_ELEMENT_ID, 4, 0);
    finish_ebml_master(&mut data, ebml_header);

    let segment = begin_ebml_master(&mut data, SEGMENT_ELEMENT_ID);
    let info = begin_ebml_master(&mut data, SEGMENT_INFORMATION_ELEMENT_ID);
    append_ebml_uint(&mut data, TIMESTAMP_SCALE_ID, 0, 0);
    append_ebml_string(&mut data, MUXING_APP_ID, "Lavf58.0.0");
    finish_ebml_master(&mut data, info);
    append_empty_ebml_master(&mut data, TRACK_ELEMENT_ID);
    let cluster = begin_ebml_master(&mut data, CLUSTER_ELEMENT_ID);
    append_ebml_uint(&mut data, TIMESTAMP_ID, 0, 0);
    finish_ebml_master(&mut data, cluster);
    finish_ebml_master(&mut data, segment);

    let stream = IncrementallyPopulatedStream::create_from_data(&data);
    let reader_or_error = reader_from_stream(&stream);
    assert!(reader_or_error.is_err());
    assert_eq!(
        reader_or_error.err().unwrap().category(),
        DecoderErrorCategory::Corrupted
    );
}

#[test]
fn streamer_read_element_id() {
    // 1-byte ID: 0xEC (Void)
    assert_eq!(
        with_streamer_from_bytes(b"\xEC", |streamer| streamer.read_element_id()).unwrap(),
        0xEC
    );

    // 2-byte ID: 0x42 0x86 (EBMLVersion)
    assert_eq!(
        with_streamer_from_bytes(b"\x42\x86", |streamer| streamer.read_element_id()).unwrap(),
        0x4286
    );

    // 4-byte ID: 0x1A 0x45 0xDF 0xA3 (EBML)
    assert_eq!(
        with_streamer_from_bytes(b"\x1A\x45\xDF\xA3", |streamer| streamer.read_element_id()).unwrap(),
        0x1A45DFA3
    );

    // Invalid: leading byte 0x00 (no width bit set)
    assert!(with_streamer_from_bytes(b"\x00", |streamer| streamer.read_element_id()).is_err());
}

#[test]
fn streamer_read_element_size() {
    let read_element_size = |bytes: &[u8]| with_streamer_from_bytes(bytes, |streamer| streamer.read_element_size());

    // 1-byte size: 0x85 = size 5
    let size = read_element_size(b"\x85").unwrap();
    assert!(size.is_some());
    assert_eq!(size.unwrap(), 5);

    // 1-byte size: 0x80 = size 0
    let size = read_element_size(b"\x80").unwrap();
    assert!(size.is_some());
    assert_eq!(size.unwrap(), 0);

    // 2-byte size: 0x40 0x02 = size 2
    let size = read_element_size(b"\x40\x02").unwrap();
    assert!(size.is_some());
    assert_eq!(size.unwrap(), 2);

    // 1-byte unknown size: 0xFF
    let size = read_element_size(b"\xFF").unwrap();
    assert!(size.is_none());

    // 2-byte unknown size: 0x7F 0xFF
    let size = read_element_size(b"\x7F\xFF").unwrap();
    assert!(size.is_none());

    // 4-byte unknown size: 0x1F 0xFF 0xFF 0xFF
    let size = read_element_size(b"\x1F\xFF\xFF\xFF").unwrap();
    assert!(size.is_none());

    // 8-byte unknown size: 0x01 0xFF 0xFF 0xFF 0xFF 0xFF 0xFF 0xFF
    let size = read_element_size(b"\x01\xFF\xFF\xFF\xFF\xFF\xFF\xFF").unwrap();
    assert!(size.is_none());
}

#[test]
fn streamer_read_variable_size_integer() {
    let read_variable_size_integer =
        |bytes: &[u8]| with_streamer_from_bytes(bytes, |streamer| streamer.read_variable_size_integer());

    // 1-byte VINT: 7 data bits
    // 0x80 → data=0
    assert_eq!(read_variable_size_integer(b"\x80").unwrap(), 0);

    // 0x81 → data=1
    assert_eq!(read_variable_size_integer(b"\x81").unwrap(), 1);

    // 0xFE → data=126
    assert_eq!(read_variable_size_integer(b"\xFE").unwrap(), 126);

    // 0xFF → data=127 (max for 1-byte)
    assert_eq!(read_variable_size_integer(b"\xFF").unwrap(), 127);

    // 2-byte VINT: 14 data bits
    // 0x40 0x00 → data=0
    assert_eq!(read_variable_size_integer(b"\x40\x00").unwrap(), 0);

    // 0x40 0x80 → data=128
    assert_eq!(read_variable_size_integer(b"\x40\x80").unwrap(), 128);

    // 0x7F 0xFF → data=16383 (max for 2-byte)
    assert_eq!(read_variable_size_integer(b"\x7F\xFF").unwrap(), 16383);

    // 4-byte VINT: 28 data bits
    // 0x10 0x00 0x01 0x00 → data=256
    assert_eq!(read_variable_size_integer(b"\x10\x00\x01\x00").unwrap(), 256);

    // 5-byte VINT: 35 data bits
    // 0x09 0x00 0x00 0x00 0x00 → data=2^32
    assert_eq!(
        read_variable_size_integer(b"\x09\x00\x00\x00\x00").unwrap(),
        0x1_0000_0000
    );

    // 8-byte VINT: 56 data bits
    // 0x01 0xFF 0xFF 0xFF 0xFF 0xFF 0xFF 0xFF → data=2^56-1 (max for 8-byte)
    assert_eq!(
        read_variable_size_integer(b"\x01\xFF\xFF\xFF\xFF\xFF\xFF\xFF").unwrap(),
        0xFF_FFFF_FFFF_FFFF
    );

    // Invalid: leading byte 0x00
    assert!(read_variable_size_integer(b"\x00").is_err());
}

#[test]
fn streamer_read_variable_size_signed_integer() {
    let read_variable_size_signed_integer =
        |bytes: &[u8]| with_streamer_from_bytes(bytes, |streamer| streamer.read_variable_size_signed_integer());

    // 1-byte signed VINT: 7 data bits, bias = 2^6 - 1 = 63
    // 0xBF → data=63 → 63-63 = 0
    assert_eq!(read_variable_size_signed_integer(b"\xBF").unwrap(), 0);

    // 0x80 → data=0 → 0-63 = -63
    assert_eq!(read_variable_size_signed_integer(b"\x80").unwrap(), -63);

    // 0xFF → data=127 → 127-63 = 64
    assert_eq!(read_variable_size_signed_integer(b"\xFF").unwrap(), 64);

    // 2-byte signed VINT: 14 data bits, bias = 2^13 - 1 = 8191
    // 0x60 0x00 → data=8191 → 8191-8191 = 0
    assert_eq!(read_variable_size_signed_integer(b"\x5F\xFF").unwrap(), 0);

    // 0x40 0x00 → data=0 → 0-8191 = -8191
    assert_eq!(read_variable_size_signed_integer(b"\x40\x00").unwrap(), -8191);

    // 0x7F 0xFE → data=16382 → 16382-8191 = 8191
    assert_eq!(read_variable_size_signed_integer(b"\x7F\xFE").unwrap(), 8191);
}

#[test]
fn streamer_read_u64() {
    let read_u64 = |bytes: &[u8]| with_streamer_from_bytes(bytes, |streamer| streamer.read_u64());

    // Zero-length integer = 0
    assert_eq!(read_u64(b"\x80").unwrap(), 0);

    // 1-byte integer: size=1, value=42
    assert_eq!(read_u64(b"\x81\x2A").unwrap(), 42);

    // 2-byte integer: size=2, value=0x0100 = 256
    assert_eq!(read_u64(b"\x82\x01\x00").unwrap(), 256);

    // 1-byte integer: size=1, value=0xFF = 255
    assert_eq!(read_u64(b"\x81\xFF").unwrap(), 255);
}

#[test]
fn streamer_read_i64() {
    let read_i64 = |bytes: &[u8]| with_streamer_from_bytes(bytes, |streamer| streamer.read_i64());

    // Zero-length signed integer = 0
    assert_eq!(read_i64(b"\x80").unwrap(), 0);

    // 1-byte signed: size=1, value=0x01 = 1
    assert_eq!(read_i64(b"\x81\x01").unwrap(), 1);

    // 1-byte signed: size=1, value=0xFF = -1 (sign extended)
    assert_eq!(read_i64(b"\x81\xFF").unwrap(), -1);

    // 1-byte signed: size=1, value=0x80 = -128
    assert_eq!(read_i64(b"\x81\x80").unwrap(), -128);

    // 1-byte signed: size=1, value=0x7F = 127
    assert_eq!(read_i64(b"\x81\x7F").unwrap(), 127);

    // 2-byte signed: size=2, value=0xFF80 = -128
    assert_eq!(read_i64(b"\x82\xFF\x80").unwrap(), -128);

    // 2-byte signed: size=2, value=0x0080 = 128
    assert_eq!(read_i64(b"\x82\x00\x80").unwrap(), 128);
}

#[test]
fn streamer_read_float() {
    let read_float = |bytes: &[u8]| with_streamer_from_bytes(bytes, |streamer| streamer.read_float());

    // Zero-length float = 0.0
    assert_eq!(read_float(b"\x80").unwrap(), 0.0);

    // 4-byte float: size=4, IEEE 754 1.0f = 0x3F800000
    assert_eq!(read_float(b"\x84\x3F\x80\x00\x00").unwrap(), 1.0);

    // 8-byte double: size=8, IEEE 754 1.0 = 0x3FF0000000000000
    assert_eq!(read_float(b"\x88\x3F\xF0\x00\x00\x00\x00\x00\x00").unwrap(), 1.0);

    // 4-byte float: size=4, IEEE 754 -1.0f = 0xBF800000
    assert_eq!(read_float(b"\x84\xBF\x80\x00\x00").unwrap(), -1.0);

    // Invalid float size (3 bytes)
    assert!(read_float(b"\x83\x00\x00\x00").is_err());
}

#[test]
fn master_elements_containing_crc32() {
    let stream =
        IncrementallyPopulatedStream::create_from_data(&read_test_file("./master_elements_containing_crc32.mkv"));
    let matroska_reader = reader_from_stream(&stream).unwrap();
    let video_track = first_track_number_of_type(&matroska_reader, TrackType::Video);
    assert_eq!(video_track, 1);

    let mut cursor = stream.create_cursor();
    let mut iterator = matroska_reader.create_sample_iterator(Some(video_track)).unwrap();
    iterator.next_block(&mut *cursor).unwrap();
    matroska_reader
        .seek_to_random_access_point(&mut *cursor, iterator.clone(), Duration::from_seconds(7))
        .unwrap();
    iterator.next_block(&mut *cursor).unwrap();
}

#[test]
fn seek_in_multi_frame_blocks() {
    let stream = IncrementallyPopulatedStream::create_from_data(&read_test_file("./test-webm-xiph-lacing.mka"));
    let demuxer = create_demuxer(&stream).unwrap();
    let optional_track = demuxer.get_preferred_track_for_type(MediaTrackType::Audio).unwrap();
    assert!(optional_track.is_some());
    let track = optional_track.unwrap();
    let mut context = demuxer.create_context_for_track(&track).unwrap();

    let initial_coded_frame = context.get_next_sample_for_track().unwrap();
    assert!(initial_coded_frame.presentation_timestamp() <= Duration::zero());

    let forward_seek_time = Duration::from_seconds(5);
    context
        .seek_to_most_recent_keyframe(forward_seek_time, DemuxerSeekOptions::None)
        .unwrap();
    let coded_frame_after_forward_seek = context.get_next_sample_for_track().unwrap();
    assert!(coded_frame_after_forward_seek.presentation_timestamp() > Duration::zero());
    assert!(coded_frame_after_forward_seek.presentation_timestamp() <= forward_seek_time);

    let backward_seek_time = Duration::from_seconds(2);
    context
        .seek_to_most_recent_keyframe(backward_seek_time, DemuxerSeekOptions::None)
        .unwrap();
    let coded_frame_after_backward_seek = context.get_next_sample_for_track().unwrap();
    assert!(coded_frame_after_backward_seek.presentation_timestamp() > Duration::zero());
    assert!(coded_frame_after_backward_seek.presentation_timestamp() <= backward_seek_time);
}

#[test]
fn block_group() {
    let stream = IncrementallyPopulatedStream::create_from_data(&read_test_file("./test-matroska-block-group.mkv"));
    let matroska_reader = reader_from_stream(&stream).unwrap();
    let video_track = first_track_number_of_type(&matroska_reader, TrackType::Video);
    assert_eq!(video_track, 1);

    let mut cursor = stream.create_cursor();
    let mut iterator = matroska_reader.create_sample_iterator(Some(video_track)).unwrap();

    let first_block = iterator.next_block(&mut *cursor).unwrap();
    assert!(first_block.duration().is_some());
    assert_eq!(first_block.duration().unwrap().to_milliseconds(), 33);

    let second_block = iterator.next_block(&mut *cursor).unwrap();
    assert_eq!(second_block.timestamp().unwrap().to_milliseconds(), 33);
    assert!(second_block.only_keyframes());
}

#[test]
fn fixed_size_lacing() {
    let stream =
        IncrementallyPopulatedStream::create_from_data(&read_test_file("./test-matroska-fixed-size-lacing.mkv"));
    let matroska_reader = reader_from_stream(&stream).unwrap();
    let video_track = first_track_number_of_type(&matroska_reader, TrackType::Video);
    assert_eq!(video_track, 1);

    let mut cursor = stream.create_cursor();
    let mut iterator = matroska_reader.create_sample_iterator(Some(video_track)).unwrap();
    let mut track = matroska_reader.track_for_track_number(video_track).unwrap();
    Arc::make_mut(&mut track).set_default_duration(8_000_000);
    let mut frame_reader = BlockFrameReader::new(track, iterator.timestamp_precision());

    // Block 1: 4 frames × 4 bytes
    let block1 = iterator.next_block(&mut *cursor).unwrap();
    assert_eq!(block1.timestamp().unwrap().to_milliseconds(), 0);
    assert!(block1.only_keyframes());
    assert_eq!(block1.lacing(), Lacing::FixedSize);
    let frames1 = frame_reader
        .read_frames(&mut Streamer::new(&mut *cursor), &block1)
        .unwrap();
    assert_eq!(frames1.len(), 4);
    for frame in &frames1 {
        assert_eq!(frame.duration(), Duration::from_milliseconds(8));
        assert_eq!(frame.data().len(), 4);
    }

    // Block 2: 2 frames × 8 bytes
    let block2 = iterator.next_block(&mut *cursor).unwrap();
    assert_eq!(block2.timestamp().unwrap().to_milliseconds(), 33);
    assert_eq!(block2.lacing(), Lacing::FixedSize);
    let frames2 = frame_reader
        .read_frames(&mut Streamer::new(&mut *cursor), &block2)
        .unwrap();
    assert_eq!(frames2.len(), 2);
    for frame in &frames2 {
        assert_eq!(frame.data().len(), 8);
    }

    // Block 3: 3 frames × 1 byte
    let block3 = iterator.next_block(&mut *cursor).unwrap();
    assert_eq!(block3.timestamp().unwrap().to_milliseconds(), 66);
    assert_eq!(block3.lacing(), Lacing::FixedSize);
    let frames3 = frame_reader
        .read_frames(&mut Streamer::new(&mut *cursor), &block3)
        .unwrap();
    assert_eq!(frames3.len(), 3);
    for frame in &frames3 {
        assert_eq!(frame.data().len(), 1);
    }
}

#[test]
fn a_block_duration_alone_cannot_time_laced_frames() {
    let mut block = Block::default();
    block.set_lacing(Lacing::FixedSize);
    block.set_timestamp(Duration::zero());
    block.set_duration(Duration::from_milliseconds(40));
    block.set_data(0, 3);
    let mut cursor = ReadonlyBytesCursor::new(&[1, 0, 0]);
    let mut reader = BlockFrameReader::new(Arc::new(TrackEntry::default()), Duration::from_milliseconds(1));
    let result = reader.read_frames(&mut Streamer::new(&mut cursor), &block);
    assert_eq!(
        result.err().map(|error| error.category()),
        Some(DecoderErrorCategory::NotImplemented)
    );
}

#[test]
fn fixed_size_lacing_invalid() {
    let stream = IncrementallyPopulatedStream::create_from_data(&read_test_file(
        "./test-matroska-fixed-size-lacing-invalid.mkv",
    ));
    let matroska_reader = reader_from_stream(&stream).unwrap();
    let video_track = first_track_number_of_type(&matroska_reader, TrackType::Video);
    assert_eq!(video_track, 1);

    let mut cursor = stream.create_cursor();
    let mut iterator = matroska_reader.create_sample_iterator(Some(video_track)).unwrap();
    let mut track = matroska_reader.track_for_track_number(video_track).unwrap();
    Arc::make_mut(&mut track).set_default_duration(8_000_000);
    let mut frame_reader = BlockFrameReader::new(track, iterator.timestamp_precision());

    let block = iterator.next_block(&mut *cursor).unwrap();
    assert_eq!(block.lacing(), Lacing::FixedSize);
    let frames_or_error = frame_reader.read_frames(&mut Streamer::new(&mut *cursor), &block);
    assert_eq!(
        frames_or_error.err().map(|error| error.category()),
        Some(DecoderErrorCategory::Corrupted)
    );
}

#[test]
fn ebml_lacing() {
    let stream = IncrementallyPopulatedStream::create_from_data(&read_test_file("./test-matroska-ebml-lacing.mkv"));
    let matroska_reader = reader_from_stream(&stream).unwrap();
    let video_track = first_track_number_of_type(&matroska_reader, TrackType::Video);
    assert_eq!(video_track, 1);

    let mut cursor = stream.create_cursor();
    let mut iterator = matroska_reader.create_sample_iterator(Some(video_track)).unwrap();
    let mut track = matroska_reader.track_for_track_number(video_track).unwrap();
    Arc::make_mut(&mut track).set_default_duration(8_000_000);
    let mut frame_reader = BlockFrameReader::new(track, iterator.timestamp_precision());
    let mut next_frames = |iterator: &mut SampleIterator| {
        let block = iterator.next_block(&mut *cursor).unwrap();
        (
            block.lacing(),
            frame_reader
                .read_frames(&mut Streamer::new(&mut *cursor), &block)
                .unwrap(),
        )
    };
    let frame_sizes = |frames: &[CodedFrame]| frames.iter().map(|frame| frame.data().len()).collect::<Vec<_>>();

    let (lacing1, frames1) = next_frames(&mut iterator);
    assert_eq!(lacing1, Lacing::EBML);
    assert_eq!(frames1.len(), 2);
    assert_eq!(frame_sizes(&frames1), [4, 4]);

    let (_, frames2) = next_frames(&mut iterator);
    assert_eq!(frames2.len(), 3);
    assert_eq!(frame_sizes(&frames2), [2, 4, 6]);

    let (_, frames3) = next_frames(&mut iterator);
    assert_eq!(frames3.len(), 3);
    assert_eq!(frame_sizes(&frames3), [6, 4, 2]);

    let (_, frames4) = next_frames(&mut iterator);
    assert_eq!(frames4.len(), 4);
    assert_eq!(frame_sizes(&frames4), [4, 6, 3, 5]);

    let (_, frames5) = next_frames(&mut iterator);
    assert_eq!(frames5.len(), 5);
    for frame in &frames5 {
        assert_eq!(frame.data().len(), 3);
    }

    let (_, frames6) = next_frames(&mut iterator);
    assert_eq!(frames6.len(), 2);
    assert_eq!(frame_sizes(&frames6), [1, 10]);

    let (_, frames7) = next_frames(&mut iterator);
    assert_eq!(frames7.len(), 3);
    assert_eq!(frame_sizes(&frames7), [10, 1, 8]);
}

fn read_frames_of_laced_block(lacing: Lacing, block_data: &[u8]) -> DecoderErrorOr<Vec<CodedFrame>> {
    // The block is followed by the bytes of whatever element comes next.
    let mut stream_data = block_data.to_vec();
    stream_data.extend_from_slice(&[0x02; 64]);
    let mut cursor = ReadonlyBytesCursor::new(&stream_data);
    let mut block = Block::default();
    block.set_timestamp(Duration::zero());
    let mut frame_reader = BlockFrameReader::new(Arc::new(TrackEntry::default()), Duration::zero());
    block.set_lacing(lacing);
    block.set_data(0, block_data.len());
    frame_reader.read_frames(&mut Streamer::new(&mut cursor), &block)
}

#[test]
fn laced_frame_sizes_reaching_outside_the_block_are_corrupted() {
    let assert_corrupted = |lacing: Lacing, block_data: &[u8]| {
        let result = read_frames_of_laced_block(lacing, block_data);
        assert_eq!(
            result.err().map(|error| error.category()),
            Some(DecoderErrorCategory::Corrupted)
        );
    };

    // Three frames, the first one byte long and the second two bytes shorter than that.
    assert_corrupted(Lacing::EBML, &[0x02, 0x81, 0xbd, 0x00]);
    // Two frames, the first eight bytes long in a block of four.
    assert_corrupted(Lacing::EBML, &[0x01, 0x88, 0x00, 0x00]);
    // No room in the block for the frame count.
    assert_corrupted(Lacing::FixedSize, &[]);
    // Two frames, the first ten bytes long in a block of four.
    assert_corrupted(Lacing::XIPH, &[0x01, 0x0a, 0x00, 0x00]);
    // Three frames, whose second size lies past the end of the block.
    assert_corrupted(Lacing::XIPH, &[0x02, 0x01]);
}

#[test]
fn xiph_laced_frame_size_is_not_truncated_to_32_bits() {
    // Two frames, the first 2^32 bytes long in a block of about 16 MiB.
    let mut block_data = vec![0x01];
    block_data.resize(block_data.len() + (u32::MAX / 255) as usize, 0xff);
    block_data.push(0x01);
    block_data.extend_from_slice(&[0x00; 4]);
    let result = read_frames_of_laced_block(Lacing::XIPH, &block_data);
    assert_eq!(
        result.err().map(|error| error.category()),
        Some(DecoderErrorCategory::Corrupted)
    );
}

#[test]
fn seeking() {
    let test_files = [
        "./test-matroska-seeking.mkv",
        "./test-matroska-seeking-without-cues.mkv",
    ];

    for test_file in test_files {
        let stream = IncrementallyPopulatedStream::create_from_data(&read_test_file(test_file));
        let matroska_reader = reader_from_stream(&stream).unwrap();
        let video_track = first_track_number_of_type(&matroska_reader, TrackType::Video);
        assert_eq!(video_track, 1);

        let mut cursor = stream.create_cursor();
        let mut iterator = matroska_reader.create_sample_iterator(Some(video_track)).unwrap();

        let first_block = iterator.next_block(&mut *cursor).unwrap();
        assert_eq!(first_block.timestamp().unwrap().to_milliseconds(), 0);
        assert!(first_block.only_keyframes());

        let second_block = iterator.next_block(&mut *cursor).unwrap();
        assert!(!second_block.only_keyframes());
        assert!(second_block.timestamp().unwrap() < Duration::from_milliseconds(50));
        let mut seeked_within_first_keyframe = matroska_reader
            .seek_to_random_access_point(&mut *cursor, iterator.clone(), Duration::from_milliseconds(50))
            .unwrap();
        let block_after_seek_within_first_keyframe = seeked_within_first_keyframe.next_block(&mut *cursor).unwrap();
        assert_eq!(
            block_after_seek_within_first_keyframe
                .timestamp()
                .unwrap()
                .to_milliseconds(),
            0
        );
        assert!(block_after_seek_within_first_keyframe.only_keyframes());

        iterator = matroska_reader
            .seek_to_random_access_point(&mut *cursor, iterator, Duration::from_milliseconds(150))
            .unwrap();
        let block_after_forward_seek = iterator.next_block(&mut *cursor).unwrap();
        assert_eq!(block_after_forward_seek.timestamp().unwrap().to_milliseconds(), 100);
        assert!(block_after_forward_seek.only_keyframes());

        iterator = matroska_reader
            .seek_to_random_access_point(&mut *cursor, iterator, Duration::from_milliseconds(220))
            .unwrap();
        let block_at_200 = iterator.next_block(&mut *cursor).unwrap();
        assert_eq!(block_at_200.timestamp().unwrap().to_milliseconds(), 200);
        assert!(block_at_200.only_keyframes());

        iterator = matroska_reader
            .seek_to_random_access_point(&mut *cursor, iterator, Duration::from_milliseconds(50))
            .unwrap();
        let block_at_0 = iterator.next_block(&mut *cursor).unwrap();
        assert_eq!(block_at_0.timestamp().unwrap().to_milliseconds(), 0);
        assert!(block_at_0.only_keyframes());

        iterator = matroska_reader
            .seek_to_random_access_point(&mut *cursor, iterator, Duration::from_milliseconds(100))
            .unwrap();
        let block_exact_100 = iterator.next_block(&mut *cursor).unwrap();
        assert_eq!(block_exact_100.timestamp().unwrap().to_milliseconds(), 100);
        assert!(block_exact_100.only_keyframes());
    }
}

#[test]
fn keeps_its_position_while_reading_the_targets_keyframe_without_cues() {
    let stream =
        IncrementallyPopulatedStream::create_from_data(&read_test_file("./test-matroska-seeking-without-cues.mkv"));
    let demuxer = create_demuxer(&stream).unwrap();
    let track = demuxer
        .get_preferred_track_for_type(MediaTrackType::Video)
        .unwrap()
        .unwrap();
    let mut context = demuxer.create_context_for_track(&track).unwrap();

    context.get_next_sample_for_track().unwrap();
    let second_sample = context.get_next_sample_for_track().unwrap();
    assert!(second_sample.presentation_timestamp() < Duration::from_milliseconds(50));

    assert_eq!(
        context
            .seek_to_most_recent_keyframe(Duration::from_milliseconds(50), DemuxerSeekOptions::None)
            .unwrap(),
        DemuxerSeekResult::KeptCurrentPosition
    );
    let sample_after_seek = context.get_next_sample_for_track().unwrap();
    assert!(sample_after_seek.presentation_timestamp() > second_sample.presentation_timestamp());
}

#[test]
fn opus_frame_duration() {
    let stream = IncrementallyPopulatedStream::create_from_data(&read_test_file("./vp9_in_webm.webm"));
    let demuxer = create_demuxer(&stream).unwrap();
    let track = demuxer
        .get_preferred_track_for_type(MediaTrackType::Audio)
        .unwrap()
        .unwrap();
    let mut context = demuxer.create_context_for_track(&track).unwrap();
    for _ in 0..5 {
        assert_eq!(
            context.get_next_sample_for_track().unwrap().duration(),
            Duration::from_milliseconds(20)
        );
    }
}

const CUES_START: usize = 298382;

fn create_incremental_demuxer(
    file_data: &[u8],
    stream: &mut Arc<IncrementallyPopulatedStream>,
    initial_end: usize,
) -> Arc<dyn Demuxer> {
    *stream = IncrementallyPopulatedStream::create_empty();
    stream.add_chunk_at(0, &file_data[..initial_end]);
    stream.add_chunk_at(CUES_START as u64, &file_data[CUES_START..]);
    create_demuxer(stream).unwrap()
}

#[test]
fn playback_from_the_start_does_not_wait_for_the_cues() {
    let file_data = read_test_file("./vp9_in_webm.webm");
    let stream = IncrementallyPopulatedStream::create_empty();
    stream.set_expected_size(file_data.len() as u64);
    stream.add_chunk_at(0, &file_data[..CUES_START]);
    // Reading anything else fails rather than waiting for it.
    stream.make_missing_data_permanently_unavailable();

    let demuxer = create_demuxer(&stream).unwrap();
    let track = demuxer
        .get_preferred_track_for_type(MediaTrackType::Video)
        .unwrap()
        .unwrap();
    let mut context = demuxer.create_context_for_track(&track).unwrap();
    let start = Duration::zero();
    let first_timestamp = context.get_next_sample_for_track().unwrap().presentation_timestamp();
    context
        .seek_to_most_recent_keyframe(start, DemuxerSeekOptions::Force)
        .unwrap();
    assert_eq!(
        context.get_next_sample_for_track().unwrap().presentation_timestamp(),
        first_timestamp
    );

    // A fast seek makes do without the cues, and any other seek fails until they can be read.
    let target = Duration::from_milliseconds(500);
    assert_eq!(
        demuxer.select_fast_seek_target_for_track(&track, target, SeekMode::FastBefore),
        target
    );
    let result = context.seek_to_most_recent_keyframe(target, DemuxerSeekOptions::None);
    assert!(matches!(result, Err(error) if error.category() == DecoderErrorCategory::PermanentlyUnavailable));

    stream.add_chunk_at(CUES_START as u64, &file_data[CUES_START..]);
    context
        .seek_to_most_recent_keyframe(target, DemuxerSeekOptions::None)
        .unwrap();
    assert!(demuxer.select_fast_seek_target_for_track(&track, target, SeekMode::FastBefore) < target);
}

#[test]
fn damaged_cues_are_not_used() {
    let mut data = make_matroska_with_cue_points_for_tracks(&[vec![1], vec![1]]);
    let cues_position = data
        .windows(4)
        .position(|bytes| bytes == CUES_ID.to_be_bytes())
        .unwrap();
    data[cues_position + 4..].fill(0);
    let stream = IncrementallyPopulatedStream::create_from_data(&data);
    let reader = reader_from_stream(&stream).unwrap();
    reader.load_cues(&mut *stream.create_cursor()).unwrap();
    assert!(reader.cue_points_for_track(1).is_none());
}

#[test]
fn declared_vorbis_duration_preserves_the_previous_window() {
    let data = read_test_file("./master_elements_containing_crc32.mkv");
    let stream = IncrementallyPopulatedStream::create_from_data(&data);
    let reader = reader_from_stream(&stream).unwrap();
    let track = first_track_number_of_type(&reader, TrackType::Audio);
    let entry = reader.track_for_track_number(track).unwrap();
    let mut frames = BlockFrameReader::new(entry, Duration::from_milliseconds(1));
    let mut buffered = frames.clone();
    // A long window followed by two laced short windows.
    let mut cursor = ReadonlyBytesCursor::new(&[2, 1, 0, 0]);
    let mut streamer = Streamer::new(&mut cursor);
    let mut long = Block::default();
    long.set_timestamp(Duration::zero());
    long.set_data(0, 1);
    let declared = Duration::from_milliseconds(13);
    long.set_duration(declared);

    let mut short = Block::default();
    short.set_timestamp(declared);
    short.set_lacing(Lacing::FixedSize);
    short.set_data(1, 3);

    assert_eq!(
        frames.read_frames(&mut streamer, &long).unwrap()[0].duration(),
        declared
    );
    assert_eq!(buffered.buffered_block_end(&mut streamer, &long).unwrap(), declared);

    let laced = frames.read_frames(&mut streamer, &short).unwrap();
    let first_duration = Duration::from_time_units(576, 1, 44100);
    let second_duration = Duration::from_time_units(128, 1, 44100);
    assert_eq!(laced[0].duration(), first_duration);
    assert_eq!(laced[1].presentation_timestamp(), declared + first_duration);
    assert_eq!(laced[1].duration(), second_duration);
    assert_eq!(
        buffered.buffered_block_end(&mut streamer, &short).unwrap(),
        declared + first_duration + second_duration
    );
}

#[test]
fn buffered_vorbis_duration_uses_the_previous_window_across_scans() {
    let mut data = read_test_file("./master_elements_containing_crc32.mkv");
    let stream = IncrementallyPopulatedStream::create_from_data(&data);
    let reader = reader_from_stream(&stream).unwrap();
    let track = first_track_number_of_type(&reader, TrackType::Audio);
    let mut iterator = reader.create_sample_iterator(Some(track)).unwrap();
    let mut cursor = stream.create_cursor();
    iterator.next_block(&mut *cursor).unwrap();
    iterator.next_block(&mut *cursor).unwrap();
    let second_end = iterator.position();
    let third = iterator.next_block(&mut *cursor).unwrap();
    let third_end = iterator.position();

    // A short window after a long one contributes (2048 + 256) / 4 samples.
    data[third.data_position()] = 0;
    let stream = IncrementallyPopulatedStream::create_from_data(&data);
    let short = Duration::from_time_units(128, 1, 44100);
    let transition = Duration::from_time_units(576, 1, 44100);
    let expected = short + transition + transition;
    for incremental in [false, true] {
        let mut reader = reader_from_stream(&stream).unwrap();
        let mut cursor = stream.create_cursor();
        if incremental {
            reader.buffered_time_ranges_by_track(
                &mut *cursor,
                &[ByteRange {
                    start: 0,
                    end: second_end,
                }],
            );
        }
        let scans = reader.buffered_time_ranges_by_track(
            &mut *cursor,
            &[ByteRange {
                start: 0,
                end: third_end,
            }],
        );
        let audio = scans.iter().find(|scan| scan.track_identifier == track).unwrap();
        assert_eq!(audio.time_ranges[0].end, expected);
    }
}

#[test]
fn buffered_time_ranges_full_file() {
    let event_loop = ManuallyPumpedEventLoop::create();
    let file_data = read_test_file("./vp9_in_webm.webm");
    let stream = IncrementallyPopulatedStream::create_from_data(&file_data);
    let demuxer = create_demuxer(&stream).unwrap();

    // The video track starts later, but data from the first cluster is playable from zero. The audio track ends later.
    let ranges = wait_for_buffered_ranges(&event_loop, &*demuxer, |ranges| !ranges.is_empty());
    assert_eq!(ranges.size(), 1);
    assert_eq!(ranges[0].start, Duration::zero());
    assert_eq!(ranges[0].end, Duration::from_microseconds(1021500));
}

#[test]
fn buffered_time_ranges_incremental_thirds() {
    let file_data = read_test_file("./vp9_in_webm.webm");
    let start = Duration::zero();
    let one_third = file_data.len() / 3;
    let two_thirds = one_third * 2;

    let event_loop = ManuallyPumpedEventLoop::create();
    let mut stream = IncrementallyPopulatedStream::create_empty();
    let demuxer = create_incremental_demuxer(&file_data, &mut stream, one_third);

    // While the file is incomplete, each third ends partway through a video frame, which is not buffered yet.

    // Stage 1: first third.
    let ranges_1 = wait_for_buffered_ranges(&event_loop, &*demuxer, |ranges| !ranges.is_empty());
    assert_eq!(ranges_1.size(), 1);
    assert_eq!(ranges_1[0].start, start);
    assert_eq!(ranges_1[0].end, Duration::from_milliseconds(51));

    // Stage 2: extend to two thirds.
    stream.add_chunk_at(one_third as u64, &file_data[one_third..two_thirds]);
    let ranges_2 = wait_for_buffered_ranges(&event_loop, &*demuxer, |ranges| *ranges != ranges_1);
    assert_eq!(ranges_2.size(), 1);
    assert_eq!(ranges_2[0].start, start);
    assert!(ranges_2[0].end > ranges_1[0].end);
    assert_eq!(ranges_2[0].end, Duration::from_milliseconds(531));

    // Stage 3: complete the file.
    stream.add_chunk_at(two_thirds as u64, &file_data[two_thirds..CUES_START]);
    stream.close();
    let ranges_3 = wait_for_buffered_ranges(&event_loop, &*demuxer, |_| demuxer.scan_state().reached_end_of_stream);
    assert!(demuxer.scan_state().reached_end_of_stream);
    assert_eq!(ranges_3.size(), 1);
    assert_eq!(ranges_3[0].start, start);
    assert!(ranges_3[0].end > ranges_2[0].end);
    assert_eq!(ranges_3[0].end, Duration::from_microseconds(1021500));
}

#[test]
fn buffered_time_ranges_scan_only_the_given_byte_ranges() {
    let file_data = read_test_file("./vp9_in_webm.webm");
    let one_third = file_data.len() / 3;
    let two_thirds = one_third * 2;

    // Bytes can arrive after a scan takes its snapshot of the stream's byte ranges.
    let stream = IncrementallyPopulatedStream::create_empty();
    stream.add_chunk_at(0, &file_data[..two_thirds]);
    stream.add_chunk_at(CUES_START as u64, &file_data[CUES_START..]);
    let mut reader = reader_from_stream(&stream).unwrap();
    let mut scan_cursor = stream.create_cursor();
    scan_cursor.set_is_blocking(false);

    let mut scan = |end: usize| {
        let byte_ranges = [
            ByteRange { start: 0, end },
            ByteRange {
                start: CUES_START,
                end: file_data.len(),
            },
        ];
        let scans = reader.buffered_time_ranges_by_track(&mut *scan_cursor, &byte_ranges);
        DemuxerScanState::create_from_track_scans(scans, reader.duration().unwrap_or(Duration::zero()), false)
            .buffered_ranges()
    };

    let ranges_1 = scan(one_third);
    assert_eq!(ranges_1.size(), 1);
    assert_eq!(ranges_1[0].end, Duration::from_milliseconds(51));

    let ranges_2 = scan(two_thirds);
    assert_eq!(ranges_2.size(), 1);
    assert_eq!(ranges_2[0].end, Duration::from_milliseconds(531));
}

// big_buck_bunny_5s.webm cluster layout:
//   Cluster 0 (0ms):    byte 482
//   Cluster 1 (500ms):  byte 6128
//   Cluster 2 (1000ms): byte 13177
//   Cluster 3 (1500ms): byte 21628
//   Cluster 4 (2000ms): byte 31913
//   Cluster 5 (2500ms): byte 49246
//   Cluster 6 (3000ms): byte 59860
//   Cluster 7 (3500ms): byte 71977
//   Cluster 8 (4000ms): byte 91687
//   Cluster 9 (4500ms): byte 102297
//   Cues:               byte 113303
//   File size:          113491

const BBB_CUES_START: usize = 113303;

#[test]
fn buffered_time_ranges_gap_then_fill() {
    let file_data = read_test_file("./big_buck_bunny_5s.webm");

    // Buffer clusters 0-3 (0-2s) and clusters 7-9 (3.5-5s), leaving a gap at clusters 4-6 (2-3.5s).
    const FIRST_CHUNK_END: usize = 31913;
    const SECOND_CHUNK_START: usize = 71977;
    let stream = IncrementallyPopulatedStream::create_empty();
    stream.add_chunk_at(0, &file_data[..FIRST_CHUNK_END]);
    stream.add_chunk_at(BBB_CUES_START as u64, &file_data[BBB_CUES_START..]);
    stream.close();
    stream.add_chunk_at(
        SECOND_CHUNK_START as u64,
        &file_data[SECOND_CHUNK_START..BBB_CUES_START],
    );
    let event_loop = ManuallyPumpedEventLoop::create();
    let demuxer = create_demuxer(&stream).unwrap();

    let ranges_gap = wait_for_buffered_ranges(&event_loop, &*demuxer, |ranges| ranges.size() == 2);
    assert_eq!(ranges_gap.size(), 2);
    assert_eq!(ranges_gap[0].start, Duration::zero());
    assert_eq!(ranges_gap[1].start, Duration::from_milliseconds(3500));
    assert!(demuxer.scan_state().reached_end_of_stream);

    // Fill the gap with clusters 4-6.
    stream.add_chunk_at(FIRST_CHUNK_END as u64, &file_data[FIRST_CHUNK_END..SECOND_CHUNK_START]);
    let ranges_filled = wait_for_buffered_ranges(&event_loop, &*demuxer, |ranges| ranges.size() == 1);
    assert_eq!(ranges_filled.size(), 1);
    assert_eq!(ranges_filled[0].start, Duration::zero());
    assert_eq!(ranges_filled[0].end, Duration::from_nanoseconds(4999666666));
    assert!(demuxer.scan_state().reached_end_of_stream);
}

#[test]
fn buffered_time_ranges_after_a_gap_appear_once_the_cues_arrive() {
    // Clusters 0 to 3, and a part of the file from cluster 7 on that grows until it has the cues.
    const FIRST_CHUNK_END: usize = 31913;
    const SECOND_CHUNK_START: usize = 71977;
    const SECOND_CHUNK_MIDDLE: usize = 100000;

    let file_data = read_test_file("./big_buck_bunny_5s.webm");
    let stream = IncrementallyPopulatedStream::create_empty();
    stream.set_expected_size(file_data.len() as u64);
    stream.add_chunk_at(0, &file_data[..FIRST_CHUNK_END]);
    stream.add_chunk_at(
        SECOND_CHUNK_START as u64,
        &file_data[SECOND_CHUNK_START..SECOND_CHUNK_MIDDLE],
    );
    let mut reader = reader_from_stream(&stream).unwrap();
    let mut scan_cursor = stream.create_cursor();
    scan_cursor.set_is_blocking(false);

    let mut scan = |second_chunk_end: usize| {
        let byte_ranges = [
            ByteRange {
                start: 0,
                end: FIRST_CHUNK_END,
            },
            ByteRange {
                start: SECOND_CHUNK_START,
                end: second_chunk_end,
            },
        ];
        let scans = reader.buffered_time_ranges_by_track(&mut *scan_cursor, &byte_ranges);
        DemuxerScanState::create_from_track_scans(scans, reader.duration().unwrap_or(Duration::zero()), false)
            .buffered_ranges()
    };

    // Without the cues, there is no telling where the first cluster after the gap starts.
    assert_eq!(scan(SECOND_CHUNK_MIDDLE).size(), 1);

    stream.add_chunk_at(SECOND_CHUNK_MIDDLE as u64, &file_data[SECOND_CHUNK_MIDDLE..]);
    let ranges = scan(file_data.len());
    assert_eq!(ranges.size(), 2);
    assert_eq!(ranges[1].start, Duration::from_milliseconds(3500));
}

#[test]
fn buffered_time_ranges_reverse_order_chunks() {
    let file_data = read_test_file("./big_buck_bunny_5s.webm");

    // Buffer init + clusters 0-2 (0-1.5s) and clusters 7-9 (3.5-5s), then fill the middle.
    const FIRST_CHUNK_END: usize = 21628;
    const SECOND_CHUNK_START: usize = 71977;
    let stream = IncrementallyPopulatedStream::create_empty();
    stream.add_chunk_at(0, &file_data[..FIRST_CHUNK_END]);
    stream.add_chunk_at(SECOND_CHUNK_START as u64, &file_data[SECOND_CHUNK_START..]);
    stream.close();
    let event_loop = ManuallyPumpedEventLoop::create();
    let demuxer = create_demuxer(&stream).unwrap();

    let ranges_1 = wait_for_buffered_ranges(&event_loop, &*demuxer, |ranges| ranges.size() == 2);
    assert_eq!(ranges_1.size(), 2);
    assert_eq!(ranges_1[0].start, Duration::zero());
    assert_eq!(ranges_1[1].start, Duration::from_milliseconds(3500));

    // Fill the gap with clusters 3-6.
    stream.add_chunk_at(FIRST_CHUNK_END as u64, &file_data[FIRST_CHUNK_END..SECOND_CHUNK_START]);
    let ranges_2 = wait_for_buffered_ranges(&event_loop, &*demuxer, |ranges| ranges.size() == 1);
    assert_eq!(ranges_2.size(), 1);
    assert_eq!(ranges_2[0].start, Duration::zero());
    assert!(ranges_2[0].end > Duration::from_milliseconds(4900));
}

#[test]
fn buffered_time_ranges_cues_only_tail_does_not_reach_end_of_stream() {
    let file_data = read_test_file("./big_buck_bunny_5s.webm");

    // The closing bytes hold only the Cues element, so the last cluster's end time remains unknown.
    let stream = IncrementallyPopulatedStream::create_empty();
    stream.add_chunk_at(0, &file_data[..21628]);
    stream.add_chunk_at(BBB_CUES_START as u64, &file_data[BBB_CUES_START..]);
    stream.close();
    let event_loop = ManuallyPumpedEventLoop::create();
    let demuxer = create_demuxer(&stream).unwrap();

    let _ = wait_for_buffered_ranges(&event_loop, &*demuxer, |ranges| !ranges.is_empty());
    assert!(!demuxer.scan_state().reached_end_of_stream);
}

#[test]
fn buffered_time_ranges_intersect_tracks() {
    // vp9_in_webm.webm contains a VP9 video track (11ms-1011ms) and an Opus audio track (0.5ms-1021.5ms). Both tracks
    // have data from the first cluster, so both start at zero, and since both reach the end of the stream, the video
    // track does not cut off the audio track that runs longer.
    let file_data = read_test_file("./vp9_in_webm.webm");
    let stream = IncrementallyPopulatedStream::create_from_data(&file_data);
    let event_loop = ManuallyPumpedEventLoop::create();
    let demuxer = create_demuxer(&stream).unwrap();

    let _ = wait_for_buffered_ranges(&event_loop, &*demuxer, |ranges| !ranges.is_empty());

    let scan_state = demuxer.scan_state();
    assert!(scan_state.reached_end_of_stream);
    assert_eq!(scan_state.track_buffered_ranges.len(), 2);

    let ranges = scan_state.buffered_ranges();
    assert_eq!(ranges.size(), 1);
    if ranges.is_empty() {
        return;
    }
    assert_eq!(ranges[0].start, Duration::zero());
    assert_eq!(ranges[0].end, Duration::from_microseconds(1021500));
}

#[test]
fn buffered_time_ranges_evicted_start() {
    // Simulate data eviction by scanning buffered ranges with the full file first,
    // then with a byte range whose start is later (as if the beginning was evicted).
    let file_data = read_test_file("./big_buck_bunny_5s.webm");
    let stream = IncrementallyPopulatedStream::create_from_data(&file_data);
    let mut reader = reader_from_stream(&stream).unwrap();
    let mut cursor = stream.create_cursor();

    // Get buffered ranges for the full file.
    let mut byte_ranges = vec![ByteRange {
        start: 0,
        end: file_data.len(),
    }];
    let time_ranges = reader.buffered_time_ranges_by_track(&mut *cursor, &byte_ranges)[0]
        .time_ranges
        .clone();
    assert_eq!(time_ranges.size(), 1);
    assert_eq!(time_ranges[0].start, Duration::zero());
    assert_eq!(time_ranges[0].end, Duration::from_nanoseconds(4999666666));

    // Simulate eviction of the first four clusters.
    byte_ranges[0] = ByteRange {
        start: 31913,
        end: file_data.len(),
    };
    let time_ranges = reader.buffered_time_ranges_by_track(&mut *cursor, &byte_ranges)[0]
        .time_ranges
        .clone();
    assert_eq!(time_ranges.size(), 1);
    assert_eq!(time_ranges[0].start, Duration::from_milliseconds(2000));
    assert_eq!(time_ranges[0].end, Duration::from_nanoseconds(4999666666));
}

#[test]
fn buffered_time_ranges_evicted_start_appended_end() {
    // Simulate data eviction by calling buffered_time_ranges with an early portion of the file,
    // then again with a new range that does not overlap.
    let file_data = read_test_file("./big_buck_bunny_5s.webm");
    let stream = IncrementallyPopulatedStream::create_from_data(&file_data);
    let mut reader = reader_from_stream(&stream).unwrap();
    let mut cursor = stream.create_cursor();

    // Get buffered ranges with only the first two clusters available.
    let mut byte_ranges = vec![ByteRange { start: 0, end: 21628 }];
    let time_ranges = reader.buffered_time_ranges_by_track(&mut *cursor, &byte_ranges)[0]
        .time_ranges
        .clone();
    assert_eq!(time_ranges.size(), 1);
    assert_eq!(time_ranges[0].start, Duration::zero());
    assert_eq!(time_ranges[0].end, Duration::from_nanoseconds(1499666666));

    // Get buffered ranges with only clusters 8 and 9 available.
    byte_ranges[0] = ByteRange {
        start: 91687,
        end: 113303,
    };
    let time_ranges = reader.buffered_time_ranges_by_track(&mut *cursor, &byte_ranges)[0]
        .time_ranges
        .clone();
    assert_eq!(time_ranges.size(), 1);
    assert_eq!(time_ranges[0].start, Duration::from_milliseconds(4000));
    assert_eq!(time_ranges[0].end, Duration::from_nanoseconds(4999666666));

    // Get buffered ranges with a byte range containing no clusters.
    byte_ranges[0] = ByteRange {
        start: 113303,
        end: file_data.len(),
    };
    let time_ranges = reader.buffered_time_ranges_by_track(&mut *cursor, &byte_ranges)[0]
        .time_ranges
        .clone();
    assert_eq!(time_ranges.size(), 0);
}

fn track_entry_of_av1_file(with_color_element: WithColorElement) -> Arc<TrackEntry> {
    let data = make_matroska_with_av1_track(with_color_element, None, 1_000_000, None);
    let stream = IncrementallyPopulatedStream::create_from_data(&data);
    let reader = reader_from_stream(&stream).unwrap();
    reader.track_for_track_number(1).unwrap()
}

#[test]
fn track_entry_parses_its_codec_private_configuration_record() {
    let track_entry = track_entry_of_av1_file(WithColorElement::No);

    assert!(track_entry.parsed_codec().is_some());
    assert_eq!(track_entry.parsed_codec().unwrap().codec_id(), CodecID::AV1);
    assert_eq!(track_entry.parsed_codec().unwrap().av1_parameters().unwrap().level, 8);

    let track = document::track_from_track_entry(&track_entry, true);
    assert_eq!(
        track.video_data().color_metadata.cicp.color_primaries(),
        ColorPrimaries::BT2020
    );
    assert_eq!(
        track.video_data().color_metadata.cicp.transfer_characteristics(),
        TransferCharacteristics::SMPTE2084
    );
}

#[test]
fn color_element_overrides_the_codec_private_configuration_record() {
    let track_entry = track_entry_of_av1_file(WithColorElement::Yes);

    let track = document::track_from_track_entry(&track_entry, true);
    assert_eq!(
        track.video_data().color_metadata.cicp.color_primaries(),
        ColorPrimaries::BT709
    );
    assert_eq!(
        track.video_data().color_metadata.cicp.transfer_characteristics(),
        TransferCharacteristics::BT709
    );
}

#[test]
fn color_element_code_points_wider_than_a_byte_are_reserved_instead_of_truncated() {
    let track_entry = track_entry_of_av1_file(WithColorElement::WithCodePointsWiderThanAByte);

    let color_format = track_entry.video_track().unwrap().color_format;
    assert_eq!(color_format.color_primaries, ColorPrimaries::Reserved);
    assert_eq!(color_format.transfer_characteristics, TransferCharacteristics::Reserved);
    assert_eq!(color_format.matrix_coefficients, MatrixCoefficients::Reserved);

    let track = document::track_from_track_entry(&track_entry, true);
    assert_eq!(
        track.video_data().color_metadata.cicp.color_primaries(),
        ColorPrimaries::BT2020
    );
    assert_eq!(
        track.video_data().color_metadata.cicp.transfer_characteristics(),
        TransferCharacteristics::SMPTE2084
    );
}

#[test]
fn color_element_adds_high_dynamic_range_metadata_to_the_codec_private_colors() {
    let track_entry = track_entry_of_av1_file(WithColorElement::WithOnlyHighDynamicRangeMetadata);

    let track = document::track_from_track_entry(&track_entry, true);
    let color_metadata = &track.video_data().color_metadata;
    assert_eq!(color_metadata.cicp.color_primaries(), ColorPrimaries::BT2020);
    assert_eq!(
        color_metadata.cicp.transfer_characteristics(),
        TransferCharacteristics::SMPTE2084
    );

    assert!(color_metadata.content_light_level_information.is_some());
    let information = color_metadata.content_light_level_information.unwrap();
    assert_eq!(information.maximum_content_light_level, 1005);
    assert_eq!(information.maximum_frame_average_light_level, 315);

    assert!(color_metadata.mastering_display_color_volume.is_some());
    let volume = color_metadata.mastering_display_color_volume.unwrap();
    expect_approximate(volume.red.x, 0.708);
    expect_approximate(volume.green.y, 0.797);
    expect_approximate(volume.blue.x, 0.131);
    expect_approximate(volume.white_point.y, 0.3290);
    expect_approximate(volume.maximum_luminance, 1000.0);
    expect_approximate(volume.minimum_luminance, 0.005);
}

#[test]
fn mastering_metadata_with_a_non_finite_value_is_left_out() {
    let track_entry = track_entry_of_av1_file(WithColorElement::WithInfiniteMasteringLuminance);

    let track = document::track_from_track_entry(&track_entry, true);
    let color_metadata = &track.video_data().color_metadata;
    assert!(color_metadata.mastering_display_color_volume.is_none());
    assert!(color_metadata.content_light_level_information.is_some());
}

#[test]
fn mastering_metadata_missing_its_chromaticities_or_out_of_their_range_is_left_out() {
    for with_color_element in [
        WithColorElement::WithOnlyMasteringLuminances,
        WithColorElement::WithOutOfRangeMasteringChromaticity,
    ] {
        let track_entry = track_entry_of_av1_file(with_color_element);

        let track = document::track_from_track_entry(&track_entry, true);
        let color_metadata = &track.video_data().color_metadata;
        assert!(color_metadata.mastering_display_color_volume.is_none());
        assert!(color_metadata.content_light_level_information.is_some());
    }
}

#[test]
fn mastering_metadata_with_a_float_of_an_invalid_size_is_left_out() {
    let track_entry = track_entry_of_av1_file(WithColorElement::WithTwoByteMasteringLuminance);

    let track = document::track_from_track_entry(&track_entry, true);
    let color_metadata = &track.video_data().color_metadata;
    assert!(color_metadata.mastering_display_color_volume.is_none());
    assert!(color_metadata.content_light_level_information.is_some());
}

#[test]
fn light_level_integer_too_large_to_read_is_skipped() {
    let track_entry = track_entry_of_av1_file(WithColorElement::WithNineByteMaximumContentLightLevel);

    let track = document::track_from_track_entry(&track_entry, true);
    let color_metadata = &track.video_data().color_metadata;
    assert!(color_metadata.mastering_display_color_volume.is_some());
    assert!(color_metadata.content_light_level_information.is_some());
    if let Some(information) = color_metadata.content_light_level_information {
        assert_eq!(information.maximum_content_light_level, 0);
        assert_eq!(information.maximum_frame_average_light_level, 315);
    }
}

// HDR10+ with one processing window whose brightest component is 364.1 cd/m².
const HDR10_PLUS_T35_MESSAGE: [u8; 25] = [
    0xb5, 0x00, 0x3c, 0x00, 0x01, 0x04, 0x01, 0x40, 0x00, 0x0c, 0x80, 0x0a, 0x1c, 0x0e, 0x39, 0x02, 0x14, 0x01, 0x0a,
    0x04, 0x08, 0x01, 0x90, 0x00, 0x00,
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum BlockAdditionsDefect {
    None,
    OversizedBlockAddID,
    OversizedBlockAdditional,
    BlockAdditionalOverrunningItsParents,
}

fn append_block_group_with_hdr10_plus(data: &mut Vec<u8>, timestamp: i16, defect: BlockAdditionsDefect) {
    let block_group = begin_ebml_master(data, BLOCK_GROUP_ID);
    // Track 1, the timestamp, no flags, and a temporal delimiter OBU as the frame.
    let block = [0x81, (timestamp >> 8) as u8, (timestamp & 0xff) as u8, 0x00, 0x12, 0x00];
    append_ebml_binary(data, BLOCK_ID, &block);
    if defect == BlockAdditionsDefect::BlockAdditionalOverrunningItsParents {
        // A two-byte BlockMore holding a BlockAdditional that claims the next 16 bytes.
        append_ebml_id(data, BLOCK_ADDITIONS_ID);
        append_ebml_size(data, 4, 1);
        data.extend_from_slice(&[0xa6, 0x82, 0xa5, 0x90]);
        finish_ebml_master(data, block_group);
        return;
    }
    let block_additions = begin_ebml_master(data, BLOCK_ADDITIONS_ID);
    let block_more = begin_ebml_master(data, BLOCK_MORE_ID);
    if defect == BlockAdditionsDefect::OversizedBlockAddID {
        append_ebml_id(data, BLOCK_ADD_ID_ID);
        append_ebml_size(data, 9, 1);
        data.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0, 0, 4]);
    } else {
        append_ebml_uint(data, BLOCK_ADD_ID_ID, 4, 0);
    }
    if defect == BlockAdditionsDefect::OversizedBlockAdditional {
        // The message still reads as HDR10+ with the padding after it.
        let mut message = HDR10_PLUS_T35_MESSAGE.to_vec();
        while message.len() <= HDR10_PLUS_MAXIMUM_T35_MESSAGE_SIZE {
            message.push(0);
        }
        append_ebml_id(data, BLOCK_ADDITIONAL_ID);
        append_ebml_size(data, message.len() as u64, 2);
        data.extend_from_slice(&message);
    } else {
        append_ebml_binary(data, BLOCK_ADDITIONAL_ID, &HDR10_PLUS_T35_MESSAGE);
    }
    finish_ebml_master(data, block_more);
    finish_ebml_master(data, block_additions);
    finish_ebml_master(data, block_group);
}

#[test]
fn malformed_block_additions_are_skipped_without_losing_their_block() {
    let data = make_matroska_with_av1_track(
        WithColorElement::No,
        Some(&|data: &mut Vec<u8>| {
            append_block_group_with_hdr10_plus(data, 0, BlockAdditionsDefect::OversizedBlockAddID);
            append_block_group_with_hdr10_plus(data, 33, BlockAdditionsDefect::None);
        }),
        1_000_000,
        None,
    );
    let stream = IncrementallyPopulatedStream::create_from_data(&data);
    let reader = reader_from_stream(&stream).unwrap();
    let mut cursor = stream.create_cursor();
    let mut iterator = reader.create_sample_iterator(Some(1)).unwrap();

    let first_block = iterator.next_block(&mut *cursor).unwrap();
    assert_eq!(first_block.timestamp().unwrap().to_milliseconds(), 0);
    assert!(first_block.maximum_scene_luminance().is_none());

    let second_block = iterator.next_block(&mut *cursor).unwrap();
    assert_eq!(second_block.timestamp().unwrap().to_milliseconds(), 33);
    assert!(second_block.maximum_scene_luminance().is_some());
    if let Some(luminance) = second_block.maximum_scene_luminance() {
        expect_approximate_with_error(f64::from(luminance), 364.1, 0.01);
    }
}

#[test]
fn block_additional_too_large_to_be_hdr10_plus_is_skipped() {
    let data = make_matroska_with_av1_track(
        WithColorElement::No,
        Some(&|data: &mut Vec<u8>| {
            append_block_group_with_hdr10_plus(data, 0, BlockAdditionsDefect::OversizedBlockAdditional);
            append_block_group_with_hdr10_plus(data, 33, BlockAdditionsDefect::None);
        }),
        1_000_000,
        None,
    );
    let stream = IncrementallyPopulatedStream::create_from_data(&data);
    let reader = reader_from_stream(&stream).unwrap();
    let mut cursor = stream.create_cursor();
    let mut iterator = reader.create_sample_iterator(Some(1)).unwrap();

    let first_block = iterator.next_block(&mut *cursor).unwrap();
    assert!(first_block.maximum_scene_luminance().is_none());
    let second_block = iterator.next_block(&mut *cursor).unwrap();
    assert!(second_block.maximum_scene_luminance().is_some());
}

#[test]
fn block_additional_overrunning_its_parents_is_skipped_without_reading_into_the_next_block() {
    let data = make_matroska_with_av1_track(
        WithColorElement::No,
        Some(&|data: &mut Vec<u8>| {
            append_block_group_with_hdr10_plus(data, 0, BlockAdditionsDefect::BlockAdditionalOverrunningItsParents);
            append_block_group_with_hdr10_plus(data, 33, BlockAdditionsDefect::None);
        }),
        1_000_000,
        None,
    );
    let stream = IncrementallyPopulatedStream::create_from_data(&data);
    let reader = reader_from_stream(&stream).unwrap();
    let mut cursor = stream.create_cursor();
    let mut iterator = reader.create_sample_iterator(Some(1)).unwrap();

    let first_block = iterator.next_block(&mut *cursor).unwrap();
    assert_eq!(first_block.timestamp().unwrap().to_milliseconds(), 0);
    assert!(first_block.maximum_scene_luminance().is_none());

    let second_block_or_error = iterator.next_block(&mut *cursor);
    assert!(second_block_or_error.is_ok());
    let Ok(second_block) = second_block_or_error else {
        return;
    };
    assert_eq!(second_block.timestamp().unwrap().to_milliseconds(), 33);
    assert!(second_block.maximum_scene_luminance().is_some());
}

#[test]
fn block_group_without_a_block_is_corrupted() {
    let mut data = Vec::new();
    let block_group = begin_ebml_master(&mut data, BLOCK_GROUP_ID);
    append_ebml_uint(&mut data, BLOCK_DURATION_ID, 33, 0);
    finish_ebml_master(&mut data, block_group);

    let contexts = TrackBlockContexts::new();
    let result = with_streamer_from_bytes(&data, |streamer| {
        assert_eq!(streamer.read_element_id().unwrap(), BLOCK_GROUP_ID);
        Reader::parse_block_group(streamer, Duration::zero(), 1_000_000, &contexts)
    });
    assert_eq!(
        result.err().map(|error| error.category()),
        Some(DecoderErrorCategory::Corrupted)
    );
}

#[test]
fn simple_block_extending_past_the_representable_size_is_corrupted() {
    // A SimpleBlock placed as high as a cursor can be seeked, whose declared size reaches past that.
    let stream = IncrementallyPopulatedStream::create_empty();
    stream.set_expected_size(u64::MAX);
    let block_position = i64::MAX as u64 - 8;
    let simple_block = [0x88u8, 0x81, 0x00, 0x00, 0x80, 0x11, 0x22, 0x33];
    stream.add_chunk_at(block_position, &simple_block);

    let mut cursor = stream.create_cursor();
    cursor.set_is_blocking(false);
    let mut streamer = Streamer::new(&mut *cursor);
    streamer.seek_to_position(block_position as usize).unwrap();

    let contexts = TrackBlockContexts::new();
    let result = Reader::parse_simple_block(&mut streamer, Duration::zero(), 1_000_000, &contexts);
    assert!(result.is_err());
    assert_eq!(result.err().unwrap().category(), DecoderErrorCategory::Corrupted);

    // Nothing in the stream lies past what a cursor can address.
    assert!(streamer.seek_to_position((u64::MAX - 8) as usize).is_err());
}

#[test]
fn unknown_track_type_values_are_invalid() {
    assert_eq!(TrackEntry::track_type_from_element_value(33), TrackType::Metadata);
    assert_eq!(TrackEntry::track_type_from_element_value(5), TrackType::Invalid);
    assert_eq!(TrackEntry::track_type_from_element_value(u64::MAX), TrackType::Invalid);

    // Every value the element can carry maps to a track type without trapping.
    assert_eq!(
        document::track_type_from_matroska_track_type(TrackType::Metadata),
        MediaTrackType::Subtitles
    );
    assert_eq!(
        document::track_type_from_matroska_track_type(TrackType::Control),
        MediaTrackType::Unknown
    );
}

#[test]
fn strings_past_the_metadata_string_limit_are_corrupted() {
    let track_entry = parse_track_entry(&make_track_entry_with_element_of_size(
        TRACK_NAME_ID,
        MAX_METADATA_STRING_SIZE,
    ))
    .unwrap();
    let name = track_entry.name();
    assert_eq!(name.as_bytes().len(), MAX_METADATA_STRING_SIZE);

    let result = parse_track_entry(&make_track_entry_with_element_of_size(
        TRACK_NAME_ID,
        MAX_METADATA_STRING_SIZE + 1,
    ));
    assert!(result.is_err());
    assert_eq!(result.err().unwrap().category(), DecoderErrorCategory::Corrupted);
}

#[test]
fn codec_private_data_past_the_codec_configuration_limit_is_corrupted() {
    let result = parse_track_entry(&make_track_entry_with_element_of_size(
        TRACK_CODEC_PRIVATE_ID,
        MAX_CODEC_CONFIGURATION_SIZE + 1,
    ));
    assert!(result.is_err());
    assert_eq!(result.err().unwrap().category(), DecoderErrorCategory::Corrupted);
}

fn append_simple_block(data: &mut Vec<u8>, timestamp: i16) {
    // Track 1, the timestamp, the keyframe flag, and a temporal delimiter OBU as the frame.
    let block = [0x81, (timestamp >> 8) as u8, (timestamp & 0xff) as u8, 0x80, 0x12, 0x00];
    append_ebml_binary(data, SIMPLE_BLOCK_ID, &block);
}

#[test]
fn block_timestamps_saturate_when_the_timestamp_scale_overflows_them() {
    let append_cluster_contents = |data: &mut Vec<u8>| {
        append_simple_block(data, i16::MIN);
        append_simple_block(data, 4);
    };
    let data = make_matroska_with_av1_track(WithColorElement::No, Some(&append_cluster_contents), 1u64 << 62, None);
    let stream = IncrementallyPopulatedStream::create_from_data(&data);
    let reader = reader_from_stream(&stream).unwrap();
    let mut cursor = stream.create_cursor();
    let mut iterator = reader.create_sample_iterator(Some(1)).unwrap();

    let first_block = iterator.next_block(&mut *cursor).unwrap();
    assert_eq!(first_block.timestamp().unwrap(), Duration::from_nanoseconds(i64::MIN));
    let second_block = iterator.next_block(&mut *cursor).unwrap();
    assert_eq!(second_block.timestamp().unwrap(), Duration::from_nanoseconds(i64::MAX));
}

#[test]
fn cluster_timestamps_saturate_when_the_timestamp_scale_overflows_them() {
    let mut data = Vec::new();
    let cluster = begin_ebml_master(&mut data, CLUSTER_ELEMENT_ID);
    append_ebml_uint(&mut data, TIMESTAMP_ID, 4, 0);
    finish_ebml_master(&mut data, cluster);

    let cluster = with_streamer_from_bytes(&data, |streamer| {
        assert_eq!(streamer.read_element_id().unwrap(), CLUSTER_ELEMENT_ID);
        Reader::parse_cluster_element(streamer, 1u64 << 62)
    })
    .unwrap();
    assert_eq!(cluster.timestamp(), Duration::from_nanoseconds(i64::MAX));
}

#[test]
fn cue_point_timestamps_saturate_when_the_timestamp_scale_overflows_them() {
    let mut data = Vec::new();
    let cue_point = begin_ebml_master(&mut data, CUE_POINT_ID);
    append_ebml_uint(&mut data, CUE_TIME_ID, 4, 0);
    let cue_track_positions = begin_ebml_master(&mut data, CUE_TRACK_POSITIONS_ID);
    append_ebml_uint(&mut data, CUE_TRACK_ID, 1, 0);
    append_ebml_uint(&mut data, CUE_CLUSTER_POSITION_ID, 0, 0);
    finish_ebml_master(&mut data, cue_track_positions);
    finish_ebml_master(&mut data, cue_point);

    let cue_point = with_streamer_from_bytes(&data, |streamer| {
        assert_eq!(streamer.read_element_id().unwrap(), CUE_POINT_ID);
        parse_cue_point(streamer, 1u64 << 62, &InsertionOrderedMap::default())
    })
    .unwrap();
    assert_eq!(cue_point.timestamp(), Duration::from_nanoseconds(i64::MAX));
}

#[test]
fn segment_duration_is_truncated_to_nanoseconds_and_ignored_when_nan() {
    let parse_duration = |duration: f64| {
        let data = make_matroska_with_av1_track(WithColorElement::No, None, 1_000_000, Some(duration));
        let stream = IncrementallyPopulatedStream::create_from_data(&data);
        let reader = reader_from_stream(&stream).unwrap();
        reader.duration()
    };

    assert_eq!(parse_duration(1.0000019), Some(Duration::from_nanoseconds(1_000_001)));
    assert_eq!(parse_duration(-1.0000019), Some(Duration::from_nanoseconds(-1_000_001)));
    assert_eq!(parse_duration(1e300), Some(Duration::from_nanoseconds(i64::MAX)));
    assert_eq!(parse_duration(-1e300), Some(Duration::from_nanoseconds(i64::MIN)));
    assert!(parse_duration(f64::NAN).is_none());
}

struct TestTrack {
    number: u64,
    track_type: u64,
    codec_id: &'static str,
    default_duration: Option<u64>,
}

// A 20ms Opus packet: a CELT fullband 20ms frame configuration with one frame.
const OPUS_PACKET_OF_20_MILLISECONDS: [u8; 3] = [0xf8, 0xff, 0xfe];

fn make_matroska_with_tracks(tracks: &[TestTrack], append_cluster_contents: ClusterContentsAppender<'_>) -> Vec<u8> {
    let mut data = Vec::new();
    let ebml_header = begin_ebml_master(&mut data, EBML_MASTER_ELEMENT_ID);
    append_ebml_string(&mut data, DOCTYPE_ELEMENT_ID, "webm");
    append_ebml_uint(&mut data, DOCTYPE_VERSION_ELEMENT_ID, 4, 0);
    finish_ebml_master(&mut data, ebml_header);

    let segment = begin_ebml_master(&mut data, SEGMENT_ELEMENT_ID);
    let info = begin_ebml_master(&mut data, SEGMENT_INFORMATION_ELEMENT_ID);
    append_ebml_uint(&mut data, TIMESTAMP_SCALE_ID, 1000000, 0);
    finish_ebml_master(&mut data, info);

    let tracks_element = begin_ebml_master(&mut data, TRACK_ELEMENT_ID);
    for track in tracks {
        let track_entry = begin_ebml_master(&mut data, TRACK_ENTRY_ID);
        append_ebml_uint(&mut data, TRACK_NUMBER_ID, track.number, 0);
        append_ebml_uint(&mut data, TRACK_UID_ID, track.number, 0);
        append_ebml_uint(&mut data, TRACK_TYPE_ID, track.track_type, 0);
        append_ebml_string(&mut data, TRACK_CODEC_ID, track.codec_id);
        if let Some(default_duration) = track.default_duration {
            append_ebml_uint(&mut data, TRACK_DEFAULT_DURATION_ID, default_duration, 0);
        }
        if track.track_type == 1 {
            let video = begin_ebml_master(&mut data, TRACK_VIDEO_ID);
            append_ebml_uint(&mut data, PIXEL_WIDTH_ID, 16, 0);
            append_ebml_uint(&mut data, PIXEL_HEIGHT_ID, 16, 0);
            finish_ebml_master(&mut data, video);
        }
        finish_ebml_master(&mut data, track_entry);
    }
    finish_ebml_master(&mut data, tracks_element);

    let cluster = begin_ebml_master(&mut data, CLUSTER_ELEMENT_ID);
    append_ebml_uint(&mut data, TIMESTAMP_ID, 0, 0);
    append_cluster_contents(&mut data);
    finish_ebml_master(&mut data, cluster);
    finish_ebml_master(&mut data, segment);
    data
}

fn append_simple_block_of_track(data: &mut Vec<u8>, track_number: u8, timestamp: i16, frame: &[u8]) {
    let mut block = vec![
        0x80 | track_number,
        (timestamp >> 8) as u8,
        (timestamp & 0xff) as u8,
        0x80,
    ];
    block.extend_from_slice(frame);
    append_ebml_binary(data, SIMPLE_BLOCK_ID, &block);
}

#[test]
fn buffered_audio_uses_the_corrected_block_timestamp() {
    for timestamp in [2, 3] {
        let track = TestTrack {
            number: 1,
            track_type: 2,
            codec_id: "A_OPUS",
            default_duration: None,
        };
        let data = make_matroska_with_tracks(&[track], &|data| {
            let packet = [0xe0, 0xff, 0xfe]; // 2.5 ms of Opus
            append_simple_block_of_track(data, 1, 0, &packet);
            append_simple_block_of_track(data, 1, timestamp, &packet);
        });
        let stream = IncrementallyPopulatedStream::create_from_data(&data);
        let mut reader = reader_from_stream(&stream).unwrap();
        let mut cursor = stream.create_cursor();
        for end in [data.len() - 1, data.len()] {
            let scans = reader.buffered_time_ranges_by_track(&mut *cursor, &[ByteRange { start: 0, end }]);
            let expected = if end == data.len() { 5000 } else { 2500 };
            assert_eq!(scans[0].time_ranges[0].end, Duration::from_microseconds(expected));
        }
    }
}

#[test]
fn audio_timestamps_are_corrected_only_within_one_track_tick() {
    let ns = Duration::from_nanoseconds;
    for (scale, tick) in [(0.5, 500_000), (1.0, 1_000_000), (2.0, 2_000_000)] {
        for delta in [-tick, -tick + 1, tick - 1, tick] {
            let mut entry = TrackEntry::default();
            entry.set_track_type(TrackType::Audio);
            entry.set_timestamp_scale(scale);
            let mut reader = BlockFrameReader::new(Arc::new(entry), Duration::from_milliseconds(1));
            let mut cursor = ReadonlyBytesCursor::new(&[0]);
            let mut streamer = Streamer::new(&mut cursor);
            let mut block = Block::default();
            block.set_data(0, 1);
            block.set_timestamp(Duration::zero());
            let timestamp = ns(20_000_000);
            let expected = timestamp - ns(delta);
            block.set_duration(expected);
            reader.read_frames(&mut streamer, &block).unwrap();
            block.set_timestamp(timestamp);
            let frames = reader.read_frames(&mut streamer, &block).unwrap();
            let corrected = if delta.abs() < tick { expected } else { timestamp };
            assert_eq!(frames[0].presentation_timestamp(), corrected);
        }
    }
}

#[test]
fn unlaced_packets_prefer_the_block_duration_then_the_default_duration() {
    let append_cluster_contents = |data: &mut Vec<u8>| {
        append_simple_block_of_track(data, 1, 0, &OPUS_PACKET_OF_20_MILLISECONDS);
        let group = begin_ebml_master(data, BLOCK_GROUP_ID);
        append_ebml_binary(data, BLOCK_ID, &[0x81, 0, 10, 0, 0xf8, 0xff, 0xfe]);
        append_ebml_uint(data, BLOCK_DURATION_ID, 12, 0);
        finish_ebml_master(data, group);
    };
    let opus_track_with_default_duration = TestTrack {
        number: 1,
        track_type: 2,
        codec_id: "A_OPUS",
        default_duration: Some(10_000_000),
    };
    let data = make_matroska_with_tracks(&[opus_track_with_default_duration], &append_cluster_contents);
    let stream = IncrementallyPopulatedStream::create_from_data(&data);
    let reader = reader_from_stream(&stream).unwrap();
    let mut cursor = stream.create_cursor();
    let mut iterator = reader.create_sample_iterator(Some(1)).unwrap();

    let block = iterator.next_block(&mut *cursor).unwrap();
    assert_eq!(block.duration(), None);
    let mut frame_reader = BlockFrameReader::new(
        reader.track_for_track_number(1).unwrap(),
        iterator.timestamp_precision(),
    );
    let frames = frame_reader
        .read_frames(&mut Streamer::new(&mut *cursor), &block)
        .unwrap();
    assert_eq!(frames[0].duration(), Duration::from_milliseconds(10));

    let block = iterator.next_block(&mut *cursor).unwrap();
    assert_eq!(block.duration(), Some(Duration::from_milliseconds(12)));
    let frames = frame_reader
        .read_frames(&mut Streamer::new(&mut *cursor), &block)
        .unwrap();
    assert_eq!(frames[0].duration(), Duration::from_milliseconds(12));
}

// The parameter sets of an AVCDecoderConfigurationRecord, with the size of the lengths before NAL units.
fn parameter_sets_and_length_size_of_avc_configuration_record(record: &[u8]) -> (Vec<&[u8]>, usize) {
    let length_size = usize::from(record[4] & 0b11) + 1;
    let mut parameter_sets = Vec::new();
    let mut position = 5;
    for count_mask in [0b1_1111u8, 0xff] {
        let count = record[position] & count_mask;
        position += 1;
        for _ in 0..count {
            let size = usize::from(u16::from_be_bytes([record[position], record[position + 1]]));
            parameter_sets.push(&record[position + 2..position + 2 + size]);
            position += 2 + size;
        }
    }
    (parameter_sets, length_size)
}

fn annex_b_frame_from_length_prefixed(parameter_sets: &[&[u8]], frame: &[u8], length_size: usize) -> Vec<u8> {
    let mut annex_b_frame = Vec::new();
    for parameter_set in parameter_sets {
        annex_b_frame.extend_from_slice(&[0, 0, 0, 1]);
        annex_b_frame.extend_from_slice(parameter_set);
    }
    let mut position = 0;
    while position < frame.len() {
        let size = frame[position..position + length_size]
            .iter()
            .fold(0usize, |size, &byte| (size << 8) | usize::from(byte));
        annex_b_frame.extend_from_slice(&[0, 0, 0, 1]);
        annex_b_frame.extend_from_slice(&frame[position + length_size..position + length_size + size]);
        position += length_size + size;
    }
    annex_b_frame
}

#[test]
fn avc_frames_in_the_format_of_annex_b_without_a_configuration_record_are_handed_out_unchanged() {
    let original_data = read_test_file("./avc_in_matroska.mkv");
    let original_stream = IncrementallyPopulatedStream::create_from_data(&original_data);
    let original_reader = reader_from_stream(&original_stream).unwrap();
    let configuration_record = original_reader
        .track_for_track_number(1)
        .unwrap()
        .codec_private_data()
        .to_vec();
    let (parameter_sets, length_size) =
        parameter_sets_and_length_size_of_avc_configuration_record(&configuration_record);

    let mut original_cursor = original_stream.create_cursor();
    let mut iterator = original_reader.create_sample_iterator(Some(1)).unwrap();
    let mut frame_reader = BlockFrameReader::new(
        original_reader.track_for_track_number(1).unwrap(),
        iterator.timestamp_precision(),
    );
    let mut annex_b_frames = Vec::new();
    for _ in 0..2 {
        let block = iterator.next_block(&mut *original_cursor).unwrap();
        let is_keyframe = block.only_keyframes();
        let frames = frame_reader
            .read_frames(&mut Streamer::new(&mut *original_cursor), &block)
            .unwrap();
        let in_band_parameter_sets = if is_keyframe { parameter_sets.as_slice() } else { &[] };
        let annex_b_frame = annex_b_frame_from_length_prefixed(in_band_parameter_sets, frames[0].data(), length_size);
        annex_b_frames.push((is_keyframe, annex_b_frame));
    }
    assert!(annex_b_frames[0].0);
    assert!(!annex_b_frames[1].0);

    let append_cluster_contents = |data: &mut Vec<u8>| {
        for (index, (is_keyframe, frame)) in annex_b_frames.iter().enumerate() {
            let mut block = vec![0x81, 0, (index * 40) as u8, if *is_keyframe { 0x80 } else { 0x00 }];
            block.extend_from_slice(frame);
            append_ebml_id(data, SIMPLE_BLOCK_ID);
            append_ebml_size(data, block.len() as u64, 4);
            data.extend_from_slice(&block);
        }
    };
    let avc_track_without_a_configuration_record = TestTrack {
        number: 1,
        track_type: 1,
        codec_id: "V_MPEG4/ISO/AVC",
        default_duration: Some(40_000_000),
    };
    let data = make_matroska_with_tracks(&[avc_track_without_a_configuration_record], &append_cluster_contents);
    let stream = IncrementallyPopulatedStream::create_from_data(&data);
    let demuxer = create_demuxer(&stream).unwrap();
    let track = demuxer
        .get_preferred_track_for_type(MediaTrackType::Video)
        .unwrap()
        .unwrap();
    let mut context = demuxer.create_context_for_track(&track).unwrap();

    let keyframe = context.get_next_sample_for_track().unwrap();
    assert_eq!(*keyframe.data(), *annex_b_frames[0].1);
    assert_eq!(keyframe.new_codec_configuration(), Some(&[][..]));

    let inter_frame = context.get_next_sample_for_track().unwrap();
    assert_eq!(*inter_frame.data(), *annex_b_frames[1].1);
    assert!(inter_frame.new_codec_configuration().is_none());
}

#[test]
fn laced_opus_packets_advance_by_their_own_duration() {
    let stream = IncrementallyPopulatedStream::create_from_data(&read_test_file("./test-webm-xiph-lacing.mka"));
    let demuxer = create_demuxer(&stream).unwrap();
    let track = demuxer
        .get_preferred_track_for_type(MediaTrackType::Audio)
        .unwrap()
        .unwrap();
    let mut context = demuxer.create_context_for_track(&track).unwrap();
    let first = context.get_next_sample_for_track().unwrap();
    let duration = Duration::from_milliseconds(20);
    assert_eq!(first.duration(), duration);
    let mut expected = first.presentation_timestamp() + duration;
    const PACKETS_IN_FIRST_BLOCK: usize = 8;
    for _ in 1..PACKETS_IN_FIRST_BLOCK {
        let packet = context.get_next_sample_for_track().unwrap();
        assert_eq!(packet.presentation_timestamp(), expected);
        assert_eq!(packet.duration(), duration);
        expected += duration;
    }
    assert!(context.get_next_sample_for_track().unwrap().presentation_timestamp() > expected);
}

#[test]
fn variable_duration_laces_are_timed_by_packet_in_all_three_encodings() {
    for (flags, header) in [(0x82, &[1u8, 1][..]), (0x84, &[1][..]), (0x86, &[1, 0x81][..])] {
        let track = TestTrack {
            number: 1,
            track_type: 2,
            codec_id: "A_OPUS",
            default_duration: Some(40_000_000),
        };
        let bytes = make_matroska_with_tracks(&[track], &|data| {
            let mut block = vec![0x81, 0, 0, flags];
            block.extend_from_slice(header);
            block.extend_from_slice(&[0xf0, 0xf8]); // 10 ms, then 20 ms
            append_ebml_binary(data, SIMPLE_BLOCK_ID, &block);
        });
        let stream = IncrementallyPopulatedStream::create_from_data(&bytes);
        let mut reader = reader_from_stream(&stream).unwrap();
        let mut iterator = reader.create_sample_iterator(Some(1)).unwrap();
        let block = iterator.next_block(&mut *stream.create_cursor()).unwrap();
        assert_eq!(block.duration(), None);
        let mut frame_reader = BlockFrameReader::new(
            reader.track_for_track_number(1).unwrap(),
            iterator.timestamp_precision(),
        );
        let frames = frame_reader
            .read_frames(&mut Streamer::new(&mut *stream.create_cursor()), &block)
            .unwrap();
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0].duration(), Duration::from_milliseconds(10));
        assert_eq!(frames[1].presentation_timestamp(), Duration::from_milliseconds(10));
        assert_eq!(frames[1].duration(), Duration::from_milliseconds(20));

        let scans = reader.buffered_time_ranges_by_track(
            &mut *stream.create_cursor(),
            &[ByteRange {
                start: 0,
                end: bytes.len(),
            }],
        );
        assert_eq!(scans[0].time_ranges[0].end, Duration::from_milliseconds(30));
    }
}
