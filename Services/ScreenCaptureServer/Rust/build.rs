/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::env;
use std::error::Error;
use std::path::PathBuf;

// Each definition, by its directory under the source root and its name.
const DEFINITIONS: [(&str, &str); 5] = [
    ("Libraries/LibScreenCapture", "ScreenCaptureTypes"),
    ("Libraries/LibScreenCapture", "ScreenCaptureClient"),
    ("Libraries/LibScreenCapture", "ScreenCaptureServer"),
    ("Services/ScreenCaptureServer", "ScreenCaptureServerControl"),
    ("Services/ScreenCaptureServer", "ScreenCaptureServerControlClient"),
];

fn main() -> Result<(), Box<dyn Error>> {
    ladybird_build_support::find_libyuv_for_tests();

    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR")?);
    let out_dir = PathBuf::from(env::var("OUT_DIR")?);
    let source_root = manifest_dir.join("../../..");

    ladybird_build_support::generate_ipc_rust_modules(DEFINITIONS.map(|(directory, name)| {
        (
            source_root.join(directory).join(format!("{name}.ipc")),
            out_dir.join(format!("{name}.rs")),
        )
    }))
}
