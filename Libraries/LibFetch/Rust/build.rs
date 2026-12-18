/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::env;
use std::error::Error;
use std::path::{Path, PathBuf};

fn main() -> Result<(), Box<dyn Error>> {
    println!("cargo:rerun-if-changed=build.rs");

    // NB: Only LibFetch's copy of the crate, which C++ calls, has the C++ interface.
    if env::var_os("CARGO_FEATURE_CPP").is_none() {
        return Ok(());
    }

    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR")?);
    let out_dir = PathBuf::from(env::var("OUT_DIR")?);
    for (config, source, header) in [
        ("cpp_cbindgen.toml", "src/cpp.rs", "RustFFI.h"),
        (
            "content_blocker_cbindgen.toml",
            "src/content_blocker.rs",
            "ContentBlockerRustFFI.h",
        ),
    ] {
        println!("cargo:rerun-if-changed={config}");
        println!("cargo:rerun-if-changed={source}");
        ladybird_build_support::generate_ffi_header_strict(
            cbindgen::Config::from_file(manifest_dir.join(config))?,
            &[manifest_dir.join(source)],
            &out_dir,
            Path::new(header),
        );
    }
    Ok(())
}
