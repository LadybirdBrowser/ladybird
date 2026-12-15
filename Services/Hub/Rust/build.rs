/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::env;
use std::process::Command;

fn main() {
    ladybird_build_support::generate_crate_ffi_header("HubRustFFI.h");

    for input in [
        "../HubClient.ipc",
        "../HubServer.ipc",
        "generate_bindings.py",
        "../../../Meta/Generators/generate_ipc_definitions.py",
        "../../../Meta/Utils/lexer.py",
        "../../../Meta/Utils/utils.py",
    ] {
        println!("cargo:rerun-if-changed={input}");
    }
    println!("cargo:rerun-if-env-changed=PYTHON");
    let python = env::var_os("PYTHON").unwrap_or_else(|| if cfg!(windows) { "python" } else { "python3" }.into());
    let status = Command::new(python)
        .arg("generate_bindings.py")
        .arg(env::var_os("OUT_DIR").unwrap())
        .status()
        .expect("Could not run Hub IPC generator");
    assert!(status.success(), "Failed to generate Hub endpoints");
}
