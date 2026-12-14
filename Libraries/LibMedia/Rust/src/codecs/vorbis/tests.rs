/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::readonly_bytes_cursor::ReadonlyBytesCursor;

const SHORT_BLOCK_SIZE_EXPONENT: u8 = 8;
const LONG_BLOCK_SIZE_EXPONENT: u8 = 11;

#[derive(Default)]
struct LeastSignificantBitFirstWriter {
    bytes: Vec<u8>,
    bit_count: usize,
}

impl LeastSignificantBitFirstWriter {
    fn write_bits(&mut self, value: u32, bit_count: usize) {
        for bit_index in 0..bit_count {
            if self.bit_count.is_multiple_of(8) {
                self.bytes.push(0);
            }
            if (value >> bit_index) & 1 != 0 {
                *self.bytes.last_mut().unwrap() |= 1 << (self.bit_count % 8);
            }
            self.bit_count += 1;
        }
    }
}

// Headers in Xiph lacing for a 44.1 kHz stereo stream. The setup header holds nothing before its modes, since the
// parser only reads it from the end.
fn codec_initialization_data(long_block_flags_of_modes: &[bool]) -> Vec<u8> {
    let mut identification_header = vec![0u8; IDENTIFICATION_HEADER_SIZE];
    identification_header[..7].copy_from_slice(b"\x01vorbis");
    identification_header[11] = 2;
    identification_header[12..16].copy_from_slice(&44100u32.to_le_bytes());
    identification_header[28] = (LONG_BLOCK_SIZE_EXPONENT << 4) | SHORT_BLOCK_SIZE_EXPONENT;
    identification_header[29] = 1;

    let comment_header = b"\x03vorbis".to_vec();

    let mut setup_header = LeastSignificantBitFirstWriter::default();
    for &byte in b"\x05vorbis" {
        setup_header.write_bits(u32::from(byte), 8);
    }
    setup_header.write_bits(long_block_flags_of_modes.len() as u32 - 1, 6);
    for &is_long_block in long_block_flags_of_modes {
        setup_header.write_bits(u32::from(is_long_block), 1);
        // The window type, transform type and mapping.
        setup_header.write_bits(0, 16);
        setup_header.write_bits(0, 16);
        setup_header.write_bits(0, 8);
    }
    setup_header.write_bits(1, 1);

    let mut data = vec![2, identification_header.len() as u8, comment_header.len() as u8];
    data.extend_from_slice(&identification_header);
    data.extend_from_slice(&comment_header);
    data.extend_from_slice(&setup_header.bytes);
    data
}

fn duration_in_samples_of_packet(parser: &mut PacketDurationParser, packet: &[u8]) -> DecoderErrorOr<u32> {
    let mut cursor = ReadonlyBytesCursor::new(packet);
    parser.parse_duration_in_samples(&mut cursor, packet.len())
}

#[test]
fn vorbis_setup_header_may_hold_64_modes() {
    let mut long_block_flags_of_modes = [false; 64];
    long_block_flags_of_modes[63] = true;
    let mut parser = PacketDurationParser::create(&codec_initialization_data(&long_block_flags_of_modes)).unwrap();

    // The mode number takes six bits after the packet type, and the previous window flag of a long block follows it.
    let long_block_after_long_block = (1 << 7) | (63 << 1);
    let short_block = 0;
    assert_eq!(
        duration_in_samples_of_packet(&mut parser, &[long_block_after_long_block]).unwrap(),
        1024
    );
    assert_eq!(duration_in_samples_of_packet(&mut parser, &[short_block]).unwrap(), 576);
}
