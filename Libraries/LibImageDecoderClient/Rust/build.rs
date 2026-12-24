/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::env;
use std::error::Error;
use std::path::PathBuf;

fn main() -> Result<(), Box<dyn Error>> {
    let definitions = PathBuf::from(env::var("CARGO_MANIFEST_DIR")?).join("../../../Services/ImageDecoder");
    let out_dir = PathBuf::from(env::var("OUT_DIR")?);
    ladybird_build_support::generate_ipc_rust_modules(["ImageDecoderClient", "ImageDecoderServer"].map(|endpoint| {
        (
            definitions.join(format!("{endpoint}.ipc")),
            out_dir.join(format!("{endpoint}Endpoint.rs")),
        )
    }))
}
