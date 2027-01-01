/*
 * Copyright (c) 2027-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::mem::MaybeUninit;
use core::ops::ControlFlow;
use core::sync::atomic::Ordering;

use crate::{
    CONTAINS_NON_ASCII, StorageKind, Utf16String, Utf16StringUnits, convert_latin1_to_utf16, convert_utf16_to_latin1,
    string_header,
};

impl Utf16String {
    /// Flattens a binary rope. `length` counts code units, and `halves` returns None for a leaf, whose contents
    /// `units` supplies. Equal nodes must represent the same text, including across walks.
    pub fn from_rope<'a, T: Copy + Eq>(
        root: T,
        length: impl Fn(T) -> usize + Copy,
        halves: impl Fn(T) -> Option<(T, T)> + Copy,
        units: impl Fn(T) -> Utf16StringUnits<'a> + Copy,
    ) -> Self {
        let count = length(root);
        if count < size_of::<usize>() {
            let mut buffer = [MaybeUninit::uninit(); size_of::<usize>() - 1];
            assert!(write(root, &mut buffer[..count], length, halves, units, copy_utf16).is_continue());
            // SAFETY: The walk filled the first count slots.
            return Self::from_utf16(unsafe { buffer[..count].assume_init_ref() });
        }

        // OPTIMIZATION: Write directly into one-byte storage until a code unit rules it out. A slice of a two-byte
        //               string can still fit in one byte per unit.
        {
            let string = Self::create_uninitialized(count, StorageKind::Ascii);
            // SAFETY: The allocation is private and has room for count bytes.
            let output = unsafe { crate::slice_from_raw_parts_mut(string.long_storage().cast(), count) };
            if write(root, output, length, halves, units, copy_latin1).is_continue() {
                // SAFETY: The walk filled the whole allocation, which has no other owners or cached flags.
                unsafe {
                    if !output.assume_init_ref().is_ascii() {
                        string_header(string.0.raw_word())
                            .flags
                            .store(CONTAINS_NON_ASCII, Ordering::Relaxed);
                    }
                }
                return string;
            }
        }

        let string = Self::create_uninitialized(count, StorageKind::Utf16);
        // SAFETY: The allocation is private and has room for count aligned UTF-16 units.
        let output = unsafe { crate::slice_from_raw_parts_mut(string.long_storage().cast(), count) };
        assert!(write(root, output, length, halves, units, copy_utf16).is_continue());
        string
    }
}

#[inline]
fn copy_latin1(piece: Utf16StringUnits<'_>, output: &mut [MaybeUninit<u8>]) -> ControlFlow<()> {
    match piece {
        Utf16StringUnits::Ascii(bytes) | Utf16StringUnits::Latin1(bytes) => {
            output.write_copy_of_slice(bytes);
        }
        Utf16StringUnits::Utf16(units) => {
            if StorageKind::for_utf16(units) == StorageKind::Utf16 {
                return ControlFlow::Break(());
            }
            convert_utf16_to_latin1(units, output);
        }
    }
    ControlFlow::Continue(())
}

#[inline]
fn copy_utf16(piece: Utf16StringUnits<'_>, output: &mut [MaybeUninit<u16>]) -> ControlFlow<()> {
    match piece {
        Utf16StringUnits::Ascii(bytes) | Utf16StringUnits::Latin1(bytes) => {
            convert_latin1_to_utf16(bytes, output);
        }
        Utf16StringUnits::Utf16(units) => {
            output.write_copy_of_slice(units);
        }
    }
    ControlFlow::Continue(())
}

fn write<'a, T: Copy + Eq, U: Copy>(
    mut current: T,
    mut output: &mut [MaybeUninit<U>],
    length: impl Fn(T) -> usize + Copy,
    halves: impl Fn(T) -> Option<(T, T)> + Copy,
    units: impl Fn(T) -> Utf16StringUnits<'a> + Copy,
    copy: impl Fn(Utf16StringUnits<'a>, &mut [MaybeUninit<U>]) -> ControlFlow<()> + Copy,
) -> ControlFlow<()> {
    while let Some((left, right)) = halves(current) {
        if halves(right).is_none() {
            let piece = units(right);
            let start = output
                .len()
                .checked_sub(piece.len())
                .expect("the piece fits in the string");
            let (rest, end) = output.split_at_mut(start);
            copy(piece, end)?;
            output = rest;
            current = left;
        } else if halves(left).is_none() {
            let piece = units(left);
            let (start, rest) = output.split_at_mut(piece.len());
            copy(piece, start)?;
            output = rest;
            current = right;
        } else {
            // Only the shorter half needs a stack frame, so each call at least halves the remaining length.
            let (prefix, suffix) = output.split_at_mut(length(left));
            if left == right {
                assert_eq!(prefix.len(), suffix.len());
                write(left, prefix, length, halves, units, copy)?;
                suffix.copy_from_slice(prefix);
                return ControlFlow::Continue(());
            }
            if prefix.len() < suffix.len() {
                write(left, prefix, length, halves, units, copy)?;
                output = suffix;
                current = right;
            } else {
                write(right, suffix, length, halves, units, copy)?;
                output = prefix;
                current = left;
            }
        }
    }
    let piece = units(current);
    assert_eq!(
        piece.len(),
        output.len(),
        "the pieces add up to the length of the string"
    );
    copy(piece, output)
}

#[cfg(all(test, ladybird_links_ak))]
mod tests {
    use super::*;
    use crate::Utf16StringUnits::{Ascii, Latin1, Utf16};
    use crate::has_short_storage;

    #[test]
    fn rope_contents_and_storage() {
        let pieces = [
            Ascii(b"a"),
            Latin1(&[0xff]),
            Latin1(b"b"),
            Utf16(&[0x100]),
            Utf16(&[0x7f]),
            Utf16(&[0x80]),
            Utf16(&[0xd800, 0xdc00]),
        ];
        let padding = [b'x'; 8];
        for a in pieces {
            for b in pieces {
                for c in pieces {
                    for length in 0..=padding.len() {
                        let input = [a, b, c, Ascii(&padding[..length])];
                        check(&input);
                    }
                }
            }
        }
        check(&[Ascii(b""), Latin1(b""), Utf16(&[])]);
        check(&[
            Ascii(b"a"),
            Latin1(&[0xff]),
            Utf16(&[0xd800]),
            Utf16(&[0xdc00]),
            Ascii(b"xyz"),
        ]);
        check(&[Utf16(&[0x100]), Ascii(b"")]);
        check(&[Ascii(b"a"), Utf16(&[0x100])]);
    }

    fn check(pieces: &[Utf16StringUnits<'_>]) {
        let expected: Vec<_> = pieces
            .iter()
            .flat_map(|piece| (0..piece.len()).map(move |i| piece.code_unit_at(i)))
            .collect();
        let widest = expected.iter().copied().max().unwrap_or(0);
        for shape in 0..3 {
            let string = Utf16String::from_rope(
                (0, pieces.len()),
                |(start, end)| pieces[start..end].iter().map(|part| part.len()).sum(),
                |(start, end)| {
                    (end - start > 1).then(|| {
                        let split = match shape {
                            0 => start + 1,
                            1 => end - 1,
                            _ => usize::midpoint(start, end),
                        };
                        ((start, split), (split, end))
                    })
                },
                |(start, _)| pieces[start],
            );
            assert_eq!(string.to_utf16().as_ref(), expected.as_slice());
            match string.as_units() {
                Ascii(_) => assert!(widest <= 0x7f),
                Latin1(_) => assert!((0x80..=0xff).contains(&widest)),
                Utf16(_) => assert!(widest > 0xff),
            }
            let unit_size = if widest <= 0xff { 1 } else { 2 };
            assert_eq!(
                has_short_storage(string.raw_identity()),
                expected.len() * unit_size < size_of::<usize>()
            );
        }
    }

    #[test]
    fn shared_rope_halves_are_written_once() {
        let visits = std::cell::Cell::new(0);
        let length = 1 << 16;
        let string = Utf16String::from_rope(
            length,
            |n| n,
            |n| (n > 2).then_some((n / 2, n / 2)),
            |_| {
                visits.set(visits.get() + 1);
                Utf16(&[0x61, 0x2192])
            },
        );
        assert!(visits.get() <= 4);
        assert_eq!(
            string.to_utf16().as_ref(),
            [0x61u16, 0x2192].repeat(length / 2).as_slice()
        );
    }

    #[test]
    fn narrow_ropes_need_only_one_walk() {
        let visits = std::cell::Cell::new(0);
        let length = 1 << 16;
        for piece in [Ascii(b"a"), Latin1(&[0xe9]), Utf16(&[0xff])] {
            visits.set(0);
            let string = Utf16String::from_rope(
                length,
                |n| n,
                |n| (n > 1).then_some((1, n - 1)),
                |_| {
                    visits.set(visits.get() + 1);
                    piece
                },
            );
            assert_eq!(visits.get(), length);
            assert_eq!(string.length_in_code_units(), length);
            assert!(string.to_utf16().iter().all(|&unit| unit == piece.code_unit_at(0)));
        }
    }
}
