/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::env;
use std::path::PathBuf;

fn main() {
    ladybird_build_support::generate_crate_ffi_header("RustFFI.h");
    generate_font_service_endpoints();
}

/// The endpoints that src/system_fonts/ipc_types.rs includes.
fn generate_font_service_endpoints() {
    let definitions = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("Cargo sets this")).join("../Font");
    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo sets this"));
    ladybird_build_support::generate_ipc_rust_modules(["FontClient", "FontServer"].map(|name| {
        (
            definitions.join(format!("{name}.ipc")),
            out_dir.join(format!("{name}Endpoint.rs")),
        )
    }))
    .expect("the IPC compiler generates the endpoints");
}
