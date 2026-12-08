/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

pub trait BitReaderValue: Copy {
    const BITS: u32;

    fn from_bits(bits: u64) -> Self;
}

macro_rules! impl_bit_reader_value {
    ($($type:ty),*) => {
        $(
            impl BitReaderValue for $type {
                const BITS: u32 = <$type>::BITS;

                fn from_bits(bits: u64) -> Self {
                    bits as $type
                }
            }
        )*
    };
}

impl_bit_reader_value!(u8, u16, u32, u64);

pub trait ReadBits {
    fn read_bits<T: BitReaderValue>(&mut self, count: usize) -> T;
    fn read_bit(&mut self) -> bool;
}

// Reads big-endian bit fields from a bounded in-memory bitstream. A read past the end of the data
// consumes the remainder, yields zero, and latches the reader into an overrun state, so a parse
// checks has_overrun() once at the end instead of testing every field it reads.
#[derive(Clone)]
pub struct BitReader<'a> {
    data: &'a [u8],
    bit_position: usize,
    has_overrun: bool,
}

impl<'a> BitReader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            bit_position: 0,
            has_overrun: false,
        }
    }

    pub fn read_bits<T: BitReaderValue>(&mut self, count: usize) -> T {
        assert!(count <= T::BITS as usize);
        let mut count = count;
        if count > self.bits_remaining() {
            self.bit_position = self.total_bit_count();
            self.has_overrun = true;
            return T::from_bits(0);
        }

        let mut result: u64 = 0;
        while count > 0 {
            let bits_left_in_byte = 8usize.wrapping_sub(self.bit_position % 8);
            let bits_to_take = count.min(bits_left_in_byte);
            let byte = u32::from(self.data[self.bit_position / 8]);
            let chunk =
                (byte >> bits_left_in_byte.wrapping_sub(bits_to_take)) & ((1u32 << bits_to_take).wrapping_sub(1));
            result = (result << bits_to_take) | u64::from(chunk);
            self.bit_position = self.bit_position.wrapping_add(bits_to_take);
            count = count.wrapping_sub(bits_to_take);
        }
        T::from_bits(result)
    }

    pub fn read_bit(&mut self) -> bool {
        self.read_bits::<u8>(1) != 0
    }

    pub fn read_exp_golomb(&mut self) -> u64 {
        const MAXIMUM_LEADING_ZERO_COUNT: usize = 32;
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
        (1u64 << leading_zero_count)
            .wrapping_sub(1)
            .wrapping_add(self.read_bits::<u64>(leading_zero_count))
    }

    pub fn read_leb128(&mut self) -> u64 {
        const MAXIMUM_BYTE_COUNT: usize = 8;
        let mut value: u64 = 0;
        for index in 0..MAXIMUM_BYTE_COUNT {
            let byte = self.read_bits::<u8>(8);
            value |= u64::from(byte & 0x7f) << (index.wrapping_mul(7));
            if (byte & 0x80) == 0 {
                return value;
            }
        }
        // The last byte a value may take says that another follows, which makes the value malformed.
        self.has_overrun = true;
        0
    }

    pub fn skip_bits(&mut self, count: usize) {
        if count > self.bits_remaining() {
            self.bit_position = self.total_bit_count();
            self.has_overrun = true;
            return;
        }
        self.bit_position = self.bit_position.wrapping_add(count);
    }

    pub fn align_to_byte(&mut self) {
        self.skip_bits(8usize.wrapping_sub(self.bit_position % 8) % 8);
    }

    pub fn bit_position(&self) -> usize {
        self.bit_position
    }

    pub fn bits_remaining(&self) -> usize {
        self.total_bit_count().wrapping_sub(self.bit_position)
    }

    pub fn has_overrun(&self) -> bool {
        self.has_overrun
    }

    fn total_bit_count(&self) -> usize {
        self.data.len().wrapping_mul(8)
    }
}
impl ReadBits for BitReader<'_> {
    fn read_bits<T: BitReaderValue>(&mut self, count: usize) -> T {
        BitReader::read_bits(self, count)
    }

    fn read_bit(&mut self) -> bool {
        BitReader::read_bit(self)
    }
}

#[cfg(test)]
mod tests;
