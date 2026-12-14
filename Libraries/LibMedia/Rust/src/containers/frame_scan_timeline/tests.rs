/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::incrementally_populated_stream::IncrementallyPopulatedStream;
use crate::media_stream::StreamSeekMode;
use crate::time_ranges::TimeRanges;
use std::sync::Arc;

// A stream of fixed-size frames, so that a byte position and a timestamp convert to each other by
// arithmetic the test can state outright. Only reading a frame consults the stream, so what a scan
// can reach is decided by which bytes have arrived, the way it is for a real container.

const FRAME_BYTE_SIZE: usize = 100;
const FRAME_COUNT: usize = 1000;
const FILE_BYTE_SIZE: usize = FRAME_BYTE_SIZE * FRAME_COUNT;

// Frames within these bytes carry twice the time for the same size, so that a test can give a
// stream a rate that differs from what the rest of it would predict.
#[derive(Clone, Copy)]
struct DoubledFrameBytes {
    start: usize,
    end: usize,
}

// Bytes within these hold no frames, the way a tag can sit between two concatenated streams or after
// the audio. Reading a frame among them finds the first one after them, as a resynchronizing reader
// does once it has read through them.
#[derive(Clone, Copy)]
struct NonFrameBytes {
    start: usize,
    end: usize,
}

impl NonFrameBytes {
    fn contains(&self, position: usize) -> bool {
        position >= self.start && position < self.end
    }
}

type PositionCallback = Arc<dyn Fn(usize) + Send + Sync>;

#[derive(Default)]
struct StreamShape {
    doubled_frame_bytes: Option<DoubledFrameBytes>,
    non_frame_bytes: Option<NonFrameBytes>,
    // Runs while a seek resolves its frame boundary, standing in for the blocking read that brings the
    // bytes around the target into the stream, and for the scan thread running in the meantime.
    on_resync: Option<PositionCallback>,
    // Runs when the seek cursor reads a frame that has not arrived, standing in for a blocking read
    // waiting for its bytes.
    blocking_cursor: Option<usize>,
    on_blocked_read: Option<PositionCallback>,
}

impl StreamShape {
    fn is_non_frame_byte(&self, position: usize) -> bool {
        self.non_frame_bytes
            .is_some_and(|non_frame_bytes| non_frame_bytes.contains(position))
    }
}

// What a real resync reads: a chunk back from the target and the frames that verify a boundary.
const RESYNC_BYTES_BEFORE_TARGET: usize = 4096;
const RESYNC_BYTES_AFTER_TARGET: usize = 400;

fn cursor_address(cursor: &dyn MediaStreamCursor) -> usize {
    std::ptr::from_ref(cursor).cast::<()>() as usize
}

struct FixedSizeFrames {
    shape: Arc<Mutex<StreamShape>>,
}

fn bytes_are_readable(cursor: &mut dyn MediaStreamCursor, start: usize, end: usize) -> bool {
    if cursor.seek(start as i64, StreamSeekMode::SetPosition).is_err() {
        return false;
    }
    let data = cursor.read_bytes(end - start);
    data.is_ok_and(|data| data.len() == end - start)
}

impl FrameScanSource for FixedSizeFrames {
    fn next_frame(&self, cursor: &mut dyn MediaStreamCursor, mut position: usize) -> DecoderErrorOr<Option<Frame>> {
        let (non_frame_bytes, doubled_frame_bytes, is_blocking_cursor, on_blocked_read) = {
            let shape = self.shape.lock().unwrap();
            let non_frame_bytes = if shape.is_non_frame_byte(position) {
                shape.non_frame_bytes
            } else {
                None
            };
            (
                non_frame_bytes,
                shape.doubled_frame_bytes,
                shape.blocking_cursor == Some(cursor_address(cursor)),
                shape.on_blocked_read.clone(),
            )
        };

        if let Some(non_frame_bytes) = non_frame_bytes {
            if !bytes_are_readable(cursor, position, non_frame_bytes.end) {
                return Ok(None);
            }
            position = non_frame_bytes.end;
        }

        let mut readable = bytes_are_readable(cursor, position, position + FRAME_BYTE_SIZE);
        if !readable
            && is_blocking_cursor
            && let Some(on_blocked_read) = on_blocked_read
        {
            on_blocked_read(position);
            readable = bytes_are_readable(cursor, position, position + FRAME_BYTE_SIZE);
        }
        if !readable {
            return Ok(None);
        }

        let mut sample_count = 1152u32;
        if let Some(doubled_frame_bytes) = doubled_frame_bytes
            && position >= doubled_frame_bytes.start
            && position < doubled_frame_bytes.end
        {
            sample_count *= 2;
        }
        Ok(Some(Frame {
            position,
            byte_size: FRAME_BYTE_SIZE,
            duration: SampleDuration {
                sample_count,
                sample_rate: 48000,
            },
        }))
    }

    fn find_boundary_at_or_after(
        &self,
        _: &mut dyn MediaStreamCursor,
        start_byte: usize,
        upper_bound: usize,
    ) -> DecoderErrorOr<Option<usize>> {
        let shape = self.shape.lock().unwrap();
        let mut boundary = start_byte.div_ceil(FRAME_BYTE_SIZE) * FRAME_BYTE_SIZE;
        if shape.is_non_frame_byte(boundary) {
            boundary = shape.non_frame_bytes.unwrap().end;
        }
        if boundary + FRAME_BYTE_SIZE > upper_bound {
            return Ok(None);
        }
        Ok(Some(boundary))
    }

    fn find_boundary_at_or_before(
        &self,
        _: &mut dyn MediaStreamCursor,
        target_byte: usize,
        lower_bound: usize,
        upper_bound: usize,
    ) -> DecoderErrorOr<Option<usize>> {
        let on_resync = self.shape.lock().unwrap().on_resync.clone();
        if let Some(on_resync) = on_resync {
            on_resync(target_byte);
        }

        let shape = self.shape.lock().unwrap();
        let mut boundary = min(target_byte, upper_bound) / FRAME_BYTE_SIZE * FRAME_BYTE_SIZE;
        while boundary + FRAME_BYTE_SIZE > upper_bound && boundary >= FRAME_BYTE_SIZE {
            boundary -= FRAME_BYTE_SIZE;
        }
        if shape.is_non_frame_byte(boundary) {
            boundary = shape.non_frame_bytes.unwrap().start - FRAME_BYTE_SIZE;
        }
        if boundary < lower_bound {
            return Ok(None);
        }
        Ok(Some(boundary))
    }
}

fn arrive_in(stream: &IncrementallyPopulatedStream, start: usize, end: usize) {
    let bytes = vec![0u8; end - start];
    stream.add_chunk_at(start as u64, &bytes);
}

struct Fixture {
    file_byte_size: usize,
    stream: Arc<IncrementallyPopulatedStream>,
    scan_cursor: Box<dyn MediaStreamCursor>,
    seek_cursor: Box<dyn MediaStreamCursor>,
    shape: Arc<Mutex<StreamShape>>,
    timeline: FrameScanTimeline,
}

impl Fixture {
    fn new(
        duration: Duration,
        duration_source: DurationSource,
        declared_byte_count: Option<usize>,
        file_byte_size: usize,
    ) -> Self {
        let stream = IncrementallyPopulatedStream::create_empty();
        let mut scan_cursor = stream.create_cursor();
        let mut seek_cursor = stream.create_cursor();
        let shape = Arc::new(Mutex::new(StreamShape::default()));
        let timeline = FrameScanTimeline::new(
            Box::new(FixedSizeFrames { shape: shape.clone() }),
            0,
            duration,
            duration_source,
            declared_byte_count,
        );

        stream.set_expected_size(file_byte_size as u64);
        scan_cursor.set_is_blocking(false);
        seek_cursor.set_is_blocking(false);

        {
            let mut shape = shape.lock().unwrap();
            shape.blocking_cursor = Some(cursor_address(&*seek_cursor));
            let resync_stream = stream.clone();
            shape.on_resync = Some(Arc::new(move |target_byte| {
                arrive_in(
                    &resync_stream,
                    target_byte - min(target_byte, RESYNC_BYTES_BEFORE_TARGET),
                    min(target_byte + RESYNC_BYTES_AFTER_TARGET, file_byte_size),
                );
            }));
            let blocked_read_stream = stream.clone();
            shape.on_blocked_read = Some(Arc::new(move |position| {
                if position + FRAME_BYTE_SIZE <= file_byte_size {
                    arrive_in(&blocked_read_stream, position, position + FRAME_BYTE_SIZE);
                }
            }));
        }

        Self {
            file_byte_size,
            stream,
            scan_cursor,
            seek_cursor,
            shape,
            timeline,
        }
    }

    fn estimated(duration: Duration) -> Self {
        Self::new(duration, DurationSource::Estimated, None, FILE_BYTE_SIZE)
    }

    fn set_doubled_frame_bytes(&self, start: usize, end: usize) {
        self.shape.lock().unwrap().doubled_frame_bytes = Some(DoubledFrameBytes { start, end });
    }

    fn set_non_frame_bytes(&self, start: usize, end: usize) {
        self.shape.lock().unwrap().non_frame_bytes = Some(NonFrameBytes { start, end });
    }

    fn set_on_resync(&self, on_resync: impl Fn(&IncrementallyPopulatedStream, usize) + Send + Sync + 'static) {
        let stream = self.stream.clone();
        self.shape.lock().unwrap().on_resync = Some(Arc::new(move |target_byte| on_resync(&stream, target_byte)));
    }

    fn set_on_blocked_read(
        &self,
        on_blocked_read: impl Fn(&IncrementallyPopulatedStream, usize) + Send + Sync + 'static,
    ) {
        let stream = self.stream.clone();
        self.shape.lock().unwrap().on_blocked_read = Some(Arc::new(move |position| on_blocked_read(&stream, position)));
    }

    fn arrive(&self, start: usize, end: usize) {
        arrive_in(&self.stream, start, end);
    }

    fn scan(&mut self) -> TimeRanges {
        self.timeline
            .buffered_time_ranges(
                &mut *self.scan_cursor,
                &self.stream.available_byte_ranges(),
                Some(self.file_byte_size as u64),
            )
            .time_ranges
    }

    fn seek_to(&mut self, timestamp: Duration) -> SeekedPosition {
        self.timeline
            .seek_to_timestamp(&mut *self.scan_cursor, &mut *self.seek_cursor, &*self.stream, timestamp)
            .unwrap()
    }
}

fn expect_range(ranges: &TimeRanges, index: usize, start_milliseconds: i64, end_milliseconds: i64) {
    assert!(index < ranges.size());
    assert_eq!(ranges[index].start, Duration::from_milliseconds(start_milliseconds));
    assert_eq!(ranges[index].end, Duration::from_milliseconds(end_milliseconds));
}

fn expect_same_range(ranges: &TimeRanges, index: usize, expected_ranges: &TimeRanges, expected_index: usize) {
    assert!(index < ranges.size() && expected_index < expected_ranges.size());
    assert_eq!(ranges[index].start, expected_ranges[expected_index].start);
    assert_eq!(ranges[index].end, expected_ranges[expected_index].end);
}

#[test]
fn a_range_the_scan_creates_is_placed_at_the_rate_walked_before_it() {
    // The stream is 24 seconds long, but only 2 were estimated from its first frames.
    let mut fixture = Fixture::estimated(Duration::from_milliseconds(2_000));
    fixture.arrive(0, 10_000);
    fixture.arrive(50_000, 60_000);

    // The 10000 walked bytes carry 2.4 seconds, so the 40000 bytes of the gap are given 9.6.
    let ranges = fixture.scan();
    assert_eq!(ranges.size(), 2);
    expect_range(&ranges, 0, 0, 2_400);
    expect_range(&ranges, 1, 12_000, 14_400);
    assert_eq!(fixture.timeline.duration(), Duration::from_milliseconds(24_000));
}

#[test]
fn a_range_keeps_its_start_while_it_grows() {
    // The second half of the stream carries twice the time per byte, so that growing the second
    // range would move it if what it is worth were measured against itself.
    let mut fixture = Fixture::estimated(Duration::from_milliseconds(2_000));
    fixture.set_doubled_frame_bytes(50_000, FILE_BYTE_SIZE);
    fixture.arrive(0, 10_000);
    fixture.arrive(50_000, 60_000);
    let before_growth = fixture.scan();
    expect_range(&before_growth, 1, 12_000, 16_800);

    fixture.arrive(60_000, 70_000);
    let after_growth = fixture.scan();
    assert_eq!(after_growth.size(), 2);
    expect_range(&after_growth, 1, 12_000, 21_600);
}

#[test]
fn a_duration_never_falls_below_the_frames_that_were_walked() {
    let mut fixture = Fixture::estimated(Duration::from_milliseconds(2_000));
    fixture.arrive(0, 10_000);
    fixture.arrive(50_000, 60_000);
    let ranges = fixture.scan();
    assert!(fixture.timeline.duration() >= ranges[ranges.size() - 1].end);

    // The frames that reached furthest into the stream are gone, but what is left was still walked.
    fixture.stream.remove_byte_range(50_000, 60_000);
    let remaining = fixture.scan();
    assert!(fixture.timeline.duration() >= remaining[remaining.size() - 1].end);
}

#[test]
fn a_seek_into_a_gap_lands_between_the_ranges_around_it() {
    let mut fixture = Fixture::estimated(Duration::from_milliseconds(2_000));
    fixture.set_doubled_frame_bytes(50_000, FILE_BYTE_SIZE);
    fixture.arrive(0, 10_000);
    fixture.arrive(50_000, 60_000);
    let ranges = fixture.scan();
    assert_eq!(ranges.size(), 2);

    let seeked = fixture.seek_to(Duration::from_milliseconds(8_000));
    assert!(seeked.timestamp > ranges[0].end);
    assert!(seeked.timestamp < ranges[1].start);
}

#[test]
fn a_seek_into_a_gap_hours_long_lands_on_the_line_through_it() {
    // Ten hours of frames, whose byte and tick spans multiply past what 64 bits can hold.
    let mut fixture = Fixture::new(
        Duration::from_milliseconds(2_000),
        DurationSource::Estimated,
        None,
        150_000_000,
    );
    fixture.arrive(0, 10_000);
    fixture.scan();
    assert_eq!(fixture.timeline.duration(), Duration::from_seconds(36_000));

    let seeked = fixture.seek_to(Duration::from_seconds(18_000));
    assert_eq!(seeked.byte_position, 75_000_000);
    assert_eq!(seeked.timestamp, Duration::from_seconds(18_000));
}

#[test]
fn a_seek_lands_on_the_frame_the_arriving_bytes_put_under_its_target() {
    let mut fixture = Fixture::estimated(Duration::from_milliseconds(24_000));
    fixture.set_doubled_frame_bytes(50_000, FILE_BYTE_SIZE);
    fixture.arrive(0, 60_000);
    fixture.scan();

    // Resolving the boundary reads backwards from its estimate, so bytes arrive from before the
    // target. The range they form starts on the line, and its frames carry more than the line gave
    // them, so the target falls a frame or two before the estimated byte.
    fixture.set_on_resync(|stream, target_byte| arrive_in(stream, target_byte - 300, FILE_BYTE_SIZE));

    let seeked = fixture.seek_to(Duration::from_milliseconds(22_800));
    assert_eq!(seeked.byte_position, 81_300);
    assert_eq!(seeked.timestamp, Duration::from_milliseconds(22_784));

    let ranges = fixture.scan();
    assert_eq!(ranges.size(), 2);
    expect_range(&ranges, 1, 22_736, 31_760);
}

#[test]
fn seeking_twice_to_the_same_timestamp_lands_on_the_same_byte() {
    let mut fixture = Fixture::estimated(Duration::from_milliseconds(24_000));
    fixture.set_doubled_frame_bytes(50_000, FILE_BYTE_SIZE);
    fixture.arrive(0, 60_000);
    fixture.scan();

    fixture.set_on_resync(|stream, target_byte| arrive_in(stream, target_byte - 300, FILE_BYTE_SIZE));

    // A seek is dispatched on both mouse down and mouse up, so the same target has to resolve to
    // the same byte even though the first one moved what the timeline knows.
    let target = Duration::from_milliseconds(22_800);
    let first = fixture.seek_to(target);
    fixture.scan();

    let second = fixture.seek_to(target);
    assert_eq!(second.byte_position, first.byte_position);
    assert_eq!(second.timestamp, first.timestamp);
}

#[test]
fn seeking_forward_into_a_gap_moves_no_other_range() {
    let mut fixture = Fixture::estimated(Duration::from_milliseconds(2_000));
    fixture.arrive(0, 10_000);
    fixture.arrive(50_000, 60_000);
    fixture.scan();

    let mut seeked = fixture.seek_to(Duration::from_milliseconds(20_000));
    assert_eq!(seeked.byte_position, 83_300);
    assert_eq!(seeked.timestamp, Duration::from_milliseconds(19_992));

    fixture.arrive(83_300, 90_000);
    let mut ranges = fixture.scan();
    assert_eq!(ranges.size(), 3);
    expect_range(&ranges, 0, 0, 2_400);
    expect_range(&ranges, 1, 12_000, 14_400);
    expect_range(&ranges, 2, 19_032, 21_600);
    assert_eq!(fixture.timeline.duration(), Duration::from_milliseconds(24_000));

    seeked = fixture.seek_to(Duration::from_milliseconds(8_000));
    assert_eq!(seeked.byte_position, 33_300);
    assert_eq!(seeked.timestamp, Duration::from_milliseconds(7_992));

    fixture.arrive(33_300, 40_000);
    ranges = fixture.scan();
    assert_eq!(ranges.size(), 4);
    expect_range(&ranges, 0, 0, 2_400);
    expect_range(&ranges, 1, 7_032, 9_600);
    expect_range(&ranges, 2, 12_000, 14_400);
    expect_range(&ranges, 3, 19_032, 21_600);
    assert_eq!(fixture.timeline.duration(), Duration::from_milliseconds(24_000));
}

#[test]
fn seeking_backward_into_a_gap_moves_no_other_range() {
    let mut fixture = Fixture::estimated(Duration::from_milliseconds(2_000));
    fixture.arrive(0, 10_000);
    fixture.scan();

    // Buffer from near the end to the end of the stream, then seek back before it.
    let mut seeked = fixture.seek_to(Duration::from_milliseconds(20_000));
    fixture.arrive(seeked.byte_position as usize, FILE_BYTE_SIZE);
    let before_seek = fixture.scan();
    assert_eq!(before_seek.size(), 2);
    expect_range(&before_seek, 1, 19_032, 24_000);
    let duration_before_seek = fixture.timeline.duration();

    seeked = fixture.seek_to(Duration::from_milliseconds(10_000));
    assert!(seeked.timestamp > before_seek[0].end);
    assert!(seeked.timestamp < before_seek[1].start);

    fixture.arrive(seeked.byte_position as usize, seeked.byte_position as usize + 5_000);
    let after_seek = fixture.scan();
    assert_eq!(after_seek.size(), 3);
    expect_same_range(&after_seek, 0, &before_seek, 0);
    expect_same_range(&after_seek, 2, &before_seek, 1);
    assert_eq!(fixture.timeline.duration(), duration_before_seek);
}

#[test]
fn a_seek_lands_on_the_walked_frame_when_the_range_behind_reaches_it() {
    // The bytes the resync waits for run from the end of the playing range up to the target, so
    // that range walks through the target and places it by its frames rather than by the line.
    let mut fixture = Fixture::estimated(Duration::from_milliseconds(2_000));
    fixture.set_doubled_frame_bytes(11_000, 20_000);
    fixture.arrive(0, 10_000);
    fixture.scan();

    fixture.set_on_resync(|stream, _| arrive_in(stream, 10_000, 20_000));

    let seeked = fixture.seek_to(Duration::from_milliseconds(3_000));
    assert_eq!(seeked.byte_position, 11_700);
    assert_eq!(seeked.timestamp, Duration::from_milliseconds(2_976));

    let ranges = fixture.scan();
    assert_eq!(ranges.size(), 1);
    expect_range(&ranges, 0, 0, 6_960);

    let again = fixture.seek_to(Duration::from_milliseconds(3_000));
    assert_eq!(again.byte_position, seeked.byte_position);
    assert_eq!(again.timestamp, seeked.timestamp);
}

#[test]
fn a_seek_landing_just_before_a_range_forms_a_range_up_to_it() {
    let mut fixture = Fixture::estimated(Duration::from_milliseconds(2_000));
    fixture.arrive(0, 10_000);
    fixture.scan();

    let mut seeked = fixture.seek_to(Duration::from_milliseconds(20_000));
    fixture.arrive(seeked.byte_position as usize, 90_000);
    let mut ranges = fixture.scan();
    expect_range(&ranges, 1, 19_032, 21_600);

    // The resync reads back from a target just before that range, so its bytes join the range's
    // without a range of their own. They get one, and the seek lands within it rather than reading
    // the whole gap from the first range.
    seeked = fixture.seek_to(Duration::from_milliseconds(19_000));
    assert_eq!(seeked.byte_position, 79_100);
    assert_eq!(seeked.timestamp, Duration::from_milliseconds(18_984));

    ranges = fixture.scan();
    assert_eq!(ranges.size(), 2);
    expect_range(&ranges, 0, 0, 2_400);
    expect_range(&ranges, 1, 18_024, 21_600);
}

#[test]
fn a_seek_waits_for_the_frame_spanning_its_target() {
    // The walked frames carry twice the time of the gap's, so the line places the target earlier in
    // the gap than its frames do, and the bytes the resync brought in end before the frame spanning
    // it. The seek reads on until it reaches that frame, and a later seek finds the same one.
    let mut fixture = Fixture::estimated(Duration::from_milliseconds(2_000));
    fixture.set_doubled_frame_bytes(0, 60_000);
    fixture.arrive(0, 60_000);
    fixture.scan();

    fixture.set_on_resync(|stream, target_byte| arrive_in(stream, target_byte - 300, target_byte + 100));
    fixture.set_on_blocked_read(|stream, position| arrive_in(stream, position, position + FRAME_BYTE_SIZE));

    let target = Duration::from_milliseconds(40_000);
    let first = fixture.seek_to(target);
    assert_eq!(first.byte_position, 83_500);
    assert_eq!(first.timestamp, Duration::from_milliseconds(39_984));

    fixture.scan();
    let second = fixture.seek_to(target);
    assert_eq!(second.byte_position, first.byte_position);
    assert_eq!(second.timestamp, first.timestamp);
}

#[test]
fn bytes_arriving_behind_a_seek_are_still_walked() {
    let mut fixture = Fixture::estimated(Duration::from_milliseconds(2_000));
    fixture.arrive(0, 10_000);
    fixture.scan();

    let seeked = fixture.seek_to(Duration::from_milliseconds(20_000));
    fixture.arrive(seeked.byte_position as usize, 90_000);

    // Bytes still in flight for the range that was playing arrive after the seek.
    fixture.arrive(10_000, 20_000);
    let ranges = fixture.scan();
    assert_eq!(ranges.size(), 2);
    expect_range(&ranges, 0, 0, 4_800);
    expect_range(&ranges, 1, 19_032, 21_600);
}

#[test]
fn an_estimated_duration_extrapolates_the_tail_from_walked_frames() {
    let mut fixture = Fixture::estimated(Duration::from_milliseconds(2_000));
    fixture.set_doubled_frame_bytes(0, FILE_BYTE_SIZE);
    fixture.arrive(0, 10_000);
    fixture.scan();
    assert_eq!(fixture.timeline.duration(), Duration::from_milliseconds(48_000));
}

#[test]
fn an_estimated_duration_follows_its_anchor_back_down() {
    // The first frames carry twice the time of the rest, so the anchor is placed at 48 seconds
    // before the rest of the stream shows it belongs at 39.
    let mut fixture = Fixture::estimated(Duration::from_milliseconds(2_000));
    fixture.set_doubled_frame_bytes(0, 10_000);
    fixture.arrive(0, 10_000);
    fixture.scan();
    assert_eq!(fixture.timeline.duration(), Duration::from_milliseconds(48_000));

    let mut seeked = fixture.seek_to(Duration::from_milliseconds(30_000));
    assert_eq!(seeked.byte_position, 66_500);
    assert_eq!(seeked.timestamp, Duration::from_milliseconds(30_000));

    // Walking the rest of the stream disproves the anchor, so the length follows it down.
    fixture.arrive(62_500, FILE_BYTE_SIZE);
    let ranges = fixture.scan();
    expect_range(&ranges, 1, 28_080, 38_040);
    assert_eq!(fixture.timeline.duration(), Duration::from_milliseconds(38_040));

    // A timestamp past everything the stream holds still lands on its end.
    seeked = fixture.seek_to(Duration::from_milliseconds(45_000));
    assert_eq!(seeked.byte_position, FILE_BYTE_SIZE as i64);
    assert_eq!(seeked.timestamp, Duration::from_milliseconds(38_040));
}

#[test]
fn a_seek_among_the_bytes_after_the_last_frame_lands_where_the_frames_end() {
    // The anchor gives the bytes after the last frame time, but no frame can be found among them, so
    // the seek walks on from the last frame it knows of and finds nothing more.
    let mut fixture = Fixture::estimated(Duration::from_milliseconds(2_000));
    fixture.set_non_frame_bytes(FILE_BYTE_SIZE - 200, FILE_BYTE_SIZE);
    fixture.arrive(0, FILE_BYTE_SIZE);
    let ranges = fixture.scan();
    assert_eq!(ranges.size(), 1);
    expect_range(&ranges, 0, 0, 23_952);
    assert_eq!(fixture.timeline.duration(), Duration::from_milliseconds(24_000));

    let mut seeked = fixture.seek_to(Duration::from_milliseconds(23_980));
    assert_eq!(seeked.byte_position, 99_800);
    assert_eq!(seeked.timestamp, Duration::from_milliseconds(23_952));

    seeked = fixture.seek_to(fixture.timeline.duration());
    assert_eq!(seeked.byte_position, 99_800);
    assert_eq!(seeked.timestamp, Duration::from_milliseconds(23_952));
}

#[test]
fn a_seek_a_nanosecond_before_the_frames_end_lands_on_the_last_frame() {
    // The target is less than half a tick before the end of the last frame.
    let mut fixture = Fixture::estimated(Duration::from_milliseconds(2_000));
    fixture.set_non_frame_bytes(FILE_BYTE_SIZE - 200, FILE_BYTE_SIZE);
    fixture.arrive(0, FILE_BYTE_SIZE);
    fixture.scan();

    let seeked = fixture.seek_to(Duration::from_milliseconds(23_952) - Duration::from_nanoseconds(1));
    assert_eq!(seeked.byte_position, 99_700);
    assert_eq!(seeked.timestamp, Duration::from_milliseconds(23_928));
}

#[test]
fn a_range_reaches_the_next_across_bytes_that_hold_no_frames() {
    // Once the bytes between the two ranges arrive, the first walks through the ones holding no frames
    // to the second, which moves back by the time the gap had given them.
    let mut fixture = Fixture::estimated(Duration::from_milliseconds(2_000));
    fixture.set_non_frame_bytes(40_000, 50_000);
    fixture.arrive(0, 10_000);
    fixture.arrive(45_000, 60_000);
    let mut ranges = fixture.scan();
    assert_eq!(ranges.size(), 2);
    expect_range(&ranges, 0, 0, 2_400);
    expect_range(&ranges, 1, 12_000, 14_400);

    fixture.arrive(10_000, 45_000);
    ranges = fixture.scan();
    assert_eq!(ranges.size(), 1);
    expect_range(&ranges, 0, 0, 12_000);
}

#[test]
fn a_declared_duration_is_never_extrapolated() {
    let mut fixture = Fixture::new(
        Duration::from_milliseconds(24_000),
        DurationSource::Declared,
        None,
        FILE_BYTE_SIZE,
    );
    fixture.set_doubled_frame_bytes(0, FILE_BYTE_SIZE);
    fixture.arrive(0, 10_000);
    fixture.scan();
    assert_eq!(fixture.timeline.duration(), Duration::from_milliseconds(24_000));

    // A seek past the declared duration lands at the end of the stream.
    let seeked = fixture.seek_to(Duration::from_milliseconds(30_000));
    assert_eq!(seeked.byte_position, FILE_BYTE_SIZE as i64);
}

#[test]
fn a_declared_duration_rises_to_walked_frames_that_pass_it() {
    let mut fixture = Fixture::new(
        Duration::from_milliseconds(2_000),
        DurationSource::Declared,
        None,
        FILE_BYTE_SIZE,
    );
    fixture.set_doubled_frame_bytes(0, FILE_BYTE_SIZE);
    fixture.arrive(0, 10_000);
    fixture.scan();
    assert_eq!(fixture.timeline.duration(), Duration::from_milliseconds(4_800));
}

#[test]
fn a_declared_duration_describes_only_the_bytes_it_declares() {
    // The first frames carry twice the declared average, so a rate walked from them would misplace
    // the gap, and the declared duration covers only the first half of the file.
    let mut fixture = Fixture::new(
        Duration::from_milliseconds(12_000),
        DurationSource::Declared,
        Some(50_000),
        FILE_BYTE_SIZE,
    );
    fixture.set_doubled_frame_bytes(0, 10_000);
    fixture.arrive(0, 10_000);
    fixture.scan();

    // The bytes past the declared stream are given the declared average as well.
    assert_eq!(fixture.timeline.duration(), Duration::from_milliseconds(24_000));

    let seeked = fixture.seek_to(Duration::from_milliseconds(6_000));
    assert_eq!(seeked.byte_position, 15_000);
    assert_eq!(seeked.timestamp, Duration::from_milliseconds(6_000));
}

#[test]
fn a_range_growing_into_the_next_absorbs_it() {
    // The first frames carry twice the time of the rest, so the gap after them is given more
    // time than its bytes turn out to carry, and the range past it drifts back as they are walked.
    let mut fixture = Fixture::estimated(Duration::from_milliseconds(2_000));
    fixture.set_doubled_frame_bytes(0, 10_000);
    fixture.arrive(0, 10_000);
    fixture.scan();
    fixture.arrive(50_000, 60_000);
    let mut ranges = fixture.scan();
    expect_range(&ranges, 0, 0, 4_800);
    expect_range(&ranges, 1, 24_000, 26_400);

    fixture.arrive(10_000, 30_000);
    ranges = fixture.scan();
    expect_range(&ranges, 0, 0, 9_600);
    expect_range(&ranges, 1, 16_000, 18_400);

    fixture.arrive(30_000, 50_000);
    ranges = fixture.scan();
    assert_eq!(ranges.size(), 1);
    expect_range(&ranges, 0, 0, 16_800);
    assert_eq!(fixture.timeline.duration(), Duration::from_milliseconds(28_000));
}

#[test]
fn a_range_ahead_drifts_with_the_rate_the_range_behind_it_walks() {
    // The bytes right after the first range carry twice the time the rate before them predicted.
    let mut fixture = Fixture::estimated(Duration::from_milliseconds(2_000));
    fixture.set_doubled_frame_bytes(10_000, 20_000);
    fixture.arrive(0, 10_000);
    fixture.scan();
    fixture.arrive(50_000, 60_000);
    let mut ranges = fixture.scan();
    expect_range(&ranges, 1, 12_000, 14_400);

    fixture.arrive(10_000, 20_000);
    ranges = fixture.scan();
    assert_eq!(ranges.size(), 2);
    expect_range(&ranges, 0, 0, 7_200);
    expect_range(&ranges, 1, 18_000, 20_400);

    fixture.arrive(20_000, 40_000);
    ranges = fixture.scan();
    assert_eq!(ranges.size(), 2);
    expect_range(&ranges, 0, 0, 12_000);
    expect_range(&ranges, 1, 15_000, 17_400);

    fixture.arrive(40_000, 50_000);
    ranges = fixture.scan();
    assert_eq!(ranges.size(), 1);
    expect_range(&ranges, 0, 0, 16_800);

    // The duration reached 33.2 seconds while the range ahead sat furthest out, and comes back in
    // with it as the frames between them are walked.
    assert_eq!(fixture.timeline.duration(), Duration::from_milliseconds(28_000));
}

#[test]
fn a_declared_rate_too_large_for_the_timeline_gives_its_gaps_no_time() {
    // A stream declaring 95 years of media within a single byte would scale every gap past the range the
    // timeline can hold, so the gaps are given no time rather than overflowing.
    let mut fixture = Fixture::new(
        Duration::from_seconds(3_000_000_000),
        DurationSource::Declared,
        Some(1),
        FILE_BYTE_SIZE,
    );
    fixture.arrive(0, FRAME_BYTE_SIZE * 4);
    fixture.scan();

    let seeked = fixture.seek_to(Duration::from_seconds(1));
    assert!(seeked.byte_position >= 0);
    assert!(seeked.byte_position as usize <= FILE_BYTE_SIZE);
}
