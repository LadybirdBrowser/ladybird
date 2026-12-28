/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::ffi::c_void;

#[unsafe(no_mangle)]
extern "C" fn url_rust_blob_url_entry_unref(_entry: *const c_void) {
    unreachable!("no unit test has a blob URL entry");
}

#[unsafe(no_mangle)]
extern "C" fn ladybird_utf16_fly_string_unref(_raw: usize) {}

#[unsafe(no_mangle)]
extern "C" fn ladybird_utf16_string_unref(_raw: usize) {}

#[unsafe(no_mangle)]
extern "C" fn ladybird_utf16_string_create_uninitialized(length: usize, has_latin1_storage: bool) -> usize {
    // The unref stub above is a no-op, so this allocation lives until the test process exits.
    let unit_size = if has_latin1_storage { 1 } else { size_of::<u16>() };
    let bytes = size_of::<ak::Utf16StringDataHeader>() + length * unit_size;
    let storage = Box::leak(vec![0_u64; bytes.div_ceil(size_of::<u64>())].into_boxed_slice());
    let header = storage.as_mut_ptr().cast::<ak::Utf16StringDataHeader>();
    unsafe {
        header.write(ak::Utf16StringDataHeader {
            reference_count: std::sync::atomic::AtomicU32::new(1),
            length_in_code_units: u32::try_from(length).unwrap(),
            length_in_code_points: std::sync::atomic::AtomicU32::new(u32::MAX),
            hash: std::sync::atomic::AtomicU32::new(0),
            flags: std::sync::atomic::AtomicU32::new(if has_latin1_storage { 0 } else { ak::HAS_UTF16_STORAGE }),
        });
    }
    header as usize
}

#[unsafe(no_mangle)]
unsafe extern "C" fn ladybird_utf16_string_from_utf8(data: *const u8, length: usize) -> usize {
    let text = str::from_utf8(unsafe { ak::slice_from_raw_parts(data, length) }).unwrap();
    ak::Utf16String::from_utf16(&text.encode_utf16().collect::<Vec<_>>()).into_raw()
}

#[unsafe(no_mangle)]
unsafe extern "C" fn ladybird_utf16_fly_string_from_latin1(data: *const u8, length: usize) -> usize {
    let bytes = unsafe { ak::slice_from_raw_parts(data, length) };
    let units: Vec<_> = bytes.iter().copied().map(u16::from).collect();
    unsafe { ladybird_utf16_fly_string_from_utf16(units.as_ptr(), units.len()) }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn ladybird_utf16_fly_string_from_utf16_string(raw: usize) -> usize {
    let units = unsafe { ak::Utf16String::from_raw_borrowed(raw) }
        .to_utf16()
        .into_owned();
    unsafe { ladybird_utf16_fly_string_from_utf16(units.as_ptr(), units.len()) }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn ladybird_utf16_fly_string_from_utf16(data: *const u16, length: usize) -> usize {
    unsafe { libweb_css_syntax::standalone::ladybird_utf16_fly_string_from_utf16(data, length) }
}

#[unsafe(no_mangle)]
extern "C" fn unicode_rust_idna_to_ascii(
    _domain: *const u16,
    _domain_length: usize,
    _options: *const c_void,
    _context: *mut c_void,
    _on_success: unsafe extern "C" fn(*mut c_void, *const u8, usize),
) {
}
