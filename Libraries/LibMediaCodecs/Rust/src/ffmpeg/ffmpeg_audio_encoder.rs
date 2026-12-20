/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::ffi::{CppDecoderError, decoder_result_from_ffi};
use crate::rust_panic::abort_on_panic;
use core::ffi::c_void;
use libaudio_rust::sample_specification::SampleSpecification;
use libmedia_rust::audio_block::AudioBlock;
use libmedia_rust::codec_id::CodecID;
use libmedia_rust::decoder_error::{DecoderError, DecoderErrorCategory, DecoderErrorOr};
use std::ptr::NonNull;

#[repr(C)]
struct CppAudioEncoder {
    opaque: [u8; 0],
}

unsafe extern "C" {
    fn ladybird_media_audio_encoder_create(
        codec_id: CodecID,
        specification: *const SampleSpecification,
        bitrate: i32,
        encoder: *mut *mut CppAudioEncoder,
        frame_size: *mut i32,
    ) -> *mut CppDecoderError;
    fn ladybird_media_audio_encoder_encode(
        encoder: *mut CppAudioEncoder,
        block: *const AudioBlock,
        context: *mut c_void,
        receive_packet: unsafe extern "C" fn(*mut c_void, ak::Span<'_, u8>),
    ) -> *mut CppDecoderError;
    fn ladybird_media_audio_encoder_destroy(encoder: *mut CppAudioEncoder);
}

pub struct FFmpegAudioEncoder {
    encoder: NonNull<CppAudioEncoder>,
    specification: SampleSpecification,
    frame_size: usize,
}

impl FFmpegAudioEncoder {
    pub fn create(codec_id: CodecID, specification: SampleSpecification, bitrate: i32) -> DecoderErrorOr<Self> {
        let mut encoder = std::ptr::null_mut();
        let mut frame_size = 0;
        // SAFETY: C++ borrows the specification and returns a new encoder and its frame size on success.
        unsafe {
            decoder_result_from_ffi(ladybird_media_audio_encoder_create(
                codec_id,
                &raw const specification,
                bitrate,
                &raw mut encoder,
                &raw mut frame_size,
            ))?;
        }
        Ok(Self {
            encoder: NonNull::new(encoder).unwrap(),
            specification,
            frame_size: frame_size as usize,
        })
    }

    pub fn frame_size(&self) -> usize {
        self.frame_size
    }

    pub fn encode(&mut self, block: &AudioBlock) -> DecoderErrorOr<Vec<Vec<u8>>> {
        unsafe extern "C" fn receive_packet(context: *mut c_void, data: ak::Span<'_, u8>) {
            abort_on_panic(|| {
                // SAFETY: The caller lends its output to this callback for the call.
                let packets = unsafe { &mut *context.cast::<Vec<Vec<u8>>>() };
                packets.push(data.as_slice().to_vec());
            });
        }

        if block.sample_specification() != &self.specification || block.frame_count() != self.frame_size {
            return Err(DecoderError::with_description(
                DecoderErrorCategory::Invalid,
                "Audio block does not match the encoder's format or frame size",
            ));
        }
        let mut packets = Vec::new();
        // SAFETY: The block matches the encoder and C++ calls receive_packet only before returning.
        unsafe {
            decoder_result_from_ffi(ladybird_media_audio_encoder_encode(
                self.encoder.as_ptr(),
                &raw const *block,
                (&raw mut packets).cast(),
                receive_packet,
            ))?;
        }
        Ok(packets)
    }
}

impl Drop for FFmpegAudioEncoder {
    fn drop(&mut self) {
        // SAFETY: This wrapper is the sole owner of the encoder.
        unsafe { ladybird_media_audio_encoder_destroy(self.encoder.as_ptr()) };
    }
}
