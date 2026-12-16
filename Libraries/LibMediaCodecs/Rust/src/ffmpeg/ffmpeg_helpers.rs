/*
 * Copyright (c) 2026-present, the Ladybird developers.
 * Copyright (c) 2024-2025, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::ffmpeg::ffmpeg_decoder_shim::{FFmpegDecoderSession, FFmpegLibrary, FFmpegPacket, FFmpegStatus};
use libmedia_rust::codec_id::CodecID;
use libmedia_rust::coded_frame::CodedFrame;
use libmedia_rust::decoder_error::{DecoderError, DecoderErrorCategory, DecoderErrorOr};

pub fn send_coded_frame(session: &mut FFmpegDecoderSession, coded_frame: &CodedFrame, key: u64) -> DecoderErrorOr<()> {
    send_coded_frame_through(coded_frame, key, |packet| {
        let result = session.send_packet(packet);
        if result.status() == FFmpegStatus::Failed {
            return Err(result.to_decoder_error());
        }
        Ok(result.status())
    })
}

// send_packet returns an error only when the shim fails, and FFmpeg's status otherwise.
pub fn send_coded_frame_through(
    coded_frame: &CodedFrame,
    key: u64,
    send_packet: impl FnOnce(&FFmpegPacket<'_>) -> DecoderErrorOr<FFmpegStatus>,
) -> DecoderErrorOr<()> {
    let coded_data = coded_frame.data();
    if coded_data.len() >= i32::MAX as usize {
        return Err(DecoderError::with_description(
            DecoderErrorCategory::Corrupted,
            "Coded frame is too large for FFmpeg",
        ));
    }

    let mut new_extradata: &[u8] = &[];
    if let Some(new_codec_configuration) = coded_frame.new_codec_configuration()
        && !new_codec_configuration.is_empty()
    {
        new_extradata = new_codec_configuration;
    }
    let packet = FFmpegPacket {
        data: ak::Span::new(coded_data),
        presentation_timestamp: key as i64,
        has_decode_timestamp: false,
        decode_timestamp: 0,
        new_extradata: ak::Span::new(new_extradata),
    };

    match send_packet(&packet)? {
        FFmpegStatus::Success => Ok(()),
        FFmpegStatus::TryAgain => Err(DecoderError::with_description(
            DecoderErrorCategory::TryAgain,
            "FFmpeg decoder cannot decode any more data until frames have been retrieved",
        )),
        FFmpegStatus::EndOfFile => Err(DecoderError::with_description(
            DecoderErrorCategory::EndOfStream,
            "FFmpeg decoder has been flushed",
        )),
        FFmpegStatus::InvalidArgument => Err(DecoderError::with_description(
            DecoderErrorCategory::Invalid,
            "FFmpeg codec has not been opened",
        )),
        FFmpegStatus::OutOfMemory => Err(DecoderError::with_description(
            DecoderErrorCategory::Memory,
            "FFmpeg codec ran out of internal memory",
        )),
        _ => Err(DecoderError::with_description(
            DecoderErrorCategory::Corrupted,
            "FFmpeg codec reports that the data is corrupted",
        )),
    }
}

// Names a decoder that decodes through FFmpeg, as the kind of decoding it does along with its codec and FFmpeg's library.
pub fn ffmpeg_decoder_name(library: FFmpegLibrary, kind: &str, codec_id: CodecID) -> String {
    ffmpeg_decoder_name_of_library(library.is_bundled(), library.version(), kind, codec_id)
}

// As ffmpeg_decoder_name(), for a library known by whether it is bundled and its version.
pub fn ffmpeg_decoder_name_of_library(is_bundled: bool, version: u32, kind: &str, codec_id: CodecID) -> String {
    if is_bundled {
        return format!("{kind} (FFmpeg {codec_id}, bundled)");
    }
    format!("{kind} (FFmpeg {codec_id}, system libavcodec {})", version >> 16)
}

pub fn hexadecimal_with_sign(value: i32) -> String {
    if value < 0 {
        return format!("-{:x}", value.unsigned_abs());
    }
    format!("{value:x}")
}

// A count the system can't report is one processor, rather than the failure's -1 cast to a huge count.
#[cfg(unix)]
pub fn hardware_concurrency() -> u32 {
    // SAFETY: sysconf() has no preconditions.
    let count = unsafe { libc::sysconf(libc::_SC_NPROCESSORS_ONLN) };
    if count < 1 {
        return 1;
    }
    count as u32
}

#[cfg(windows)]
pub fn hardware_concurrency() -> u32 {
    std::thread::available_parallelism().map_or(1, |count| count.get() as u32)
}

#[cfg(test)]
mod tests;
