/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use ladybird_build_support::{has_lagom_library, non_empty_environment_path};
use std::env;
use std::error::Error;
use std::path::PathBuf;

// Each endpoint's definition, by its directory under the source root and its name.
const ENDPOINTS: [(&str, &str); 6] = [
    ("Services/MediaServer", "MediaClient"),
    ("Services/MediaServer", "MediaServer"),
    ("Services/MediaServer", "MediaServerControl"),
    ("Services/MediaServer", "MediaServerControlClient"),
    ("Libraries/LibMediaCodecs", "VideoDecoderClient"),
    ("Libraries/LibMediaCodecs", "VideoDecoderServer"),
];

// The libraries with the C++ that the service calls into, by what follows "liblagom-" in their names.
const CPP_LIBRARIES: [&str; 4] = ["media", "mediacodecs", "core", "ak"];

// The library of Tests/LibMedia with the C++ decoder server that the tests of the remote decoder decode through.
const CPP_TEST_SUPPORT_LIBRARY: &str = "mediatestsupport";

// The library of Tests/AudioServer with the C++ AudioServer that the tests of the audio outputs play through.
const CPP_AUDIO_TEST_SUPPORT_LIBRARY: &str = "audiotestsupport";

// The unit tests link the C++ libraries from LADYBIRD_LIBRARY_DIRECTORY, or else from LADYBIRD_BUILD_DIRECTORY's lib
// directory. When LADYBIRD_BUILD_DIRECTORY is unset or empty, the tests that call into C++ are left out.
fn link_cpp_libraries_for_unit_tests() -> Result<(), Box<dyn Error>> {
    println!("cargo::rustc-check-cfg=cfg(cpp_media_libraries)");
    println!("cargo::rustc-check-cfg=cfg(cpp_media_test_support)");
    println!("cargo::rustc-check-cfg=cfg(cpp_audio_test_support)");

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

    let mut libraries = CPP_LIBRARIES.to_vec();
    if has_lagom_library(&library_directory, CPP_TEST_SUPPORT_LIBRARY) {
        println!("cargo::rustc-cfg=cpp_media_test_support");
        libraries.push(CPP_TEST_SUPPORT_LIBRARY);
    } else {
        println!(
            "cargo::warning={} has no liblagom-{CPP_TEST_SUPPORT_LIBRARY}, so the unit tests leave out those that \
             decode through the C++ decoder server",
            library_directory.display()
        );
    }

    if has_lagom_library(&library_directory, CPP_AUDIO_TEST_SUPPORT_LIBRARY) {
        println!("cargo::rustc-cfg=cpp_audio_test_support");
        libraries.push(CPP_AUDIO_TEST_SUPPORT_LIBRARY);
    } else {
        println!(
            "cargo::warning={} has no liblagom-{CPP_AUDIO_TEST_SUPPORT_LIBRARY}, so the unit tests leave out those \
             that play through the C++ AudioServer",
            library_directory.display()
        );
    }

    println!("cargo::rustc-cfg=cpp_media_libraries");
    // This is of no consequence to the static library that the service is built as, which links nothing.
    println!("cargo::rustc-link-search=native={}", library_directory.display());
    println!("cargo::rustc-link-arg=-Wl,-rpath,{}", library_directory.display());
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux") {
        println!("cargo::rustc-link-arg=-Wl,--no-as-needed");
        for library in libraries {
            println!("cargo::rustc-link-arg=-llagom-{library}");
        }
        println!("cargo::rustc-link-arg=-Wl,--as-needed");
    } else {
        for library in libraries {
            println!("cargo::rustc-link-lib=dylib=lagom-{library}");
        }
    }
    Ok(())
}

fn main() -> Result<(), Box<dyn Error>> {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR")?);
    let out_dir = PathBuf::from(env::var("OUT_DIR")?);
    let source_root = manifest_dir.join("../../..");

    link_cpp_libraries_for_unit_tests()?;

    ladybird_build_support::generate_whole_ipc_rust_modules(ENDPOINTS.map(|(directory, endpoint)| {
        (
            source_root.join(directory).join(format!("{endpoint}.ipc")),
            out_dir.join(format!("{endpoint}Endpoint.rs")),
        )
    }))
}
