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

use ladybird_build_support::{find_build_directory, find_library_directory, link_sanitizer_runtimes};

/// The definitions of the endpoints, and of the types that they use, from the root of the repository.
const IPC_DEFINITIONS: [&str; 7] = [
    "Libraries/LibRequests/CacheSizes",
    "Libraries/LibRequests/NetworkUsage",
    "Libraries/LibRequests/RequestTimingInfo",
    "Services/RequestServer/RequestClient",
    "Services/RequestServer/RequestServer",
    "Services/RequestServer/RequestServerControl",
    "Services/RequestServer/RequestServerControlClient",
];

/// The libraries of ours that hold the C++ that the service calls into, by what follows "liblagom-" in their names.
const OUR_LIBRARIES: [&str; 3] = ["ak", "unicode", "url"];

/// The libraries of others that the service calls into.
const THIRD_PARTY_LIBRARIES: [&str; 3] = ["curl", "sqlite3", "ssl"];

// NB: This is of no consequence to the static library that the service is built as, which links nothing.
fn link_libraries_for_unit_tests() {
    let build_directory = find_build_directory();
    let link_directory = |directory: &Path| {
        println!("cargo::rustc-link-search=native={}", directory.display());
        println!("cargo::rustc-link-arg=-Wl,-rpath,{}", directory.display());
    };

    if let Some(build_directory) = &build_directory {
        link_sanitizer_runtimes();
        if let Some(library_directory) = find_library_directory() {
            link_directory(&library_directory);
        }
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

    // NB: Only a build of the unit tests asks for the feature, which gives it a run of this of its own, apart from the
    //     one of the libraries, which this must not change.
    if env::var_os("CARGO_FEATURE_TEST_SUPPORT").is_some() {
        link_libraries_for_unit_tests();
    }

    ladybird_build_support::generate_ipc_rust_modules(IPC_DEFINITIONS.map(|definition| {
        let (_, name) = definition.rsplit_once('/').unwrap();
        (
            manifest_dir.join(format!("../../../{definition}.ipc")),
            out_dir.join(format!("{name}.rs")),
        )
    }))
}
