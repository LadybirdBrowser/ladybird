/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::env;
use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};

fn main() -> Result<(), Box<dyn Error>> {
    println!("cargo:rerun-if-changed=build.rs");

    let out_dir = PathBuf::from(env::var("OUT_DIR")?);
    find_sqlite_for_tests_if_needed(&out_dir);

    // NB: Only LibHTTP's copy of the crate, which C++ calls, has the C++ interface.
    if env::var_os("CARGO_FEATURE_CPP").is_none() {
        return Ok(());
    }

    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR")?);
    println!("cargo:rerun-if-changed=cbindgen.toml");
    println!("cargo:rerun-if-changed=src/ffi.rs");

    let config = cbindgen::Config::from_file(manifest_dir.join("cbindgen.toml"))?;
    cbindgen::Builder::new()
        .with_config(config)
        .with_src(manifest_dir.join("src/ffi.rs"))
        .generate()?
        .write_to_file(out_dir.join("RustFFI.h"));
    Ok(())
}

/// The libraries that link this crate link SQLite, but the crate's unit tests link no such library, so the disk cache
/// asks for SQLite itself where it is built for them. This says where that SQLite is: the one the build system passes
/// in LADYBIRD_SQLITE_LIBRARY, or else the one that a build directory has, or else the system's.
fn find_sqlite_for_tests_if_needed(out_dir: &Path) {
    println!("cargo::rerun-if-env-changed=LADYBIRD_SQLITE_LIBRARY");
    if env::var_os("CARGO_FEATURE_DISK_CACHE").is_none() {
        return;
    }

    let library = env::var_os("LADYBIRD_SQLITE_LIBRARY")
        .map(PathBuf::from)
        .or_else(find_sqlite_in_build_directories);
    let Some(library) = library else {
        return;
    };
    println!("cargo::rerun-if-changed={}", library.display());

    // NB: Cargo only lets binaries it runs find shared libraries that are in its target directory, so the library and
    //     the files it loads from at runtime are linked or copied there.
    let Some(file_name) = library.file_name().and_then(|name| name.to_str()) else {
        return;
    };
    let stem = file_name.split('.').next().unwrap_or(file_name);
    let Some(directory) = library.parent() else {
        return;
    };
    for entry in fs::read_dir(directory).into_iter().flatten().flatten() {
        let entry_name = entry.file_name();
        if entry_name
            .to_str()
            .is_some_and(|entry_name| entry_name.starts_with(&format!("{stem}.")))
        {
            place(&entry.path(), &out_dir.join(entry_name));
        }
    }
    println!("cargo::rustc-link-search=native={}", out_dir.display());
}

// The vcpkg triplets that hold libraries for the target, such as x64-linux-dynamic for x86_64 Linux.
fn is_triplet_for_target(triplet: &str) -> bool {
    let arch = match env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("x86_64") => "x64",
        Ok("aarch64") => "arm64",
        Ok("x86") => "x86",
        Ok("arm") => "arm",
        _ => return false,
    };
    let os = match env::var("CARGO_CFG_TARGET_OS").as_deref() {
        Ok("macos") => "osx".to_owned(),
        Ok(os) => os.to_owned(),
        Err(_) => return false,
    };
    triplet == format!("{arch}-{os}") || triplet.starts_with(&format!("{arch}-{os}-"))
}

// The SQLite of the vcpkg dependencies of a build directory for the target, such as Build/release.
fn find_sqlite_in_build_directories() -> Option<PathBuf> {
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .ok()?;
    let mut candidates = Vec::new();
    for build in fs::read_dir(workspace.join("Build")).ok()?.flatten() {
        let Ok(triplets) = fs::read_dir(build.path().join("vcpkg_installed")) else {
            continue;
        };
        for triplet in triplets.flatten() {
            if !triplet.file_name().to_str().is_some_and(is_triplet_for_target) {
                continue;
            }
            for name in ["libsqlite3.so", "libsqlite3.dylib", "libsqlite3.a", "sqlite3.lib"] {
                let path = triplet.path().join("lib").join(name);
                if path.exists() {
                    candidates.push(path);
                }
            }
        }
    }
    candidates.sort();
    candidates.into_iter().next()
}

fn place(source: &Path, destination: &Path) {
    let _ = fs::remove_file(destination);
    #[cfg(unix)]
    let placed = std::os::unix::fs::symlink(source, destination);
    #[cfg(not(unix))]
    let placed = fs::copy(source, destination).map(|_| ());
    placed.unwrap_or_else(|error| panic!("Placing {} in {}: {error}", source.display(), destination.display()));
}
