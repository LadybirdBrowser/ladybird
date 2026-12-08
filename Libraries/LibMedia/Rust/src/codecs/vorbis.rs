/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::codecs::bit_reader::BitReader;
use crate::decoder_error::{DecoderError, DecoderErrorOr};
use crate::media_stream::{Endianness, MediaStreamCursor, MediaStreamCursorExtensions};

const IDENTIFICATION_HEADER_SIZE: usize = 30;
const COMMON_HEADER_SIZE: usize = 7;
const MAXIMUM_MODE_COUNT: u8 = 64;
// The mode number and the previous window flag must fit in the first byte of a packet, after the packet type bit.
const MAXIMUM_SUPPORTED_MODE_COUNT: u8 = 63;

fn is_header_of_type(header: &[u8], header_type: u8) -> bool {
    header.len() >= COMMON_HEADER_SIZE && header[0] == header_type && &header[1..7] == b"vorbis"
}

fn split_headers(codec_initialization_data: &[u8]) -> DecoderErrorOr<[&[u8]; 3]> {
    // The three headers in Xiph lacing: a count of all but the last, then all but the last one's sizes.
    if codec_initialization_data.is_empty() || codec_initialization_data[0] != 2 {
        return Err(DecoderError::corrupted(
            "Vorbis codec initialization data does not contain three headers",
        ));
    }

    let mut offset: usize = 1;
    let mut laced_sizes: [usize; 2] = [0; 2];
    for size in &mut laced_sizes {
        loop {
            if offset >= codec_initialization_data.len() {
                return Err(DecoderError::corrupted("Vorbis header sizes are truncated"));
            }
            let lace = codec_initialization_data[offset];
            offset = offset.wrapping_add(1);
            *size = size.wrapping_add(usize::from(lace));
            if lace < 255 {
                break;
            }
        }
    }

    let headers = &codec_initialization_data[offset..];
    if laced_sizes[0].wrapping_add(laced_sizes[1]) > headers.len() {
        return Err(DecoderError::corrupted("Vorbis headers are truncated"));
    }
    Ok([
        &headers[..laced_sizes[0]],
        &headers[laced_sizes[0]..laced_sizes[0].wrapping_add(laced_sizes[1])],
        &headers[laced_sizes[0].wrapping_add(laced_sizes[1])..],
    ])
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PacketDurationParser {
    samples_per_second: u32,
    block_sizes: [u16; 2],
    mode_count: u8,
    mode_bit_count: u8,
    long_block_modes: u64,
    previous_block_size: u16,
}

impl PacketDurationParser {
    pub fn create(codec_initialization_data: &[u8]) -> DecoderErrorOr<PacketDurationParser> {
        let headers = split_headers(codec_initialization_data)?;

        // https://xiph.org/vorbis/doc/Vorbis_I_spec.html#x1-630004.2.2
        let identification_header = headers[0];
        if identification_header.len() < IDENTIFICATION_HEADER_SIZE || !is_header_of_type(identification_header, 1) {
            return Err(DecoderError::corrupted("Vorbis identification header is invalid"));
        }

        let read_u32 = |offset: usize| {
            let mut value: u32 = 0;
            for i in 0..size_of::<u32>() {
                value |= u32::from(identification_header[offset.wrapping_add(i)]) << 8usize.wrapping_mul(i);
            }
            value
        };
        let version = read_u32(7);
        let mut parser = PacketDurationParser {
            samples_per_second: read_u32(12),
            block_sizes: [0; 2],
            mode_count: 0,
            mode_bit_count: 0,
            long_block_modes: 0,
            previous_block_size: 0,
        };
        let block_size_exponents = identification_header[28];
        let short_block_size_exponent = block_size_exponents & 0xF;
        let long_block_size_exponent = block_size_exponents >> 4;
        let header_is_valid = (|| {
            if version != 0 || parser.samples_per_second == 0 {
                return false;
            }
            short_block_size_exponent >= 6
                && long_block_size_exponent <= 13
                && short_block_size_exponent <= long_block_size_exponent
        })();
        if !header_is_valid {
            return Err(DecoderError::corrupted("Vorbis identification header is invalid"));
        }
        parser.block_sizes = [
            (1u32 << short_block_size_exponent) as u16,
            (1u32 << long_block_size_exponent) as u16,
        ];

        // https://xiph.org/vorbis/doc/Vorbis_I_spec.html#x1-650004.2.4
        // The modes end the setup header, but finding them from the front means decoding every codebook, floor, residue
        // and mapping before them. Instead, as FFmpeg and liboggz do, walk back from the framing bit through every run
        // of fields that could be a mode, and take the longest one preceded by a matching mode count.
        let setup_header = headers[2];
        if !is_header_of_type(setup_header, 5) {
            return Err(DecoderError::corrupted("Vorbis setup header is invalid"));
        }

        // Fields are packed from the least significant bit, so reading the reversed bytes from their most significant
        // bit reads each field backwards from its end.
        let mut reversed_setup_header: Vec<u8> = vec![0; setup_header.len()];
        for i in 0..setup_header.len() {
            reversed_setup_header[i] = setup_header[setup_header.len().wrapping_sub(1).wrapping_sub(i)];
        }

        // The mode fields, plus a mode count and the setup header's packet type and signature before them.
        const MINIMUM_BITS_BEFORE_A_MODE: usize = 97;

        let mut reader = BitReader::new(&reversed_setup_header);
        let mut bit_count_through_framing_bit: Option<usize> = None;
        while reader.bits_remaining() > MINIMUM_BITS_BEFORE_A_MODE {
            if reader.read_bit() {
                bit_count_through_framing_bit = Some(reader.bit_position());
                break;
            }
        }
        let Some(bit_count_through_framing_bit) = bit_count_through_framing_bit else {
            return Err(DecoderError::corrupted("Vorbis setup header has no framing bit"));
        };

        let mut candidate_mode_count: u8 = 0;
        while reader.bits_remaining() >= MINIMUM_BITS_BEFORE_A_MODE {
            // Backwards, a mode is its mapping, transform type, window type and block flag. Both types must be zero,
            // and there are at most 64 mappings.
            let mapping = reader.read_bits::<u8>(8);
            let transform_type = reader.read_bits::<u16>(16);
            let window_type = reader.read_bits::<u16>(16);
            if mapping >= MAXIMUM_MODE_COUNT || transform_type != 0 || window_type != 0 {
                break;
            }
            reader.skip_bits(1);
            candidate_mode_count = candidate_mode_count.wrapping_add(1);
            if candidate_mode_count > MAXIMUM_MODE_COUNT {
                break;
            }
            let mut mode_count_reader = reader.clone();
            if u32::from(mode_count_reader.read_bits::<u8>(6)).wrapping_add(1) == u32::from(candidate_mode_count) {
                parser.mode_count = candidate_mode_count;
            }
        }
        if parser.mode_count == 0 {
            return Err(DecoderError::corrupted("Vorbis setup header has no modes"));
        }
        if parser.mode_count > MAXIMUM_SUPPORTED_MODE_COUNT {
            return Err(DecoderError::not_implemented());
        }

        reader = BitReader::new(&reversed_setup_header);
        reader.skip_bits(bit_count_through_framing_bit);
        for mode in (0..parser.mode_count).rev() {
            reader.skip_bits(40);
            if reader.read_bit() {
                parser.long_block_modes |= 1u64 << mode;
            }
        }

        // https://xiph.org/vorbis/doc/Vorbis_I_spec.html#x1-730004.3.1
        // ilog(mode_count - 1), where ilog(0) is 0.
        if parser.mode_count > 1 {
            let value = parser.mode_count.wrapping_sub(1);
            parser.mode_bit_count = u8::BITS.wrapping_sub(value.leading_zeros()) as u8;
        }
        parser.reset();
        Ok(parser)
    }

    pub fn samples_per_second(&self) -> u32 {
        self.samples_per_second
    }

    // A packet's duration depends on the block size of the packet before it.
    pub fn parse_duration_in_samples(
        &mut self,
        cursor: &mut dyn MediaStreamCursor,
        packet_size: usize,
    ) -> DecoderErrorOr<u32> {
        if packet_size == 0 {
            return Ok(0);
        }

        // https://xiph.org/vorbis/doc/Vorbis_I_spec.html#x1-730004.3.1
        let first_byte = cursor.read_value::<u8>(Endianness::Big)?;
        if (first_byte & 1) != 0 {
            return Err(DecoderError::corrupted("Vorbis packet is not an audio packet"));
        }
        let mode = (u32::from(first_byte) >> 1) & ((1u32 << self.mode_bit_count).wrapping_sub(1));
        if mode >= u32::from(self.mode_count) {
            return Err(DecoderError::corrupted("Vorbis packet has an invalid mode"));
        }

        let is_long_block = ((self.long_block_modes >> mode) & 1) != 0;
        let block_size = self.block_sizes[if is_long_block { 1 } else { 0 }];
        let mut previous_block_size = self.previous_block_size;
        if is_long_block {
            let previous_window_flag = (u32::from(first_byte) >> self.mode_bit_count.wrapping_add(1)) & 1;
            previous_block_size = self.block_sizes[previous_window_flag as usize];
        }
        self.previous_block_size = block_size;

        // https://xiph.org/vorbis/doc/Vorbis_I_spec.html#x1-800004.3.8
        // The returned data runs from the center of the previous window to the center of the current one.
        Ok((u32::from(previous_block_size) / 4).wrapping_add(u32::from(block_size) / 4))
    }

    pub fn reset(&mut self) {
        self.previous_block_size = self.block_sizes[0];
    }
}
