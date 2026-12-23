/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use ladybird_build_support::{has_lagom_library, link_lagom_libraries, non_empty_environment_path};
use std::env;
use std::error::Error;
use std::path::PathBuf;

// Each endpoint's definition, by its directory under the source root and its name.
const ENDPOINTS: [(&str, &str); 2] = [
    ("Libraries/LibAudio", "AudioClient"),
    ("Libraries/LibAudio", "AudioServer"),
];

// The libraries that the tests play through the C++ AudioServer with, by what follows "liblagom-" in their names: the
// server that Tests/AudioServer hosts, the event loop it runs on, and AK, which the ak crate calls into.
const CPP_TEST_SUPPORT_LIBRARIES: [&str; 3] = ["audiotestsupport", "core", "ak"];

// The libraries with the C++ that the crates this one depends on call into, by what follows "liblagom-" in their names.
const CPP_DEPENDENCY_LIBRARIES: [&str; 2] = ["core", "ipc"];

// The unit tests link the C++ libraries from LADYBIRD_LIBRARY_DIRECTORY, or else from LADYBIRD_BUILD_DIRECTORY's lib
// directory. Without them, the tests that play through the C++ AudioServer are left out here and in dependent crates.
fn link_cpp_test_support() {
    let Some(build_directory) = non_empty_environment_path("LADYBIRD_BUILD_DIRECTORY") else {
        return;
    };
    let library_directory =
        non_empty_environment_path("LADYBIRD_LIBRARY_DIRECTORY").unwrap_or_else(|| build_directory.join("lib"));
    if let Some(missing_library) = CPP_TEST_SUPPORT_LIBRARIES
        .iter()
        .find(|library| !has_lagom_library(&library_directory, library))
    {
        println!(
            "cargo::warning={} has no liblagom-{missing_library}, so the unit tests leave out those that play through \
             the C++ AudioServer",
            library_directory.display()
        );
        // On Windows, the unit tests also link the libraries that the crates this one depends on call into.
        if env::var("CARGO_CFG_WINDOWS").is_ok()
            && CPP_DEPENDENCY_LIBRARIES
                .iter()
                .all(|library| has_lagom_library(&library_directory, library))
        {
            link_lagom_libraries(&library_directory, &CPP_DEPENDENCY_LIBRARIES);
        }
        return;
    }

    println!("cargo::rustc-cfg=cpp_audio_test_support");
    link_lagom_libraries(&library_directory, &CPP_TEST_SUPPORT_LIBRARIES);
}

fn main() -> Result<(), Box<dyn Error>> {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR")?);
    let out_dir = PathBuf::from(env::var("OUT_DIR")?);
    let source_root = manifest_dir.join("../../..");

    println!("cargo::rustc-check-cfg=cfg(cpp_audio_test_support)");
    // NB: Only a build of the unit tests asks for the feature, which gives it a run of this of its own, apart from the
    //     one of the libraries, which this must not change.
    if env::var_os("CARGO_FEATURE_TEST_SUPPORT").is_some() {
        link_cpp_test_support();
    } else {
        ladybird_build_support::warn_without_test_support();
    }

    ladybird_build_support::generate_ipc_rust_modules(ENDPOINTS.map(|(directory, endpoint)| {
        (
            source_root.join(directory).join(format!("{endpoint}.ipc")),
            out_dir.join(format!("{endpoint}Endpoint.rs")),
        )
    }))
}
