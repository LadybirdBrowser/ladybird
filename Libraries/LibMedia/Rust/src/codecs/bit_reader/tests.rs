/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;

#[test]
fn reads_fields_across_byte_boundaries() {
    // The bit stream reads 101 1001001 00111110000001.
    let data: [u8; 3] = [0b1011_0010, 0b0100_1111, 0b1000_0001];
    let mut reader = BitReader::new(&data);

    assert_eq!(reader.read_bits::<u8>(3), 0b101);
    assert_eq!(reader.read_bits::<u8>(7), 0b1001001);
    assert_eq!(reader.read_bits::<u16>(14), 0b00111110000001);
    assert_eq!(reader.bits_remaining(), 0);
    assert!(!reader.has_overrun());
}

#[test]
fn reads_the_widest_supported_field() {
    let data: [u8; 8] = [0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef];
    let mut reader = BitReader::new(&data);

    assert_eq!(reader.read_bits::<u64>(64), 0x0123456789abcdef);
    assert!(!reader.has_overrun());
}

#[test]
fn reads_single_bits() {
    let data: [u8; 1] = [0b1010_0000];
    let mut reader = BitReader::new(&data);

    assert!(reader.read_bit());
    assert!(!reader.read_bit());
    assert!(reader.read_bit());
    assert!(!reader.read_bit());
    assert_eq!(reader.bit_position(), 4);
}

#[test]
fn skipping_and_aligning_advance_the_position() {
    let data: [u8; 3] = [0xff, 0b0000_1111, 0xff];
    let mut reader = BitReader::new(&data);

    reader.skip_bits(8);
    assert_eq!(reader.bit_position(), 8);

    reader.read_bits::<u8>(4);
    reader.align_to_byte();
    assert_eq!(reader.bit_position(), 16);

    // Aligning an already-aligned reader does nothing.
    reader.align_to_byte();
    assert_eq!(reader.bit_position(), 16);
    assert!(!reader.has_overrun());
}

#[test]
fn overrunning_reads_latch_and_consume_the_remainder() {
    let data: [u8; 1] = [0xff];
    let mut reader = BitReader::new(&data);

    assert_eq!(reader.read_bits::<u16>(9), 0);
    assert!(reader.has_overrun());
    assert_eq!(reader.bits_remaining(), 0);

    // Later reads keep yielding zero rather than resuming from the unread bits.
    assert_eq!(reader.read_bits::<u8>(1), 0);
    assert!(reader.has_overrun());
}

#[test]
fn overrunning_skips_latch_as_well() {
    let data: [u8; 2] = [0xff, 0xff];
    let mut reader = BitReader::new(&data);

    reader.skip_bits(17);
    assert!(reader.has_overrun());
    assert_eq!(reader.bits_remaining(), 0);
}

#[test]
fn an_empty_reader_overruns_immediately() {
    let mut reader = BitReader::new(&[]);

    assert_eq!(reader.bits_remaining(), 0);
    assert!(!reader.has_overrun());
    assert_eq!(reader.read_bits::<u8>(1), 0);
    assert!(reader.has_overrun());
}

#[test]
fn reading_zero_bits_is_a_no_op() {
    let data: [u8; 1] = [0xff];
    let mut reader = BitReader::new(&data);

    assert_eq!(reader.read_bits::<u8>(0), 0);
    assert_eq!(reader.bit_position(), 0);
    assert!(!reader.has_overrun());
}

#[test]
fn reads_exp_golomb_values() {
    // 1 | 010 | 011 | 00100 | 00101, encoding 0, 1, 2, 3, 4.
    let data: [u8; 3] = [0b1010_0110, 0b0100_0010, 0b1000_0000];
    let mut reader = BitReader::new(&data);

    assert_eq!(reader.read_exp_golomb(), 0);
    assert_eq!(reader.read_exp_golomb(), 1);
    assert_eq!(reader.read_exp_golomb(), 2);
    assert_eq!(reader.read_exp_golomb(), 3);
    assert_eq!(reader.read_exp_golomb(), 4);
    assert!(!reader.has_overrun());
}

#[test]
fn exp_golomb_overruns_on_a_truncated_value() {
    // Eight leading zeroes with no terminating one bit.
    let data: [u8; 1] = [0];
    let mut reader = BitReader::new(&data);

    assert_eq!(reader.read_exp_golomb(), 0);
    assert!(reader.has_overrun());
}

#[test]
fn exp_golomb_overruns_rather_than_shifting_out_of_range() {
    // Thirty-two leading zeroes would make the value exceed what the encoding can represent.
    let data: [u8; 8] = [0, 0, 0, 0, 0x80, 0, 0, 0];
    let mut reader = BitReader::new(&data);

    assert_eq!(reader.read_exp_golomb(), 0);
    assert!(reader.has_overrun());
}

#[test]
fn reads_leb128_values() {
    let single_byte: [u8; 1] = [0x7f];
    assert_eq!(BitReader::new(&single_byte).read_leb128(), 127);

    // 0xe5 0x8e 0x26 encodes 624485.
    let multiple_bytes: [u8; 3] = [0xe5, 0x8e, 0x26];
    let mut reader = BitReader::new(&multiple_bytes);
    assert_eq!(reader.read_leb128(), 624485);
    assert!(!reader.has_overrun());
}

#[test]
fn leb128_stops_after_its_final_byte() {
    let data: [u8; 2] = [0x01, 0xff];
    let mut reader = BitReader::new(&data);

    assert_eq!(reader.read_leb128(), 1);
    assert_eq!(reader.bit_position(), 8);
}

#[test]
fn leb128_whose_last_possible_byte_says_another_follows_is_malformed() {
    let unterminated: [u8; 8] = [0x86, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80];
    let mut reader = BitReader::new(&unterminated);
    assert_eq!(reader.read_leb128(), 0);
    assert!(reader.has_overrun());

    // The same value spread over all eight bytes, with the last one ending it, is still valid.
    let padded: [u8; 8] = [0x86, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x00];
    let mut padded_reader = BitReader::new(&padded);
    assert_eq!(padded_reader.read_leb128(), 6);
    assert!(!padded_reader.has_overrun());
}
