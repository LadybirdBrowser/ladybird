/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Generates the static fly strings and Unicode case tables. Tells the crate whether its host links AK, as a
//! CMake build does, and otherwise compiles AK/MathFunctions.cpp so the unit tests can link. A build without
//! the LLVM libc headers skips that, which only cargo check and clippy can use.

use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;

#[path = "generate/utf16_case.rs"]
mod case_tables;

/// Runs Meta/Generators/generate_utf16_static_strings.py, which also generates the table that AK compiles, so that
/// this crate and AK have the same static strings. A CMake build has generated the file with AK's table, and passes it.
fn generate_static_fly_strings() {
    let output = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR")).join("utf16_static_fly_strings.rs");

    // NB: CMake writes the file only when it changes, so that an edit of an IDL file that changes no name of a property
    //     key does not build this crate and every crate that depends on it again.
    println!("cargo:rerun-if-env-changed=LADYBIRD_STATIC_FLY_STRINGS");
    if let Some(generated) = env::var_os("LADYBIRD_STATIC_FLY_STRINGS") {
        println!("cargo:rerun-if-changed={}", Path::new(&generated).display());
        std::fs::copy(&generated, &output).expect("Failed to copy the static fly strings");
        return;
    }

    let manifest_directory = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let source_root = manifest_directory.join("../..");
    let generator = source_root.join("Meta/Generators/generate_utf16_static_strings.py");
    let manifest = source_root.join("Meta/static-fly-string-sources.txt");

    let python = ladybird_build_support::python_executable();
    // NB: The generator prints a cargo:rerun-if-changed line for each file that it reads.
    let status = Command::new(&python)
        .arg(&generator)
        .arg("--manifest")
        .arg(&manifest)
        .arg("--source-root")
        .arg(&source_root)
        .arg("--rust")
        .arg(&output)
        .arg("--cargo-dependencies")
        .status()
        .unwrap_or_else(|error| panic!("Failed to run {}: {error}", python.display()));
    assert!(status.success(), "Failed to generate the static fly strings");
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    generate_static_fly_strings();
    println!("cargo:rerun-if-changed=generate/utf16_case.rs");
    println!("cargo:rerun-if-changed=src/utf16_case/flags.rs");
    case_tables::generate(&PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR")));
    println!("cargo:rerun-if-env-changed=LADYBIRD_LINKS_AK");
    println!("cargo:rerun-if-env-changed=LADYBIRD_BUILDS_AK");
    println!("cargo:rerun-if-env-changed=LLVM_LIBC_INCLUDE_DIR");
    println!("cargo::rustc-check-cfg=cfg(ladybird_links_ak)");
    if env::var_os("LADYBIRD_LINKS_AK").is_some() || env::var_os("LADYBIRD_BUILDS_AK").is_some() {
        println!("cargo::rustc-cfg=ladybird_links_ak");
        return;
    }

    let manifest_directory = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let source_root = manifest_directory.join("../..");
    ladybird_build_support::link_library_for_tests(
        "LADYBIRD_SIMDUTF_LIBRARY",
        &[
            "lib/libsimdutf.so",
            "lib/libsimdutf.dylib",
            "lib/libsimdutf.a",
            "lib/simdutf.lib",
        ],
        "simdutf",
    );
    let source = source_root.join("AK/MathFunctions.cpp");
    let Some(llvm_libc) = llvm_libc_include_directory() else {
        println!(
            "cargo:warning=LLVM libc is installed by vcpkg: configure a CMake build, or set LLVM_LIBC_INCLUDE_DIR"
        );
        return;
    };

    println!("cargo:rerun-if-changed={}", source.display());
    println!(
        "cargo:rerun-if-changed={}",
        source_root.join("AK/MathFunctions.h").display()
    );
    println!("cargo:rerun-if-changed={}", llvm_libc.display());

    let mut build = cc::Build::new();
    build
        .cpp(true)
        .std("c++20")
        .file(&source)
        .include(&source_root)
        .include(&llvm_libc)
        .warnings(false)
        .flag_if_supported("-fvisibility=hidden")
        .flag_if_supported("-fno-exceptions")
        .flag_if_supported("-fno-rtti");
    if env::var("CARGO_CFG_TARGET_OS").is_ok_and(|os| os == "macos")
        && let Some(deployment_target) = ladybird_build_support::macos_deployment_target()
    {
        build.flag(format!("-mmacosx-version-min={deployment_target}"));
    }
    build.compile("ladybird_math");
}

/// The headers of LLVM libc that vcpkg installs. A CMake build passes their directory, and a build on its own takes them
/// from the vcpkg tree of a build under Build/.
fn llvm_libc_include_directory() -> Option<PathBuf> {
    if let Some(directory) = env::var_os("LLVM_LIBC_INCLUDE_DIR") {
        return Some(PathBuf::from(directory));
    }
    let header = ladybird_build_support::find_in_vcpkg_dependencies(&["include/llvm-libc/shared/math.h"])?;
    header.ancestors().nth(2).map(Path::to_path_buf)
}
