/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::codecs::bit_reader::BitReader;
use crate::decoder_error::{DecoderError, DecoderErrorCategory, DecoderErrorOr};
use crate::decoder_try_alloc;
use crate::media_stream::{Endianness, MediaStreamCursor, MediaStreamCursorExtensions, StreamInteger, StreamSeekMode};
use libaudio_rust::channel_map::{Channel, ChannelMap};
use libaudio_rust::limits::audio_sample_rate_is_outside_limits;

pub const STREAM_INFO_SIZE: usize = 34;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StreamInfo {
    pub minimum_block_size: u16,
    pub maximum_block_size: u16,
    pub minimum_frame_size: u32,
    pub maximum_frame_size: u32,
    pub sample_rate: u32,
    pub channel_count: u8,
    pub bits_per_sample: u8,
    // Zero when the stream does not say.
    pub total_sample_count: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameInfo {
    pub sample_number: u64,
    pub block_size: u16,
}

pub fn codec_initialization_data_from_isobmff_configuration(configuration: &[u8]) -> DecoderErrorOr<Box<[u8]>> {
    if configuration.len() < size_of::<u32>() {
        return Err(DecoderError::corrupted("FLAC configuration is too small"));
    }

    let version = configuration[0];
    if version == 0 {
        let flags =
            (u32::from(configuration[1]) << 16) | (u32::from(configuration[2]) << 8) | u32::from(configuration[3]);
        if flags != 0 {
            return Err(DecoderError::corrupted("FLAC configuration has unsupported flags"));
        }
    } else {
        return Err(DecoderError::corrupted("FLAC configuration has an unsupported version"));
    }

    let mut initialization_data = Vec::new();
    decoder_try_alloc!(initialization_data.try_reserve_exact(configuration.len()));
    initialization_data.extend_from_slice(configuration);
    initialization_data[..4].copy_from_slice(b"fLaC");
    Ok(initialization_data.into_boxed_slice())
}

fn propagate_abort(result: DecoderErrorOr<()>) -> DecoderErrorOr<bool> {
    let Err(error) = result else {
        return Ok(true);
    };
    if matches!(
        error.category(),
        DecoderErrorCategory::Aborted | DecoderErrorCategory::PermanentlyUnavailable
    ) {
        return Err(error);
    }
    Ok(false)
}

fn read_big_endian_value<T: StreamInteger>(cursor: &mut dyn MediaStreamCursor) -> DecoderErrorOr<Option<T>> {
    let mut value = [0u8; 8];
    let value = &mut value[..T::SIZE];
    if !propagate_abort(cursor.read_until_filled(value))? {
        return Ok(None);
    }
    Ok(Some(T::from_big_endian_bytes(value)))
}

fn read_coded_number(cursor: &mut dyn MediaStreamCursor) -> DecoderErrorOr<Option<u64>> {
    let Some(first_byte) = read_big_endian_value::<u8>(cursor)? else {
        return Ok(None);
    };
    let mut value = u64::from(first_byte);

    let mut length = (!(value as u8)).leading_zeros();
    if length == 0 {
        return Ok(Some(value));
    }
    if length == 1 {
        return Ok(None);
    }
    if length > 7 {
        return Ok(None);
    }

    value &= (1u64 << 8u32.wrapping_sub(length.wrapping_add(1))).wrapping_sub(1);
    loop {
        length = length.wrapping_sub(1);
        if length == 0 {
            break;
        }
        let Some(continuation_byte) = read_big_endian_value::<u8>(cursor)? else {
            return Ok(None);
        };
        if continuation_byte >> 6 != 0b10 {
            return Ok(None);
        }
        value <<= 6;
        value |= u64::from(continuation_byte & 0b111111);
    }

    Ok(Some(value))
}

fn verify_header_crc(cursor: &mut dyn MediaStreamCursor, header_start: usize) -> DecoderErrorOr<bool> {
    const LOOKUP_TABLE: [u8; 256] = {
        let mut result = [0u8; 256];
        let mut i = 0;
        while i < result.len() {
            let mut value = i as u8;
            let mut j = 0;
            while j < 8 {
                value = (value << 1) ^ (if value & 0x80 != 0 { 0x07 } else { 0 });
                j += 1;
            }
            result[i] = value;
            i += 1;
        }
        result
    };

    let header_end = cursor.position();
    assert!(header_end > header_start);
    let header_size = header_end.wrapping_sub(header_start);
    let mut buffer = [0u8; 16];
    if header_size > buffer.len() {
        return Ok(false);
    }

    let Some(crc) = read_big_endian_value::<u8>(cursor)? else {
        return Ok(false);
    };

    if !propagate_abort(cursor.seek_to_position(header_start))? {
        return Ok(false);
    }
    let header_data = &mut buffer[..header_size];
    if !propagate_abort(cursor.read_until_filled(header_data))? {
        return Ok(false);
    }
    if !propagate_abort(cursor.skip(1))? {
        return Ok(false);
    }

    let mut actual_crc: u8 = 0;
    for byte in header_data.iter() {
        actual_crc = LOOKUP_TABLE[usize::from(actual_crc ^ byte)];
    }
    Ok(crc == actual_crc)
}

// The CRC a frame ends with, over every byte of the frame before it.
pub fn compute_frame_crc(bytes: &[u8]) -> u16 {
    const LOOKUP_TABLE: [u16; 256] = {
        let mut result = [0u16; 256];
        let mut i = 0;
        while i < result.len() {
            let mut value = (i << 8) as u16;
            let mut j = 0;
            while j < 8 {
                value = (value << 1) ^ (if (value & 0x8000) != 0 { 0x8005 } else { 0 });
                j += 1;
            }
            result[i] = value;
            i += 1;
        }
        result
    };

    let mut crc: u16 = 0;
    for byte in bytes {
        crc = (crc << 8) ^ LOOKUP_TABLE[usize::from(((crc >> 8) ^ u16::from(*byte)) & 0xFF)];
    }
    crc
}

pub fn parse_stream_info(bytes: &[u8]) -> DecoderErrorOr<StreamInfo> {
    let mut reader = BitReader::new(bytes);
    let stream_info = StreamInfo {
        minimum_block_size: reader.read_bits::<u16>(16),
        maximum_block_size: reader.read_bits::<u16>(16),
        minimum_frame_size: reader.read_bits::<u32>(24),
        maximum_frame_size: reader.read_bits::<u32>(24),
        sample_rate: reader.read_bits::<u32>(20),
        channel_count: reader.read_bits::<u8>(3).wrapping_add(1),
        bits_per_sample: reader.read_bits::<u8>(5).wrapping_add(1),
        total_sample_count: reader.read_bits::<u64>(36),
    };
    if stream_info.sample_rate == 0 || stream_info.maximum_block_size == 0 {
        return Err(DecoderError::corrupted(
            "FLAC STREAMINFO declares no sample rate or block size",
        ));
    }
    if audio_sample_rate_is_outside_limits(u64::from(stream_info.sample_rate)) {
        return Err(DecoderError::format(
            DecoderErrorCategory::NotImplemented,
            format_args!("FLAC sample rate of {} Hz is not supported", stream_info.sample_rate),
        ));
    }
    Ok(stream_info)
}

pub fn is_sync_code(value: u16) -> bool {
    (value >> 1) == 0b111111111111100
}

pub fn parse_frame_header(
    cursor: &mut dyn MediaStreamCursor,
    sync_code: u16,
    fixed_block_size: u16,
) -> DecoderErrorOr<Option<FrameInfo>> {
    let header_start = cursor.position();

    let mut header = [0u8; 4];
    if !propagate_abort(cursor.read_until_filled(&mut header))? {
        return Ok(None);
    }

    let mut reader = BitReader::new(&header);
    if reader.read_bits::<u16>(16) != sync_code {
        return Ok(None);
    }

    let variable_block_size = (sync_code & 1) != 0;
    let block_size_bits = reader.read_bits::<u8>(4);
    let sample_rate_bits = reader.read_bits::<u8>(4);
    let channels_bits = reader.read_bits::<u8>(4);
    let bit_depth_bits = reader.read_bits::<u8>(3);
    let reserved_bit_is_set = reader.read_bit();

    if reserved_bit_is_set {
        return Ok(None);
    }

    let Some(coded_number) = read_coded_number(cursor)? else {
        return Ok(None);
    };

    let mut block_size: u16 = 0;
    if block_size_bits == 0b0000 {
        return Ok(None);
    }
    if block_size_bits == 0b0001 {
        block_size = 192;
    } else if block_size_bits <= 0b0101 {
        block_size = 144u16.wrapping_mul(1 << block_size_bits);
    } else if block_size_bits == 0b0110 {
        let Some(uncommon_block_size_minus_1) = read_big_endian_value::<u8>(cursor)? else {
            return Ok(None);
        };
        block_size = u16::from(uncommon_block_size_minus_1).wrapping_add(1);
    } else if block_size_bits == 0b0111 {
        let Some(uncommon_block_size_minus_1) = read_big_endian_value::<u16>(cursor)? else {
            return Ok(None);
        };
        block_size = uncommon_block_size_minus_1.wrapping_add(1);
    } else if block_size_bits >= 0b1000 {
        block_size = 1 << block_size_bits;
    }

    if sample_rate_bits == 0b1100 && !propagate_abort(cursor.skip(1))? {
        return Ok(None);
    }
    if (sample_rate_bits == 0b1101 || sample_rate_bits == 0b1110) && !propagate_abort(cursor.skip(2))? {
        return Ok(None);
    }
    if sample_rate_bits == 0b1111 {
        return Ok(None);
    }

    if channels_bits >= 0b1011 {
        return Ok(None);
    }

    if bit_depth_bits == 0b011 {
        return Ok(None);
    }

    if !verify_header_crc(cursor, header_start)? {
        return Ok(None);
    }

    let mut sample_number = coded_number;
    if !variable_block_size {
        sample_number = sample_number.wrapping_mul(u64::from(fixed_block_size));
    }

    Ok(Some(FrameInfo {
        sample_number,
        block_size,
    }))
}

// The format assigns these positions to the channels of each count.
pub fn channel_map(channel_count: u8) -> ChannelMap {
    match channel_count {
        1 => ChannelMap::mono(),
        2 => ChannelMap::stereo(),
        3 => ChannelMap::new([Channel::FrontLeft, Channel::FrontRight, Channel::FrontCenter]),
        4 => ChannelMap::quadrophonic(),
        5 => ChannelMap::new([
            Channel::FrontLeft,
            Channel::FrontRight,
            Channel::FrontCenter,
            Channel::BackLeft,
            Channel::BackRight,
        ]),
        6 => ChannelMap::surround_5_1(),
        7 => ChannelMap::new([
            Channel::FrontLeft,
            Channel::FrontRight,
            Channel::FrontCenter,
            Channel::LowFrequency,
            Channel::BackCenter,
            Channel::SideLeft,
            Channel::SideRight,
        ]),
        _ => ChannelMap::surround_7_1(),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PacketDurationParser {
    samples_per_second: u32,
}

impl PacketDurationParser {
    pub fn create(codec_initialization_data: &[u8]) -> DecoderErrorOr<PacketDurationParser> {
        // The stream marker, then the header of the STREAMINFO block that must come first.
        const STREAM_INFO_POSITION: usize = 8;
        let begins_with_stream_info = codec_initialization_data.len() >= STREAM_INFO_POSITION + STREAM_INFO_SIZE
            && codec_initialization_data.starts_with(b"fLaC")
            && (codec_initialization_data[4] & 0x7F) == 0
            && codec_initialization_data[5..8] == [0, 0, STREAM_INFO_SIZE as u8];
        if !begins_with_stream_info {
            return Err(DecoderError::corrupted(
                "FLAC codec initialization data does not begin with STREAMINFO",
            ));
        }

        let stream_info = parse_stream_info(
            &codec_initialization_data[STREAM_INFO_POSITION..STREAM_INFO_POSITION + STREAM_INFO_SIZE],
        )?;
        Ok(PacketDurationParser {
            samples_per_second: stream_info.sample_rate,
        })
    }

    pub fn samples_per_second(&self) -> u32 {
        self.samples_per_second
    }

    pub fn parse_duration_in_samples(cursor: &mut dyn MediaStreamCursor, packet_size: usize) -> DecoderErrorOr<u32> {
        if packet_size < size_of::<u16>() {
            return Err(DecoderError::corrupted("FLAC frame is too small"));
        }
        let sync_code = cursor.read_value::<u16>(Endianness::Big)?;
        if !is_sync_code(sync_code) {
            return Err(DecoderError::corrupted("FLAC frame does not begin with a sync code"));
        }
        cursor.seek(
            (size_of::<u16>() as i64).wrapping_neg(),
            StreamSeekMode::FromCurrentPosition,
        )?;
        let frame = parse_frame_header(cursor, sync_code, 0)?;
        let Some(frame) = frame else {
            return Err(DecoderError::corrupted("FLAC frame header is invalid"));
        };
        Ok(u32::from(frame.block_size))
    }

    pub fn reset() {}
}

#[cfg(test)]
mod tests;
