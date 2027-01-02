/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// The unit tests link through it what the libraries that link the crate link it with.
#[cfg(test)]
use ladybird_test_links as _;

#[cfg(feature = "allocator")]
extern crate ladybird_allocator;

#[path = "../../../RustDemangle.rs"]
mod rust_demangle;

#[path = "../../../RustPanic.rs"]
mod rust_panic;

pub mod bsp_tree;
pub mod color;
pub mod corner_radii;
pub mod face;
pub mod face_font;
pub mod filter;
pub mod font;
mod font_capitals;
pub mod font_data;
pub mod font_database;
mod font_metrics;
#[cfg(feature = "fontconfig")]
pub mod fontconfig;
pub mod geometry;
mod glyph_ink;
mod glyph_nesting;
mod harfbuzz;
pub mod image_frame;
pub mod ipc;
pub mod math_table;
pub mod matrix;
pub mod paint_enums;
pub mod path;
pub mod png_encoder;
pub mod sfnt;
mod simd;
#[cfg(test)]
#[path = "../../../../AK/Rust/strings_without_ak.rs"]
mod strings_without_ak;
// NB: LibGfx's copy of the crate has this on every platform. Another copy has it where nothing in it depends on the
//     features of the crate.
#[cfg(any(
    feature = "fontconfig",
    feature = "direct-write",
    feature = "core-text",
    target_os = "android",
    test
))]
pub mod system_fonts;
pub mod text_layout;
mod text_shaping;
pub mod trigonometry;
pub mod typeface;
pub mod typeface_source;
pub mod woff;
pub mod woff2;
pub mod yuv;

#[cfg(any(
    feature = "fontconfig",
    feature = "direct-write",
    feature = "core-text",
    target_os = "android",
    test
))]
use system_fonts::ipc_types;

pub use color::*;
pub use corner_radii::*;
pub use geometry::*;
pub use matrix::*;
pub use paint_enums::*;

/// Reports this copy of the crate to LibGfx.
///
/// The crate is compiled into more than one library, so there is more than one of everything in
/// it. That is only a problem for state, which is why none of it lives here (see
/// `LibGfx/RustProcessState.cpp`), but a test should be able to prove that the shared state is not
/// one of the copies. Each copy has a marker of its own, and registering its address is how LibGfx
/// counts them.
///
/// `MARKER` is immutable and per copy on purpose.
#[unsafe(no_mangle)]
pub extern "C" fn ladybird_gfx_register_rust_crate_copy() {
    static MARKER: u8 = 0;
    // SAFETY: The address of a `static` outlives the process.
    unsafe { ladybird_gfx_process_note_crate_copy((&raw const MARKER).cast()) };
}

unsafe extern "C" {
    fn ladybird_gfx_process_note_crate_copy(marker: *const std::ffi::c_void);
}

// The handles that layout and painting keep in their output, so that output can cross threads.
const _: () = {
    const fn assert_send_and_sync<T: Send + Sync>() {}
    assert_send_and_sync::<font::FontHandle>();
    assert_send_and_sync::<path::Path>();
    assert_send_and_sync::<image_frame::ImageFrameHandle>();
    assert_send_and_sync::<text_layout::GlyphBuffer>();
    assert_send_and_sync::<text_layout::SharedShape>();
};
