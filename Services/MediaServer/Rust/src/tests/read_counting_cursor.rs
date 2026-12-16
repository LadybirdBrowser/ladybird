/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libmedia_rust::decoder_error::DecoderErrorOr;
use libmedia_rust::media_stream::{MediaStreamCursor, MediaStreamCursorControl, StreamSeekMode};
use libmedia_rust::readonly_bytes_cursor::ReadonlyBytesCursor;
use std::sync::Arc;

// Counts the bytes that are read, leaving out those that are skipped by seeking or discarding.
pub struct ReadCountingCursor<'a> {
    cursor: ReadonlyBytesCursor<'a>,
    pub bytes_read: usize,
}

impl<'a> ReadCountingCursor<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self {
            cursor: ReadonlyBytesCursor::new(data),
            bytes_read: 0,
        }
    }
}

impl MediaStreamCursor for ReadCountingCursor<'_> {
    fn set_is_blocking(&mut self, is_blocking: bool) {
        self.cursor.set_is_blocking(is_blocking);
    }

    fn seek(&mut self, offset: i64, mode: StreamSeekMode) -> DecoderErrorOr<()> {
        self.cursor.seek(offset, mode)
    }

    fn read_into(&mut self, bytes: &mut [u8]) -> DecoderErrorOr<usize> {
        let byte_count = self.cursor.read_into(bytes)?;
        self.bytes_read += byte_count;
        Ok(byte_count)
    }

    fn read_bytes(&mut self, size: usize) -> DecoderErrorOr<Box<[u8]>> {
        let bytes = self.cursor.read_bytes(size)?;
        self.bytes_read += bytes.len();
        Ok(bytes)
    }

    fn read_and_discard(&mut self, size: usize) -> DecoderErrorOr<()> {
        self.cursor.read_and_discard(size)
    }

    fn position(&self) -> usize {
        self.cursor.position()
    }

    fn size(&self) -> Option<u64> {
        self.cursor.size()
    }

    fn blocking_size(&self) -> usize {
        self.cursor.blocking_size()
    }

    fn control(&self) -> Arc<dyn MediaStreamCursorControl> {
        self.cursor.control()
    }
}
