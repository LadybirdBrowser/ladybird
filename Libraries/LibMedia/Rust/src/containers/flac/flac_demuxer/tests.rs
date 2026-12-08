/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::super::reader::{FrameHeader, FrameIterator, Reader, Resynchronize};
use super::*;
use crate::decoder_error::DecoderError;
use crate::incrementally_populated_stream::IncrementallyPopulatedStream;
use crate::media_stream::ReadBlocked;
use crate::test_support::streams::TransientlyAbortingStream;
use crate::test_support::*;
use libaudio_rust::channel_map::ChannelMap;
use libaudio_rust::limits::{MAX_AUDIO_SAMPLE_RATE, MIN_AUDIO_SAMPLE_RATE};
use libcore_rust::test_support::ManuallyPumpedEventLoop;
use std::sync::atomic::AtomicBool;

const MIB: usize = 1024 * 1024;

// tone.flac: 48 kHz stereo, 84 frames of 4608 samples with a last frame of 1536, no seek table.
const TONE_SAMPLE_RATE: u32 = 48000;
const TONE_BLOCK_SIZE: u64 = 4608;
const TONE_SAMPLE_COUNT: u64 = 384000;
const TONE_FRAME_COUNT: usize = 84;

// tone_8000_mono_seekpoints.flac: 8 kHz mono, frames of 4096 samples, a seek point every second.
const SEEKPOINTS_SAMPLE_RATE: u32 = 8000;
const SEEKPOINTS_BLOCK_SIZE: u64 = 4096;

fn read_fixture(path: &str) -> Vec<u8> {
    read_test_file(path)
}

fn demuxer_for(data: &[u8]) -> DecoderErrorOr<Arc<dyn Demuxer>> {
    let stream: Arc<dyn MediaStream> = IncrementallyPopulatedStream::create_from_buffer(data);
    FLACDemuxer::from_stream(&stream)
}

fn error_of(result: DecoderErrorOr<Arc<dyn Demuxer>>) -> DecoderError {
    match result {
        Ok(_) => panic!("Expected an error"),
        Err(error) => error,
    }
}

fn audio_track(demuxer: &dyn Demuxer) -> (Track, Box<dyn DemuxerTrackReader>) {
    let track = demuxer.get_preferred_track_for_type(TrackType::Audio).unwrap();
    assert!(track.is_some());
    let track = track.unwrap();
    let reader = demuxer.create_context_for_track(&track).unwrap();
    (track, reader)
}

fn time_of_sample(sample: u64, sample_rate: u32) -> Duration {
    Duration::from_time_units(sample as i64, 1, sample_rate)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FrameIdentity {
    timestamp: Duration,
    byte_count: usize,
}

fn read_every_frame(reader: &mut dyn DemuxerTrackReader) -> Vec<FrameIdentity> {
    let mut frames = Vec::new();
    loop {
        let frame = reader.get_next_sample_for_track();
        let frame = match frame {
            Err(error) => {
                assert_eq!(error.category(), DecoderErrorCategory::EndOfStream);
                break;
            }
            Ok(frame) => frame,
        };
        frames.push(FrameIdentity {
            timestamp: frame.presentation_timestamp(),
            byte_count: frame.data().len(),
        });
    }
    frames
}

fn frame_headers_of(data: &[u8]) -> Vec<FrameHeader> {
    let stream = IncrementallyPopulatedStream::create_from_buffer(data);
    let reader = Reader::from_stream(&mut *stream.create_cursor()).unwrap();
    let mut iterator = FrameIterator::new(
        stream.create_cursor(),
        *reader.frame_sync(),
        reader.first_frame_position(),
        Resynchronize::No,
    );
    let mut headers = Vec::new();
    loop {
        let frame = iterator.read_next_frame();
        let Ok(frame) = frame else {
            break;
        };
        headers.push(frame.header);
    }
    headers
}

#[test]
fn demuxer_describes_the_only_track_of_the_stream() {
    let demuxer = demuxer_for(&read_fixture("buffered-ranges/tone.flac")).unwrap();

    assert!(demuxer.get_tracks_for_type(TrackType::Video).unwrap().is_empty());

    let tracks = demuxer.get_tracks_for_type(TrackType::Audio).unwrap();
    assert_eq!(tracks.len(), 1);
    assert_eq!(
        tracks[0].audio_data().sample_specification.sample_rate(),
        TONE_SAMPLE_RATE
    );
    assert_eq!(
        tracks[0].audio_data().sample_specification.channel_map(),
        &ChannelMap::stereo()
    );
    assert_eq!(tracks[0].parsed_codec().codec_id(), CodecID::FLAC);

    assert_eq!(demuxer.total_duration().unwrap(), Duration::from_seconds(8));
}

#[test]
fn demuxer_reads_every_frame_with_its_sample_number() {
    let demuxer = demuxer_for(&read_fixture("buffered-ranges/tone.flac")).unwrap();
    let (_track, mut reader) = audio_track(&*demuxer);

    let mut expected_sample: u64 = 0;
    let mut frame_count: usize = 0;
    loop {
        let frame = reader.get_next_sample_for_track();
        let frame = match frame {
            Err(error) => {
                assert_eq!(error.category(), DecoderErrorCategory::EndOfStream);
                break;
            }
            Ok(frame) => frame,
        };
        assert_eq!(
            frame.presentation_timestamp(),
            time_of_sample(expected_sample, TONE_SAMPLE_RATE)
        );
        assert!(frame.is_keyframe());
        // STREAMINFO states the frame sizes of this stream as 478 to 1303 bytes.
        assert!(frame.data().len() >= 478 && frame.data().len() <= 1303);

        let configuration = frame.new_codec_configuration();
        assert_eq!(configuration.is_some(), frame_count == 0);
        if let Some(configuration) = configuration {
            assert_eq!(configuration.len(), 42);
            assert_eq!(&configuration[..4], b"fLaC");
        }

        expected_sample += frame.duration().to_time_units(1, TONE_SAMPLE_RATE) as u64;
        frame_count += 1;
    }

    assert_eq!(frame_count, TONE_FRAME_COUNT);
    assert_eq!(expected_sample, TONE_SAMPLE_COUNT);
}

#[test]
fn demuxer_seeks_to_the_frame_holding_a_timestamp() {
    let demuxer = demuxer_for(&read_fixture("buffered-ranges/tone.flac")).unwrap();
    let (_track, mut reader) = audio_track(&*demuxer);

    let mut expect_seek_to_land_on_frame = |target: Duration, frame_index: u64| {
        assert_eq!(
            reader
                .seek_to_most_recent_keyframe(target, DemuxerSeekOptions::None)
                .unwrap(),
            DemuxerSeekResult::MovedPosition
        );
        let frame = reader.get_next_sample_for_track().unwrap();
        assert_eq!(
            frame.presentation_timestamp(),
            time_of_sample(frame_index * TONE_BLOCK_SIZE, TONE_SAMPLE_RATE)
        );
        assert!(frame.presentation_timestamp() <= target);
        assert!(frame.presentation_timestamp() + frame.duration() > target);
    };
    expect_seek_to_land_on_frame(Duration::from_milliseconds(3_500), 36);
    expect_seek_to_land_on_frame(Duration::from_milliseconds(7_990), TONE_FRAME_COUNT as u64 - 1);
    expect_seek_to_land_on_frame(Duration::from_milliseconds(96), 1);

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
    let first_frame = reader.get_next_sample_for_track().unwrap();
    assert_eq!(first_frame.presentation_timestamp(), Duration::zero());
    assert!(first_frame.new_codec_configuration().is_some());
}

#[test]
fn demuxer_seeks_through_the_seek_table() {
    let demuxer = demuxer_for(&read_fixture("FLAC/tone_8000_mono_seekpoints.flac")).unwrap();
    let (_track, mut reader) = audio_track(&*demuxer);
    assert_eq!(demuxer.total_duration().unwrap(), Duration::from_seconds(5));

    reader
        .seek_to_most_recent_keyframe(Duration::from_milliseconds(3_200), DemuxerSeekOptions::None)
        .unwrap();
    assert_eq!(
        reader.get_next_sample_for_track().unwrap().presentation_timestamp(),
        time_of_sample(6 * SEEKPOINTS_BLOCK_SIZE, SEEKPOINTS_SAMPLE_RATE)
    );

    reader
        .seek_to_most_recent_keyframe(Duration::from_milliseconds(4_900), DemuxerSeekOptions::None)
        .unwrap();
    let last_frame = reader.get_next_sample_for_track().unwrap();
    assert_eq!(
        last_frame.presentation_timestamp(),
        time_of_sample(9 * SEEKPOINTS_BLOCK_SIZE, SEEKPOINTS_SAMPLE_RATE)
    );
    assert_eq!(
        last_frame.presentation_timestamp() + last_frame.duration(),
        Duration::from_seconds(5)
    );
}

// An aborted read is retried by the next call, which delivers the frame the aborted read was after, so a pass
// interrupted anywhere delivers the same frames as one that was not.
#[test]
fn demuxer_resumes_an_aborted_read_with_the_frame_it_was_reading() {
    let file_data = read_fixture("buffered-ranges/tone.flac");

    let expected_frames;
    {
        let demuxer = demuxer_for(&file_data).unwrap();
        let (_track, mut reader) = audio_track(&*demuxer);
        expected_frames = read_every_frame(&mut *reader);
    }

    // The data ends inside a frame, so the read that blocks has part of its frame.
    let initial_chunk_size = (file_data.len() / 3) + 1000;
    let stream = IncrementallyPopulatedStream::create_empty();
    stream.set_expected_size(file_data.len() as u64);
    stream.add_chunk_at(0, &file_data[..initial_chunk_size]);

    let demuxer = FLACDemuxer::from_stream(&(stream.clone() as Arc<dyn MediaStream>)).unwrap();
    let (_track, mut reader) = audio_track(&*demuxer);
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
            actual_frames.extend(read_every_frame(&mut *reader));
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

// An abort that is reset before the reading thread looks at it still has to leave the frame it cut short to be read.
#[test]
fn demuxer_resumes_after_a_transient_abort() {
    let file_data = read_fixture("buffered-ranges/tone.flac");
    let headers = frame_headers_of(&file_data);
    assert!(headers.len() > 40);

    let expected_frames;
    {
        let demuxer = demuxer_for(&file_data).unwrap();
        let (_track, mut reader) = audio_track(&*demuxer);
        expected_frames = read_every_frame(&mut *reader);
    }

    let stream = TransientlyAbortingStream::create(file_data, headers[40].position, 0);
    let demuxer = FLACDemuxer::from_stream(&(stream.clone() as Arc<dyn MediaStream>)).unwrap();
    let (_track, mut reader) = audio_track(&*demuxer);

    let mut actual_frames = Vec::new();
    let mut aborted_read_count: usize = 0;
    loop {
        let frame = reader.get_next_sample_for_track();
        let frame = match frame {
            Err(error) => {
                if error.category() != DecoderErrorCategory::Aborted {
                    assert_eq!(error.category(), DecoderErrorCategory::EndOfStream);
                    break;
                }
                aborted_read_count += 1;
                continue;
            }
            Ok(frame) => frame,
        };
        actual_frames.push(FrameIdentity {
            timestamp: frame.presentation_timestamp(),
            byte_count: frame.data().len(),
        });
    }
    assert!(stream.has_aborted_a_read());
    assert_eq!(aborted_read_count, 1);
    assert_eq!(actual_frames, expected_frames);
}

// A frame whose body is damaged is still delivered, since the frame after it is where its header says. A frame whose
// header is damaged is lost, and the frame before it runs on to the next header.
#[test]
fn demuxer_reads_on_past_damaged_frames() {
    let mut file_data = read_fixture("buffered-ranges/tone.flac");
    let headers = frame_headers_of(&file_data);
    assert_eq!(headers.len(), TONE_FRAME_COUNT);

    let damaged_body_start = headers[10].position + headers[10].byte_size + 50;
    file_data[damaged_body_start..][..100].fill(0);
    file_data[headers[20].position..][..4].fill(0);

    let demuxer = demuxer_for(&file_data).unwrap();
    let (_track, mut reader) = audio_track(&*demuxer);
    let frames = read_every_frame(&mut *reader);

    assert_eq!(frames.len(), TONE_FRAME_COUNT - 1);
    let mut index = 0;
    for frame_index in 0..TONE_FRAME_COUNT as u64 {
        if frame_index == 20 {
            continue;
        }
        if index < frames.len() {
            assert_eq!(
                frames[index].timestamp,
                time_of_sample(frame_index * TONE_BLOCK_SIZE, TONE_SAMPLE_RATE)
            );
        }
        index += 1;
    }
}

#[test]
fn demuxer_skips_the_tags_around_a_stream() {
    let plain_data = read_fixture("buffered-ranges/tone.flac");
    let expected_frames;
    {
        let demuxer = demuxer_for(&plain_data).unwrap();
        let (_track, mut reader) = audio_track(&*demuxer);
        expected_frames = read_every_frame(&mut *reader);
    }

    // An ID3v2 tag of 100 bytes ahead of the stream, and an ID3v1 tag after it.
    let mut tagged_data = Vec::new();
    tagged_data.extend_from_slice(&[b'I', b'D', b'3', 3, 0, 0, 0, 0, 0, 100]);
    tagged_data.resize(tagged_data.len() + 100, 0);
    tagged_data.extend_from_slice(&plain_data);
    tagged_data.extend_from_slice(b"TAG");
    tagged_data.resize(tagged_data.len() + 125, 0);

    let demuxer = demuxer_for(&tagged_data).unwrap();
    let (_track, mut reader) = audio_track(&*demuxer);
    assert_eq!(read_every_frame(&mut *reader), expected_frames);
}

#[test]
fn demuxer_declines_what_it_cannot_read() {
    let not_flac = demuxer_for(&[0u8; 4096]);
    assert_eq!(error_of(not_flac).category(), DecoderErrorCategory::UnrecognizedFormat);

    let mut padding_first = Vec::new();
    padding_first.extend_from_slice(b"fLaC");
    padding_first.extend_from_slice(&[0x81, 0, 0, 10]);
    padding_first.resize(padding_first.len() + 10, 0);
    assert_eq!(
        error_of(demuxer_for(&padding_first)).category(),
        DecoderErrorCategory::Corrupted
    );

    let marker_only = b"fLaC".to_vec();
    assert!(demuxer_for(&marker_only).is_err());
}

#[test]
fn demuxer_refuses_sample_rates_outside_the_supported_range() {
    let with_sample_rate = |sample_rate: u32| {
        // The sample rate is the first 20 bits after STREAMINFO's block and frame sizes.
        const SAMPLE_RATE_OFFSET: usize = 8 + 10;
        let mut data = read_fixture("buffered-ranges/tone.flac");
        data[SAMPLE_RATE_OFFSET] = (sample_rate >> 12) as u8;
        data[SAMPLE_RATE_OFFSET + 1] = (sample_rate >> 4) as u8;
        data[SAMPLE_RATE_OFFSET + 2] = (((sample_rate & 0xF) << 4) as u8) | (data[SAMPLE_RATE_OFFSET + 2] & 0xF);
        data
    };

    assert!(demuxer_for(&with_sample_rate(MIN_AUDIO_SAMPLE_RATE)).is_ok());
    assert!(demuxer_for(&with_sample_rate(MAX_AUDIO_SAMPLE_RATE)).is_ok());

    let too_slow = demuxer_for(&with_sample_rate(MIN_AUDIO_SAMPLE_RATE - 1));
    assert_eq!(error_of(too_slow).category(), DecoderErrorCategory::NotImplemented);
    let too_fast = demuxer_for(&with_sample_rate(MAX_AUDIO_SAMPLE_RATE + 1));
    assert_eq!(error_of(too_fast).category(), DecoderErrorCategory::NotImplemented);
}

#[test]
fn demuxer_grows_the_duration_of_a_stream_that_does_not_state_its_length() {
    let mut file_data = read_fixture("buffered-ranges/tone.flac");
    // The total sample count is the 36 bits that end STREAMINFO's fixed fields, 8 bytes into the stream.
    file_data[8 + 13] &= 0xF0;
    file_data[8 + 14..][..4].fill(0);

    let event_loop = ManuallyPumpedEventLoop::create();
    let demuxer = demuxer_for(&file_data).unwrap();
    assert_eq!(demuxer.total_duration().unwrap(), Duration::zero());

    demuxer.set_scan_state_change_handler(event_loop.handle(), Some(Box::new(|_| {})));
    event_loop.pump_until(
        || demuxer.scan_state().duration == Duration::from_seconds(8),
        Duration::from_seconds(1),
    );
    demuxer.set_scan_state_change_handler(event_loop.handle(), None);
    assert_eq!(demuxer.scan_state().duration, Duration::from_seconds(8));

    let (_track, mut reader) = audio_track(&*demuxer);
    assert_eq!(read_every_frame(&mut *reader).len(), TONE_FRAME_COUNT);
}

// Over a network, a probe that lands past the target starts a request from an earlier position, so a seek into
// data that is not buffered should land before the target with as few probes as the stream's layout allows, then
// walk forward. This stream's first half is silence in tiny frames and its second half noise in large ones, so
// interpolating between the stream's ends overshoots a target in the first half by seconds. Only the metadata and
// the first frame are buffered, so that no scanned frame narrows the probing down.
#[test]
fn demuxer_seeks_into_unbuffered_data_with_few_requests() {
    let file_data = Arc::new(read_fixture("FLAC/silence_then_noise_8000_mono.flac"));
    let event_loop = ManuallyPumpedEventLoop::create();

    const HEAD_SIZE: usize = 100;
    let stream = IncrementallyPopulatedStream::create_empty();
    stream.set_expected_size(file_data.len() as u64);
    stream.add_chunk_at(0, &file_data[..HEAD_SIZE]);

    // Answer each request with everything from its offset to the end, so that only the seek's reads decide which
    // requests are made.
    let requested_offsets = Arc::new(Mutex::new(Vec::<u64>::new()));
    {
        let requested_offsets = requested_offsets.clone();
        let weak_stream = Arc::downgrade(&stream);
        stream.set_data_request_callback(
            event_loop.handle(),
            Some(Box::new(move |offset| {
                let Some(offset) = offset else {
                    return;
                };
                requested_offsets.lock().unwrap().push(offset);
                if let Some(stream) = weak_stream.upgrade() {
                    stream.add_chunk_at(offset, &file_data[offset as usize..]);
                }
            })),
        );
    }

    let demuxer = FLACDemuxer::from_stream(&(stream.clone() as Arc<dyn MediaStream>)).unwrap();
    let (_track, mut reader) = audio_track(&*demuxer);

    // The player stopped the fetch once its buffer was full and lets it go again for the seek, so every read of
    // data that is not buffered asks for a request from its own position.
    stream.set_may_idle(true);
    stream.set_may_idle(false);

    // 2.5 seconds falls in frame 4, well inside the silence.
    let target = Duration::from_milliseconds(2_500);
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

    let finished = event_loop.pump_until(|| seek_finished.load(Ordering::SeqCst), Duration::from_seconds(5));
    assert!(
        finished,
        "The seek did not finish after requests at {:?}",
        requested_offsets.lock().unwrap()
    );
    stream.set_data_request_callback(event_loop.handle(), None);
    let landed_timestamp = seeker_thread.join().unwrap();

    assert_eq!(
        landed_timestamp,
        time_of_sample(4 * SEEKPOINTS_BLOCK_SIZE, SEEKPOINTS_SAMPLE_RATE)
    );
    // One probe overshoots into the noise, and one step back by the noise's byte rate lands at the head.
    assert_eq!(requested_offsets.lock().unwrap().len(), 2);
}

// A header that nothing follows within a frame's reach was not a header, so the stream ends rather than delivering
// everything after it as one frame.
#[test]
fn demuxer_gives_up_on_a_frame_that_never_ends() {
    let file_data = read_fixture("buffered-ranges/tone.flac");
    let first_header = frame_headers_of(&file_data)[0];

    let mut headerless_data = file_data[..first_header.position + first_header.byte_size].to_vec();
    headerless_data.resize(headerless_data.len() + (5 * MIB), 0);

    let demuxer = demuxer_for(&headerless_data).unwrap();
    let (_track, mut reader) = audio_track(&*demuxer);
    assert!(read_every_frame(&mut *reader).is_empty());
}

#[test]
fn demuxer_reads_no_more_of_a_seek_table_than_it_can_use() {
    let file_data = read_fixture("buffered-ranges/tone.flac");
    let headers = frame_headers_of(&file_data);
    let first_frame_position = headers[0].position;

    // The stream's STREAMINFO, then a seek table of 70,000 points of which only the first 84 are real, then its frames.
    const SEEK_POINT_COUNT: usize = 70_000;
    let mut tabled_data = file_data[..4 + 4 + 34].to_vec();
    tabled_data[4] = 0x00;
    let table_size = (SEEK_POINT_COUNT * 18) as u32;
    tabled_data.extend_from_slice(&[
        0x83,
        (table_size >> 16) as u8,
        (table_size >> 8) as u8,
        table_size as u8,
    ]);
    for index in 0..SEEK_POINT_COUNT {
        let mut sample_number = u64::MAX;
        let mut byte_offset: u64 = 0;
        if index < headers.len() {
            sample_number = headers[index].sample_number;
            byte_offset = (headers[index].position - first_frame_position) as u64;
        }
        tabled_data.extend_from_slice(&sample_number.to_be_bytes());
        tabled_data.extend_from_slice(&byte_offset.to_be_bytes());
        tabled_data.extend_from_slice(&[0x12, 0x00]);
    }
    tabled_data.extend_from_slice(&file_data[first_frame_position..]);

    let stream = IncrementallyPopulatedStream::create_from_buffer(&tabled_data);
    let reader = Reader::from_stream(&mut *stream.create_cursor()).unwrap();
    assert_eq!(reader.seek_points().len(), headers.len());

    let demuxer = FLACDemuxer::from_stream(&(stream as Arc<dyn MediaStream>)).unwrap();
    let (_track, mut track_reader) = audio_track(&*demuxer);
    track_reader
        .seek_to_most_recent_keyframe(Duration::from_milliseconds(3_500), DemuxerSeekOptions::None)
        .unwrap();
    assert_eq!(
        track_reader
            .get_next_sample_for_track()
            .unwrap()
            .presentation_timestamp(),
        time_of_sample(36 * TONE_BLOCK_SIZE, TONE_SAMPLE_RATE)
    );
}
