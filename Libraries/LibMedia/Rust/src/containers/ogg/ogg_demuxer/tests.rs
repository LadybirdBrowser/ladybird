/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::super::reader::{self, PageHeader};
use super::*;
use crate::incrementally_populated_stream::IncrementallyPopulatedStream;
use crate::media_stream::ReadBlocked;
use crate::test_support::*;
use libaudio_rust::limits::{MAX_AUDIO_SAMPLE_RATE, MIN_AUDIO_SAMPLE_RATE};
use libcore_rust::event_loop_handle::Timer;
use libcore_rust::test_support::ManuallyPumpedEventLoop;
use std::sync::atomic::{AtomicBool, Ordering};

const KIB: usize = 1024;

// sine_opus_1005ms.ogg: 48 kHz mono Opus, 48240 samples after a pre-skip of 312, packets of 960 samples.
const OPUS_PRE_SKIP: i64 = 312;
const OPUS_SAMPLE_COUNT: i64 = 48240;
// theora_vorbis_10fps.ogg: 64x48 Theora at 10 fps with a keyframe every 10 frames, beside 8 kHz mono Vorbis, 3 s.
const THEORA_FRAME_COUNT: usize = 30;

fn read_fixture(path: &str) -> Vec<u8> {
    read_test_file(path)
}

fn demuxer_for(data: &[u8]) -> DecoderErrorOr<Arc<dyn Demuxer>> {
    let stream: Arc<dyn MediaStream> = IncrementallyPopulatedStream::create_from_data(data);
    OggDemuxer::from_stream(&stream)
}

fn demuxer_for_stream(stream: &Arc<IncrementallyPopulatedStream>) -> DecoderErrorOr<Arc<dyn Demuxer>> {
    let stream: Arc<dyn MediaStream> = stream.clone();
    OggDemuxer::from_stream(&stream)
}

fn track_of_type(demuxer: &dyn Demuxer, r#type: TrackType) -> (Track, Box<dyn DemuxerTrackReader>) {
    let track = demuxer.get_preferred_track_for_type(r#type).unwrap();
    assert!(track.is_some());
    let track = track.unwrap();
    let reader = demuxer.create_context_for_track(&track).unwrap();
    (track, reader)
}

fn time_of_sample(sample: i64, sample_rate: u32) -> Duration {
    Duration::from_time_units(sample, 1, sample_rate)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FrameIdentity {
    timestamp: Duration,
    byte_count: usize,
}

fn read_every_frame(reader: &mut dyn DemuxerTrackReader) -> Vec<CodedFrame> {
    let mut frames = Vec::new();
    loop {
        let frame = reader.get_next_sample_for_track();
        match frame {
            Err(error) => {
                assert_eq!(error.category(), DecoderErrorCategory::EndOfStream);
                break;
            }
            Ok(frame) => frames.push(frame),
        }
    }
    frames
}

fn identities_of(frames: &[CodedFrame]) -> Vec<FrameIdentity> {
    frames
        .iter()
        .map(|frame| FrameIdentity {
            timestamp: frame.presentation_timestamp(),
            byte_count: frame.data().len(),
        })
        .collect()
}

fn spin_until_or_deadline(event_loop: &ManuallyPumpedEventLoop, condition: impl FnMut() -> bool) -> bool {
    event_loop.pump_until(condition, Duration::from_seconds(5))
}

fn page_headers(data: &[u8]) -> Vec<PageHeader> {
    let stream = IncrementallyPopulatedStream::create_from_data(data);
    let mut pages = PageIterator::new(stream.create_cursor(), 0);
    let mut headers = Vec::new();
    while pages.position() < data.len() {
        headers.push(pages.read_next_page().unwrap().header);
    }
    headers
}

fn packet_page(sequence_number: u32, continues_packet: bool, segment_sizes: &[u8]) -> Page {
    let mut payload_size: usize = 0;
    for &size in segment_sizes {
        payload_size += usize::from(size);
    }
    Page {
        header: PageHeader {
            flags: if continues_packet { 1 } else { 0 },
            sequence_number,
            ..Default::default()
        },
        segment_sizes: segment_sizes.into(),
        payload: vec![sequence_number as u8; payload_size].into_boxed_slice(),
    }
}

#[test]
fn packet_assembly_handles_empty_packets_and_continuations() {
    let mut assembler = PacketAssembler::default();
    let first_page = packet_page(0, false, &[0, 255, 0, 255]);
    let mut packets = assembler.take_completed_packets(&first_page).unwrap();
    assert_eq!(packets.len(), 2);
    assert!(packets[0].is_empty());
    assert_eq!(packets[1].len(), 255);

    let middle_page = packet_page(1, true, &[255]);
    assert!(assembler.take_completed_packets(&middle_page).unwrap().is_empty());
    let final_page = packet_page(2, true, &[0, 1]);
    packets = assembler.take_completed_packets(&final_page).unwrap();
    assert_eq!(packets.len(), 2);
    assert_eq!(packets[0].len(), 510);
    assert_eq!(packets[0][0], 0);
    assert_eq!(packets[0][255], 1);
    assert_eq!(packets[1].len(), 1);
    assert_eq!(packets[1][0], 2);
}

#[test]
fn packet_assembly_discards_a_continuation_after_a_missing_page() {
    let mut assembler = PacketAssembler::default();
    assert!(
        assembler
            .take_completed_packets(&packet_page(0, false, &[255]))
            .unwrap()
            .is_empty()
    );
    let mut packets = assembler
        .take_completed_packets(&packet_page(2, true, &[1, 2]))
        .unwrap();
    assert_eq!(packets.len(), 1);
    assert_eq!(packets[0].len(), 2);

    assembler.reset();
    packets = assembler
        .take_completed_packets(&packet_page(2, true, &[1, 2]))
        .unwrap();
    assert_eq!(packets.len(), 1);
    assert_eq!(packets[0].len(), 2);
}

#[test]
fn packet_assembly_preserves_continuity_across_sequence_number_wraparound() {
    let mut assembler = PacketAssembler::default();
    assert!(
        assembler
            .take_completed_packets(&packet_page(u32::MAX, false, &[255]))
            .unwrap()
            .is_empty()
    );
    let packets = assembler.take_completed_packets(&packet_page(0, true, &[1])).unwrap();
    assert_eq!(packets.len(), 1);
    assert_eq!(packets[0].len(), 256);
}

#[test]
fn buffered_scan_resynchronizes_after_an_invalid_header_near_the_end() {
    let event_loop = ManuallyPumpedEventLoop::create();
    let mut data = read_fixture("buffered-ranges/tone_vorbis.ogg");
    let headers = page_headers(&data);
    let damaged_position = headers[headers.len() - 2].position;
    assert!(data.len() - damaged_position < reader::MAXIMUM_PAGE_SIZE);
    data[damaged_position] = b'X';
    let demuxer = demuxer_for(&data).unwrap();
    demuxer.set_scan_state_change_handler(event_loop.handle(), Some(Box::new(|_| {})));
    let expected_end = time_of_sample(headers.last().unwrap().granule_position, 44100);
    assert!(spin_until_or_deadline(&event_loop, || {
        demuxer.scan_state().buffered_ranges().highest_end_time() == expected_end
    }));
}

#[test]
fn buffered_scan_reaches_the_pages_after_megabytes_of_junk() {
    let event_loop = ManuallyPumpedEventLoop::create();
    let fixture_data = read_fixture("buffered-ranges/tone_vorbis.ogg");
    let headers = page_headers(&fixture_data);
    let junk_position = headers[headers.len() / 2].position;
    let mut data = fixture_data[..junk_position].to_vec();
    data.resize(data.len() + 10 * MIB, 0);
    data.extend_from_slice(&fixture_data[junk_position..]);

    let demuxer = demuxer_for(&data).unwrap();
    demuxer.set_scan_state_change_handler(event_loop.handle(), Some(Box::new(|_| {})));
    let expected_end = time_of_sample(headers.last().unwrap().granule_position, 44100);
    assert!(spin_until_or_deadline(&event_loop, || {
        demuxer.scan_state().buffered_ranges().highest_end_time() == expected_end
    }));
}

#[test]
fn buffered_scan_retries_a_page_after_junk_that_was_cut_off_by_the_buffered_range() {
    let event_loop = ManuallyPumpedEventLoop::create();
    let fixture_data = read_fixture("buffered-ranges/tone_vorbis.ogg");
    let headers = page_headers(&fixture_data);
    let last_page = headers[headers.len() - 1];
    let mut data = fixture_data[..last_page.position].to_vec();
    data.resize(data.len() + MIB, 0);
    let cut_page_position = data.len();
    data.extend_from_slice(&fixture_data[last_page.position..]);
    let split_position = cut_page_position + last_page.byte_size / 2;

    let stream = IncrementallyPopulatedStream::create_empty();
    stream.add_chunk_at(0, &data[..split_position]);
    let demuxer = demuxer_for_stream(&stream).unwrap();
    demuxer.set_scan_state_change_handler(event_loop.handle(), Some(Box::new(|_| {})));
    let preceding_page_end = time_of_sample(headers[headers.len() - 2].granule_position, 44100);
    assert!(spin_until_or_deadline(&event_loop, || {
        demuxer.scan_state().duration == preceding_page_end
    }));

    stream.add_chunk_at(split_position as u64, &data[split_position..]);
    stream.close();
    let expected_end = time_of_sample(last_page.granule_position, 44100);
    assert!(spin_until_or_deadline(&event_loop, || {
        demuxer.scan_state().buffered_ranges().highest_end_time() == expected_end
    }));
}

#[test]
fn buffered_scan_waits_for_a_partial_page_to_finish() {
    let event_loop = ManuallyPumpedEventLoop::create();
    let data = read_fixture("buffered-ranges/tone_vorbis.ogg");
    let headers = page_headers(&data);
    let partial_page = headers[headers.len() - 2];
    let expected_end = time_of_sample(headers.last().unwrap().granule_position, 44100);
    for split_position in [
        partial_page.position + 12,
        partial_page.position + partial_page.byte_size / 2,
    ] {
        let stream = IncrementallyPopulatedStream::create_empty();
        stream.add_chunk_at(0, &data[..split_position]);
        let demuxer = demuxer_for_stream(&stream).unwrap();
        demuxer.set_scan_state_change_handler(event_loop.handle(), Some(Box::new(|_| {})));
        let preceding_page_end = time_of_sample(headers[headers.len() - 3].granule_position, 44100);
        assert!(spin_until_or_deadline(&event_loop, || {
            demuxer.scan_state().duration == preceding_page_end
        }));

        stream.add_chunk_at(split_position as u64, &data[split_position..]);
        stream.close();
        assert!(spin_until_or_deadline(&event_loop, || {
            demuxer.scan_state().duration == expected_end
        }));
    }
}

#[test]
fn buffered_scan_connects_a_previously_isolated_link() {
    let event_loop = ManuallyPumpedEventLoop::create();
    let data = read_fixture("Ogg/chained_opus_then_vorbis.ogg");
    let headers = page_headers(&data);
    let first_link_end_page = headers[3];
    let stream = IncrementallyPopulatedStream::create_empty();
    stream.add_chunk_at(0, &data[..first_link_end_page.position]);
    stream.add_chunk_at(
        first_link_end_page.end_position() as u64,
        &data[first_link_end_page.end_position()..],
    );
    let demuxer = demuxer_for_stream(&stream).unwrap();
    demuxer.set_scan_state_change_handler(event_loop.handle(), Some(Box::new(|_| {})));
    assert!(spin_until_or_deadline(&event_loop, || {
        !demuxer.scan_state().buffered_ranges().is_empty()
    }));

    stream.add_chunk_at(
        first_link_end_page.position as u64,
        &data[first_link_end_page.position..],
    );
    stream.close();
    let expected_end = time_of_sample(OPUS_SAMPLE_COUNT, 48000) + Duration::from_seconds(1);
    assert!(spin_until_or_deadline(&event_loop, || {
        demuxer.scan_state().duration == expected_end
    }));
    let (_track, mut reader) = track_of_type(&*demuxer, TrackType::Audio);
    reader
        .seek_to_most_recent_keyframe(Duration::from_milliseconds(1500), DemuxerSeekOptions::None)
        .unwrap();
    assert_eq!(reader.get_next_sample_for_track().unwrap().codec_id(), CodecID::Vorbis);
}

#[test]
fn buffered_scan_merges_concurrent_streams_discovered_separately() {
    let event_loop = ManuallyPumpedEventLoop::create();
    let mut data = read_fixture("buffered-ranges/tone_vorbis.ogg");
    let first_link_headers = page_headers(&data);
    let first_link_duration = time_of_sample(first_link_headers.last().unwrap().granule_position, 44100);
    let second_link = read_fixture("Ogg/theora_vorbis_10fps.ogg");
    let second_link_headers = page_headers(&second_link);
    let missing_byte_position = data.len() + second_link_headers[0].end_position() - 1;
    data.extend_from_slice(&second_link);
    let stream = IncrementallyPopulatedStream::create_empty();
    stream.add_chunk_at(0, &data[..missing_byte_position]);
    stream.add_chunk_at(missing_byte_position as u64 + 1, &data[missing_byte_position + 1..]);
    let demuxer = demuxer_for_stream(&stream).unwrap();
    demuxer.set_scan_state_change_handler(event_loop.handle(), Some(Box::new(|_| {})));
    assert!(spin_until_or_deadline(&event_loop, || {
        demuxer.scan_state().duration == first_link_duration
    }));

    stream.add_chunk_at(missing_byte_position as u64, &data[missing_byte_position..]);
    stream.close();
    assert!(spin_until_or_deadline(&event_loop, || {
        demuxer.scan_state().duration == first_link_duration + Duration::from_seconds(3)
    }));
    let (_track, mut reader) = track_of_type(&*demuxer, TrackType::Audio);
    reader
        .seek_to_most_recent_keyframe(
            first_link_duration + Duration::from_milliseconds(1500),
            DemuxerSeekOptions::None,
        )
        .unwrap();
    let frame = reader.get_next_sample_for_track().unwrap();
    assert!(frame.presentation_timestamp() >= first_link_duration);
    assert!(frame.presentation_timestamp() <= first_link_duration + Duration::from_milliseconds(1500));
}

#[test]
fn buffered_scan_resolves_data_seen_before_its_stream_headers() {
    let event_loop = ManuallyPumpedEventLoop::create();
    let mut data = read_fixture("Ogg/sine_opus_1005ms.ogg");
    let second_link_position = data.len();
    let second_link = read_fixture("buffered-ranges/tone_vorbis.ogg");
    let headers = page_headers(&second_link);
    let second_link_header_end = second_link_position + headers[1].end_position();
    let tail_position = second_link_position + headers[headers.len() / 2].position;
    data.extend_from_slice(&second_link);
    let stream = IncrementallyPopulatedStream::create_empty();
    stream.add_chunk_at(0, &data[..second_link_position]);
    stream.add_chunk_at(tail_position as u64, &data[tail_position..]);
    let demuxer = demuxer_for_stream(&stream).unwrap();
    demuxer.set_scan_state_change_handler(event_loop.handle(), Some(Box::new(|_| {})));
    assert!(spin_until_or_deadline(&event_loop, || {
        demuxer.scan_state().duration == time_of_sample(OPUS_SAMPLE_COUNT, 48000)
    }));

    stream.add_chunk_at(
        second_link_position as u64,
        &data[second_link_position..second_link_header_end],
    );
    let expected_end =
        time_of_sample(OPUS_SAMPLE_COUNT, 48000) + time_of_sample(headers.last().unwrap().granule_position, 44100);
    assert!(spin_until_or_deadline(&event_loop, || {
        demuxer.scan_state().duration == expected_end
    }));
    assert_eq!(demuxer.scan_state().buffered_ranges().size(), 2);
}

#[test]
fn buffered_scan_resumes_reading_later_link_headers() {
    let event_loop = ManuallyPumpedEventLoop::create();
    let data = read_fixture("Ogg/chained_opus_then_vorbis.ogg");
    let headers = page_headers(&data);
    let split_position = headers[5].position + headers[5].byte_size / 2;
    let stream = IncrementallyPopulatedStream::create_empty();
    stream.add_chunk_at(0, &data[..split_position]);
    stream.add_chunk_at(headers[6].position as u64, &data[headers[6].position..]);
    let demuxer = demuxer_for_stream(&stream).unwrap();
    demuxer.set_scan_state_change_handler(event_loop.handle(), Some(Box::new(|_| {})));
    let first_link_duration = time_of_sample(OPUS_SAMPLE_COUNT, 48000);
    assert!(spin_until_or_deadline(&event_loop, || {
        demuxer.scan_state().duration == first_link_duration
    }));

    stream.add_chunk_at(split_position as u64, &data[split_position..]);
    stream.close();
    assert!(spin_until_or_deadline(&event_loop, || {
        demuxer.scan_state().duration == first_link_duration + Duration::from_seconds(1)
    }));
}

#[test]
fn buffered_scan_retains_later_vorbis_configuration_after_header_eviction() {
    let event_loop = ManuallyPumpedEventLoop::create();
    let data = read_fixture("Ogg/chained_opus_then_vorbis.ogg");
    let headers = page_headers(&data);
    let stream = IncrementallyPopulatedStream::create_from_data(&data);
    let demuxer = demuxer_for_stream(&stream).unwrap();
    demuxer.set_scan_state_change_handler(event_loop.handle(), Some(Box::new(|_| {})));
    let first_link_duration = time_of_sample(OPUS_SAMPLE_COUNT, 48000);
    assert!(spin_until_or_deadline(&event_loop, || {
        demuxer.scan_state().duration == first_link_duration + Duration::from_seconds(1)
    }));

    stream.remove_byte_range(0, headers[6].position as u64);
    assert!(spin_until_or_deadline(&event_loop, || {
        !demuxer.scan_state().resource_is_complete
    }));
    let ranges = demuxer.scan_state().buffered_ranges();
    assert_eq!(ranges.size(), 1);
    if ranges.size() == 1 {
        assert!(ranges[0].start >= first_link_duration);
        assert!(ranges[0].start < first_link_duration + Duration::from_milliseconds(50));
    }
}

#[test]
fn demuxer_describes_every_stream_of_the_file() {
    let demuxer = demuxer_for(&read_fixture("Ogg/theora_vorbis_10fps.ogg")).unwrap();

    let video_tracks = demuxer.get_tracks_for_type(TrackType::Video).unwrap();
    assert_eq!(video_tracks.len(), 1);
    assert_eq!(video_tracks[0].parsed_codec().codec_id(), CodecID::Theora);
    assert_eq!(video_tracks[0].video_data().pixel_width, 64);
    assert_eq!(video_tracks[0].video_data().pixel_height, 48);

    let audio_tracks = demuxer.get_tracks_for_type(TrackType::Audio).unwrap();
    assert_eq!(audio_tracks.len(), 1);
    assert_eq!(audio_tracks[0].parsed_codec().codec_id(), CodecID::Vorbis);
    assert_eq!(audio_tracks[0].audio_data().sample_specification.sample_rate(), 8000);
    assert_eq!(audio_tracks[0].audio_data().sample_specification.channel_count(), 1);

    assert_eq!(demuxer.total_duration().unwrap(), Duration::from_seconds(3));
}

// Pre-skip is dropped by the decoder, and the last page's granule position trims the last packet, so the packets
// cover exactly the stream's samples.
#[test]
fn demuxer_leaves_opus_pre_skip_out_and_trims_the_last_packet() {
    let demuxer = demuxer_for(&read_fixture("Ogg/sine_opus_1005ms.ogg")).unwrap();
    let (_track, mut reader) = track_of_type(&*demuxer, TrackType::Audio);
    assert_eq!(
        demuxer.total_duration().unwrap(),
        time_of_sample(OPUS_SAMPLE_COUNT, 48000)
    );

    let frames = read_every_frame(&mut *reader);
    assert!(!frames.is_empty());
    assert!(frames.first().unwrap().new_codec_configuration().is_some());
    assert_eq!(frames.first().unwrap().presentation_timestamp(), Duration::zero());
    assert_eq!(frames.first().unwrap().leading_discard(), Duration::zero());
    assert_eq!(
        frames.first().unwrap().duration(),
        time_of_sample(960 - OPUS_PRE_SKIP, 48000)
    );

    for i in 1..frames.len() {
        let previous = &frames[i - 1];
        assert_eq!(
            frames[i].presentation_timestamp(),
            previous.presentation_timestamp() + previous.duration()
        );
        assert!(frames[i].new_codec_configuration().is_none());
    }
    let last = frames.last().unwrap();
    assert!(last.trailing_discard() > Duration::zero());
    assert_eq!(
        last.presentation_timestamp() + last.duration(),
        time_of_sample(OPUS_SAMPLE_COUNT, 48000)
    );
}

#[test]
fn opus_granule_positions_within_the_pre_skip_end_at_the_start() {
    let mut packet = [0u8; 19];
    packet[..8].copy_from_slice(b"OpusHead");
    packet[8] = 1;
    packet[9] = 1;
    packet[10..12].copy_from_slice(&(OPUS_PRE_SKIP as u16).to_le_bytes());
    let identification = identify_stream(&packet).unwrap().unwrap();

    assert_eq!(identification.end_units_of_granule_position(0), 0);
    assert_eq!(identification.end_units_of_granule_position(OPUS_PRE_SKIP - 1), 0);
    assert_eq!(identification.end_units_of_granule_position(OPUS_PRE_SKIP + 960), 960);
}

fn serialize_page(flags: u8, granule_position: i64, sequence_number: u32, packets: &[&[u8]]) -> Vec<u8> {
    let mut segment_sizes = Vec::new();
    let mut payload = Vec::new();
    for packet in packets {
        assert!(packet.len() < 255);
        segment_sizes.push(packet.len() as u8);
        payload.extend_from_slice(packet);
    }
    let mut page = Vec::new();
    page.extend_from_slice(b"OggS");
    page.push(0);
    page.push(flags);
    page.extend_from_slice(&granule_position.to_le_bytes());
    page.extend_from_slice(&1u32.to_le_bytes());
    page.extend_from_slice(&sequence_number.to_le_bytes());
    page.extend_from_slice(&[0; 4]);
    page.push(segment_sizes.len() as u8);
    page.extend_from_slice(&segment_sizes);
    page.extend_from_slice(&payload);

    let mut crc: u32 = 0;
    for &byte in &page {
        crc ^= u32::from(byte) << 24;
        for _ in 0..8 {
            crc = (crc << 1) ^ if crc & 0x8000_0000 != 0 { 0x04C1_1DB7 } else { 0 };
        }
    }
    page[22..26].copy_from_slice(&crc.to_le_bytes());
    page
}

#[test]
fn demuxer_places_the_last_opus_page_after_a_page_within_the_pre_skip() {
    const PRE_SKIP: u16 = 2000;
    let mut identification_header = [0u8; 19];
    identification_header[..8].copy_from_slice(b"OpusHead");
    identification_header[8] = 1;
    identification_header[9] = 1;
    identification_header[10..12].copy_from_slice(&PRE_SKIP.to_le_bytes());
    identification_header[12..16].copy_from_slice(&48000u32.to_le_bytes());
    let mut comment_header = Vec::new();
    comment_header.extend_from_slice(b"OpusTags");
    comment_header.extend_from_slice(&[0; 8]);
    // A single 20ms CELT frame of 960 samples.
    let packet: &[u8] = &[0xF8, 0];

    let mut data = serialize_page(0x02, 0, 0, &[&identification_header]);
    data.extend(serialize_page(0, 0, 1, &[&comment_header]));
    data.extend(serialize_page(0, 960, 2, &[packet]));
    data.extend(serialize_page(0x04, 2880, 3, &[packet, packet]));

    let demuxer = demuxer_for(&data).unwrap();
    let (_track, mut reader) = track_of_type(&*demuxer, TrackType::Audio);
    let frames = read_every_frame(&mut *reader);
    let timing: Vec<(Duration, Duration)> = frames
        .iter()
        .map(|frame| (frame.presentation_timestamp(), frame.duration()))
        .collect();
    assert_eq!(
        timing,
        [
            (Duration::zero(), Duration::zero()),
            (Duration::zero(), Duration::zero()),
            (Duration::zero(), time_of_sample(2880 - i64::from(PRE_SKIP), 48000)),
        ]
    );
}

#[test]
fn demuxer_reads_theora_frames_and_their_keyframes() {
    let demuxer = demuxer_for(&read_fixture("Ogg/theora_vorbis_10fps.ogg")).unwrap();
    let (_track, mut reader) = track_of_type(&*demuxer, TrackType::Video);

    let frames = read_every_frame(&mut *reader);
    assert_eq!(frames.len(), THEORA_FRAME_COUNT);
    for (i, frame) in frames.iter().enumerate() {
        assert_eq!(
            frame.presentation_timestamp(),
            Duration::from_milliseconds(i as i64 * 100)
        );
        assert_eq!(frame.is_keyframe(), i % 10 == 0);
    }
}

#[test]
fn demuxer_seeks_video_to_the_keyframe_the_target_depends_on() {
    let demuxer = demuxer_for(&read_fixture("Ogg/theora_vorbis_10fps.ogg")).unwrap();
    let (_track, mut reader) = track_of_type(&*demuxer, TrackType::Video);

    for target_milliseconds in [1550i64, 1000, 2950, 50] {
        reader
            .seek_to_most_recent_keyframe(
                Duration::from_milliseconds(target_milliseconds),
                DemuxerSeekOptions::None,
            )
            .unwrap();
        let frame = reader.get_next_sample_for_track().unwrap();
        assert!(frame.is_keyframe());
        assert_eq!(
            frame.presentation_timestamp(),
            Duration::from_milliseconds((target_milliseconds / 1000) * 1000)
        );
    }
}

#[test]
fn demuxer_seeks_video_past_the_end_to_the_last_keyframe() {
    let demuxer = demuxer_for(&read_fixture("Ogg/theora_vorbis_10fps.ogg")).unwrap();
    let (_track, mut reader) = track_of_type(&*demuxer, TrackType::Video);

    reader
        .seek_to_most_recent_keyframe(Duration::max(), DemuxerSeekOptions::None)
        .unwrap();
    let frame = reader.get_next_sample_for_track().unwrap();
    assert!(frame.is_keyframe());
    assert_eq!(frame.presentation_timestamp(), Duration::from_milliseconds(2000));
}

// A seek lands before its target, early enough for Opus to have converged by then, and no more than a page earlier.
#[test]
fn demuxer_seeks_audio_before_the_target() {
    let demuxer = demuxer_for(&read_fixture("buffered-ranges/tone_opus.ogg")).unwrap();
    let (_track, mut reader) = track_of_type(&*demuxer, TrackType::Audio);

    for target_milliseconds in [20_000i64, 3_500, 29_900, 100] {
        let target = Duration::from_milliseconds(target_milliseconds);
        reader
            .seek_to_most_recent_keyframe(target, DemuxerSeekOptions::None)
            .unwrap();
        let frame = reader.get_next_sample_for_track().unwrap();
        let start = frame.presentation_timestamp() - frame.leading_discard();
        assert!(start <= target - Duration::from_milliseconds(80) || start <= Duration::zero());
        assert!(start >= target - Duration::from_milliseconds(1_100));
    }
}

#[test]
fn demuxer_plays_through_a_chained_file() {
    let demuxer = demuxer_for(&read_fixture("Ogg/chained_opus_then_vorbis.ogg")).unwrap();
    // A chained file's duration is learned by reading its links.
    assert_eq!(demuxer.total_duration().unwrap(), Duration::zero());

    let tracks = demuxer.get_tracks_for_type(TrackType::Audio).unwrap();
    assert_eq!(tracks.len(), 1);
    let (_track, mut reader) = track_of_type(&*demuxer, TrackType::Audio);

    let frames = read_every_frame(&mut *reader);
    let second_link_start = frames.iter().position(|frame| frame.codec_id() == CodecID::Vorbis);
    let Some(second_link_start) = second_link_start else {
        panic!("The second link's frames were not delivered");
    };
    let first_vorbis_frame = &frames[second_link_start];
    assert!(first_vorbis_frame.new_codec_configuration().is_some());
    // The second link starts where the first ends.
    let first_link_end = time_of_sample(OPUS_SAMPLE_COUNT, 48000);
    assert!(first_vorbis_frame.presentation_timestamp() >= first_link_end);
    assert!(first_vorbis_frame.presentation_timestamp() <= first_link_end + Duration::from_milliseconds(50));
    for i in 1..frames.len() {
        assert!(frames[i].presentation_timestamp() >= frames[i - 1].presentation_timestamp());
    }
    let end = frames.last().unwrap().presentation_timestamp() + frames.last().unwrap().duration();
    assert_eq!(end, first_link_end + Duration::from_seconds(1));
}

#[test]
fn demuxer_grows_buffered_ranges_and_seeks_across_a_chain() {
    let event_loop = ManuallyPumpedEventLoop::create();
    let demuxer = demuxer_for(&read_fixture("Ogg/chained_opus_then_vorbis.ogg")).unwrap();
    let (_track, mut reader) = track_of_type(&*demuxer, TrackType::Audio);

    demuxer.set_scan_state_change_handler(event_loop.handle(), Some(Box::new(|_| {})));
    let expected_end = time_of_sample(OPUS_SAMPLE_COUNT, 48000) + Duration::from_seconds(1);
    assert!(spin_until_or_deadline(&event_loop, || {
        demuxer.scan_state().duration == expected_end
    }));
    let ranges = demuxer.scan_state().buffered_ranges();
    assert_eq!(ranges.size(), 1);
    if ranges.size() == 1 {
        assert_eq!(ranges[0].end, expected_end);
    }

    reader
        .seek_to_most_recent_keyframe(Duration::from_milliseconds(1_500), DemuxerSeekOptions::None)
        .unwrap();
    let mut frame = reader.get_next_sample_for_track().unwrap();
    assert_eq!(frame.codec_id(), CodecID::Vorbis);
    assert!(frame.new_codec_configuration().is_some());
    assert!(frame.presentation_timestamp() <= Duration::from_milliseconds(1_500));

    reader
        .seek_to_most_recent_keyframe(Duration::from_milliseconds(500), DemuxerSeekOptions::None)
        .unwrap();
    frame = reader.get_next_sample_for_track().unwrap();
    assert_eq!(frame.codec_id(), CodecID::Opus);
    assert!(frame.new_codec_configuration().is_some());
    assert!(frame.presentation_timestamp() <= Duration::from_milliseconds(500));
}

// An aborted read is retried by the next call, which delivers the frame the aborted read was after, so a pass
// interrupted anywhere delivers the same frames as one that was not.
#[test]
fn demuxer_resumes_an_aborted_read_with_the_frame_it_was_reading() {
    let file_data = read_fixture("buffered-ranges/tone_vorbis.ogg");

    let expected_frames;
    {
        let demuxer = demuxer_for(&file_data).unwrap();
        let (_track, mut reader) = track_of_type(&*demuxer, TrackType::Audio);
        expected_frames = identities_of(&read_every_frame(&mut *reader));
    }

    // The data ends inside a page, so the read that blocks has part of its page. The tail is there for the duration.
    let initial_chunk_size = (file_data.len() / 3) + 1000;
    let tail_start = file_data.len() - (2 * reader::MAXIMUM_PAGE_SIZE);
    let stream = IncrementallyPopulatedStream::create_empty();
    stream.set_expected_size(file_data.len() as u64);
    stream.add_chunk_at(0, &file_data[..initial_chunk_size]);
    stream.add_chunk_at(tail_start as u64, &file_data[tail_start..]);

    let demuxer = demuxer_for_stream(&stream).unwrap();
    let (_track, mut reader) = track_of_type(&*demuxer, TrackType::Audio);
    let control = reader.control();

    let read_blocked = Arc::new(AtomicBool::new(false));
    let read_was_aborted = Arc::new(AtomicBool::new(false));
    {
        let read_blocked = read_blocked.clone();
        control.set_read_blocked_change_handler_for_track(Some(Box::new(move |blocked| {
            read_blocked.store(blocked == ReadBlocked::Yes, Ordering::SeqCst);
        })));
    }

    let reader_thread = {
        let read_was_aborted = read_was_aborted.clone();
        std::thread::spawn(move || {
            let mut actual_frames = Vec::new();
            loop {
                let frame = reader.get_next_sample_for_track();
                let frame = match frame {
                    Err(error) => {
                        assert_eq!(error.category(), DecoderErrorCategory::Aborted);
                        break;
                    }
                    Ok(frame) => frame,
                };
                actual_frames.push(FrameIdentity {
                    timestamp: frame.presentation_timestamp(),
                    byte_count: frame.data().len(),
                });
            }
            // Like a producer, the reading thread allows reads again before it reads on.
            reader.control().reset_blocking_reads_aborted_for_track();
            read_was_aborted.store(true, Ordering::SeqCst);
            actual_frames.extend(identities_of(&read_every_frame(&mut *reader)));
            actual_frames
        })
    };

    while !read_blocked.load(Ordering::SeqCst) {
        std::hint::spin_loop();
    }
    control.set_blocking_reads_aborted_for_track();
    while !read_was_aborted.load(Ordering::SeqCst) {
        std::hint::spin_loop();
    }

    stream.add_chunk_at(initial_chunk_size as u64, &file_data[initial_chunk_size..]);
    stream.close();
    let actual_frames = reader_thread.join().unwrap();

    assert_eq!(actual_frames.len(), expected_frames.len());
    for index in 0..actual_frames.len().min(expected_frames.len()) {
        assert!(
            actual_frames[index] == expected_frames[index],
            "Frame {} differs after the abort: {}ms/{} bytes instead of {}ms/{} bytes",
            index,
            actual_frames[index].timestamp.to_milliseconds(),
            actual_frames[index].byte_count,
            expected_frames[index].timestamp.to_milliseconds(),
            expected_frames[index].byte_count
        );
    }
}

// A page that fails its CRC is skipped, losing only the packets it completes, and the packets after it keep their
// times since every page carries its own granule position.
#[test]
fn demuxer_reads_on_past_a_damaged_page() {
    let file_data = read_fixture("buffered-ranges/tone_opus.ogg");
    let intact_frames;
    {
        let demuxer = demuxer_for(&file_data).unwrap();
        let (_track, mut reader) = track_of_type(&*demuxer, TrackType::Audio);
        intact_frames = identities_of(&read_every_frame(&mut *reader));
    }

    let mut damaged_data = file_data;
    let damaged_position = damaged_data.len() / 2;
    damaged_data[damaged_position] ^= 0xFF;
    let demuxer = demuxer_for(&damaged_data).unwrap();
    let (_track, mut reader) = track_of_type(&*demuxer, TrackType::Audio);
    let damaged_frames = identities_of(&read_every_frame(&mut *reader));

    assert!(damaged_frames.len() < intact_frames.len());
    assert!(damaged_frames.len() > intact_frames.len() - 100);
    assert_eq!(damaged_frames.last(), intact_frames.last());
}

#[test]
fn demuxer_declines_what_it_cannot_read() {
    let not_ogg = demuxer_for(&read_fixture("WAV/tone_8000_mono.wav"));
    assert!(not_ogg.is_err());
    if let Err(error) = not_ogg {
        assert_eq!(error.category(), DecoderErrorCategory::UnrecognizedFormat);
    }
}

#[test]
fn identification_refuses_sample_rates_outside_the_supported_range() {
    fn vorbis_with_sample_rate(sample_rate: u32) -> DecoderErrorOr<Option<StreamIdentification>> {
        let mut packet = [0u8; 30];
        packet[..7].copy_from_slice(b"\x01vorbis");
        packet[11] = 1;
        for i in 0..size_of::<u32>() {
            packet[12 + i] = (sample_rate >> (i * 8)) as u8;
        }
        identify_stream(&packet)
    }
    fn flac_with_sample_rate(sample_rate: u32) -> DecoderErrorOr<Option<StreamIdentification>> {
        let mut packet = [0u8; 17 + 34];
        packet[0] = 0x7F;
        packet[1..5].copy_from_slice(b"FLAC");
        packet[5] = 1;
        packet[9..13].copy_from_slice(b"fLaC");
        // Block sizes of 4096.
        packet[17] = 0x10;
        packet[17 + 2] = 0x10;
        packet[17 + 10] = (sample_rate >> 12) as u8;
        packet[17 + 11] = (sample_rate >> 4) as u8;
        packet[17 + 12] = ((sample_rate & 0xF) << 4) as u8;
        identify_stream(&packet)
    }

    type IdentifyFunction = fn(u32) -> DecoderErrorOr<Option<StreamIdentification>>;
    let identify_functions: [IdentifyFunction; 2] = [vorbis_with_sample_rate, flac_with_sample_rate];
    for identify in identify_functions {
        assert!(identify(MIN_AUDIO_SAMPLE_RATE).is_ok());
        assert!(identify(MAX_AUDIO_SAMPLE_RATE).is_ok());
        assert_eq!(
            identify(MIN_AUDIO_SAMPLE_RATE - 1).unwrap_err().category(),
            DecoderErrorCategory::NotImplemented
        );
        assert_eq!(
            identify(MAX_AUDIO_SAMPLE_RATE + 1).unwrap_err().category(),
            DecoderErrorCategory::NotImplemented
        );
    }
}

// A seek into data that is not there yet asks for little more than the pages its probes land on.
#[test]
fn demuxer_seeks_into_unbuffered_data_with_few_requests() {
    let file_data = Arc::new(read_fixture("buffered-ranges/tone_opus.ogg"));
    let event_loop = ManuallyPumpedEventLoop::create();

    const HEAD_SIZE: usize = 4 * KIB;
    let stream = IncrementallyPopulatedStream::create_empty();
    stream.set_expected_size(file_data.len() as u64);
    stream.add_chunk_at(0, &file_data[..HEAD_SIZE]);

    // Serve the way a server does once asked: each request starts delivery at its offset, delivery goes on from
    // there a slice at a time, and a stopped request ends it.
    let requested_offsets = Arc::new(Mutex::new(Vec::<u64>::new()));
    let serving_position = Arc::new(Mutex::new(Option::<usize>::None));
    {
        let requested_offsets = requested_offsets.clone();
        let serving_position = serving_position.clone();
        stream.set_data_request_callback(
            event_loop.handle(),
            Some(Box::new(move |offset| {
                *serving_position.lock().unwrap() = offset.map(|value| value as usize);
                if let Some(offset) = offset {
                    requested_offsets.lock().unwrap().push(offset);
                }
            })),
        );
    }
    let server = {
        let serving_position = serving_position.clone();
        let weak_stream = Arc::downgrade(&stream);
        Timer::create_repeating(event_loop.handle(), Duration::from_milliseconds(1), move || {
            let mut serving_position = serving_position.lock().unwrap();
            let Some(position) = *serving_position else {
                return;
            };
            if position >= file_data.len() {
                return;
            }
            let slice_size = (8 * KIB).min(file_data.len() - position);
            if let Some(stream) = weak_stream.upgrade() {
                stream.add_chunk_at(position as u64, &file_data[position..][..slice_size]);
            }
            *serving_position = Some(position + slice_size);
        })
    };
    server.start();

    // The fetch that delivered the head was stopped, so each read of data that is not there asks for a request from
    // its own position, starting with the duration's read of the end of the file.
    stream.set_may_idle(true);
    stream.set_may_idle(false);

    let loaded = Arc::new(AtomicBool::new(false));
    let loader_thread = {
        let loaded = loaded.clone();
        let stream = stream.clone();
        std::thread::spawn(move || {
            let demuxer = demuxer_for_stream(&stream).unwrap();
            loaded.store(true, Ordering::SeqCst);
            demuxer
        })
    };
    assert!(spin_until_or_deadline(&event_loop, || loaded.load(Ordering::SeqCst)));
    let demuxer = loader_thread.join().unwrap();
    let (_track, mut reader) = track_of_type(&*demuxer, TrackType::Audio);
    assert_eq!(demuxer.total_duration().unwrap(), Duration::from_seconds(30));

    // The player stopped the fetch once its buffer was full and lets it go again for the seek.
    stream.set_may_idle(true);
    stream.set_may_idle(false);
    *serving_position.lock().unwrap() = None;
    let requests_before_seeking = requested_offsets.lock().unwrap().len();

    let target = Duration::from_seconds(20);
    let seek_finished = Arc::new(AtomicBool::new(false));
    let seeker_thread = {
        let seek_finished = seek_finished.clone();
        std::thread::spawn(move || {
            reader
                .seek_to_most_recent_keyframe(target, DemuxerSeekOptions::None)
                .unwrap();
            let landed_timestamp = reader.get_next_sample_for_track().unwrap().presentation_timestamp();
            seek_finished.store(true, Ordering::SeqCst);
            landed_timestamp
        })
    };

    let finished = spin_until_or_deadline(&event_loop, || seek_finished.load(Ordering::SeqCst));
    assert!(
        finished,
        "The seek did not finish: {} requests, serving at {:?}",
        requested_offsets.lock().unwrap().len(),
        *serving_position.lock().unwrap()
    );
    server.stop();
    stream.set_data_request_callback(event_loop.handle(), None);
    let landed_timestamp = seeker_thread.join().unwrap();

    assert!(landed_timestamp <= target);
    assert!(landed_timestamp >= target - Duration::from_seconds(2));
    assert!(requested_offsets.lock().unwrap().len() - requests_before_seeking <= 3);
}
