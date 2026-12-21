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

// The crate's unit tests link libyuv themselves, as no executable does it for them: the one that the build system names
// in LADYBIRD_LIBYUV_LIBRARY, or else the one of a build directory, or else the system's.
fn find_libyuv_for_tests() {
    println!("cargo::rerun-if-env-changed=LADYBIRD_LIBYUV_LIBRARY");
    let library = env::var_os("LADYBIRD_LIBYUV_LIBRARY").map(PathBuf::from).or_else(|| {
        ladybird_build_support::find_in_vcpkg_dependencies(&[
            "lib/libyuv.so",
            "lib/libyuv.dylib",
            "lib/libyuv.a",
            "lib/libyuv.lib",
        ])
    });
    if let Some(library) = library {
        ladybird_build_support::place_library_for_tests(&library);
        // libyuv loads the libjpeg beside it, which the system may not have.
        let libjpeg = library
            .with_file_name("libjpeg")
            .with_extension(library.extension().unwrap_or_default());
        if libjpeg.exists() {
            ladybird_build_support::place_library_for_tests(&libjpeg);
        }
    }
}

fn main() -> Result<(), Box<dyn Error>> {
    find_libyuv_for_tests();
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
