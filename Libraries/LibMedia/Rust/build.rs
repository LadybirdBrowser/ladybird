/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use ladybird_build_support::{has_lagom_library, link_lagom_libraries, non_empty_environment_path};
use std::env;
use std::error::Error;
use std::path::PathBuf;

const ENDPOINTS: [&str; 2] = ["VideoPresentationClient", "VideoPresentationServer"];

// On Windows, the unit tests link lagom-mediacodecs in place of the test stubs, from LADYBIRD_LIBRARY_DIRECTORY or
// else LADYBIRD_BUILD_DIRECTORY's lib directory, if it is there.
fn link_cpp_media_codecs_on_windows() {
    println!("cargo::rustc-check-cfg=cfg(cpp_media_codecs)");
    if env::var("CARGO_CFG_WINDOWS").is_err() {
        return;
    }
    let Some(build_directory) = non_empty_environment_path("LADYBIRD_BUILD_DIRECTORY") else {
        return;
    };
    let library_directory =
        non_empty_environment_path("LADYBIRD_LIBRARY_DIRECTORY").unwrap_or_else(|| build_directory.join("lib"));
    if !has_lagom_library(&library_directory, "mediacodecs") {
        return;
    }
    println!("cargo::rustc-cfg=cpp_media_codecs");
    link_lagom_libraries(&library_directory, &["mediacodecs"]);
}

fn main() -> Result<(), Box<dyn Error>> {
    link_cpp_media_codecs_on_windows();

    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR")?);
    let out_dir = PathBuf::from(env::var("OUT_DIR")?);

    ladybird_build_support::generate_ipc_rust_modules(ENDPOINTS.map(|endpoint| {
        (
            manifest_dir.join(format!("../VideoPresentation/{endpoint}.ipc")),
            out_dir.join(format!("{endpoint}Endpoint.rs")),
        )
    }))
}
