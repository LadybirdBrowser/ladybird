/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::env;
use std::error::Error;
use std::path::{Path, PathBuf};

// The files that declare the C ABI and the types that cross it as they are.
const FFI_SOURCES: [&str; 4] = ["src/ffi.rs", "src/conversion.rs", "src/input.rs", "src/session.rs"];

fn main() -> Result<(), Box<dyn Error>> {
    ladybird_build_support::find_libyuv_for_tests();
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR")?);
    let out_dir = PathBuf::from(env::var("OUT_DIR")?);
    println!("cargo:rerun-if-changed=cbindgen.toml");
    let sources: Vec<PathBuf> = FFI_SOURCES.iter().map(|source| manifest_dir.join(source)).collect();
    for source in &sources {
        println!("cargo:rerun-if-changed={}", source.display());
    }
    let config = cbindgen::Config::from_file(manifest_dir.join("cbindgen.toml"))?;
    ladybird_build_support::generate_ffi_header(config, &sources, &out_dir, Path::new("RustFFI.h"));
    Ok(())
}
