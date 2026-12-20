/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#![allow(non_upper_case_globals)]

pub use libmedia_rust::core_foundation::*;
use std::ffi::{c_char, c_int, c_void};

// The functions and constants of CoreMedia, CoreVideo, VideoToolbox and libdispatch that the VideoToolbox decoder calls
// on top of those that libmedia_rust declares. Only what is called is declared.

pub type CMVideoCodecType = u32;
pub type CMBlockBufferRef = *mut c_void;
pub type CMFormatDescriptionRef = *const c_void;
pub type CVImageBufferRef = *mut c_void;
pub type VTDecompressionSessionRef = *mut c_void;
pub type VTSessionRef = *mut c_void;
pub type VTDecodeFrameFlags = u32;
pub type VTDecodeInfoFlags = u32;
pub type DispatchQueue = *mut c_void;

pub const NO_ERR: OSStatus = 0;
// kVTInvalidSessionErr and kVTVideoDecoderMalfunctionErr of VTErrors.h.
pub const VT_INVALID_SESSION_ERR: OSStatus = -12903;
pub const VT_VIDEO_DECODER_MALFUNCTION_ERR: OSStatus = -12911;

const fn four_character_code(code: &[u8; 4]) -> u32 {
    u32::from_be_bytes(*code)
}

// kCMVideoCodecType_* of CMFormatDescription.h.
pub const CM_VIDEO_CODEC_TYPE_VP9: CMVideoCodecType = four_character_code(b"vp09");
pub const CM_VIDEO_CODEC_TYPE_AV1: CMVideoCodecType = four_character_code(b"av01");
pub const CM_VIDEO_CODEC_TYPE_H264: CMVideoCodecType = four_character_code(b"avc1");
pub const CM_VIDEO_CODEC_TYPE_HEVC: CMVideoCodecType = four_character_code(b"hvc1");

// kCMBlockBufferCustomBlockSourceVersion of CMBlockBuffer.h.
pub const CM_BLOCK_BUFFER_CUSTOM_BLOCK_SOURCE_VERSION: u32 = 0;

// kVTDecodeFrame_EnableAsynchronousDecompression and kVTDecodeFrame_DoNotOutputFrame of VTDecompressionProperties.h.
pub const VT_DECODE_FRAME_ENABLE_ASYNCHRONOUS_DECOMPRESSION: VTDecodeFrameFlags = 1 << 0;
pub const VT_DECODE_FRAME_DO_NOT_OUTPUT_FRAME: VTDecodeFrameFlags = 1 << 1;

// QOS_CLASS_UTILITY of qos.h.
pub const QOS_CLASS_UTILITY: isize = 0x11;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CMVideoDimensions {
    pub width: i32,
    pub height: i32,
}

// CMBlockBuffer.h packs its structures to 4 bytes.
#[repr(C, packed(4))]
pub struct CMBlockBufferCustomBlockSource {
    pub version: u32,
    pub allocate_block: Option<unsafe extern "C" fn(reference: *mut c_void, size_in_bytes: usize) -> *mut c_void>,
    pub free_block:
        Option<unsafe extern "C" fn(reference: *mut c_void, memory_block: *mut c_void, size_in_bytes: usize)>,
    pub reference: *mut c_void,
}

const _: () = assert!(size_of::<CMBlockBufferCustomBlockSource>() == 28);
const _: () = assert!(std::mem::offset_of!(CMBlockBufferCustomBlockSource, reference) == 20);

pub type VTDecompressionOutputCallback = unsafe extern "C" fn(
    decompression_output_reference: *mut c_void,
    source_frame_reference: *mut c_void,
    status: OSStatus,
    info_flags: VTDecodeInfoFlags,
    image_buffer: CVImageBufferRef,
    presentation_time_stamp: CMTime,
    presentation_duration: CMTime,
);

#[repr(C)]
pub struct VTDecompressionOutputCallbackRecord {
    pub decompression_output_callback: Option<VTDecompressionOutputCallback>,
    pub decompression_output_reference: *mut c_void,
}

#[link(name = "CoreMedia", kind = "framework")]
unsafe extern "C" {
    pub static kCMFormatDescriptionExtension_FullRangeVideo: CFStringRef;
    pub static kCMFormatDescriptionExtension_ColorPrimaries: CFStringRef;
    pub static kCMFormatDescriptionExtension_TransferFunction: CFStringRef;
    pub static kCMFormatDescriptionExtension_YCbCrMatrix: CFStringRef;
    pub static kCMFormatDescriptionExtension_ContainsAlphaChannel: CFStringRef;
    pub static kCMFormatDescriptionExtension_SampleDescriptionExtensionAtoms: CFStringRef;

    pub fn CMTimeMake(value: i64, timescale: i32) -> CMTime;
    pub fn CMFormatDescriptionGetExtension(description: CMFormatDescriptionRef, key: CFStringRef) -> CFTypeRef;
    pub fn CMFormatDescriptionEqual(description: CMFormatDescriptionRef, other: CMFormatDescriptionRef) -> u8;
    pub fn CMVideoFormatDescriptionGetDimensions(description: CMVideoFormatDescriptionRef) -> CMVideoDimensions;
    pub fn CMVideoFormatDescriptionCreateFromH264ParameterSets(
        allocator: *const c_void,
        parameter_set_count: usize,
        parameter_set_pointers: *const *const u8,
        parameter_set_sizes: *const usize,
        nal_unit_header_length: c_int,
        format_description: *mut CMVideoFormatDescriptionRef,
    ) -> OSStatus;
    pub fn CMVideoFormatDescriptionCreateFromHEVCParameterSets(
        allocator: *const c_void,
        parameter_set_count: usize,
        parameter_set_pointers: *const *const u8,
        parameter_set_sizes: *const usize,
        nal_unit_header_length: c_int,
        extensions: CFDictionaryRef,
        format_description: *mut CMVideoFormatDescriptionRef,
    ) -> OSStatus;
    pub fn CMVideoFormatDescriptionCreate(
        allocator: *const c_void,
        codec_type: CMVideoCodecType,
        width: i32,
        height: i32,
        extensions: CFDictionaryRef,
        format_description: *mut CMVideoFormatDescriptionRef,
    ) -> OSStatus;
    pub fn CMBlockBufferCreateWithMemoryBlock(
        allocator: *const c_void,
        memory_block: *mut c_void,
        block_length: usize,
        block_allocator: *const c_void,
        custom_block_source: *const CMBlockBufferCustomBlockSource,
        offset_to_data: usize,
        data_length: usize,
        flags: u32,
        block_buffer: *mut CMBlockBufferRef,
    ) -> OSStatus;
    pub fn CMSampleBufferCreate(
        allocator: *const c_void,
        data_buffer: CMBlockBufferRef,
        data_ready: u8,
        make_data_ready_callback: *const c_void,
        make_data_ready_reference: *mut c_void,
        format_description: CMFormatDescriptionRef,
        sample_count: isize,
        sample_timing_entry_count: isize,
        sample_timing_array: *const CMSampleTimingInfo,
        sample_size_entry_count: isize,
        sample_size_array: *const usize,
        sample_buffer: *mut CMSampleBufferRef,
    ) -> OSStatus;
}

#[link(name = "CoreVideo", kind = "framework")]
unsafe extern "C" {
    pub static kCVPixelBufferPixelFormatTypeKey: CFStringRef;
    pub static kCVPixelBufferIOSurfacePropertiesKey: CFStringRef;

    pub fn CVPixelBufferRetain(pixel_buffer: CVPixelBufferRef) -> CVPixelBufferRef;
    pub fn CVPixelBufferRelease(pixel_buffer: CVPixelBufferRef);
    pub fn CVPixelBufferGetIOSurface(pixel_buffer: CVPixelBufferRef) -> IOSurfaceRef;
    pub fn CVPixelBufferGetPixelFormatType(pixel_buffer: CVPixelBufferRef) -> u32;
    pub fn CVPixelBufferGetWidth(pixel_buffer: CVPixelBufferRef) -> usize;
    pub fn CVPixelBufferGetHeight(pixel_buffer: CVPixelBufferRef) -> usize;
    pub fn CVColorPrimariesGetIntegerCodePointForString(color_primaries_string: CFStringRef) -> c_int;
    pub fn CVTransferFunctionGetIntegerCodePointForString(transfer_function_string: CFStringRef) -> c_int;
    pub fn CVYCbCrMatrixGetIntegerCodePointForString(y_cb_cr_matrix_string: CFStringRef) -> c_int;
}

#[link(name = "VideoToolbox", kind = "framework")]
unsafe extern "C" {
    pub static kVTVideoDecoderSpecification_RequireHardwareAcceleratedVideoDecoder: CFStringRef;
    pub static kVTVideoDecoderSpecification_EnableHardwareAcceleratedVideoDecoder: CFStringRef;
    pub static kVTDecompressionPropertyKey_UsingHardwareAcceleratedVideoDecoder: CFStringRef;

    pub fn VTRegisterSupplementalVideoDecoderIfAvailable(codec_type: CMVideoCodecType);
    pub fn VTDecompressionSessionCreate(
        allocator: *const c_void,
        video_format_description: CMVideoFormatDescriptionRef,
        video_decoder_specification: CFDictionaryRef,
        destination_image_buffer_attributes: CFDictionaryRef,
        output_callback: *const VTDecompressionOutputCallbackRecord,
        decompression_session: *mut VTDecompressionSessionRef,
    ) -> OSStatus;
    pub fn VTDecompressionSessionDecodeFrame(
        session: VTDecompressionSessionRef,
        sample_buffer: CMSampleBufferRef,
        decode_flags: VTDecodeFrameFlags,
        source_frame_reference: *mut c_void,
        info_flags: *mut VTDecodeInfoFlags,
    ) -> OSStatus;
    pub fn VTDecompressionSessionWaitForAsynchronousFrames(session: VTDecompressionSessionRef) -> OSStatus;
    pub fn VTDecompressionSessionInvalidate(session: VTDecompressionSessionRef);
    pub fn VTSessionCopyProperty(
        session: VTSessionRef,
        property_key: CFStringRef,
        allocator: *const c_void,
        property_value_out: *mut c_void,
    ) -> OSStatus;
}

unsafe extern "C" {
    pub fn dispatch_get_global_queue(identifier: isize, flags: usize) -> DispatchQueue;
    pub fn dispatch_async_f(
        queue: DispatchQueue,
        context: *mut c_void,
        work: unsafe extern "C" fn(context: *mut c_void),
    );
    pub fn sysctlbyname(
        name: *const c_char,
        old_value: *mut c_void,
        old_length: *mut usize,
        new_value: *mut c_void,
        new_length: usize,
    ) -> c_int;
}
