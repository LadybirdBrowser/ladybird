/*
 * Copyright (c) 2026-present, the Ladybird developers.
 * Copyright (c) 2022-2025, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::{ManuallyPumpedEventLoop, read_test_file};
use crate::decoder_error::{DecoderError, DecoderErrorCategory, DecoderErrorOr};
use crate::demuxer::Demuxer;
use crate::incrementally_populated_stream::IncrementallyPopulatedStream;
use crate::media_stream::{
    Availability, ByteRange, MediaStream, MediaStreamCursor, MediaStreamCursorControl, NoMediaStreamCursorControl,
    StreamSeekMode,
};
use crate::readonly_bytes_cursor::ReadonlyBytesCursor;
use crate::time_ranges::TimeRanges;
use ak::time::Duration;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Weak};

pub fn load_test_file(path: &str) -> Arc<IncrementallyPopulatedStream> {
    IncrementallyPopulatedStream::create_from_buffer(&read_test_file(path))
}

pub fn create_demuxer(stream: &Arc<IncrementallyPopulatedStream>) -> Arc<dyn Demuxer> {
    let stream: Arc<dyn MediaStream> = stream.clone();
    crate::demuxer_registry::create_demuxer(&stream).unwrap()
}

// Fails the first blocking read that starts at or after a position the way an abort would, but leaves no abort flag
// set behind it, as when the abort is reset before the reading thread could look at it. A count of such reads to let
// through first can be given.
pub struct TransientlyAbortingStream {
    weak_self: Weak<TransientlyAbortingStream>,
    data: Vec<u8>,
    aborted_read_position: usize,
    read_count_before_abort: AtomicI64,
    has_aborted_a_read: AtomicBool,
}

impl TransientlyAbortingStream {
    pub fn create(
        data: Vec<u8>,
        aborted_read_position: usize,
        read_count_before_abort: usize,
    ) -> Arc<TransientlyAbortingStream> {
        Arc::new_cyclic(|weak_self| TransientlyAbortingStream {
            weak_self: weak_self.clone(),
            data,
            aborted_read_position,
            read_count_before_abort: AtomicI64::new(read_count_before_abort as i64),
            has_aborted_a_read: AtomicBool::new(false),
        })
    }

    pub fn has_aborted_a_read(&self) -> bool {
        self.has_aborted_a_read.load(Ordering::SeqCst)
    }
}

impl MediaStream for TransientlyAbortingStream {
    fn create_cursor(&self) -> Box<dyn MediaStreamCursor> {
        Box::new(TransientlyAbortingCursor {
            stream: self.weak_self.upgrade().unwrap(),
            position: 0,
            is_blocking: true,
        })
    }

    fn availability(&self) -> Availability {
        Availability {
            byte_ranges: vec![ByteRange {
                start: 0,
                end: self.data.len(),
            }],
            expected_size: Some(self.data.len() as u64),
            is_closed: true,
        }
    }

    fn expected_size(&self) -> Option<u64> {
        Some(self.data.len() as u64)
    }

    fn is_closed(&self) -> bool {
        true
    }
}

struct TransientlyAbortingCursor {
    stream: Arc<TransientlyAbortingStream>,
    position: usize,
    is_blocking: bool,
}

impl TransientlyAbortingCursor {
    fn with_bytes<T>(&mut self, function: impl FnOnce(&mut ReadonlyBytesCursor<'_>) -> T) -> T {
        let stream = self.stream.clone();
        let mut bytes = ReadonlyBytesCursor::new(&stream.data);
        bytes.seek(self.position as i64, StreamSeekMode::SetPosition).unwrap();
        let result = function(&mut bytes);
        self.position = bytes.position();
        result
    }

    fn abort_if_reading_the_aborted_position(&self) -> DecoderErrorOr<()> {
        if !self.is_blocking
            || self.position() < self.stream.aborted_read_position
            || self.stream.has_aborted_a_read.load(Ordering::SeqCst)
        {
            return Ok(());
        }
        if self.stream.read_count_before_abort.fetch_sub(1, Ordering::SeqCst) > 0 {
            return Ok(());
        }
        self.stream.has_aborted_a_read.store(true, Ordering::SeqCst);
        Err(DecoderError::with_description(
            DecoderErrorCategory::Aborted,
            "Read aborted",
        ))
    }
}

impl MediaStreamCursor for TransientlyAbortingCursor {
    fn set_is_blocking(&mut self, is_blocking: bool) {
        self.is_blocking = is_blocking;
    }

    fn seek(&mut self, offset: i64, mode: StreamSeekMode) -> DecoderErrorOr<()> {
        self.with_bytes(|bytes| bytes.seek(offset, mode))
    }

    fn read_into(&mut self, bytes: &mut [u8]) -> DecoderErrorOr<usize> {
        self.abort_if_reading_the_aborted_position()?;
        self.with_bytes(|cursor| cursor.read_into(bytes))
    }

    fn read_bytes(&mut self, size: usize) -> DecoderErrorOr<Box<[u8]>> {
        self.abort_if_reading_the_aborted_position()?;
        self.with_bytes(|bytes| bytes.read_bytes(size))
    }

    fn read_and_discard(&mut self, size: usize) -> DecoderErrorOr<()> {
        self.abort_if_reading_the_aborted_position()?;
        self.with_bytes(|bytes| bytes.read_and_discard(size))
    }

    fn position(&self) -> usize {
        self.position
    }

    fn size(&self) -> Option<u64> {
        Some(self.stream.data.len() as u64)
    }

    fn blocking_size(&self) -> usize {
        self.stream.data.len()
    }

    fn control(&self) -> Arc<dyn MediaStreamCursorControl> {
        Arc::new(NoMediaStreamCursorControl)
    }
}

#[test]
fn test_files_load_into_closed_streams() {
    let stream = load_test_file("./vp9_in_webm.webm");
    assert!(stream.is_closed());
    assert_eq!(
        stream.expected_size(),
        Some(read_test_file("vp9_in_webm.webm").len() as u64)
    );
}

#[test]
fn transiently_aborting_streams_abort_one_read_at_the_position() {
    let stream = TransientlyAbortingStream::create((0..100).collect(), 50, 1);
    let mut cursor = stream.create_cursor();
    let mut buffer = [0u8; 10];
    assert_eq!(cursor.read_into(&mut buffer).unwrap(), 10);
    cursor.seek(50, StreamSeekMode::SetPosition).unwrap();
    assert_eq!(cursor.read_into(&mut buffer).unwrap(), 10);
    assert!(!stream.has_aborted_a_read());
    let result = cursor.read_into(&mut buffer);
    assert!(matches!(result, Err(error) if error.category() == DecoderErrorCategory::Aborted));
    assert!(stream.has_aborted_a_read());
    assert!(!cursor.control().is_aborted());
    assert_eq!(cursor.position(), 60);
    assert_eq!(&*cursor.read_bytes(2).unwrap(), [60, 61]);
}

fn source_buffered_ranges(demuxer: &dyn Demuxer) -> TimeRanges {
    demuxer.scan_state().buffered_ranges()
}

// Wait until the scan has caught up with the stream; the change handler's dispatch wakes the pump.
pub fn wait_for_buffered_ranges(
    event_loop: &Arc<ManuallyPumpedEventLoop>,
    demuxer: &dyn Demuxer,
    condition: impl Fn(&TimeRanges) -> bool,
) -> TimeRanges {
    demuxer.set_scan_state_change_handler(event_loop.handle(), Some(Box::new(|_| {})));

    let condition_was_met = event_loop.pump_until(
        || condition(&source_buffered_ranges(demuxer)),
        Duration::from_milliseconds(1_000),
    );
    demuxer.set_scan_state_change_handler(event_loop.handle(), None);
    assert!(condition_was_met);
    source_buffered_ranges(demuxer)
}
