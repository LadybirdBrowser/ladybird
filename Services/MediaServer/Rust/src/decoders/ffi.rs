/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::audio::audio_converter::AudioConverter;
use ak::error::ErrorOr;
use libaudio_rust::sample_specification::SampleSpecification;
use libmedia_rust::audio_block::AudioBlock;
use libmedia_rust::audio_decoder_registry::AudioDecoderRegistration;
use libmedia_rust::decoder_error::DecoderErrorOr;
use libmedia_rust::video_decoder_registry::VideoDecoderRegistration;
use libmediadecoders_rust::ffi::{
    CppAudioDecoderRegistration, CppDecoderError, CppVideoDecoderRegistration, FfiError, decoder_result_from_ffi,
    result_from_ffi, video_decoder_registrations,
};
use std::ptr::NonNull;
use std::sync::OnceLock;

// The sets of LibMediaCodecs/DecoderRegistrationsFFI.h that the MediaServer installs, and the functions of
// LibMediaCodecs/FFmpeg/FFmpegAudioConverterFFI.h.

#[repr(C)]
struct CppFFmpegAudioConverter {
    opaque: [u8; 0],
}

unsafe extern "C" {
    fn ladybird_media_platform_software_video_decoders() -> ak::Span<'static, CppVideoDecoderRegistration>;
    fn ladybird_media_audio_decoders() -> ak::Span<'static, CppAudioDecoderRegistration>;

    fn ladybird_media_ffmpeg_audio_converter_create(converter: *mut *mut CppFFmpegAudioConverter) -> FfiError;
    fn ladybird_media_ffmpeg_audio_converter_destroy(converter: *mut CppFFmpegAudioConverter);
    fn ladybird_media_ffmpeg_audio_converter_set_output_sample_specification(
        converter: *mut CppFFmpegAudioConverter,
        sample_specification: *const SampleSpecification,
    ) -> FfiError;
    fn ladybird_media_ffmpeg_audio_converter_push_block(
        converter: *mut CppFFmpegAudioConverter,
        block: *const AudioBlock,
    ) -> FfiError;
    fn ladybird_media_ffmpeg_audio_converter_retrieve_block(
        converter: *mut CppFFmpegAudioConverter,
        into: *mut AudioBlock,
    ) -> *mut CppDecoderError;
    fn ladybird_media_ffmpeg_audio_converter_signal_end_of_stream(converter: *mut CppFFmpegAudioConverter);
    fn ladybird_media_ffmpeg_audio_converter_flush(converter: *mut CppFFmpegAudioConverter);
}

pub fn platform_software_video_decoders() -> &'static [VideoDecoderRegistration] {
    static REGISTRATIONS: OnceLock<Vec<VideoDecoderRegistration>> = OnceLock::new();
    // SAFETY: The function takes nothing, and the set that it returns lives as long as the process.
    REGISTRATIONS
        .get_or_init(|| video_decoder_registrations(unsafe { ladybird_media_platform_software_video_decoders() }))
}

pub fn audio_decoders() -> &'static [AudioDecoderRegistration] {
    static REGISTRATIONS: OnceLock<Vec<AudioDecoderRegistration>> = OnceLock::new();
    REGISTRATIONS.get_or_init(|| {
        let mut registrations = Vec::new();
        // SAFETY: The function takes nothing, and the set that it returns lives as long as the process.
        for registration in unsafe { ladybird_media_audio_decoders() }.as_slice() {
            registrations.push(AudioDecoderRegistration::Object(registration));
        }
        registrations
    })
}

pub struct FFmpegAudioConverter {
    converter: NonNull<CppFFmpegAudioConverter>,
}

// SAFETY: The C++ converter is not bound to the thread that created it, and it is only called through &mut self.
unsafe impl Send for FFmpegAudioConverter {}

impl FFmpegAudioConverter {
    pub fn try_create() -> ErrorOr<FFmpegAudioConverter> {
        let mut converter = std::ptr::null_mut();
        // SAFETY: The function sets the converter unless it fails.
        result_from_ffi(&unsafe { ladybird_media_ffmpeg_audio_converter_create(&raw mut converter) })?;
        Ok(FFmpegAudioConverter {
            converter: NonNull::new(converter).unwrap(),
        })
    }
}

impl Drop for FFmpegAudioConverter {
    fn drop(&mut self) {
        // SAFETY: This owns the converter.
        unsafe { ladybird_media_ffmpeg_audio_converter_destroy(self.converter.as_ptr()) };
    }
}

impl AudioConverter for FFmpegAudioConverter {
    fn set_output_sample_specification(&mut self, sample_specification: SampleSpecification) -> ErrorOr<()> {
        // SAFETY: The converter is alive, and the specification has the layout of the C++ SampleSpecification.
        result_from_ffi(&unsafe {
            ladybird_media_ffmpeg_audio_converter_set_output_sample_specification(
                self.converter.as_ptr(),
                &raw const sample_specification,
            )
        })
    }

    fn push_block(&mut self, block: &AudioBlock) -> ErrorOr<()> {
        // SAFETY: The converter is alive, and the block has the layout of the C++ AudioBlock.
        result_from_ffi(&unsafe {
            ladybird_media_ffmpeg_audio_converter_push_block(self.converter.as_ptr(), &raw const *block)
        })
    }

    fn retrieve_block(&mut self, into: &mut AudioBlock) -> DecoderErrorOr<()> {
        // SAFETY: The converter is alive, and the block has the layout of the C++ AudioBlock.
        unsafe {
            decoder_result_from_ffi(ladybird_media_ffmpeg_audio_converter_retrieve_block(
                self.converter.as_ptr(),
                &raw mut *into,
            ))
        }
    }

    fn signal_end_of_stream(&mut self) {
        // SAFETY: The converter is alive.
        unsafe { ladybird_media_ffmpeg_audio_converter_signal_end_of_stream(self.converter.as_ptr()) };
    }

    fn flush(&mut self) {
        // SAFETY: The converter is alive.
        unsafe { ladybird_media_ffmpeg_audio_converter_flush(self.converter.as_ptr()) };
    }
}

#[cfg(all(test, cpp_media_libraries))]
mod tests;
