/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::collections::HashMap;
use std::sync::atomic::AtomicU32;
use std::sync::{LazyLock, Mutex};

/// # Safety
/// `data` must hold `length` readable UTF-16 code units.
#[cfg_attr(test, unsafe(no_mangle))]
pub unsafe extern "C" fn ladybird_utf16_fly_string_from_utf16(data: *const u16, length: usize) -> usize {
    use ak::Utf16StringDataHeader as Header;

    let units = unsafe { ak::slice_from_raw_parts(data, length) };
    // A short string or a static string is the same word here as in a browser process, which lets the parser tell a
    // name it knows by its word.
    if units.iter().all(|&unit| unit < 0x80) {
        let ascii: String = units.iter().map(|&unit| char::from(unit as u8)).collect();
        if let Some(raw) = ak::utf16_constant_fly_string_raw(&ascii) {
            return raw;
        }
    }
    // The storage of each fly string, by its code units.
    type FlyStrings = HashMap<Box<[u16]>, Box<[u64]>>;
    static FLY_STRINGS: LazyLock<Mutex<FlyStrings>> = LazyLock::new(|| Mutex::new(HashMap::new()));
    let mut strings = FLY_STRINGS.lock().unwrap();
    if !strings.contains_key(units) {
        let bytes = size_of::<Header>().checked_add(size_of_val(units)).unwrap();
        let mut storage = vec![0_u64; bytes.div_ceil(size_of::<u64>())].into_boxed_slice();
        unsafe {
            storage.as_mut_ptr().cast::<Header>().write(Header {
                reference_count: AtomicU32::new(1),
                length_in_code_units: u32::try_from(length).unwrap(),
                hash: AtomicU32::new(0),
                flags: AtomicU32::new(ak::HAS_UTF16_STORAGE),
            });
            storage
                .as_mut_ptr()
                .cast::<Header>()
                .add(1)
                .cast::<u16>()
                .copy_from_nonoverlapping(units.as_ptr(), length);
        }
        strings.insert(units.into(), storage);
    }
    let raw = strings[units].as_ptr() as usize;
    unsafe { ak::reference_utf16_string(raw) };
    raw
}

#[cfg(test)]
#[unsafe(no_mangle)]
extern "C" fn ladybird_utf16_string_unref(_raw: usize) {}

#[cfg(test)]
#[unsafe(no_mangle)]
extern "C" fn ladybird_utf16_fly_string_unref(_raw: usize) {}
