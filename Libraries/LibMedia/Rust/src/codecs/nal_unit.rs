/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// How the NAL units of an H.264 or H.265 frame are delimited. A container prefixes each with its length, and the byte
// stream format of Annex B puts a start code before each.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum NALUnitFraming {
    #[default]
    LengthPrefixed,
    AnnexB,
}

// H.264 and H.265 configuration records both prefix their stored parameter sets with a 16-bit length.
pub const CONFIGURATION_RECORD_NAL_UNIT_LENGTH_SIZE: u8 = 2;

// Walk length-prefixed NAL units without retaining their backing storage or allocating a collection.
#[derive(Clone)]
pub struct NALUnitIterator<'a> {
    remaining_data: &'a [u8],
    length_size: u8,
    has_error: bool,
}

impl<'a> NALUnitIterator<'a> {
    pub fn new(data: &'a [u8], length_size: u8) -> Self {
        Self {
            remaining_data: data,
            length_size,
            has_error: !(1..=4).contains(&length_size),
        }
    }

    #[allow(clippy::should_implement_trait)]
    pub fn next(&mut self) -> Option<&'a [u8]> {
        if self.has_error || self.remaining_data.is_empty() {
            return None;
        }
        if self.remaining_data.len() < usize::from(self.length_size) {
            self.has_error = true;
            return None;
        }
        let mut length: u32 = 0;
        for index in 0..self.length_size {
            length = (length << 8) | u32::from(self.remaining_data[usize::from(index)]);
        }
        self.remaining_data = &self.remaining_data[usize::from(self.length_size)..];
        let length = length as usize;
        if length == 0 || length > self.remaining_data.len() {
            self.has_error = true;
            return None;
        }
        let nal_unit = &self.remaining_data[..length];
        self.remaining_data = &self.remaining_data[length..];
        Some(nal_unit)
    }

    pub fn has_error(&self) -> bool {
        self.has_error
    }

    // Empty once a walk has failed, so that a caller cannot resume from an offset the walk never reached.
    pub fn remaining_data(&self) -> &'a [u8] {
        if self.has_error {
            return &[];
        }
        self.remaining_data
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum StartCodeOnly {
    No,
    Yes,
}

// Walk the NAL units of a byte stream in the format of ITU-T H.264 and H.265 Annex B, where each follows a start code.
#[derive(Clone)]
pub struct AnnexBNALUnitIterator<'a> {
    remaining_data: &'a [u8],
}

impl<'a> AnnexBNALUnitIterator<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self { remaining_data: data }
    }

    #[allow(clippy::should_implement_trait)]
    pub fn next(&mut self) -> Option<&'a [u8]> {
        // H.264 (08/2024), B.2: Each NAL unit follows the three bytes 0x000001, and ends where the next three bytes
        // are 0x000000 or 0x000001. Anything else between NAL units is zero bytes.
        loop {
            let Some(start) = Self::find_zero_zero_then(self.remaining_data, StartCodeOnly::Yes) else {
                self.remaining_data = &[];
                return None;
            };
            let data = &self.remaining_data[start.wrapping_add(3)..];
            let end = Self::find_zero_zero_then(data, StartCodeOnly::No).unwrap_or(data.len());
            self.remaining_data = &data[end..];
            if end > 0 {
                return Some(&data[..end]);
            }
        }
    }

    // The position of the first 0x000001, or with StartCodeOnly::No, of the first 0x000000 or 0x000001.
    fn find_zero_zero_then(data: &[u8], start_code_only: StartCodeOnly) -> Option<usize> {
        for index in 0..data.len().saturating_sub(2) {
            if data[index] != 0 || data[index.wrapping_add(1)] != 0 {
                continue;
            }
            if data[index.wrapping_add(2)] == 1
                || (data[index.wrapping_add(2)] == 0 && start_code_only == StartCodeOnly::No)
            {
                return Some(index);
            }
        }
        None
    }
}

// The frame's NAL units, each following a four-byte length in place of a start code.
pub fn length_prefixed_frame_from_annex_b(annex_b_frame: &[u8]) -> Box<[u8]> {
    const NAL_UNIT_LENGTH_SIZE: usize = 4;
    let mut frame: Vec<u8> = Vec::with_capacity(annex_b_frame.len().wrapping_add(NAL_UNIT_LENGTH_SIZE));
    let mut iterator = AnnexBNALUnitIterator::new(annex_b_frame);
    while let Some(nal_unit) = iterator.next() {
        let size = (nal_unit.len() as u32).to_be_bytes();
        frame.extend_from_slice(&size);
        frame.extend_from_slice(nal_unit);
    }
    frame.into_boxed_slice()
}

#[cfg(test)]
mod tests;
