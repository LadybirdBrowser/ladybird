/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! A queue of bytes that are written at one end and read at the other.

use std::collections::VecDeque;

/// How many bytes a chunk of the queue holds, unless what is written at once is more than that.
const CHUNK_SIZE: usize = 64 * 1024;

/// Bytes that wait to be passed on, in the order that they were written.
// OPTIMIZATION: The bytes are kept in chunks that are let go of one by one as they are read. A queue in one piece would
//               copy all of its bytes whenever it grew, and would keep the memory of its longest moment until it was
//               dropped.
#[derive(Default)]
pub struct ByteQueue {
    chunks: VecDeque<Vec<u8>>,
    /// How many bytes of the first chunk were read.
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
        // NB: An empty chunk is the one that was kept for what is written next. One that has no room for it goes, so
        //     that the first chunk always has the bytes that are read next.
        if self.chunks.back().is_some_and(Vec::is_empty) {
            self.chunks.pop_back();
        }
        let mut chunk = Vec::with_capacity(bytes.len().max(CHUNK_SIZE));
        chunk.extend_from_slice(bytes);
        self.chunks.push_back(chunk);
    }

    /// The bytes that are read next, which are all of them only if they are in one chunk.
    pub fn front(&self) -> &[u8] {
        self.chunks.front().map_or(&[], |chunk| &chunk[self.read_offset..])
    }

    /// Forgets the first bytes of what `front` returned, as they were read.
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
        // NB: The last chunk is kept for what is written next, so that bytes that are read as fast as they are
        //     written need no memory of their own each time.
        if self.chunks.len() == 1 {
            self.chunks[0].clear();
        } else {
            self.chunks.pop_front();
        }
    }
}
