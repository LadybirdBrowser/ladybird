/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::mem::MaybeUninit;

use crate::unicode_utils::{FIRST_SUPPLEMENTARY_PLANE_CODE_POINT, encode_utf16_surrogate_pair};
use crate::{
    CONTAINS_NON_ASCII, MAX_LENGTH_IN_CODE_UNITS, StorageKind, Utf16String, Utf16StringDataHeader, Utf16View, is_ascii,
    repeat_prefix,
};

// With the discriminant, length and capacity, keep the whole builder
// within four words on 64-bit platforms.
const INLINE_BYTES: usize = 22;
const INLINE_UNITS: usize = INLINE_BYTES / size_of::<u16>();

enum Storage {
    InlineLatin1([MaybeUninit<u8>; INLINE_BYTES]),
    InlineUtf16([MaybeUninit<u16>; INLINE_UNITS]),
    Latin1(Utf16String),
    Utf16(Utf16String),
}

enum Spare<'a> {
    Latin1(&'a mut [MaybeUninit<u8>]),
    Utf16(&'a mut [MaybeUninit<u16>]),
}

/// Collect code units as Latin-1 until one of them requires two bytes.
/// A heap allocation is a uniquely owned string with an initialized prefix.
/// Its header records the capacity, allowing a full allocation to be returned
/// as a string without another copy.
pub struct Utf16StringBuilder {
    length: u32,
    capacity: u32,
    storage: Storage,
}

const _: () = assert!(size_of::<Utf16StringBuilder>() <= 32);

impl Default for Utf16StringBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl Utf16StringBuilder {
    #[inline]
    pub fn new() -> Self {
        Self::with_capacity(0)
    }

    #[inline]
    pub fn with_capacity(capacity: usize) -> Self {
        Self::empty(Storage::InlineLatin1([MaybeUninit::uninit(); INLINE_BYTES]), capacity)
    }

    /// Reserve for an expected two-byte result. This is a hint, so
    /// small strings may still use the inline one-byte buffer.
    #[inline]
    pub fn with_utf16_capacity(capacity: usize) -> Self {
        if capacity > INLINE_UNITS && capacity <= INLINE_BYTES {
            // The width is a prediction. Give a one-byte result a chance
            // to fit in the inline buffer before allocating for wide text.
            return Self::with_capacity(capacity);
        }
        Self::wide(capacity)
    }

    fn wide(capacity: usize) -> Self {
        Self::empty(Storage::InlineUtf16([MaybeUninit::uninit(); INLINE_UNITS]), capacity)
    }

    #[inline]
    fn empty(inline: Storage, capacity: usize) -> Self {
        let (inline_capacity, wide) = match &inline {
            Storage::InlineLatin1(bytes) => (bytes.len(), false),
            Storage::InlineUtf16(units) => (units.len(), true),
            _ => unreachable!(),
        };
        let storage = if capacity <= inline_capacity {
            inline
        } else if wide {
            Storage::Utf16(Utf16String::create_uninitialized(capacity, StorageKind::Utf16))
        } else {
            Storage::Latin1(Utf16String::create_uninitialized(capacity, StorageKind::Ascii))
        };
        Self {
            length: 0,
            capacity: capacity.max(inline_capacity) as u32,
            storage,
        }
    }

    #[inline]
    fn has_latin1_storage(&self) -> bool {
        matches!(self.storage, Storage::InlineLatin1(_) | Storage::Latin1(_))
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.length == 0
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.length as usize
    }

    pub fn truncate(&mut self, length: usize) {
        self.length = self.len().min(length) as u32;
    }

    #[inline]
    pub fn as_view(&self) -> Utf16View<'_> {
        // SAFETY: Each append initializes its units before publishing the new
        // length. Heap storage has the width specified by its storage variant.
        unsafe {
            match &self.storage {
                Storage::InlineLatin1(bytes) => Utf16View::Latin1(bytes[..self.len()].assume_init_ref()),
                Storage::InlineUtf16(units) => Utf16View::Utf16(units[..self.len()].assume_init_ref()),
                Storage::Latin1(string) => {
                    Utf16View::Latin1(crate::slice_from_raw_parts(string.long_storage(), self.len()))
                }
                Storage::Utf16(string) => {
                    Utf16View::Utf16(crate::slice_from_raw_parts(string.long_storage().cast(), self.len()))
                }
            }
        }
    }

    #[inline]
    fn spare(&mut self) -> Spare<'_> {
        self.storage_from(self.len())
    }

    #[inline]
    fn storage_from(&mut self, start: usize) -> Spare<'_> {
        assert!(start <= self.len());
        let length = self.capacity as usize - start;
        // SAFETY: The builder owns the allocation exclusively. The header is
        // aligned to eight bytes and is followed by space for capacity units.
        unsafe {
            match &mut self.storage {
                Storage::InlineLatin1(bytes) => Spare::Latin1(&mut bytes[start..]),
                Storage::InlineUtf16(units) => Spare::Utf16(&mut units[start..]),
                Storage::Latin1(string) => Spare::Latin1(crate::slice_from_raw_parts_mut(
                    string.long_storage().cast::<MaybeUninit<u8>>().add(start),
                    length,
                )),
                Storage::Utf16(string) => Spare::Utf16(crate::slice_from_raw_parts_mut(
                    string.long_storage().cast::<MaybeUninit<u16>>().add(start),
                    length,
                )),
            }
        }
    }

    #[inline(never)]
    fn grow(&mut self, additional: usize, kind: StorageKind) {
        let required = self
            .len()
            .checked_add(additional)
            .expect("UTF-16 string length overflow");
        let widening = kind == StorageKind::Utf16 && self.has_latin1_storage();
        let capacity = if (self.is_empty() || additional >= INLINE_UNITS)
            && matches!(self.storage, Storage::InlineLatin1(_) | Storage::InlineUtf16(_))
        {
            // Leave room for a closing character after a bulk append, even
            // if the input ends at a word boundary. An explicit initial
            // capacity request remains exact.
            let word = if kind == StorageKind::Utf16 {
                size_of::<usize>() / size_of::<u16>()
            } else {
                size_of::<usize>()
            };
            assert!(required <= MAX_LENGTH_IN_CODE_UNITS);
            (required + 1).next_multiple_of(word).min(MAX_LENGTH_IN_CODE_UNITS)
        } else if widening {
            if matches!(self.storage, Storage::Latin1(_)) {
                required.max(self.capacity as usize)
            } else {
                required
            }
        } else {
            let capacity = self.capacity as usize;
            required.max((capacity + capacity / 2).min(MAX_LENGTH_IN_CODE_UNITS))
        };
        let mut next = if kind == StorageKind::Utf16 {
            Self::wide(capacity)
        } else {
            Self::with_capacity(capacity)
        };
        if !self.is_empty() {
            next.copy(self.as_view());
        }
        *self = next;
    }

    #[inline]
    pub fn reserve(&mut self, additional: usize) {
        if additional > (self.capacity - self.length) as usize {
            let kind = if self.has_latin1_storage() {
                StorageKind::Ascii
            } else {
                StorageKind::Utf16
            };
            self.grow(additional, kind);
        }
    }

    #[inline(always)]
    fn reserve_for(&mut self, view: Utf16View<'_>, additional: usize) {
        if self.has_latin1_storage() && !view.fits_in_latin1() {
            self.grow(additional, StorageKind::Utf16);
        } else {
            self.reserve(additional);
        }
    }

    #[inline(always)]
    fn copy(&mut self, view: Utf16View<'_>) {
        let mut output = self.spare();
        output.copy(view);
        self.length += view.len() as u32;
    }
}

impl Spare<'_> {
    fn repeat_prefix(self, prefix_length: usize, total: usize) {
        match self {
            Self::Latin1(bytes) => repeat_prefix(&mut bytes[..total], prefix_length),
            Self::Utf16(units) => repeat_prefix(&mut units[..total], prefix_length),
        }
    }

    #[inline(always)]
    fn copy(&mut self, view: Utf16View<'_>) {
        match (self, view) {
            (Spare::Latin1(out), Utf16View::Latin1(bytes)) => {
                out[..bytes.len()].write_copy_of_slice(bytes);
            }
            (Spare::Utf16(out), Utf16View::Utf16(units)) => {
                out[..units.len()].write_copy_of_slice(units);
            }
            (Spare::Latin1(out), Utf16View::Utf16(units)) => {
                crate::convert_utf16_to_latin1(units, out);
            }
            (Spare::Utf16(out), Utf16View::Latin1(bytes)) => {
                crate::convert_latin1_to_utf16(bytes, out);
            }
        }
    }
}

impl Utf16String {
    /// Build a wide string by mapping each input element to one UTF-16 code unit.
    #[inline]
    pub fn from_utf16_mapping<T: Copy>(input: &[T], map: impl Fn(T) -> u16) -> Self {
        let mut result = Utf16StringBuilder::wide(input.len());
        let Spare::Utf16(output) = result.spare() else {
            unreachable!()
        };
        for (&unit, slot) in input.iter().zip(&mut output[..input.len()]) {
            slot.write(map(unit));
        }
        result.length = input.len() as u32;
        result.into_utf16_string()
    }
}

impl Utf16View<'_> {
    /// Insert the separator at every code unit boundary, including the two ends.
    pub fn insert_at_code_unit_boundaries(self, separator: Utf16View<'_>) -> Utf16String {
        #[inline(always)]
        fn write<T: Copy, U: Copy + From<T>>(unit: T, chunk: &mut [MaybeUninit<U>], separator: &[MaybeUninit<U>]) {
            chunk[0].write(U::from(unit));
            for (slot, &value) in chunk[1..].iter_mut().zip(separator) {
                *slot = value;
            }
        }

        // OPTIMIZATION: With a fixed stride, LLVM can interleave the input and separator
        //               with a single vector store for each group of two, three or four lanes.
        #[inline(always)]
        fn fixed<const STRIDE: usize, T: Copy, U: Copy + From<T>>(input: &[T], output: &mut [MaybeUninit<U>]) {
            let (separator, output) = output.split_at_mut(STRIDE - 1);
            for (&unit, chunk) in input.iter().zip(output.as_chunks_mut::<STRIDE>().0) {
                write(unit, chunk, separator);
            }
        }

        fn interleave<T: Copy, U: Copy + From<T>>(input: &[T], output: &mut [MaybeUninit<U>], width: usize) {
            match width {
                1 => fixed::<2, _, _>(input, output),
                2 => fixed::<3, _, _>(input, output),
                3 => fixed::<4, _, _>(input, output),
                _ => {
                    let (separator, output) = output.split_at_mut(width);
                    for (&unit, chunk) in input.iter().zip(output.chunks_exact_mut(width + 1)) {
                        write(unit, chunk, separator);
                    }
                }
            }
        }

        let width = separator.len();
        let length = self
            .len()
            .checked_mul(width + 1)
            .and_then(|length| length.checked_add(width))
            .expect("UTF-16 string length overflow");
        let mut result = if matches!((self, separator), (Self::Latin1(_), Utf16View::Latin1(_))) {
            Utf16StringBuilder::with_capacity(length)
        } else {
            Utf16StringBuilder::wide(length)
        };
        // Copy or widen the separator once. The rest of the output consists
        // of one group per input unit with a copy of this prefix after it.
        let mut output = result.spare();
        output.copy(separator);
        match (self, output) {
            (Self::Latin1(bytes), Spare::Latin1(output)) => interleave(bytes, output, width),
            (Self::Latin1(bytes), Spare::Utf16(output)) => interleave(bytes, output, width),
            (Self::Utf16(units), Spare::Utf16(output)) => interleave(units, output, width),
            (Self::Utf16(_), Spare::Latin1(_)) => unreachable!(),
        }
        result.length = length as u32;
        result.into_utf16_string()
    }

    /// Remove every occurrence of a code unit, returning None on a miss.
    pub fn remove_code_unit(self, unit: u16) -> Option<Utf16String> {
        let first = self.find_code_unit(unit)?;
        let mut result = match self {
            Self::Latin1(_) => Utf16StringBuilder::with_capacity(self.len() - 1),
            Self::Utf16(_) => Utf16StringBuilder::wide(self.len() - 1),
        };
        // SAFETY: Both cases pass the input and output in the same code unit width.
        let length = unsafe {
            match (self, result.spare()) {
                (Self::Latin1(input), Spare::Latin1(output)) => {
                    copy_without::<u8, 64>(input, output, first, unit as u8)
                }
                (Self::Utf16(input), Spare::Utf16(output)) => copy_without::<u16, 32>(input, output, first, unit),
                _ => unreachable!(),
            }
        };
        result.length = length as u32;
        Some(result.into_utf16_string())
    }

    /// Replace all occurrences of one code unit, returning None if nothing changes.
    pub fn replace_code_unit(self, from: u16, to: u16) -> Option<Utf16String> {
        if from == to {
            return None;
        }
        self.find_code_unit(from)?;

        // A lane always produces one unit. Keep the width checks outside
        // the loop so the comparison and selection can run in parallel.
        let replace = |unit| if unit == from { to } else { unit };
        let bytes = match self {
            Self::Utf16(units) => return Some(Utf16String::from_utf16_mapping(units, replace)),
            Self::Latin1(bytes) if to > 0xff => {
                return Some(Utf16String::from_utf16_mapping(bytes, |byte| replace(u16::from(byte))));
            }
            Self::Latin1(bytes) => bytes,
        };
        let mut result = Utf16StringBuilder::with_capacity(bytes.len());
        let Spare::Latin1(output) = result.spare() else {
            unreachable!()
        };
        for (&unit, slot) in bytes.iter().zip(&mut output[..bytes.len()]) {
            slot.write(if unit == from as u8 { to as u8 } else { unit });
        }
        result.length = bytes.len() as u32;
        Some(result.into_utf16_string())
    }
}

impl Utf16StringBuilder {
    #[inline]
    pub fn append<'a>(&mut self, view: impl Into<Utf16View<'a>>) {
        match view.into() {
            Utf16View::Latin1(bytes) => self.append_latin1(bytes),
            Utf16View::Utf16(units) => self.append_utf16(units),
        }
    }

    pub fn append_latin1(&mut self, source: &[u8]) {
        self.reserve(source.len());
        self.copy(Utf16View::Latin1(source));
    }

    pub fn append_utf16(&mut self, source: &[u16]) {
        let view = Utf16View::Utf16(source);
        self.reserve_for(view, source.len());
        self.copy(view);
    }

    #[inline]
    pub fn append_ascii(&mut self, ascii: &str) {
        self.append_ascii_bytes(ascii.as_bytes());
    }

    #[inline]
    pub fn append_ascii_bytes(&mut self, ascii: &[u8]) {
        debug_assert!(ascii.is_ascii());
        self.append_latin1(ascii);
    }

    pub fn append_repeated_ascii(&mut self, ascii: u8, count: usize) {
        debug_assert!(ascii.is_ascii());
        self.reserve(count);
        match self.spare() {
            Spare::Latin1(bytes) => bytes[..count].fill(MaybeUninit::new(ascii)),
            Spare::Utf16(units) => units[..count].fill(MaybeUninit::new(u16::from(ascii))),
        }
        self.length += count as u32;
    }

    #[inline(always)]
    pub fn append_code_unit(&mut self, unit: u16) {
        if self.length == self.capacity {
            return self.grow_and_push(unit);
        }
        let start = self.len();
        // SAFETY: The builder owns capacity units. The next one is in bounds.
        unsafe {
            match &mut self.storage {
                Storage::Utf16(string) => string.long_storage().cast::<u16>().add(start).write(unit),
                Storage::Latin1(string) if unit <= 0xff => string.long_storage().add(start).write(unit as u8),
                Storage::InlineLatin1(bytes) if unit <= 0xff => {
                    bytes.get_unchecked_mut(start).write(unit as u8);
                }
                Storage::InlineUtf16(units) => {
                    units.get_unchecked_mut(start).write(unit);
                }
                _ => return self.grow_and_push(unit),
            }
        }
        self.length += 1;
    }

    #[inline(never)]
    fn grow_and_push(&mut self, code_unit: u16) {
        let kind = if code_unit <= 0xff && self.has_latin1_storage() {
            StorageKind::Ascii
        } else {
            StorageKind::Utf16
        };
        self.grow(1, kind);
        match self.spare() {
            Spare::Latin1(bytes) => {
                bytes[0].write(code_unit as u8);
            }
            Spare::Utf16(units) => {
                units[0].write(code_unit);
            }
        }
        self.length += 1;
    }

    #[inline]
    pub fn append_code_point(&mut self, code_point: u32) {
        assert!(code_point <= 0x10ffff);
        if code_point < FIRST_SUPPLEMENTARY_PLANE_CODE_POINT {
            self.append_code_unit(code_point as u16);
            return;
        }
        let (high, low) = encode_utf16_surrogate_pair(code_point);
        self.append_utf16(&[high, low]);
    }

    pub fn append_utf8(&mut self, text: &str) {
        use crate::utf16_utf8::decode;
        if is_ascii(text.as_bytes()) {
            self.append_latin1(text.as_bytes());
            return;
        }
        if text.len() <= decode::SHORT_BYTES {
            self.append_utf16(decode::short_units(text, &mut [0; decode::SHORT_BYTES]));
            return;
        }

        let text = decode::Validated::from(text);
        let shape = text.analyze();
        if self.has_latin1_storage() && shape.kind() == StorageKind::Utf16 {
            self.grow(shape.length, StorageKind::Utf16);
        } else {
            self.reserve(shape.length);
        }

        // SAFETY: The destination has space for the complete result of
        // decoding this input, in Latin-1 only when every unit fits.
        let written = unsafe {
            match self.spare() {
                Spare::Latin1(bytes) => text.decode_latin1(bytes),
                Spare::Utf16(units) => text.write_utf16(units, shape),
            }
        };
        assert_eq!(written, shape.length);
        self.length += written as u32;
    }

    pub fn append_repeated<'a>(&mut self, view: impl Into<Utf16View<'a>>, count: usize) {
        let view = view.into();
        let length = view.len().checked_mul(count).expect("UTF-16 string length overflow");
        self.append_repeated_prefix(view, length);
    }

    /// Append exactly `length` code units, repeating the pattern as needed.
    pub fn append_repeated_prefix(&mut self, view: Utf16View<'_>, length: usize) {
        if length <= view.len() {
            return self.append(view.slice(0..length));
        }
        assert!(!view.is_empty());
        self.reserve_for(view, length);
        let mut output = self.spare();
        output.copy(view);
        output.repeat_prefix(view.len(), length);
        self.length += length as u32;
    }

    /// Append the last `length` code units `count` more times.
    pub fn append_copies_of_end(&mut self, length: usize, count: usize) {
        if length == 0 || count == 0 {
            return;
        }

        let start = self.len().checked_sub(length).expect("suffix exceeds string length");
        let additional = length.checked_mul(count).expect("UTF-16 string length overflow");
        self.reserve(additional);
        self.storage_from(start).repeat_prefix(length, length + additional);
        self.length += additional as u32;
    }

    /// Take a snapshot, keeping the builder for subsequent edits.
    pub fn to_utf16_string(&self) -> Utf16String {
        self.as_view().into()
    }

    /// Hand a heap buffer directly to the string if it has at most one
    /// unused word. Copy when narrowing is possible or to release capacity.
    pub fn into_utf16_string(self) -> Utf16String {
        let unused = (self.capacity - self.length) as usize;
        let flags = match &self.storage {
            Storage::Latin1(_) if unused <= size_of::<usize>() => {
                let Utf16View::Latin1(bytes) = self.as_view() else {
                    unreachable!()
                };
                if is_ascii(bytes) { 0 } else { CONTAINS_NON_ASCII }
            }
            Storage::Utf16(_) if unused <= size_of::<usize>() / size_of::<u16>() => {
                let Utf16View::Utf16(units) = self.as_view() else {
                    unreachable!()
                };
                let kind = StorageKind::for_utf16(units);
                if kind != StorageKind::Utf16 {
                    return Utf16String::from_utf16_with_kind(units, kind);
                }
                crate::HAS_UTF16_STORAGE
            }
            _ => return self.to_utf16_string(),
        };
        let (Storage::Latin1(string) | Storage::Utf16(string)) = self.storage else {
            unreachable!()
        };
        // SAFETY: The builder owns this allocation exclusively. The first
        // length units are initialized. No metadata has been cached.
        let header =
            unsafe { &mut *std::ptr::with_exposed_provenance_mut::<Utf16StringDataHeader>(string.raw_identity()) };
        header.length_in_code_units = self.length;
        *header.flags.get_mut() = flags;
        string
    }
}

/// # Safety
///
/// T must be u8 or u16.
unsafe fn copy_without<T: Copy + Eq, const N: usize>(
    input: &[T],
    output: &mut [MaybeUninit<T>],
    first: usize,
    excluded: T,
) -> usize {
    output[..first].write_copy_of_slice(&input[..first]);
    let input = &input[first + 1..];
    let output = &mut output[first..][..input.len()];
    let mut written = 0;
    #[cfg(any(
        target_arch = "x86_64",
        all(target_arch = "aarch64", target_endian = "little", target_feature = "neon")
    ))]
    let input = {
        #[cfg(target_arch = "x86_64")]
        let shuffle = is_x86_feature_detected!("ssse3") && is_x86_feature_detected!("popcnt");
        #[cfg(target_arch = "aarch64")]
        let shuffle = true;
        if shuffle && input.len() >= N {
            let (blocks, tail) = input.as_chunks::<N>();
            // SAFETY: The instructions are available, T is u8 or u16 and the
            //         destination holds the entire unfiltered input.
            written = unsafe { crate::utf16_pack::compact(blocks, output, excluded) };
            tail
        } else {
            input
        }
    };
    for &unit in input {
        output[written].write(unit);
        written += usize::from(unit != excluded);
    }
    first + written
}

#[cfg(all(test, ladybird_links_ak))]
mod tests {
    use super::*;
    use crate::{Utf16FlyString, Utf16StringUnits};

    #[test]
    fn insert_at_every_code_unit_boundary() {
        for length in [0, 1, 3, 7, 8, 10, 11, 12, 21, 22, 23, 31, 32, 63, 64, 65, 257] {
            let bytes: Vec<_> = (0..length).map(|i| (17 * i) as u8).collect();
            let units: Vec<_> = (0..length).map(|i| if i % 2 == 0 { 0xd840 } else { 0xdc00 }).collect();
            for source in [Utf16View::Latin1(&bytes), Utf16View::Utf16(&units)] {
                let narrow = [0, 0xff, b'x', 0x80, b'A'];
                let wide = [0x100, 0xd840, 0xdc00, 0xff, 0];
                for width in 0..=5 {
                    for separator in [Utf16View::Latin1(&narrow[..width]), Utf16View::Utf16(&wide[..width])] {
                        let result = source.insert_at_code_unit_boundaries(separator);
                        let result = Utf16View::from(result.as_units());
                        let stride = width + 1;
                        assert_eq!(result.len(), stride * length + width);
                        for i in 0..result.len() {
                            let expected = if i % stride == width {
                                source.unit(i / stride)
                            } else {
                                separator.unit(i % stride)
                            };
                            assert_eq!(result.unit(i), expected);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn remove_units_at_every_shuffle_position() {
        for mask in 0..256 {
            let bytes: Vec<_> = (0..259)
                .map(|i| {
                    if i == 0 || (mask & (1 << ((i - 1) % 8))) != 0 {
                        0xff
                    } else {
                        (i % 251) as u8
                    }
                })
                .collect();
            let units: Vec<_> = bytes
                .iter()
                .map(|&byte| if byte == 0xff { 0xd840 } else { u16::from(byte) + 0x400 })
                .collect();
            for (input, excluded) in [(Utf16View::Latin1(&bytes), 0xff), (Utf16View::Utf16(&units), 0xd840)] {
                let result = input.remove_code_unit(excluded).unwrap();
                let expected: Vec<_> = (0..input.len())
                    .map(|i| input.unit(i))
                    .filter(|&unit| unit != excluded)
                    .collect();
                assert_eq!(result.to_utf16().as_ref(), expected);
                assert!(input.remove_code_unit(0xdbff).is_none());
            }
        }
    }

    #[test]
    fn replacing_units_preserves_or_changes_storage_width_as_needed() {
        for length in [1, 7, 8, 11, 12, 22, 23, 31, 32, 63, 64, 65, 257] {
            let bytes: Vec<_> = (0..length).map(|i| if i % 3 == 0 { 0xff } else { b'a' }).collect();
            let view = Utf16View::Latin1(&bytes);
            assert!(view.replace_code_unit(0xff, 0xff).is_none());
            assert!(view.replace_code_unit(0x1ff, 0).is_none());
            let ascii = view.replace_code_unit(0xff, 0).unwrap();
            assert!(matches!(ascii.as_units(), Utf16StringUnits::Ascii(_)));
            let wide = view.replace_code_unit(0xff, 0xd800).unwrap();
            let Utf16StringUnits::Utf16(units) = wide.as_units() else {
                panic!("replacing a byte with a surrogate widens the result");
            };
            for (i, &unit) in units.iter().enumerate() {
                assert_eq!(unit, if i % 3 == 0 { 0xd800 } else { u16::from(b'a') });
            }
            let narrow = Utf16View::Utf16(units).replace_code_unit(0xd800, 0xff).unwrap();
            assert!(matches!(narrow.as_units(), Utf16StringUnits::Latin1(result) if result == bytes));
        }
    }

    #[test]
    fn inline_storage_grows_and_widens_without_losing_the_prefix() {
        for length in [0, 1, 7, 11, 12, 21, 22, 23, 32, 63, 512] {
            let bytes: Vec<_> = (0..length).map(|i| (17 * i) as u8).collect();
            for mut builder in [
                Utf16StringBuilder::new(),
                Utf16StringBuilder::with_capacity(length),
                Utf16StringBuilder::with_utf16_capacity(length),
            ] {
                builder.append_latin1(&bytes);
                assert_eq!(builder.as_view(), Utf16View::Latin1(&bytes));
                let prefix = builder.to_utf16_string();
                builder.append_utf16(&[0x100, 0xd800, 0, 0xdfff]);
                builder.append_code_point(0x1f642);
                builder.append_code_point(0xd800);
                builder.append_code_unit(0xff);
                builder.append_ascii("temporary");
                builder.truncate(length + 8);
                builder.append_utf8("café");
                let mut expected = prefix.to_utf16().into_owned();
                expected.extend([0x100, 0xd800, 0, 0xdfff, 0xd83d, 0xde42, 0xd800, 0xff]);
                expected.extend("café".encode_utf16());
                assert_eq!(builder.as_view(), Utf16View::Utf16(&expected));
                assert_eq!(builder.into_utf16_string().to_utf16().as_ref(), expected);
                assert_eq!(prefix.as_units().len(), length);
            }
        }
    }

    #[test]
    fn finishing_transfers_the_allocation_and_publishes_the_final_length() {
        for text in ["a".repeat(75), "é".repeat(75), "雪".repeat(75), "🙂".repeat(38)] {
            let units = text.encode_utf16().collect::<Vec<_>>();
            let capacity = units.len() + 2;
            let mut builder = if text.contains(['雪', '🙂']) {
                Utf16StringBuilder::with_utf16_capacity(capacity)
            } else {
                Utf16StringBuilder::with_capacity(capacity)
            };
            builder.append_utf8(&text);
            builder.append_repeated_ascii(b'!', 2);
            builder.truncate(units.len());
            let (Storage::Latin1(storage) | Storage::Utf16(storage)) = &builder.storage else {
                panic!("expected heap storage");
            };
            let raw = storage.raw_identity();
            let string = builder.into_utf16_string();
            assert_eq!(string.raw_identity(), raw);
            assert_eq!(string.to_utf16().as_ref(), units);
            assert_eq!(string.length_in_code_points(), text.chars().count());
            assert_eq!(Utf16View::from(string.as_units()).to_utf8(), text);
            let atom = Utf16FlyString::from_utf16_string(&string);
            assert_eq!(atom, Utf16FlyString::from_utf16(&units));
        }
    }

    #[test]
    fn truncate_can_remove_all_wide_units() {
        let mut builder = Utf16StringBuilder::with_utf16_capacity(64);
        builder.append_utf8(&"Ê".repeat(63));
        builder.append_code_unit(0xd800);
        builder.truncate(63);
        let string = builder.into_utf16_string();
        let Utf16StringUnits::Latin1(bytes) = string.as_units() else {
            panic!("the remaining units fit in Latin-1");
        };
        assert_eq!(bytes, [0xca; 63]);
    }

    #[test]
    fn repeated_views_fill_the_requested_range_in_both_widths() {
        for pattern in [
            Utf16View::Latin1(b""),
            Utf16View::Latin1(&[0xff]),
            Utf16View::Latin1(b"abc"),
            Utf16View::Utf16(&[0x80, 0xff]),
            Utf16View::Utf16(&[0xdc00, 0x3001, 0xd800]),
        ] {
            for count in [0, 1, 2, 5, 33, 512] {
                for mut builder in [Utf16StringBuilder::new(), Utf16StringBuilder::with_utf16_capacity(40)] {
                    builder.append_code_unit(0x41);
                    builder.append_repeated(Utf16View::Utf16(&[]), usize::MAX);
                    builder.append_repeated(pattern, count);
                    builder.append_code_unit(0);
                    let mut expected = vec![0x41];
                    expected.extend(pattern.to_utf16().repeat(count));
                    expected.push(0);
                    assert_eq!(builder.into_utf16_string().to_utf16().as_ref(), expected);
                }
            }
        }
    }

    #[test]
    fn repeated_prefix_can_end_inside_any_copy() {
        for pattern in [Utf16View::Latin1(b"abc"), Utf16View::Utf16(&[0xdc00, 0x3001, 0xd800])] {
            let repeated = pattern.to_utf16().repeat(5);
            for length in 0..=repeated.len() {
                for mut builder in [Utf16StringBuilder::new(), Utf16StringBuilder::with_utf16_capacity(8)] {
                    builder.append_code_unit(42);
                    builder.append_repeated_prefix(pattern, length);
                    assert_eq!(
                        builder.as_view().slice(1..builder.len()),
                        Utf16View::Utf16(&repeated[..length])
                    );
                }
            }
        }
    }

    #[test]
    fn repeating_the_suffix_preserves_the_prefix_across_growth() {
        for suffix in [[0xff, 0], [0xd800, 0x100]] {
            for count in [0, 1, 2, 33, 512] {
                let mut builder = Utf16StringBuilder::new();
                builder.append_ascii("a");
                builder.append_utf16(&suffix);
                builder.append_copies_of_end(0, usize::MAX);
                builder.append_copies_of_end(suffix.len(), count);
                let mut expected = vec![u16::from(b'a')];
                expected.extend(suffix.repeat(count + 1));
                assert_eq!(builder.as_view(), Utf16View::Utf16(&expected));
            }
        }
    }

    #[test]
    #[should_panic(expected = "UTF-16 string length overflow")]
    fn repeating_the_suffix_checks_the_length_before_growing() {
        let mut builder = Utf16StringBuilder::new();
        builder.append_ascii("ab");
        builder.append_copies_of_end(2, usize::MAX);
    }

    #[test]
    #[should_panic(expected = "UTF-16 string length overflow")]
    fn repeated_views_check_the_length_before_growing() {
        let mut builder = Utf16StringBuilder::new();
        builder.append_repeated(Utf16View::Latin1(b"ab"), usize::MAX);
    }
}
