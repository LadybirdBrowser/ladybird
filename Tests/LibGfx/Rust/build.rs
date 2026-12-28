/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use ladybird_build_support::{find_library_directory, link_lagom_libraries, non_empty_environment_path};
use std::env;

/// Links the C++ that libgfx_rust and the crates it depends on call into, and what the font matcher of the platform calls.
fn main() {
    if let Some(library_directory) = find_library_directory() {
        link_lagom_libraries(&library_directory, &["gfx", "ipc", "core", "ak"]);
    }
    if env::var_os("CARGO_FEATURE_CORE_TEXT").is_some() {
        for framework in ["CoreFoundation", "CoreGraphics", "CoreText"] {
            println!("cargo::rustc-link-arg=-Wl,-framework,{framework}");
        }
    }
    if env::var_os("CARGO_FEATURE_FONTCONFIG").is_some() {
        let library = non_empty_environment_path("LADYBIRD_FONTCONFIG_LIBRARY");
        let library = library.map_or("-lfontconfig".to_string(), |path| path.display().to_string());
        println!("cargo::rustc-link-arg={library}");
    }
}
