/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#[cfg(feature = "allocator")]
extern crate ladybird_allocator;

#[path = "../../../RustDemangle.rs"]
mod rust_demangle;

#[path = "../../../RustPanic.rs"]
mod rust_panic;

mod ffi;

pub mod bitmap;

mod bmp;

pub mod exif;
pub use exif::*;

mod gain_map;

pub mod gif;

mod ico;

pub mod image_decoder;

mod jpeg;

mod jpeg_xl;

mod png;

mod tiff;

pub mod webp;
