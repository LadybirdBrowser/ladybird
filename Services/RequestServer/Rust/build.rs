/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Generates the Rust side of the endpoints that the service speaks from their definitions.
//!
//! The executable that links this crate links libcurl, OpenSSL, SQLite, and the libraries with the C++ that the crates
//! it depends on lean on, but the crate's unit tests are no such executable. So this also has the unit tests link
//! those libraries themselves: the ones of the build directory that the tests are built in, or else the system's.

use std::env;
use std::error::Error;
use std::path::{Path, PathBuf};

use ladybird_build_support::non_empty_environment_path;

const ENDPOINTS: [&str; 4] = [
    "RequestClient",
    "RequestServer",
    "RequestServerControl",
    "RequestServerControlClient",
];

/// The libraries of ours that hold the C++ that the service calls into, by what follows "liblagom-" in their names.
const OUR_LIBRARIES: [&str; 3] = ["ak", "unicode", "url"];

/// The libraries of others that the service calls into.
const THIRD_PARTY_LIBRARIES: [&str; 3] = ["curl", "sqlite3", "ssl"];

/// The build directory that the crate is built in, such as Build/release, if it is built in one.
fn find_build_directory(out_dir: &Path) -> Option<PathBuf> {
    non_empty_environment_path("LADYBIRD_BUILD_DIRECTORY").or_else(|| {
        out_dir
            .ancestors()
            .find(|directory| {
                ["so", "dylib"]
                    .iter()
                    .any(|extension| directory.join(format!("lib/liblagom-ak.{extension}")).exists())
            })
            .map(Path::to_path_buf)
    })
}

// NB: This is of no consequence to the static library that the service is built as, which links nothing.
fn link_libraries_for_unit_tests(out_dir: &Path) {
    let build_directory = find_build_directory(out_dir);
    let link_directory = |directory: &Path| {
        println!("cargo::rustc-link-search=native={}", directory.display());
        println!("cargo::rustc-link-arg=-Wl,-rpath,{}", directory.display());
    };

    if let Some(build_directory) = &build_directory {
        link_directory(
            &non_empty_environment_path("LADYBIRD_LIBRARY_DIRECTORY").unwrap_or_else(|| build_directory.join("lib")),
        );
        // The build directory has the libraries that it does not take from the system here.
        let vcpkg_directories = std::fs::read_dir(build_directory.join("vcpkg_installed"));
        for triplet in vcpkg_directories.into_iter().flatten().flatten() {
            let directory = triplet.path().join("lib");
            if ["so", "dylib"]
                .iter()
                .any(|extension| directory.join(format!("libcurl.{extension}")).exists())
            {
                link_directory(&directory);
            }
        }
    }

    let ours = OUR_LIBRARIES.iter().map(|library| format!("lagom-{library}"));
    let ours = ours.filter(|_| build_directory.is_some());
    let libraries = ours.chain(THIRD_PARTY_LIBRARIES.iter().map(|library| (*library).to_owned()));

    // NB: Some of these are only reached through another of them, or from a crate that the linker comes to after
    //     them. A linker that drops, as it comes to it, each library that nothing has asked for yet then fails to
    //     find what was asked for later. So they go at the end of the command, and are all kept.
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux") {
        println!("cargo::rustc-link-arg=-Wl,--no-as-needed");
        for library in libraries {
            println!("cargo::rustc-link-arg=-l{library}");
        }
        println!("cargo::rustc-link-arg=-Wl,--as-needed");
    } else {
        for library in libraries {
            println!("cargo::rustc-link-lib=dylib={library}");
        }
    }
}

fn main() -> Result<(), Box<dyn Error>> {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR")?);
    let out_dir = PathBuf::from(env::var("OUT_DIR")?);

    link_libraries_for_unit_tests(&out_dir);

    ladybird_build_support::generate_ipc_rust_modules(ENDPOINTS.map(|endpoint| {
        (
            manifest_dir.join(format!("../{endpoint}.ipc")),
            out_dir.join(format!("{endpoint}Endpoint.rs")),
        )
    }))
}
