/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::env;
use std::error::Error;
use std::path::PathBuf;

// Each endpoint's definition, by its directory under the source root and its name.
const ENDPOINTS: [(&str, &str); 4] = [
    ("Libraries/LibMediaCodecs", "VideoDecoderClient"),
    ("Libraries/LibMediaCodecs", "VideoDecoderServer"),
    ("Services/VideoDecoderServer", "VideoDecoderServerControl"),
    ("Services/VideoDecoderServer", "VideoDecoderServerControlClient"),
];

fn main() -> Result<(), Box<dyn Error>> {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR")?);
    let out_dir = PathBuf::from(env::var("OUT_DIR")?);
    let source_root = manifest_dir.join("../../..");

    ladybird_build_support::generate_ipc_rust_modules(ENDPOINTS.map(|(directory, endpoint)| {
        (
            source_root.join(directory).join(format!("{endpoint}.ipc")),
            out_dir.join(format!("{endpoint}Endpoint.rs")),
        )
    }))
}
