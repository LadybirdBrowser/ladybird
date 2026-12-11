/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::rust_panic::abort_on_panic;
use crate::video_bitstream_analysis::VideoBitstreamAnalysis;
use ak::error::{Error, ErrorOr};
use ak::shared_memory_value::{DurationRepresentation, SharedMemoryCodec};
use ak::time::Duration;
use core::ffi::c_void;
use libaudio_rust::sample_specification::SampleSpecification;
use libcore_rust::anonymous_buffer::{AnonymousBuffer, SharedMemoryHandle};
use libipc_rust::wire::Encoder;
use libmedia_rust::audio_block::AudioBlock;
use libmedia_rust::audio_decoder::AudioDecoder;
use libmedia_rust::audio_decoder_registry::AudioDecoderRegistrationObject;
use libmedia_rust::codec_id::CodecID;
use libmedia_rust::codec_parameters::ParsedCodec;
use libmedia_rust::coded_frame::CodedFrame;
use libmedia_rust::color::color_metadata::{ColorMetadata, FfiColorMetadata};
use libmedia_rust::decoder_capabilities::{CodecQuery, DecoderCapabilities};
use libmedia_rust::decoder_error::{DecoderError, DecoderErrorCategory, DecoderErrorOr};
use libmedia_rust::gfx::{AlphaType, Size};
use libmedia_rust::subsampling::Subsampling;
use libmedia_rust::video_bitstream_metadata::{FfiBitstreamMetadata, VideoBitstreamMetadata};
use libmedia_rust::video_decoder::{
    DecodeCompletedCallback, DecodeCompletion, DecodeIntent, StorageFreedCallback, VideoDecoder,
};
use libmedia_rust::video_decoder_registry::{VideoDecoderRegistration, VideoDecoderRegistrationObject};
use libmedia_rust::video_frame::{VideoFrame, VideoFramePixels};
use libmedia_rust::video_frame_pool::VideoFrameStorage;
use libmedia_rust::video_surface::VideoSurface;
use std::mem::{ManuallyDrop, MaybeUninit, offset_of};
use std::ptr::NonNull;
use std::sync::Arc;

// The structures and functions of LibMediaCodecs/DecoderFFI.h, and the registrations of
// LibMediaCodecs/DecoderRegistrationsFFI.h.

type ReceiveBytes = unsafe extern "C" fn(context: *mut c_void, data: *const u8, size: usize);

#[repr(C)]
pub struct FfiError {
    code: i32,
    string_literal: ak::Span<'static, u8>,
}

#[repr(C)]
#[derive(Default)]
struct FfiDecoderCapabilities {
    smooth: bool,
    power_efficient: bool,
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
struct FfiVideoFrame {
    timestamp: DurationRepresentation,
    duration: DurationRepresentation,
    width: u32,
    height: u32,
    color_metadata: FfiColorMetadata,
    bit_depth: u8,
    subsampling_x: bool,
    subsampling_y: bool,
    has_alpha_type: bool,
    alpha_type: u8,
    shared_memory: isize,
    pixels: *const u8,
    pixels_size: usize,
    storage: *const CppVideoFrameStorage,
    has_surface: bool,
    surface: FfiVideoSurface,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct FfiDmaBufPlane {
    object_index: u32,
    offset: u32,
    pitch: u32,
}

#[repr(C)]
struct FfiVideoSurface {
    id: u64,
    io_surface: *mut c_void,
    shared_texture_handle: isize,
    width: i32,
    height: i32,
    modifier: u64,
    drm_format: u32,
    object_count: u32,
    objects: [i32; 4],
    plane_count: u32,
    planes: [FfiDmaBufPlane; 4],
    bit_depth: u8,
}

#[repr(C)]
struct FfiStorageFreedCallback {
    context: *mut c_void,
    call: Option<unsafe extern "C" fn(context: *mut c_void)>,
    destroy_context: Option<unsafe extern "C" fn(context: *mut c_void)>,
}

#[repr(C)]
struct FfiDecodeCompletedCallback {
    context: *mut c_void,
    call: Option<unsafe extern "C" fn(context: *mut c_void, completion: u8)>,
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
const _: () = assert!(size_of::<FfiVideoSurface>() == 120);
const _: () = assert!(offset_of!(FfiVideoSurface, width) == 24);
const _: () = assert!(offset_of!(FfiVideoSurface, objects) == 48);
const _: () = assert!(offset_of!(FfiVideoSurface, planes) == 68);
const _: () = assert!(offset_of!(FfiVideoSurface, bit_depth) == 116);
const _: () = assert!(size_of::<FfiVideoFrame>() == 264);
const _: () = assert!(offset_of!(FfiVideoFrame, color_metadata) == 40);
const _: () = assert!(offset_of!(FfiVideoFrame, bit_depth) == 96);
const _: () = assert!(offset_of!(FfiVideoFrame, shared_memory) == 104);
const _: () = assert!(offset_of!(FfiVideoFrame, storage) == 128);
const _: () = assert!(offset_of!(FfiVideoFrame, surface) == 144);
const _: () = assert!(size_of::<FfiVideoFramePoolSlot>() == 32);
const _: () = assert!(size_of::<CppVideoDecoderRegistration>() == 16);
const _: () = assert!(size_of::<CppAudioDecoderRegistration>() == 16);

#[repr(C)]
pub struct CppDecoderError {
    opaque: [u8; 0],
}

// A registration of LibMediaCodecs is two pointers to functions that only C++ calls.
#[repr(C)]
pub struct CppVideoDecoderRegistration {
    function_pointers: [usize; 2],
}

#[repr(C)]
pub struct CppAudioDecoderRegistration {
    function_pointers: [usize; 2],
}

#[repr(C)]
struct CppVideoDecoder {
    opaque: [u8; 0],
}

#[repr(C)]
struct CppAudioDecoder {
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

    fn ladybird_media_video_decoder_registration_capabilities(
        registration: *const CppVideoDecoderRegistration,
        encoded_codec: ak::Span<'_, u8>,
        capabilities: *mut FfiDecoderCapabilities,
    ) -> bool;
    fn ladybird_media_video_decoder_registration_create(
        registration: *const CppVideoDecoderRegistration,
        codec_id: CodecID,
        codec_initialization_data: ak::Span<'_, u8>,
        decoder: *mut *mut CppVideoDecoder,
    ) -> *mut CppDecoderError;

    fn ladybird_media_video_decoder_destroy(decoder: *mut CppVideoDecoder);
    fn ladybird_media_video_decoder_restricts_to_base_layer(decoder: *const CppVideoDecoder) -> bool;
    fn ladybird_media_video_decoder_set_storage_freed_callback(
        decoder: *mut CppVideoDecoder,
        callback: FfiStorageFreedCallback,
    );
    fn ladybird_media_video_decoder_set_decode_completed_callback(
        decoder: *mut CppVideoDecoder,
        callback: FfiDecodeCompletedCallback,
    );
    fn ladybird_media_video_decoder_has_any_decode_in_progress(decoder: *const CppVideoDecoder) -> bool;
    fn ladybird_media_video_decoder_receive_coded_data(
        decoder: *mut CppVideoDecoder,
        coded_frame: *const FfiCodedFrame,
        intent: DecodeIntent,
    ) -> *mut CppDecoderError;
    fn ladybird_media_video_decoder_signal_end_of_stream(decoder: *mut CppVideoDecoder);
    fn ladybird_media_video_decoder_take_next_output(
        decoder: *mut CppVideoDecoder,
        container_color_metadata: *const FfiColorMetadata,
        has_target: bool,
        target: DurationRepresentation,
        frame: *mut FfiVideoFrame,
    ) -> *mut CppDecoderError;
    fn ladybird_media_video_decoder_flush(decoder: *mut CppVideoDecoder);
    fn ladybird_media_video_decoder_name(
        decoder: *const CppVideoDecoder,
        context: *mut c_void,
        receive_name: ReceiveBytes,
    );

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

    fn ladybird_media_audio_decoder_registration_capabilities(
        registration: *const CppAudioDecoderRegistration,
        encoded_codec: ak::Span<'_, u8>,
        capabilities: *mut FfiDecoderCapabilities,
    ) -> bool;
    fn ladybird_media_audio_decoder_registration_create(
        registration: *const CppAudioDecoderRegistration,
        codec_id: CodecID,
        sample_specification: *const SampleSpecification,
        codec_initialization_data: ak::Span<'_, u8>,
        decoder: *mut *mut CppAudioDecoder,
    ) -> *mut CppDecoderError;

    fn ladybird_media_audio_decoder_destroy(decoder: *mut CppAudioDecoder);
    fn ladybird_media_audio_decoder_receive_coded_data(
        decoder: *mut CppAudioDecoder,
        coded_frame: *const FfiCodedFrame,
    ) -> *mut CppDecoderError;
    fn ladybird_media_audio_decoder_signal_end_of_stream(decoder: *mut CppAudioDecoder);
    fn ladybird_media_audio_decoder_write_next_block(
        decoder: *mut CppAudioDecoder,
        block: *mut AudioBlock,
    ) -> *mut CppDecoderError;
    fn ladybird_media_audio_decoder_flush(decoder: *mut CppAudioDecoder);
    fn ladybird_media_audio_decoder_name(
        decoder: *const CppAudioDecoder,
        context: *mut c_void,
        receive_name: ReceiveBytes,
    );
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

// The decoders refuse code points that H.273 reserves. The parsers keep them, so those cross as unspecified.
fn encode_codec(codec: &ParsedCodec) -> Vec<u8> {
    use libmedia_rust::color::coding_independent_code_points::CodingIndependentCodePoints;

    let without_reserved_code_points = |cicp: CodingIndependentCodePoints| {
        let mut specified_values = CodingIndependentCodePoints::default();
        specified_values.adopt_specified_values(cicp);
        specified_values
    };

    let mut codec = *codec;
    if codec.codec_id() == CodecID::AV1
        && let Some(parameters) = codec.av1_parameters()
    {
        let mut parameters = *parameters;
        parameters.optional_fields.cicp = without_reserved_code_points(parameters.optional_fields.cicp);
        codec = ParsedCodec::from_av1(parameters);
    } else if codec.codec_id() == CodecID::VP9
        && let Some(parameters) = codec.vp9_parameters()
    {
        let mut parameters = *parameters;
        parameters.color_parameters.cicp = without_reserved_code_points(parameters.color_parameters.cicp);
        codec = ParsedCodec::from_vp9(parameters);
    }

    let mut encoder = Encoder::new();
    encoder.encode(&codec).unwrap();
    encoder.finish().0
}

fn capabilities_from_ffi(has_capabilities: bool, capabilities: &FfiDecoderCapabilities) -> Option<DecoderCapabilities> {
    has_capabilities.then_some(DecoderCapabilities {
        smooth: capabilities.smooth,
        power_efficient: capabilities.power_efficient,
    })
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

// Makes a Rust surface that holds its own references to a surface that C++ lends.
#[cfg(target_os = "macos")]
fn video_surface_from_ffi(surface: &FfiVideoSurface) -> ErrorOr<VideoSurface> {
    // SAFETY: The C++ storage keeps the IOSurface alive while it lends it, and the handle retains it.
    let io_surface = unsafe { libmedia_rust::video_surface::IOSurfaceHandle::from_ref(surface.io_surface) };
    VideoSurface::create(io_surface)
}

#[cfg(target_os = "linux")]
fn video_surface_from_ffi(surface: &FfiVideoSurface) -> ErrorOr<VideoSurface> {
    use libipc_rust::wire::File;
    use libmedia_rust::video_surface::{LinuxDmaBufHandle, LinuxDmaBufPlane};
    use std::os::fd::BorrowedFd;

    let object_count = (surface.object_count as usize).min(LinuxDmaBufHandle::MAXIMUM_PLANE_COUNT);
    let plane_count = (surface.plane_count as usize).min(LinuxDmaBufHandle::MAXIMUM_PLANE_COUNT);
    let mut dma_buf = LinuxDmaBufHandle {
        size: libmedia_rust::gfx::IntSize::new(surface.width, surface.height),
        drm_format: surface.drm_format,
        modifier: surface.modifier,
        ..LinuxDmaBufHandle::default()
    };
    for object in &surface.objects[..object_count] {
        // SAFETY: The C++ storage keeps the descriptor open while it lends it, which is longer than this call.
        let object = unsafe { BorrowedFd::borrow_raw(*object) };
        dma_buf.objects.push(File(object.try_clone_to_owned()?));
    }
    for plane in &surface.planes[..plane_count] {
        dma_buf.planes.push(LinuxDmaBufPlane {
            object_index: plane.object_index,
            offset: plane.offset,
            pitch: plane.pitch,
        });
    }
    VideoSurface::create_from_dma_buf(surface.id, dma_buf)
}

#[cfg(windows)]
fn video_surface_from_ffi(surface: &FfiVideoSurface) -> ErrorOr<VideoSurface> {
    use libipc_rust::wire::File;
    use std::os::windows::io::{BorrowedHandle, RawHandle};

    // SAFETY: The C++ storage keeps the handle open while it lends it, which is longer than this call.
    let handle = unsafe { BorrowedHandle::borrow_raw(surface.shared_texture_handle as RawHandle) };
    VideoSurface::create_from_shared_texture(
        surface.id,
        File(handle.try_clone_to_owned()?.into()),
        libmedia_rust::gfx::IntSize::new(surface.width, surface.height),
        surface.bit_depth,
    )
}

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
fn video_surface_from_ffi(_: &FfiVideoSurface) -> ErrorOr<VideoSurface> {
    Err(Error::from_string_literal("This platform has no video surfaces"))
}

// Makes the storage of a Rust frame out of a reference to the C++ storage of a surface, which it gives back when the
// last frame that shares it is dropped.
fn surface_storage(
    storage: *const CppVideoFrameStorage,
    surface: &FfiVideoSurface,
) -> DecoderErrorOr<Arc<VideoFrameStorage>> {
    let storage_reference = VideoFrameStorageReference(storage);
    let surface = video_surface_from_ffi(surface).map_err(|error| {
        DecoderError::format(
            DecoderErrorCategory::Memory,
            format_args!("Could not hold a decoded surface: {error}"),
        )
    })?;
    Ok(Arc::new(VideoFrameStorage::new(
        VideoFramePixels::Surface(Arc::new(surface)),
        0,
        Some(Box::new(move || drop(storage_reference))),
    )))
}

fn video_frame_from_ffi(ffi_frame: &FfiVideoFrame) -> DecoderErrorOr<Arc<VideoFrame>> {
    let storage = if ffi_frame.has_surface {
        surface_storage(ffi_frame.storage, &ffi_frame.surface)?
    } else {
        // SAFETY: The decoder gave the frame one reference to the C++ storage, whose pixel buffer holds the handle open.
        unsafe { pool_slot_storage(ffi_frame.storage, ffi_frame.shared_memory, ffi_frame.pixels_size) }
    };

    let alpha_type = match (ffi_frame.has_alpha_type, ffi_frame.alpha_type) {
        (false, _) => None,
        (true, 0) => Some(AlphaType::Premultiplied),
        (true, 1) => Some(AlphaType::Unpremultiplied),
        _ => unreachable!(),
    };
    Ok(Arc::new(VideoFrame::new(
        Duration::from_shared_memory_representation(ffi_frame.timestamp).unwrap(),
        Duration::from_shared_memory_representation(ffi_frame.duration).unwrap(),
        Size::new(ffi_frame.width, ffi_frame.height),
        ffi_frame.bit_depth,
        Subsampling::new(ffi_frame.subsampling_x, ffi_frame.subsampling_y),
        ffi_frame.color_metadata.to_color_metadata(),
        storage,
        alpha_type,
    )))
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

unsafe extern "C" fn call_decode_completed_callback(context: *mut c_void, completion: u8) {
    abort_on_panic(|| {
        // SAFETY: The context is the callback that was boxed in set_decode_completed_callback(), which C++ keeps alive.
        let callback = unsafe { &*context.cast::<DecodeCompletedCallback>() };
        callback(match completion {
            0 => DecodeCompletion::ProducedOutput,
            1 => DecodeCompletion::ProducedNothing,
            _ => unreachable!(),
        });
    });
}

unsafe extern "C" fn destroy_decode_completed_callback(context: *mut c_void) {
    abort_on_panic(|| {
        // SAFETY: C++ calls this once, when nothing can call the callback anymore.
        drop(unsafe { Box::from_raw(context.cast::<DecodeCompletedCallback>()) });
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

fn name_from_ffi(give_name: impl FnOnce(*mut c_void, ReceiveBytes)) -> String {
    let mut name = Vec::<u8>::new();
    give_name((&raw mut name).cast(), receive_bytes);
    String::from_utf8_lossy(&name).into_owned()
}

struct CppVideoDecoderHandle {
    decoder: NonNull<CppVideoDecoder>,
    bitstream_analysis: VideoBitstreamAnalysis,
}

// SAFETY: A C++ decoder is not bound to a thread, and only its thread-safe methods are called without &mut self.
unsafe impl Send for CppVideoDecoderHandle {}

impl Drop for CppVideoDecoderHandle {
    fn drop(&mut self) {
        // SAFETY: The handle owns the decoder.
        unsafe { ladybird_media_video_decoder_destroy(self.decoder.as_ptr()) };
    }
}

impl VideoDecoder for CppVideoDecoderHandle {
    fn set_storage_freed_callback(&mut self, callback: Option<StorageFreedCallback>) {
        // SAFETY: The decoder is alive, and C++ takes ownership of the context.
        unsafe {
            ladybird_media_video_decoder_set_storage_freed_callback(
                self.decoder.as_ptr(),
                storage_freed_callback_to_ffi(callback),
            );
        }
    }

    fn set_decode_completed_callback(&mut self, callback: Option<DecodeCompletedCallback>) {
        let callback = match callback {
            Some(callback) => FfiDecodeCompletedCallback {
                context: Box::into_raw(Box::new(callback)).cast(),
                call: Some(call_decode_completed_callback),
                destroy_context: Some(destroy_decode_completed_callback),
            },
            None => FfiDecodeCompletedCallback {
                context: std::ptr::null_mut(),
                call: None,
                destroy_context: None,
            },
        };
        // SAFETY: The decoder is alive, and C++ takes ownership of the context.
        unsafe { ladybird_media_video_decoder_set_decode_completed_callback(self.decoder.as_ptr(), callback) };
    }

    fn has_any_decode_in_progress(&self) -> bool {
        // SAFETY: The decoder is alive.
        unsafe { ladybird_media_video_decoder_has_any_decode_in_progress(self.decoder.as_ptr()) }
    }

    fn restricts_to_base_layer(&self) -> bool {
        self.bitstream_analysis.restricts_to_base_layer()
    }

    fn receive_coded_data(&mut self, coded_frame: &CodedFrame, intent: DecodeIntent) -> DecoderErrorOr<()> {
        let analyzed_frame = self.bitstream_analysis.analyze(coded_frame)?;
        let frame_to_send = analyzed_frame.restricted_frame.as_ref().unwrap_or(coded_frame);
        self.receive_analyzed_coded_data(frame_to_send, &analyzed_frame.bitstream_metadata, intent)
    }

    fn receive_analyzed_coded_data(
        &mut self,
        coded_frame: &CodedFrame,
        bitstream_metadata: &VideoBitstreamMetadata,
        intent: DecodeIntent,
    ) -> DecoderErrorOr<()> {
        let mut ffi_frame = coded_frame_to_ffi(coded_frame);
        ffi_frame.set_bitstream_metadata(bitstream_metadata);
        // SAFETY: The decoder is alive, and the coded frame outlives the call.
        unsafe {
            decoder_result_from_ffi(ladybird_media_video_decoder_receive_coded_data(
                self.decoder.as_ptr(),
                &raw const ffi_frame,
                intent,
            ))
        }
    }

    fn signal_end_of_stream(&mut self) {
        // SAFETY: The decoder is alive.
        unsafe { ladybird_media_video_decoder_signal_end_of_stream(self.decoder.as_ptr()) };
    }

    fn take_next_output(
        &mut self,
        container_color_metadata: &ColorMetadata,
        target: Option<Duration>,
    ) -> DecoderErrorOr<Arc<VideoFrame>> {
        let container_color_metadata = FfiColorMetadata::from_color_metadata(container_color_metadata);
        let mut ffi_frame = MaybeUninit::<FfiVideoFrame>::uninit();
        // SAFETY: The decoder is alive, and writes the frame unless it returns an error.
        unsafe {
            decoder_result_from_ffi(ladybird_media_video_decoder_take_next_output(
                self.decoder.as_ptr(),
                &raw const container_color_metadata,
                target.is_some(),
                target.unwrap_or_default().to_shared_memory_representation(),
                ffi_frame.as_mut_ptr(),
            ))
        }?;
        // SAFETY: The decoder returned no error, so it wrote the frame.
        video_frame_from_ffi(&unsafe { ffi_frame.assume_init() })
    }

    fn flush(&mut self) {
        self.bitstream_analysis.forget_stream();
        // SAFETY: The decoder is alive.
        unsafe { ladybird_media_video_decoder_flush(self.decoder.as_ptr()) };
    }

    fn name(&self) -> String {
        // SAFETY: The decoder is alive, and gives its name to the function before it returns.
        name_from_ffi(|context, receive_name| unsafe {
            ladybird_media_video_decoder_name(self.decoder.as_ptr(), context, receive_name);
        })
    }
}

struct CppAudioDecoderHandle {
    decoder: NonNull<CppAudioDecoder>,
}

// SAFETY: A C++ decoder is not bound to the thread that created it, and it is only called through &mut self.
unsafe impl Send for CppAudioDecoderHandle {}

impl Drop for CppAudioDecoderHandle {
    fn drop(&mut self) {
        // SAFETY: The handle owns the decoder.
        unsafe { ladybird_media_audio_decoder_destroy(self.decoder.as_ptr()) };
    }
}

impl AudioDecoder for CppAudioDecoderHandle {
    fn receive_coded_data(&mut self, coded_frame: &CodedFrame) -> DecoderErrorOr<()> {
        let ffi_frame = coded_frame_to_ffi(coded_frame);
        // SAFETY: The decoder is alive, and the coded frame outlives the call.
        unsafe {
            decoder_result_from_ffi(ladybird_media_audio_decoder_receive_coded_data(
                self.decoder.as_ptr(),
                &raw const ffi_frame,
            ))
        }
    }

    fn signal_end_of_stream(&mut self) {
        // SAFETY: The decoder is alive.
        unsafe { ladybird_media_audio_decoder_signal_end_of_stream(self.decoder.as_ptr()) };
    }

    fn write_next_block(&mut self, block: &mut AudioBlock) -> DecoderErrorOr<()> {
        // SAFETY: The decoder is alive, and the block has the layout of the C++ AudioBlock.
        unsafe {
            decoder_result_from_ffi(ladybird_media_audio_decoder_write_next_block(
                self.decoder.as_ptr(),
                &raw mut *block,
            ))
        }
    }

    fn flush(&mut self) {
        // SAFETY: The decoder is alive.
        unsafe { ladybird_media_audio_decoder_flush(self.decoder.as_ptr()) };
    }

    fn name(&self) -> String {
        // SAFETY: The decoder is alive, and gives its name to the function before it returns.
        name_from_ffi(|context, receive_name| unsafe {
            ladybird_media_audio_decoder_name(self.decoder.as_ptr(), context, receive_name);
        })
    }
}

impl VideoDecoderRegistrationObject for CppVideoDecoderRegistration {
    fn capabilities(&self, codec: &CodecQuery<'_>) -> Option<DecoderCapabilities> {
        let encoded_codec = codec.encoded_codec(encode_codec);
        let mut capabilities = FfiDecoderCapabilities::default();
        // SAFETY: The registration lives as long as the process, and the codec is one that Rust encoded.
        let has_capabilities = unsafe {
            ladybird_media_video_decoder_registration_capabilities(
                self,
                ak::Span::new(encoded_codec),
                &raw mut capabilities,
            )
        };
        capabilities_from_ffi(has_capabilities, &capabilities)
    }

    fn create(&self, codec_id: CodecID, codec_initialization_data: &[u8]) -> DecoderErrorOr<Box<dyn VideoDecoder>> {
        let mut decoder = std::ptr::null_mut();
        // SAFETY: The registration lives as long as the process, and the function sets the decoder unless it fails.
        unsafe {
            decoder_result_from_ffi(ladybird_media_video_decoder_registration_create(
                self,
                codec_id,
                ak::Span::new(codec_initialization_data),
                &raw mut decoder,
            ))
        }?;
        let decoder = NonNull::new(decoder).unwrap();
        // SAFETY: The decoder is alive.
        let restricts_to_base_layer = unsafe { ladybird_media_video_decoder_restricts_to_base_layer(decoder.as_ptr()) };
        let bitstream_analysis =
            match VideoBitstreamAnalysis::new(codec_id, codec_initialization_data, restricts_to_base_layer) {
                Ok(bitstream_analysis) => bitstream_analysis,
                Err(error) => {
                    // SAFETY: Nothing else holds the decoder.
                    unsafe { ladybird_media_video_decoder_destroy(decoder.as_ptr()) };
                    return Err(error);
                }
            };
        Ok(Box::new(CppVideoDecoderHandle {
            decoder,
            bitstream_analysis,
        }))
    }
}

pub fn video_decoder_registrations(
    set: ak::Span<'static, CppVideoDecoderRegistration>,
) -> Vec<VideoDecoderRegistration> {
    let mut registrations = Vec::new();
    for registration in set.as_slice() {
        registrations.push(VideoDecoderRegistration::Object(registration));
    }
    registrations
}

impl AudioDecoderRegistrationObject for CppAudioDecoderRegistration {
    fn capabilities(&self, codec: &CodecQuery<'_>) -> Option<DecoderCapabilities> {
        let encoded_codec = codec.encoded_codec(encode_codec);
        let mut capabilities = FfiDecoderCapabilities::default();
        // SAFETY: The registration lives as long as the process, and the codec is one that Rust encoded.
        let has_capabilities = unsafe {
            ladybird_media_audio_decoder_registration_capabilities(
                self,
                ak::Span::new(encoded_codec),
                &raw mut capabilities,
            )
        };
        capabilities_from_ffi(has_capabilities, &capabilities)
    }

    fn create(
        &self,
        codec_id: CodecID,
        sample_specification: &SampleSpecification,
        codec_initialization_data: &[u8],
    ) -> DecoderErrorOr<Box<dyn AudioDecoder>> {
        let mut decoder = std::ptr::null_mut();
        // SAFETY: The registration lives as long as the process, and the function sets the decoder unless it fails.
        unsafe {
            decoder_result_from_ffi(ladybird_media_audio_decoder_registration_create(
                self,
                codec_id,
                &raw const *sample_specification,
                ak::Span::new(codec_initialization_data),
                &raw mut decoder,
            ))
        }?;
        Ok(Box::new(CppAudioDecoderHandle {
            decoder: NonNull::new(decoder).unwrap(),
        }))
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

#[cfg(all(test, cpp_media_libraries))]
pub(crate) mod tests;
