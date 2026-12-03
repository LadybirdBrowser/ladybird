/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Generates the Rust side of the endpoints that the service speaks from their definitions.

use std::env;
use std::error::Error;
use std::path::PathBuf;
use std::process::Command;

const ENDPOINTS: [&str; 4] = [
    "RequestClient",
    "RequestServer",
    "RequestServerControl",
    "RequestServerControlClient",
];

fn main() -> Result<(), Box<dyn Error>> {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR")?);
    let meta = manifest_dir.join("../../../Meta");
    let generator = meta.join("Generators/generate_ipc_definitions.py");
    println!("cargo:rerun-if-changed={}", generator.display());
    // NB: The generator imports these from Meta/Utils.
    for module in ["lexer.py", "utils.py"] {
        println!("cargo:rerun-if-changed={}", meta.join("Utils").join(module).display());
    }

    println!("cargo:rerun-if-env-changed=PYTHON");
    let python = env::var("PYTHON").unwrap_or_else(|_| "python3".to_owned());
    let out_dir = PathBuf::from(env::var("OUT_DIR")?);

    for endpoint in ENDPOINTS {
        let definition = manifest_dir.join(format!("../{endpoint}.ipc"));
        println!("cargo:rerun-if-changed={}", definition.display());
        let status = Command::new(&python)
            .arg(&generator)
            .arg("--input")
            .arg(&definition)
            .arg("--rust-output")
            .arg(out_dir.join(format!("{endpoint}Endpoint.rs")))
            .status()?;
        if !status.success() {
            return Err(format!("IPC endpoint generation failed for {endpoint}").into());
        }
    }
    Ok(())
}
