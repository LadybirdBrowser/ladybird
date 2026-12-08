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
    let out_dir = PathBuf::from(env::var("OUT_DIR")?);
    ladybird_build_support::generate_ipc_rust_modules(["RustConnectionClient", "RustConnectionServer"].map(
        |endpoint| {
            (
                manifest_dir.join(format!("../{endpoint}.ipc")),
                out_dir.join(format!("{endpoint}Endpoint.rs")),
            )
        },
    ))?;

    println!("cargo:rerun-if-env-changed=RUST_ECHO_SERVER_ENDPOINT");
    let endpoint = if let Some(path) = env::var_os("RUST_ECHO_SERVER_ENDPOINT") {
        let path = PathBuf::from(path);
        println!("cargo:rerun-if-changed={}", path.display());
        path
    } else {
        let output = out_dir.join("RustEchoServerEndpoint.rs");
        ladybird_build_support::generate_ipc_rust_modules([(
            manifest_dir.join("../RustEchoServer.ipc"),
            output.clone(),
        )])?;
        output
    };
    println!("cargo:rustc-env=RUST_ECHO_SERVER_ENDPOINT={}", endpoint.display());
    Ok(())
}
