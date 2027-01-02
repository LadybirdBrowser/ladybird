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

    let out_dir = PathBuf::from(env::var("OUT_DIR")?);

    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR")?);

    if env::var_os("CARGO_FEATURE_IPC").is_some() {
        let definitions = [
            "Cache/DiskCacheSettings",
            "Cookie/Cookie",
            "Cookie/ParsedCookie",
            "HSTS/ParsedHSTSPolicy",
            "Header",
            "Proxy",
        ];
        ladybird_build_support::generate_ipc_rust_modules(definitions.map(|definition| {
            let name = definition.rsplit('/').next().unwrap();
            (
                manifest_dir.join(format!("../{definition}.ipc")),
                out_dir.join(format!("{name}.rs")),
            )
        }))?;
    }

    // NB: Only LibHTTP's copy of the crate, which C++ calls, has the C++ interface.
    if env::var_os("CARGO_FEATURE_CPP").is_none() {
        return Ok(());
    }

    println!("cargo:rerun-if-changed=cbindgen.toml");
    println!("cargo:rerun-if-changed=src/ffi.rs");

    let config = cbindgen::Config::from_file(manifest_dir.join("cbindgen.toml"))?;
    ladybird_build_support::generate_ffi_header_strict(
        config,
        &[manifest_dir.join("src/ffi.rs")],
        &out_dir,
        Path::new("RustFFI.h"),
    );
    Ok(())
}
