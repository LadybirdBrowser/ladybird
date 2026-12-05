/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! A FIFO queue of bytes.

use std::collections::VecDeque;

/// The capacity of a chunk, unless a single write is larger than this.
const CHUNK_SIZE: usize = 64 * 1024;

/// Bytes waiting to be passed on, in the order they were written.
// OPTIMIZATION: The bytes are kept in chunks that are freed one by one as they are read. A single contiguous buffer
//               would copy everything whenever it grew, and would hold on to its peak capacity until it was dropped.
#[derive(Default)]
pub struct ByteQueue {
    chunks: VecDeque<Vec<u8>>,
    /// How many bytes of the first chunk have been consumed.
    read_offset: usize,
    byte_count: usize,
}

impl ByteQueue {
    pub fn len(&self) -> usize {
        self.byte_count
    }

    pub fn is_empty(&self) -> bool {
        self.byte_count == 0
    }

    pub fn write(&mut self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        self.byte_count += bytes.len();
        if let Some(last) = self.chunks.back_mut()
            && last.capacity() - last.len() >= bytes.len()
        {
            last.extend_from_slice(bytes);
            return;
        }
        // NB: `consume` leaves an empty chunk behind for reuse. If it is too small for this write it has to go, as
        //     `front` reads from the first chunk and that must not be an empty one while there are bytes queued.
        if self.chunks.back().is_some_and(Vec::is_empty) {
            self.chunks.pop_back();
        }
        let mut chunk = Vec::with_capacity(bytes.len().max(CHUNK_SIZE));
        chunk.extend_from_slice(bytes);
        self.chunks.push_back(chunk);
    }

    /// The next bytes to read. This is only the whole queue if everything is in one chunk.
    pub fn front(&self) -> &[u8] {
        self.chunks.front().map_or(&[], |chunk| &chunk[self.read_offset..])
    }

    /// Removes the first `byte_count` bytes of what `front` returned.
    pub fn consume(&mut self, byte_count: usize) {
        let Some(first) = self.chunks.front() else {
            return;
        };
        self.read_offset += byte_count;
        self.byte_count -= byte_count;
        assert!(self.read_offset <= first.len());
        if self.read_offset < first.len() {
            return;
        }
        self.read_offset = 0;
        // OPTIMIZATION: The last chunk is kept for the next write, so that a queue that is drained as fast as it is
        //               filled does not allocate every time.
        if self.chunks.len() == 1 && self.chunks[0].capacity() <= CHUNK_SIZE {
            self.chunks[0].clear();
        } else {
            self.chunks.pop_front();
        }
    }
}
