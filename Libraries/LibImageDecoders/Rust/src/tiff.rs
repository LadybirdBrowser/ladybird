/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

/// A TIFF structure, which EXIF metadata and the index of a multi-picture file are.
pub struct Tiff<'a> {
    data: &'a [u8],
    is_big_endian: bool,
}

impl<'a> Tiff<'a> {
    pub fn new(data: &'a [u8]) -> Option<Self> {
        let is_big_endian = match data.get(..2)? {
            b"II" => false,
            b"MM" => true,
            _ => return None,
        };
        let tiff = Self { data, is_big_endian };
        (tiff.read_u16(2)? == 42).then_some(tiff)
    }

    pub fn read_u16(&self, offset: usize) -> Option<u16> {
        let bytes = *self.data.get(offset..)?.first_chunk()?;
        Some(if self.is_big_endian {
            u16::from_be_bytes(bytes)
        } else {
            u16::from_le_bytes(bytes)
        })
    }

    pub fn read_u32(&self, offset: usize) -> Option<u32> {
        let bytes = *self.data.get(offset..)?.first_chunk()?;
        Some(if self.is_big_endian {
            u32::from_be_bytes(bytes)
        } else {
            u32::from_le_bytes(bytes)
        })
    }

    pub fn main_directory(&self) -> Option<usize> {
        self.read_u32(4).map(|offset| offset as usize)
    }

    /// The first entry with the tag in the directory. An entry is the tag, the type of its values as a u16, their count
    /// as a u32, and four bytes that hold the values or their offset.
    pub fn find_entry(&self, directory: usize, tag: u16) -> Option<usize> {
        const ENTRY_SIZE: usize = 12;
        let entry_count = self.read_u16(directory)? as usize;
        (0..entry_count)
            .map(|index| directory + 2 + index * ENTRY_SIZE)
            .find(|&entry| self.read_u16(entry) == Some(tag))
    }
}
