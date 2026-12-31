/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::codecs::bit_reader::BitReader;
use crate::containers::audio_frames::{AudioTiming, FrameHeader as _};
use crate::containers::mp3::frame_header::{FrameHeader, MPEGVersion};
use ak::time::Duration;

// The Xing, Info and VBRI tags that encoders place in the first frame to describe the whole stream.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StreamInfo {
    pub frame_count: Option<u32>,
    pub byte_count: Option<u32>,
    pub seek_table: Option<[u8; StreamInfo::SEEK_TABLE_ENTRY_COUNT]>,
    pub encoder_delay: u16,
    pub encoder_padding: u16,
}

const TAG_SIZE: usize = 4;

fn read_tag(reader: &mut BitReader<'_>) -> [u8; TAG_SIZE] {
    let mut tag = [0u8; TAG_SIZE];
    for byte in &mut tag {
        *byte = reader.read_bits::<u8>(8);
    }
    tag
}

fn side_information_size(header: &FrameHeader) -> usize {
    if header.version == MPEGVersion::Version1 {
        return if header.channel_count == 1 { 17 } else { 32 };
    }
    if header.channel_count == 1 { 9 } else { 17 }
}

fn tag_offset(header: &FrameHeader) -> usize {
    let mut offset = FrameHeader::SIZE.wrapping_add(side_information_size(header));
    if header.has_crc {
        offset = offset.wrapping_add(FrameHeader::CRC_SIZE);
    }
    offset
}

fn read_encoder_delays(reader: &mut BitReader<'_>, stream_info: &mut StreamInfo) {
    const ENCODER_NAME_SIZE: usize = 9;
    const BYTE_COUNT_BEFORE_DELAYS: usize = 12;
    const DELAY_BIT_COUNT: usize = 12;

    let mut encoder_name = [0u8; ENCODER_NAME_SIZE];
    for byte in &mut encoder_name {
        *byte = reader.read_bits::<u8>(8);
    }

    let encoder = &encoder_name[..TAG_SIZE];
    if encoder != b"LAME" && encoder != b"Lavf" && encoder != b"Lavc" {
        return;
    }

    reader.skip_bits(BYTE_COUNT_BEFORE_DELAYS * 8);
    let delays = reader.read_bits::<u32>(DELAY_BIT_COUNT * 2);
    if reader.has_overrun() {
        return;
    }

    stream_info.encoder_delay = (delays >> DELAY_BIT_COUNT) as u16;
    stream_info.encoder_padding = (delays & ((1 << DELAY_BIT_COUNT) - 1)) as u16;
}

fn parse_xing_tag(frame: &[u8], header: &FrameHeader) -> Option<StreamInfo> {
    const FRAME_COUNT_FLAG: u32 = 0x01;
    const BYTE_COUNT_FLAG: u32 = 0x02;
    const SEEK_TABLE_FLAG: u32 = 0x04;
    const QUALITY_FLAG: u32 = 0x08;

    let mut reader = BitReader::new(frame);
    reader.skip_bits(tag_offset(header).wrapping_mul(8));

    let tag = read_tag(&mut reader);
    if &tag != b"Xing" && &tag != b"Info" {
        return None;
    }

    let flags = reader.read_bits::<u32>(32);

    let mut stream_info = StreamInfo::default();
    if (flags & FRAME_COUNT_FLAG) != 0 {
        stream_info.frame_count = Some(reader.read_bits::<u32>(32));
    }
    if (flags & BYTE_COUNT_FLAG) != 0 {
        stream_info.byte_count = Some(reader.read_bits::<u32>(32));
    }
    if (flags & SEEK_TABLE_FLAG) != 0 {
        let mut seek_table = [0u8; StreamInfo::SEEK_TABLE_ENTRY_COUNT];
        for entry in &mut seek_table {
            *entry = reader.read_bits::<u8>(8);
        }
        stream_info.seek_table = Some(seek_table);
    }
    if (flags & QUALITY_FLAG) != 0 {
        reader.skip_bits(32);
    }

    if reader.has_overrun() {
        return None;
    }

    read_encoder_delays(&mut reader, &mut stream_info);
    Some(stream_info)
}

fn parse_vbri_tag(frame: &[u8]) -> Option<StreamInfo> {
    const TAG_OFFSET: usize = 36;
    const SUPPORTED_VERSION: u16 = 1;

    let mut reader = BitReader::new(frame);
    reader.skip_bits(TAG_OFFSET * 8);

    let tag = read_tag(&mut reader);
    if &tag != b"VBRI" {
        return None;
    }
    if reader.read_bits::<u16>(16) != SUPPORTED_VERSION {
        return None;
    }

    reader.skip_bits(32);

    let byte_count = Some(reader.read_bits::<u32>(32));
    let frame_count = Some(reader.read_bits::<u32>(32));
    let stream_info = StreamInfo {
        frame_count,
        byte_count,
        ..StreamInfo::default()
    };
    if reader.has_overrun() {
        return None;
    }

    Some(stream_info)
}

impl StreamInfo {
    pub const SEEK_TABLE_ENTRY_COUNT: usize = 100;

    pub fn parse(frame: &[u8], header: &FrameHeader) -> Option<StreamInfo> {
        const LAYER_III: u8 = 3;
        if header.layer != LAYER_III {
            return None;
        }

        if let Some(stream_info) = parse_xing_tag(frame, header) {
            return Some(stream_info);
        }
        parse_vbri_tag(frame)
    }

    pub fn total_sample_count(&self, samples_per_frame: u16) -> Option<u64> {
        let frame_count = self.frame_count?;

        Some(u64::from(frame_count).wrapping_mul(u64::from(samples_per_frame)))
    }

    pub(super) fn audio_timing(&self, sample_count: u64, sample_rate: u32) -> Option<AudioTiming> {
        // LAME counts the Layer III decoder's synthesis delay as trailing padding.
        const DECODER_DELAY: u64 = 529;
        let delay = u64::from(self.encoder_delay) + DECODER_DELAY;
        let padding = u64::from(self.encoder_padding).checked_sub(DECODER_DELAY)?;
        let samples = sample_count.checked_sub(delay)?.checked_sub(padding)?;
        if samples == 0 {
            return None;
        }
        Some(AudioTiming {
            delay: Duration::from_time_units(delay as i64, 1, sample_rate),
            output_end: Some(Duration::from_time_units(samples as i64, 1, sample_rate)),
            ..AudioTiming::default()
        })
    }
}

#[cfg(test)]
mod tests;
