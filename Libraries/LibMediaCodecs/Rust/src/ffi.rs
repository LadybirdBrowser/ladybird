/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::rust_panic::abort_on_panic;
use ak::error::{Error, ErrorOr};
use ak::shared_memory_value::{DurationRepresentation, SharedMemoryCodec};
use core::ffi::c_void;
use libcore_rust::anonymous_buffer::{AnonymousBuffer, SharedMemoryHandle};
use libmedia_rust::codec_id::CodecID;
use libmedia_rust::coded_frame::CodedFrame;
use libmedia_rust::decoder_error::{DecoderError, DecoderErrorCategory, DecoderErrorOr};
use libmedia_rust::video_bitstream_metadata::{FfiBitstreamMetadata, VideoBitstreamMetadata};
use libmedia_rust::video_decoder::StorageFreedCallback;
use libmedia_rust::video_frame::VideoFramePixels;
use libmedia_rust::video_frame_pool::VideoFrameStorage;
use std::mem::{ManuallyDrop, MaybeUninit, offset_of};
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
pub struct FfiCodedFrame<'a> {
    presentation_timestamp: DurationRepresentation,
    decode_timestamp: DurationRepresentation,
    duration: DurationRepresentation,
    leading_discard: DurationRepresentation,
    trailing_discard: DurationRepresentation,
    data: ak::Span<'a, u8>,
    new_codec_configuration: ak::Span<'a, u8>,
    alpha_data: ak::Span<'a, u8>,
    maximum_scene_luminance: f32,
    codec_id: CodecID,
    flags: u8,
    has_new_codec_configuration: bool,
    bitstream_metadata: FfiBitstreamMetadata,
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
const _: () = assert!(size_of::<FfiCodedFrame>() == 192);
const _: () = assert!(offset_of!(FfiCodedFrame, data) == 80);
const _: () = assert!(offset_of!(FfiCodedFrame, maximum_scene_luminance) == 128);
const _: () = assert!(offset_of!(FfiCodedFrame, has_new_codec_configuration) == 134);
const _: () = assert!(offset_of!(FfiCodedFrame, bitstream_metadata) == 136);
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

unsafe extern "C" {
    #[cfg(any(test, feature = "test-support"))]
    fn ladybird_media_load_bundled_ffmpeg() -> FfiError;

    fn ladybird_media_decoder_error_consume(
        error: *mut CppDecoderError,
        context: *mut c_void,
        receive_description: ReceiveBytes,
    ) -> u8;

    fn ladybird_media_video_frame_storage_release(storage: *const CppVideoFrameStorage);

    fn ladybird_media_video_frame_pool_create(byte_budget: usize) -> *mut CppVideoFramePool;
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

}

unsafe extern "C" fn receive_bytes(context: *mut c_void, data: *const u8, size: usize) {
    abort_on_panic(|| {
        // SAFETY: The context is the vector that was passed along with this function, and the bytes are readable.
        let (bytes, received) = unsafe { (&mut *context.cast::<Vec<u8>>(), ak::slice_from_raw_parts(data, size)) };
        bytes.extend_from_slice(received);
    });
}

pub(crate) fn decoder_error_category_from_ffi(category: u8) -> DecoderErrorCategory {
    match category {
        0 => DecoderErrorCategory::Aborted,
        1 => DecoderErrorCategory::PermanentlyUnavailable,
        2 => DecoderErrorCategory::Unknown,
        3 => DecoderErrorCategory::IO,
        4 => DecoderErrorCategory::NeedsMoreInput,
        5 => DecoderErrorCategory::TryAgain,
        6 => DecoderErrorCategory::EndOfStream,
        7 => DecoderErrorCategory::Memory,
        8 => DecoderErrorCategory::Corrupted,
        9 => DecoderErrorCategory::Invalid,
        10 => DecoderErrorCategory::NotImplemented,
        11 => DecoderErrorCategory::UnrecognizedFormat,
        12 => DecoderErrorCategory::NeedsResubmission,
        _ => unreachable!(),
    }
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
        decoder_error_category_from_ffi(category),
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

pub fn coded_frame_to_ffi(coded_frame: &CodedFrame) -> FfiCodedFrame<'_> {
    FfiCodedFrame {
        presentation_timestamp: coded_frame.presentation_timestamp().to_shared_memory_representation(),
        decode_timestamp: coded_frame.decode_timestamp().to_shared_memory_representation(),
        duration: coded_frame.duration().to_shared_memory_representation(),
        leading_discard: coded_frame.leading_discard().to_shared_memory_representation(),
        trailing_discard: coded_frame.trailing_discard().to_shared_memory_representation(),
        data: ak::Span::new(coded_frame.data()),
        new_codec_configuration: coded_frame
            .new_codec_configuration()
            .map_or_else(ak::Span::default, ak::Span::new),
        alpha_data: coded_frame.alpha_data().map_or_else(ak::Span::default, ak::Span::new),
        maximum_scene_luminance: coded_frame.maximum_scene_luminance().unwrap_or(0.0),
        codec_id: coded_frame.codec_id(),
        flags: coded_frame.flags().to_underlying(),
        has_new_codec_configuration: coded_frame.new_codec_configuration().is_some(),
        bitstream_metadata: FfiBitstreamMetadata::from_bitstream_metadata(&VideoBitstreamMetadata::default()),
    }
}

impl FfiCodedFrame<'_> {
    pub fn set_bitstream_metadata(&mut self, metadata: &VideoBitstreamMetadata) {
        self.bitstream_metadata = FfiBitstreamMetadata::from_bitstream_metadata(metadata);
    }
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

// A slot of a VideoFramePool. Another process may still have the slot's memory mapped from an earlier frame, so the
// bytes are only reached through a pointer and by copying.
pub struct AcquiredSlot {
    pub storage: Arc<VideoFrameStorage>,
    bytes: *mut u8,
    size: usize,
}

impl AcquiredSlot {
    pub fn as_mut_ptr(&mut self) -> *mut u8 {
        self.bytes
    }

    pub fn size(&self) -> usize {
        self.size
    }

    pub fn copy_from(&mut self, offset: usize, source: &[u8]) {
        assert!(offset.checked_add(source.len()).is_some_and(|end| end <= self.size));
        // SAFETY: The range is within the slot's mapping, which the storage keeps alive, and the source is not in it.
        unsafe { std::ptr::copy_nonoverlapping(source.as_ptr(), self.bytes.add(offset), source.len()) };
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
        // SAFETY: The function returns one reference to a new pool, which this takes, or null.
        let pool = unsafe { ladybird_media_video_frame_pool_create(byte_budget) };
        match NonNull::new(pool) {
            Some(pool) => Ok(VideoFramePool { pool }),
            None => Err(Error::from_errno(libc::ENOMEM)),
        }
    }

    // The callback runs on whichever thread frees a slot, without the pool's lock held, and may run concurrently
    // with itself when separate slots are freed at once.
    pub fn set_slot_freed_callback(&self, callback: Option<StorageFreedCallback>) {
        // SAFETY: The pool is alive, and C++ takes ownership of the context.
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
        // SAFETY: The pool is alive, and writes the slot if it returns true.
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
        // SAFETY: The pool is alive.
        unsafe { ladybird_media_video_frame_pool_shed_storage(self.pool.as_ptr()) };
    }
}

impl Drop for VideoFramePool {
    fn drop(&mut self) {
        // SAFETY: This gives back the one reference that it holds.
        unsafe { ladybird_media_video_frame_pool_release(self.pool.as_ptr()) };
    }
}

#[cfg(all(test, cpp_media_libraries, feature = "platform-decoders"))]
pub(crate) mod tests;
