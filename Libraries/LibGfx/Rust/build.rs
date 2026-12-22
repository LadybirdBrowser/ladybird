/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::env;
use std::path::PathBuf;

fn main() {
    ladybird_build_support::generate_crate_ffi_header("RustFFI.h");
    generate_font_service_endpoints();
    link_harfbuzz_if_asked();
}

/// The endpoints that src/system_fonts/ipc_types.rs includes.
fn generate_font_service_endpoints() {
    let definitions = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("Cargo sets this")).join("../Font");
    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo sets this"));
    ladybird_build_support::generate_ipc_rust_modules(["FontClient", "FontServer"].map(|name| {
        (
            definitions.join(format!("{name}.ipc")),
            out_dir.join(format!("{name}Endpoint.rs")),
        )
    }))
    .expect("the IPC compiler generates the endpoints");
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
