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
    ladybird_build_support::link_ak_for_tests();

    // NB: Only LibFetch's copy of the crate, which C++ calls, has the C++ interface.
    if env::var_os("CARGO_FEATURE_CPP").is_none() {
        return Ok(());
    }

    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR")?);
    let out_dir = PathBuf::from(env::var("OUT_DIR")?);
    for (config, sources, header) in [
        (
            "cpp_cbindgen.toml",
            [
                "src/cpp.rs",
                "src/ffi.rs",
                "src/memory_cache.rs",
                "src/infrastructure/http/request.rs",
                "src/content_security_policy/directives.rs",
            ]
            .as_slice(),
            "RustFFI.h",
        ),
        (
            "content_blocker_cbindgen.toml",
            ["src/content_blocker.rs"].as_slice(),
            "ContentBlockerRustFFI.h",
        ),
    ] {
        println!("cargo:rerun-if-changed={config}");
        for source in sources {
            println!("cargo:rerun-if-changed={source}");
        }
        ladybird_build_support::generate_ffi_header_strict(
            cbindgen::Config::from_file(manifest_dir.join(config))?,
            &sources
                .iter()
                .map(|source| manifest_dir.join(source))
                .collect::<Vec<_>>(),
            &out_dir,
            Path::new(header),
        );
    }
    Ok(())
}
