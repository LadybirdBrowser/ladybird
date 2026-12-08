/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::codecs::bit_reader::{BitReaderValue, ReadBits};

// Reads a raw byte sequence payload, the form H.264 and H.265 parameter sets take once the emulation prevention
// bytes padding their 0x000000 through 0x000003 sequences are dropped. Overrun latches as it does in BitReader, so
// a parse checks has_overrun() once at the end rather than testing every field.
#[derive(Clone)]
pub struct RBSPBitReader<'a> {
    data: &'a [u8],
    byte_index: usize,
    bit_offset: u8,
    preceding_zero_byte_count: u8,
    has_overrun: bool,
}

impl<'a> RBSPBitReader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            byte_index: 0,
            bit_offset: 0,
            preceding_zero_byte_count: 0,
            has_overrun: false,
        }
    }

    pub fn read_bits<T: BitReaderValue>(&mut self, count: usize) -> T {
        assert!(count <= T::BITS as usize);
        let mut count = count;

        let mut result: u64 = 0;
        while count > 0 {
            if self.byte_index >= self.data.len() {
                self.has_overrun = true;
                return T::from_bits(0);
            }

            let bits_left_in_byte = 8usize.wrapping_sub(usize::from(self.bit_offset));
            let bits_to_take = count.min(bits_left_in_byte);
            let byte = self.data[self.byte_index];
            let chunk = (u32::from(byte) >> bits_left_in_byte.wrapping_sub(bits_to_take))
                & ((1u32 << bits_to_take).wrapping_sub(1));
            result = (result << bits_to_take) | u64::from(chunk);

            self.bit_offset = self.bit_offset.wrapping_add(bits_to_take as u8);
            count = count.wrapping_sub(bits_to_take);
            if self.bit_offset == 8 {
                self.advance_to_next_byte(byte);
            }
        }
        T::from_bits(result)
    }

    pub fn read_bit(&mut self) -> bool {
        self.read_bits::<u8>(1) != 0
    }

    pub fn skip_bits(&mut self, mut count: usize) {
        while count > 0 {
            let bits_to_skip = count.min(8);
            self.read_bits::<u8>(bits_to_skip);
            count = count.wrapping_sub(bits_to_skip);
        }
    }

    // ue(v), an Exp-Golomb coded unsigned integer.
    pub fn read_unsigned_exp_golomb(&mut self) -> u32 {
        const MAXIMUM_LEADING_ZERO_COUNT: usize = 31;
        let mut leading_zero_count: usize = 0;
        while !self.read_bit() {
            if self.has_overrun {
                return 0;
            }
            leading_zero_count = leading_zero_count.wrapping_add(1);
            if leading_zero_count == MAXIMUM_LEADING_ZERO_COUNT {
                self.has_overrun = true;
                return 0;
            }
        }
        (1u32 << leading_zero_count)
            .wrapping_sub(1)
            .wrapping_add(self.read_bits::<u32>(leading_zero_count))
    }

    // se(v), which maps the unsigned code to 0, 1, -1, 2, -2 and so on.
    pub fn read_signed_exp_golomb(&mut self) -> i32 {
        let code = self.read_unsigned_exp_golomb();
        let magnitude = (code.wrapping_add(1) / 2) as i32;
        if code.is_multiple_of(2) {
            return magnitude.wrapping_neg();
        }
        magnitude
    }

    pub fn has_overrun(&self) -> bool {
        self.has_overrun
    }

    // The emulation prevention bytes left to skip count as well, so this is at least the count of RBSP bytes left.
    pub fn remaining_byte_count(&self) -> usize {
        self.data.len().wrapping_sub(self.byte_index)
    }

    fn advance_to_next_byte(&mut self, consumed_byte: u8) {
        const EMULATION_PREVENTION_BYTE: u8 = 0x03;

        self.bit_offset = 0;
        self.byte_index = self.byte_index.wrapping_add(1);
        self.preceding_zero_byte_count = if consumed_byte == 0 {
            self.preceding_zero_byte_count.wrapping_add(1)
        } else {
            0
        };

        if self.preceding_zero_byte_count < 2 || self.byte_index >= self.data.len() {
            return;
        }
        if self.data[self.byte_index] == EMULATION_PREVENTION_BYTE {
            self.byte_index = self.byte_index.wrapping_add(1);
            self.preceding_zero_byte_count = 0;
        }
    }
}

impl ReadBits for RBSPBitReader<'_> {
    fn read_bits<T: BitReaderValue>(&mut self, count: usize) -> T {
        RBSPBitReader::read_bits(self, count)
    }

    fn read_bit(&mut self) -> bool {
        RBSPBitReader::read_bit(self)
    }
}
