/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::decoder_error::{DecoderError, DecoderErrorCategory, DecoderErrorOr};
use crate::media_stream::{MediaStreamCursor, MediaStreamCursorExtensions};
use crate::readonly_bytes_cursor::ReadonlyBytesCursor;
use crate::{decoder_try, decoder_try_alloc};

pub fn codec_initialization_data_from_isobmff_configuration(configuration: &[u8]) -> DecoderErrorOr<Box<[u8]>> {
    const MINIMUM_CONFIGURATION_SIZE: usize = 11;
    if configuration.len() < MINIMUM_CONFIGURATION_SIZE {
        return Err(DecoderError::corrupted("Opus configuration is too small"));
    }

    let mut cursor = ReadonlyBytesCursor::new(configuration);
    let version = decoder_try!(
        DecoderErrorCategory::Corrupted,
        cursor.read_array().map(u8::from_be_bytes)
    );
    if version == 0 {
        let channel_count = decoder_try!(
            DecoderErrorCategory::Corrupted,
            cursor.read_array().map(u8::from_be_bytes)
        );
        let pre_skip = decoder_try!(
            DecoderErrorCategory::Corrupted,
            cursor.read_array().map(u16::from_be_bytes)
        );
        let input_sample_rate = decoder_try!(
            DecoderErrorCategory::Corrupted,
            cursor.read_array().map(u32::from_be_bytes)
        );
        let output_gain = decoder_try!(
            DecoderErrorCategory::Corrupted,
            cursor.read_array().map(i16::from_be_bytes)
        );
        let channel_mapping_family = decoder_try!(
            DecoderErrorCategory::Corrupted,
            cursor.read_array().map(u8::from_be_bytes)
        );

        let signature = b"OpusHead";
        let mut initialization_data = Vec::new();
        decoder_try_alloc!(initialization_data.try_reserve_exact(signature.len().wrapping_add(configuration.len())));
        initialization_data.extend_from_slice(signature);
        initialization_data.push(1u8);
        initialization_data.push(channel_count);
        initialization_data.extend_from_slice(&pre_skip.to_le_bytes());
        initialization_data.extend_from_slice(&input_sample_rate.to_le_bytes());
        initialization_data.extend_from_slice(&output_gain.to_le_bytes());
        initialization_data.push(channel_mapping_family);
        initialization_data.extend_from_slice(&configuration[cursor.position()..]);
        return Ok(initialization_data.into_boxed_slice());
    }

    Err(DecoderError::corrupted("Opus configuration has an unsupported version"))
}

pub fn parse_frame_duration_in_samples(cursor: &mut dyn MediaStreamCursor, frame_size: usize) -> DecoderErrorOr<u32> {
    if frame_size == 0 {
        return Err(DecoderError::corrupted("Opus frame is too small"));
    }

    // https://datatracker.ietf.org/doc/html/rfc6716#section-3.1
    let toc_byte = cursor.read_array().map(u8::from_be_bytes)?;
    let configuration_number = (toc_byte >> 3) & 0b1_1111;
    let packet_code = toc_byte & 0b11;

    #[rustfmt::skip]
    const FRAME_DURATIONS: [i32; 32] = [
            10000, 20000, 40000, 60000, // SILK-only NB
            10000, 20000, 40000, 60000, // SILK-only MB
            10000, 20000, 40000, 60000, // SILK-only WB
            10000, 20000,               // Hybrid SWB
            10000, 20000,               // Hybrid FB
            2500,  5000,  10000, 20000, // CELT-only NB
            2500,  5000,  10000, 20000, // CELT-only WB
            2500,  5000,  10000, 20000, // CELT-only SWB
            2500,  5000,  10000, 20000, // CELT-only FB
    ];

    let frame_duration = FRAME_DURATIONS[usize::from(configuration_number)];
    let packet_duration = match packet_code {
        0 => frame_duration,
        1 | 2 => frame_duration.wrapping_mul(2),
        3 => {
            if frame_size == 1 {
                return Err(DecoderError::corrupted("Opus frame is too small"));
            }
            let frame_count_byte = cursor.read_array().map(u8::from_be_bytes)?;
            let frame_count = frame_count_byte & 0b11_1111;
            // https://datatracker.ietf.org/doc/html/rfc6716#section-3.2.5
            let packet_duration = frame_duration.wrapping_mul(i32::from(frame_count));
            if frame_count == 0 || packet_duration > 120_000 {
                return Err(DecoderError::corrupted(
                    "Opus packet holds no frames or more than 120ms of them",
                ));
            }
            packet_duration
        }
        _ => unreachable!(),
    };

    Ok((packet_duration.wrapping_mul(48) / 1000) as u32)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PacketDurationParser;

impl PacketDurationParser {
    pub fn samples_per_second() -> u32 {
        48_000
    }

    pub fn parse_duration_in_samples(cursor: &mut dyn MediaStreamCursor, packet_size: usize) -> DecoderErrorOr<u32> {
        parse_frame_duration_in_samples(cursor, packet_size)
    }

    pub fn reset() {}
}

#[cfg(test)]
mod tests;
