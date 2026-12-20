/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::rust_panic::abort_on_panic;
use ak::error::{Error, ErrorOr};
use ak::shared_memory_value::{DurationRepresentation, SharedMemoryCodec};
use ak::time::Duration;
use core::ffi::c_void;
use libcore_rust::anonymous_buffer::{AnonymousBuffer, SharedMemoryHandle, SharedMemoryMapping};
use libmedia_rust::codec_id::CodecID;
use libmedia_rust::decoder_error::{DecoderError, DecoderErrorCategory, DecoderErrorOr};
use libmedia_rust::gfx::IntSize;
use libmedia_rust::subsampling::Subsampling;
use libmedia_rust::video_decoder::StorageFreedCallback;
use libmedia_rust::video_frame::VideoFramePixels;
use libmedia_rust::video_frame_pool::VideoFrameStorage;
use std::mem::{ManuallyDrop, MaybeUninit};
use std::ptr::NonNull;
use std::sync::Arc;

// The structures and functions of LibMediaCodecs/DecoderFFI.h.

type ReceiveBytes = unsafe extern "C" fn(context: *mut c_void, data: *const u8, size: usize);

#[repr(C)]
pub struct FfiError {
    code: i32,
    string_literal: ak::Span<'static, u8>,
}

#[repr(C)]
struct FfiStorageFreedCallback {
    context: *mut c_void,
    call: Option<unsafe extern "C" fn(context: *mut c_void)>,
    destroy_context: Option<unsafe extern "C" fn(context: *mut c_void)>,
}

#[repr(C)]
struct FfiVideoFramePoolSlot {
    shared_memory: isize,
    bytes: *mut u8,
    size: usize,
    storage: *const CppVideoFrameStorage,
}

const _: () = assert!(size_of::<ak::Span<'_, u8>>() == 16);
const _: () = assert!(size_of::<DurationRepresentation>() == 16);
const _: () = assert!(size_of::<FfiError>() == 24);
const _: () = assert!(size_of::<FfiVideoFramePoolSlot>() == 32);

#[repr(C)]
pub struct CppDecoderError {
    opaque: [u8; 0],
}

#[repr(C)]
struct CppVideoFrameStorage {
    opaque: [u8; 0],
}

#[repr(C)]
struct CppVideoFramePool {
    opaque: [u8; 0],
}

#[repr(C)]
struct CppVideoEncoder {
    opaque: [u8; 0],
}

unsafe extern "C" {
    #[cfg(any(test, feature = "test-support"))]
    fn ladybird_media_load_bundled_ffmpeg() -> FfiError;

    fn ladybird_media_decoder_error_consume(
        error: *mut CppDecoderError,
        context: *mut c_void,
        receive_description: ReceiveBytes,
    ) -> DecoderErrorCategory;

    fn ladybird_media_video_frame_storage_release(storage: *const CppVideoFrameStorage);

    fn ladybird_media_video_frame_pool_create(byte_budget: usize, max_slot_count: u32) -> *mut CppVideoFramePool;
    fn ladybird_media_video_frame_pool_release(pool: *const CppVideoFramePool);
    fn ladybird_media_video_frame_pool_set_slot_freed_callback(
        pool: *mut CppVideoFramePool,
        callback: FfiStorageFreedCallback,
    );
    fn ladybird_media_video_frame_pool_try_acquire(
        pool: *mut CppVideoFramePool,
        byte_count: usize,
        slot: *mut FfiVideoFramePoolSlot,
    ) -> bool;
    fn ladybird_media_video_frame_pool_shed_storage(pool: *mut CppVideoFramePool);
    fn ladybird_media_video_frame_pool_held_slot_count(pool: *const CppVideoFramePool) -> u32;

    fn ladybird_media_write_bgra_as_i420(
        width: i32,
        height: i32,
        pixels: *const u8,
        byte_count: usize,
        pitch: usize,
        slot: *mut u8,
        slot_size: usize,
    ) -> bool;
    fn ladybird_media_video_encoder_create(
        codec_id: CodecID,
        width: u32,
        height: u32,
        bitrate: i32,
        encoder: *mut *mut CppVideoEncoder,
    ) -> *mut CppDecoderError;
    fn ladybird_media_video_encoder_load_picture(
        encoder: *mut CppVideoEncoder,
        width: i32,
        height: i32,
        bit_depth: u8,
        subsampled_x: bool,
        subsampled_y: bool,
        planes: *const u8,
        size: usize,
    ) -> *mut CppDecoderError;
    fn ladybird_media_video_encoder_encode(
        encoder: *mut CppVideoEncoder,
        timestamp: DurationRepresentation,
        as_keyframe: bool,
        context: *mut c_void,
        receive_frame: unsafe extern "C" fn(*mut c_void, bool, ak::Span<'_, u8>),
    ) -> *mut CppDecoderError;
    fn ladybird_media_video_encoder_destroy(encoder: *mut CppVideoEncoder);
}

unsafe extern "C" fn receive_bytes(context: *mut c_void, data: *const u8, size: usize) {
    abort_on_panic(|| {
        // SAFETY: The context is the vector that was passed along with this function, and the bytes are readable.
        let (bytes, received) = unsafe { (&mut *context.cast::<Vec<u8>>(), ak::slice_from_raw_parts(data, size)) };
        bytes.extend_from_slice(received);
    });
}

// The error is null, or one that a function of the boundary returned and that nothing has consumed.
#[allow(clippy::missing_safety_doc)]
pub unsafe fn decoder_result_from_ffi(error: *mut CppDecoderError) -> DecoderErrorOr<()> {
    if error.is_null() {
        return Ok(());
    }
    let mut description = Vec::<u8>::new();
    // SAFETY: The error is one that a function of the boundary returned, and it is consumed once.
    let category = unsafe { ladybird_media_decoder_error_consume(error, (&raw mut description).cast(), receive_bytes) };
    Err(DecoderError::with_description(
        category,
        String::from_utf8_lossy(&description),
    ))
}

pub fn result_from_ffi(error: &FfiError) -> ErrorOr<()> {
    if error.code != 0 {
        return Err(Error::from_errno(error.code));
    }
    // The bytes are a string literal of a library that stays loaded for as long as the process runs.
    let string_literal = error.string_literal.as_slice();
    if string_literal.is_empty() {
        return Ok(());
    }
    Err(Error::from_string_literal(
        std::str::from_utf8(string_literal).unwrap_or("Unknown error"),
    ))
}

// Loads the FFmpeg that Ladybird is built with, which a process does before entering its sandbox and before decoding,
// encoding or converting anything through it.
#[cfg(any(test, feature = "test-support"))]
pub fn load_bundled_ffmpeg() -> ErrorOr<()> {
    // SAFETY: The function takes nothing, and may be called more than once.
    result_from_ffi(&unsafe { ladybird_media_load_bundled_ffmpeg() })
}

// The reference to a C++ VideoFrameStorage that a frame descriptor carries. Giving it back frees the pool slot.
struct VideoFrameStorageReference(*const CppVideoFrameStorage);

// SAFETY: The storage is atomically reference counted, and may be released on any thread.
unsafe impl Send for VideoFrameStorageReference {}

impl Drop for VideoFrameStorageReference {
    fn drop(&mut self) {
        // SAFETY: This is the one reference that the descriptor carried.
        unsafe { ladybird_media_video_frame_storage_release(self.0) };
    }
}

// Wraps a handle that the caller does not own as an owned one, which must therefore never be dropped.
#[cfg(unix)]
unsafe fn borrowed_shared_memory(shared_memory: isize) -> SharedMemoryHandle {
    use std::os::fd::{FromRawFd, OwnedFd, RawFd};

    // SAFETY: The caller keeps this from being dropped, so the descriptor is not closed through it.
    unsafe { OwnedFd::from_raw_fd(shared_memory as RawFd) }
}

#[cfg(windows)]
unsafe fn borrowed_shared_memory(shared_memory: isize) -> SharedMemoryHandle {
    use std::os::windows::io::{FromRawHandle, OwnedHandle, RawHandle};

    // SAFETY: The caller keeps this from being dropped, so the handle is not closed through it.
    unsafe { OwnedHandle::from_raw_handle(shared_memory as RawHandle) }
}

// Makes the storage of a Rust frame out of a reference to the C++ storage of a pool slot, which it gives back when
// the last frame that shares it is dropped. The slot's shared memory stays the C++ storage's.
unsafe fn pool_slot_storage(
    storage: *const CppVideoFrameStorage,
    shared_memory: isize,
    size: usize,
) -> Arc<VideoFrameStorage> {
    let storage_reference = VideoFrameStorageReference(storage);
    // SAFETY: The handle is never dropped, and the C++ storage keeps it open until the reference to it is released.
    let pixels = ManuallyDrop::new(VideoFramePixels::SharedMemory(AnonymousBuffer {
        shared_memory: Some((size as u64, unsafe { borrowed_shared_memory(shared_memory) })),
    }));
    // SAFETY: The C++ storage keeps the handle open until the release callback releases the reference to it.
    Arc::new(unsafe { VideoFrameStorage::new_borrowing_buffer(pixels, 0, Box::new(move || drop(storage_reference))) })
}

unsafe extern "C" fn call_storage_freed_callback(context: *mut c_void) {
    abort_on_panic(|| {
        // SAFETY: The context is the callback that was boxed in set_storage_freed_callback(), which C++ keeps alive.
        let callback = unsafe { &*context.cast::<StorageFreedCallback>() };
        callback();
    });
}

unsafe extern "C" fn destroy_storage_freed_callback(context: *mut c_void) {
    abort_on_panic(|| {
        // SAFETY: C++ calls this once, when nothing can call the callback anymore.
        drop(unsafe { Box::from_raw(context.cast::<StorageFreedCallback>()) });
    });
}

fn storage_freed_callback_to_ffi(callback: Option<StorageFreedCallback>) -> FfiStorageFreedCallback {
    match callback {
        Some(callback) => FfiStorageFreedCallback {
            context: Box::into_raw(Box::new(callback)).cast(),
            call: Some(call_storage_freed_callback),
            destroy_context: Some(destroy_storage_freed_callback),
        },
        None => FfiStorageFreedCallback {
            context: std::ptr::null_mut(),
            call: None,
            destroy_context: None,
        },
    }
}

// Another process may still have the slot mapped from an earlier frame. Access its bytes only through pointers.
pub struct AcquiredSlot {
    storage: Arc<VideoFrameStorage>,
    bytes: *mut u8,
    size: usize,
}

impl AcquiredSlot {
    pub fn storage(&self) -> &Arc<VideoFrameStorage> {
        &self.storage
    }

    pub fn into_storage(self) -> Arc<VideoFrameStorage> {
        self.storage
    }

    pub fn as_mut_ptr(&mut self) -> *mut u8 {
        self.bytes
    }

    pub fn size(&self) -> usize {
        self.size
    }

    pub fn write_bgra_as_i420(&mut self, size: IntSize, pixels: &SharedMemoryMapping, pitch: usize) -> bool {
        // SAFETY: Both mappings live through the call. C++ checks the rows and planes against their lengths.
        unsafe {
            ladybird_media_write_bgra_as_i420(
                size.width(),
                size.height(),
                pixels.as_ptr(),
                pixels.len(),
                pitch,
                self.bytes,
                self.size,
            )
        }
    }

    pub fn copy_from(&mut self, offset: usize, source: &[u8]) {
        assert!(offset.checked_add(source.len()).is_some_and(|end| end <= self.size));
        // SAFETY: The range is within the slot's mapping, which the storage keeps alive, and the source is not in it.
        unsafe { std::ptr::copy_nonoverlapping(source.as_ptr(), self.bytes.add(offset), source.len()) };
    }

    // Copies all of the mapping to the start of the slot.
    pub fn copy_from_mapping(&mut self, source: &SharedMemoryMapping) {
        assert!(source.len() <= self.size);
        // SAFETY: The source is mapped for reading for its whole length, and the slot's mapping, which the storage keeps
        // alive, holds as many bytes. These are two mappings, so the ranges do not overlap.
        unsafe { std::ptr::copy_nonoverlapping(source.as_ptr(), self.bytes, source.len()) };
    }
}

// A pool of shared-memory framebuffers, allocated on demand within a byte budget that the first slots may exceed.
pub struct VideoFramePool {
    pool: NonNull<CppVideoFramePool>,
}

// SAFETY: The C++ pool is atomically reference counted, and guards its slots with a mutex.
unsafe impl Send for VideoFramePool {}
// SAFETY: The pool guards its slots with a mutex, so it may be used from several threads at once.
unsafe impl Sync for VideoFramePool {}

impl VideoFramePool {
    pub const MIN_SLOT_COUNT: u32 = 4;
    pub const MAX_SLOT_COUNT: u32 = 8;
    pub const DEFAULT_BYTE_BUDGET: usize = 256 * 1024 * 1024;

    pub fn create() -> ErrorOr<VideoFramePool> {
        Self::create_with_byte_budget(Self::DEFAULT_BYTE_BUDGET)
    }

    pub fn create_with_byte_budget(byte_budget: usize) -> ErrorOr<VideoFramePool> {
        Self::create_with_limits(byte_budget, Self::MAX_SLOT_COUNT)
    }

    pub fn create_with_limits(byte_budget: usize, max_slot_count: u32) -> ErrorOr<VideoFramePool> {
        // SAFETY: The function returns one reference to a new pool, which this takes, or null.
        let pool = unsafe { ladybird_media_video_frame_pool_create(byte_budget, max_slot_count) };
        match NonNull::new(pool) {
            Some(pool) => Ok(VideoFramePool { pool }),
            None => Err(Error::from_errno(libc::ENOMEM)),
        }
    }

    // The callback runs on whichever thread frees a slot, without the pool's lock held, and may run concurrently
    // with itself when separate slots are freed at once.
    pub fn set_slot_freed_callback(&self, callback: Option<StorageFreedCallback>) {
        // SAFETY: `self` holds a reference to the pool until Drop, and C++ takes ownership of the context.
        unsafe {
            ladybird_media_video_frame_pool_set_slot_freed_callback(
                self.pool.as_ptr(),
                storage_freed_callback_to_ffi(callback),
            );
        }
    }

    // Gets a free slot with the requested capacity if it is available, reallocating the buffer if needed.
    pub fn try_acquire(&self, byte_count: usize) -> Option<AcquiredSlot> {
        let mut slot = MaybeUninit::<FfiVideoFramePoolSlot>::uninit();
        // SAFETY: `self` holds a reference to the pool until Drop, and the pool writes the slot if it returns true.
        let slot = unsafe {
            if !ladybird_media_video_frame_pool_try_acquire(self.pool.as_ptr(), byte_count, slot.as_mut_ptr()) {
                return None;
            }
            slot.assume_init()
        };
        Some(AcquiredSlot {
            // SAFETY: The slot carries one reference to the C++ storage, whose pixel buffer holds the handle open.
            storage: unsafe { pool_slot_storage(slot.storage, slot.shared_memory, slot.size) },
            bytes: slot.bytes,
            size: slot.size,
        })
    }

    // Marks each slot's storage for freeing when its hold count drops to zero. This marker is cleared upon the
    // next acquire.
    pub fn shed_storage(&self) {
        // SAFETY: `self` holds a reference to the pool, which only Drop gives back.
        unsafe { ladybird_media_video_frame_pool_shed_storage(self.pool.as_ptr()) };
    }

    pub fn held_slot_count(&self) -> u32 {
        // SAFETY: `self` holds a reference to the pool, which only Drop gives back.
        unsafe { ladybird_media_video_frame_pool_held_slot_count(self.pool.as_ptr()) }
    }
}

impl Drop for VideoFramePool {
    fn drop(&mut self) {
        // SAFETY: This gives back the one reference that it holds.
        unsafe { ladybird_media_video_frame_pool_release(self.pool.as_ptr()) };
    }
}

pub struct EncodedVideoFrame {
    pub is_keyframe: bool,
    pub data: Vec<u8>,
}

pub struct FFmpegVideoEncoder {
    encoder: NonNull<CppVideoEncoder>,
    size: IntSize,
}

impl FFmpegVideoEncoder {
    pub fn create(codec_id: CodecID, size: IntSize, bitrate: i32) -> DecoderErrorOr<Self> {
        let mut encoder = std::ptr::null_mut();
        // SAFETY: On success C++ writes a new encoder which this wrapper owns.
        unsafe {
            decoder_result_from_ffi(ladybird_media_video_encoder_create(
                codec_id,
                size.width() as u32,
                size.height() as u32,
                bitrate,
                &raw mut encoder,
            ))?;
        }
        Ok(Self {
            encoder: NonNull::new(encoder).unwrap(),
            size,
        })
    }

    pub fn size(&self) -> IntSize {
        self.size
    }

    pub fn load_picture(
        &mut self,
        size: IntSize,
        bit_depth: u8,
        subsampling: Subsampling,
        planes: &SharedMemoryMapping,
    ) -> DecoderErrorOr<()> {
        // SAFETY: C++ checks the layout against the length and only copies from the mapping during this call.
        unsafe {
            decoder_result_from_ffi(ladybird_media_video_encoder_load_picture(
                self.encoder.as_ptr(),
                size.width(),
                size.height(),
                bit_depth,
                subsampling.x(),
                subsampling.y(),
                planes.as_ptr(),
                planes.len(),
            ))
        }
    }

    pub fn encode_loaded_picture(
        &mut self,
        timestamp: Duration,
        as_keyframe: bool,
    ) -> DecoderErrorOr<Option<EncodedVideoFrame>> {
        unsafe extern "C" fn receive_frame(context: *mut c_void, is_keyframe: bool, data: ak::Span<'_, u8>) {
            abort_on_panic(|| {
                // SAFETY: The caller lends its output to this callback for the call.
                let frame = unsafe { &mut *context.cast::<Option<EncodedVideoFrame>>() };
                *frame = Some(EncodedVideoFrame {
                    is_keyframe,
                    data: data.as_slice().to_vec(),
                });
            });
        }

        let mut frame: Option<EncodedVideoFrame> = None;
        // SAFETY: The encoder is exclusively borrowed and calls receive_frame before returning, if at all.
        unsafe {
            decoder_result_from_ffi(ladybird_media_video_encoder_encode(
                self.encoder.as_ptr(),
                timestamp.to_shared_memory_representation(),
                as_keyframe,
                (&raw mut frame).cast(),
                receive_frame,
            ))?;
        }
        Ok(frame)
    }
}

impl Drop for FFmpegVideoEncoder {
    fn drop(&mut self) {
        // SAFETY: This wrapper is the sole owner of the encoder.
        unsafe { ladybird_media_video_encoder_destroy(self.encoder.as_ptr()) };
    }
}

#[cfg(all(test, cpp_media_libraries, feature = "platform-decoders"))]
pub(crate) mod tests;
