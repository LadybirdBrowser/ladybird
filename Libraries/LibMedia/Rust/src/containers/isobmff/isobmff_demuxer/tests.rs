/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::ISOBMFFDemuxer;
use crate::codec_id::CodecID;
use crate::codec_parameters::ParsedCodec;
use crate::color::coding_independent_code_points::{
    CodingIndependentCodePoints, ColorPrimaries, MatrixCoefficients, TransferCharacteristics,
};
use crate::color::color_metadata::{ContentLightLevelInformation, MasteringDisplayColorVolume};
use crate::containers::isobmff::boxes::{
    Movie, SAMPLE_IS_NON_SYNC_SAMPLE, TrackFragmentContext, TrackFragmentContexts, TrackFragmentSampleDefaults,
    track_from_track_entry,
};
use crate::containers::isobmff::fragment_sample_iterator::FragmentSampleIterator;
use crate::containers::isobmff::reader::{IsTopLevel, Reader};
use crate::containers::isobmff::sample_iterator::{SampleIterator, SampleTableIterator};
use crate::containers::isobmff::streamer::Streamer;
use crate::decoder_error::{DecoderErrorCategory, DecoderErrorOr};
use crate::demuxer::{Demuxer, DemuxerSeekOptions, DemuxerSeekResult, DemuxerTrackReader};
use crate::incrementally_populated_stream::IncrementallyPopulatedStream;
use crate::limits::{MAX_CODEC_CONFIGURATION_SIZE, MAX_METADATA_STRING_SIZE};
use crate::media_stream::{Availability, MediaStream, MediaStreamCursor, ReadBlocked};
use crate::readonly_bytes_cursor::ReadonlyBytesCursor;
use crate::seek_mode::SeekMode;
use crate::test_support::{hexadecimal, read_test_file};
use crate::track::Track;
use crate::track_type::TrackType;
use ak::time::{Duration, MonotonicTime};
use libcore_rust::test_support::{ManuallyPumpedEventLoop, TEST_TIME_LIMIT};
use std::ops::ControlFlow;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

type AppendBoxes<'a> = &'a dyn Fn(&mut Vec<u8>);

struct BoxMarker {
    start: usize,
}

fn append_u16(bytes: &mut Vec<u8>, value: u16) {
    bytes.push((value >> 8) as u8);
    bytes.push(value as u8);
}

fn append_u32(bytes: &mut Vec<u8>, value: u32) {
    bytes.extend_from_slice(&value.to_be_bytes());
}

fn append_u64(bytes: &mut Vec<u8>, value: u64) {
    bytes.extend_from_slice(&value.to_be_bytes());
}

fn patch_u32(bytes: &mut [u8], position: usize, value: u32) {
    assert!(position + size_of::<u32>() <= bytes.len());
    bytes[position..position + 4].copy_from_slice(&value.to_be_bytes());
}

fn append_four_cc(bytes: &mut Vec<u8>, r#type: &[u8; 4]) {
    bytes.extend_from_slice(r#type);
}

fn begin_box(bytes: &mut Vec<u8>, r#type: &[u8; 4]) -> BoxMarker {
    let start = bytes.len();
    append_u32(bytes, 0);
    append_four_cc(bytes, r#type);
    BoxMarker { start }
}

fn finish_box(bytes: &mut [u8], r#box: BoxMarker) {
    let size = bytes.len() - r#box.start;
    assert!(size <= u32::MAX as usize);
    patch_u32(bytes, r#box.start, size as u32);
}

fn append_full_box_header(bytes: &mut Vec<u8>, version: u8, flags: u32) {
    append_u32(bytes, (u32::from(version) << 24) | flags);
}

fn append_sample_count_box(bytes: &mut Vec<u8>, r#type: &[u8; 4], entry_count: u32) {
    let r#box = begin_box(bytes, r#type);
    append_full_box_header(bytes, 0, 0);
    append_u32(bytes, entry_count);
    finish_box(bytes, r#box);
}

fn append_minimal_track(
    bytes: &mut Vec<u8>,
    overflowing_sample_table_counts: bool,
    nonzero_media_rate_fraction: bool,
    timescale: u32,
) {
    let track = begin_box(bytes, b"trak");

    let track_header = begin_box(bytes, b"tkhd");
    append_full_box_header(bytes, 0, 1);
    append_u64(bytes, 0);
    append_u32(bytes, 1);
    finish_box(bytes, track_header);

    if nonzero_media_rate_fraction {
        let edit = begin_box(bytes, b"edts");
        let edit_list = begin_box(bytes, b"elst");
        append_full_box_header(bytes, 0, 0);
        append_u32(bytes, 1);
        append_u32(bytes, 0);
        append_u32(bytes, 0);
        append_u16(bytes, 1);
        append_u16(bytes, 1);
        finish_box(bytes, edit_list);
        finish_box(bytes, edit);
    }

    let media = begin_box(bytes, b"mdia");

    let media_header = begin_box(bytes, b"mdhd");
    append_full_box_header(bytes, 0, 0);
    append_u64(bytes, 0);
    append_u32(bytes, timescale);
    append_u32(bytes, 0);
    append_u16(bytes, 0);
    finish_box(bytes, media_header);

    let handler = begin_box(bytes, b"hdlr");
    append_full_box_header(bytes, 0, 0);
    append_u32(bytes, 0);
    append_four_cc(bytes, b"vide");
    append_u32(bytes, 0);
    append_u32(bytes, 0);
    append_u32(bytes, 0);
    bytes.push(0);
    finish_box(bytes, handler);

    let media_information = begin_box(bytes, b"minf");
    let sample_table = begin_box(bytes, b"stbl");

    let sample_description = begin_box(bytes, b"stsd");
    append_full_box_header(bytes, 0, 0);
    append_u32(bytes, 0);
    finish_box(bytes, sample_description);

    append_sample_count_box(
        bytes,
        b"stts",
        if overflowing_sample_table_counts { u32::MAX } else { 0 },
    );
    append_sample_count_box(bytes, b"stsc", if overflowing_sample_table_counts { 1 } else { 0 });
    append_sample_count_box(bytes, b"stco", 0);

    finish_box(bytes, sample_table);
    finish_box(bytes, media_information);
    finish_box(bytes, media);
    finish_box(bytes, track);
}

fn append_movie_extends_box(bytes: &mut Vec<u8>) {
    let movie_extends = begin_box(bytes, b"mvex");
    let track_extends = begin_box(bytes, b"trex");
    append_full_box_header(bytes, 0, 0);
    append_u32(bytes, 1);
    append_u32(bytes, 1);
    append_u32(bytes, 1);
    append_u32(bytes, 1);
    append_u32(bytes, 0);
    finish_box(bytes, track_extends);
    finish_box(bytes, movie_extends);
}

fn append_movie_box(
    bytes: &mut Vec<u8>,
    overflowing_sample_table_counts: bool,
    nonzero_media_rate_fraction: bool,
    movie_timescale: u32,
    track_timescale: u32,
) {
    let movie = begin_box(bytes, b"moov");

    let movie_header = begin_box(bytes, b"mvhd");
    append_full_box_header(bytes, 0, 0);
    append_u64(bytes, 0);
    append_u32(bytes, movie_timescale);
    append_u32(bytes, 0);
    finish_box(bytes, movie_header);

    append_minimal_track(
        bytes,
        overflowing_sample_table_counts,
        nonzero_media_rate_fraction,
        track_timescale,
    );
    append_movie_extends_box(bytes);
    finish_box(bytes, movie);
}

fn append_version_2_audio_movie(bytes: &mut Vec<u8>) {
    let movie = begin_box(bytes, b"moov");
    let track = begin_box(bytes, b"trak");

    let track_header = begin_box(bytes, b"tkhd");
    append_full_box_header(bytes, 0, 1);
    append_u64(bytes, 0);
    append_u32(bytes, 1);
    finish_box(bytes, track_header);

    let media = begin_box(bytes, b"mdia");
    let handler = begin_box(bytes, b"hdlr");
    append_full_box_header(bytes, 0, 0);
    append_u32(bytes, 0);
    append_four_cc(bytes, b"soun");
    append_u32(bytes, 0);
    append_u32(bytes, 0);
    append_u32(bytes, 0);
    bytes.push(0);
    finish_box(bytes, handler);

    let media_information = begin_box(bytes, b"minf");
    let sample_table = begin_box(bytes, b"stbl");
    let sample_description = begin_box(bytes, b"stsd");
    append_full_box_header(bytes, 0, 0);
    append_u32(bytes, 2);

    for sample_rate in [96_000.0f64, 48_000.0] {
        let sample_entry = begin_box(bytes, b"mp4a");
        append_u32(bytes, 0);
        append_u16(bytes, 0);
        append_u16(bytes, 1);
        append_u16(bytes, 2);
        append_u16(bytes, 0);
        append_u32(bytes, 0);
        append_u16(bytes, 3);
        append_u16(bytes, 16);
        append_u16(bytes, 0xfffe);
        append_u16(bytes, 0);
        append_u32(bytes, 1 << 16);
        append_u32(bytes, 72);
        append_u64(bytes, sample_rate.to_bits());
        append_u32(bytes, 6);
        append_u32(bytes, 0x7f000000);
        append_u32(bytes, 24);
        append_u32(bytes, 0);
        append_u32(bytes, 0);
        append_u32(bytes, 0);
        finish_box(bytes, sample_entry);
    }

    finish_box(bytes, sample_description);
    finish_box(bytes, sample_table);
    finish_box(bytes, media_information);
    finish_box(bytes, media);
    finish_box(bytes, track);
    finish_box(bytes, movie);
}

fn append_movie_fragment_header(bytes: &mut Vec<u8>) {
    let movie_fragment_header = begin_box(bytes, b"mfhd");
    append_full_box_header(bytes, 0, 0);
    append_u32(bytes, 1);
    finish_box(bytes, movie_fragment_header);
}

fn fragment_contexts() -> TrackFragmentContexts {
    let mut contexts = TrackFragmentContexts::new();
    contexts.insert(
        1,
        TrackFragmentContext {
            timescale: 1_000,
            sample_description_count: 2,
            sample_defaults: TrackFragmentSampleDefaults {
                sample_description_index: 1,
                sample_duration: 1,
                sample_size: 1,
                ..TrackFragmentSampleDefaults::default()
            },
            ..TrackFragmentContext::default()
        },
    );
    contexts
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ColourBoxOrder {
    None,
    BeforeConfiguration,
    AfterConfiguration,
}

fn append_bt709_colour_information_box(bytes: &mut Vec<u8>) {
    let colour_information = begin_box(bytes, b"colr");
    append_four_cc(bytes, b"nclx");
    append_u16(bytes, 1); // BT.709 primaries
    append_u16(bytes, 1); // BT.709 transfer characteristics
    append_u16(bytes, 1); // BT.709 matrix coefficients
    bytes.push(0); // studio range
    finish_box(bytes, colour_information);
}

// An AV1 configuration record whose sequence header describes BT.2020 with the SMPTE 2084 transfer function.
fn append_av1_configuration_box(bytes: &mut Vec<u8>) {
    #[rustfmt::skip]
    const RECORD: [u8; 21] = [
        0x81, 0x08, 0x0c, 0x00,
        0x0a, 0x0f, 0x00, 0x00, 0x00, 0x43, 0xfc, 0x1d, 0xfc, 0x10, 0xdd, 0xc2, 0x79, 0x90, 0x91, 0x00, 0x90,
    ];
    let configuration = begin_box(bytes, b"av1C");
    bytes.extend_from_slice(&RECORD);
    finish_box(bytes, configuration);
}

fn append_vp9_configuration_box(bytes: &mut Vec<u8>) {
    let configuration = begin_box(bytes, b"vpcC");
    append_full_box_header(bytes, 1, 0);
    bytes.push(2); // profile
    bytes.push(31); // level
    bytes.push((10 << 4) | (1 << 1)); // 10-bit, 4:2:0, studio range
    bytes.push(9); // BT.2020 primaries
    bytes.push(16); // SMPTE 2084 transfer characteristics
    bytes.push(9); // BT.2020 non-constant luminance matrix coefficients
    append_u16(bytes, 0); // codec initialization data size
    finish_box(bytes, configuration);
}

// BT.2020 primaries and a D65 white point mastered from 0.005 to 1000 cd/m², with primaries in mdcv's green, blue, red
// order.
fn append_vp9_configuration_and_high_dynamic_range_boxes(bytes: &mut Vec<u8>) {
    append_vp9_configuration_box(bytes);

    let mastering_display_colour_volume = begin_box(bytes, b"mdcv");
    for value in [8500u16, 39850, 6550, 2300, 35400, 14600, 15635, 16450] {
        append_u16(bytes, value);
    }
    append_u32(bytes, 10_000_000);
    append_u32(bytes, 50);
    finish_box(bytes, mastering_display_colour_volume);

    let content_light_level = begin_box(bytes, b"clli");
    append_u16(bytes, 1005);
    append_u16(bytes, 315);
    finish_box(bytes, content_light_level);
}

// Each box is a byte short of the fields it holds.
fn append_vp9_configuration_and_truncated_high_dynamic_range_boxes(bytes: &mut Vec<u8>) {
    append_vp9_configuration_box(bytes);

    let mastering_display_colour_volume = begin_box(bytes, b"mdcv");
    for value in [8500u16, 39850, 6550, 2300, 35400, 14600, 15635, 16450] {
        append_u16(bytes, value);
    }
    append_u32(bytes, 10_000_000);
    append_u16(bytes, 0);
    bytes.push(50);
    finish_box(bytes, mastering_display_colour_volume);

    let content_light_level = begin_box(bytes, b"clli");
    append_u16(bytes, 1005);
    bytes.push(1);
    finish_box(bytes, content_light_level);
}

fn append_vp9_configuration_and_wide_colour_information_boxes(bytes: &mut Vec<u8>) {
    append_vp9_configuration_box(bytes);

    let colour_information = begin_box(bytes, b"colr");
    append_four_cc(bytes, b"nclx");
    append_u16(bytes, 257);
    append_u16(bytes, 257);
    append_u16(bytes, 257);
    bytes.push(0);
    finish_box(bytes, colour_information);
}

fn append_video_movie(
    bytes: &mut Vec<u8>,
    format: &[u8; 4],
    append_configuration_box: &dyn Fn(&mut Vec<u8>),
    colour_box_order: ColourBoxOrder,
    append_tables: Option<AppendBoxes<'_>>,
    fragmented: bool,
) {
    let movie = begin_box(bytes, b"moov");
    let track = begin_box(bytes, b"trak");

    let track_header = begin_box(bytes, b"tkhd");
    append_full_box_header(bytes, 0, 1);
    append_u64(bytes, 0);
    append_u32(bytes, 1);
    finish_box(bytes, track_header);

    let media = begin_box(bytes, b"mdia");
    let handler = begin_box(bytes, b"hdlr");
    append_full_box_header(bytes, 0, 0);
    append_u32(bytes, 0);
    append_four_cc(bytes, b"vide");
    append_u32(bytes, 0);
    append_u32(bytes, 0);
    append_u32(bytes, 0);
    bytes.push(0);
    finish_box(bytes, handler);

    let media_information = begin_box(bytes, b"minf");
    let sample_table = begin_box(bytes, b"stbl");
    let sample_description = begin_box(bytes, b"stsd");
    append_full_box_header(bytes, 0, 0);
    append_u32(bytes, 1);

    let sample_entry = begin_box(bytes, format);
    append_u32(bytes, 0);
    append_u16(bytes, 0);
    append_u16(bytes, 1); // data_reference_index
    append_u32(bytes, 0); // pre_defined, reserved
    for _ in 0..3 {
        append_u32(bytes, 0); // pre_defined
    }
    append_u16(bytes, 1920);
    append_u16(bytes, 1080);
    append_u32(bytes, 0x00480000); // horizresolution
    append_u32(bytes, 0x00480000); // vertresolution
    append_u32(bytes, 0); // reserved
    append_u16(bytes, 1); // frame_count
    for _ in 0..32 {
        bytes.push(0); // compressorname
    }
    append_u16(bytes, 24); // depth
    append_u16(bytes, 0xffff); // pre_defined

    if colour_box_order == ColourBoxOrder::BeforeConfiguration {
        append_bt709_colour_information_box(bytes);
    }
    append_configuration_box(bytes);
    if colour_box_order == ColourBoxOrder::AfterConfiguration {
        append_bt709_colour_information_box(bytes);
    }

    finish_box(bytes, sample_entry);

    finish_box(bytes, sample_description);
    if let Some(append_tables) = append_tables {
        append_tables(bytes);
    }
    finish_box(bytes, sample_table);
    finish_box(bytes, media_information);
    finish_box(bytes, media);
    finish_box(bytes, track);
    if fragmented {
        append_movie_extends_box(bytes);
    }
    finish_box(bytes, movie);
}

fn append_audio_movie(
    bytes: &mut Vec<u8>,
    timescale: u32,
    sample_rate: u32,
    channel_count: u16,
    append_configuration_box: Option<AppendBoxes<'_>>,
) {
    let movie = begin_box(bytes, b"moov");
    let track = begin_box(bytes, b"trak");

    let track_header = begin_box(bytes, b"tkhd");
    append_full_box_header(bytes, 0, 1);
    append_u64(bytes, 0);
    append_u32(bytes, 1);
    finish_box(bytes, track_header);

    let media = begin_box(bytes, b"mdia");

    let media_header = begin_box(bytes, b"mdhd");
    append_full_box_header(bytes, 0, 0);
    append_u64(bytes, 0); // creation_time and modification_time
    append_u32(bytes, timescale);
    append_u32(bytes, 0); // duration
    append_u16(bytes, 0x55c4); // und
    append_u16(bytes, 0); // pre_defined
    finish_box(bytes, media_header);

    let handler = begin_box(bytes, b"hdlr");
    append_full_box_header(bytes, 0, 0);
    append_u32(bytes, 0);
    append_four_cc(bytes, b"soun");
    append_u32(bytes, 0);
    append_u32(bytes, 0);
    append_u32(bytes, 0);
    bytes.push(0);
    finish_box(bytes, handler);

    let media_information = begin_box(bytes, b"minf");
    let sample_table = begin_box(bytes, b"stbl");
    let sample_description = begin_box(bytes, b"stsd");
    append_full_box_header(bytes, 0, 0);
    append_u32(bytes, 1);

    let sample_entry = begin_box(bytes, b"mp4a");
    append_u32(bytes, 0);
    append_u16(bytes, 0);
    append_u16(bytes, 1); // data_reference_index
    append_u16(bytes, 0); // version
    append_u32(bytes, 0);
    append_u16(bytes, 0); // reserved
    append_u16(bytes, channel_count);
    append_u16(bytes, 16); // bits_per_sample
    append_u16(bytes, 0); // pre_defined
    append_u16(bytes, 0); // reserved
    append_u32(bytes, sample_rate << 16);
    if let Some(append_configuration_box) = append_configuration_box {
        append_configuration_box(bytes);
    }
    finish_box(bytes, sample_entry);

    finish_box(bytes, sample_description);
    finish_box(bytes, sample_table);
    finish_box(bytes, media_information);
    finish_box(bytes, media);
    finish_box(bytes, track);
    finish_box(bytes, movie);
}

// SampleEntry owns its configuration data and so cannot be copied out of the movie.
struct SampleEntrySummary {
    cicp: Option<CodingIndependentCodePoints>,
    parsed_codec: Option<ParsedCodec>,
    mastering_display_color_volume: Option<MasteringDisplayColorVolume>,
    content_light_level_information: Option<ContentLightLevelInformation>,
}

fn parse_movie(bytes: &[u8]) -> DecoderErrorOr<Movie> {
    let mut cursor = ReadonlyBytesCursor::new(bytes);
    let mut streamer = Streamer::new(&mut cursor);
    let header = Reader::read_box_header(&mut streamer)?;
    Reader::parse_movie_box(&mut streamer, &header)
}

fn parse_only_sample_entry(bytes: &[u8]) -> SampleEntrySummary {
    let movie = parse_movie(bytes).unwrap();
    let sample_entries = &movie.tracks.get(1).unwrap().sample_entries;
    assert!(sample_entries.len() == 1);
    let video = sample_entries[0].video.unwrap();
    SampleEntrySummary {
        cicp: video.cicp,
        parsed_codec: sample_entries[0].parsed_codec,
        mastering_display_color_volume: video.mastering_display_color_volume,
        content_light_level_information: video.content_light_level_information,
    }
}

fn create_demuxer(stream: Arc<IncrementallyPopulatedStream>) -> Arc<dyn Demuxer> {
    let stream: Arc<dyn MediaStream> = stream;
    ISOBMFFDemuxer::from_stream(&stream).unwrap()
}

fn expect_approximate(value: f32, expected: f32) {
    let difference = f64::from(value) - f64::from(expected);
    assert!(difference.abs() <= 0.0000005, "{value} is not approximately {expected}");
}

fn first_frame_codec_configuration(data: &[u8]) -> Option<Box<[u8]>> {
    let stream = IncrementallyPopulatedStream::create_from_data(data);
    let demuxer = create_demuxer(stream);
    let track = demuxer.get_preferred_track_for_type(TrackType::Audio).unwrap();
    assert!(track.is_some());
    let mut reader = demuxer.create_context_for_track(&track.unwrap()).unwrap();

    let frame = reader.get_next_sample_for_track().unwrap();
    let configuration = frame.new_codec_configuration()?;
    Some(Box::from(configuration))
}

#[test]
fn aac_track_keeps_the_configuration_its_container_carries() {
    let configuration = first_frame_codec_configuration(&read_test_file("./hevc_10bit.mp4"));

    // The track describes its own codec, so nothing is invented for it.
    assert!(configuration.is_some());
    assert!(configuration.unwrap().len() >= 2);
}

#[test]
fn aac_track_without_a_configuration_is_described_by_its_container() {
    let mut data = read_test_file("./hevc_10bit.mp4");

    // Renaming the Elementary Stream Descriptor Box leaves a track that states its sample rate and
    // channel count but never describes the codec that decodes it.
    let mut esds: Option<usize> = None;
    for index in 0..=data.len() - 4 {
        if &data[index..index + 4] == b"esds" {
            assert!(esds.is_none());
            esds = Some(index);
        }
    }
    let esds = esds.unwrap();
    data[esds..esds + 4].copy_from_slice(b"free");

    let configuration = first_frame_codec_configuration(&data);
    assert!(configuration.is_some());
    let configuration = configuration.unwrap();

    // An Audio Specific Config of object type 2, sampling frequency index 3 and channel
    // configuration 1: Low Complexity AAC at the 48000 Hz mono the container declares.
    assert_eq!(configuration.len(), 2);
    assert_eq!(configuration[0], 0x11);
    assert_eq!(configuration[1], 0x88);
}

#[test]
fn rejects_file_type_box_with_partial_compatible_brand() {
    let mut bytes = Vec::new();
    let file_type = begin_box(&mut bytes, b"ftyp");
    append_four_cc(&mut bytes, b"iso5");
    append_u32(&mut bytes, 0);
    bytes.push(0);
    finish_box(&mut bytes, file_type);

    let mut cursor = ReadonlyBytesCursor::new(&bytes);
    let mut streamer = Streamer::new(&mut cursor);
    let header = Reader::read_box_header(&mut streamer).unwrap();
    assert!(Reader::parse_file_type_box(&mut streamer, &header).is_err());
}

#[test]
fn preserves_mp3_in_mp4a_without_decoder_specific_configuration() {
    for object_type in [0x69u8, 0x6b] {
        let mut bytes = Vec::new();
        append_audio_movie(
            &mut bytes,
            48_000,
            48_000,
            2,
            Some(&|bytes: &mut Vec<u8>| {
                let esds = begin_box(bytes, b"esds");
                append_full_box_header(bytes, 0, 0);
                bytes.push(3); // ES_Descriptor
                bytes.push(18);
                append_u16(bytes, 1); // ES_ID
                bytes.push(0); // flags
                bytes.push(4); // DecoderConfigDescriptor
                bytes.push(13);
                bytes.push(0x6b); // MPEG-1 Audio
                bytes.push(0x15); // audio stream type, reserved bit
                bytes.push(0);
                append_u16(bytes, 0); // bufferSizeDB
                append_u32(bytes, 160_000);
                append_u32(bytes, 160_000);
                finish_box(bytes, esds);
            }),
        );
        // The final DecoderConfigDescriptor has a 13-byte payload beginning with the object type.
        let index = bytes.len() - 13;
        bytes[index] = object_type;
        let movie = parse_movie(&bytes).unwrap();
        let entry = movie.tracks.get(1).unwrap().sample_entries.first().unwrap();
        assert_eq!(entry.codec_id, CodecID::MP3);
        assert!(entry.codec_initialization_data.is_empty());
        let track = track_from_track_entry(movie.tracks.get(1).unwrap(), true);
        assert_eq!(track.parsed_codec().codec_id(), CodecID::MP3);
    }
}

#[test]
fn reads_mp3_sample_entry_without_a_configuration() {
    let mut bytes = Vec::new();
    append_audio_movie(&mut bytes, 44_100, 44_100, 1, None);
    let format = bytes.windows(4).position(|window| window == b"mp4a").unwrap();
    bytes[format..format + 4].copy_from_slice(b".mp3");

    let movie = parse_movie(&bytes).unwrap();
    let track_entry = movie.tracks.get(1).unwrap();
    let entry = track_entry.sample_entries.first().unwrap();
    assert_eq!(entry.codec_id, CodecID::MP3);
    assert!(entry.codec_initialization_data.is_empty());
    let track = track_from_track_entry(track_entry, true);
    assert_eq!(track.parsed_codec().codec_id(), CodecID::MP3);
}

fn append_seek_test_tables(
    bytes: &mut Vec<u8>,
    size_width: u8,
    data_offset: u32,
    mark_sync_samples: bool,
    composition_offset_version: u8,
) {
    let times = begin_box(bytes, b"stts");
    append_full_box_header(bytes, 0, 0);
    append_u32(bytes, 1);
    append_u32(bytes, 6);
    append_u32(bytes, 1);
    finish_box(bytes, times);

    let compositions = begin_box(bytes, b"ctts");
    append_full_box_header(bytes, composition_offset_version, 0);
    append_u32(bytes, 6);
    for offset in [0i32, 2, -1, -1, 2, -1] {
        append_u32(bytes, 1);
        append_u32(bytes, offset as u32);
    }
    finish_box(bytes, compositions);

    let chunks = begin_box(bytes, b"stsc");
    append_full_box_header(bytes, 0, 0);
    append_u32(bytes, 2);
    for chunk in 1..=2u32 {
        append_u32(bytes, chunk);
        append_u32(bytes, 3);
        append_u32(bytes, 1);
    }
    finish_box(bytes, chunks);

    let compact = size_width != 0 && size_width != 32;
    let sizes = begin_box(bytes, if compact { b"stz2" } else { b"stsz" });
    append_full_box_header(bytes, 0, 0);
    append_u32(
        bytes,
        if compact {
            u32::from(size_width)
        } else if size_width == 0 {
            1
        } else {
            0
        },
    );
    append_u32(bytes, 6);
    if size_width == 4 {
        bytes.push(0x12);
        bytes.push(0x34);
        bytes.push(0x56);
    } else if size_width != 0 {
        for size in 1..=6u32 {
            if size_width == 8 {
                bytes.push(size as u8);
            } else if size_width == 16 {
                append_u16(bytes, size as u16);
            } else {
                append_u32(bytes, size);
            }
        }
    }
    finish_box(bytes, sizes);

    let offsets = begin_box(bytes, if size_width == 0 { b"stco" } else { b"co64" });
    append_full_box_header(bytes, 0, 0);
    append_u32(bytes, 2);
    if size_width == 0 {
        append_u32(bytes, data_offset);
        append_u32(bytes, data_offset + 3);
    } else {
        append_u64(bytes, 0x1_0000_0000);
        append_u64(bytes, 0x2_0000_0000);
    }
    finish_box(bytes, offsets);

    let sync = begin_box(bytes, b"stss");
    append_full_box_header(bytes, 0, 0);
    append_u32(bytes, if mark_sync_samples { 2 } else { 0 });
    if mark_sync_samples {
        append_u32(bytes, 1);
        append_u32(bytes, 5);
    }
    finish_box(bytes, sync);
}

fn default_seek_test_tables(bytes: &mut Vec<u8>) {
    append_seek_test_tables(bytes, 0, 8, true, 1);
}

#[test]
fn demuxes_quicktime_with_a_leading_wide_atom() {
    let mut bytes = Vec::new();
    let wide = begin_box(&mut bytes, b"wide");
    finish_box(&mut bytes, wide);
    let data = begin_box(&mut bytes, b"mdat");
    for i in 0..6u8 {
        bytes.push(i);
    }
    finish_box(&mut bytes, data);
    append_video_movie(
        &mut bytes,
        b"vp09",
        &append_vp9_configuration_box,
        ColourBoxOrder::None,
        Some(&|bytes: &mut Vec<u8>| append_seek_test_tables(bytes, 0, 16, true, 1)),
        false,
    );

    let stream = IncrementallyPopulatedStream::create_from_data(&bytes);
    let demuxer = create_demuxer(stream);
    let track = demuxer.get_preferred_track_for_type(TrackType::Video).unwrap().unwrap();
    let mut reader = demuxer.create_context_for_track(&track).unwrap();
    for i in 0..6u8 {
        let sample = reader.get_next_sample_for_track().unwrap();
        assert_eq!(sample.data().len(), 1);
        assert_eq!(sample.data()[0], i);
    }
    let end = reader.get_next_sample_for_track();
    assert!(end.is_err());
    assert_eq!(end.unwrap_err().category(), DecoderErrorCategory::EndOfStream);
}

fn seek_test_file(fragmented: bool, fragment_decode_time: Option<u32>, movie_has_samples: bool) -> Vec<u8> {
    let mut bytes = Vec::new();
    let data = begin_box(&mut bytes, b"mdat");
    for i in 0..6u8 {
        bytes.push(i);
    }
    finish_box(&mut bytes, data);
    append_video_movie(
        &mut bytes,
        b"vp09",
        &append_vp9_configuration_box,
        ColourBoxOrder::None,
        Some(&|bytes: &mut Vec<u8>| {
            if movie_has_samples {
                default_seek_test_tables(bytes);
            }
        }),
        fragmented,
    );
    if fragmented {
        let fragment = begin_box(&mut bytes, b"moof");
        let fragment_header = begin_box(&mut bytes, b"mfhd");
        append_full_box_header(&mut bytes, 0, 0);
        append_u32(&mut bytes, 1);
        finish_box(&mut bytes, fragment_header);
        let traf = begin_box(&mut bytes, b"traf");
        let header = begin_box(&mut bytes, b"tfhd");
        append_full_box_header(&mut bytes, 0, 0x020018); // moof-relative offsets, default duration and size
        append_u32(&mut bytes, 1);
        append_u32(&mut bytes, 1);
        append_u32(&mut bytes, 1);
        finish_box(&mut bytes, header);
        // Without tfdt, decoding continues after the samples in moov or the preceding fragment.
        if let Some(fragment_decode_time) = fragment_decode_time {
            let decode_time = begin_box(&mut bytes, b"tfdt");
            append_full_box_header(&mut bytes, 0, 0);
            append_u32(&mut bytes, fragment_decode_time);
            finish_box(&mut bytes, decode_time);
        }
        let run = begin_box(&mut bytes, b"trun");
        append_full_box_header(&mut bytes, 1, 0x000c01); // data offset, flags, composition offsets
        append_u32(&mut bytes, 2);
        let data_offset_position = bytes.len();
        append_u32(&mut bytes, 0);
        append_u32(&mut bytes, 0);
        append_u32(&mut bytes, 2);
        append_u32(&mut bytes, SAMPLE_IS_NON_SYNC_SAMPLE);
        append_u32(&mut bytes, 0);
        finish_box(&mut bytes, run);
        finish_box(&mut bytes, traf);
        let fragment_start = fragment.start;
        finish_box(&mut bytes, fragment);
        let data_offset = (bytes.len() + 8 - fragment_start) as u32;
        patch_u32(&mut bytes, data_offset_position, data_offset);
        let fragment_data = begin_box(&mut bytes, b"mdat");
        bytes.push(6);
        bytes.push(7);
        finish_box(&mut bytes, fragment_data);
    }
    bytes
}

fn video_track_reader(demuxer: &Arc<dyn Demuxer>) -> (Track, Box<dyn DemuxerTrackReader>) {
    let track = demuxer.get_preferred_track_for_type(TrackType::Video).unwrap().unwrap();
    let reader = demuxer.create_context_for_track(&track).unwrap();
    (track, reader)
}

#[test]
fn demuxes_sample_tables_in_decode_order_with_signed_composition_offsets() {
    let stream = IncrementallyPopulatedStream::create_from_data(&seek_test_file(false, None, true));
    let demuxer = create_demuxer(stream);
    let (_, mut reader) = video_track_reader(&demuxer);
    let timestamps: [i64; 6] = [0, 3, 1, 2, 6, 4];
    for (index, timestamp) in timestamps.iter().enumerate() {
        let sample = reader.get_next_sample_for_track().unwrap();
        assert_eq!(sample.decode_timestamp(), Duration::from_seconds(index as i64));
        assert_eq!(sample.presentation_timestamp(), Duration::from_seconds(*timestamp));
        assert_eq!(usize::from(sample.data()[0]), index);
        assert_eq!(sample.is_keyframe(), index == 0 || index == 4);
        assert_eq!(sample.new_codec_configuration().is_some(), index == 0);
    }
    assert_eq!(
        reader.get_next_sample_for_track().unwrap_err().category(),
        DecoderErrorCategory::EndOfStream
    );
}

#[test]
fn demuxes_negative_composition_offsets_from_a_version_0_box() {
    let mut bytes = Vec::new();
    let data = begin_box(&mut bytes, b"mdat");
    for i in 0..6u8 {
        bytes.push(i);
    }
    finish_box(&mut bytes, data);
    append_video_movie(
        &mut bytes,
        b"vp09",
        &append_vp9_configuration_box,
        ColourBoxOrder::None,
        Some(&|bytes: &mut Vec<u8>| append_seek_test_tables(bytes, 0, 8, true, 0)),
        false,
    );

    let stream = IncrementallyPopulatedStream::create_from_data(&bytes);
    let demuxer = create_demuxer(stream);
    let (_, mut reader) = video_track_reader(&demuxer);
    for timestamp in [0i64, 3, 1, 2, 6, 4] {
        assert_eq!(
            reader.get_next_sample_for_track().unwrap().presentation_timestamp(),
            Duration::from_seconds(timestamp)
        );
    }
}

#[test]
fn seeks_by_pts_and_skips_seeks_that_do_not_improve_position() {
    let stream = IncrementallyPopulatedStream::create_from_data(&seek_test_file(false, None, true));
    let demuxer = create_demuxer(stream);
    let (track, mut reader) = video_track_reader(&demuxer);
    let target = Duration::from_seconds(5);
    assert_eq!(
        reader
            .seek_to_most_recent_keyframe(target, DemuxerSeekOptions::None)
            .unwrap(),
        DemuxerSeekResult::MovedPosition
    );
    assert_eq!(reader.get_next_sample_for_track().unwrap().data()[0], 0);
    assert_eq!(reader.get_next_sample_for_track().unwrap().data()[0], 1);
    assert_eq!(
        reader
            .seek_to_most_recent_keyframe(target, DemuxerSeekOptions::NeedCodecConfiguration)
            .unwrap(),
        DemuxerSeekResult::KeptCurrentPosition
    );
    let next = reader.get_next_sample_for_track().unwrap();
    assert_eq!(next.data()[0], 2);
    assert!(next.new_codec_configuration().is_some());
    assert_eq!(
        reader
            .seek_to_most_recent_keyframe(target, DemuxerSeekOptions::Force)
            .unwrap(),
        DemuxerSeekResult::MovedPosition
    );
    assert_eq!(reader.get_next_sample_for_track().unwrap().data()[0], 0);
    assert_eq!(
        demuxer.select_fast_seek_target_for_track(&track, target, SeekMode::FastBefore),
        Duration::zero()
    );
    assert_eq!(
        demuxer.select_fast_seek_target_for_track(&track, target, SeekMode::FastAfter),
        Duration::from_seconds(6)
    );
}

#[test]
fn keeps_its_position_while_reading_the_targets_group_of_pictures() {
    let stream = IncrementallyPopulatedStream::create_from_data(&seek_test_file(false, None, true));
    let demuxer = create_demuxer(stream);
    let (_, mut reader) = video_track_reader(&demuxer);
    let target = Duration::from_seconds(2);

    // The second sample is presented after the target, but the samples presented before it have yet to be read.
    assert_eq!(reader.get_next_sample_for_track().unwrap().data()[0], 0);
    assert_eq!(
        reader.get_next_sample_for_track().unwrap().presentation_timestamp(),
        Duration::from_seconds(3)
    );
    assert_eq!(
        reader
            .seek_to_most_recent_keyframe(target, DemuxerSeekOptions::None)
            .unwrap(),
        DemuxerSeekResult::KeptCurrentPosition
    );
    assert_eq!(reader.get_next_sample_for_track().unwrap().data()[0], 2);

    // Reading the next keyframe leaves the target's group of pictures.
    assert_eq!(reader.get_next_sample_for_track().unwrap().data()[0], 3);
    assert!(reader.get_next_sample_for_track().unwrap().is_keyframe());
    assert_eq!(
        reader
            .seek_to_most_recent_keyframe(target, DemuxerSeekOptions::None)
            .unwrap(),
        DemuxerSeekResult::MovedPosition
    );

    // The keyframe a seek moves to counts as read before it is.
    assert_eq!(
        reader
            .seek_to_most_recent_keyframe(target, DemuxerSeekOptions::None)
            .unwrap(),
        DemuxerSeekResult::KeptCurrentPosition
    );
    assert_eq!(reader.get_next_sample_for_track().unwrap().data()[0], 0);
}

#[test]
fn seeks_across_movie_and_fragment_samples_in_both_directions() {
    let stream = IncrementallyPopulatedStream::create_from_data(&seek_test_file(true, None, true));
    let demuxer = create_demuxer(stream);
    let (_, mut reader) = video_track_reader(&demuxer);
    for index in 0..8u8 {
        let sample = reader.get_next_sample_for_track().unwrap();
        assert_eq!(sample.data()[0], index);
        assert_eq!(sample.decode_timestamp(), Duration::from_seconds(i64::from(index)));
    }
    for (target, sample_index) in [(8i64, 6u8), (5, 0), (7, 4), (10, 6)] {
        reader
            .seek_to_most_recent_keyframe(Duration::from_seconds(target), DemuxerSeekOptions::Force)
            .unwrap();
        assert_eq!(reader.get_next_sample_for_track().unwrap().data()[0], sample_index);
    }
}

#[test]
fn sample_tables_remain_available_after_movie_bytes_are_evicted() {
    let bytes = seek_test_file(false, None, true);
    let stream = IncrementallyPopulatedStream::create_from_data(&bytes);
    let demuxer = create_demuxer(stream.clone());
    // Retain only the mdat. Creating iterators and seeking must use the owned table bytes.
    stream.remove_byte_range(14, bytes.len() as u64);
    let (_, mut reader) = video_track_reader(&demuxer);
    reader
        .seek_to_most_recent_keyframe(Duration::from_seconds(6), DemuxerSeekOptions::None)
        .unwrap();
    assert_eq!(reader.get_next_sample_for_track().unwrap().data()[0], 4);
}

#[test]
fn rejects_sample_table_counts_larger_than_box_before_allocating() {
    let types: [&[u8; 4]; 8] = [b"stts", b"ctts", b"stsc", b"stco", b"co64", b"stss", b"stsz", b"stz2"];
    for r#type in types {
        let mut bytes = Vec::new();
        append_video_movie(
            &mut bytes,
            b"vp09",
            &append_vp9_configuration_box,
            ColourBoxOrder::None,
            Some(&|bytes: &mut Vec<u8>| {
                let r#box = begin_box(bytes, r#type);
                append_full_box_header(bytes, 0, 0);
                if r#type == b"stsz" {
                    append_u32(bytes, 0); // variable sample sizes
                } else if r#type == b"stz2" {
                    append_u32(bytes, 4); // four-bit sample sizes
                }
                append_u32(bytes, u32::MAX);
                finish_box(bytes, r#box);
            }),
            false,
        );
        assert!(parse_movie(&bytes).is_err());
    }
}

#[test]
fn iterates_compact_and_variable_sample_sizes_with_large_chunk_offsets() {
    for width in [4u8, 8, 16, 32] {
        let mut bytes = Vec::new();
        append_video_movie(
            &mut bytes,
            b"vp09",
            &append_vp9_configuration_box,
            ColourBoxOrder::None,
            Some(&|bytes: &mut Vec<u8>| append_seek_test_tables(bytes, width, 8, true, 1)),
            false,
        );
        let mut movie = parse_movie(&bytes).unwrap();
        let track = Arc::get_mut(movie.tracks.get_mut(1).unwrap()).unwrap();
        assert_eq!(track.sample_tables.sample_sizes.as_ref().unwrap().sizes.len(), 6);
        Arc::get_mut(&mut track.sample_tables).unwrap().sync_samples = None;
        let mut iterator = SampleTableIterator::create(track).unwrap();
        let mut expected_position: usize = 0x1_0000_0000;
        for index in 0..6usize {
            if index == 3 {
                expected_position = 0x2_0000_0000;
            }
            let sample = iterator.next(track).unwrap().unwrap();
            assert_eq!(sample.data_size, index + 1);
            assert_eq!(sample.data_position, expected_position);
            assert!(sample.is_sync_sample);
            expected_position += index + 1;
        }
        assert!(iterator.next(track).unwrap().is_none());
    }
}

#[test]
fn reads_composition_offsets_as_signed_in_either_version() {
    for version in [0u8, 1] {
        let mut bytes = Vec::new();
        append_video_movie(
            &mut bytes,
            b"vp09",
            &append_vp9_configuration_box,
            ColourBoxOrder::None,
            Some(&|bytes: &mut Vec<u8>| {
                let r#box = begin_box(bytes, b"ctts");
                append_full_box_header(bytes, version, 0);
                append_u32(bytes, 1);
                append_u32(bytes, 100);
                append_u32(bytes, 0xffff_ffff);
                finish_box(bytes, r#box);
            }),
            false,
        );
        let movie = parse_movie(&bytes).unwrap();
        let offsets = movie
            .tracks
            .get(1)
            .unwrap()
            .sample_tables
            .composition_offsets
            .clone()
            .unwrap();
        assert_eq!(offsets.len(), 1);
        assert_eq!(offsets[0].sample_count, 100);
        assert_eq!(offsets[0].sample_offset, -1);
    }
}

#[test]
fn parses_odd_compact_sample_count_and_keeps_constant_sample_sizes_compressed() {
    for compact in [false, true] {
        let mut bytes = Vec::new();
        append_video_movie(
            &mut bytes,
            b"vp09",
            &append_vp9_configuration_box,
            ColourBoxOrder::None,
            Some(&|bytes: &mut Vec<u8>| {
                let r#box = begin_box(bytes, if compact { b"stz2" } else { b"stsz" });
                append_full_box_header(bytes, 0, 0);
                append_u32(bytes, if compact { 4 } else { 123 });
                append_u32(bytes, if compact { 3 } else { u32::MAX });
                if compact {
                    bytes.push(0x12);
                    bytes.push(0x3f); // The unused low nibble must not become another sample.
                }
                finish_box(bytes, r#box);
            }),
            false,
        );
        let movie = parse_movie(&bytes).unwrap();
        let sizes = movie.tracks.get(1).unwrap().sample_tables.sample_sizes.clone().unwrap();
        if compact {
            assert_eq!(sizes.sizes.len(), 3);
            assert_eq!(sizes.sample_count, 3);
            for index in 0..3u32 {
                assert_eq!(sizes.size_of_sample(index), index + 1);
            }
        } else {
            assert!(sizes.sizes.is_empty());
            assert_eq!(sizes.sample_count, u32::MAX);
            assert_eq!(sizes.size_of_sample(sizes.sample_count - 1), 123);
        }
    }
}

fn movie_box_header_of_seek_test_file(bytes: &[u8]) -> (crate::containers::isobmff::boxes::BoxHeader, Movie) {
    let mut cursor = ReadonlyBytesCursor::new(bytes);
    let mut reader = Streamer::new(&mut cursor);
    reader.seek_to_position(14).unwrap();
    let header = Reader::read_box_header(&mut reader).unwrap();
    let movie = Reader::parse_movie_box(&mut reader, &header).unwrap();
    (header, movie)
}

#[test]
fn retries_incomplete_fragment_metadata_without_losing_samples() {
    let bytes = seek_test_file(true, None, true);
    let (header, movie) = movie_box_header_of_seek_test_file(&bytes);
    let movie_end = header.end_position().unwrap();
    let source = IncrementallyPopulatedStream::create_empty();
    source.set_expected_size(bytes.len() as u64);
    source.add_chunk_at(0, &bytes[..movie_end + 16]);
    let mut cursor = source.create_cursor();
    cursor.set_is_blocking(false);
    let mut iterator = SampleIterator::create(&movie, 1, movie_end).unwrap();
    for index in 0..6i64 {
        assert_eq!(
            iterator.next(&mut *cursor).unwrap().unwrap().decode_timestamp,
            Duration::from_seconds(index)
        );
    }
    assert_eq!(
        iterator.next(&mut *cursor).unwrap_err().category(),
        DecoderErrorCategory::NeedsMoreInput
    );
    source.add_chunk_at((movie_end + 16) as u64, &bytes[movie_end + 16..]);
    for index in 6..8i64 {
        assert_eq!(
            iterator.next(&mut *cursor).unwrap().unwrap().decode_timestamp,
            Duration::from_seconds(index)
        );
    }
    assert!(iterator.next(&mut *cursor).unwrap().is_none());
}

#[test]
fn seeking_movie_samples_does_not_wait_for_later_fragments() {
    let bytes = seek_test_file(true, None, true);
    let (header, _) = movie_box_header_of_seek_test_file(&bytes);
    let source = IncrementallyPopulatedStream::create_empty();
    source.set_expected_size(bytes.len() as u64);
    source.add_chunk_at(0, &bytes[..header.end_position().unwrap() + 16]);
    let demuxer = create_demuxer(source);
    let (_, mut reader) = video_track_reader(&demuxer);
    reader
        .seek_to_most_recent_keyframe(Duration::from_seconds(5), DemuxerSeekOptions::None)
        .unwrap();
    assert_eq!(reader.get_next_sample_for_track().unwrap().data()[0], 0);
}

#[test]
fn aborted_sample_iteration_can_be_resumed() {
    let source = IncrementallyPopulatedStream::create_from_data(&seek_test_file(true, None, true));
    let demuxer = create_demuxer(source);
    let (_, mut reader) = video_track_reader(&demuxer);
    for index in 0..8u8 {
        reader.control().set_blocking_reads_aborted_for_track();
        assert_eq!(
            reader.get_next_sample_for_track().unwrap_err().category(),
            DecoderErrorCategory::Aborted
        );
        reader.control().reset_blocking_reads_aborted_for_track();
        assert_eq!(reader.get_next_sample_for_track().unwrap().data()[0], index);
    }
}

#[test]
fn fragment_seeks_block_until_the_target_metadata_arrives_and_can_be_aborted() {
    let bytes = seek_test_file(true, None, true);
    let (header, _) = movie_box_header_of_seek_test_file(&bytes);
    let available_end = header.end_position().unwrap() + 16;
    let source = IncrementallyPopulatedStream::create_empty();
    // Leave a later box unavailable, so seeking must stop before reaching the end of the file.
    source.set_expected_size(bytes.len() as u64 + 8);
    source.add_chunk_at(0, &bytes[..available_end]);
    let demuxer = create_demuxer(source.clone());
    let (track, mut reader) = video_track_reader(&demuxer);
    let target = Duration::from_milliseconds(8500);
    assert_eq!(
        demuxer.select_fast_seek_target_for_track(&track, target, SeekMode::FastBefore),
        Duration::from_seconds(6)
    );

    let blocked = Arc::new(AtomicBool::new(false));
    let completed = AtomicBool::new(false);
    let control = reader.control();
    let blocked_in_handler = blocked.clone();
    control.set_read_blocked_change_handler_for_track(Some(Box::new(move |state| {
        blocked_in_handler.store(state == ReadBlocked::Yes, Ordering::SeqCst);
    })));
    for abort in [true, false] {
        completed.store(false, Ordering::SeqCst);
        control.reset_blocking_reads_aborted_for_track();
        std::thread::scope(|scope| {
            let reader = &mut reader;
            let completed = &completed;
            let thread = scope.spawn(move || {
                let result = reader.seek_to_most_recent_keyframe(target, DemuxerSeekOptions::None);
                if abort {
                    assert!(result.is_err());
                    if let Err(error) = &result {
                        assert_eq!(error.category(), DecoderErrorCategory::Aborted);
                    }
                } else {
                    assert!(result.is_ok());
                }
                completed.store(true, Ordering::SeqCst);
            });
            let deadline = MonotonicTime::now() + Duration::from_seconds(5);
            while !blocked.load(Ordering::SeqCst)
                && !completed.load(Ordering::SeqCst)
                && MonotonicTime::now() < deadline
            {
                std::hint::spin_loop();
            }
            assert!(blocked.load(Ordering::SeqCst));
            assert!(!completed.load(Ordering::SeqCst));
            if abort {
                control.set_blocking_reads_aborted_for_track();
            } else {
                source.add_chunk_at(available_end as u64, &bytes[available_end..]);
            }
            thread.join().unwrap();
        });
    }
    assert_eq!(reader.get_next_sample_for_track().unwrap().data()[0], 6);
    control.set_read_blocked_change_handler_for_track(None);
}

// Reports each read that waits for data, so that a test can supply the data only once something waits for it.
struct BlockedReadReportingStream {
    stream: Arc<IncrementallyPopulatedStream>,
    on_read_blocked: Arc<dyn Fn() + Send + Sync>,
}

impl MediaStream for BlockedReadReportingStream {
    fn create_cursor(&self) -> Box<dyn MediaStreamCursor> {
        let cursor = self.stream.create_cursor();
        let on_read_blocked = self.on_read_blocked.clone();
        cursor
            .control()
            .set_blocked_change_handler(Some(Box::new(move |blocked| {
                if blocked == ReadBlocked::Yes {
                    on_read_blocked();
                }
            })));
        cursor
    }

    fn availability(&self) -> Availability {
        self.stream.availability()
    }

    fn expected_size(&self) -> Option<u64> {
        self.stream.expected_size()
    }

    fn is_closed(&self) -> bool {
        self.stream.is_closed()
    }
}

#[test]
fn creating_a_demuxer_waits_for_the_first_fragment_of_a_movie_without_samples() {
    // The first sample's presentation time is needed for the earliest possible position.
    let bytes = seek_test_file(true, Some(5), false);
    let (header, _) = movie_box_header_of_seek_test_file(&bytes);
    let available_end = header.end_position().unwrap() + 16;
    let source = IncrementallyPopulatedStream::create_empty();
    source.add_chunk_at(0, &bytes[..available_end]);

    let read_blocked = Arc::new(AtomicBool::new(false));
    let created = Arc::new(AtomicBool::new(false));
    let read_blocked_in_handler = read_blocked.clone();
    let stream: Arc<dyn MediaStream> = Arc::new(BlockedReadReportingStream {
        stream: source.clone(),
        on_read_blocked: Arc::new(move || read_blocked_in_handler.store(true, Ordering::SeqCst)),
    });

    let demuxer: Arc<Mutex<Option<Arc<dyn Demuxer>>>> = Arc::new(Mutex::new(None));
    let thread = {
        let demuxer = demuxer.clone();
        let created = created.clone();
        std::thread::spawn(move || {
            *demuxer.lock().unwrap() = Some(ISOBMFFDemuxer::from_stream(&stream).unwrap());
            created.store(true, Ordering::SeqCst);
        })
    };

    // Creation reads the fragment that holds the first sample, so it waits until that fragment arrives.
    let deadline = MonotonicTime::now() + Duration::from_seconds(10);
    while !read_blocked.load(Ordering::SeqCst) && !created.load(Ordering::SeqCst) && MonotonicTime::now() < deadline {
        std::hint::spin_loop();
    }
    assert!(read_blocked.load(Ordering::SeqCst));
    assert!(!created.load(Ordering::SeqCst));
    source.add_chunk_at(available_end as u64, &bytes[available_end..]);
    source.close();
    thread.join().unwrap();

    let demuxer = demuxer.lock().unwrap().take().unwrap();
    let (_, mut reader) = video_track_reader(&demuxer);
    let first_sample = reader.get_next_sample_for_track().unwrap();
    assert!(first_sample.presentation_timestamp() > Duration::zero());
    assert_eq!(
        demuxer.earliest_possible_position(),
        first_sample.presentation_timestamp()
    );
}

#[test]
fn seeking_uses_the_first_sample_when_no_samples_are_marked_sync() {
    let mut bytes = Vec::new();
    let data = begin_box(&mut bytes, b"mdat");
    for i in 0..6u8 {
        bytes.push(i);
    }
    finish_box(&mut bytes, data);
    append_video_movie(
        &mut bytes,
        b"vp09",
        &append_vp9_configuration_box,
        ColourBoxOrder::None,
        Some(&|bytes: &mut Vec<u8>| append_seek_test_tables(bytes, 0, 8, false, 1)),
        false,
    );
    let stream = IncrementallyPopulatedStream::create_from_data(&bytes);
    let demuxer = create_demuxer(stream);
    let (_, mut reader) = video_track_reader(&demuxer);
    for target in [0i64, 2, 5, 10] {
        reader
            .seek_to_most_recent_keyframe(Duration::from_seconds(target), DemuxerSeekOptions::Force)
            .unwrap();
        assert_eq!(reader.get_next_sample_for_track().unwrap().data()[0], 0);
    }
}

#[test]
fn explicit_fragment_decode_time_overrides_movie_duration() {
    let source = IncrementallyPopulatedStream::create_from_data(&seek_test_file(true, Some(100), true));
    let demuxer = create_demuxer(source);
    let (_, mut reader) = video_track_reader(&demuxer);
    reader
        .seek_to_most_recent_keyframe(Duration::from_seconds(101), DemuxerSeekOptions::Force)
        .unwrap();
    assert_eq!(reader.get_next_sample_for_track().unwrap().data()[0], 4);
    reader
        .seek_to_most_recent_keyframe(Duration::from_seconds(102), DemuxerSeekOptions::Force)
        .unwrap();
    let sample = reader.get_next_sample_for_track().unwrap();
    assert_eq!(sample.decode_timestamp(), Duration::from_seconds(100));
    assert_eq!(sample.presentation_timestamp(), Duration::from_seconds(102));
}

#[test]
fn fragment_decode_time_continues_across_successive_fragments() {
    let mut bytes = seek_test_file(true, None, true);
    let (header, _) = movie_box_header_of_seek_test_file(&bytes);
    let mut fragment_bytes = bytes[header.end_position().unwrap()..].to_vec();
    patch_u32(&mut fragment_bytes, 20, 2); // mfhd sequence_number
    bytes.extend_from_slice(&fragment_bytes);
    let source = IncrementallyPopulatedStream::create_from_data(&bytes);
    let demuxer = create_demuxer(source);
    let (_, mut reader) = video_track_reader(&demuxer);
    for index in 0..10i64 {
        assert_eq!(
            reader.get_next_sample_for_track().unwrap().decode_timestamp(),
            Duration::from_seconds(index)
        );
    }
    reader
        .seek_to_most_recent_keyframe(Duration::from_seconds(10), DemuxerSeekOptions::Force)
        .unwrap();
    assert_eq!(
        reader.get_next_sample_for_track().unwrap().decode_timestamp(),
        Duration::from_seconds(8)
    );
}

#[test]
fn rejects_child_box_smaller_than_parsed_fields() {
    let mut bytes = Vec::new();
    let movie = begin_box(&mut bytes, b"moov");
    append_u32(&mut bytes, 12);
    append_four_cc(&mut bytes, b"mvhd");
    append_full_box_header(&mut bytes, 0, 0);
    let free = begin_box(&mut bytes, b"free");
    append_u64(&mut bytes, 0);
    finish_box(&mut bytes, free);
    finish_box(&mut bytes, movie);

    assert!(parse_movie(&bytes).is_err());
}

#[test]
fn rejects_nonzero_edit_list_media_rate_fraction() {
    let mut bytes = Vec::new();
    append_movie_box(&mut bytes, false, true, 1_000, 1_000);

    assert!(parse_movie(&bytes).is_err());
}

#[test]
fn rejects_oversized_sample_table_entry_count() {
    let mut bytes = Vec::new();
    append_movie_box(&mut bytes, true, false, 1_000, 1_000);

    assert!(parse_movie(&bytes).is_err());
}

fn parse_fragment(bytes: &[u8]) -> DecoderErrorOr<crate::containers::isobmff::boxes::MovieFragment> {
    let mut cursor = ReadonlyBytesCursor::new(bytes);
    let mut streamer = Streamer::new(&mut cursor);
    let header = Reader::read_box_header(&mut streamer).unwrap();
    Reader::parse_movie_fragment_box(&mut streamer, &header, &fragment_contexts())
}

#[test]
fn parses_nondefault_sample_description_index() {
    let mut bytes = Vec::new();
    let movie_fragment = begin_box(&mut bytes, b"moof");
    append_movie_fragment_header(&mut bytes);
    let track_fragment = begin_box(&mut bytes, b"traf");

    let track_fragment_header = begin_box(&mut bytes, b"tfhd");
    append_full_box_header(&mut bytes, 0, 0x000002);
    append_u32(&mut bytes, 1);
    append_u32(&mut bytes, 2);
    finish_box(&mut bytes, track_fragment_header);

    let decode_time = begin_box(&mut bytes, b"tfdt");
    append_full_box_header(&mut bytes, 0, 0);
    append_u32(&mut bytes, 0);
    finish_box(&mut bytes, decode_time);

    let track_run = begin_box(&mut bytes, b"trun");
    append_full_box_header(&mut bytes, 0, 0x000001);
    append_u32(&mut bytes, 1);
    append_u32(&mut bytes, 0);
    finish_box(&mut bytes, track_run);

    finish_box(&mut bytes, track_fragment);
    finish_box(&mut bytes, movie_fragment);

    let fragment = parse_fragment(&bytes).unwrap();
    assert_eq!(fragment.total_sample_count(), 1);
    let samples = FragmentSampleIterator::new(fragment);
    assert!(samples.has_next());
    assert_eq!(samples.peek().sample_description_index, 2);
}

#[test]
fn resolves_track_run_samples_taken_entirely_from_defaults() {
    let mut bytes = Vec::new();
    let movie_fragment = begin_box(&mut bytes, b"moof");
    append_movie_fragment_header(&mut bytes);
    let track_fragment = begin_box(&mut bytes, b"traf");

    let track_fragment_header = begin_box(&mut bytes, b"tfhd");
    append_full_box_header(&mut bytes, 0, 0);
    append_u32(&mut bytes, 1);
    finish_box(&mut bytes, track_fragment_header);

    let decode_time = begin_box(&mut bytes, b"tfdt");
    append_full_box_header(&mut bytes, 0, 0);
    append_u32(&mut bytes, 0);
    finish_box(&mut bytes, decode_time);

    // Declaring no per-sample fields lets a handful of bytes describe four billion samples, so the run must be
    // stored as the box describes it rather than expanded into one entry per sample.
    let track_run = begin_box(&mut bytes, b"trun");
    append_full_box_header(&mut bytes, 0, 0x000001);
    append_u32(&mut bytes, u32::MAX);
    append_u32(&mut bytes, 0);
    finish_box(&mut bytes, track_run);

    finish_box(&mut bytes, track_fragment);
    finish_box(&mut bytes, movie_fragment);

    let fragment = parse_fragment(&bytes).unwrap();
    assert_eq!(fragment.track_runs.len(), 1);
    assert_eq!(fragment.total_sample_count(), u32::MAX as usize);

    let mut samples = FragmentSampleIterator::new(fragment);
    assert!(samples.has_next());
    let first = samples.peek();
    samples.advance();
    assert!(samples.has_next());
    let second = samples.peek();
    assert_eq!(first.data_size, 1);
    assert_eq!(second.data_position, first.data_position + 1);
    assert_eq!(
        second.decode_timestamp - first.decode_timestamp,
        Duration::from_time_units(1, 1, 1_000)
    );
}

#[test]
fn rejects_track_run_samples_taken_entirely_from_an_empty_default_size() {
    let mut bytes = Vec::new();
    let movie_fragment = begin_box(&mut bytes, b"moof");
    append_movie_fragment_header(&mut bytes);
    let track_fragment = begin_box(&mut bytes, b"traf");

    let track_fragment_header = begin_box(&mut bytes, b"tfhd");
    append_full_box_header(&mut bytes, 0, 0x000010); // default sample size
    append_u32(&mut bytes, 1);
    append_u32(&mut bytes, 0);
    finish_box(&mut bytes, track_fragment_header);

    let track_run = begin_box(&mut bytes, b"trun");
    append_full_box_header(&mut bytes, 0, 0x000001);
    append_u32(&mut bytes, u32::MAX);
    append_u32(&mut bytes, 0);
    finish_box(&mut bytes, track_run);

    finish_box(&mut bytes, track_fragment);
    finish_box(&mut bytes, movie_fragment);

    let result = parse_fragment(&bytes);
    assert!(result.is_err());
    assert_eq!(result.unwrap_err().category(), DecoderErrorCategory::Corrupted);
}

#[test]
fn resolves_negative_composition_offsets_from_a_version_0_track_run() {
    let mut bytes = Vec::new();
    let movie_fragment = begin_box(&mut bytes, b"moof");
    append_movie_fragment_header(&mut bytes);
    let track_fragment = begin_box(&mut bytes, b"traf");

    let track_fragment_header = begin_box(&mut bytes, b"tfhd");
    append_full_box_header(&mut bytes, 0, 0);
    append_u32(&mut bytes, 1);
    finish_box(&mut bytes, track_fragment_header);

    let decode_time = begin_box(&mut bytes, b"tfdt");
    append_full_box_header(&mut bytes, 0, 0);
    append_u32(&mut bytes, 10);
    finish_box(&mut bytes, decode_time);

    let track_run = begin_box(&mut bytes, b"trun");
    append_full_box_header(&mut bytes, 0, 0x000801); // data offset, composition offsets
    append_u32(&mut bytes, 2);
    append_u32(&mut bytes, 0);
    append_u32(&mut bytes, 2);
    append_u32(&mut bytes, -1i32 as u32);
    finish_box(&mut bytes, track_run);

    finish_box(&mut bytes, track_fragment);
    finish_box(&mut bytes, movie_fragment);

    let fragment = parse_fragment(&bytes).unwrap();
    let mut samples = FragmentSampleIterator::new(fragment);
    assert_eq!(samples.peek().presentation_timestamp, Duration::from_milliseconds(12));
    samples.advance();
    assert_eq!(samples.peek().presentation_timestamp, Duration::from_milliseconds(10));
}

#[test]
fn rejects_overflowing_track_run_data_position() {
    let mut bytes = Vec::new();
    let movie_fragment = begin_box(&mut bytes, b"moof");
    append_movie_fragment_header(&mut bytes);
    let track_fragment = begin_box(&mut bytes, b"traf");

    let track_fragment_header = begin_box(&mut bytes, b"tfhd");
    append_full_box_header(&mut bytes, 0, 0x000001);
    append_u32(&mut bytes, 1);
    append_u64(&mut bytes, u64::MAX);
    finish_box(&mut bytes, track_fragment_header);

    let decode_time = begin_box(&mut bytes, b"tfdt");
    append_full_box_header(&mut bytes, 0, 0);
    append_u32(&mut bytes, 0);
    finish_box(&mut bytes, decode_time);

    let track_run = begin_box(&mut bytes, b"trun");
    append_full_box_header(&mut bytes, 0, 0x000001);
    append_u32(&mut bytes, 0);
    append_u32(&mut bytes, i32::MAX as u32);
    finish_box(&mut bytes, track_run);

    finish_box(&mut bytes, track_fragment);
    finish_box(&mut bytes, movie_fragment);

    assert!(parse_fragment(&bytes).is_err());
}

#[test]
fn rejects_conflicting_track_run_sample_flags() {
    let mut bytes = Vec::new();
    let movie_fragment = begin_box(&mut bytes, b"moof");
    append_movie_fragment_header(&mut bytes);
    let track_fragment = begin_box(&mut bytes, b"traf");

    let track_fragment_header = begin_box(&mut bytes, b"tfhd");
    append_full_box_header(&mut bytes, 0, 0x020000);
    append_u32(&mut bytes, 1);
    finish_box(&mut bytes, track_fragment_header);

    let decode_time = begin_box(&mut bytes, b"tfdt");
    append_full_box_header(&mut bytes, 0, 0);
    append_u32(&mut bytes, 0);
    finish_box(&mut bytes, decode_time);

    let track_run = begin_box(&mut bytes, b"trun");
    append_full_box_header(&mut bytes, 0, 0x000001 | 0x000004 | 0x000400);
    append_u32(&mut bytes, 1);
    append_u32(&mut bytes, 0);
    append_u32(&mut bytes, 0);
    append_u32(&mut bytes, 0);
    finish_box(&mut bytes, track_run);

    finish_box(&mut bytes, track_fragment);
    finish_box(&mut bytes, movie_fragment);

    assert!(parse_fragment(&bytes).is_err());
}

#[test]
fn rejects_unsupported_track_run_version() {
    let mut bytes = Vec::new();
    let movie_fragment = begin_box(&mut bytes, b"moof");
    append_movie_fragment_header(&mut bytes);
    let track_fragment = begin_box(&mut bytes, b"traf");

    let track_fragment_header = begin_box(&mut bytes, b"tfhd");
    append_full_box_header(&mut bytes, 0, 0x020000);
    append_u32(&mut bytes, 1);
    finish_box(&mut bytes, track_fragment_header);

    let decode_time = begin_box(&mut bytes, b"tfdt");
    append_full_box_header(&mut bytes, 0, 0);
    append_u32(&mut bytes, 0);
    finish_box(&mut bytes, decode_time);

    let track_run = begin_box(&mut bytes, b"trun");
    append_full_box_header(&mut bytes, 2, 0x000001);
    append_u32(&mut bytes, 0);
    append_u32(&mut bytes, 0);
    finish_box(&mut bytes, track_run);

    finish_box(&mut bytes, track_fragment);
    finish_box(&mut bytes, movie_fragment);

    assert!(parse_fragment(&bytes).is_err());
}

#[test]
fn rejects_track_fragment_decode_time_after_a_track_run() {
    let mut bytes = Vec::new();
    let movie_fragment = begin_box(&mut bytes, b"moof");
    append_movie_fragment_header(&mut bytes);
    let track_fragment = begin_box(&mut bytes, b"traf");

    let track_fragment_header = begin_box(&mut bytes, b"tfhd");
    append_full_box_header(&mut bytes, 0, 0x020000);
    append_u32(&mut bytes, 1);
    finish_box(&mut bytes, track_fragment_header);

    let track_run = begin_box(&mut bytes, b"trun");
    append_full_box_header(&mut bytes, 0, 0x000001);
    append_u32(&mut bytes, 1);
    append_u32(&mut bytes, 0);
    finish_box(&mut bytes, track_run);

    let decode_time = begin_box(&mut bytes, b"tfdt");
    append_full_box_header(&mut bytes, 0, 0);
    append_u32(&mut bytes, 1_000);
    finish_box(&mut bytes, decode_time);

    let track_run = begin_box(&mut bytes, b"trun");
    append_full_box_header(&mut bytes, 0, 0x000001);
    append_u32(&mut bytes, 1);
    append_u32(&mut bytes, 1);
    finish_box(&mut bytes, track_run);

    finish_box(&mut bytes, track_fragment);
    finish_box(&mut bytes, movie_fragment);

    assert!(parse_fragment(&bytes).is_err());
}

#[test]
fn rejects_movie_fragment_without_header() {
    let mut bytes = Vec::new();
    let movie_fragment = begin_box(&mut bytes, b"moof");
    let track_fragment = begin_box(&mut bytes, b"traf");

    let track_fragment_header = begin_box(&mut bytes, b"tfhd");
    append_full_box_header(&mut bytes, 0, 0x020000);
    append_u32(&mut bytes, 1);
    finish_box(&mut bytes, track_fragment_header);

    let decode_time = begin_box(&mut bytes, b"tfdt");
    append_full_box_header(&mut bytes, 0, 0);
    append_u32(&mut bytes, 0);
    finish_box(&mut bytes, decode_time);

    finish_box(&mut bytes, track_fragment);
    finish_box(&mut bytes, movie_fragment);

    assert!(parse_fragment(&bytes).is_err());
}

#[test]
fn rejects_zero_timescales() {
    let mut zero_movie_timescale = Vec::new();
    append_movie_box(&mut zero_movie_timescale, false, false, 0, 1_000);
    assert!(parse_movie(&zero_movie_timescale).is_err());

    let mut zero_track_timescale = Vec::new();
    append_movie_box(&mut zero_track_timescale, false, false, 1_000, 0);
    assert!(parse_movie(&zero_track_timescale).is_err());
}

#[test]
fn parses_version_2_audio_sample_entry_fields() {
    let mut bytes = Vec::new();
    append_version_2_audio_movie(&mut bytes);

    let movie = parse_movie(&bytes).unwrap();
    let sample_entries = &movie.tracks.get(1).unwrap().sample_entries;
    assert_eq!(sample_entries.len(), 2);
    let audio = sample_entries[0].audio.unwrap();
    assert_eq!(audio.channel_count, 6);
    assert_eq!(audio.bits_per_sample, 24);
    assert_eq!(audio.sample_rate, 96_000);
    assert_eq!(sample_entries[1].audio.unwrap().sample_rate, 48_000);
}

#[test]
fn parses_vp_codec_configuration_box() {
    let mut bytes = Vec::new();
    append_video_movie(
        &mut bytes,
        b"vp09",
        &append_vp9_configuration_box,
        ColourBoxOrder::None,
        None,
        false,
    );
    let entry = parse_only_sample_entry(&bytes);

    assert!(entry.parsed_codec.is_some());
    let parsed_codec = entry.parsed_codec.unwrap();
    assert_eq!(parsed_codec.codec_id(), CodecID::VP9);
    let parameters = parsed_codec.vp9_parameters().unwrap();
    assert_eq!(parameters.profile, 2);
    assert_eq!(parameters.level, Some(31));
    assert_eq!(parameters.bit_depth, 10);

    // Without a colour information box, the configuration record supplies the color.
    assert!(entry.cicp.is_some());
    assert_eq!(entry.cicp.unwrap().color_primaries(), ColorPrimaries::BT2020);
    assert_eq!(
        entry.cicp.unwrap().transfer_characteristics(),
        TransferCharacteristics::SMPTE2084
    );
}

fn append_vp9_configuration_box_and_quicktime_terminator(bytes: &mut Vec<u8>) {
    append_vp9_configuration_box(bytes);
    append_u32(bytes, 0);
}

fn append_vp9_configuration_box_and_three_trailing_bytes(bytes: &mut Vec<u8>) {
    append_vp9_configuration_box(bytes);
    bytes.push(1);
    bytes.push(2);
    bytes.push(3);
}

#[test]
fn skips_trailing_bytes_too_short_for_a_box_at_the_end_of_a_sample_entry() {
    let append_configuration_boxes: [fn(&mut Vec<u8>); 2] = [
        append_vp9_configuration_box_and_quicktime_terminator,
        append_vp9_configuration_box_and_three_trailing_bytes,
    ];
    for append_configuration_box in append_configuration_boxes {
        let mut bytes = Vec::new();
        append_video_movie(
            &mut bytes,
            b"vp09",
            &append_configuration_box,
            ColourBoxOrder::None,
            None,
            false,
        );
        let entry = parse_only_sample_entry(&bytes);

        assert!(entry.parsed_codec.is_some());
        assert_eq!(entry.parsed_codec.unwrap().vp9_parameters().unwrap().profile, 2);
    }
}

#[test]
fn leaves_the_streamer_at_the_parent_end_after_trailing_bytes_too_short_for_a_box() {
    let mut bytes = Vec::new();
    let parent = begin_box(&mut bytes, b"moof");
    let child = begin_box(&mut bytes, b"free");
    finish_box(&mut bytes, child);
    bytes.push(1);
    bytes.push(2);
    bytes.push(3);
    finish_box(&mut bytes, parent);
    append_u32(&mut bytes, 0); // Whatever follows the parent.

    let mut cursor = ReadonlyBytesCursor::new(&bytes);
    let mut streamer = Streamer::new(&mut cursor);
    let header = Reader::read_box_header(&mut streamer).unwrap();
    let mut child_count = 0usize;
    Reader::parse_child_boxes(&mut streamer, &header, IsTopLevel::No, |_, _| {
        child_count += 1;
        Ok(ControlFlow::Continue(()))
    })
    .unwrap();
    assert_eq!(child_count, 1);
    assert_eq!(streamer.position(), header.end_position().unwrap());
}

#[test]
fn colour_information_box_overrides_the_vp_configuration_box_in_either_order() {
    for order in [ColourBoxOrder::BeforeConfiguration, ColourBoxOrder::AfterConfiguration] {
        let mut bytes = Vec::new();
        append_video_movie(&mut bytes, b"vp09", &append_vp9_configuration_box, order, None, false);
        let entry = parse_only_sample_entry(&bytes);

        assert!(entry.cicp.is_some());
        assert_eq!(entry.cicp.unwrap().color_primaries(), ColorPrimaries::BT709);
        assert_eq!(
            entry.cicp.unwrap().transfer_characteristics(),
            TransferCharacteristics::BT709
        );

        // The configuration record is still read for the codec parameters.
        assert!(entry.parsed_codec.is_some());
        assert_eq!(entry.parsed_codec.unwrap().vp9_parameters().unwrap().profile, 2);
    }
}

#[test]
fn colour_information_box_code_points_wider_than_a_byte_are_reserved_instead_of_truncated() {
    let mut bytes = Vec::new();
    append_video_movie(
        &mut bytes,
        b"vp09",
        &append_vp9_configuration_and_wide_colour_information_boxes,
        ColourBoxOrder::None,
        None,
        false,
    );
    let entry = parse_only_sample_entry(&bytes);

    assert!(entry.cicp.is_some());
    assert_eq!(entry.cicp.unwrap().color_primaries(), ColorPrimaries::BT2020);
    assert_eq!(
        entry.cicp.unwrap().transfer_characteristics(),
        TransferCharacteristics::SMPTE2084
    );
    assert_eq!(
        entry.cicp.unwrap().matrix_coefficients(),
        MatrixCoefficients::BT2020NonConstantLuminance
    );
}

#[test]
fn parses_mastering_display_colour_volume_and_content_light_level_boxes() {
    let mut bytes = Vec::new();
    append_video_movie(
        &mut bytes,
        b"vp09",
        &append_vp9_configuration_and_high_dynamic_range_boxes,
        ColourBoxOrder::None,
        None,
        false,
    );
    let entry = parse_only_sample_entry(&bytes);

    assert!(entry.content_light_level_information.is_some());
    let information = entry.content_light_level_information.unwrap();
    assert_eq!(information.maximum_content_light_level, 1005);
    assert_eq!(information.maximum_frame_average_light_level, 315);

    assert!(entry.mastering_display_color_volume.is_some());
    let volume = entry.mastering_display_color_volume.unwrap();
    expect_approximate(volume.red.x, 0.708);
    expect_approximate(volume.red.y, 0.292);
    expect_approximate(volume.green.x, 0.170);
    expect_approximate(volume.green.y, 0.797);
    expect_approximate(volume.blue.x, 0.131);
    expect_approximate(volume.blue.y, 0.046);
    expect_approximate(volume.white_point.x, 0.3127);
    expect_approximate(volume.white_point.y, 0.3290);
    expect_approximate(volume.maximum_luminance, 1000.0);
    expect_approximate(volume.minimum_luminance, 0.005);
}

#[test]
fn truncated_mastering_display_colour_volume_and_content_light_level_boxes_are_skipped() {
    let mut bytes = Vec::new();
    append_video_movie(
        &mut bytes,
        b"vp09",
        &append_vp9_configuration_and_truncated_high_dynamic_range_boxes,
        ColourBoxOrder::AfterConfiguration,
        None,
        false,
    );
    let entry = parse_only_sample_entry(&bytes);

    assert!(entry.mastering_display_color_volume.is_none());
    assert!(entry.content_light_level_information.is_none());
    assert!(entry.cicp.is_some());
    assert_eq!(entry.cicp.unwrap().color_primaries(), ColorPrimaries::BT709);
}

#[test]
fn parses_av1_configuration_box_color_from_its_sequence_header() {
    let mut bytes = Vec::new();
    append_video_movie(
        &mut bytes,
        b"av01",
        &append_av1_configuration_box,
        ColourBoxOrder::None,
        None,
        false,
    );
    let entry = parse_only_sample_entry(&bytes);

    assert!(entry.parsed_codec.is_some());
    let parsed_codec = entry.parsed_codec.unwrap();
    assert_eq!(parsed_codec.codec_id(), CodecID::AV1);
    assert_eq!(parsed_codec.av1_parameters().unwrap().level, 8);

    assert!(entry.cicp.is_some());
    assert_eq!(entry.cicp.unwrap().color_primaries(), ColorPrimaries::BT2020);
    assert_eq!(
        entry.cicp.unwrap().transfer_characteristics(),
        TransferCharacteristics::SMPTE2084
    );
}

#[test]
fn colour_information_box_overrides_the_av1_configuration_box() {
    let mut bytes = Vec::new();
    append_video_movie(
        &mut bytes,
        b"av01",
        &append_av1_configuration_box,
        ColourBoxOrder::BeforeConfiguration,
        None,
        false,
    );
    let entry = parse_only_sample_entry(&bytes);

    assert!(entry.cicp.is_some());
    assert_eq!(entry.cicp.unwrap().color_primaries(), ColorPrimaries::BT709);
    assert_eq!(
        entry.cicp.unwrap().transfer_characteristics(),
        TransferCharacteristics::BT709
    );
}

#[test]
fn rejects_a_configuration_box_that_disagrees_with_the_sample_entry_format() {
    // An AV1 configuration record under a VP9 sample entry, and the reverse.
    let mut vp9_entry_with_av1_configuration = Vec::new();
    append_video_movie(
        &mut vp9_entry_with_av1_configuration,
        b"vp09",
        &append_av1_configuration_box,
        ColourBoxOrder::None,
        None,
        false,
    );
    assert!(parse_movie(&vp9_entry_with_av1_configuration).is_err());

    let mut av1_entry_with_vp9_configuration = Vec::new();
    append_video_movie(
        &mut av1_entry_with_vp9_configuration,
        b"av01",
        &append_vp9_configuration_box,
        ColourBoxOrder::None,
        None,
        false,
    );
    assert!(parse_movie(&av1_entry_with_vp9_configuration).is_err());
}

#[test]
fn rejects_audio_configuration_boxes_under_sample_entries_of_another_format() {
    let append_aac_elementary_stream_descriptor_box = |bytes: &mut Vec<u8>| {
        let esds = begin_box(bytes, b"esds");
        append_full_box_header(bytes, 0, 0);
        bytes.push(3); // ES_Descriptor
        bytes.push(22);
        append_u16(bytes, 1); // ES_ID
        bytes.push(0); // flags
        bytes.push(4); // DecoderConfigDescriptor
        bytes.push(17);
        bytes.push(0x40); // MPEG-4 Audio
        bytes.push(0x15); // audio stream type, reserved bit
        bytes.push(0);
        append_u16(bytes, 0); // bufferSizeDB
        append_u32(bytes, 160_000);
        append_u32(bytes, 160_000);
        bytes.push(5); // DecoderSpecificInfo
        bytes.push(2);
        bytes.push(0x11);
        bytes.push(0x90);
        finish_box(bytes, esds);
    };
    let mut avc_entry_with_elementary_stream_descriptor = Vec::new();
    append_video_movie(
        &mut avc_entry_with_elementary_stream_descriptor,
        b"avc1",
        &append_aac_elementary_stream_descriptor_box,
        ColourBoxOrder::None,
        None,
        false,
    );
    assert!(parse_movie(&avc_entry_with_elementary_stream_descriptor).is_err());

    let mut aac_entry_with_opus_configuration = Vec::new();
    append_audio_movie(
        &mut aac_entry_with_opus_configuration,
        48_000,
        48_000,
        2,
        Some(&|bytes: &mut Vec<u8>| {
            let configuration = begin_box(bytes, b"dOps");
            bytes.push(0); // version
            bytes.push(2); // channel count
            append_u16(bytes, 312); // pre-skip
            append_u32(bytes, 48_000);
            append_u16(bytes, 0); // output gain
            bytes.push(0); // channel mapping family
            finish_box(bytes, configuration);
        }),
    );
    assert!(parse_movie(&aac_entry_with_opus_configuration).is_err());

    let mut aac_entry_with_flac_configuration = Vec::new();
    append_audio_movie(
        &mut aac_entry_with_flac_configuration,
        48_000,
        48_000,
        2,
        Some(&|bytes: &mut Vec<u8>| {
            let configuration = begin_box(bytes, b"dfLa");
            append_full_box_header(bytes, 0, 0);
            finish_box(bytes, configuration);
        }),
    );
    assert!(parse_movie(&aac_entry_with_flac_configuration).is_err());

    let mut aac_entry_with_elementary_stream_descriptor = Vec::new();
    append_audio_movie(
        &mut aac_entry_with_elementary_stream_descriptor,
        48_000,
        48_000,
        2,
        Some(&append_aac_elementary_stream_descriptor_box),
    );
    let movie = parse_movie(&aac_entry_with_elementary_stream_descriptor).unwrap();
    let entry = movie.tracks.get(1).unwrap().sample_entries.first().unwrap();
    assert_eq!(entry.codec_id, CodecID::AAC);
}

#[test]
fn accepts_a_vp_configuration_box_under_a_vp8_sample_entry() {
    // The VP configuration box is shared by VP8 and VP9, so it is not a mismatch under either.
    let mut bytes = Vec::new();
    append_video_movie(
        &mut bytes,
        b"vp08",
        &append_vp9_configuration_box,
        ColourBoxOrder::None,
        None,
        false,
    );
    assert!(parse_movie(&bytes).is_ok());
}

#[test]
fn rejects_a_configuration_box_past_the_codec_configuration_limit() {
    let mut bytes = Vec::new();
    let append_oversized_configuration_box = |bytes: &mut Vec<u8>| {
        let configuration = begin_box(bytes, b"av1C");
        bytes.resize(bytes.len() + MAX_CODEC_CONFIGURATION_SIZE + 1, 0);
        finish_box(bytes, configuration);
    };
    append_video_movie(
        &mut bytes,
        b"av01",
        &append_oversized_configuration_box,
        ColourBoxOrder::None,
        None,
        false,
    );
    let result = parse_movie(&bytes);
    assert!(result.is_err());
    assert_eq!(result.unwrap_err().category(), DecoderErrorCategory::Corrupted);
}

#[test]
fn reads_empty_metadata_strings_without_consuming_input() {
    let bytes = vec![b'a'];
    let mut cursor = ReadonlyBytesCursor::new(&bytes);
    let mut streamer = Streamer::new(&mut cursor);
    assert!(streamer.read_null_terminated_string(0).unwrap().is_empty());
    assert_eq!(streamer.position(), 0);
    assert_eq!(streamer.read_null_terminated_string(1).unwrap(), "a");
    assert!(streamer.read_null_terminated_string(0).unwrap().is_empty());
}

#[test]
fn rejects_null_terminated_strings_past_the_metadata_string_limit() {
    let bytes = vec![b'a'; MAX_METADATA_STRING_SIZE + 1];

    let mut cursor = ReadonlyBytesCursor::new(&bytes);
    let mut streamer = Streamer::new(&mut cursor);
    let string = streamer.read_null_terminated_string(MAX_METADATA_STRING_SIZE).unwrap();
    assert_eq!(string.len(), MAX_METADATA_STRING_SIZE);

    let mut oversized_cursor = ReadonlyBytesCursor::new(&bytes);
    let mut oversized_streamer = Streamer::new(&mut oversized_cursor);
    let result = oversized_streamer.read_null_terminated_string(MAX_METADATA_STRING_SIZE + 1);
    assert!(result.is_err());
    assert_eq!(result.unwrap_err().category(), DecoderErrorCategory::Corrupted);
}

#[test]
fn uses_first_edit_list_entry_for_presentation_offset() {
    for version in [0u8, 1] {
        for first_media_time in [-1i64, 123] {
            let mut bytes = Vec::new();
            let movie_box = begin_box(&mut bytes, b"moov");
            let track_start = bytes.len();
            append_minimal_track(&mut bytes, false, false, 1_000);
            let edit = begin_box(&mut bytes, b"edts");
            let edit_list = begin_box(&mut bytes, b"elst");
            append_full_box_header(&mut bytes, version, 0);
            append_u32(&mut bytes, 2);
            for media_time in [first_media_time, 456i64] {
                if version == 0 {
                    append_u32(&mut bytes, 125);
                    append_u32(&mut bytes, media_time as u32);
                } else {
                    append_u64(&mut bytes, 125);
                    append_u64(&mut bytes, media_time as u64);
                }
                append_u16(&mut bytes, 1);
                append_u16(&mut bytes, 0);
            }
            finish_box(&mut bytes, edit_list);
            finish_box(&mut bytes, edit);
            let track_size = (bytes.len() - track_start) as u32;
            patch_u32(&mut bytes, track_start, track_size);
            finish_box(&mut bytes, movie_box);

            let mut cursor = ReadonlyBytesCursor::new(&bytes);
            let mut streamer = Streamer::new(&mut cursor);
            let header = Reader::read_box_header(&mut streamer).unwrap();
            let movie = Reader::parse_movie_box(&mut streamer, &header).unwrap();
            let offset = movie.tracks.get(1).unwrap().composition_to_presentation_offset;
            assert_eq!(offset, if first_media_time < 0 { 0 } else { -first_media_time });
            assert_eq!(streamer.position(), bytes.len());
        }
    }
}

#[test]
fn rejects_truncated_multi_entry_edit_list() {
    for version in [0u8, 1] {
        let mut bytes = Vec::new();
        let movie_box = begin_box(&mut bytes, b"moov");
        let track_start = bytes.len();
        append_minimal_track(&mut bytes, false, false, 1_000);
        let edit = begin_box(&mut bytes, b"edts");
        let edit_list = begin_box(&mut bytes, b"elst");
        append_full_box_header(&mut bytes, version, 0);
        append_u32(&mut bytes, 2);
        append_u64(&mut bytes, 0);
        append_u32(&mut bytes, 0);
        finish_box(&mut bytes, edit_list);
        finish_box(&mut bytes, edit);
        let track_size = (bytes.len() - track_start) as u32;
        patch_u32(&mut bytes, track_start, track_size);
        finish_box(&mut bytes, movie_box);

        assert!(parse_movie(&bytes).is_err());
    }
}

#[test]
fn an_audio_track_carrying_no_codec_configuration_is_described_by_its_own_fields() {
    // A track whose Elementary Stream Descriptor Box is absent states its sample rate and channel
    // count and nothing of the codec that decodes it.
    let mut bytes = Vec::new();
    append_audio_movie(&mut bytes, 48_000, 48_000, 2, None);
    let movie = parse_movie(&bytes).unwrap();

    let entries = &movie.tracks.get(1).unwrap().sample_entries;
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].codec_id, CodecID::AAC);

    // An Audio Specific Config of object type 2, sampling frequency index 3 and channel
    // configuration 2: Low Complexity AAC at the 48000 Hz stereo the track declares.
    assert_eq!(entries[0].codec_initialization_data.len(), 2);
    assert_eq!(entries[0].codec_initialization_data[0], 0x11);
    assert_eq!(entries[0].codec_initialization_data[1], 0x90);
}

#[test]
fn an_audio_track_naming_twice_its_timescale_is_described_as_high_efficiency() {
    // Every AAC frame carries 1024 samples of the rate its core is coded at, and a media timescale
    // counts in those samples, so this track decodes to twice the rate it is coded at.
    let mut bytes = Vec::new();
    append_audio_movie(&mut bytes, 24_000, 48_000, 2, None);
    let movie = parse_movie(&bytes).unwrap();

    let entries = &movie.tracks.get(1).unwrap().sample_entries;
    assert_eq!(entries.len(), 1);

    // A 24000 Hz core, followed by the sync extension naming Spectral Band Replication at 48000 Hz.
    assert_eq!(entries[0].codec_initialization_data.len(), 5);
    assert_eq!(entries[0].codec_initialization_data[0], 0x13);
    assert_eq!(entries[0].codec_initialization_data[1], 0x10);
    assert_eq!(entries[0].codec_initialization_data[2], 0x56);
    assert_eq!(entries[0].codec_initialization_data[3], 0xe5);
    assert_eq!(entries[0].codec_initialization_data[4], 0x98);
}

#[test]
fn a_short_video_edit_does_not_truncate_the_reported_track_duration() {
    let mut data = read_test_file("./avc.mp4");
    let edit = data.windows(4).position(|name| name == b"elst").unwrap();
    patch_u32(&mut data, edit + 12, 1000);
    let demuxer = create_demuxer(IncrementallyPopulatedStream::create_from_data(&data));
    let (track, _) = video_track_reader(&demuxer);
    assert_eq!(demuxer.duration_of_track(&track).unwrap(), Duration::from_seconds(2));
}

#[test]
fn avc_mp4_demuxes_to_the_reference_values() {
    let data = read_test_file("./avc.mp4");
    let demuxer = create_demuxer(IncrementallyPopulatedStream::create_from_data(&data));
    assert_eq!(demuxer.name(), "ISOBMFF Demuxer");
    assert_eq!(
        demuxer.total_duration().unwrap(),
        Duration::from_nanoseconds(2_000_000_000)
    );
    assert_eq!(demuxer.earliest_possible_position(), Duration::zero());

    let (track, mut reader) = video_track_reader(&demuxer);
    assert_eq!(track.identifier(), 1);
    assert_eq!(track.label().to_string_lossy(), "VideoHandler");
    assert_eq!(track.language().to_string_lossy(), "und");
    let parameters = track.parsed_codec().h264_parameters().unwrap();
    assert_eq!(
        (
            parameters.profile_idc,
            parameters.constraint_set_flags,
            parameters.level_idc
        ),
        (100, 0, 30)
    );
    assert_eq!(
        (track.video_data().pixel_width, track.video_data().pixel_height),
        (854, 480)
    );
    assert_eq!(
        demuxer.duration_of_track(&track).unwrap(),
        Duration::from_nanoseconds(2_000_000_000)
    );

    let first = reader.get_next_sample_for_track().unwrap();
    assert_eq!(first.presentation_timestamp(), Duration::zero());
    assert_eq!(first.decode_timestamp(), Duration::from_nanoseconds(-80_000_000));
    assert_eq!(first.duration(), Duration::from_nanoseconds(40_000_000));
    assert!(first.is_keyframe());
    assert_eq!(first.data().len(), 97878);
    assert_eq!(
        hexadecimal(first.new_codec_configuration().unwrap()),
        "0164001effe1001e6764001eacd940d83de6fff035503561000003000100000300320f162d9601000668ebe3cb22c0fdf8f800"
    );
    let second = reader.get_next_sample_for_track().unwrap();
    assert_eq!(second.presentation_timestamp(), Duration::from_nanoseconds(160_000_000));
    assert_eq!(second.decode_timestamp(), Duration::from_nanoseconds(-40_000_000));
    assert!(!second.is_keyframe());
    assert_eq!(second.data().len(), 22798);
    assert!(second.new_codec_configuration().is_none());

    // The first quarter of the file, with the rest never arriving.
    let stream = IncrementallyPopulatedStream::create_empty();
    stream.set_expected_size(data.len() as u64);
    stream.add_chunk_at(0, &data[..data.len() / 4]);
    stream.make_missing_data_permanently_unavailable();
    let demuxer = create_demuxer(stream);
    let event_loop = ManuallyPumpedEventLoop::create();
    let delivered = Arc::new(AtomicBool::new(false));
    let delivered_in_handler = delivered.clone();
    demuxer.set_scan_state_change_handler(
        event_loop.handle(),
        Some(Box::new(move |_| delivered_in_handler.store(true, Ordering::SeqCst))),
    );
    assert!(event_loop.pump_until(|| delivered.load(Ordering::SeqCst), TEST_TIME_LIMIT));
    let state = demuxer.scan_state();
    assert!(!state.reached_end_of_stream);
    assert!(!state.resource_is_complete);
    assert_eq!(state.duration, Duration::from_nanoseconds(2_000_000_000));
    assert_eq!(state.track_buffered_ranges.len(), 1);
    let ranges = &state.track_buffered_ranges[0].time_ranges;
    assert_eq!(ranges.size(), 1);
    assert_eq!(ranges[0].start, Duration::zero());
    assert_eq!(ranges[0].end, Duration::from_nanoseconds(200_000_000));
}

#[test]
fn seeking_to_zero_keeps_the_aac_priming_packet() {
    let demuxer = create_demuxer(IncrementallyPopulatedStream::create_from_data(&read_test_file(
        "aac-priming.m4a",
    )));
    let track = demuxer.get_tracks_for_type(TrackType::Audio).unwrap().remove(0);
    let mut reader = demuxer.create_context_for_track(&track).unwrap();
    let first = reader.get_next_sample_for_track().unwrap();
    reader.get_next_sample_for_track().unwrap();
    reader
        .seek_to_most_recent_keyframe(Duration::zero(), DemuxerSeekOptions::Force)
        .unwrap();
    let after_seek = reader.get_next_sample_for_track().unwrap();
    assert_eq!(after_seek.data(), first.data());
    assert_eq!(after_seek.presentation_timestamp().to_time_units(1, 44100), -1024);
}

#[test]
fn truncated_roll_group_headers_are_rejected_before_reading_the_next_box() {
    let mut bytes = read_test_file("aac-priming.m4a");
    let movie = bytes.windows(4).position(|name| name == b"moov").unwrap() - 4;
    for name in [b"sbgp", b"sgpd"] {
        let group = bytes.windows(4).position(|tag| tag == name).unwrap();
        for (version, size) in [(0, 16), (1, 16), (1, 20)] {
            patch_u32(&mut bytes, group - 4, size);
            bytes[group + 4] = version;
            let mut cursor = ReadonlyBytesCursor::new(&bytes[movie..]);
            let mut streamer = Streamer::new(&mut cursor);
            let header = Reader::read_box_header(&mut streamer).unwrap();
            let error = Reader::parse_movie_box(&mut streamer, &header).err().unwrap();
            assert_eq!(error.category(), DecoderErrorCategory::Corrupted);
            assert!(movie + streamer.position() <= group - 4 + size as usize);
        }
    }
}

#[test]
fn audio_roll_distance_moves_the_decode_start_before_the_fast_seek_target() {
    let mut bytes = read_test_file("aac-priming.m4a");
    let sgpd = bytes.windows(4).position(|name| name == b"sgpd").unwrap();
    let sbgp = bytes.windows(4).position(|name| name == b"sbgp").unwrap();
    let target = Duration::from_time_units(2048, 1, 44100);
    for (distance, count, group, first_pts) in [
        (-1i16, 4, 1, 1024),
        (-2, 4, 1, 0),
        (-8, 4, 1, -1024),
        (-1, 3, 1, 2048),
        (-1, 4, 0, 2048),
        (0, 4, 1, 2048),
    ] {
        bytes[sgpd + 20..sgpd + 22].copy_from_slice(&distance.to_be_bytes());
        patch_u32(&mut bytes, sbgp + 16, count);
        patch_u32(&mut bytes, sbgp + 20, group);
        let demuxer = create_demuxer(IncrementallyPopulatedStream::create_from_data(&bytes));
        let track = demuxer.get_tracks_for_type(TrackType::Audio).unwrap().remove(0);
        assert_eq!(
            demuxer.select_fast_seek_target_for_track(&track, target, SeekMode::FastBefore),
            target
        );
        let mut reader = demuxer.create_context_for_track(&track).unwrap();
        reader
            .seek_to_most_recent_keyframe(target, DemuxerSeekOptions::Force)
            .unwrap();
        let first = reader.get_next_sample_for_track().unwrap();
        assert_eq!(first.presentation_timestamp().to_time_units(1, 44100), first_pts);
    }
}

#[test]
fn seeking_to_zero_without_a_roll_group_starts_at_the_sync_sample_at_zero() {
    let mut bytes = read_test_file("aac-priming.m4a");
    let sbgp = bytes.windows(4).position(|name| name == b"sbgp").unwrap();
    bytes[sbgp..sbgp + 4].copy_from_slice(b"free");
    let demuxer = create_demuxer(IncrementallyPopulatedStream::create_from_data(&bytes));
    let track = demuxer.get_tracks_for_type(TrackType::Audio).unwrap().remove(0);
    let mut reader = demuxer.create_context_for_track(&track).unwrap();
    reader
        .seek_to_most_recent_keyframe(Duration::zero(), DemuxerSeekOptions::Force)
        .unwrap();
    assert_eq!(
        reader.get_next_sample_for_track().unwrap().presentation_timestamp(),
        Duration::zero()
    );
}
