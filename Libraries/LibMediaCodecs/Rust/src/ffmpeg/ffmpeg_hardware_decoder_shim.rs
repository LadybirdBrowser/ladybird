/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::ffmpeg::ffmpeg_decoder_shim::{FFmpegPacket, FFmpegStatus};
use libmedia_rust::codec_id::CodecID;
use libmedia_rust::color::coding_independent_code_points::{
    CodingIndependentCodePoints, color_primaries_from_code_point, matrix_coefficients_from_code_point,
    transfer_characteristics_from_code_point, video_full_range_flag_from_code_point,
};
use libmedia_rust::decoder_error::{DecoderError, DecoderErrorCategory, DecoderErrorOr};
#[cfg(target_os = "linux")]
use libmedia_rust::video_surface::LinuxDmaBufHandle;
use std::ffi::c_void;
use std::mem::offset_of;
use std::ptr::NonNull;

// The structures and functions of LibMediaCodecs/FFmpeg/FFmpegHardwareDecoderShim.h.

#[repr(C)]
struct CppFFmpegHardwareDecoderBackend {
    opaque: [u8; 0],
}

#[repr(C)]
struct CppFFmpegHardwareDecoderSession {
    opaque: [u8; 0],
}

#[repr(C)]
struct CppFFmpegHardwareFrame {
    opaque: [u8; 0],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum FFmpegHardwareAcceleration {
    D3D12VA,
    VAAPI,
    Vulkan,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum FFmpegHardwareLibrary {
    Bundled,
    System,
}

#[repr(C)]
struct FfiHardwareResult {
    status: FFmpegStatus,
    category: DecoderErrorCategory,
    error_code: i32,
    description: *mut u8,
    description_length: usize,
}

#[repr(C)]
struct FfiHardwareDecodingFrame {
    frame: *mut CppFFmpegHardwareFrame,
    color_primaries: u8,
    transfer_characteristics: u8,
    matrix_coefficients: u8,
    video_full_range_flag: u8,
    completion_value: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct FfiDmaBufPlane {
    object_index: u32,
    offset: u32,
    pitch: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum FFmpegHardwareSurfaceKind {
    Direct3D12Texture,
    DmaBuf,
}

#[repr(C)]
struct FfiHardwareSurface {
    kind: FFmpegHardwareSurfaceKind,
    texture: *mut c_void,
    id: u64,
    width: i32,
    height: i32,
    modifier: u64,
    drm_format: u32,
    object_count: u32,
    objects: [i32; 4],
    plane_count: u32,
    planes: [FfiDmaBufPlane; 4],
}

impl FfiHardwareSurface {
    fn empty() -> Self {
        Self {
            kind: FFmpegHardwareSurfaceKind::Direct3D12Texture,
            texture: std::ptr::null_mut(),
            id: 0,
            width: 0,
            height: 0,
            modifier: 0,
            drm_format: 0,
            object_count: 0,
            objects: [-1; 4],
            plane_count: 0,
            planes: [FfiDmaBufPlane::default(); 4],
        }
    }
}

#[repr(C)]
struct FfiHardwareCompletedFrame {
    surface_key: u64,
    width: u32,
    height: u32,
    bit_depth: u8,
    copy: *mut CppFFmpegHardwareFrame,
    copy_surface: FfiHardwareSurface,
}

const _: () = assert!(size_of::<FfiHardwareResult>() == 24);
const _: () = assert!(offset_of!(FfiHardwareResult, error_code) == 4);
const _: () = assert!(offset_of!(FfiHardwareResult, description) == 8);
const _: () = assert!(offset_of!(FfiHardwareResult, description_length) == 16);
const _: () = assert!(size_of::<FfiHardwareDecodingFrame>() == 24);
const _: () = assert!(offset_of!(FfiHardwareDecodingFrame, color_primaries) == 8);
const _: () = assert!(offset_of!(FfiHardwareDecodingFrame, video_full_range_flag) == 11);
const _: () = assert!(offset_of!(FfiHardwareDecodingFrame, completion_value) == 16);
const _: () = assert!(size_of::<FfiHardwareCompletedFrame>() == 152);
const _: () = assert!(offset_of!(FfiHardwareCompletedFrame, width) == 8);
const _: () = assert!(offset_of!(FfiHardwareCompletedFrame, height) == 12);
const _: () = assert!(offset_of!(FfiHardwareCompletedFrame, bit_depth) == 16);
const _: () = assert!(offset_of!(FfiHardwareCompletedFrame, copy) == 24);
const _: () = assert!(offset_of!(FfiHardwareCompletedFrame, copy_surface) == 32);
const _: () = assert!(size_of::<FfiHardwareSurface>() == 120);
const _: () = assert!(offset_of!(FfiHardwareSurface, texture) == 8);
const _: () = assert!(offset_of!(FfiHardwareSurface, id) == 16);
const _: () = assert!(offset_of!(FfiHardwareSurface, width) == 24);
const _: () = assert!(offset_of!(FfiHardwareSurface, modifier) == 32);
const _: () = assert!(offset_of!(FfiHardwareSurface, drm_format) == 40);
const _: () = assert!(offset_of!(FfiHardwareSurface, objects) == 48);
const _: () = assert!(offset_of!(FfiHardwareSurface, plane_count) == 64);
const _: () = assert!(offset_of!(FfiHardwareSurface, planes) == 68);

unsafe extern "C" {
    fn ladybird_media_ffmpeg_hardware_backend(
        acceleration: FFmpegHardwareAcceleration,
        library: FFmpegHardwareLibrary,
    ) -> *const CppFFmpegHardwareDecoderBackend;
    fn ladybird_media_ffmpeg_hardware_backend_has_decoder(
        backend: *const CppFFmpegHardwareDecoderBackend,
        codec_id: CodecID,
    ) -> bool;
    fn ladybird_media_ffmpeg_hardware_backend_library_is_bundled(
        backend: *const CppFFmpegHardwareDecoderBackend,
    ) -> bool;
    fn ladybird_media_ffmpeg_hardware_backend_library_version(backend: *const CppFFmpegHardwareDecoderBackend) -> u32;

    fn ladybird_media_ffmpeg_hardware_result_release(result: *mut FfiHardwareResult);

    fn ladybird_media_ffmpeg_hardware_session_create(
        backend: *const CppFFmpegHardwareDecoderBackend,
        codec_id: CodecID,
        configuration: ak::Span<'_, u8>,
        session: *mut *mut CppFFmpegHardwareDecoderSession,
    ) -> FfiHardwareResult;
    fn ladybird_media_ffmpeg_hardware_session_destroy(session: *mut CppFFmpegHardwareDecoderSession);
    fn ladybird_media_ffmpeg_hardware_session_maximum_frames_decoding(
        session: *const CppFFmpegHardwareDecoderSession,
    ) -> usize;

    fn ladybird_media_ffmpeg_hardware_session_send_packet(
        session: *mut CppFFmpegHardwareDecoderSession,
        packet: *const FFmpegPacket,
    ) -> FfiHardwareResult;
    fn ladybird_media_ffmpeg_hardware_session_send_end_of_stream(
        session: *mut CppFFmpegHardwareDecoderSession,
    ) -> FfiHardwareResult;
    fn ladybird_media_ffmpeg_hardware_session_receive_frame(
        session: *mut CppFFmpegHardwareDecoderSession,
        presentation_timestamp: *mut i64,
    ) -> FfiHardwareResult;
    fn ladybird_media_ffmpeg_hardware_session_discard_received_frame(session: *mut CppFFmpegHardwareDecoderSession);
    fn ladybird_media_ffmpeg_hardware_session_take_received_frame(
        session: *mut CppFFmpegHardwareDecoderSession,
        decoding_frame: *mut FfiHardwareDecodingFrame,
    ) -> FfiHardwareResult;
    fn ladybird_media_ffmpeg_hardware_session_codec_context_must_be_replaced(
        session: *const CppFFmpegHardwareDecoderSession,
    ) -> bool;
    fn ladybird_media_ffmpeg_hardware_session_pixel_format_error(
        session: *const CppFFmpegHardwareDecoderSession,
    ) -> FfiHardwareResult;
    fn ladybird_media_ffmpeg_hardware_session_create_replacement_codec_context(
        session: *mut CppFFmpegHardwareDecoderSession,
        configuration: ak::Span<'_, u8>,
    ) -> FfiHardwareResult;
    fn ladybird_media_ffmpeg_hardware_session_replace_codec_context(session: *mut CppFFmpegHardwareDecoderSession);
    fn ladybird_media_ffmpeg_hardware_session_flush(session: *mut CppFFmpegHardwareDecoderSession);

    fn ladybird_media_ffmpeg_hardware_session_complete_frame(
        session: *mut CppFFmpegHardwareDecoderSession,
        frame: *mut CppFFmpegHardwareFrame,
        completion_value: u64,
        completed_frame: *mut FfiHardwareCompletedFrame,
    ) -> FfiHardwareResult;
    fn ladybird_media_ffmpeg_hardware_session_use_frames_context_of(
        session: *mut CppFFmpegHardwareDecoderSession,
        frame: *const CppFFmpegHardwareFrame,
        frames_context_changed: *mut bool,
    ) -> FfiHardwareResult;
    fn ladybird_media_ffmpeg_hardware_session_export_frame(
        session: *mut CppFFmpegHardwareDecoderSession,
        frame: *const CppFFmpegHardwareFrame,
        surface: *mut FfiHardwareSurface,
    ) -> FfiHardwareResult;

    fn ladybird_media_ffmpeg_hardware_frame_release(frame: *mut CppFFmpegHardwareFrame);
}

// The result of a call through the shim. A failure's description is freed when this is dropped.
pub struct FFmpegHardwareResult(FfiHardwareResult);

impl Drop for FFmpegHardwareResult {
    fn drop(&mut self) {
        if self.0.description.is_null() {
            return;
        }
        // SAFETY: The description was allocated by the shim for this result, which nothing else frees.
        unsafe { ladybird_media_ffmpeg_hardware_result_release(&raw mut self.0) };
    }
}

impl FFmpegHardwareResult {
    pub fn status(&self) -> FFmpegStatus {
        self.0.status
    }

    pub fn error_code(&self) -> i32 {
        self.0.error_code
    }

    // The error of a result whose status is Failed.
    pub fn to_decoder_error(&self) -> DecoderError {
        assert!(self.status() == FFmpegStatus::Failed);
        let mut description: &[u8] = &[];
        if !self.0.description.is_null() {
            // SAFETY: The description holds this many bytes until this result is dropped.
            description = unsafe { ak::slice_from_raw_parts(self.0.description, self.0.description_length) };
        }
        DecoderError::with_description(self.0.category, String::from_utf8_lossy(description))
    }

    // Fails with the error of a result whose status is not Success.
    pub fn into_decoder_error_or(self) -> DecoderErrorOr<()> {
        if self.status() == FFmpegStatus::Success {
            return Ok(());
        }
        Err(self.to_decoder_error())
    }
}

pub enum FFmpegHardwareSurface {
    // An ID3D12Resource, which lives as long as the frame it was exported from.
    #[cfg(windows)]
    Direct3D12Texture(*mut c_void),
    #[cfg(target_os = "linux")]
    DmaBuf { id: u64, dma_buf: LinuxDmaBufHandle },
}

// Takes over the file descriptors of a DmaBuf.
fn surface_from_ffi(surface: &FfiHardwareSurface) -> FFmpegHardwareSurface {
    match surface.kind {
        #[cfg(windows)]
        FFmpegHardwareSurfaceKind::Direct3D12Texture => FFmpegHardwareSurface::Direct3D12Texture(surface.texture),
        #[cfg(not(windows))]
        FFmpegHardwareSurfaceKind::Direct3D12Texture => unreachable!(),
        #[cfg(target_os = "linux")]
        FFmpegHardwareSurfaceKind::DmaBuf => FFmpegHardwareSurface::DmaBuf {
            id: surface.id,
            dma_buf: dma_buf_from_ffi(surface),
        },
        #[cfg(not(target_os = "linux"))]
        FFmpegHardwareSurfaceKind::DmaBuf => unreachable!(),
    }
}

#[cfg(target_os = "linux")]
fn dma_buf_from_ffi(surface: &FfiHardwareSurface) -> LinuxDmaBufHandle {
    use libipc_rust::wire::File;
    use libmedia_rust::video_surface::LinuxDmaBufPlane;
    use std::os::fd::{FromRawFd, OwnedFd};

    let object_count = surface.object_count as usize;
    let plane_count = surface.plane_count as usize;
    assert!(object_count <= surface.objects.len());
    assert!(plane_count <= surface.planes.len());
    let mut dma_buf = LinuxDmaBufHandle {
        size: libmedia_rust::gfx::IntSize::new(surface.width, surface.height),
        drm_format: surface.drm_format,
        modifier: surface.modifier,
        ..LinuxDmaBufHandle::default()
    };
    for &object in &surface.objects[..object_count] {
        // SAFETY: The shim hands each descriptor of the surface over to this, and nothing else closes it.
        dma_buf.objects.push(File(unsafe { OwnedFd::from_raw_fd(object) }));
    }
    for plane in &surface.planes[..plane_count] {
        dma_buf.planes.push(LinuxDmaBufPlane {
            object_index: plane.object_index,
            offset: plane.offset,
            pitch: plane.pitch,
        });
    }
    dma_buf
}

// The part of an acceleration that reaches into FFmpeg's structs, for one library, which stays loaded for as long as
// the process runs.
#[derive(Clone, Copy)]
pub struct FFmpegHardwareDecoderBackend(NonNull<CppFFmpegHardwareDecoderBackend>);

// SAFETY: A backend is never changed once it is made, and may be used from any thread.
unsafe impl Send for FFmpegHardwareDecoderBackend {}
// SAFETY: As above.
unsafe impl Sync for FFmpegHardwareDecoderBackend {}

impl FFmpegHardwareDecoderBackend {
    pub fn for_library(
        acceleration: FFmpegHardwareAcceleration,
        library: FFmpegHardwareLibrary,
    ) -> Option<FFmpegHardwareDecoderBackend> {
        // SAFETY: The function returns null or a backend that lives as long as the process.
        NonNull::new(unsafe { ladybird_media_ffmpeg_hardware_backend(acceleration, library) }.cast_mut())
            .map(FFmpegHardwareDecoderBackend)
    }

    pub fn has_decoder(self, codec_id: CodecID) -> bool {
        // SAFETY: Backends only come from for_library(), which returns ones that live as long as the process.
        unsafe { ladybird_media_ffmpeg_hardware_backend_has_decoder(self.0.as_ptr(), codec_id) }
    }

    pub fn library_is_bundled(self) -> bool {
        // SAFETY: Backends only come from for_library(), which returns ones that live as long as the process.
        unsafe { ladybird_media_ffmpeg_hardware_backend_library_is_bundled(self.0.as_ptr()) }
    }

    pub fn library_version(self) -> u32 {
        // SAFETY: Backends only come from for_library(), which returns ones that live as long as the process.
        unsafe { ladybird_media_ffmpeg_hardware_backend_library_version(self.0.as_ptr()) }
    }
}

// A frame that FFmpeg decoded, kept out of FFmpeg's pool until this is dropped, on any thread.
pub struct FFmpegHardwareFrame(NonNull<CppFFmpegHardwareFrame>);

// SAFETY: A frame may be released from any thread, and is only read by the shim.
unsafe impl Send for FFmpegHardwareFrame {}
// SAFETY: As above.
unsafe impl Sync for FFmpegHardwareFrame {}

impl Drop for FFmpegHardwareFrame {
    fn drop(&mut self) {
        // SAFETY: This owns the frame.
        unsafe { ladybird_media_ffmpeg_hardware_frame_release(self.0.as_ptr()) };
    }
}

pub struct FFmpegHardwareCopiedFrame {
    pub frame: FFmpegHardwareFrame,
    pub surface: FFmpegHardwareSurface,
}

pub struct FFmpegHardwareCompletedFrame {
    // Names the surface that the frame was decoded into, among those of the frame's frames context.
    pub surface_key: u64,
    pub width: u32,
    pub height: u32,
    pub bit_depth: u8,
    // Set when the frame was copied into an image that goes out in its place. The frame itself is then no longer
    // needed.
    pub copy: Option<FFmpegHardwareCopiedFrame>,
}

pub struct FFmpegHardwareDecodingFrame {
    pub frame: FFmpegHardwareFrame,
    pub cicp: CodingIndependentCodePoints,
    pub completion_value: u64,
}

// A codec context that decodes through an acceleration, with the packet that it is sent and the frame that it is
// received into.
pub struct FFmpegHardwareDecoderSession {
    session: NonNull<CppFFmpegHardwareDecoderSession>,
}

// SAFETY: A session is not bound to the thread that created it, and is only called through &mut self.
unsafe impl Send for FFmpegHardwareDecoderSession {}

impl Drop for FFmpegHardwareDecoderSession {
    fn drop(&mut self) {
        // SAFETY: This owns the session.
        unsafe { ladybird_media_ffmpeg_hardware_session_destroy(self.session.as_ptr()) };
    }
}

impl FFmpegHardwareDecoderSession {
    pub fn create(
        backend: FFmpegHardwareDecoderBackend,
        codec_id: CodecID,
        configuration: &[u8],
    ) -> DecoderErrorOr<FFmpegHardwareDecoderSession> {
        let mut session = std::ptr::null_mut();
        // SAFETY: Backends live as long as the process, the configuration outlives the call, and the session is set.
        let result = FFmpegHardwareResult(unsafe {
            ladybird_media_ffmpeg_hardware_session_create(
                backend.0.as_ptr(),
                codec_id,
                ak::Span::new(configuration),
                &raw mut session,
            )
        });
        result.into_decoder_error_or()?;
        Ok(FFmpegHardwareDecoderSession {
            session: NonNull::new(session).unwrap(),
        })
    }

    pub fn maximum_frames_decoding(&self) -> usize {
        // SAFETY: `self` owns the session, which only Drop destroys.
        unsafe { ladybird_media_ffmpeg_hardware_session_maximum_frames_decoding(self.session.as_ptr()) }
    }

    pub fn send_packet(&mut self, packet: &FFmpegPacket<'_>) -> FFmpegHardwareResult {
        // SAFETY: `self` owns the session, which only Drop destroys, and the packet's bytes outlive the call.
        FFmpegHardwareResult(unsafe {
            ladybird_media_ffmpeg_hardware_session_send_packet(self.session.as_ptr(), packet)
        })
    }

    pub fn send_end_of_stream(&mut self) -> FFmpegHardwareResult {
        // SAFETY: `self` owns the session, which only Drop destroys.
        FFmpegHardwareResult(unsafe {
            ladybird_media_ffmpeg_hardware_session_send_end_of_stream(self.session.as_ptr())
        })
    }

    // A frame that is received is held until it is discarded or taken.
    pub fn receive_frame(&mut self, presentation_timestamp: &mut i64) -> FFmpegHardwareResult {
        // SAFETY: `self` owns the session until Drop, and the function writes the timestamp of a frame it receives.
        FFmpegHardwareResult(unsafe {
            ladybird_media_ffmpeg_hardware_session_receive_frame(self.session.as_ptr(), presentation_timestamp)
        })
    }

    pub fn discard_received_frame(&mut self) {
        // SAFETY: `self` owns the session, which only Drop destroys.
        unsafe { ladybird_media_ffmpeg_hardware_session_discard_received_frame(self.session.as_ptr()) };
    }

    pub fn take_received_frame(&mut self) -> DecoderErrorOr<FFmpegHardwareDecodingFrame> {
        let mut decoding_frame = FfiHardwareDecodingFrame {
            frame: std::ptr::null_mut(),
            color_primaries: 0,
            transfer_characteristics: 0,
            matrix_coefficients: 0,
            video_full_range_flag: 0,
            completion_value: 0,
        };
        // SAFETY: `self` owns the session until Drop, and the function writes the frame it takes if it succeeds.
        let result = FFmpegHardwareResult(unsafe {
            ladybird_media_ffmpeg_hardware_session_take_received_frame(self.session.as_ptr(), &raw mut decoding_frame)
        });
        result.into_decoder_error_or()?;
        Ok(FFmpegHardwareDecodingFrame {
            frame: FFmpegHardwareFrame(NonNull::new(decoding_frame.frame).unwrap()),
            cicp: CodingIndependentCodePoints::new(
                color_primaries_from_code_point(decoding_frame.color_primaries.into()),
                transfer_characteristics_from_code_point(decoding_frame.transfer_characteristics.into()),
                matrix_coefficients_from_code_point(decoding_frame.matrix_coefficients.into()),
                video_full_range_flag_from_code_point(decoding_frame.video_full_range_flag.into()),
            ),
            completion_value: decoding_frame.completion_value,
        })
    }

    pub fn codec_context_must_be_replaced(&self) -> bool {
        // SAFETY: `self` owns the session, which only Drop destroys.
        unsafe { ladybird_media_ffmpeg_hardware_session_codec_context_must_be_replaced(self.session.as_ptr()) }
    }

    pub fn pixel_format_error(&self) -> Option<DecoderError> {
        // SAFETY: `self` owns the session, which only Drop destroys.
        let result = FFmpegHardwareResult(unsafe {
            ladybird_media_ffmpeg_hardware_session_pixel_format_error(self.session.as_ptr())
        });
        result.into_decoder_error_or().err()
    }

    pub fn create_replacement_codec_context(&mut self, configuration: &[u8]) -> DecoderErrorOr<()> {
        // SAFETY: `self` owns the session until Drop, and the configuration is only read during the call.
        FFmpegHardwareResult(unsafe {
            ladybird_media_ffmpeg_hardware_session_create_replacement_codec_context(
                self.session.as_ptr(),
                ak::Span::new(configuration),
            )
        })
        .into_decoder_error_or()
    }

    // Every frame that the current codec context decoded must have finished decoding.
    pub fn replace_codec_context(&mut self) {
        // SAFETY: `self` owns the session, which only Drop destroys.
        unsafe { ladybird_media_ffmpeg_hardware_session_replace_codec_context(self.session.as_ptr()) };
    }

    pub fn flush(&mut self) {
        // SAFETY: `self` owns the session, which only Drop destroys.
        unsafe { ladybird_media_ffmpeg_hardware_session_flush(self.session.as_ptr()) };
    }

    // The face of the session for the thread that completes its frames, which must stop using it before the session is
    // dropped.
    #[allow(clippy::missing_safety_doc)]
    pub unsafe fn completion_side(&self) -> FFmpegHardwareCompletionSide {
        FFmpegHardwareCompletionSide { session: self.session }
    }
}

pub struct FFmpegHardwareCompletionSide {
    session: NonNull<CppFFmpegHardwareDecoderSession>,
}

// SAFETY: The shim lets one thread besides the caller's complete, track and export frames, and only it holds this.
unsafe impl Send for FFmpegHardwareCompletionSide {}

impl FFmpegHardwareCompletionSide {
    pub fn complete_frame(
        &mut self,
        frame: &FFmpegHardwareFrame,
        completion_value: u64,
    ) -> DecoderErrorOr<FFmpegHardwareCompletedFrame> {
        let mut completed_frame = FfiHardwareCompletedFrame {
            surface_key: 0,
            width: 0,
            height: 0,
            bit_depth: 0,
            copy: std::ptr::null_mut(),
            copy_surface: FfiHardwareSurface::empty(),
        };
        // SAFETY: The decoder's Drop stops this thread before the session goes, and `frame` owns the frame.
        let result = FFmpegHardwareResult(unsafe {
            ladybird_media_ffmpeg_hardware_session_complete_frame(
                self.session.as_ptr(),
                frame.0.as_ptr(),
                completion_value,
                &raw mut completed_frame,
            )
        });
        result.into_decoder_error_or()?;
        let copy = NonNull::new(completed_frame.copy).map(|copy| FFmpegHardwareCopiedFrame {
            frame: FFmpegHardwareFrame(copy),
            surface: surface_from_ffi(&completed_frame.copy_surface),
        });
        Ok(FFmpegHardwareCompletedFrame {
            surface_key: completed_frame.surface_key,
            width: completed_frame.width,
            height: completed_frame.height,
            bit_depth: completed_frame.bit_depth,
            copy,
        })
    }

    pub fn use_frames_context_of(
        &mut self,
        frame: &FFmpegHardwareFrame,
        frames_context_changed: &mut bool,
    ) -> DecoderErrorOr<()> {
        // SAFETY: The decoder's Drop stops this thread before the session goes, and `frame` owns the frame.
        FFmpegHardwareResult(unsafe {
            ladybird_media_ffmpeg_hardware_session_use_frames_context_of(
                self.session.as_ptr(),
                frame.0.as_ptr(),
                frames_context_changed,
            )
        })
        .into_decoder_error_or()
    }

    pub fn export_frame(&mut self, frame: &FFmpegHardwareFrame) -> DecoderErrorOr<FFmpegHardwareSurface> {
        let mut surface = FfiHardwareSurface::empty();
        // SAFETY: The decoder's Drop stops this thread before the session goes, and `frame` owns the frame.
        let result = FFmpegHardwareResult(unsafe {
            ladybird_media_ffmpeg_hardware_session_export_frame(
                self.session.as_ptr(),
                frame.0.as_ptr(),
                &raw mut surface,
            )
        });
        result.into_decoder_error_or()?;
        Ok(surface_from_ffi(&surface))
    }
}
