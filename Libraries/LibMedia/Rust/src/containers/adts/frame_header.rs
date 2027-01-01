/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::codec_id::CodecID;
use crate::codec_parameters::ParsedCodec;
use crate::codecs::aac;
use crate::codecs::bit_reader::BitReader;
use crate::container_id::ContainerID;
use crate::containers::audio_frames;
use crate::decoder_error::{DecoderError, DecoderErrorCategory, DecoderErrorOr};
use ak::time::Duration;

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
    pub const CRC_SIZE: usize = 2;
    pub const SYNC_CODE_BIT_COUNT: u8 = 12;
    pub const SYNC_CODE: u16 = 0b1111_1111_1111;
    pub const SAMPLES_PER_BLOCK: u16 = 1024;
}

impl audio_frames::FrameHeader for FrameHeader {
    const DEMUXER_NAME: &'static str = "ADTS Demuxer";
    const CONTAINER_ID: ContainerID = ContainerID::AAC;
    const CODEC_ID: CodecID = CodecID::AAC;

    const SIZE: usize = 7;
    const BITRATE_SCAN_BYTE_COUNT: usize = 32 * 1024;

    fn has_sync_code(value: u16) -> bool {
        (value >> (16 - Self::SYNC_CODE_BIT_COUNT)) == Self::SYNC_CODE
    }

    fn parse(bytes: &[u8]) -> Option<Self> {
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

        let header = FrameHeader {
            version,
            audio_object_type: profile.wrapping_add(1),
            has_crc: !protection_absent,
            sample_rate,
            channel_count,
            block_count,
            sample_count: Self::SAMPLES_PER_BLOCK.wrapping_mul(u16::from(block_count)),
            frame_byte_size,
        };
        if usize::from(frame_byte_size) <= header.payload_offset() {
            return None;
        }
        Some(header)
    }

    fn default_timing(&self) -> audio_frames::AudioTiming {
        if u32::from(self.audio_object_type) != aac::LOW_COMPLEXITY_AUDIO_OBJECT_TYPE {
            return audio_frames::AudioTiming::default();
        }
        // ADTS has no encoder delay field. Assume the minimum AAC-LC delay of one core block.
        let block = Duration::from_time_units(i64::from(Self::SAMPLES_PER_BLOCK), 1, self.sample_rate);
        audio_frames::AudioTiming {
            delay: block,
            seek_preroll: block,
            output_end: None,
        }
    }

    fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    fn channel_count(&self) -> u8 {
        self.channel_count
    }

    fn sample_count(&self) -> u16 {
        self.sample_count
    }

    fn frame_byte_size(&self) -> u16 {
        self.frame_byte_size
    }

    fn describes_the_same_stream_as(&self, other: &Self) -> bool {
        // The length of a frame differs from one to the next, and so does the count of blocks within it,
        // but the rest of what a header describes holds for all the frames of a stream.
        self.version == other.version
            && self.audio_object_type == other.audio_object_type
            && self.sample_rate == other.sample_rate
            && self.channel_count == other.channel_count
    }

    // A decoder is configured from the configuration record the header implies, so it is handed the same
    // access units that a stream carrying that record in its container would hand it.
    // A frame carrying more than one block also carries the position of each one, so the frames a
    // reader can walk are the ones it can find the audio in.
    fn payload_offset(&self) -> usize {
        if self.has_crc {
            Self::SIZE + Self::CRC_SIZE
        } else {
            Self::SIZE
        }
    }

    // ADTS frames a stream without describing the codec that decodes it, so the description is the one its
    // headers imply.
    fn codec(&self) -> DecoderErrorOr<(ParsedCodec, Box<[u8]>)> {
        // A stream carrying High Efficiency AAC names the sample rate of its core and leaves the rest to
        // be found in the audio itself, so the record says what the headers say and no more.
        let configuration = aac::create_configuration_record(
            u32::from(self.audio_object_type),
            self.sample_rate,
            self.channel_count,
            None,
            &aac::GeneralAudioSpecificConfig::default(),
        )?;
        let parameters = aac::parse_configuration_record(&configuration, aac::MPEG4_AUDIO_OBJECT_TYPE_INDICATION);
        let Some(parameters) = parameters else {
            return Err(DecoderError::with_description(
                DecoderErrorCategory::Corrupted,
                "ADTS frames describe an unusable AAC configuration",
            ));
        };
        Ok((ParsedCodec::from_aac(parameters), configuration))
    }
}

#[cfg(test)]
mod tests;
