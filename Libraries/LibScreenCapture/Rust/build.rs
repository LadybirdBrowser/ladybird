/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::env;
use std::error::Error;
use std::path::PathBuf;

// Each definition, by its name in Libraries/LibScreenCapture.
const DEFINITIONS: [&str; 4] = [
    "ScreenCaptureTypes",
    "DisplayCaptureRequest",
    "ScreenCaptureClient",
    "ScreenCaptureServer",
];

fn main() -> Result<(), Box<dyn Error>> {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR")?);
    let out_dir = PathBuf::from(env::var("OUT_DIR")?);
    let definitions_directory = manifest_dir.join("..");

    ladybird_build_support::generate_ipc_rust_modules(DEFINITIONS.map(|name| {
        (
            definitions_directory.join(format!("{name}.ipc")),
            out_dir.join(format!("{name}.rs")),
        )
    }))
}
