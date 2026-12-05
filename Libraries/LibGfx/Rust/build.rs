/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::env;
use std::error::Error;
use std::path::PathBuf;

fn main() -> Result<(), Box<dyn Error>> {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR")?);
    let out_dir = PathBuf::from(env::var("OUT_DIR")?);

    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=cbindgen.toml");
    println!("cargo:rerun-if-changed=src");

    cbindgen::generate(manifest_dir).map_or_else(
        |error| match error {
            cbindgen::Error::ParseSyntaxError { .. } => {}
            e => panic!("{e:?}"),
        },
        |bindings| {
            let header_path = out_dir.join("RustFFI.h");
            bindings.write_to_file(&header_path);
        },
    );

    link_harfbuzz_if_asked();

    Ok(())
}

/// The libraries that link this crate link HarfBuzz, but a crate's unit tests link no such library. With the
/// `link-harfbuzz` feature, this links HarfBuzz itself: the one the build system passes in LADYBIRD_HARFBUZZ_LIBRARY, or
/// else the one that a build directory has, or else the system's.
fn link_harfbuzz_if_asked() {
    if env::var_os("CARGO_FEATURE_LINK_HARFBUZZ").is_some() {
        ladybird_build_support::link_library_for_tests(
            "LADYBIRD_HARFBUZZ_LIBRARY",
            &[
                "lib/libharfbuzz.so",
                "lib/libharfbuzz.dylib",
                "lib/libharfbuzz.a",
                "lib/harfbuzz.lib",
            ],
            "harfbuzz",
        );
    }
}
