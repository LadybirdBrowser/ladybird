/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#[path = "src/url/idna/generate.rs"]
mod idna;

fn main() -> std::io::Result<()> {
    idna::generate_idna_tables()?;
    ladybird_build_support::generate_crate_ffi_header("RustFFI.h");
    Ok(())
}
