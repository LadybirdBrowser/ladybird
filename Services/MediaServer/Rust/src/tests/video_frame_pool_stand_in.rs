/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use ak::error::ErrorOr;
use libcore_rust::anonymous_buffer::{AnonymousBuffer, SharedMemoryMapping, WritableSharedMemoryMapping};
use libmedia_rust::video_decoder::StorageFreedCallback;
use libmedia_rust::video_frame::VideoFramePixels;
use libmedia_rust::video_frame_pool::VideoFrameStorage;
use std::sync::{Arc, Mutex};

struct VideoFramePoolStandInState {
    held_slot_count: u32,
    held_byte_count: usize,
    allocations_fail: bool,
    slot_freed_callback: Option<Arc<StorageFreedCallback>>,
}

struct VideoFramePoolStandInShared {
    mutex: Mutex<VideoFramePoolStandInState>,
    byte_budget: usize,
    max_slot_count: u32,
}

// Stands in for libmediadecoders_rust::ffi::VideoFramePool in unit tests that are built without the C++ libraries,
// which hold the real pool. It keeps to the pool's count of slots and its byte budget, but makes a buffer for every
// slot it lends.
pub struct VideoFramePoolStandIn {
    shared: Arc<VideoFramePoolStandInShared>,
}

pub struct AcquiredSlotStandIn {
    storage: Arc<VideoFrameStorage>,
    bytes: WritableSharedMemoryMapping,
}

impl AcquiredSlotStandIn {
    pub fn write_bgra_as_i420(&mut self, _: libmedia_rust::gfx::IntSize, _: &SharedMemoryMapping, _: usize) -> bool {
        unreachable!("The conversion needs the C++ media libraries")
    }

    pub fn into_storage(self) -> Arc<VideoFrameStorage> {
        self.storage
    }

    pub fn as_mut_ptr(&mut self) -> *mut u8 {
        self.bytes.as_mut_ptr()
    }

    pub fn size(&self) -> usize {
        self.bytes.len()
    }

    pub fn copy_from(&mut self, offset: usize, source: &[u8]) {
        assert!(offset.checked_add(source.len()).is_some_and(|end| end <= self.size()));
        // SAFETY: The range is within the mapping, which is mapped for writing, and the source is not in it.
        unsafe { std::ptr::copy_nonoverlapping(source.as_ptr(), self.bytes.as_mut_ptr().add(offset), source.len()) };
    }

    pub fn copy_from_mapping(&mut self, source: &SharedMemoryMapping) {
        assert!(source.len() <= self.size());
        // SAFETY: The source is mapped for reading for its whole length, and this mapping is mapped for writing and
        // holds as many bytes. These are two mappings, so the ranges do not overlap.
        unsafe { std::ptr::copy_nonoverlapping(source.as_ptr(), self.bytes.as_mut_ptr(), source.len()) };
    }
}

impl VideoFramePoolStandIn {
    pub const MIN_SLOT_COUNT: u32 = 4;
    pub const MAX_SLOT_COUNT: u32 = 8;
    pub const DEFAULT_BYTE_BUDGET: usize = 256 * 1024 * 1024;

    #[allow(clippy::unnecessary_wraps)]
    pub fn create() -> ErrorOr<Self> {
        Self::create_with_byte_budget(Self::DEFAULT_BYTE_BUDGET)
    }

    #[allow(clippy::unnecessary_wraps)]
    pub fn create_with_byte_budget(byte_budget: usize) -> ErrorOr<Self> {
        Self::create_with_limits(byte_budget, Self::MAX_SLOT_COUNT)
    }

    #[allow(clippy::unnecessary_wraps)]
    pub fn create_with_limits(byte_budget: usize, max_slot_count: u32) -> ErrorOr<Self> {
        Ok(Self {
            shared: Arc::new(VideoFramePoolStandInShared {
                mutex: Mutex::new(VideoFramePoolStandInState {
                    held_slot_count: 0,
                    held_byte_count: 0,
                    allocations_fail: false,
                    slot_freed_callback: None,
                }),
                byte_budget,
                max_slot_count,
            }),
        })
    }

    pub fn set_slot_freed_callback(&self, slot_freed_callback: Option<StorageFreedCallback>) {
        let mut state = self.shared.mutex.lock().unwrap();
        assert!(state.held_slot_count == 0);
        state.slot_freed_callback = slot_freed_callback.map(Arc::new);
    }

    pub fn held_slot_count(&self) -> u32 {
        self.shared.mutex.lock().unwrap().held_slot_count
    }

    // Makes every acquire fail, as it does when shared memory runs out.
    pub fn fail_allocations(&self) {
        self.shared.mutex.lock().unwrap().allocations_fail = true;
    }

    pub fn try_acquire(&self, byte_count: usize) -> Option<AcquiredSlotStandIn> {
        assert!(byte_count > 0);
        {
            let mut state = self.shared.mutex.lock().unwrap();
            if state.held_slot_count >= self.shared.max_slot_count {
                return None;
            }
            let held_byte_count_after = state.held_byte_count.checked_add(byte_count)?;
            if held_byte_count_after > self.shared.byte_budget && state.held_slot_count >= Self::MIN_SLOT_COUNT {
                return None;
            }
            if state.allocations_fail {
                return None;
            }
            state.held_slot_count += 1;
            state.held_byte_count = held_byte_count_after;
        }

        let shared = self.shared.clone();
        let release = move || shared.release_slot(byte_count);
        let buffer =
            AnonymousBuffer::create(byte_count).and_then(|buffer| buffer.map_read_write().map(|bytes| (buffer, bytes)));
        let Ok((buffer, bytes)) = buffer else {
            release();
            return None;
        };
        let storage = Arc::new(VideoFrameStorage::new(
            VideoFramePixels::SharedMemory(buffer),
            0,
            Some(Box::new(release)),
        ));
        Some(AcquiredSlotStandIn { storage, bytes })
    }
}

impl VideoFramePoolStandInShared {
    fn release_slot(&self, byte_count: usize) {
        let slot_freed_callback = {
            let mut state = self.mutex.lock().unwrap();
            assert!(state.held_slot_count > 0);
            state.held_slot_count -= 1;
            state.held_byte_count -= byte_count;
            state.slot_freed_callback.clone()
        };
        if let Some(slot_freed_callback) = slot_freed_callback {
            slot_freed_callback();
        }
    }
}
