/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::ffi::decoder_error_category_from_ffi;
use libaudio_rust::channel_map::ChannelMap;
use libmedia_rust::codec_id::CodecID;
use libmedia_rust::color::coding_independent_code_points::{
    CodingIndependentCodePoints, color_primaries_from_code_point, matrix_coefficients_from_code_point,
    transfer_characteristics_from_code_point, video_full_range_flag_from_code_point,
};
use libmedia_rust::decoder_error::DecoderError;
use std::mem::{MaybeUninit, offset_of};
use std::ptr::NonNull;

// The structures and functions of LibMediaCodecs/FFmpeg/FFmpegDecoderShim.h.

#[repr(C)]
struct CppFFmpegFunctions {
    opaque: [u8; 0],
}

#[repr(C)]
struct CppFFmpegDecoderSession {
    opaque: [u8; 0],
}

#[cfg(all(test, target_os = "linux"))]
#[repr(C)]
struct CppSystemFFmpeg {
    opaque: [u8; 0],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FFmpegStatus {
    Success,
    TryAgain,
    EndOfFile,
    InvalidArgument,
    OutOfMemory,
    OtherError,
    DecoderNotFound,
    CodecContextAllocationFailed,
    CodecOpenFailed,
    Failed,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct FFmpegResult {
    status: u8,
    category: u8,
    error_code: i32,
    message: ak::Span<'static, u8>,
}

impl FFmpegResult {
    pub fn status(&self) -> FFmpegStatus {
        match self.status {
            0 => FFmpegStatus::Success,
            1 => FFmpegStatus::TryAgain,
            2 => FFmpegStatus::EndOfFile,
            3 => FFmpegStatus::InvalidArgument,
            4 => FFmpegStatus::OutOfMemory,
            5 => FFmpegStatus::OtherError,
            6 => FFmpegStatus::DecoderNotFound,
            7 => FFmpegStatus::CodecContextAllocationFailed,
            8 => FFmpegStatus::CodecOpenFailed,
            9 => FFmpegStatus::Failed,
            _ => unreachable!(),
        }
    }

    pub fn error_code(&self) -> i32 {
        self.error_code
    }

    // The error of a result whose status is Failed.
    pub fn to_decoder_error(self) -> DecoderError {
        assert!(self.status() == FFmpegStatus::Failed);
        DecoderError::with_description(
            decoder_error_category_from_ffi(self.category),
            String::from_utf8_lossy(self.message.as_slice()),
        )
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct FFmpegDecoderOptions<'a> {
    pub thread_count: u32,
    pub decodes_with_low_delay: bool,
    pub limits_pixel_count: bool,
    pub max_pixel_count: i64,
    pub sets_sample_rate: bool,
    pub sample_rate: u32,
    pub channel_map: Option<&'a ChannelMap>,
}

#[repr(C)]
pub struct FFmpegPacket<'a> {
    pub data: ak::Span<'a, u8>,
    pub presentation_timestamp: i64,
    pub has_decode_timestamp: bool,
    pub decode_timestamp: i64,
    pub new_extradata: ak::Span<'a, u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FFmpegPixelFormat {
    Unsupported,
    YUV420P,
    YUV422P,
    YUV444P,
    YUVJ420P,
    YUVJ422P,
    YUVJ444P,
    GBRP,
    GRAY8,
    YUVA420P,
    YUVA422P,
    YUVA444P,
    YUV420P10,
    YUV422P10,
    YUV444P10,
    GBRP10,
    GRAY10,
    YUVA420P10,
    YUVA422P10,
    YUVA444P10,
    YUV420P12,
    YUV422P12,
    YUV444P12,
    GBRP12,
    GRAY12,
    YUVA422P12,
    YUVA444P12,
}

const PIXEL_FORMATS: [FFmpegPixelFormat; 27] = [
    FFmpegPixelFormat::Unsupported,
    FFmpegPixelFormat::YUV420P,
    FFmpegPixelFormat::YUV422P,
    FFmpegPixelFormat::YUV444P,
    FFmpegPixelFormat::YUVJ420P,
    FFmpegPixelFormat::YUVJ422P,
    FFmpegPixelFormat::YUVJ444P,
    FFmpegPixelFormat::GBRP,
    FFmpegPixelFormat::GRAY8,
    FFmpegPixelFormat::YUVA420P,
    FFmpegPixelFormat::YUVA422P,
    FFmpegPixelFormat::YUVA444P,
    FFmpegPixelFormat::YUV420P10,
    FFmpegPixelFormat::YUV422P10,
    FFmpegPixelFormat::YUV444P10,
    FFmpegPixelFormat::GBRP10,
    FFmpegPixelFormat::GRAY10,
    FFmpegPixelFormat::YUVA420P10,
    FFmpegPixelFormat::YUVA422P10,
    FFmpegPixelFormat::YUVA444P10,
    FFmpegPixelFormat::YUV420P12,
    FFmpegPixelFormat::YUV422P12,
    FFmpegPixelFormat::YUV444P12,
    FFmpegPixelFormat::GBRP12,
    FFmpegPixelFormat::GRAY12,
    FFmpegPixelFormat::YUVA422P12,
    FFmpegPixelFormat::YUVA444P12,
];

#[repr(C)]
pub struct FFmpegVideoFrame {
    pub plane_data: [*const u8; 4],
    pub plane_line_sizes: [i32; 4],
    pub width: i32,
    pub height: i32,
    pub presentation_timestamp: i64,
    pub ffmpeg_pixel_format: i32,
    pixel_format: u8,
    color_primaries: u8,
    transfer_characteristics: u8,
    matrix_coefficients: u8,
    video_full_range_flag: u8,
}

impl FFmpegVideoFrame {
    pub fn pixel_format(&self) -> FFmpegPixelFormat {
        PIXEL_FORMATS[usize::from(self.pixel_format)]
    }

    pub fn coding_independent_code_points(&self) -> CodingIndependentCodePoints {
        CodingIndependentCodePoints::new(
            color_primaries_from_code_point(self.color_primaries.into()),
            transfer_characteristics_from_code_point(self.transfer_characteristics.into()),
            matrix_coefficients_from_code_point(self.matrix_coefficients.into()),
            video_full_range_flag_from_code_point(self.video_full_range_flag.into()),
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FFmpegSampleFormat {
    Unsupported,
    U8,
    S16,
    S32,
    Float,
    Double,
    S64,
}

// FFmpeg's AV_NOPTS_VALUE.
pub const FFMPEG_NO_TIMESTAMP: i64 = i64::MIN;

#[repr(C)]
pub struct FFmpegAudioFrame {
    pub planes: *const *const u8,
    pub first_plane_line_size: i32,
    pub frame_count: i32,
    pub presentation_timestamp: i64,
    sample_format: u8,
    pub is_planar: bool,
}

impl FFmpegAudioFrame {
    pub fn sample_format(&self) -> FFmpegSampleFormat {
        match self.sample_format {
            0 => FFmpegSampleFormat::Unsupported,
            1 => FFmpegSampleFormat::U8,
            2 => FFmpegSampleFormat::S16,
            3 => FFmpegSampleFormat::S32,
            4 => FFmpegSampleFormat::Float,
            5 => FFmpegSampleFormat::Double,
            6 => FFmpegSampleFormat::S64,
            _ => unreachable!(),
        }
    }
}

const _: () = assert!(size_of::<FFmpegResult>() == 24);
const _: () = assert!(offset_of!(FFmpegResult, error_code) == 4);
const _: () = assert!(offset_of!(FFmpegResult, message) == 8);
const _: () = assert!(size_of::<FFmpegDecoderOptions>() == 32);
const _: () = assert!(offset_of!(FFmpegDecoderOptions, max_pixel_count) == 8);
const _: () = assert!(offset_of!(FFmpegDecoderOptions, sample_rate) == 20);
const _: () = assert!(offset_of!(FFmpegDecoderOptions, channel_map) == 24);
const _: () = assert!(size_of::<FFmpegPacket>() == 56);
const _: () = assert!(offset_of!(FFmpegPacket, decode_timestamp) == 32);
const _: () = assert!(offset_of!(FFmpegPacket, new_extradata) == 40);
const _: () = assert!(size_of::<FFmpegVideoFrame>() == 80);
const _: () = assert!(offset_of!(FFmpegVideoFrame, plane_line_sizes) == 32);
const _: () = assert!(offset_of!(FFmpegVideoFrame, presentation_timestamp) == 56);
const _: () = assert!(offset_of!(FFmpegVideoFrame, pixel_format) == 68);
const _: () = assert!(offset_of!(FFmpegVideoFrame, video_full_range_flag) == 72);
const _: () = assert!(size_of::<FFmpegAudioFrame>() == 32);
const _: () = assert!(offset_of!(FFmpegAudioFrame, presentation_timestamp) == 16);
const _: () = assert!(offset_of!(FFmpegAudioFrame, sample_format) == 24);

unsafe extern "C" {
    fn ladybird_media_ffmpeg_bundled_library() -> *const CppFFmpegFunctions;
    fn ladybird_media_ffmpeg_system_library() -> *const CppFFmpegFunctions;
    fn ladybird_media_ffmpeg_library_is_bundled(library: *const CppFFmpegFunctions) -> bool;
    fn ladybird_media_ffmpeg_library_version(library: *const CppFFmpegFunctions) -> u32;
    fn ladybird_media_ffmpeg_library_has_decoder(library: *const CppFFmpegFunctions, codec_id: CodecID) -> bool;
    fn ladybird_media_ffmpeg_decodes_h265_alpha_layers() -> bool;

    fn ladybird_media_ffmpeg_decoder_create(
        library: *const CppFFmpegFunctions,
        codec_id: CodecID,
        extradata: ak::Span<'_, u8>,
        options: *const FFmpegDecoderOptions<'_>,
        session: *mut *mut CppFFmpegDecoderSession,
    ) -> FFmpegResult;
    fn ladybird_media_ffmpeg_decoder_destroy(session: *mut CppFFmpegDecoderSession);
    fn ladybird_media_ffmpeg_decoder_send_packet(
        session: *mut CppFFmpegDecoderSession,
        packet: *const FFmpegPacket,
    ) -> FFmpegResult;
    fn ladybird_media_ffmpeg_decoder_send_end_of_stream(session: *mut CppFFmpegDecoderSession) -> FFmpegResult;
    fn ladybird_media_ffmpeg_decoder_receive_frame(session: *mut CppFFmpegDecoderSession) -> FFmpegResult;
    fn ladybird_media_ffmpeg_decoder_video_frame(
        session: *const CppFFmpegDecoderSession,
        video_frame: *mut FFmpegVideoFrame,
    );
    fn ladybird_media_ffmpeg_decoder_audio_frame(
        session: *const CppFFmpegDecoderSession,
        audio_frame: *mut FFmpegAudioFrame,
    );
    fn ladybird_media_ffmpeg_decoder_audio_frame_specification(
        session: *const CppFFmpegDecoderSession,
        sample_rate: *mut i64,
        channel_map: *mut ChannelMap,
    ) -> FFmpegResult;
    fn ladybird_media_ffmpeg_decoder_audio_frame_plane_count_up_to(
        session: *const CppFFmpegDecoderSession,
        maximum_plane_count: u32,
    ) -> u32;
    fn ladybird_media_ffmpeg_decoder_flush(session: *mut CppFFmpegDecoderSession);
    fn ladybird_media_ffmpeg_decoder_release_frame(session: *mut CppFFmpegDecoderSession);

    #[cfg(all(any(test, feature = "test-support"), target_os = "linux"))]
    fn ladybird_media_ffmpeg_load_system_library();
    #[cfg(all(test, target_os = "linux"))]
    fn ladybird_media_ffmpeg_library_load_from_path(
        path: ak::Span<'_, u8>,
        library: *mut *mut CppSystemFFmpeg,
    ) -> FFmpegResult;
    #[cfg(all(test, target_os = "linux"))]
    fn ladybird_media_ffmpeg_loaded_library_functions(library: *const CppSystemFFmpeg) -> *const CppFFmpegFunctions;
    #[cfg(all(test, target_os = "linux"))]
    fn ladybird_media_ffmpeg_loaded_library_destroy(library: *mut CppSystemFFmpeg);
}

// The functions of a libavcodec that stays loaded for as long as the process runs.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct FFmpegLibrary(NonNull<CppFFmpegFunctions>);

// SAFETY: The functions of a library are never changed once it is loaded, and may be called from any thread.
unsafe impl Send for FFmpegLibrary {}
// SAFETY: As above.
unsafe impl Sync for FFmpegLibrary {}

impl FFmpegLibrary {
    // The bundled FFmpeg, which must have been loaded.
    pub fn bundled() -> FFmpegLibrary {
        // SAFETY: The function takes nothing, and returns the functions of the loaded bundled FFmpeg.
        FFmpegLibrary(NonNull::new(unsafe { ladybird_media_ffmpeg_bundled_library() }.cast_mut()).unwrap())
    }

    // The libavcodec that the process loaded from the system, if any.
    pub fn system() -> Option<FFmpegLibrary> {
        // SAFETY: The function takes nothing, and returns null or the functions of a library that stays loaded.
        NonNull::new(unsafe { ladybird_media_ffmpeg_system_library() }.cast_mut()).map(FFmpegLibrary)
    }

    pub fn is_bundled(self) -> bool {
        // SAFETY: An FFmpegLibrary only comes from this module, from a library that stays loaded while it is used.
        unsafe { ladybird_media_ffmpeg_library_is_bundled(self.0.as_ptr()) }
    }

    pub fn version(self) -> u32 {
        // SAFETY: An FFmpegLibrary only comes from this module, from a library that stays loaded while it is used.
        unsafe { ladybird_media_ffmpeg_library_version(self.0.as_ptr()) }
    }

    pub fn has_decoder(self, codec_id: CodecID) -> bool {
        // SAFETY: An FFmpegLibrary only comes from this module, from a library that stays loaded while it is used.
        unsafe { ladybird_media_ffmpeg_library_has_decoder(self.0.as_ptr(), codec_id) }
    }
}

pub fn decodes_h265_alpha_layers() -> bool {
    // SAFETY: The function takes nothing.
    unsafe { ladybird_media_ffmpeg_decodes_h265_alpha_layers() }
}

// A decoder of a library, with the packet that it is sent and the frame that it is received into.
pub struct FFmpegDecoderSession {
    session: NonNull<CppFFmpegDecoderSession>,
}

// SAFETY: A session is not bound to the thread that created it, and is only called through &mut self.
unsafe impl Send for FFmpegDecoderSession {}

impl Drop for FFmpegDecoderSession {
    fn drop(&mut self) {
        // SAFETY: This owns the session.
        unsafe { ladybird_media_ffmpeg_decoder_destroy(self.session.as_ptr()) };
    }
}

impl FFmpegDecoderSession {
    pub fn create(
        library: FFmpegLibrary,
        codec_id: CodecID,
        extradata: &[u8],
        options: &FFmpegDecoderOptions<'_>,
    ) -> Result<FFmpegDecoderSession, FFmpegResult> {
        let mut session = std::ptr::null_mut();
        // SAFETY: An FFmpegLibrary's library stays loaded while it is used, and the session is set on success.
        let result = unsafe {
            ladybird_media_ffmpeg_decoder_create(
                library.0.as_ptr(),
                codec_id,
                ak::Span::new(extradata),
                options,
                &raw mut session,
            )
        };
        if result.status() != FFmpegStatus::Success {
            return Err(result);
        }
        Ok(FFmpegDecoderSession {
            session: NonNull::new(session).unwrap(),
        })
    }

    pub fn send_packet(&mut self, packet: &FFmpegPacket<'_>) -> FFmpegResult {
        // SAFETY: `self` owns the session, which only Drop destroys, and the packet's bytes outlive the call.
        unsafe { ladybird_media_ffmpeg_decoder_send_packet(self.session.as_ptr(), packet) }
    }

    pub fn send_end_of_stream(&mut self) -> FFmpegResult {
        // SAFETY: `self` owns the session, which only Drop destroys.
        unsafe { ladybird_media_ffmpeg_decoder_send_end_of_stream(self.session.as_ptr()) }
    }

    pub fn receive_frame(&mut self) -> FFmpegResult {
        // SAFETY: `self` owns the session, which only Drop destroys.
        unsafe { ladybird_media_ffmpeg_decoder_receive_frame(self.session.as_ptr()) }
    }

    // The planes stay valid until the session next receives, flushes or releases a frame, which takes &mut self.
    pub fn video_frame(&self) -> FFmpegVideoFrame {
        let mut video_frame = MaybeUninit::<FFmpegVideoFrame>::uninit();
        // SAFETY: `self` owns the session until Drop, and the function writes every field of the frame.
        unsafe {
            ladybird_media_ffmpeg_decoder_video_frame(self.session.as_ptr(), video_frame.as_mut_ptr());
            video_frame.assume_init()
        }
    }

    // The planes stay valid until the session next receives, flushes or releases a frame, which takes &mut self.
    pub fn audio_frame(&self) -> FFmpegAudioFrame {
        let mut audio_frame = MaybeUninit::<FFmpegAudioFrame>::uninit();
        // SAFETY: `self` owns the session until Drop, and the function writes every field of the frame.
        unsafe {
            ladybird_media_ffmpeg_decoder_audio_frame(self.session.as_ptr(), audio_frame.as_mut_ptr());
            audio_frame.assume_init()
        }
    }

    // Gives the sample rate even when the channel layout has no channel map, which the result's error then reports.
    pub fn audio_frame_specification(&self) -> (i64, ChannelMap, FFmpegResult) {
        let mut sample_rate = 0;
        let mut channel_map = ChannelMap::invalid();
        // SAFETY: `self` owns the session until Drop, and the function writes a valid channel map or none.
        let result = unsafe {
            ladybird_media_ffmpeg_decoder_audio_frame_specification(
                self.session.as_ptr(),
                &raw mut sample_rate,
                &raw mut channel_map,
            )
        };
        (sample_rate, channel_map, result)
    }

    pub fn audio_frame_plane_count_up_to(&self, maximum_plane_count: u32) -> u32 {
        // SAFETY: `self` owns the session until Drop.
        unsafe {
            ladybird_media_ffmpeg_decoder_audio_frame_plane_count_up_to(self.session.as_ptr(), maximum_plane_count)
        }
    }

    pub fn flush(&mut self) {
        // SAFETY: `self` owns the session, which only Drop destroys.
        unsafe { ladybird_media_ffmpeg_decoder_flush(self.session.as_ptr()) };
    }

    pub fn release_frame(&mut self) {
        // SAFETY: `self` owns the session, which only Drop destroys.
        unsafe { ladybird_media_ffmpeg_decoder_release_frame(self.session.as_ptr()) };
    }
}

// Loads the libavcodec that the process would use from the system, if it has not been loaded already.
#[cfg(all(any(test, feature = "test-support"), target_os = "linux"))]
pub fn load_system_library() {
    // SAFETY: The function takes nothing, and only loads the library once.
    unsafe { ladybird_media_ffmpeg_load_system_library() };
}

// A libavcodec that SystemFFmpeg loaded from a path, which stays loaded for as long as this lives.
#[cfg(all(test, target_os = "linux"))]
pub struct LoadedFFmpegLibrary {
    library: NonNull<CppSystemFFmpeg>,
}

#[cfg(all(test, target_os = "linux"))]
impl LoadedFFmpegLibrary {
    pub fn try_load(path: &str) -> Result<LoadedFFmpegLibrary, FFmpegResult> {
        let mut library = std::ptr::null_mut();
        // SAFETY: The function reads the path during the call, and sets the library if it succeeds.
        let result =
            unsafe { ladybird_media_ffmpeg_library_load_from_path(ak::Span::new(path.as_bytes()), &raw mut library) };
        if result.status() != FFmpegStatus::Success {
            return Err(result);
        }
        Ok(LoadedFFmpegLibrary {
            library: NonNull::new(library).unwrap(),
        })
    }

    // Decoders that use the functions must be dropped before this is.
    pub fn functions(&self) -> FFmpegLibrary {
        // SAFETY: `self` owns the library, which only Drop destroys.
        FFmpegLibrary(
            NonNull::new(unsafe { ladybird_media_ffmpeg_loaded_library_functions(self.library.as_ptr()) }.cast_mut())
                .unwrap(),
        )
    }
}

#[cfg(all(test, target_os = "linux"))]
impl Drop for LoadedFFmpegLibrary {
    fn drop(&mut self) {
        // SAFETY: This owns the library.
        unsafe { ladybird_media_ffmpeg_loaded_library_destroy(self.library.as_ptr()) };
    }
}
