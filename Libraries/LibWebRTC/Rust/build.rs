/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::env;
use std::error::Error;
use std::path::PathBuf;

fn main() -> Result<(), Box<dyn Error>> {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR")?);
    let source_dir = manifest_dir.join("../../..");
    let out_dir = PathBuf::from(env::var("OUT_DIR")?);
    ladybird_build_support::generate_ipc_rust_modules(
        ["ReceivedAudioReader", "WebRTCClientServer", "WebRTCClientClient"].map(|endpoint| {
            (
                source_dir.join(format!("Services/WebRTCClient/{endpoint}.ipc")),
                out_dir.join(format!("{endpoint}Endpoint.rs")),
            )
        }),
    )
}
