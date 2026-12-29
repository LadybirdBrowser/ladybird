/*
 * Copyright (c) 2026-present, the Ladybird developers.
 * Copyright (c) 2026, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::demuxer_scan_state::DemuxerScanState;
use crate::demuxer_scan_thread::DemuxerScanThread;
use crate::media_stream::MediaStreamCursorExtensions;
use libcore_rust::test_support::ManuallyPumpedEventLoop;
use std::sync::atomic::{AtomicU32, AtomicU64};
use std::thread::JoinHandle;

const MIB: u64 = 1024 * 1024;

fn make_test_data(size: usize) -> Vec<u8> {
    (0..size).map(|i| i as u8).collect()
}

fn spawn_thread<T: Send + 'static>(name: &str, function: impl FnOnce() -> T + Send + 'static) -> JoinHandle<T> {
    std::thread::Builder::new().name(name.into()).spawn(function).unwrap()
}

fn spin_until_set(flag: &AtomicBool) {
    while !flag.load(Ordering::SeqCst) {
        std::hint::spin_loop();
    }
}

fn record_blocked_state(read_blocked: &Arc<AtomicBool>) -> ReadBlockedChangeHandler {
    let read_blocked = read_blocked.clone();
    Box::new(move |blocked| {
        read_blocked.store(blocked == ReadBlocked::Yes, Ordering::SeqCst);
    })
}

type RecordedRequests = Arc<Mutex<Vec<Option<u64>>>>;

fn record_requests() -> (RecordedRequests, DataRequestCallback) {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let recorded_requests = requests.clone();
    let callback: DataRequestCallback = Box::new(move |offset| {
        recorded_requests.lock().unwrap().push(offset);
    });
    (requests, callback)
}

fn error_category<T>(result: &DecoderErrorOr<T>) -> Option<DecoderErrorCategory> {
    result.as_ref().err().map(DecoderError::category)
}

fn pump_until_deadline(event_loop: &ManuallyPumpedEventLoop, mut condition: impl FnMut() -> bool) {
    let deadline = MonotonicTime::now() + Duration::from_seconds(5);
    while condition() && MonotonicTime::now() < deadline {
        event_loop.pump();
    }
}

#[test]
fn create_empty() {
    let stream = IncrementallyPopulatedStream::create_empty();
    assert!(stream.expected_size().is_none());

    stream.set_expected_size(500);
    assert!(stream.expected_size().is_some());
    assert_eq!(stream.expected_size().unwrap(), 500);
}

#[test]
fn full_file_availability_requires_no_gaps() {
    let stream = IncrementallyPopulatedStream::create_empty();
    assert!(!stream.availability().all_bytes_are_available());
    let data = make_test_data(100);
    stream.set_expected_size(100);
    stream.add_chunk_at(50, &data[50..]);
    stream.close();
    let snapshot = stream.availability();
    assert!(snapshot.closing_bytes_are_available());
    assert!(!snapshot.all_bytes_are_available());

    stream.add_chunk_at(0, &data[0..50]);
    assert!(stream.availability().all_bytes_are_available());
    assert!(!snapshot.all_bytes_are_available());
    stream.remove_byte_range(20, 30);
    assert!(!stream.availability().all_bytes_are_available());
}

#[test]
fn buffered_scan_reports_completeness_even_if_time_ranges_do_not_change() {
    let event_loop = ManuallyPumpedEventLoop::create();
    let stream = IncrementallyPopulatedStream::create_empty();
    let data = make_test_data(100);
    stream.add_chunk_at(50, &data[50..]);
    stream.close();

    let scan = DemuxerScanThread::start(
        stream.clone(),
        DemuxerScanState::default(),
        Box::new(|_| DemuxerScanState {
            duration: Duration::from_seconds(1),
            ..DemuxerScanState::default()
        }),
    )
    .unwrap();
    scan.set_change_handler(event_loop.handle(), Some(Box::new(|_| {})));
    pump_until_deadline(&event_loop, || scan.main_thread_state().duration == Duration::zero());
    assert_eq!(scan.main_thread_state().duration, Duration::from_seconds(1));
    assert!(!scan.main_thread_state().resource_is_complete);

    stream.add_chunk_at(0, &data[0..50]);
    pump_until_deadline(&event_loop, || !scan.main_thread_state().resource_is_complete);
    assert!(scan.main_thread_state().resource_is_complete);
    assert!(scan.main_thread_state().track_buffered_ranges.is_empty());
    scan.shutdown();
}

#[test]
fn close_during_buffered_scan_requires_another_pass() {
    let event_loop = ManuallyPumpedEventLoop::create();
    let stream = IncrementallyPopulatedStream::create_empty();
    let data = make_test_data(100);
    stream.add_chunk_at(0, &data);
    let scanned_stream = stream.clone();
    // The scan runs on a separate thread, so what each pass saw is recorded for the checks here.
    let closed_by_pass: Arc<Mutex<Vec<(i32, bool)>>> = Arc::default();
    let scan = DemuxerScanThread::start(
        stream,
        DemuxerScanState::default(),
        Box::new({
            let closed_by_pass = closed_by_pass.clone();
            let mut passes = 0;
            move |availability| {
                passes += 1;
                if passes == 1 {
                    scanned_stream.close();
                }
                closed_by_pass.lock().unwrap().push((passes, availability.is_closed));
                DemuxerScanState {
                    duration: Duration::from_seconds(i64::from(passes)),
                    ..DemuxerScanState::default()
                }
            }
        }),
    )
    .unwrap();
    scan.set_change_handler(event_loop.handle(), Some(Box::new(|_| {})));
    pump_until_deadline(&event_loop, || !scan.main_thread_state().resource_is_complete);
    assert!(scan.main_thread_state().resource_is_complete);
    assert!(scan.main_thread_state().duration >= Duration::from_seconds(2));
    scan.shutdown();
    let closed_by_pass = closed_by_pass.lock().unwrap();
    assert!(closed_by_pass.len() >= 2);
    for (passes, is_closed) in closed_by_pass.iter() {
        assert_eq!(*is_closed, *passes > 1);
    }
}

#[test]
fn expected_size_changes_request_buffered_scans() {
    let event_loop = ManuallyPumpedEventLoop::create();
    let data = make_test_data(100);
    let stream = IncrementallyPopulatedStream::create_from_data(&data);
    let scan = DemuxerScanThread::start(
        stream.clone(),
        DemuxerScanState::default(),
        Box::new(|availability| DemuxerScanState {
            duration: Duration::from_seconds(availability.expected_size.unwrap() as i64),
            reached_end_of_stream: availability.closing_bytes_are_available(),
            ..DemuxerScanState::default()
        }),
    )
    .unwrap();
    scan.set_change_handler(event_loop.handle(), Some(Box::new(|_| {})));
    let await_size = |size: u64| {
        let duration = Duration::from_seconds(size as i64);
        pump_until_deadline(&event_loop, || scan.main_thread_state().duration != duration);
        assert_eq!(scan.main_thread_state().duration, duration);
    };
    await_size(100);
    assert!(scan.main_thread_state().resource_is_complete);

    stream.set_expected_size(200);
    await_size(200);
    assert!(!scan.main_thread_state().resource_is_complete);
    assert!(!scan.main_thread_state().reached_end_of_stream);

    stream.set_expected_size(100);
    await_size(100);
    assert!(scan.main_thread_state().resource_is_complete);
    assert!(scan.main_thread_state().reached_end_of_stream);
    scan.shutdown();
}

struct PassAvailability {
    passes: i32,
    all_bytes_are_available: bool,
    first_byte: Option<usize>,
}

#[test]
fn eviction_during_scan_does_not_change_its_availability_snapshot() {
    let event_loop = ManuallyPumpedEventLoop::create();
    let data = make_test_data(100);
    let stream = IncrementallyPopulatedStream::create_from_data(&data);
    let scanned_stream = stream.clone();
    // The scan runs on a separate thread, so what each pass saw is recorded for the checks here.
    let availability_by_pass: Arc<Mutex<Vec<PassAvailability>>> = Arc::default();
    let scan = DemuxerScanThread::start(
        stream,
        DemuxerScanState::default(),
        Box::new({
            let availability_by_pass = availability_by_pass.clone();
            let mut passes = 0;
            move |availability| {
                passes += 1;
                if passes == 1 {
                    scanned_stream.remove_byte_range(0, 50);
                }
                availability_by_pass.lock().unwrap().push(PassAvailability {
                    passes,
                    all_bytes_are_available: availability.all_bytes_are_available(),
                    first_byte: availability.byte_ranges.first().map(|range| range.start),
                });
                DemuxerScanState {
                    duration: Duration::from_seconds(i64::from(passes)),
                    reached_end_of_stream: availability.closing_bytes_are_available(),
                    ..DemuxerScanState::default()
                }
            }
        }),
    )
    .unwrap();
    scan.set_change_handler(event_loop.handle(), Some(Box::new(|_| {})));
    pump_until_deadline(&event_loop, || {
        scan.main_thread_state().duration < Duration::from_seconds(2)
    });
    assert!(scan.main_thread_state().duration >= Duration::from_seconds(2));
    assert!(!scan.main_thread_state().resource_is_complete);
    assert!(scan.main_thread_state().reached_end_of_stream);
    scan.shutdown();
    let availability_by_pass = availability_by_pass.lock().unwrap();
    assert!(availability_by_pass.len() >= 2);
    for pass in availability_by_pass.iter() {
        if pass.passes == 1 {
            assert!(pass.all_bytes_are_available);
            assert_eq!(pass.first_byte, Some(0));
        } else {
            assert!(!pass.all_bytes_are_available);
            assert_eq!(pass.first_byte, Some(50));
        }
    }
}

#[test]
fn create_from_data_and_buffer() {
    let data = make_test_data(256);

    let stream = IncrementallyPopulatedStream::create_from_data(&data);
    assert!(stream.expected_size().is_some());
    assert_eq!(stream.expected_size().unwrap(), 256);
    assert_eq!(stream.size(), 256);
}

#[test]
fn create_from_owned_data() {
    let data = make_test_data(256);

    let stream = IncrementallyPopulatedStream::create_from_owned_data(data.clone());
    assert_eq!(stream.expected_size(), Some(256));
    assert_eq!(stream.size(), 256);
    let mut cursor = stream.create_cursor();
    let mut buffer = vec![0; 256];
    assert_eq!(cursor.read_into(&mut buffer).unwrap(), 256);
    assert_eq!(buffer, data);
}

#[test]
fn cursor_seek_modes() {
    let data = make_test_data(100);
    let stream = IncrementallyPopulatedStream::create_from_data(&data);
    let mut cursor = stream.create_cursor();

    assert_eq!(cursor.position(), 0);
    assert_eq!(cursor.size(), Some(100));

    cursor.seek(50, StreamSeekMode::SetPosition).unwrap();
    assert_eq!(cursor.position(), 50);

    cursor.seek(10, StreamSeekMode::FromCurrentPosition).unwrap();
    assert_eq!(cursor.position(), 60);

    cursor.seek(-10, StreamSeekMode::FromEndPosition).unwrap();
    assert_eq!(cursor.position(), 90);
}

#[test]
fn cursor_read_operations() {
    let data = make_test_data(100);
    let stream = IncrementallyPopulatedStream::create_from_data(&data);
    let mut cursor = stream.create_cursor();

    let mut buffer = [0u8; 10];
    let mut bytes_read = cursor.read_into(&mut buffer).unwrap();
    assert_eq!(bytes_read, 10);
    assert_eq!(cursor.position(), 10);
    for (i, byte) in buffer.iter().enumerate() {
        assert_eq!(*byte, i as u8);
    }

    cursor.seek(50, StreamSeekMode::SetPosition).unwrap();
    cursor.read_into(&mut buffer).unwrap();
    for (i, byte) in buffer.iter().enumerate() {
        assert_eq!(*byte, (50 + i) as u8);
    }

    cursor.seek(95, StreamSeekMode::SetPosition).unwrap();
    bytes_read = cursor.read_into(&mut buffer).unwrap();
    assert_eq!(bytes_read, 5);
    for (i, byte) in buffer[..5].iter().enumerate() {
        assert_eq!(*byte, (95 + i) as u8);
    }

    cursor.seek(100, StreamSeekMode::SetPosition).unwrap();
    let result = cursor.read_into(&mut buffer);
    assert!(result.is_err());
    assert_eq!(error_category(&result), Some(DecoderErrorCategory::EndOfStream));

    cursor.seek(0, StreamSeekMode::SetPosition).unwrap();
    bytes_read = cursor.read_into(&mut buffer[..0]).unwrap();
    assert_eq!(bytes_read, 0);
    assert_eq!(cursor.position(), 0);

    assert_eq!(cursor.read_array().map(u32::from_be_bytes).unwrap(), 0x0001_0203);
}

#[test]
fn sequential_reads() {
    let data = make_test_data(256);
    let stream = IncrementallyPopulatedStream::create_from_data(&data);
    let mut cursor = stream.create_cursor();

    for i in (0..256).step_by(16) {
        let mut buffer = [0u8; 16];
        let bytes_read = cursor.read_into(&mut buffer).unwrap();
        assert_eq!(bytes_read, 16);

        for (j, byte) in buffer.iter().enumerate() {
            assert_eq!(*byte, (i + j) as u8);
        }
    }

    assert_eq!(cursor.position(), 256);
}

#[test]
fn multiple_cursors_independent() {
    let data = make_test_data(100);
    let stream = IncrementallyPopulatedStream::create_from_data(&data);
    let mut cursor1 = stream.create_cursor();
    let mut cursor2 = stream.create_cursor();

    cursor1.seek(10, StreamSeekMode::SetPosition).unwrap();
    cursor2.seek(50, StreamSeekMode::SetPosition).unwrap();

    assert_eq!(cursor1.position(), 10);
    assert_eq!(cursor2.position(), 50);

    let mut buffer1 = [0u8; 5];
    let mut buffer2 = [0u8; 5];
    cursor1.read_into(&mut buffer1).unwrap();
    cursor2.read_into(&mut buffer2).unwrap();

    for i in 0..5 {
        assert_eq!(buffer1[i], (10 + i) as u8);
        assert_eq!(buffer2[i], (50 + i) as u8);
    }
}

#[test]
fn add_chunks_incrementally() {
    let stream = IncrementallyPopulatedStream::create_empty();

    const DATA_SIZE: usize = 100;
    let data = make_test_data(DATA_SIZE);
    stream.add_chunk_at(0, &data[..50]);

    stream.add_chunk_at(50, &data[50..]);
    stream.close();

    assert!(stream.expected_size().is_some());
    assert_eq!(stream.expected_size().unwrap(), DATA_SIZE as u64);

    let mut cursor = stream.create_cursor();
    let mut buffer = [0u8; DATA_SIZE];
    let bytes_read = cursor.read_into(&mut buffer).unwrap();

    assert_eq!(bytes_read, DATA_SIZE);
    for (i, byte) in buffer.iter().enumerate() {
        assert_eq!(*byte, i as u8);
    }
}

#[test]
fn add_overlapping_chunks() {
    let stream = IncrementallyPopulatedStream::create_empty();

    const DATA_SIZE: usize = 100;
    let data = make_test_data(DATA_SIZE);
    stream.add_chunk_at(0, &data[..50]);
    stream.add_chunk_at(40, &data[40..]);

    let mut cursor = stream.create_cursor();
    let mut buffer = [0u8; DATA_SIZE];
    let bytes_read = cursor.read_into(&mut buffer).unwrap();

    assert_eq!(bytes_read, DATA_SIZE);
    for (i, byte) in buffer.iter().enumerate() {
        assert_eq!(*byte, i as u8);
    }
}

#[test]
fn overlapping_chunks_keep_the_bytes_already_buffered() {
    let stream = IncrementallyPopulatedStream::create_empty();

    stream.add_chunk_at(0, &[0xAA; 10]);
    stream.add_chunk_at(20, &[0xCC; 10]);
    stream.add_chunk_at(5, &[0xBB; 20]);

    let mut cursor = stream.create_cursor();
    let mut buffer = [0u8; 30];
    let bytes_read = cursor.read_into(&mut buffer).unwrap();

    assert_eq!(bytes_read, 30);
    assert_eq!(buffer[..10], [0xAA; 10]);
    assert_eq!(buffer[10..20], [0xBB; 10]);
    assert_eq!(buffer[20..], [0xCC; 10]);
}

#[test]
fn add_chunk_at_offset() {
    let event_loop = ManuallyPumpedEventLoop::create();

    let stream = IncrementallyPopulatedStream::create_empty();
    stream.set_expected_size(100);
    stream.set_data_request_callback(event_loop.handle(), Some(Box::new(|_| {})));

    let data = make_test_data(80);
    stream.add_chunk_at(0, &data[..30]);
    stream.add_chunk_at(50, &data[50..]);

    let mut cursor = stream.create_cursor();
    cursor.seek(50, StreamSeekMode::SetPosition).unwrap();

    let mut buffer = [0u8; 30];
    let bytes_read = cursor.read_into(&mut buffer).unwrap();

    assert_eq!(bytes_read, 30);
    for (i, byte) in buffer.iter().enumerate() {
        assert_eq!(*byte, (50 + i) as u8);
    }
}

#[test]
fn cursor_abort_and_reset() {
    let stream = IncrementallyPopulatedStream::create_empty();
    stream.set_expected_size(100);

    let mut cursor = stream.create_cursor();
    let control = cursor.control();

    let read_blocked = Arc::new(AtomicBool::new(false));
    let read_completed = Arc::new(AtomicBool::new(false));
    let was_aborted = Arc::new(AtomicBool::new(false));

    control.set_blocked_change_handler(Some(record_blocked_state(&read_blocked)));

    assert!(!read_blocked.load(Ordering::SeqCst));

    let thread = spawn_thread("TestAbort", {
        let read_completed = read_completed.clone();
        let was_aborted = was_aborted.clone();
        move || {
            let mut buffer = [0u8; 10];
            let result = cursor.read_into(&mut buffer);
            read_completed.store(true, Ordering::SeqCst);
            was_aborted.store(
                error_category(&result) == Some(DecoderErrorCategory::Aborted),
                Ordering::SeqCst,
            );
            cursor
        }
    });

    spin_until_set(&read_blocked);
    assert!(read_blocked.load(Ordering::SeqCst));

    control.abort();
    let mut cursor = thread.join().unwrap();

    assert!(!read_blocked.load(Ordering::SeqCst));
    assert!(read_completed.load(Ordering::SeqCst));
    assert!(was_aborted.load(Ordering::SeqCst));

    // After aborting a read, reset_abort() should allow us to read again.
    control.reset_abort();
    let data = make_test_data(100);
    stream.add_chunk_at(0, &data);

    let mut buffer = [0u8; 10];
    let result = cursor.read_into(&mut buffer);
    assert!(result.is_ok());
    assert_eq!(result.unwrap(), 10);
}

#[test]
fn missing_data_made_permanently_unavailable_fails_waiting_reads_only() {
    let stream = IncrementallyPopulatedStream::create_empty();
    stream.set_expected_size(100);
    let data = make_test_data(50);
    stream.add_chunk_at(0, &data);

    let mut waiting_cursor = stream.create_cursor();
    waiting_cursor.seek(60, StreamSeekMode::SetPosition).unwrap();

    let read_blocked = Arc::new(AtomicBool::new(false));
    let was_permanently_unavailable = Arc::new(AtomicBool::new(false));
    waiting_cursor
        .control()
        .set_blocked_change_handler(Some(record_blocked_state(&read_blocked)));

    let thread = spawn_thread("TestUnavailableRead", {
        let was_permanently_unavailable = was_permanently_unavailable.clone();
        move || {
            let mut buffer = [0u8; 10];
            let result = waiting_cursor.read_into(&mut buffer);
            was_permanently_unavailable.store(
                error_category(&result) == Some(DecoderErrorCategory::PermanentlyUnavailable),
                Ordering::SeqCst,
            );
            waiting_cursor
        }
    });
    spin_until_set(&read_blocked);

    stream.make_missing_data_permanently_unavailable();
    let mut waiting_cursor = thread.join().unwrap();
    assert!(was_permanently_unavailable.load(Ordering::SeqCst));

    // Later reads of missing data fail the same way instead of waiting.
    let mut buffer = [0u8; 10];
    let result = waiting_cursor.read_into(&mut buffer);
    assert!(result.is_err());
    assert_eq!(
        error_category(&result),
        Some(DecoderErrorCategory::PermanentlyUnavailable)
    );

    // Data that is already there can still be read, and the stream does not end where that data ends.
    let mut cursor = stream.create_cursor();
    let read_result = cursor.read_into(&mut buffer);
    assert!(read_result.is_ok());
    assert_eq!(read_result.unwrap(), 10);
    assert!(!stream.is_closed());
    assert_eq!(stream.expected_size(), Some(100));
}

#[test]
fn missing_data_made_permanently_unavailable_ends_the_wait_for_an_unknown_size() {
    let stream = IncrementallyPopulatedStream::create_empty();
    let cursor = stream.create_cursor();

    let thread = spawn_thread("TestUnavailableSize", move || {
        let _ = cursor.blocking_size();
    });

    stream.make_missing_data_permanently_unavailable();
    thread.join().unwrap();
}

#[test]
fn missing_data_made_permanently_unavailable_leaves_an_unknown_size_past_every_chunk() {
    let stream = IncrementallyPopulatedStream::create_empty();
    let data = make_test_data(200);
    stream.add_chunk_at(100, &data[100..]);
    stream.add_chunk_at(0, &data[0..10]);

    stream.make_missing_data_permanently_unavailable();
    assert_eq!(stream.size(), 200);
}

#[test]
fn cursor_blocked_change_handler() {
    let stream = IncrementallyPopulatedStream::create_empty();
    stream.set_expected_size(100);

    let mut cursor = stream.create_cursor();

    let blocked_count = Arc::new(AtomicU32::new(0));
    let unblocked_count = Arc::new(AtomicU32::new(0));
    let last_state = Arc::new(AtomicBool::new(false));
    let read_succeeded = Arc::new(AtomicBool::new(false));

    cursor.control().set_blocked_change_handler(Some(Box::new({
        let blocked_count = blocked_count.clone();
        let unblocked_count = unblocked_count.clone();
        let last_state = last_state.clone();
        move |blocked| {
            last_state.store(blocked == ReadBlocked::Yes, Ordering::SeqCst);
            if blocked == ReadBlocked::Yes {
                blocked_count.fetch_add(1, Ordering::SeqCst);
            } else {
                unblocked_count.fetch_add(1, Ordering::SeqCst);
            }
        }
    })));

    let thread = spawn_thread("TestBlockHandler", {
        let read_succeeded = read_succeeded.clone();
        move || {
            let mut buffer = [0u8; 10];
            read_succeeded.store(cursor.read_into(&mut buffer).is_ok(), Ordering::SeqCst);
        }
    });

    // The read finds no data and parks, firing the handler with blocked=true exactly once.
    while blocked_count.load(Ordering::SeqCst) == 0 {
        std::hint::spin_loop();
    }
    assert_eq!(blocked_count.load(Ordering::SeqCst), 1);
    assert_eq!(unblocked_count.load(Ordering::SeqCst), 0);
    assert!(last_state.load(Ordering::SeqCst));

    // Appending the awaited data resumes the read, firing the handler with blocked=false.
    let data = make_test_data(100);
    stream.add_chunk_at(0, &data);

    thread.join().unwrap();
    assert!(read_succeeded.load(Ordering::SeqCst));
    assert_eq!(blocked_count.load(Ordering::SeqCst), 1);
    assert_eq!(unblocked_count.load(Ordering::SeqCst), 1);
    assert!(!last_state.load(Ordering::SeqCst));
}

#[test]
fn redundant_chunk_within_existing_chunk_at_nonzero_offset() {
    // Regression test: add_chunk_at used to compare chunk.size() (a relative byte count)
    // against new_chunk_end (an absolute file offset). When the existing chunk started at
    // a non-zero offset, chunk.size() < new_chunk_end even if the new data was fully
    // covered, causing the buffer to be shrunk and data beyond the new chunk's end to be lost.
    let stream = IncrementallyPopulatedStream::create_empty();

    const DATA_SIZE: usize = 200;
    let data = make_test_data(DATA_SIZE);

    // Add a chunk at a non-zero offset covering [100, 120).
    stream.add_chunk_at(100, &data[100..120]);

    // Add a redundant chunk fully within [100, 120), specifically [105, 115).
    // With the bug, this shrinks the existing chunk to [100, 115), losing bytes [115, 120).
    stream.add_chunk_at(105, &data[105..115]);

    stream.close();

    let mut cursor = stream.create_cursor();
    cursor.seek(100, StreamSeekMode::SetPosition).unwrap();

    let mut buffer = [0u8; 20];
    let bytes_read = cursor.read_into(&mut buffer).unwrap();

    assert_eq!(bytes_read, 20);
    for (i, byte) in buffer.iter().enumerate() {
        assert_eq!(*byte, (100 + i) as u8);
    }
}

fn expect_close_keeps_every_byte_after_a_late_redundant_chunk(stream: &IncrementallyPopulatedStream, data: &[u8]) {
    stream.add_chunk_at(0, data);
    stream.add_chunk_at(10, &data[10..20]);
    stream.close();
    assert_eq!(stream.size(), data.len() as u64);

    let mut cursor = stream.create_cursor();
    cursor.seek(20, StreamSeekMode::SetPosition).unwrap();
    let mut buffer = vec![0u8; data.len() - 20];
    assert_eq!(cursor.read_into(&mut buffer).unwrap(), buffer.len());
    assert_eq!(buffer, data[20..]);
}

#[test]
fn close_keeps_the_expected_size_after_a_late_redundant_chunk() {
    let data = make_test_data(100);
    let stream = IncrementallyPopulatedStream::create_empty();
    stream.set_expected_size(data.len() as u64);
    expect_close_keeps_every_byte_after_a_late_redundant_chunk(&stream, &data);
}

#[test]
fn close_ends_a_stream_of_unknown_size_after_its_furthest_chunk() {
    let data = make_test_data(100);
    let stream = IncrementallyPopulatedStream::create_empty();
    expect_close_keeps_every_byte_after_a_late_redundant_chunk(&stream, &data);
}

#[test]
fn reading_at_the_end_of_a_closed_stream_past_its_last_chunk_ends_the_stream() {
    let stream = IncrementallyPopulatedStream::create_empty();
    stream.add_chunk_at(0, &make_test_data(100));
    stream.set_expected_size(150);
    stream.close();

    let mut cursor = stream.create_cursor();
    cursor.seek(150, StreamSeekMode::SetPosition).unwrap();
    let read_blocked = Arc::new(AtomicBool::new(false));
    cursor
        .control()
        .set_blocked_change_handler(Some(record_blocked_state(&read_blocked)));

    let thread = spawn_thread("TestReadAtClosedEnd", move || {
        let mut buffer = [0u8; 10];
        error_category(&cursor.read_into(&mut buffer))
    });
    while !thread.is_finished() && !read_blocked.load(Ordering::SeqCst) {
        std::hint::spin_loop();
    }
    // Release a read that is waiting so that the assertion below can report it.
    stream.make_missing_data_permanently_unavailable();
    assert_eq!(thread.join().unwrap(), Some(DecoderErrorCategory::EndOfStream));
}

#[test]
fn remove_byte_range_splits_chunk() {
    let data = make_test_data(100);
    let stream = IncrementallyPopulatedStream::create_from_data(&data);

    stream.remove_byte_range(30, 70);

    let ranges = stream.available_byte_ranges();
    assert_eq!(ranges.len(), 2);
    assert_eq!(ranges[0].start, 0);
    assert_eq!(ranges[0].end, 30);
    assert_eq!(ranges[1].start, 70);
    assert_eq!(ranges[1].end, 100);

    let mut cursor = stream.create_cursor();
    let mut buffer = [0u8; 30];
    let mut bytes_read = cursor.read_into(&mut buffer).unwrap();
    assert_eq!(bytes_read, 30);
    for (i, byte) in buffer.iter().enumerate() {
        assert_eq!(*byte, i as u8);
    }

    cursor.seek(70, StreamSeekMode::SetPosition).unwrap();
    bytes_read = cursor.read_into(&mut buffer).unwrap();
    assert_eq!(bytes_read, 30);
    for (i, byte) in buffer.iter().enumerate() {
        assert_eq!(*byte, (70 + i) as u8);
    }
}

#[test]
fn remove_byte_range_trims_chunk() {
    let data = make_test_data(100);
    let stream = IncrementallyPopulatedStream::create_from_data(&data);

    stream.remove_byte_range(0, 20);
    stream.remove_byte_range(80, 100);

    let ranges = stream.available_byte_ranges();
    assert_eq!(ranges.len(), 1);
    assert_eq!(ranges[0].start, 20);
    assert_eq!(ranges[0].end, 80);

    let mut cursor = stream.create_cursor();
    cursor.seek(20, StreamSeekMode::SetPosition).unwrap();

    let mut buffer = [0u8; 60];
    let bytes_read = cursor.read_into(&mut buffer).unwrap();
    assert_eq!(bytes_read, 60);
    for (i, byte) in buffer.iter().enumerate() {
        assert_eq!(*byte, (20 + i) as u8);
    }
}

#[test]
fn remove_byte_range_across_disjoint_chunks() {
    let stream = IncrementallyPopulatedStream::create_empty();
    let data = make_test_data(100);

    stream.add_chunk_at(0, &data[..20]);
    stream.add_chunk_at(40, &data[40..60]);
    stream.add_chunk_at(80, &data[80..]);
    stream.remove_byte_range(10, 90);

    let ranges = stream.available_byte_ranges();
    assert_eq!(ranges.len(), 2);
    assert_eq!(ranges[0].start, 0);
    assert_eq!(ranges[0].end, 10);
    assert_eq!(ranges[1].start, 90);
    assert_eq!(ranges[1].end, 100);

    let mut cursor = stream.create_cursor();
    let mut buffer = [0u8; 10];
    let mut bytes_read = cursor.read_into(&mut buffer).unwrap();
    assert_eq!(bytes_read, 10);
    for (i, byte) in buffer.iter().enumerate() {
        assert_eq!(*byte, i as u8);
    }

    cursor.seek(90, StreamSeekMode::SetPosition).unwrap();
    bytes_read = cursor.read_into(&mut buffer).unwrap();
    assert_eq!(bytes_read, 10);
    for (i, byte) in buffer.iter().enumerate() {
        assert_eq!(*byte, (90 + i) as u8);
    }
}

#[test]
fn add_touching_chunks_forward() {
    let stream = IncrementallyPopulatedStream::create_empty();
    let data = make_test_data(100);

    stream.add_chunk_at(0, &data[..50]);
    stream.add_chunk_at(50, &data[50..]);

    let ranges = stream.available_byte_ranges();
    assert_eq!(ranges.len(), 1);
    assert_eq!(ranges[0].start, 0);
    assert_eq!(ranges[0].end, 100);
}

#[test]
fn add_touching_chunks_reverse() {
    let stream = IncrementallyPopulatedStream::create_empty();
    let data = make_test_data(100);

    stream.add_chunk_at(50, &data[50..]);
    stream.add_chunk_at(0, &data[..50]);

    let ranges = stream.available_byte_ranges();
    assert_eq!(ranges.len(), 1);
    assert_eq!(ranges[0].start, 0);
    assert_eq!(ranges[0].end, 100);

    // Verify the data is contiguous and correct.
    let mut cursor = stream.create_cursor();
    let mut buffer = [0u8; 100];
    let bytes_read = cursor.read_into(&mut buffer).unwrap();
    assert_eq!(bytes_read, 100);
    for (i, byte) in buffer.iter().enumerate() {
        assert_eq!(*byte, i as u8);
    }
}

#[test]
fn add_disjoint_chunks() {
    let stream = IncrementallyPopulatedStream::create_empty();
    let data = make_test_data(100);

    stream.add_chunk_at(0, &data[..30]);
    stream.add_chunk_at(70, &data[70..]);

    let ranges = stream.available_byte_ranges();
    assert_eq!(ranges.len(), 2);
    assert_eq!(ranges[0].start, 0);
    assert_eq!(ranges[0].end, 30);
    assert_eq!(ranges[1].start, 70);
    assert_eq!(ranges[1].end, 100);
}

#[test]
fn add_chunk_fills_gap() {
    let stream = IncrementallyPopulatedStream::create_empty();
    let data = make_test_data(100);

    stream.add_chunk_at(0, &data[..30]);
    stream.add_chunk_at(70, &data[70..]);

    let mut ranges = stream.available_byte_ranges();
    assert_eq!(ranges.len(), 2);

    // Fill the gap.
    stream.add_chunk_at(30, &data[30..70]);

    ranges = stream.available_byte_ranges();
    assert_eq!(ranges.len(), 1);
    assert_eq!(ranges[0].start, 0);
    assert_eq!(ranges[0].end, 100);

    // Verify data integrity.
    let mut cursor = stream.create_cursor();
    let mut buffer = [0u8; 100];
    let bytes_read = cursor.read_into(&mut buffer).unwrap();
    assert_eq!(bytes_read, 100);
    for (i, byte) in buffer.iter().enumerate() {
        assert_eq!(*byte, i as u8);
    }
}

#[test]
fn add_chunk_spans_multiple_existing_chunks() {
    let stream = IncrementallyPopulatedStream::create_empty();
    let data = make_test_data(120);

    stream.add_chunk_at(0, &data[..10]);
    stream.add_chunk_at(20, &data[20..30]);
    stream.add_chunk_at(40, &data[40..50]);
    stream.add_chunk_at(10, &data[10..70]);

    let ranges = stream.available_byte_ranges();
    assert_eq!(ranges.len(), 1);
    assert_eq!(ranges[0].start, 0);
    assert_eq!(ranges[0].end, 70);

    let mut cursor = stream.create_cursor();
    let mut buffer = [0u8; 70];
    let bytes_read = cursor.read_into(&mut buffer).unwrap();
    assert_eq!(bytes_read, 70);
    for (i, byte) in buffer.iter().enumerate() {
        assert_eq!(*byte, i as u8);
    }
}

#[test]
fn add_three_disjoint_then_connect() {
    let stream = IncrementallyPopulatedStream::create_empty();
    let data = make_test_data(150);

    stream.add_chunk_at(0, &data[..30]);
    stream.add_chunk_at(60, &data[60..90]);
    stream.add_chunk_at(120, &data[120..]);

    let mut ranges = stream.available_byte_ranges();
    assert_eq!(ranges.len(), 3);

    // Connect first and second with a chunk that touches both.
    stream.add_chunk_at(30, &data[30..60]);
    ranges = stream.available_byte_ranges();
    assert_eq!(ranges.len(), 2);
    assert_eq!(ranges[0].start, 0);
    assert_eq!(ranges[0].end, 90);

    // Connect second and third.
    stream.add_chunk_at(90, &data[90..120]);
    ranges = stream.available_byte_ranges();
    assert_eq!(ranges.len(), 1);
    assert_eq!(ranges[0].start, 0);
    assert_eq!(ranges[0].end, 150);
}

#[test]
fn data_request_callback_invoked() {
    let event_loop = ManuallyPumpedEventLoop::create();

    // Stream size must be larger than FORWARD_REQUEST_THRESHOLD (1 MiB) to test callback
    const STREAM_SIZE: u64 = 2 * MIB;
    const INITIAL_CHUNK_SIZE: u64 = 100;
    const SEEK_POSITION: u64 = STREAM_SIZE - 100;

    let stream = IncrementallyPopulatedStream::create_empty();
    stream.set_expected_size(STREAM_SIZE);

    // Add initial chunk so the callback logic can be triggered
    let initial_data = make_test_data(INITIAL_CHUNK_SIZE as usize);
    stream.add_chunk_at(0, &initial_data);

    let callback_invoked = Arc::new(AtomicBool::new(false));
    let requested_offset = Arc::new(AtomicU64::new(0));

    stream.set_data_request_callback(
        event_loop.handle(),
        Some(Box::new({
            let stream = Arc::downgrade(&stream);
            let callback_invoked = callback_invoked.clone();
            let requested_offset = requested_offset.clone();
            move |offset| {
                let data = make_test_data(100);
                stream.upgrade().unwrap().add_chunk_at(SEEK_POSITION, &data);
                callback_invoked.store(true, Ordering::SeqCst);
                requested_offset.store(offset.unwrap(), Ordering::SeqCst);
            }
        })),
    );

    let mut cursor = stream.create_cursor();
    cursor.seek(SEEK_POSITION as i64, StreamSeekMode::SetPosition).unwrap();

    let thread = spawn_thread("TestCallback", move || {
        let mut buffer = [0u8; 10];
        cursor.read_into(&mut buffer).unwrap();
    });

    let start_time = MonotonicTime::now();
    while !callback_invoked.load(Ordering::SeqCst) {
        event_loop.pump();
        if MonotonicTime::now() - start_time > Duration::from_seconds(1) {
            break;
        }
    }

    assert!(callback_invoked.load(Ordering::SeqCst));
    assert!(requested_offset.load(Ordering::SeqCst) >= INITIAL_CHUNK_SIZE);

    thread.join().unwrap();
}

#[test]
fn close_crossing_a_new_request_keeps_the_end_of_the_closing_fetch() {
    let event_loop = ManuallyPumpedEventLoop::create();

    const STREAM_SIZE: u64 = 2 * MIB;
    const TAIL_POSITION: u64 = STREAM_SIZE - 100;
    let data = make_test_data(STREAM_SIZE as usize);

    let stream = IncrementallyPopulatedStream::create_empty();
    stream.set_expected_size(STREAM_SIZE);
    stream.add_chunk_at(0, &data[..100]);

    let requested_offsets = Arc::new(Mutex::new(Vec::<u64>::new()));
    stream.set_data_request_callback(
        event_loop.handle(),
        Some(Box::new({
            let stream = Arc::downgrade(&stream);
            let requested_offsets = requested_offsets.clone();
            move |offset| {
                let Some(offset) = offset else {
                    return;
                };
                let stream = stream.upgrade().unwrap();
                let requested_offset_count = {
                    let mut requested_offsets = requested_offsets.lock().unwrap();
                    requested_offsets.push(offset);
                    requested_offsets.len()
                };
                if requested_offset_count == 1 {
                    // The fetch from the requested offset runs to the end of the resource.
                    stream.add_chunk_at(offset, &data[offset as usize..]);
                    return;
                }
                // The first fetch's close arrives after the stream has already requested data elsewhere.
                stream.close();
                stream.add_chunk_at(offset, &data[offset as usize..][..200]);
            }
        })),
    );

    let read_on_thread = |position: u64| {
        let mut cursor = stream.create_cursor();
        let control = cursor.control();
        cursor.seek(position as i64, StreamSeekMode::SetPosition).unwrap();
        let finished = Arc::new(AtomicBool::new(false));
        let thread = spawn_thread("TestRead", {
            let finished = finished.clone();
            move || {
                let mut buffer = [0u8; 10];
                let result = cursor.read_into(&mut buffer);
                finished.store(true, Ordering::SeqCst);
                result
            }
        });
        let start_time = MonotonicTime::now();
        while !finished.load(Ordering::SeqCst) && MonotonicTime::now() - start_time < Duration::from_seconds(1) {
            event_loop.pump();
        }
        if !finished.load(Ordering::SeqCst) {
            control.abort();
        }
        thread.join().unwrap()
    };

    assert_eq!(read_on_thread(TAIL_POSITION).unwrap(), 10);
    assert_eq!(requested_offsets.lock().unwrap().len(), 1);

    let result = read_on_thread(100);
    assert_eq!(requested_offsets.lock().unwrap().len(), 2);
    assert!(result.is_ok());
    assert_eq!(stream.expected_size().unwrap(), STREAM_SIZE);
}

#[test]
fn reading_past_the_end_of_a_chunk_requests_data_for_the_read() {
    let event_loop = ManuallyPumpedEventLoop::create();

    const STREAM_SIZE: u64 = 4 * MIB;
    const GAP_POSITION: u64 = 3 * MIB;
    let data = make_test_data(STREAM_SIZE as usize);

    let stream = IncrementallyPopulatedStream::create_empty();
    stream.set_expected_size(STREAM_SIZE);
    stream.add_chunk_at(0, &data[..100]);

    let requested_offsets = Arc::new(Mutex::new(Vec::<u64>::new()));
    stream.set_data_request_callback(
        event_loop.handle(),
        Some(Box::new({
            let stream = Arc::downgrade(&stream);
            let requested_offsets = requested_offsets.clone();
            move |offset| {
                let Some(offset) = offset else {
                    return;
                };
                requested_offsets.lock().unwrap().push(offset);
                // Like a fetch, keep delivering data from the requested offset through the read.
                stream
                    .upgrade()
                    .unwrap()
                    .add_chunk_at(offset, &data[offset as usize..(GAP_POSITION + 200) as usize]);
            }
        })),
    );

    let mut cursor = stream.create_cursor();
    let control = cursor.control();

    // A read within the chunk decides that nothing needs requesting yet.
    let mut buffer = [0u8; 10];
    cursor.read_into(&mut buffer).unwrap();
    assert!(requested_offsets.lock().unwrap().is_empty());

    // With nothing else changing, a read far past the chunk's end must still ask for its own data.
    cursor.seek(GAP_POSITION as i64, StreamSeekMode::SetPosition).unwrap();
    let finished = Arc::new(AtomicBool::new(false));
    let thread = spawn_thread("TestRead", {
        let finished = finished.clone();
        move || {
            let result = cursor.read_into(&mut buffer);
            finished.store(true, Ordering::SeqCst);
            (result, buffer)
        }
    });
    let start_time = MonotonicTime::now();
    while !finished.load(Ordering::SeqCst) && MonotonicTime::now() - start_time < Duration::from_seconds(1) {
        event_loop.pump();
    }
    if !finished.load(Ordering::SeqCst) {
        control.abort();
    }
    let (result, buffer) = thread.join().unwrap();

    assert_eq!(requested_offsets.lock().unwrap().len(), 1);
    assert!(result.is_ok());
    assert_eq!(buffer[0], GAP_POSITION as u8);
}

#[test]
fn chunks_past_the_end_are_dropped_once_closed() {
    let stream = IncrementallyPopulatedStream::create_empty();
    let data = make_test_data(100);

    stream.add_chunk_at(0, &data);
    stream.close();
    assert_eq!(stream.expected_size().unwrap(), 100);

    let extra_data = make_test_data(50);
    stream.add_chunk_at(100, &extra_data);

    let mut ranges = stream.available_byte_ranges();
    assert_eq!(ranges.len(), 1);
    assert_eq!(ranges[0].start, 0);
    assert_eq!(ranges[0].end, 100);

    // A chunk straddling the end is cut at the end.
    stream.add_chunk_at(90, &extra_data[..20]);

    ranges = stream.available_byte_ranges();
    assert_eq!(ranges.len(), 1);
    assert_eq!(ranges[0].end, 100);

    let mut cursor = stream.create_cursor();
    cursor.seek(90, StreamSeekMode::SetPosition).unwrap();

    let mut buffer = [0u8; 10];
    assert_eq!(cursor.read_into(&mut buffer).unwrap(), 10);
    for (i, byte) in buffer.iter().enumerate() {
        assert_eq!(*byte, (90 + i) as u8);
    }

    let result = cursor.read_into(&mut buffer);
    assert!(result.is_err());
    assert_eq!(error_category(&result), Some(DecoderErrorCategory::EndOfStream));
}

#[test]
fn chunks_before_the_end_are_accepted_once_closed() {
    let stream = IncrementallyPopulatedStream::create_empty();
    let data = make_test_data(100);

    stream.add_chunk_at(60, &data[60..]);
    stream.close();
    assert_eq!(stream.expected_size().unwrap(), 100);

    stream.add_chunk_at(0, &data[..60]);

    let ranges = stream.available_byte_ranges();
    assert_eq!(ranges.len(), 1);
    assert_eq!(ranges[0].start, 0);
    assert_eq!(ranges[0].end, 100);
    assert_eq!(stream.expected_size().unwrap(), 100);

    let mut cursor = stream.create_cursor();
    let mut buffer = [0u8; 100];
    assert_eq!(cursor.read_into(&mut buffer).unwrap(), 100);
    for (i, byte) in buffer.iter().enumerate() {
        assert_eq!(*byte, i as u8);
    }
}

#[test]
fn idling_stops_the_request_once_no_read_is_waiting() {
    let event_loop = ManuallyPumpedEventLoop::create();

    let stream = IncrementallyPopulatedStream::create_empty();
    stream.set_expected_size(100);

    let (requests, callback) = record_requests();
    stream.set_data_request_callback(event_loop.handle(), Some(callback));

    let mut cursor = stream.create_cursor();
    let read_blocked = Arc::new(AtomicBool::new(false));
    cursor
        .control()
        .set_blocked_change_handler(Some(record_blocked_state(&read_blocked)));
    let thread = spawn_thread("TestIdle", move || {
        let mut buffer = [0u8; 10];
        cursor.read_into(&mut buffer).unwrap();
    });
    spin_until_set(&read_blocked);

    // The initial fetch keeps going while the read waits on it.
    stream.set_may_idle(true);
    event_loop.pump();
    assert!(requests.lock().unwrap().is_empty());

    let data = make_test_data(100);
    stream.add_chunk_at(0, &data);
    thread.join().unwrap();
    event_loop.pump();
    assert_eq!(requests.lock().unwrap().len(), 1);
    assert!(requests.lock().unwrap()[0].is_none());

    // Nothing is waiting, so withdrawing the permission asks for nothing.
    stream.set_may_idle(false);
    stream.set_may_idle(true);
    event_loop.pump();
    assert_eq!(requests.lock().unwrap().len(), 1);
}

#[test]
fn a_chunk_near_the_largest_offset_does_not_restart_the_request_for_a_read_behind_it() {
    let event_loop = ManuallyPumpedEventLoop::create();

    let stream = IncrementallyPopulatedStream::create_empty();
    let (requests, callback) = record_requests();
    stream.set_data_request_callback(event_loop.handle(), Some(callback));
    stream.add_chunk_at(0, &make_test_data(100));

    stream.add_chunk_at(u64::MAX - 10, &[0; 5]);

    // The data arriving near the largest offset is far past the read, so the read waits on the initial fetch.
    let mut cursor = stream.create_cursor();
    let control = cursor.control();
    cursor.seek((2 * MIB) as i64, StreamSeekMode::SetPosition).unwrap();
    let read_blocked = Arc::new(AtomicBool::new(false));
    control.set_blocked_change_handler(Some(record_blocked_state(&read_blocked)));
    let thread = spawn_thread("TestRead", move || {
        let mut buffer = [0u8; 10];
        cursor.read_into(&mut buffer)
    });
    spin_until_set(&read_blocked);
    event_loop.pump();
    assert!(requests.lock().unwrap().is_empty());

    control.abort();
    assert!(thread.join().unwrap().is_err());
}

#[test]
fn withdrawing_idle_asks_for_the_data_a_read_is_waiting_on() {
    let event_loop = ManuallyPumpedEventLoop::create();

    const STREAM_SIZE: u64 = 2 * MIB;
    const SEEK_POSITION: u64 = STREAM_SIZE - 100;

    let stream = IncrementallyPopulatedStream::create_empty();
    stream.set_expected_size(STREAM_SIZE);
    let initial_data = make_test_data(100);
    stream.add_chunk_at(0, &initial_data);

    let (requests, callback) = record_requests();
    stream.set_data_request_callback(event_loop.handle(), Some(callback));

    stream.set_may_idle(true);
    event_loop.pump();
    assert_eq!(requests.lock().unwrap().len(), 1);
    assert!(requests.lock().unwrap()[0].is_none());

    let mut cursor = stream.create_cursor();
    let read_blocked = Arc::new(AtomicBool::new(false));
    cursor
        .control()
        .set_blocked_change_handler(Some(record_blocked_state(&read_blocked)));
    cursor.seek(SEEK_POSITION as i64, StreamSeekMode::SetPosition).unwrap();
    let thread = spawn_thread("TestWithdraw", move || {
        let mut buffer = [0u8; 10];
        cursor.read_into(&mut buffer).unwrap();
    });
    spin_until_set(&read_blocked);

    // A read that starts waiting while idle is allowed does not ask for data.
    event_loop.pump();
    assert_eq!(requests.lock().unwrap().len(), 1);

    stream.set_may_idle(false);
    event_loop.pump();
    assert_eq!(requests.lock().unwrap().len(), 2);
    assert!(requests.lock().unwrap()[1].is_some());
    assert!(requests.lock().unwrap()[1].unwrap() >= 100);
    assert!(requests.lock().unwrap()[1].unwrap() <= SEEK_POSITION);

    let data = make_test_data(100);
    stream.add_chunk_at(SEEK_POSITION, &data);
    thread.join().unwrap();
}

#[test]
fn withdrawing_idle_asks_for_data_before_any_arrived() {
    let event_loop = ManuallyPumpedEventLoop::create();

    let stream = IncrementallyPopulatedStream::create_empty();
    stream.set_expected_size(100);

    let (requests, callback) = record_requests();
    stream.set_data_request_callback(event_loop.handle(), Some(callback));

    stream.set_may_idle(true);
    event_loop.pump();
    assert_eq!(requests.lock().unwrap().len(), 1);
    assert!(requests.lock().unwrap()[0].is_none());

    let mut cursor = stream.create_cursor();
    let read_blocked = Arc::new(AtomicBool::new(false));
    cursor
        .control()
        .set_blocked_change_handler(Some(record_blocked_state(&read_blocked)));
    let thread = spawn_thread("TestWithdrawEmpty", move || {
        let mut buffer = [0u8; 10];
        cursor.read_into(&mut buffer).unwrap();
    });
    spin_until_set(&read_blocked);

    stream.set_may_idle(false);
    event_loop.pump();
    assert_eq!(requests.lock().unwrap().len(), 2);
    assert_eq!(requests.lock().unwrap()[1], Some(0));

    let data = make_test_data(100);
    stream.add_chunk_at(0, &data);
    thread.join().unwrap();
}

#[test]
fn a_read_after_idle_is_withdrawn_asks_for_data_when_none_has_arrived() {
    let event_loop = ManuallyPumpedEventLoop::create();

    let stream = IncrementallyPopulatedStream::create_empty();
    stream.set_expected_size(100);

    let (requests, callback) = record_requests();
    stream.set_data_request_callback(event_loop.handle(), Some(callback));

    stream.set_may_idle(true);
    stream.set_may_idle(false);
    event_loop.pump();
    assert_eq!(requests.lock().unwrap().len(), 1);
    assert!(requests.lock().unwrap()[0].is_none());

    let mut cursor = stream.create_cursor();
    let read_blocked = Arc::new(AtomicBool::new(false));
    cursor
        .control()
        .set_blocked_change_handler(Some(record_blocked_state(&read_blocked)));
    let thread = spawn_thread("TestReadAfterWithdraw", move || {
        let mut buffer = [0u8; 10];
        cursor.read_into(&mut buffer).unwrap();
    });
    spin_until_set(&read_blocked);

    event_loop.pump();
    assert_eq!(requests.lock().unwrap().len(), 2);
    assert_eq!(requests.lock().unwrap()[1], Some(0));

    let data = make_test_data(100);
    stream.add_chunk_at(0, &data);
    thread.join().unwrap();
}

#[test]
fn chunk_ending_past_the_representable_size_is_ignored() {
    let stream = IncrementallyPopulatedStream::create_empty();
    stream.set_expected_size(u64::MAX);
    let data = make_test_data(2);

    stream.add_chunk_at(u64::MAX - 1, &data);
    assert!(stream.availability().byte_ranges.is_empty());

    stream.add_chunk_at(u64::MAX - 2, &data);
    let byte_ranges = stream.availability().byte_ranges;
    assert_eq!(byte_ranges.len(), 1);
    assert_eq!(byte_ranges[0].start as u64, u64::MAX - 2);
    assert_eq!(byte_ranges[0].end as u64, u64::MAX);
}

#[test]
fn cursor_rejects_seeks_outside_the_stream() {
    let data = make_test_data(10);
    let stream = IncrementallyPopulatedStream::create_from_data(&data);
    let mut cursor = stream.create_cursor();

    assert!(cursor.seek(-1, StreamSeekMode::SetPosition).is_err());
    assert!(cursor.seek(-1, StreamSeekMode::FromCurrentPosition).is_err());
    assert!(cursor.seek(i64::MAX, StreamSeekMode::FromEndPosition).is_err());
    assert_eq!(cursor.position(), 0);

    assert!(cursor.seek(5, StreamSeekMode::SetPosition).is_ok());
    assert!(cursor.seek(-2, StreamSeekMode::FromEndPosition).is_ok());
    assert_eq!(cursor.position(), 8);
}

#[test]
fn read_and_discard_requires_every_byte_in_between() {
    let stream = IncrementallyPopulatedStream::create_empty();
    stream.set_expected_size(100);
    let data = make_test_data(100);
    stream.add_chunk_at(0, &data[0..40]);
    stream.add_chunk_at(60, &data[60..]);

    let mut cursor = stream.create_cursor();
    cursor.set_is_blocking(false);
    cursor.seek(30, StreamSeekMode::SetPosition).unwrap();

    // The landing point is present, but the bytes before it are not.
    let mut result = cursor.read_and_discard(35);
    assert!(result.is_err());
    assert_eq!(error_category(&result), Some(DecoderErrorCategory::NeedsMoreInput));
    assert_eq!(cursor.position(), 30);

    stream.add_chunk_at(40, &data[40..60]);
    cursor.read_and_discard(35).unwrap();
    assert_eq!(cursor.position(), 65);

    stream.close();
    result = cursor.read_and_discard(40);
    assert!(result.is_err());
    assert_eq!(error_category(&result), Some(DecoderErrorCategory::EndOfStream));
    assert_eq!(cursor.position(), 65);
}

#[test]
fn read_and_discard_in_a_closed_stream_requires_a_chunk_before_the_gap() {
    let stream = IncrementallyPopulatedStream::create_empty();
    let data = make_test_data(100);
    stream.add_chunk_at(60, &data[60..]);
    stream.close();

    let mut cursor = stream.create_cursor();
    cursor.set_is_blocking(false);
    let result = cursor.read_and_discard(10);
    assert!(result.is_err());
    assert_eq!(error_category(&result), Some(DecoderErrorCategory::NeedsMoreInput));
    assert_eq!(cursor.position(), 0);

    stream.add_chunk_at(0, &data[0..60]);
    assert!(cursor.read_and_discard(10).is_ok());
    assert_eq!(cursor.position(), 10);
}

#[test]
fn blocking_read_and_discard_past_the_expected_size_does_not_wait() {
    let stream = IncrementallyPopulatedStream::create_empty();
    stream.set_expected_size(100);
    let data = make_test_data(100);
    stream.add_chunk_at(0, &data);

    let mut cursor = stream.create_cursor();
    let control = cursor.control();

    let reached_end_of_stream = Arc::new(AtomicBool::new(false));
    let discard_finished = Arc::new(AtomicBool::new(false));
    let thread = spawn_thread("TestDiscard", {
        let reached_end_of_stream = reached_end_of_stream.clone();
        let discard_finished = discard_finished.clone();
        move || {
            let result = cursor.read_and_discard(101);
            reached_end_of_stream.store(
                error_category(&result) == Some(DecoderErrorCategory::EndOfStream),
                Ordering::SeqCst,
            );
            discard_finished.store(true, Ordering::SeqCst);
            cursor
        }
    });

    let start_time = MonotonicTime::now();
    while !discard_finished.load(Ordering::SeqCst) && MonotonicTime::now() - start_time < Duration::from_seconds(1) {
        std::hint::spin_loop();
    }
    if !discard_finished.load(Ordering::SeqCst) {
        control.abort();
    }
    let cursor = thread.join().unwrap();

    assert!(reached_end_of_stream.load(Ordering::SeqCst));
    assert_eq!(cursor.position(), 0);
}

#[test]
fn blocking_read_and_discard_waits_for_every_byte() {
    let stream = IncrementallyPopulatedStream::create_empty();
    stream.set_expected_size(100);
    let data = make_test_data(100);
    stream.add_chunk_at(0, &data[0..40]);
    stream.add_chunk_at(60, &data[60..]);

    let mut cursor = stream.create_cursor();

    let read_blocked = Arc::new(AtomicBool::new(false));
    let discard_succeeded = Arc::new(AtomicBool::new(false));
    let discard_finished = Arc::new(AtomicBool::new(false));
    cursor
        .control()
        .set_blocked_change_handler(Some(record_blocked_state(&read_blocked)));

    let thread = spawn_thread("TestDiscard", {
        let discard_succeeded = discard_succeeded.clone();
        let discard_finished = discard_finished.clone();
        move || {
            discard_succeeded.store(cursor.read_and_discard(70).is_ok(), Ordering::SeqCst);
            discard_finished.store(true, Ordering::SeqCst);
            cursor
        }
    });

    while !read_blocked.load(Ordering::SeqCst) && !discard_finished.load(Ordering::SeqCst) {
        std::hint::spin_loop();
    }
    stream.add_chunk_at(40, &data[40..60]);
    let cursor = thread.join().unwrap();

    assert!(discard_succeeded.load(Ordering::SeqCst));
    assert_eq!(cursor.position(), 70);
}

#[test]
fn read_bytes_allocates_only_once_every_byte_has_arrived() {
    // A declared size that could never be allocated fails on the missing data instead of the allocation.
    const DECLARED_SIZE: usize = 1 << 60;
    let stream = IncrementallyPopulatedStream::create_empty();
    stream.set_expected_size(DECLARED_SIZE as u64 + 100);
    let data = make_test_data(100);
    stream.add_chunk_at(0, &data);
    stream.make_missing_data_permanently_unavailable();

    let mut cursor = stream.create_cursor();
    let result = cursor.read_bytes(DECLARED_SIZE);
    assert!(result.is_err());
    assert_eq!(
        error_category(&result),
        Some(DecoderErrorCategory::PermanentlyUnavailable)
    );

    let bytes = cursor.read_bytes(100).unwrap();
    assert_eq!(&*bytes, &data[..]);
}
