/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::env;

fn main() {
    ladybird_build_support::generate_crate_ffi_header("RustFFI.h");
    link_harfbuzz_if_asked();
}

/// The libraries that link this crate link HarfBuzz, but a crate's unit tests link no such library. With the
/// `link-harfbuzz` feature, this links HarfBuzz itself: the one the build system passes in LADYBIRD_HARFBUZZ_LIBRARY, or
/// else the one that a build directory has, or else the system's.
fn link_harfbuzz_if_asked() {
    if env::var_os("CARGO_FEATURE_LINK_HARFBUZZ").is_some() {
        ladybird_build_support::link_library_for_tests(
            "LADYBIRD_HARFBUZZ_LIBRARY",
            &[
                "lib/libharfbuzz.so",
                "lib/libharfbuzz.dylib",
                "lib/libharfbuzz.a",
                "lib/harfbuzz.lib",
            ],
            "harfbuzz",
        );
    }
}
