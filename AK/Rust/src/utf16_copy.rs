/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Copy between the one-byte and two-byte representations. A fixed
//! trip count lets the compiler widen or pack whole vectors even for
//! short, unaligned strings. Overlap the last block instead of copying
//! a scalar tail. Both stores put the same values in the overlap.

use core::mem::MaybeUninit;

#[inline]
pub(super) fn native_bytes(units: &[u16]) -> &[[u8; 2]] {
    // SAFETY: Each initialized u16 occupies exactly two bytes. Pairs of
    // bytes have no alignment requirement and borrow the same storage.
    unsafe { crate::slice_from_raw_parts(units.as_ptr().cast(), units.len()) }
}

#[inline(never)]
fn convert_units<Input: Copy, Output: Copy>(
    source: &[Input],
    output: &mut [MaybeUninit<Output>],
    convert: impl Copy + Fn(Input) -> Output,
) {
    #[inline(always)]
    fn copy<const N: usize, Input: Copy, Output: Copy>(
        source: &[Input; N],
        output: &mut [MaybeUninit<Output>; N],
        convert: impl Fn(Input) -> Output,
    ) {
        for (&unit, slot) in source.iter().zip(output) {
            slot.write(convert(unit));
        }
    }

    #[inline(always)]
    fn ends<const N: usize, Input: Copy, Output: Copy>(
        source: &[Input],
        output: &mut [MaybeUninit<Output>],
        convert: impl Copy + Fn(Input) -> Output,
    ) {
        copy(
            source.first_chunk::<N>().unwrap(),
            output.first_chunk_mut().unwrap(),
            convert,
        );
        copy(
            source.last_chunk::<N>().unwrap(),
            output.last_chunk_mut().unwrap(),
            convert,
        );
    }

    let output = &mut output[..source.len()];
    if source.len() >= 32 {
        let bulk = source.len() & !31;
        for (&unit, slot) in source[..bulk].iter().zip(&mut output[..bulk]) {
            slot.write(convert(unit));
        }
        if source.len() != bulk {
            copy(
                source.last_chunk::<32>().unwrap(),
                output.last_chunk_mut().unwrap(),
                convert,
            );
        }
    } else if source.len() >= 16 {
        ends::<16, _, _>(source, output, convert);
    } else if source.len() >= 8 {
        ends::<8, _, _>(source, output, convert);
    } else if source.len() >= 4 {
        ends::<4, _, _>(source, output, convert);
    } else if source.len() >= 2 {
        ends::<2, _, _>(source, output, convert);
    } else if !source.is_empty() {
        output[0].write(convert(source[0]));
    }
}

/// Write one UTF-16 code unit per Latin-1 byte to the start of `output`.
#[inline]
pub fn convert_latin1_to_utf16(bytes: &[u8], output: &mut [MaybeUninit<u16>]) -> usize {
    #[cfg(target_arch = "x86_64")]
    if bytes.len() <= 32 && is_x86_feature_detected!("avx512bw") && is_x86_feature_detected!("avx512vl") {
        // SAFETY: Both required features are present.
        unsafe { widen_short(bytes, output) };
        return bytes.len();
    }
    convert_units(bytes, output, u16::from);
    bytes.len()
}

/// All code units must fit in Latin-1. Store the low bytes in `output`.
#[inline]
pub(super) fn convert_utf16_to_latin1(units: &[u16], output: &mut [MaybeUninit<u8>]) -> usize {
    convert_utf16_ne_bytes_to_latin1(native_bytes(units), output)
}

#[inline]
pub(super) fn convert_utf16_ne_bytes_to_latin1(units: &[[u8; 2]], output: &mut [MaybeUninit<u8>]) -> usize {
    debug_assert!(units.iter().all(|&unit| u16::from_ne_bytes(unit) <= 0xff));
    #[cfg(target_arch = "x86_64")]
    if units.len() <= 32 && is_x86_feature_detected!("avx512bw") {
        // SAFETY: The CPU supports AVX-512BW.
        unsafe { narrow_short(units, output) };
        return units.len();
    }
    convert_units(units, output, |unit| u16::from_ne_bytes(unit) as u8);
    units.len()
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx512bw,avx512vl")]
#[inline]
fn widen_short(bytes: &[u8], output: &mut [MaybeUninit<u16>]) {
    use core::arch::x86_64::*;
    assert!(bytes.len() <= 32 && bytes.len() <= output.len());
    let active = ((1u64 << bytes.len()) - 1) as u32;
    // SAFETY: Only read and write the active lanes, one per input byte.
    unsafe {
        let bytes = _mm256_maskz_loadu_epi8(active, bytes.as_ptr().cast());
        _mm512_mask_storeu_epi16(output.as_mut_ptr().cast(), active, _mm512_cvtepu8_epi16(bytes));
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx512bw")]
#[inline]
fn narrow_short(units: &[[u8; 2]], output: &mut [MaybeUninit<u8>]) {
    use core::arch::x86_64::*;
    assert!(units.len() <= 32 && units.len() <= output.len());
    let active = ((1u64 << units.len()) - 1) as u32;
    // SAFETY: Only read and write the active lanes, one per input unit.
    unsafe {
        let units = _mm512_maskz_loadu_epi16(active, units.as_ptr().cast());
        _mm512_mask_cvtepi16_storeu_epi8(output.as_mut_ptr().cast(), active, units);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Utf16View;

    #[test]
    fn widen_and_narrow_unaligned_slices() {
        let bytes: Vec<_> = (0..=u8::MAX).cycle().take(530).collect();
        let units: Vec<_> = bytes.iter().copied().map(u16::from).collect();
        let mut wide = [MaybeUninit::new(0xffff); 530];
        let mut narrow = [MaybeUninit::new(0); 530];
        for length in 0..=513 {
            let input = &bytes[3..][..length];
            let expected = &units[3..][..length];
            wide.fill(MaybeUninit::new(0xffff));
            narrow.fill(MaybeUninit::new(0x5a));

            assert_eq!(convert_latin1_to_utf16(input, &mut wide[1..]), length);
            assert_eq!(convert_utf16_to_latin1(expected, &mut narrow[7..]), length);
            // SAFETY: All slots were initialized before the conversions.
            let wide = unsafe { wide.assume_init_ref() };
            // SAFETY: All slots were initialized before the conversions.
            let narrow = unsafe { narrow.assume_init_ref() };
            assert_eq!(&wide[1..][..length], expected);
            assert_eq!(&narrow[7..][..length], input);
            assert_eq!(wide[0], 0xffff);
            assert!(wide[1 + length..].iter().all(|&unit| unit == 0xffff));
            assert!(
                narrow[..7]
                    .iter()
                    .chain(&narrow[7 + length..])
                    .all(|&byte| byte == 0x5a)
            );
        }
    }

    #[test]
    fn append_latin1_after_wide_units() {
        let mut output = vec![0x3001, 0xd800];
        Utf16View::Latin1(&[]).append_to(&mut output);
        Utf16View::Latin1(&[0x41, 0, 0x80, 0xff]).append_to(&mut output);
        assert_eq!(output, [0x3001, 0xd800, 0x41, 0, 0x80, 0xff]);
    }
}
