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
    find_sqlite_for_tests_if_needed();

    // NB: Only LibHTTP's copy of the crate, which C++ calls, has the C++ interface.
    if env::var_os("CARGO_FEATURE_CPP").is_none() {
        return Ok(());
    }

    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR")?);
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

/// The libraries that link this crate link SQLite, but the crate's unit tests link no such library, so the disk cache
/// asks for SQLite itself where it is built for them. This says where that SQLite is: the one the build system passes
/// in LADYBIRD_SQLITE_LIBRARY, or else the one that a build directory has, or else the system's.
fn find_sqlite_for_tests_if_needed() {
    println!("cargo::rerun-if-env-changed=LADYBIRD_SQLITE_LIBRARY");
    if env::var_os("CARGO_FEATURE_DISK_CACHE").is_none() {
        return;
    }

    let library = env::var_os("LADYBIRD_SQLITE_LIBRARY").map(PathBuf::from).or_else(|| {
        ladybird_build_support::find_in_vcpkg_dependencies(&[
            "lib/libsqlite3.so",
            "lib/libsqlite3.dylib",
            "lib/libsqlite3.a",
            "lib/sqlite3.lib",
        ])
    });
    if let Some(library) = library {
        ladybird_build_support::place_library_for_tests(&library);
    }
}
