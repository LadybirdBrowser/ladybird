/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::env;
use std::error::Error;
use std::path::PathBuf;

#[allow(dead_code)]
#[path = "../build.rs"]
mod libweb_rust_build;

#[allow(dead_code)]
#[path = "../../CSS/Parser/Rust/build.rs"]
mod libweb_css_parser_build;

#[allow(dead_code)]
#[path = "../../../LibMediaClient/Rust/build.rs"]
mod libmediaclient_rust_build;

#[allow(dead_code)]
#[path = "../../../LibScreenCapture/Rust/build.rs"]
mod libscreencapture_rust_build;

fn main() -> Result<(), Box<dyn Error>> {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR")?);
    let out_dir = PathBuf::from(env::var("OUT_DIR")?);
    let libweb_rust_directory = manifest_dir.parent().ok_or("libweb_rust directory")?;
    let libweb_directory = libweb_rust_directory.parent().ok_or("LibWeb directory")?;
    let libraries_directory = libweb_directory.parent().ok_or("Libraries directory")?;

    ladybird_build_support::generate_ffi_header_of_crate(
        &libweb_directory.join("HTML/Parser/Rust"),
        "HTMLTokenizerRustFFI.h",
    );
    ladybird_build_support::generate_ffi_header_of_crate(&libweb_directory.join("WebAudio/Rust"), "WebAudio/RustFFI.h");
    ladybird_build_support::generate_ffi_header_of_crate(&libraries_directory.join("LibFetch/Rust"), "Fetch/RustFFI.h");
    libmediaclient_rust_build::generate_ffi_header(&libraries_directory.join("LibMediaClient/Rust"), &out_dir);
    libscreencapture_rust_build::generate_ffi_header(&libraries_directory.join("LibScreenCapture/Rust"), &out_dir);
    libweb_css_parser_build::generate_selector_pseudo_types(&libweb_directory.join("CSS/Parser/Rust"), &out_dir)?;
    libweb_rust_build::generate_ffi_headers(libweb_rust_directory, &out_dir)
}
