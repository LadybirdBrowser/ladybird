/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// The shared memory that a producer makes its frames in, as sets of buffers of one format and frame size.

use crate::gfx::Size;
use crate::picture_feed::i420_planes::I420Planes;
use crate::picture_feed::picture_format::PictureFormat;
use libcore_rust::anonymous_buffer::{AnonymousBuffer, WritableSharedMemoryMapping, duplicate_anonymous_buffer};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};

struct SharedFrameBuffer {
    memory: AnonymousBuffer,
    mapping: WritableSharedMemoryMapping,
}

pub struct FrameBufferSet {
    format: PictureFormat,
    size: Size<u32>,
    buffers: Vec<SharedFrameBuffer>,
}

// SAFETY: Only the FrameBuffer that holds a buffer's index writes its mapping, and nothing else here touches it.
unsafe impl Sync for FrameBufferSet {}

impl FrameBufferSet {
    fn create(format: PictureFormat, size: Size<u32>, buffer_count: usize) -> Option<Self> {
        let byte_count = format.byte_count(size)?;
        let mut buffers = Vec::with_capacity(buffer_count);
        for _ in 0..buffer_count {
            let memory = AnonymousBuffer::create(byte_count).ok()?;
            let mapping = memory.map_read_write().ok()?;
            buffers.push(SharedFrameBuffer { memory, mapping });
        }
        Some(Self { format, size, buffers })
    }

    pub fn format(&self) -> PictureFormat {
        self.format
    }

    pub fn size(&self) -> Size<u32> {
        self.size
    }

    pub fn duplicate_buffers(&self) -> std::io::Result<Vec<AnonymousBuffer>> {
        self.buffers
            .iter()
            .map(|buffer| duplicate_anonymous_buffer(&buffer.memory))
            .collect()
    }
}

#[derive(Default)]
struct FrameStorageState {
    current_set: Option<Arc<FrameBufferSet>>,
    free_buffer_indices: Vec<usize>,
    // Of the current set and of older ones alike.
    frames_out: usize,
}

struct SharedFrameStorage {
    format: PictureFormat,
    buffer_count: usize,
    state: Mutex<FrameStorageState>,
}

// At most buffer_count frames are out at once, which is how many buffers each set has.
#[derive(Clone)]
pub struct FrameStorage(Arc<SharedFrameStorage>);

pub struct WeakFrameStorage(Weak<SharedFrameStorage>);

impl WeakFrameStorage {
    pub fn upgrade(&self) -> Option<FrameStorage> {
        self.0.upgrade().map(FrameStorage)
    }
}

impl FrameStorage {
    pub fn new(format: PictureFormat, buffer_count: usize) -> Self {
        Self(Arc::new(SharedFrameStorage {
            format,
            buffer_count,
            state: Mutex::default(),
        }))
    }

    fn lock(&self) -> MutexGuard<'_, FrameStorageState> {
        self.0.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    // The set that frames of the size are made in, which replaces the current set if that is of another size. None if no
    // buffers of the size can be made.
    pub fn buffer_set_for(&self, size: Size<u32>) -> Option<Arc<FrameBufferSet>> {
        self.current_set_for(&mut self.lock(), size)
    }

    fn current_set_for(&self, state: &mut FrameStorageState, size: Size<u32>) -> Option<Arc<FrameBufferSet>> {
        let buffer_count = self.0.buffer_count;
        if state.current_set.as_ref().is_none_or(|set| set.size != size) {
            state.current_set = Some(Arc::new(FrameBufferSet::create(self.0.format, size, buffer_count)?));
            state.free_buffer_indices = (0..buffer_count).rev().collect();
        }
        state.current_set.clone()
    }

    // None while every buffer is out, or if no buffers of the size can be made.
    pub fn take(&self, size: Size<u32>) -> Option<FrameBuffer> {
        let mut state = self.lock();
        if state.frames_out >= self.0.buffer_count {
            return None;
        }
        let set = self.current_set_for(&mut state, size)?;
        let index = state.free_buffer_indices.pop()?;
        state.frames_out = state.frames_out.saturating_add(1);
        Some(FrameBuffer {
            storage: self.clone(),
            set,
            index,
        })
    }

    pub fn downgrade(&self) -> WeakFrameStorage {
        WeakFrameStorage(Arc::downgrade(&self.0))
    }

    pub fn frames_out(&self) -> usize {
        self.lock().frames_out
    }
}

// Goes back to its storage once dropped, unless a set of another size replaced its set meanwhile.
pub struct FrameBuffer {
    storage: FrameStorage,
    set: Arc<FrameBufferSet>,
    index: usize,
}

impl FrameBuffer {
    pub fn size(&self) -> Size<u32> {
        self.set.size
    }

    pub fn buffer_set(&self) -> &Arc<FrameBufferSet> {
        &self.set
    }

    pub fn index_in_buffer_set(&self) -> usize {
        self.index
    }

    // For what writes the frame through a pointer. It borrows the frame mutably, as bytes_mut() does, so that only one
    // of the two writes at a time.
    pub fn mapping(&mut self) -> &WritableSharedMemoryMapping {
        &self.set.buffers[self.index].mapping
    }

    pub fn bytes_mut(&mut self) -> &mut [u8] {
        let mapping = self.mapping();
        // SAFETY: The mapping lives as long as the set, and only this holds its index, borrowed mutably for the slice.
        unsafe { ak::slice_from_raw_parts_mut(mapping.as_mut_ptr(), mapping.len()) }
    }

    // None for a frame that is not I420.
    pub fn planes(&mut self) -> Option<I420Planes<'_>> {
        let size = self.size();
        match self.set.format {
            PictureFormat::CameraI420 | PictureFormat::SrgbI420 => I420Planes::new(self.bytes_mut(), size),
            PictureFormat::PremultipliedSrgbBgra => None,
        }
    }
}

impl Drop for FrameBuffer {
    fn drop(&mut self) {
        let mut state = self.storage.lock();
        state.frames_out = state.frames_out.saturating_sub(1);
        if state
            .current_set
            .as_ref()
            .is_some_and(|current_set| Arc::ptr_eq(current_set, &self.set))
        {
            state.free_buffer_indices.push(self.index);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BUFFER_COUNT: usize = 4;

    #[test]
    fn a_storage_has_a_bounded_number_of_frames_out() {
        for buffer_count in [1, 3, BUFFER_COUNT] {
            let storage = FrameStorage::new(PictureFormat::SrgbI420, buffer_count);
            let mut buffers: Vec<FrameBuffer> = (0..buffer_count)
                .map(|_| storage.take(Size::new(4, 2)).unwrap())
                .collect();
            assert!(storage.take(Size::new(4, 2)).is_none());
            assert_eq!(buffers[0].set.buffers.len(), buffer_count);
            let mut indices: Vec<usize> = buffers.iter().map(|buffer| buffer.index).collect();
            indices.sort_unstable();
            assert_eq!(indices, (0..buffer_count).collect::<Vec<_>>());

            let given_back = buffers.pop().unwrap();
            let index = given_back.index;
            drop(given_back);
            assert_eq!(storage.frames_out(), buffer_count - 1);
            assert_eq!(storage.take(Size::new(4, 2)).unwrap().index, index);
        }
    }

    #[test]
    fn a_new_size_makes_a_new_set_and_lets_go_of_the_buffers_of_the_old_one() {
        let storage = FrameStorage::new(PictureFormat::SrgbI420, BUFFER_COUNT);
        let old = storage.take(Size::new(4, 2)).unwrap();
        let old_set = old.set.clone();
        let new = storage.take(Size::new(2, 2)).unwrap();
        assert!(!Arc::ptr_eq(&new.set, &old_set));
        assert_eq!(new.set.buffers.len(), BUFFER_COUNT);
        assert_eq!(storage.frames_out(), 2);

        drop(old);
        assert_eq!(storage.frames_out(), 1);
        assert_eq!(Arc::strong_count(&old_set), 1);
        // Every buffer of the new set but the one that is out is free.
        let rest: Vec<FrameBuffer> = (1..BUFFER_COUNT)
            .map(|_| storage.take(Size::new(2, 2)).unwrap())
            .collect();
        assert!(rest.iter().all(|buffer| Arc::ptr_eq(&buffer.set, &new.set)));
        assert!(storage.take(Size::new(2, 2)).is_none());
    }

    #[test]
    fn a_reader_maps_what_the_producer_wrote() {
        let storage = FrameStorage::new(PictureFormat::SrgbI420, BUFFER_COUNT);
        let mut buffer = storage.take(Size::new(4, 2)).unwrap();
        buffer.bytes_mut()[..12].copy_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12]);
        let buffers = buffer.buffer_set().duplicate_buffers().unwrap();
        assert_eq!(buffers.len(), BUFFER_COUNT);
        let mapping = buffers[buffer.index_in_buffer_set()].map_read_only().unwrap();
        assert_eq!(mapping.to_vec(), [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12]);
        assert_eq!(buffer.size(), Size::new(4, 2));
    }

    #[test]
    fn a_frame_buffer_has_planes_of_its_size() {
        let storage = FrameStorage::new(PictureFormat::SrgbI420, BUFFER_COUNT);
        let mut buffer = storage.take(Size::new(3, 1)).unwrap();
        let mut planes = buffer.planes().unwrap();
        assert_eq!((planes.width(), planes.height()), (3, 1));
        let (y, u, v) = planes.planes_mut();
        y.fill(1);
        u.fill(2);
        v.fill(3);
        assert_eq!(&buffer.bytes_mut()[..7], [1, 1, 1, 2, 2, 3, 3]);
    }

    #[test]
    fn a_bgra_frame_buffer_has_four_bytes_for_each_pixel_and_no_planes() {
        let storage = FrameStorage::new(PictureFormat::PremultipliedSrgbBgra, BUFFER_COUNT);
        let mut buffer = storage.take(Size::new(3, 1)).unwrap();
        assert!(buffer.planes().is_none());
        assert_eq!(buffer.mapping().len(), 12);
        buffer.mapping().copy_from(0, &[7; 12]).unwrap();
        assert_eq!(buffer.bytes_mut(), [7; 12]);
    }
}
