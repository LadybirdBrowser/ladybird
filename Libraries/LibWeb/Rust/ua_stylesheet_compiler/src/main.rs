/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::collections::HashMap;
use std::env;
use std::ffi::c_void;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::AtomicU32;
use std::sync::{LazyLock, Mutex};

// Host stubs for the C++ symbols referenced by libweb_rust's transitive Rust dependencies.
// Only `ladybird_utf16_fly_string_from_utf16` is actually called during UA stylesheet parsing.
#[unsafe(no_mangle)]
unsafe extern "C" fn ladybird_utf16_fly_string_from_utf16(data: *const u16, length: usize) -> usize {
    #[repr(C, align(8))]
    struct Header {
        references: AtomicU32,
        length: u32,
        code_points: AtomicU32,
        hash: AtomicU32,
        flags: AtomicU32,
        reserved: u32,
    }
    const _: () = assert!(size_of::<Header>() == 24);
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
                references: AtomicU32::new(1),
                length: u32::try_from(length).unwrap(),
                code_points: AtomicU32::new(u32::MAX),
                hash: AtomicU32::new(0),
                flags: AtomicU32::new(1),
                reserved: 0,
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

#[unsafe(no_mangle)]
extern "C" fn ladybird_utf16_string_unref(_raw: usize) {}

#[unsafe(no_mangle)]
extern "C" fn ladybird_utf16_fly_string_unref(_raw: usize) {}

#[unsafe(no_mangle)]
extern "C" fn url_rust_blob_url_entry_unref(_raw: *const c_void) {}

#[unsafe(no_mangle)]
extern "C" fn unicode_rust_idna_to_ascii(_input: *const u16, _length: usize, _out: *mut c_void) -> bool {
    unreachable!("UA stylesheet compiler does not use IDNA")
}

#[unsafe(no_mangle)]
extern "C" fn ladybird_gfx_decoded_image_frame_release(_raw: *const c_void) {}

#[unsafe(no_mangle)]
extern "C" fn ladybird_gfx_process_typeface_destroyed(_typeface_id: u64) {}

#[unsafe(no_mangle)]
extern "C" fn ladybird_gfx_font_data_backing_release(_raw: *const c_void) {}

#[unsafe(no_mangle)]
extern "C" fn ladybird_gfx_rasterizer_data_destroy(_raw: *mut c_void) {}

// The workspace tests link HarfBuzz through libgfx_rust, so these stubs would clash with the static library.
#[cfg(not(test))]
#[unsafe(no_mangle)]
extern "C" fn hb_font_destroy(_raw: *mut c_void) {}

#[cfg(not(test))]
#[unsafe(no_mangle)]
extern "C" fn hb_face_destroy(_raw: *mut c_void) {}

#[unsafe(no_mangle)]
extern "C" fn unicode_layout_segmenter_destroy(_raw: *const c_void) {}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.len() != 5 {
        eprintln!(
            "Usage: ua_stylesheet_compiler <Default.css> <QuirksMode.css> <MathML/Default.css> <SVG/Default.css> <output.rs>"
        );
        std::process::exit(1);
    }

    let read = |path: &str| -> String {
        fs::read_to_string(path).unwrap_or_else(|error| panic!("failed to read {path}: {error}"))
    };

    let default_css = read(&args[0]);
    let quirks_mode_css = read(&args[1]);
    let mathml_css = read(&args[2]);
    let svg_css = read(&args[3]);
    let output_path = PathBuf::from(&args[4]);

    let generated =
        libweb_rust::ua_stylesheets::compile_ua_stylesheets(&default_css, &quirks_mode_css, &mathml_css, &svg_css);

    if let Some(parent) = output_path.parent() {
        fs::create_dir_all(parent)
            .unwrap_or_else(|error| panic!("failed to create directory {}: {error}", parent.display()));
    }

    // Avoid rewriting if unchanged so downstream Cargo builds stay cached.
    if fs::read_to_string(&output_path).ok().as_deref() != Some(generated.as_str()) {
        fs::write(&output_path, generated)
            .unwrap_or_else(|error| panic!("failed to write {}: {error}", output_path.display()));
    }
}
