/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::codecs::bit_reader::BitReader;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum MPEGVersion {
    Version2,
    #[default]
    Version4,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameHeader {
    pub version: MPEGVersion,
    pub audio_object_type: u8,
    pub has_crc: bool,
    pub sample_rate: u32,
    pub channel_count: u8,
    pub block_count: u8,
    pub sample_count: u16,
    pub frame_byte_size: u16,
}

impl Default for FrameHeader {
    fn default() -> Self {
        Self {
            version: MPEGVersion::Version4,
            audio_object_type: 0,
            has_crc: false,
            sample_rate: 0,
            channel_count: 0,
            block_count: 1,
            sample_count: 0,
            frame_byte_size: 0,
        }
    }
}

const SAMPLING_RATES: [u32; 16] = [
    96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000, 7350, 0, 0, 0,
];

// Channel configuration zero leaves the channels to be described by a configuration that ADTS does
// not carry, so a frame using it says nothing about its own layout.
const CHANNEL_COUNTS: [u8; 8] = [0, 1, 2, 3, 4, 5, 6, 8];

impl FrameHeader {
    pub const SIZE: usize = 7;
    pub const CRC_SIZE: usize = 2;
    pub const SYNC_CODE_BIT_COUNT: u8 = 12;
    pub const SYNC_CODE: u16 = 0b1111_1111_1111;
    pub const SAMPLES_PER_BLOCK: u16 = 1024;

    // A frame carrying more than one block also carries the position of each one, so the frames a
    // reader can walk are the ones it can find the audio in.
    pub const fn payload_offset(&self) -> usize {
        if self.has_crc {
            Self::SIZE + Self::CRC_SIZE
        } else {
            Self::SIZE
        }
    }

    pub const fn has_sync_code(value: u16) -> bool {
        (value >> (16 - Self::SYNC_CODE_BIT_COUNT)) == Self::SYNC_CODE
    }

    pub fn parse(bytes: &[u8]) -> Option<FrameHeader> {
        let mut reader = BitReader::new(bytes);
        if reader.read_bits::<u16>(usize::from(Self::SYNC_CODE_BIT_COUNT)) != Self::SYNC_CODE {
            return None;
        }

        let version = if reader.read_bit() {
            MPEGVersion::Version2
        } else {
            MPEGVersion::Version4
        };

        if reader.read_bits::<u8>(2) != 0 {
            return None;
        }

        let protection_absent = reader.read_bit();
        let profile = reader.read_bits::<u8>(2);

        let sampling_frequency_index = reader.read_bits::<u8>(4);
        let sample_rate = SAMPLING_RATES[usize::from(sampling_frequency_index)];
        if sample_rate == 0 {
            return None;
        }

        let _private_bit = reader.read_bit();

        let channel_configuration = reader.read_bits::<u8>(3);
        let channel_count = CHANNEL_COUNTS[usize::from(channel_configuration)];
        if channel_count == 0 {
            return None;
        }

        let _originality = reader.read_bit();
        let _home = reader.read_bit();
        let _copyright_identification_bit = reader.read_bit();
        let _copyright_identification_start = reader.read_bit();

        let frame_byte_size = reader.read_bits::<u16>(13);

        let _buffer_fullness = reader.read_bits::<u16>(11);

        let block_count = reader.read_bits::<u8>(2).wrapping_add(1);

        if reader.has_overrun() {
            return None;
        }

        let header_byte_size = if protection_absent {
            Self::SIZE
        } else {
            Self::SIZE + Self::CRC_SIZE
        };
        if usize::from(frame_byte_size) <= header_byte_size {
            return None;
        }

        Some(FrameHeader {
            version,
            audio_object_type: profile.wrapping_add(1),
            has_crc: !protection_absent,
            sample_rate,
            channel_count,
            block_count,
            sample_count: Self::SAMPLES_PER_BLOCK.wrapping_mul(u16::from(block_count)),
            frame_byte_size,
        })
    }
}

#[cfg(test)]
mod tests;
