/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::audio_block_timing::AudioBlockTiming;
use std::sync::atomic::{AtomicBool, Ordering};

const SAMPLE_RATE: u32 = 48000;
const FRAMES_PER_BLOCK: i64 = 1000;

fn make_timing(block_index: i64) -> AudioBlockTiming {
    let mut timing = AudioBlockTiming::default();
    timing.initialize_at_frame_index(block_index * FRAMES_PER_BLOCK, SAMPLE_RATE, FRAMES_PER_BLOCK);
    timing
}

fn media_time_for_frame(frame_index: i64) -> Duration {
    Duration::from_time_units(frame_index, 1, SAMPLE_RATE)
}

struct MediaTimeDataInBuffer {
    buffer: AnonymousBuffer,
    mapping: WritableSharedMemoryMapping,
}

impl MediaTimeDataInBuffer {
    fn create() -> Self {
        let buffer = AnonymousBuffer::create(size_of::<MediaTimeData>()).unwrap();
        let mapping = buffer.map_read_write().unwrap();
        // SAFETY: The mapping is new, aligned to a page and of the data's size, and nothing else reaches it yet.
        unsafe { mapping.as_mut_ptr().cast::<MediaTimeData>().write(MediaTimeData::new()) };
        Self { buffer, mapping }
    }

    fn data(&self) -> &MediaTimeData {
        // SAFETY: The mapping holds the data that create() wrote, all of which is read and written through atomics.
        unsafe { &*self.mapping.as_ptr().cast::<MediaTimeData>() }
    }

    fn create_reader(&self) -> MediaTimeReader {
        MediaTimeReader::create(duplicate_anonymous_buffer(&self.buffer).unwrap()).unwrap()
    }
}

// SAFETY: The mapped data is only read and written through atomics.
unsafe impl Sync for MediaTimeDataInBuffer {}

#[test]
fn fresh_clock_reads_zero() {
    let writer = MediaTimeWriter::create().unwrap();
    let reader = MediaTimeReader::create(writer.duplicate_buffer().unwrap()).unwrap();
    assert_eq!(reader.current_time_at(MonotonicTime::now()), Duration::zero());
}

#[test]
fn audio_anchor_refined_by_timing_ring() {
    let mut writer = MediaTimeWriter::create().unwrap();
    let reader = MediaTimeReader::create(writer.duplicate_buffer().unwrap()).unwrap();
    let base = MonotonicTime::now();

    for block in 0..4 {
        writer.timing_ring().enqueue(make_timing(block));
    }
    writer.publish_audio_anchor(base, 0, Duration::zero(), SAMPLE_RATE, MediaTimeProgression::Advancing);

    let at_10ms = reader.current_time_at(base + Duration::from_milliseconds(10));
    assert_eq!(at_10ms, media_time_for_frame(480));

    let at_50ms = reader.current_time_at(base + Duration::from_milliseconds(50));
    assert_eq!(at_50ms, media_time_for_frame(2400));
}

#[test]
fn time_clamps_at_ring_end() {
    let mut writer = MediaTimeWriter::create().unwrap();
    let reader = MediaTimeReader::create(writer.duplicate_buffer().unwrap()).unwrap();
    let base = MonotonicTime::now();

    for block in 0..4 {
        writer.timing_ring().enqueue(make_timing(block));
    }
    writer.publish_audio_anchor(base, 0, Duration::zero(), SAMPLE_RATE, MediaTimeProgression::Advancing);

    let far_future = reader.current_time_at(base + Duration::from_seconds(10));
    assert_eq!(far_future, make_timing(3).media_time_end());
}

#[test]
fn paused_anchor_freezes_time() {
    let mut writer = MediaTimeWriter::create().unwrap();
    let reader = MediaTimeReader::create(writer.duplicate_buffer().unwrap()).unwrap();
    let base = MonotonicTime::now();

    for block in 0..4 {
        writer.timing_ring().enqueue(make_timing(block));
    }
    writer.publish_audio_anchor(
        base,
        2400,
        media_time_for_frame(2400),
        SAMPLE_RATE,
        MediaTimeProgression::Stopped,
    );

    assert_eq!(reader.current_time_at(base), media_time_for_frame(2400));
    assert_eq!(
        reader.current_time_at(base + Duration::from_seconds(5)),
        media_time_for_frame(2400)
    );
}

#[test]
fn resuming_anchor_holds_time_until_the_output_anchors_it() {
    let mut writer = MediaTimeWriter::create().unwrap();
    let reader = MediaTimeReader::create(writer.duplicate_buffer().unwrap()).unwrap();
    let base = MonotonicTime::now();

    for block in 0..4 {
        writer.timing_ring().enqueue(make_timing(block));
    }
    writer.publish_audio_anchor(
        base,
        2400,
        media_time_for_frame(2400),
        SAMPLE_RATE,
        MediaTimeProgression::Resuming,
    );

    let while_resuming = reader.time_state(base + Duration::from_milliseconds(50));
    assert_eq!(while_resuming.time, media_time_for_frame(2400));
    assert!(while_resuming.is_advancing);
    assert_eq!(
        reader
            .output_frame_index(base + Duration::from_milliseconds(50))
            .unwrap(),
        2400
    );

    // The output then anchors the same frame to when it will be heard, and the time advances from there.
    writer.publish_audio_anchor(
        base + Duration::from_milliseconds(60),
        2400,
        media_time_for_frame(2400),
        SAMPLE_RATE,
        MediaTimeProgression::Advancing,
    );
    assert_eq!(
        reader.current_time_at(base + Duration::from_milliseconds(60)),
        media_time_for_frame(2400)
    );
    assert_eq!(
        reader.current_time_at(base + Duration::from_milliseconds(70)),
        media_time_for_frame(2880)
    );
}

#[test]
fn empty_ring_falls_back_to_anchor_without_extrapolating() {
    let mut writer = MediaTimeWriter::create().unwrap();
    let reader = MediaTimeReader::create(writer.duplicate_buffer().unwrap()).unwrap();
    let base = MonotonicTime::now();

    let anchor_time = Duration::from_seconds(10);
    writer.publish_audio_anchor(base, 480000, anchor_time, SAMPLE_RATE, MediaTimeProgression::Advancing);

    assert_eq!(reader.current_time_at(base + Duration::from_seconds(5)), anchor_time);
}

#[test]
fn hard_seek_lowers_time_across_epochs() {
    let mut writer = MediaTimeWriter::create().unwrap();
    let reader = MediaTimeReader::create(writer.duplicate_buffer().unwrap()).unwrap();
    let base = MonotonicTime::now();

    for block in 0..4 {
        writer.timing_ring().enqueue(make_timing(block));
    }
    writer.publish_audio_anchor(base, 0, Duration::zero(), SAMPLE_RATE, MediaTimeProgression::Advancing);

    // Raise the reader's floor within the first epoch.
    let before_seek = reader.current_time_at(base + Duration::from_milliseconds(50));
    assert_eq!(before_seek, media_time_for_frame(2400));

    let target = Duration::from_milliseconds(10);
    writer.seek(target);

    // The seek window reads the target at any time, below the previous floor.
    assert_eq!(reader.current_time_at(base + Duration::from_seconds(1)), target);
    assert_eq!(reader.current_time_at(base + Duration::from_seconds(2)), target);
}

#[test]
fn floor_is_monotonic_within_an_epoch() {
    let mut writer = MediaTimeWriter::create().unwrap();
    let reader = MediaTimeReader::create(writer.duplicate_buffer().unwrap()).unwrap();
    let base = MonotonicTime::now();

    writer.publish_audio_anchor(
        base,
        4800,
        Duration::from_milliseconds(100),
        SAMPLE_RATE,
        MediaTimeProgression::Stopped,
    );
    assert_eq!(reader.current_time_at(base), Duration::from_milliseconds(100));

    // An anchor that regresses without a seek must not move time backwards.
    writer.publish_audio_anchor(
        base,
        4320,
        Duration::from_milliseconds(90),
        SAMPLE_RATE,
        MediaTimeProgression::Stopped,
    );
    assert_eq!(reader.current_time_at(base), Duration::from_milliseconds(100));
}

#[test]
fn monotonic_mode_scales_by_playback_rate() {
    let mut writer = MediaTimeWriter::create().unwrap();
    let reader = MediaTimeReader::create(writer.duplicate_buffer().unwrap()).unwrap();
    let base = MonotonicTime::now();

    writer.publish_monotonic_anchor(base, Duration::from_seconds(1), 2.0, MediaTimeProgression::Advancing);
    assert_eq!(
        reader.current_time_at(base + Duration::from_milliseconds(500)),
        Duration::from_seconds(2)
    );

    // A rate change re-anchors at the current media time.
    writer.publish_monotonic_anchor(
        base + Duration::from_milliseconds(500),
        Duration::from_seconds(2),
        1.0,
        MediaTimeProgression::Advancing,
    );
    assert_eq!(
        reader.current_time_at(base + Duration::from_milliseconds(1500)),
        Duration::from_seconds(3)
    );
}

#[test]
fn clock_is_readable_through_a_second_mapping() {
    let mut writer = MediaTimeWriter::create().unwrap();

    let reader_buffer = writer.duplicate_buffer().unwrap();
    let reader = MediaTimeReader::create(reader_buffer).unwrap();

    let base = MonotonicTime::now();
    writer.publish_monotonic_anchor(base, Duration::from_seconds(7), 1.0, MediaTimeProgression::Stopped);
    assert_eq!(
        reader.current_time_at(base + Duration::from_seconds(1)),
        Duration::from_seconds(7)
    );
}

#[test]
fn torn_write_returns_the_readers_floor() {
    let data_in_buffer = MediaTimeDataInBuffer::create();
    let data = data_in_buffer.data();
    let reader = data_in_buffer.create_reader();
    let base = MonotonicTime::now();

    data.record.write(|slot| {
        let mut record = slot.load_relaxed();
        record.mode = MediaTimeMode::MonotonicDriven;
        record.anchor_media_time_nanoseconds = Duration::from_seconds(5).to_nanoseconds();
        slot.store_relaxed(record);
    });
    assert_eq!(reader.current_time_at(base), Duration::from_seconds(5));

    // While a write is in progress (an odd version), the reader stays on its last good value.
    let write_in_progress = AtomicBool::new(false);
    let finish_write = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let stuck_writer = std::thread::Builder::new()
            .name("StuckClockWriter".into())
            .spawn_scoped(scope, || {
                data_in_buffer.data().record.write(|_| {
                    write_in_progress.store(true, Ordering::SeqCst);
                    while !finish_write.load(Ordering::SeqCst) {
                        std::hint::spin_loop();
                    }
                });
            })
            .unwrap();
        while !write_in_progress.load(Ordering::SeqCst) {
            std::hint::spin_loop();
        }
        assert_eq!(reader.current_time_at(base), Duration::from_seconds(5));
        finish_write.store(true, Ordering::SeqCst);
        stuck_writer.join().unwrap();
    });
}

#[test]
fn concurrent_writer_and_reader() {
    let mut writer = MediaTimeWriter::create().unwrap();
    let reader = MediaTimeReader::create(writer.duplicate_buffer().unwrap()).unwrap();
    let anchor_count = 100_000;
    let base = MonotonicTime::now();

    let writer_done = AtomicBool::new(false);

    std::thread::scope(|scope| {
        let writer_thread = std::thread::Builder::new()
            .name("ClockWriter".into())
            .spawn_scoped(scope, || {
                for i in 1..=anchor_count {
                    writer.publish_monotonic_anchor(
                        base,
                        Duration::from_microseconds(i),
                        1.0,
                        MediaTimeProgression::Stopped,
                    );
                }
                writer_done.store(true, Ordering::SeqCst);
            })
            .unwrap();

        // Paused anchors only ever increase within this epoch, so reads must be monotonic, and a
        // torn read would either fail the version check or get caught by the final exact match.
        let mut last_time = Duration::zero();
        while !writer_done.load(Ordering::SeqCst) {
            let time = reader.current_time_at(base);
            assert!(time >= last_time);
            last_time = time;
        }
        writer_thread.join().unwrap();
    });

    assert_eq!(reader.current_time_at(base), Duration::from_microseconds(anchor_count));
}

// The clock's record and timings are written by another process, so ones that describe a clock that cannot run must
// read as a clock stopped at its anchor rather than abort the reader.
#[test]
fn clocks_that_cannot_advance_read_as_stopped() {
    let data_in_buffer = MediaTimeDataInBuffer::create();
    let data = data_in_buffer.data();
    let reader = data_in_buffer.create_reader();
    let base = MonotonicTime::now();

    let write_record = |mode: MediaTimeMode, sample_rate: u32, playback_rate: f32| {
        data.record.write(|slot| {
            let mut record = slot.load_relaxed();
            record.mode = mode;
            record.progression = MediaTimeProgression::Advancing;
            record.anchor_monotonic_nanoseconds = base.nanoseconds();
            record.anchor_media_time_nanoseconds = Duration::from_seconds(5).to_nanoseconds();
            record.sample_rate = sample_rate;
            record.playback_rate = playback_rate;
            slot.store_relaxed(record);
        });
    };

    write_record(MediaTimeMode::AudioDriven, 0, 1.0);
    let state = reader.time_state(base + Duration::from_seconds(1));
    assert_eq!(state.time, Duration::from_seconds(5));
    assert!(!state.is_advancing);
    assert_eq!(reader.output_frame_index(base + Duration::from_seconds(1)), Some(0));

    write_record(MediaTimeMode::MonotonicDriven, 0, f32::NAN);
    assert_eq!(
        reader.current_time_at(base + Duration::from_seconds(1)),
        Duration::from_seconds(5)
    );

    write_record(MediaTimeMode::AudioDriven, 48000, 1.0);
    let mut empty_block = AudioBlockTiming::default();
    empty_block.initialize_at_frame_index(0, 48000, 0);
    data.timing_ring.enqueue(empty_block);
    assert_eq!(reader.current_time_at(base), Duration::from_seconds(5));
}

#[test]
fn records_of_no_known_mode_or_progression_read_as_their_anchor() {
    let data_in_buffer = MediaTimeDataInBuffer::create();
    let data = data_in_buffer.data();
    let reader = data_in_buffer.create_reader();
    let base = MonotonicTime::now();

    data.record.write(|slot| {
        let mut record = slot.load_relaxed();
        record.mode = MediaTimeMode(7);
        record.progression = MediaTimeProgression::Advancing;
        record.anchor_monotonic_nanoseconds = base.nanoseconds();
        record.anchor_media_time_nanoseconds = Duration::from_seconds(5).to_nanoseconds();
        record.sample_rate = 48000;
        slot.store_relaxed(record);
    });
    let state = reader.time_state(base + Duration::from_seconds(1));
    assert_eq!(state.time, Duration::from_seconds(5));
    assert!(!state.is_advancing);
    assert_eq!(reader.output_frame_index(base + Duration::from_seconds(1)), None);

    data.record.write(|slot| {
        let mut record = slot.load_relaxed();
        record.mode = MediaTimeMode::AudioDriven;
        record.progression = MediaTimeProgression(9);
        slot.store_relaxed(record);
    });
    let state = reader.time_state(base + Duration::from_seconds(1));
    assert_eq!(state.time, Duration::from_seconds(5));
    assert!(state.is_advancing);
    assert_eq!(reader.output_frame_index(base + Duration::from_seconds(1)), Some(0));
}

#[test]
fn readers_refuse_buffers_that_cannot_hold_a_clock() {
    assert!(MediaTimeReader::create(AnonymousBuffer::empty()).is_err());
    let too_small = AnonymousBuffer::create(size_of::<MediaTimeData>() - 1).unwrap();
    assert!(MediaTimeReader::create(too_small).is_err());
}

#[test]
fn readers_go_as_their_buffer() {
    let writer = MediaTimeWriter::create().unwrap();
    let reader = MediaTimeReader::create(writer.duplicate_buffer().unwrap()).unwrap();

    let mut encoder = Encoder::new();
    encoder.encode(&reader).unwrap();
    let (bytes, attachments) = encoder.finish();
    let mut expected = vec![1u8];
    expected.extend_from_slice(&(size_of::<MediaTimeData>() as u64).to_ne_bytes());
    assert_eq!(bytes, expected);
    assert_eq!(attachments.len(), 1);

    let received = Decoder::new(&bytes, attachments).decode::<MediaTimeReader>().unwrap();
    let mut writer = writer;
    let base = MonotonicTime::now();
    writer.publish_monotonic_anchor(base, Duration::from_seconds(3), 1.0, MediaTimeProgression::Stopped);
    assert_eq!(received.current_time_at(base), Duration::from_seconds(3));

    assert!(matches!(
        Decoder::new(&[0], []).decode::<MediaTimeReader>(),
        Err(DecodeError::InvalidValue("Invalid playback clock buffer"))
    ));
}
