/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::env;
use std::path::PathBuf;

// The crate's unit tests link libyuv themselves, as no executable does it for them: the one that the build system names
// in LADYBIRD_LIBYUV_LIBRARY, or else the one of a build directory, or else the system's.
fn find_libyuv_for_tests() {
    println!("cargo::rerun-if-env-changed=LADYBIRD_LIBYUV_LIBRARY");
    let library = env::var_os("LADYBIRD_LIBYUV_LIBRARY").map(PathBuf::from).or_else(|| {
        ladybird_build_support::find_in_vcpkg_dependencies(&[
            "lib/libyuv.so",
            "lib/libyuv.dylib",
            "lib/libyuv.a",
            "lib/libyuv.lib",
        ])
    });
    if let Some(library) = library {
        ladybird_build_support::place_library_for_tests(&library);
        // libyuv loads the libjpeg beside it, which the system may not have.
        let libjpeg = library
            .with_file_name("libjpeg")
            .with_extension(library.extension().unwrap_or_default());
        if libjpeg.exists() {
            ladybird_build_support::place_library_for_tests(&libjpeg);
        }
    }
}

fn main() {
    find_libyuv_for_tests();
}
