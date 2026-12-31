/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::codecs::bit_reader::BitReader;
use crate::decoder_error::{DecoderError, DecoderErrorCategory, DecoderErrorOr, try_copy_bytes};
use libaudio_rust::limits::audio_sample_rate_is_outside_limits;

// https://mp4ra.org/registered-types/object-types
pub const MPEG4_AUDIO_OBJECT_TYPE_INDICATION: u8 = 0x40;
pub const MPEG2_MAIN_OBJECT_TYPE_INDICATION: u8 = 0x66;
pub const MPEG2_LOW_COMPLEXITY_OBJECT_TYPE_INDICATION: u8 = 0x67;
pub const MPEG2_SCALEABLE_SAMPLING_RATE_OBJECT_TYPE_INDICATION: u8 = 0x68;

pub const MAIN_AUDIO_OBJECT_TYPE: u32 = 1;
pub const LOW_COMPLEXITY_AUDIO_OBJECT_TYPE: u32 = 2;
pub const SCALABLE_SAMPLING_RATE_AUDIO_OBJECT_TYPE: u32 = 3;
pub const LONG_TERM_PREDICTION_AUDIO_OBJECT_TYPE: u32 = 4;
pub const SPECTRAL_BAND_REPLICATION_AUDIO_OBJECT_TYPE: u32 = 5;
pub const LOW_DELAY_AUDIO_OBJECT_TYPE: u32 = 23;
pub const PARAMETRIC_STEREO_AUDIO_OBJECT_TYPE: u32 = 29;
pub const ENHANCED_LOW_DELAY_AUDIO_OBJECT_TYPE: u32 = 39;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Parameters {
    pub object_type_indication: u8,
    pub audio_object_type: Option<u32>,
}

impl Parameters {
    pub const fn is_fully_specified(&self) -> bool {
        // The MPEG-4 Audio object type indication identifies a family of audio object types,
        // so the Audio Object Type is also required.
        if self.object_type_indication == 0x40 {
            return self.audio_object_type.is_some();
        }

        true
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GeneralAudioSpecificConfig {
    pub frame_length_flag: bool,
    pub core_coder_delay: Option<u16>,
    pub extension_flag_3: Option<bool>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExplicitSpectralBandReplication {
    pub core_audio_object_type: u32,
    pub core_sample_rate: u32,
    pub channel_count: u8,
    pub general_audio_specific_config: GeneralAudioSpecificConfig,
    pub output_sample_rate: u32,
}

const ESCAPED_AUDIO_OBJECT_TYPE: u8 = 31;
const ESCAPED_SAMPLE_RATE_INDEX: u8 = 0xF;
const SAMPLE_RATES: [u32; 13] = [
    96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000, 7350,
];

fn read_audio_object_type(reader: &mut BitReader<'_>) -> u32 {
    let mut audio_object_type = u32::from(reader.read_bits::<u8>(5));
    if audio_object_type == u32::from(ESCAPED_AUDIO_OBJECT_TYPE) {
        audio_object_type = 32u32.wrapping_add(u32::from(reader.read_bits::<u8>(6)));
    }
    audio_object_type
}

fn read_sample_rate(reader: &mut BitReader<'_>) -> Option<u32> {
    let index = reader.read_bits::<u8>(4);
    if index == ESCAPED_SAMPLE_RATE_INDEX {
        return Some(reader.read_bits::<u32>(24));
    }
    if usize::from(index) >= SAMPLE_RATES.len() {
        return None;
    }
    Some(SAMPLE_RATES[usize::from(index)])
}

// The Audio Specific Config carries no object type indication, so callers supply the one their container implies:
// the descriptor's own value for ISOBMFF, and MPEG-4 Audio for Matroska's A_AAC.
pub fn parse_configuration_record(audio_specific_config: &[u8], object_type_indication: u8) -> Option<Parameters> {
    let mut reader = BitReader::new(audio_specific_config);
    let audio_object_type = read_audio_object_type(&mut reader);
    if reader.has_overrun() {
        return None;
    }

    Some(Parameters {
        object_type_indication,
        audio_object_type: Some(audio_object_type),
    })
}

pub fn packet_samples_and_rate(audio_specific_config: &[u8]) -> Option<(u32, u32)> {
    let mut reader = BitReader::new(audio_specific_config);
    let mut object_type = read_audio_object_type(&mut reader);
    let sample_rate = read_sample_rate(&mut reader)?;
    reader.skip_bits(4); // channelConfiguration
    if matches!(
        object_type,
        SPECTRAL_BAND_REPLICATION_AUDIO_OBJECT_TYPE | PARAMETRIC_STEREO_AUDIO_OBJECT_TYPE
    ) {
        // SBR scales both the sample count and the rate, so use the core rate.
        read_sample_rate(&mut reader)?;
        object_type = read_audio_object_type(&mut reader);
    }
    let short_frame = reader.read_bit();
    if reader.has_overrun() || audio_sample_rate_is_outside_limits(u64::from(sample_rate)) {
        return None;
    }
    let samples = match object_type {
        MAIN_AUDIO_OBJECT_TYPE..=LONG_TERM_PREDICTION_AUDIO_OBJECT_TYPE => {
            if short_frame {
                960
            } else {
                1024
            }
        }
        LOW_DELAY_AUDIO_OBJECT_TYPE | ENHANCED_LOW_DELAY_AUDIO_OBJECT_TYPE => {
            if short_frame {
                480
            } else {
                512
            }
        }
        _ => return None,
    };
    Some((samples, sample_rate))
}

fn channel_count_from_configuration(channel_configuration: u8) -> Option<u8> {
    match channel_configuration {
        1..=6 => Some(channel_configuration),
        7 => Some(8),
        _ => None,
    }
}

// Only configurations with a Main, LC, SSR or LTP core and a channel configuration other than zero are understood.
pub fn parse_explicit_spectral_band_replication(
    audio_specific_config: &[u8],
) -> Option<ExplicitSpectralBandReplication> {
    const SPECTRAL_BAND_REPLICATION_SYNC_EXTENSION_TYPE: u16 = 0x2B7;

    let mut reader = BitReader::new(audio_specific_config);

    // Parse the AudioSpecificConfig fields first.
    let mut audio_object_type = read_audio_object_type(&mut reader);
    let sample_rate = read_sample_rate(&mut reader);
    let channel_configuration = reader.read_bits::<u8>(4);

    let mut output_sample_rate: Option<u32> = None;
    if audio_object_type == SPECTRAL_BAND_REPLICATION_AUDIO_OBJECT_TYPE
        || audio_object_type == PARAMETRIC_STEREO_AUDIO_OBJECT_TYPE
    {
        output_sample_rate = read_sample_rate(&mut reader);
        output_sample_rate?;
        audio_object_type = read_audio_object_type(&mut reader);
    }

    if sample_rate.is_none() || reader.has_overrun() {
        return None;
    }

    // Parse the GASpecificConfig when the audio object type requires it.
    if !(MAIN_AUDIO_OBJECT_TYPE..=LONG_TERM_PREDICTION_AUDIO_OBJECT_TYPE).contains(&audio_object_type) {
        return None;
    }

    // A channel configuration of zero is followed by a program config element, which we don't parse.
    let channel_count = channel_count_from_configuration(channel_configuration)?;

    let mut general_audio_specific_config = GeneralAudioSpecificConfig {
        frame_length_flag: reader.read_bit(),
        ..Default::default()
    };
    let depends_on_core_coder = reader.read_bit();
    if depends_on_core_coder {
        general_audio_specific_config.core_coder_delay = Some(reader.read_bits::<u16>(14));
    }
    let extension_flag = reader.read_bit();
    if extension_flag {
        general_audio_specific_config.extension_flag_3 = Some(reader.read_bit());
    }
    if reader.has_overrun() {
        return None;
    }

    // Backward-compatible signaling follows the core configuration with a sync extension.
    if output_sample_rate.is_none() && reader.bits_remaining() >= 16 {
        let sync_extension_type = reader.read_bits::<u16>(11);
        if sync_extension_type != SPECTRAL_BAND_REPLICATION_SYNC_EXTENSION_TYPE {
            return None;
        }
        if read_audio_object_type(&mut reader) != SPECTRAL_BAND_REPLICATION_AUDIO_OBJECT_TYPE {
            return None;
        }
        let spectral_band_replication_present = reader.read_bit();
        if !spectral_band_replication_present {
            return None;
        }
        output_sample_rate = read_sample_rate(&mut reader);
        if output_sample_rate.is_none() || reader.has_overrun() {
            return None;
        }
    }

    output_sample_rate?;

    Some(ExplicitSpectralBandReplication {
        core_audio_object_type: audio_object_type,
        core_sample_rate: sample_rate.unwrap(),
        channel_count,
        general_audio_specific_config,
        output_sample_rate: output_sample_rate.unwrap(),
    })
}

fn sample_rate_index(sample_rate: u32) -> u8 {
    for (index, rate) in SAMPLE_RATES.iter().enumerate() {
        if *rate == sample_rate {
            return index as u8;
        }
    }
    ESCAPED_SAMPLE_RATE_INDEX
}

// The channel configurations that name a layout, indexed by the number of channels they describe.
fn channel_configuration(channel_count: u8) -> Option<u8> {
    match channel_count {
        1..=6 => Some(channel_count),
        8 => Some(7),
        _ => None,
    }
}

struct BufferFull;

struct BigEndianOutputBitStream<'a> {
    buffer: &'a mut [u8],
    offset: usize,
    current_byte: u8,
    bit_offset: usize,
}

impl<'a> BigEndianOutputBitStream<'a> {
    fn new(buffer: &'a mut [u8]) -> Self {
        Self {
            buffer,
            offset: 0,
            current_byte: 0,
            bit_offset: 0,
        }
    }

    fn write_bits(&mut self, value: u64, mut bit_count: usize) -> Result<(), BufferFull> {
        assert!(self.bit_offset <= 7);

        while bit_count > 0 {
            let next_bit = ((value >> bit_count.wrapping_sub(1)) & 1) as u8;
            bit_count = bit_count.wrapping_sub(1);

            self.current_byte <<= 1;
            self.current_byte |= next_bit;
            self.bit_offset = self.bit_offset.wrapping_add(1);

            if self.bit_offset > 7 {
                let Some(byte) = self.buffer.get_mut(self.offset) else {
                    return Err(BufferFull);
                };
                *byte = self.current_byte;
                self.offset = self.offset.wrapping_add(1);
                self.bit_offset = 0;
                self.current_byte = 0;
            }
        }

        Ok(())
    }

    fn align_to_byte_boundary(&mut self) -> Result<(), BufferFull> {
        if self.bit_offset == 0 {
            return Ok(());
        }

        self.write_bits(0, 8usize.wrapping_sub(self.bit_offset))?;
        assert!(self.bit_offset == 0);
        Ok(())
    }
}

// Builds the configuration record that a container implies when it describes an AAC stream without carrying one.
pub fn create_configuration_record(
    audio_object_type: u32,
    sample_rate: u32,
    channel_count: u8,
    spectral_band_replication_sample_rate: Option<u32>,
    general_audio_specific_config: &GeneralAudioSpecificConfig,
) -> DecoderErrorOr<Box<[u8]>> {
    const SPECTRAL_BAND_REPLICATION_SYNC_EXTENSION_TYPE: u16 = 0x2B7;
    const MAXIMUM_SIZE: usize = 16;

    assert!(audio_object_type < u32::from(ESCAPED_AUDIO_OBJECT_TYPE));

    if audio_sample_rate_is_outside_limits(u64::from(sample_rate)) {
        return Err(DecoderError::format(
            DecoderErrorCategory::NotImplemented,
            format_args!("AAC sample rate of {sample_rate} Hz is not supported"),
        ));
    }
    if let Some(spectral_band_replication_sample_rate) = spectral_band_replication_sample_rate
        && audio_sample_rate_is_outside_limits(u64::from(spectral_band_replication_sample_rate))
    {
        return Err(DecoderError::format(
            DecoderErrorCategory::NotImplemented,
            format_args!("AAC SBR sample rate of {spectral_band_replication_sample_rate} Hz is not supported"),
        ));
    }

    let Some(channels) = channel_configuration(channel_count) else {
        return Err(DecoderError::format(
            DecoderErrorCategory::NotImplemented,
            format_args!("No AAC channel configuration describes {channel_count} channels"),
        ));
    };

    let mut buffer = [0u8; MAXIMUM_SIZE];
    let mut writer = BigEndianOutputBitStream::new(&mut buffer);

    let mut write_configuration = || -> Result<(), BufferFull> {
        let write_sample_rate = |writer: &mut BigEndianOutputBitStream<'_>, rate: u32| -> Result<(), BufferFull> {
            let index = sample_rate_index(rate);
            writer.write_bits(u64::from(index), 4)?;
            if index == ESCAPED_SAMPLE_RATE_INDEX {
                writer.write_bits(u64::from(rate), 24)?;
            }
            Ok(())
        };

        writer.write_bits(u64::from(audio_object_type), 5)?;
        write_sample_rate(&mut writer, sample_rate)?;
        writer.write_bits(u64::from(channels), 4)?;
        writer.write_bits(u64::from(general_audio_specific_config.frame_length_flag), 1)?;
        writer.write_bits(u64::from(general_audio_specific_config.core_coder_delay.is_some()), 1)?;
        if let Some(core_coder_delay) = general_audio_specific_config.core_coder_delay {
            writer.write_bits(u64::from(core_coder_delay), 14)?;
        }
        writer.write_bits(u64::from(general_audio_specific_config.extension_flag_3.is_some()), 1)?;
        if let Some(extension_flag_3) = general_audio_specific_config.extension_flag_3 {
            writer.write_bits(u64::from(extension_flag_3), 1)?;
        }

        if let Some(spectral_band_replication_sample_rate) = spectral_band_replication_sample_rate {
            writer.write_bits(u64::from(SPECTRAL_BAND_REPLICATION_SYNC_EXTENSION_TYPE), 11)?;
            writer.write_bits(u64::from(SPECTRAL_BAND_REPLICATION_AUDIO_OBJECT_TYPE), 5)?;
            writer.write_bits(1, 1)?;
            write_sample_rate(&mut writer, spectral_band_replication_sample_rate)?;
        }

        writer.align_to_byte_boundary()?;
        Ok(())
    };
    if write_configuration().is_err() {
        return Err(DecoderError::corrupted(
            "AAC configuration record does not fit its own fields",
        ));
    }

    let size = writer.offset;
    try_copy_bytes(&buffer[..size])
}

pub fn elementary_stream_descriptor_for_configuration_record(
    audio_specific_config: &[u8],
) -> DecoderErrorOr<Box<[u8]>> {
    const ELEMENTARY_STREAM_DESCRIPTOR_TAG: u8 = 0x03;
    const DECODER_CONFIGURATION_DESCRIPTOR_TAG: u8 = 0x04;
    const DECODER_SPECIFIC_INFO_TAG: u8 = 0x05;
    const SYNC_LAYER_CONFIGURATION_DESCRIPTOR_TAG: u8 = 0x06;

    const ELEMENTARY_STREAM_ID: u16 = 0;
    const ELEMENTARY_STREAM_FLAGS: u8 = 0;
    // https://mp4ra.org/registered-types/object-types#stream-types
    const AUDIO_STREAM_TYPE: u8 = 0x05;
    const STREAM_TYPE_RESERVED_BIT: u8 = 1;
    const MP4_SYNC_LAYER_CONFIGURATION: u8 = 0x02;

    const DESCRIPTOR_HEADER_SIZE: usize = 5;
    const MAXIMUM_DESCRIPTOR_SIZE: usize = (1 << 28) - 1;
    const ELEMENTARY_STREAM_FIELDS_SIZE: usize = 3;
    const DECODER_CONFIGURATION_FIELDS_SIZE: usize = 13;
    const SYNC_LAYER_CONFIGURATION_SIZE: usize = 1;

    let mut decoder_specific_info_size: usize = 0;
    if !audio_specific_config.is_empty() {
        decoder_specific_info_size = DESCRIPTOR_HEADER_SIZE.wrapping_add(audio_specific_config.len());
    }
    let decoder_configuration_size = DECODER_CONFIGURATION_FIELDS_SIZE.wrapping_add(decoder_specific_info_size);
    let elementary_stream_size = ELEMENTARY_STREAM_FIELDS_SIZE
        .wrapping_add(DESCRIPTOR_HEADER_SIZE)
        .wrapping_add(decoder_configuration_size)
        .wrapping_add(DESCRIPTOR_HEADER_SIZE)
        .wrapping_add(SYNC_LAYER_CONFIGURATION_SIZE);
    if elementary_stream_size > MAXIMUM_DESCRIPTOR_SIZE {
        return Err(DecoderError::corrupted(
            "Audio Specific Config is too large for an ES_Descriptor",
        ));
    }

    let descriptor_size = DESCRIPTOR_HEADER_SIZE.wrapping_add(elementary_stream_size);
    let mut descriptor = Vec::new();
    crate::decoder_try_alloc!(descriptor.try_reserve_exact(descriptor_size));

    let write_descriptor_header = |descriptor: &mut Vec<u8>, tag: u8, size: usize| {
        descriptor.push(tag);
        descriptor.push(0x80 | ((size >> 21) & 0x7F) as u8);
        descriptor.push(0x80 | ((size >> 14) & 0x7F) as u8);
        descriptor.push(0x80 | ((size >> 7) & 0x7F) as u8);
        descriptor.push((size & 0x7F) as u8);
    };

    write_descriptor_header(
        &mut descriptor,
        ELEMENTARY_STREAM_DESCRIPTOR_TAG,
        elementary_stream_size,
    );
    descriptor.extend_from_slice(&ELEMENTARY_STREAM_ID.to_be_bytes());
    descriptor.push(ELEMENTARY_STREAM_FLAGS);

    write_descriptor_header(
        &mut descriptor,
        DECODER_CONFIGURATION_DESCRIPTOR_TAG,
        decoder_configuration_size,
    );
    descriptor.push(MPEG4_AUDIO_OBJECT_TYPE_INDICATION);
    descriptor.push((AUDIO_STREAM_TYPE << 2) | STREAM_TYPE_RESERVED_BIT);
    let unknown_buffer_size_and_bit_rates = [0u8; 11];
    descriptor.extend_from_slice(&unknown_buffer_size_and_bit_rates);

    if !audio_specific_config.is_empty() {
        write_descriptor_header(&mut descriptor, DECODER_SPECIFIC_INFO_TAG, audio_specific_config.len());
        descriptor.extend_from_slice(audio_specific_config);
    }

    write_descriptor_header(
        &mut descriptor,
        SYNC_LAYER_CONFIGURATION_DESCRIPTOR_TAG,
        SYNC_LAYER_CONFIGURATION_SIZE,
    );
    descriptor.push(MP4_SYNC_LAYER_CONFIGURATION);
    assert!(descriptor.len() == descriptor_size);

    Ok(descriptor.into_boxed_slice())
}

#[cfg(test)]
mod tests;
