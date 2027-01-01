/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The string functions that the ak crate takes from AK, for the programs that do not link AK: the unit tests of most
//! crates, and the tools that a build runs. Each of them includes this file as a module. No string is ever freed here.

use std::collections::HashMap;
use std::sync::atomic::AtomicU32;
use std::sync::{LazyLock, Mutex};

use ak::{Utf16String, Utf16StringDataHeader};

#[unsafe(no_mangle)]
extern "C" fn ladybird_utf16_string_unref(_raw: usize) {}

#[unsafe(no_mangle)]
extern "C" fn ladybird_utf16_string_create_uninitialized(length: usize, has_latin1_storage: bool) -> usize {
    let unit_size = if has_latin1_storage { 1 } else { size_of::<u16>() };
    let size = size_of::<Utf16StringDataHeader>() + length * unit_size;
    let storage = Box::leak(vec![0_u64; size.div_ceil(size_of::<u64>())].into_boxed_slice());
    let header = storage.as_mut_ptr().cast::<Utf16StringDataHeader>();
    // SAFETY: The storage has room for the header, and the alignment of it.
    unsafe {
        header.write(Utf16StringDataHeader {
            reference_count: AtomicU32::new(1),
            length_in_code_units: u32::try_from(length).unwrap(),
            hash: AtomicU32::new(0),
            flags: AtomicU32::new(if has_latin1_storage { 0 } else { ak::HAS_UTF16_STORAGE }),
        });
    }
    header.expose_provenance()
}

fn intern(units: &[u16]) -> usize {
    // A short string or a static string is the same word here as in a browser process, where code knows it by its word.
    if let Ok(string) = String::from_utf16(units)
        && let Some(raw) = ak::utf16_constant_fly_string_raw(&string)
    {
        return raw;
    }

    static FLY_STRINGS: LazyLock<Mutex<HashMap<Vec<u16>, usize>>> = LazyLock::new(Mutex::default);
    let raw = *FLY_STRINGS
        .lock()
        .unwrap()
        .entry(units.to_vec())
        .or_insert_with(|| Utf16String::from_utf16(units).into_raw());
    // SAFETY: The table holds a reference to the string.
    unsafe { ak::reference_utf16_string(raw) };
    raw
}

#[unsafe(no_mangle)]
unsafe extern "C" fn ladybird_utf16_fly_string_from_latin1(data: *const u8, length: usize) -> usize {
    // SAFETY: The caller lends the code units for the call.
    let units = unsafe { ak::slice_from_raw_parts(data, length) };
    intern(&units.iter().copied().map(u16::from).collect::<Vec<_>>())
}

#[unsafe(no_mangle)]
unsafe extern "C" fn ladybird_utf16_fly_string_from_utf16(data: *const u16, length: usize) -> usize {
    // SAFETY: The caller lends the code units for the call.
    intern(unsafe { ak::slice_from_raw_parts(data, length) })
}

#[unsafe(no_mangle)]
unsafe extern "C" fn ladybird_utf16_fly_string_from_utf16_string(raw: usize) -> usize {
    // SAFETY: The caller lends the string for the call.
    intern(&unsafe { Utf16String::from_raw_borrowed(raw) }.to_utf16())
}
