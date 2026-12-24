/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libcore_rust::anonymous_buffer::{AnonymousBuffer, WritableSharedMemoryMapping};
use libimagedecoderclient_rust::frame::FrameMemory;
use libimagedecoderclient_rust::image::{BitmapFormat, IntSize};
use libipc_rust::wire::File;
use std::sync::Arc;

pub const BYTES_PER_PIXEL: usize = 4;

/// The memory of the pixels of a bitmap, which other processes can map. It holds zeros at first.
pub enum PixelMemory {
    SharedMemory {
        file: Arc<File>,
        mapping: WritableSharedMemoryMapping,
        pitch: usize,
    },
    #[cfg(target_os = "macos")]
    IoSurface(io_surface::WritableSurface),
}

impl PixelMemory {
    /// Memory for a bitmap of the size, which must be one that a bitmap has. It is one that the GPU can sample without a copy
    /// where the platform has such memory, which is an IOSurface on macOS.
    #[cfg_attr(
        not(target_os = "macos"),
        expect(unused_variables, reason = "shared memory has no format")
    )]
    pub fn new(size: IntSize, format: BitmapFormat) -> std::io::Result<Self> {
        #[cfg(target_os = "macos")]
        if let Some(surface) = io_surface::WritableSurface::new(size, format) {
            return Ok(Self::IoSurface(surface));
        }
        let pitch = size.width as usize * BYTES_PER_PIXEL;
        let buffer = AnonymousBuffer::create(pitch * size.height as usize)?;
        let mapping = buffer.map_read_write()?;
        let (_, file) = buffer.shared_memory.expect("a buffer that was created has memory");
        Ok(Self::SharedMemory {
            file: Arc::new(File::from(file)),
            mapping,
            pitch,
        })
    }

    /// The distance between the starts of two rows, which can be more than the pixels of one take up.
    pub fn pitch(&self) -> usize {
        match self {
            Self::SharedMemory { pitch, .. } => *pitch,
            #[cfg(target_os = "macos")]
            Self::IoSurface(surface) => surface.pitch,
        }
    }

    fn as_ptr_and_len(&self) -> (*mut u8, usize) {
        match self {
            Self::SharedMemory { mapping, .. } => (mapping.as_mut_ptr(), mapping.len()),
            #[cfg(target_os = "macos")]
            Self::IoSurface(surface) => (surface.pixels.as_ptr(), surface.len),
        }
    }

    // NB: A process that gets the pixels can write to them later on, which only changes what a frame shows that the decoder
    //     keeps and gives to that process again.
    pub fn pixels(&self) -> &[u8] {
        let (pixels, len) = self.as_ptr_and_len();
        // SAFETY: The memory stays mapped while this is borrowed, and all of its bytes are initialized.
        unsafe { ak::slice_from_raw_parts(pixels, len) }
    }

    pub fn pixels_mut(&mut self) -> &mut [u8] {
        let (pixels, len) = self.as_ptr_and_len();
        // SAFETY: As above, and this has the only reference to the memory in the process.
        unsafe { ak::slice_from_raw_parts_mut(pixels, len) }
    }

    /// The memory for another process to map. Nothing writes to the pixels after this.
    pub fn share(&mut self) -> FrameMemory {
        match self {
            Self::SharedMemory { file, .. } => FrameMemory::SharedMemory {
                file: file.clone(),
                offset_of_pixels: 0,
            },
            #[cfg(target_os = "macos")]
            Self::IoSurface(surface) => surface.share(),
        }
    }
}

#[cfg(target_os = "macos")]
mod io_surface {
    use super::BYTES_PER_PIXEL;
    use libcore_rust::io_surface::{IOSurfaceHandle, four_character_code};
    use libimagedecoderclient_rust::frame::FrameMemory;
    use libimagedecoderclient_rust::image::{BitmapFormat, IntSize};
    use libipc_rust::mach::{MachPort, PortRight};
    use std::ptr::NonNull;
    use std::sync::Arc;

    /// An IOSurface that is locked for writing until it is shared.
    pub struct WritableSurface {
        surface: IOSurfaceHandle,
        is_locked: bool,
        pub pixels: NonNull<u8>,
        pub len: usize,
        pub pitch: usize,
    }

    // SAFETY: The pixels belong to the surface, which any thread can use.
    unsafe impl Send for WritableSurface {}

    impl WritableSurface {
        /// None where the system cannot make a surface, or where one would be a waste.
        pub fn new(size: IntSize, format: BitmapFormat) -> Option<Self> {
            let (width, height) = (size.width as usize, size.height as usize);
            // NB: The rows of a surface only a few pixels wide are mostly padding, which would take more memory than shared
            //     memory and a copy of it on the GPU take together.
            let row_size = width * BYTES_PER_PIXEL;
            if IOSurfaceHandle::aligned_bytes_per_row(row_size) > 2 * row_size {
                return None;
            }
            let pixel_format = match format {
                BitmapFormat::BGRx8888 | BitmapFormat::BGRA8888 => four_character_code(b"BGRA"),
                BitmapFormat::RGBx8888 | BitmapFormat::RGBA8888 => four_character_code(b"RGBA"),
            };
            let surface = IOSurfaceHandle::create(size.width, size.height, BYTES_PER_PIXEL as i32, pixel_format)?;
            let pitch = surface.bytes_per_row();
            let len = pitch.checked_mul(height)?;
            if pitch < row_size || !pitch.is_multiple_of(BYTES_PER_PIXEL) || len > surface.alloc_size() {
                return None;
            }
            if !surface.lock_for_writing() {
                return None;
            }
            let Some(pixels) = NonNull::new(surface.data().cast()) else {
                surface.unlock_after_writing();
                return None;
            };
            Some(Self {
                surface,
                is_locked: true,
                pixels,
                len,
                pitch,
            })
        }

        fn finish_writing(&mut self) {
            if std::mem::take(&mut self.is_locked) {
                self.surface.unlock_after_writing();
            }
        }

        pub fn share(&mut self) -> FrameMemory {
            self.finish_writing();
            let send_right = MachPort::adopt(self.surface.create_send_right(), PortRight::Send);
            FrameMemory::IoSurface(Arc::new(send_right))
        }
    }

    impl Drop for WritableSurface {
        fn drop(&mut self) {
            self.finish_writing();
        }
    }
}
