/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::codec_id::CodecID;
use crate::codec_parameters::ParsedCodec;
use crate::codecs::bit_reader::BitReader;
use crate::container_id::ContainerID;
use crate::containers::audio_frames;
use crate::containers::audio_frames::reader::read_exact;
use crate::containers::mp3::stream_info::StreamInfo;
use crate::decoder_error::DecoderErrorOr;
use crate::media_stream::MediaStreamCursor;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum MPEGVersion {
    #[default]
    Version1,
    Version2,
    Version2_5,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FrameHeader {
    pub version: MPEGVersion,
    pub layer: u8,
    pub has_crc: bool,
    pub sample_rate: u32,
    pub channel_count: u8,
    pub sample_count: u16,
    pub frame_byte_size: u16,
}

const BITRATES: [[[i16; 16]; 3]; 2] = [
    // Version 1
    [
        [0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, -1], // Layer III
        [0, 32, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 384, -1], // Layer II
        [0, 32, 64, 96, 128, 160, 192, 224, 256, 288, 320, 352, 384, 416, 448, -1], // Layer I
    ],
    // Version 2/2.5
    [
        [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160, -1], // Layer III
        [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160, -1], // Layer II
        [0, 32, 48, 56, 64, 80, 96, 112, 128, 144, 160, 176, 192, 224, 256, -1], // Layer I
    ],
];

const SAMPLES_PER_FRAME: [[u16; 3]; 2] = [
    // Version 1
    [
        1152, // Layer III
        1152, // Layer II
        384,  // Layer I
    ],
    // Version 2/2.5
    [
        576,  // Layer III
        1152, // Layer II
        384,  // Layer I
    ],
];

const SAMPLING_RATES: [[u16; 4]; 4] = [
    [11025, 12000, 8000, 0],  // Version 2.5
    [0, 0, 0, 0],             // Reserved
    [22050, 24000, 16000, 0], // Version 2
    [44100, 48000, 32000, 0], // Version 1
];

impl FrameHeader {
    pub const CRC_SIZE: usize = 2;
    pub const SYNC_CODE_BIT_COUNT: u8 = 11;
    pub const SYNC_CODE: u16 = 0b111_1111_1111;
}

impl audio_frames::FrameHeader for FrameHeader {
    const DEMUXER_NAME: &'static str = "MP3 Demuxer";
    const CONTAINER_ID: ContainerID = ContainerID::MPEGAudio;
    const CODEC_ID: CodecID = CodecID::MP3;

    const SIZE: usize = 4;
    const BITRATE_SCAN_BYTE_COUNT: usize = 4096;

    fn has_sync_code(value: u16) -> bool {
        (value >> (16 - Self::SYNC_CODE_BIT_COUNT)) == Self::SYNC_CODE
    }

    fn parse(bytes: &[u8]) -> Option<Self> {
        const SINGLE_CHANNEL_MODE: u8 = 0b11;

        let mut reader = BitReader::new(bytes);
        if reader.read_bits::<u16>(usize::from(Self::SYNC_CODE_BIT_COUNT)) != Self::SYNC_CODE {
            return None;
        }

        let mpeg_version = reader.read_bits::<u8>(2);
        if mpeg_version == 0b01 {
            return None;
        }
        let is_mpeg_version_2 = mpeg_version != 0b11;

        let mut version = MPEGVersion::Version2_5;
        if mpeg_version == 0b10 {
            version = MPEGVersion::Version2;
        } else if mpeg_version == 0b11 {
            version = MPEGVersion::Version1;
        }

        let layer_description = reader.read_bits::<u8>(2);
        if layer_description == 0b00 {
            return None;
        }
        let is_layer_i = layer_description == 0b11;
        let layer_description_index = usize::from(layer_description.wrapping_sub(1));

        let protection_bit = reader.read_bit();

        let bitrate_description = reader.read_bits::<u8>(4);
        let bitrate =
            BITRATES[usize::from(is_mpeg_version_2)][layer_description_index][usize::from(bitrate_description)];
        if bitrate <= 0 {
            return None;
        }

        let sampling_frequency_index = reader.read_bits::<u8>(2);
        let sampling_frequency = SAMPLING_RATES[usize::from(mpeg_version)][usize::from(sampling_frequency_index)];
        if sampling_frequency == 0 {
            return None;
        }

        let padding_bit = reader.read_bit();
        let _private_bit = reader.read_bit();
        let channel_mode = reader.read_bits::<u8>(2);

        if reader.has_overrun() {
            return None;
        }

        let sample_count = SAMPLES_PER_FRAME[usize::from(is_mpeg_version_2)][layer_description_index];

        const BYTES_PER_KB: u64 = 1000 / 8;
        let slot_size: u64 = if is_layer_i { 4 } else { 1 };
        let slot_count = u64::from(sample_count)
            .wrapping_mul(bitrate as u64)
            .wrapping_mul(BYTES_PER_KB)
            .checked_div(u64::from(sampling_frequency).wrapping_mul(slot_size))
            .unwrap();

        Some(FrameHeader {
            version,
            layer: 4u8.wrapping_sub(layer_description),
            has_crc: !protection_bit,
            sample_rate: u32::from(sampling_frequency),
            channel_count: if channel_mode == SINGLE_CHANNEL_MODE { 1 } else { 2 },
            sample_count,
            frame_byte_size: slot_count.wrapping_add(u64::from(padding_bit)).wrapping_mul(slot_size) as u16,
        })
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
        // Bitrate and padding differ from one frame to the next, and so does the mode extension of a joint
        // stereo stream, but the rest of what a header describes holds for all the frames of a stream.
        self.version == other.version
            && self.layer == other.layer
            && self.sample_rate == other.sample_rate
            && self.channel_count == other.channel_count
    }

    fn read_stream_info<Cursor: MediaStreamCursor + ?Sized>(
        &self,
        cursor: &mut Cursor,
        position: usize,
    ) -> DecoderErrorOr<Option<audio_frames::StreamInfo>> {
        let mut frame = vec![0u8; usize::from(self.frame_byte_size)];
        if !read_exact(cursor, position, &mut frame)? {
            return Ok(None);
        }
        Ok(StreamInfo::parse(&frame, self).map(|info| {
            let sample_count = info.total_sample_count(self.sample_count);
            audio_frames::StreamInfo {
                sample_count,
                byte_count: info.byte_count,
                timing: sample_count
                    .and_then(|count| info.audio_timing(count, self.sample_rate))
                    .unwrap_or_default(),
            }
        }))
    }

    fn codec(&self) -> DecoderErrorOr<(ParsedCodec, Box<[u8]>)> {
        Ok((ParsedCodec::new(CodecID::MP3), Box::default()))
    }
}

#[cfg(test)]
mod tests;
