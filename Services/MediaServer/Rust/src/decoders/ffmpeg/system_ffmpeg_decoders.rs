/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::decoders::ffmpeg::ffmpeg_decoder_shim::FFmpegLibrary;
use crate::decoders::ffmpeg::ffmpeg_video_decoder::FFmpegVideoDecoder;
use libmedia_rust::codec_id::CodecID;
use libmedia_rust::codec_parameters::ParsedCodec;
use libmedia_rust::decoder_capabilities::DecoderCapabilities;
use libmedia_rust::decoder_error::{DecoderError, DecoderErrorCategory, DecoderErrorOr};
use libmedia_rust::video_decoder::VideoDecoder;

pub fn system_ffmpeg_video_decoder_capabilities(codec: &ParsedCodec) -> Option<DecoderCapabilities> {
    let library = FFmpegLibrary::system()?;
    FFmpegVideoDecoder::capabilities_of_library(library, codec)
}

pub fn create_system_ffmpeg_video_decoder(
    codec_id: CodecID,
    codec_initialization_data: &[u8],
) -> DecoderErrorOr<Box<dyn VideoDecoder>> {
    let Some(library) = FFmpegLibrary::system() else {
        return Err(DecoderError::with_description(
            DecoderErrorCategory::NotImplemented,
            "No system FFmpeg is loaded",
        ));
    };
    Ok(Box::new(FFmpegVideoDecoder::try_create_with_library(
        library,
        codec_id,
        codec_initialization_data,
    )?))
}
