/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use ladybird_build_support::{has_lagom_library, link_lagom_libraries, non_empty_environment_path};
use std::error::Error;

// The libraries with the C++ that the crate calls into, also through the crates it depends on, by what follows
// "liblagom-" in their names.
const CPP_LIBRARIES: [&str; 4] = ["mediacodecs", "ipc", "core", "ak"];

// The unit tests link the C++ libraries from LADYBIRD_LIBRARY_DIRECTORY, or else from LADYBIRD_BUILD_DIRECTORY's lib
// directory. When LADYBIRD_BUILD_DIRECTORY is unset or empty, the tests that call into C++ are left out.
fn link_cpp_libraries_for_unit_tests() -> Result<(), Box<dyn Error>> {
    let Some(build_directory) = non_empty_environment_path("LADYBIRD_BUILD_DIRECTORY") else {
        return Ok(());
    };
    let library_directory =
        non_empty_environment_path("LADYBIRD_LIBRARY_DIRECTORY").unwrap_or_else(|| build_directory.join("lib"));
    let missing_libraries: Vec<_> = CPP_LIBRARIES
        .iter()
        .filter(|library| !has_lagom_library(&library_directory, library))
        .map(|library| format!("liblagom-{library}"))
        .collect();
    if !missing_libraries.is_empty() {
        return Err(format!(
            "LADYBIRD_BUILD_DIRECTORY is {build_directory}, but {library_directory} has no {missing_libraries}. Build \
             them in {build_directory} first, set LADYBIRD_LIBRARY_DIRECTORY to the directory that holds them, or \
             leave LADYBIRD_BUILD_DIRECTORY empty to leave out the tests that call into them.",
            build_directory = build_directory.display(),
            library_directory = library_directory.display(),
            missing_libraries = missing_libraries.join(", ")
        )
        .into());
    }

    println!("cargo::rustc-cfg=cpp_media_libraries");
    link_lagom_libraries(&library_directory, &CPP_LIBRARIES);
    Ok(())
}

fn main() -> Result<(), Box<dyn Error>> {
    println!("cargo::rustc-check-cfg=cfg(cpp_media_libraries)");
    // NB: Only a build of the unit tests asks for the feature, which gives it a run of this of its own, apart from the
    //     one of the libraries, which this must not change.
    if std::env::var_os("CARGO_FEATURE_TEST_SUPPORT").is_some() {
        link_cpp_libraries_for_unit_tests()?;
    } else {
        ladybird_build_support::warn_without_test_support();
    }
    Ok(())
}
