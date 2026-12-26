/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::incrementally_populated_stream::IncrementallyPopulatedStream;
use crate::media_stream::ReadBlocked;
use crate::test_support::read_test_file;
use libaudio_rust::channel_map::{Channel, ChannelMap};
use libaudio_rust::limits::{MAX_AUDIO_SAMPLE_RATE, MIN_AUDIO_SAMPLE_RATE};
use std::sync::atomic::{AtomicBool, Ordering};

struct WaveLayout {
    format_tag: u16,
    channel_count: u16,
    sample_rate: u32,
    bits_per_sample: u16,
    // Writes the extensible form of the header.
    speaker_position_mask: Option<u32>,
    sample_data_size: u32,
    declared_sample_data_size: Option<u32>,
    // An odd size checks that chunks are padded to even sizes.
    list_chunk_size: u32,
}

impl Default for WaveLayout {
    fn default() -> Self {
        Self {
            format_tag: 1,
            channel_count: 2,
            sample_rate: 48000,
            bits_per_sample: 16,
            speaker_position_mask: None,
            sample_data_size: 48000 * 4,
            declared_sample_data_size: None,
            list_chunk_size: 0,
        }
    }
}

fn make_wave(layout: &WaveLayout) -> Vec<u8> {
    const MEDIA_SUBTYPE_GUID_TAIL: [u8; 14] = [
        0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71,
    ];
    let padded = |size: u32| size + (size & 1);
    let bytes_per_frame = (u32::from(layout.channel_count) * u32::from(layout.bits_per_sample).div_ceil(8)) as u16;
    let format_chunk_size: u32 = if layout.speaker_position_mask.is_some() { 40 } else { 16 };
    let list_chunk_total_size = if layout.list_chunk_size > 0 {
        8 + padded(layout.list_chunk_size)
    } else {
        0
    };

    let mut wave = Vec::new();
    let write_chunk_header = |wave: &mut Vec<u8>, r#type: &str, size: u32| {
        wave.extend_from_slice(r#type.as_bytes());
        wave.extend_from_slice(&size.to_le_bytes());
    };
    write_chunk_header(
        &mut wave,
        "RIFF",
        4 + 8 + format_chunk_size + list_chunk_total_size + 8 + layout.sample_data_size,
    );
    wave.extend_from_slice(b"WAVE");

    write_chunk_header(&mut wave, "fmt ", format_chunk_size);
    let format_tag = if layout.speaker_position_mask.is_some() {
        0xFFFE
    } else {
        layout.format_tag
    };
    wave.extend_from_slice(&format_tag.to_le_bytes());
    wave.extend_from_slice(&layout.channel_count.to_le_bytes());
    wave.extend_from_slice(&layout.sample_rate.to_le_bytes());
    wave.extend_from_slice(&(layout.sample_rate * u32::from(bytes_per_frame)).to_le_bytes());
    wave.extend_from_slice(&bytes_per_frame.to_le_bytes());
    wave.extend_from_slice(&layout.bits_per_sample.to_le_bytes());
    if let Some(speaker_position_mask) = layout.speaker_position_mask {
        wave.extend_from_slice(&22u16.to_le_bytes());
        wave.extend_from_slice(&layout.bits_per_sample.to_le_bytes());
        wave.extend_from_slice(&speaker_position_mask.to_le_bytes());
        wave.extend_from_slice(&layout.format_tag.to_le_bytes());
        wave.extend_from_slice(&MEDIA_SUBTYPE_GUID_TAIL);
    }

    let silence = vec![0u8; max(layout.sample_data_size, list_chunk_total_size) as usize];
    if layout.list_chunk_size > 0 {
        write_chunk_header(&mut wave, "LIST", layout.list_chunk_size);
        wave.extend_from_slice(&silence[..padded(layout.list_chunk_size) as usize]);
    }

    write_chunk_header(
        &mut wave,
        "data",
        layout.declared_sample_data_size.unwrap_or(layout.sample_data_size),
    );
    wave.extend_from_slice(&silence[..layout.sample_data_size as usize]);
    wave
}

fn demuxer_for(data: &[u8]) -> DecoderErrorOr<Arc<dyn Demuxer>> {
    let stream: Arc<dyn MediaStream> = IncrementallyPopulatedStream::create_from_data(data);
    WAVDemuxer::from_stream(&stream)
}

fn audio_track(demuxer: &dyn Demuxer) -> (Track, Box<dyn DemuxerTrackReader>) {
    let track = demuxer.get_preferred_track_for_type(TrackType::Audio).unwrap();
    assert!(track.is_some());
    let track = track.unwrap();
    let reader = demuxer.create_context_for_track(&track).unwrap();
    (track, reader)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PacketIdentity {
    timestamp: Duration,
    byte_count: usize,
}

fn read_every_packet(reader: &mut dyn DemuxerTrackReader) -> Vec<PacketIdentity> {
    let mut packets = Vec::new();
    loop {
        let packet = reader.get_next_sample_for_track();
        let packet = match packet {
            Ok(packet) => packet,
            Err(error) => {
                assert_eq!(error.category(), DecoderErrorCategory::EndOfStream);
                break;
            }
        };
        packets.push(PacketIdentity {
            timestamp: packet.presentation_timestamp(),
            byte_count: packet.data().len(),
        });
    }
    packets
}

#[test]
fn demuxer_describes_the_only_track_of_the_stream() {
    let demuxer = demuxer_for(&read_test_file("buffered-ranges/tone.wav")).unwrap();

    assert!(demuxer.get_tracks_for_type(TrackType::Video).unwrap().is_empty());

    let tracks = demuxer.get_tracks_for_type(TrackType::Audio).unwrap();
    assert_eq!(tracks.len(), 1);
    assert_eq!(tracks[0].audio_data().sample_specification.sample_rate(), 48000);
    assert_eq!(
        *tracks[0].audio_data().sample_specification.channel_map(),
        ChannelMap::stereo()
    );
    assert_eq!(tracks[0].parsed_codec().codec_id(), CodecID::S16LE);

    assert_eq!(demuxer.total_duration().unwrap(), Duration::from_seconds(8));
}

#[test]
fn demuxer_reads_every_sample_frame_with_exact_timestamps() {
    let demuxer = demuxer_for(&read_test_file("buffered-ranges/tone.wav")).unwrap();
    let (_, mut reader) = audio_track(&*demuxer);

    let mut packet_count: usize = 0;
    let mut frame_count: i64 = 0;
    loop {
        let packet = match reader.get_next_sample_for_track() {
            Ok(packet) => packet,
            Err(error) => {
                assert_eq!(error.category(), DecoderErrorCategory::EndOfStream);
                break;
            }
        };
        assert_eq!(
            packet.presentation_timestamp(),
            Duration::from_time_units(frame_count, 1, 48000)
        );
        assert_eq!(packet.data().len(), 4096);
        assert!(packet.is_keyframe());
        assert_eq!(packet.new_codec_configuration().is_some(), packet_count == 0);
        frame_count += (packet.data().len() / 4) as i64;
        packet_count += 1;
    }

    assert_eq!(packet_count, 375);
    assert_eq!(frame_count, 384000);
}

#[test]
fn demuxer_seeks_to_the_sample_frame_holding_a_timestamp() {
    let demuxer = demuxer_for(&read_test_file("buffered-ranges/tone.wav")).unwrap();
    let (_, mut reader) = audio_track(&*demuxer);

    assert_eq!(
        reader
            .seek_to_most_recent_keyframe(Duration::from_milliseconds(3_500), DemuxerSeekOptions::None)
            .unwrap(),
        DemuxerSeekResult::MovedPosition
    );
    assert_eq!(
        reader.get_next_sample_for_track().unwrap().presentation_timestamp(),
        Duration::from_milliseconds(3_500)
    );

    // A target between two sample frames lands on the earlier one.
    let target = Duration::from_microseconds(1_000_010);
    reader
        .seek_to_most_recent_keyframe(target, DemuxerSeekOptions::None)
        .unwrap();
    let packet = reader.get_next_sample_for_track().unwrap();
    assert_eq!(packet.presentation_timestamp(), Duration::from_seconds(1));
    assert!(packet.presentation_timestamp() + Duration::from_time_units(1, 1, 48000) > target);

    reader
        .seek_to_most_recent_keyframe(Duration::from_seconds(10), DemuxerSeekOptions::None)
        .unwrap();
    assert_eq!(
        reader.get_next_sample_for_track().unwrap_err().category(),
        DecoderErrorCategory::EndOfStream
    );

    reader
        .seek_to_most_recent_keyframe(Duration::zero(), DemuxerSeekOptions::NeedCodecConfiguration)
        .unwrap();
    let packet = reader.get_next_sample_for_track().unwrap();
    assert_eq!(packet.presentation_timestamp(), Duration::zero());
    assert!(packet.new_codec_configuration().is_some());
}

// An aborted read is retried by the next call, which delivers the packet the aborted read was after, so a pass
// interrupted anywhere delivers the same packets as one that was not.
#[test]
fn demuxer_resumes_an_aborted_read_with_the_packet_it_was_reading() {
    let file_data = read_test_file("buffered-ranges/tone.wav");

    let expected_packets = {
        let demuxer = demuxer_for(&file_data).unwrap();
        let (_, mut reader) = audio_track(&*demuxer);
        read_every_packet(&mut *reader)
    };

    // The data ends inside a packet, so the read that blocks has part of its packet.
    let initial_chunk_size = (file_data.len() / 3) + 1000;
    let stream = IncrementallyPopulatedStream::create_empty();
    stream.set_expected_size(file_data.len() as u64);
    stream.add_chunk_at(0, &file_data[..initial_chunk_size]);

    let demuxer = WAVDemuxer::from_stream(&(stream.clone() as Arc<dyn MediaStream>)).unwrap();
    let (_, mut reader) = audio_track(&*demuxer);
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
            let mut actual_packets = Vec::new();
            loop {
                let packet = match reader.get_next_sample_for_track() {
                    Ok(packet) => packet,
                    Err(error) => {
                        assert_eq!(error.category(), DecoderErrorCategory::Aborted);
                        break;
                    }
                };
                actual_packets.push(PacketIdentity {
                    timestamp: packet.presentation_timestamp(),
                    byte_count: packet.data().len(),
                });
            }
            // Like a producer, the reading thread allows reads again before it reads on.
            reader.control().reset_blocking_reads_aborted_for_track();
            read_was_aborted.store(true, Ordering::SeqCst);
            actual_packets.extend(read_every_packet(&mut *reader));
            actual_packets
        })
    };

    while !read_blocked.load(Ordering::SeqCst) && !reader_thread.is_finished() {
        std::hint::spin_loop();
    }
    control.set_blocking_reads_aborted_for_track();
    while !read_was_aborted.load(Ordering::SeqCst) && !reader_thread.is_finished() {
        std::hint::spin_loop();
    }

    stream.add_chunk_at(initial_chunk_size as u64, &file_data[initial_chunk_size..]);
    stream.close();
    let actual_packets = reader_thread.join().unwrap();

    assert_eq!(actual_packets.len(), expected_packets.len());
    for index in 0..min(actual_packets.len(), expected_packets.len()) {
        assert_eq!(
            actual_packets[index], expected_packets[index],
            "Packet {index} differs after the abort"
        );
    }
}

fn channel_map_of(layout: &WaveLayout) -> ChannelMap {
    let demuxer = demuxer_for(&make_wave(layout)).unwrap();
    *demuxer.get_tracks_for_type(TrackType::Audio).unwrap()[0]
        .audio_data()
        .sample_specification
        .channel_map()
}

#[test]
fn demuxer_reads_speaker_positions_from_an_extensible_header() {
    const FRONT_LEFT: u32 = 1 << 0;
    const FRONT_RIGHT: u32 = 1 << 1;
    const SIDE_LEFT: u32 = 1 << 9;
    const SIDE_RIGHT: u32 = 1 << 10;

    assert_eq!(
        channel_map_of(&WaveLayout {
            channel_count: 4,
            speaker_position_mask: Some(FRONT_LEFT | FRONT_RIGHT | SIDE_LEFT | SIDE_RIGHT),
            ..Default::default()
        }),
        ChannelMap::new([
            Channel::FrontLeft,
            Channel::FrontRight,
            Channel::SideLeft,
            Channel::SideRight
        ])
    );
    assert_eq!(
        channel_map_of(&WaveLayout {
            channel_count: 6,
            speaker_position_mask: Some(0x3F),
            ..Default::default()
        }),
        ChannelMap::surround_5_1()
    );

    // The bits past the last position the header defines name no speaker.
    const RESERVED_POSITIONS: u32 = (1 << 18) | (1 << 19);
    assert_eq!(
        channel_map_of(&WaveLayout {
            channel_count: 2,
            speaker_position_mask: Some(RESERVED_POSITIONS),
            ..Default::default()
        }),
        ChannelMap::stereo()
    );

    // Positions that do not account for every channel are ignored in favour of the usual layout for the count.
    assert_eq!(
        channel_map_of(&WaveLayout {
            channel_count: 6,
            speaker_position_mask: Some(FRONT_LEFT | FRONT_RIGHT),
            ..Default::default()
        }),
        ChannelMap::surround_5_1()
    );
    assert_eq!(
        channel_map_of(&WaveLayout {
            channel_count: 6,
            ..Default::default()
        }),
        ChannelMap::surround_5_1()
    );
    assert_eq!(
        channel_map_of(&WaveLayout {
            channel_count: 1,
            ..Default::default()
        }),
        ChannelMap::mono()
    );

    for (channel_count, channel_map) in [
        (3, ChannelMap::surround_3_0()),
        (5, ChannelMap::surround_5_0()),
        (7, ChannelMap::surround_6_1()),
    ] {
        assert_eq!(
            channel_map_of(&WaveLayout {
                channel_count,
                ..Default::default()
            }),
            channel_map
        );
    }

    let unplaced = channel_map_of(&WaveLayout {
        channel_count: 9,
        ..Default::default()
    });
    assert_eq!(unplaced.channel_count(), 9);
    assert_eq!(unplaced.channel_at(0), Channel::Unknown);
}

fn codec_id_of(layout: &WaveLayout) -> CodecID {
    let demuxer = demuxer_for(&make_wave(layout)).unwrap();
    demuxer.get_tracks_for_type(TrackType::Audio).unwrap()[0]
        .parsed_codec()
        .codec_id()
}

#[test]
fn demuxer_identifies_every_sample_format_it_supports() {
    let layout = |format_tag: u16, bits_per_sample: u16| WaveLayout {
        format_tag,
        bits_per_sample,
        ..Default::default()
    };
    assert_eq!(codec_id_of(&layout(1, 8)), CodecID::U8);
    assert_eq!(codec_id_of(&layout(1, 16)), CodecID::S16LE);
    assert_eq!(codec_id_of(&layout(1, 24)), CodecID::S24LE);
    assert_eq!(codec_id_of(&layout(1, 32)), CodecID::S32LE);
    assert_eq!(codec_id_of(&layout(3, 32)), CodecID::F32LE);
    assert_eq!(codec_id_of(&layout(6, 8)), CodecID::ALaw);
    assert_eq!(codec_id_of(&layout(7, 8)), CodecID::MuLaw);
    assert_eq!(
        codec_id_of(&WaveLayout {
            format_tag: 3,
            bits_per_sample: 32,
            speaker_position_mask: Some(0x3),
            ..Default::default()
        }),
        CodecID::F32LE
    );
}

#[test]
fn demuxer_declines_what_it_cannot_read() {
    let not_a_wave = demuxer_for(&[0u8; 4096]);
    assert_eq!(
        not_a_wave.err().unwrap().category(),
        DecoderErrorCategory::UnrecognizedFormat
    );

    let adpcm = demuxer_for(&make_wave(&WaveLayout {
        format_tag: 0x11,
        bits_per_sample: 4,
        ..Default::default()
    }));
    assert_eq!(adpcm.err().unwrap().category(), DecoderErrorCategory::NotImplemented);

    let double_precision = demuxer_for(&make_wave(&WaveLayout {
        format_tag: 3,
        bits_per_sample: 64,
        ..Default::default()
    }));
    assert_eq!(
        double_precision.err().unwrap().category(),
        DecoderErrorCategory::NotImplemented
    );

    let mut header_without_data = make_wave(&WaveLayout::default());
    header_without_data.truncate(12 + 8 + 16);
    let no_data_chunk = demuxer_for(&header_without_data);
    assert_eq!(no_data_chunk.err().unwrap().category(), DecoderErrorCategory::Corrupted);
}

#[test]
fn demuxer_refuses_sample_rates_outside_the_supported_range() {
    let with_sample_rate = |sample_rate: u32| {
        demuxer_for(&make_wave(&WaveLayout {
            sample_rate,
            ..Default::default()
        }))
    };
    assert!(with_sample_rate(MIN_AUDIO_SAMPLE_RATE).is_ok());
    assert!(with_sample_rate(MAX_AUDIO_SAMPLE_RATE).is_ok());

    let too_slow = with_sample_rate(MIN_AUDIO_SAMPLE_RATE - 1);
    assert_eq!(too_slow.err().unwrap().category(), DecoderErrorCategory::NotImplemented);
    let too_fast = with_sample_rate(MAX_AUDIO_SAMPLE_RATE + 1);
    assert_eq!(too_fast.err().unwrap().category(), DecoderErrorCategory::NotImplemented);
}

#[test]
fn demuxer_reads_to_the_end_of_a_stream_whose_data_size_is_left_open() {
    const FRAME_COUNT: u32 = 2500;
    let demuxer = demuxer_for(&make_wave(&WaveLayout {
        sample_data_size: FRAME_COUNT * 4,
        declared_sample_data_size: Some(u32::MAX),
        list_chunk_size: 7,
        ..Default::default()
    }))
    .unwrap();
    let (_, mut reader) = audio_track(&*demuxer);

    assert_eq!(
        demuxer.total_duration().unwrap(),
        Duration::from_time_units(i64::from(FRAME_COUNT), 1, 48000)
    );

    let packets = read_every_packet(&mut *reader);
    let mut byte_count: usize = 0;
    for packet in &packets {
        byte_count += packet.byte_count;
    }
    assert_eq!(byte_count, FRAME_COUNT as usize * 4);
    assert_eq!(
        packets.last().unwrap().timestamp,
        Duration::from_time_units(
            i64::from(FRAME_COUNT) - (packets.last().unwrap().byte_count / 4) as i64,
            1,
            48000
        )
    );
}
