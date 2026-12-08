/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::codec_id::CodecID;
use crate::decoder_error::{DecoderError, DecoderErrorCategory, DecoderErrorOr};
use crate::media_stream::{Endianness, MediaStreamCursor, MediaStreamCursorExtensions};
use ak::time::Duration;
use libaudio_rust::channel_map::{Channel, ChannelMap};
use libaudio_rust::limits::audio_sample_rate_is_outside_limits;

#[derive(Clone, Copy, Debug)]
pub struct SampleFormat {
    pub codec_id: CodecID,
    pub sample_rate: u32,
    pub bytes_per_frame: u16,
    pub bytes_per_second: u32,
    pub channel_map: ChannelMap,
}

const RIFF_HEADER_SIZE: usize = 12;
const CHUNK_HEADER_SIZE: usize = 8;
const FORMAT_CHUNK_SIZE: u32 = 16;
const EXTENSIBLE_FORMAT_CHUNK_SIZE: u32 = 40;

const FORMAT_TAG_PCM: u16 = 0x0001;
const FORMAT_TAG_IEEE_FLOAT: u16 = 0x0003;
const FORMAT_TAG_ALAW: u16 = 0x0006;
const FORMAT_TAG_MULAW: u16 = 0x0007;
const FORMAT_TAG_EXTENSIBLE: u16 = 0xFFFE;

// The subformat GUIDs of the extensible header begin with a format tag and share this tail.
const MEDIA_SUBTYPE_GUID_TAIL: [u8; 14] = [
    0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71,
];

type ChunkType = [u8; 4];

fn chunk_type_is(r#type: &[u8], name: &str) -> bool {
    r#type == name.as_bytes()
}

fn codec_id_for(format_tag: u16, bits_per_sample: u16) -> DecoderErrorOr<CodecID> {
    if format_tag == FORMAT_TAG_PCM {
        if bits_per_sample == 8 {
            return Ok(CodecID::U8);
        }
        if bits_per_sample == 16 {
            return Ok(CodecID::S16LE);
        }
        if bits_per_sample == 24 {
            return Ok(CodecID::S24LE);
        }
        if bits_per_sample == 32 {
            return Ok(CodecID::S32LE);
        }
    } else if format_tag == FORMAT_TAG_IEEE_FLOAT {
        if bits_per_sample == 32 {
            return Ok(CodecID::F32LE);
        }
    } else if format_tag == FORMAT_TAG_ALAW {
        if bits_per_sample == 8 {
            return Ok(CodecID::ALaw);
        }
    } else if format_tag == FORMAT_TAG_MULAW && bits_per_sample == 8 {
        return Ok(CodecID::MuLaw);
    }
    Err(DecoderError::format(
        DecoderErrorCategory::NotImplemented,
        format_args!("WAVE format {format_tag:#x} with {bits_per_sample} bits per sample is not supported"),
    ))
}

// The speaker position bits of the extensible header follow the order of Audio::Channel after Unknown, up to
// TopBackRight, the last position the header defines.
fn channel_map_for(channel_count: u16, speaker_position_mask: u32) -> ChannelMap {
    let mut channels: Vec<Channel> = Vec::with_capacity(ChannelMap::capacity());
    for position in 1..=(Channel::TopBackRight as u8) {
        if ((speaker_position_mask >> position.wrapping_sub(1)) & 1) != 0 {
            channels.push(Channel::try_from(position).unwrap());
        }
    }
    if channels.len() == usize::from(channel_count) {
        return ChannelMap::from_slice(&channels);
    }

    match channel_count {
        1 => return ChannelMap::mono(),
        2 => return ChannelMap::stereo(),
        4 => return ChannelMap::quadrophonic(),
        6 => return ChannelMap::surround_5_1(),
        8 => return ChannelMap::surround_7_1(),
        _ => {}
    }
    channels.clear();
    channels.resize(usize::from(channel_count), Channel::Unknown);
    ChannelMap::from_slice(&channels)
}

fn parse_format_chunk(cursor: &mut (impl MediaStreamCursor + ?Sized), chunk_size: u32) -> DecoderErrorOr<SampleFormat> {
    if chunk_size < FORMAT_CHUNK_SIZE {
        return Err(DecoderError::corrupted("WAVE fmt chunk is too small"));
    }

    let mut format_tag = cursor.read_value::<u16>(Endianness::Little)?;
    let channel_count = cursor.read_value::<u16>(Endianness::Little)?;
    let sample_rate = cursor.read_value::<u32>(Endianness::Little)?;
    cursor.read_value::<u32>(Endianness::Little)?; // Average bytes per second, which the fields around it determine.
    let mut bytes_per_frame = cursor.read_value::<u16>(Endianness::Little)?;
    let bits_per_sample = cursor.read_value::<u16>(Endianness::Little)?;

    let mut speaker_position_mask: u32 = 0;
    if format_tag == FORMAT_TAG_EXTENSIBLE {
        if chunk_size < EXTENSIBLE_FORMAT_CHUNK_SIZE {
            return Err(DecoderError::corrupted("WAVE extensible fmt chunk is too small"));
        }
        cursor.read_value::<u16>(Endianness::Little)?; // Extension size.
        cursor.read_value::<u16>(Endianness::Little)?; // Valid bits per sample, within the container size above.
        speaker_position_mask = cursor.read_value::<u32>(Endianness::Little)?;
        format_tag = cursor.read_value::<u16>(Endianness::Little)?;
        let mut subformat_guid_tail = [0u8; MEDIA_SUBTYPE_GUID_TAIL.len()];
        cursor.read_until_filled(&mut subformat_guid_tail)?;
        if subformat_guid_tail != MEDIA_SUBTYPE_GUID_TAIL {
            return Err(DecoderError::with_description(
                DecoderErrorCategory::NotImplemented,
                "WAVE subformat is not a media subtype",
            ));
        }
    }

    if channel_count == 0 || sample_rate == 0 {
        return Err(DecoderError::corrupted(
            "WAVE fmt chunk declares no channels or no sample rate",
        ));
    }
    if audio_sample_rate_is_outside_limits(u64::from(sample_rate)) {
        return Err(DecoderError::format(
            DecoderErrorCategory::NotImplemented,
            format_args!("WAVE sample rate of {sample_rate} Hz is not supported"),
        ));
    }
    if usize::from(channel_count) > ChannelMap::capacity() {
        return Err(DecoderError::format(
            DecoderErrorCategory::NotImplemented,
            format_args!("WAVE stream has {channel_count} channels"),
        ));
    }

    let codec_id = codec_id_for(format_tag, bits_per_sample)?;

    let bytes_per_frame_of_samples =
        i32::from(channel_count).wrapping_mul(i32::from(bits_per_sample).wrapping_add(7) / 8);
    if bytes_per_frame == 0 {
        bytes_per_frame = bytes_per_frame_of_samples as u16;
    } else if i32::from(bytes_per_frame) != bytes_per_frame_of_samples {
        return Err(DecoderError::corrupted(
            "WAVE block alignment disagrees with its channels and sample size",
        ));
    }

    let Some(bytes_per_second) = sample_rate.checked_mul(u32::from(bytes_per_frame)) else {
        return Err(DecoderError::corrupted(
            "WAVE stream's byte rate does not fit in 32 bits",
        ));
    };

    Ok(SampleFormat {
        codec_id,
        sample_rate,
        bytes_per_frame,
        bytes_per_second,
        channel_map: channel_map_for(channel_count, speaker_position_mask),
    })
}

// Reads the RIFF header of a WAVE stream up to its sample data.
#[derive(Clone, Copy, Debug)]
pub struct Reader {
    sample_format: SampleFormat,
    sample_data_offset: usize,
    sample_data_end: Option<u64>,
}

impl Reader {
    pub fn from_stream(cursor: &mut (impl MediaStreamCursor + ?Sized)) -> DecoderErrorOr<Reader> {
        let mut riff_header = [0u8; RIFF_HEADER_SIZE];
        cursor.seek_to_position(0)?;
        let riff_header_read = cursor.read_into(&mut riff_header);
        if riff_header_read.is_err()
            || riff_header_read.unwrap() != riff_header.len()
            || !chunk_type_is(&riff_header[..4], "RIFF")
            || !chunk_type_is(&riff_header[8..], "WAVE")
        {
            return Err(DecoderError::with_description(
                DecoderErrorCategory::UnrecognizedFormat,
                "Stream does not begin with a RIFF WAVE header",
            ));
        }

        let stream_size = cursor.size();
        let mut sample_format: Option<SampleFormat> = None;
        let mut chunk_position: u64 = RIFF_HEADER_SIZE as u64;
        loop {
            if let Some(stream_size) = stream_size
                && chunk_position.wrapping_add(CHUNK_HEADER_SIZE as u64) > stream_size
            {
                return Err(DecoderError::corrupted("WAVE header has no data chunk"));
            }
            cursor.seek_to_position(chunk_position as usize)?;
            let mut chunk_type: ChunkType = [0u8; 4];
            cursor.read_until_filled(&mut chunk_type)?;
            let chunk_size = cursor.read_value::<u32>(Endianness::Little)?;
            let chunk_body = chunk_position.wrapping_add(CHUNK_HEADER_SIZE as u64);

            if chunk_type_is(&chunk_type, "fmt ") {
                sample_format = Some(parse_format_chunk(cursor, chunk_size)?);
            } else if chunk_type_is(&chunk_type, "data") {
                let Some(sample_format) = sample_format else {
                    return Err(DecoderError::corrupted("WAVE data chunk precedes its fmt chunk"));
                };
                // Writers that stream leave the size unset or at its maximum, and no size is trusted past the stream's
                // end.
                let mut sample_data_end = None;
                if chunk_size != 0 && chunk_size != u32::MAX {
                    sample_data_end = Some(chunk_body.wrapping_add(u64::from(chunk_size)));
                }
                if let Some(stream_size) = stream_size
                    && sample_data_end.is_none_or(|sample_data_end| sample_data_end > stream_size)
                {
                    sample_data_end = Some(stream_size);
                }
                return Ok(Reader::new(sample_format, chunk_body as usize, sample_data_end));
            }

            // Chunks are padded to even sizes.
            chunk_position = chunk_body
                .wrapping_add(u64::from(chunk_size))
                .wrapping_add(u64::from(chunk_size & 1));
        }
    }

    fn new(sample_format: SampleFormat, sample_data_offset: usize, sample_data_end: Option<u64>) -> Self {
        Self {
            sample_format,
            sample_data_offset,
            sample_data_end,
        }
    }

    pub fn sample_format(&self) -> &SampleFormat {
        &self.sample_format
    }

    pub fn sample_data_offset(&self) -> usize {
        self.sample_data_offset
    }

    // Unknown when the header leaves the size open, as writers that stream do, and the stream's size is unknown too.
    pub fn sample_data_end(&self) -> Option<u64> {
        self.sample_data_end
    }

    pub fn duration(&self) -> Duration {
        let Some(sample_data_end) = self
            .sample_data_end
            .filter(|sample_data_end| *sample_data_end > self.sample_data_offset as u64)
        else {
            return Duration::zero();
        };
        let frame_count = sample_data_end
            .wrapping_sub(self.sample_data_offset as u64)
            .checked_div(u64::from(self.sample_format.bytes_per_frame))
            .unwrap();
        Duration::from_time_units(
            ak::math::clamp_to::<i64, _>(frame_count),
            1,
            self.sample_format.sample_rate,
        )
    }
}
