/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=LADYBIRD_LINKS_AK");
    println!("cargo::rustc-check-cfg=cfg(ladybird_links_ak)");
    if std::env::var_os("LADYBIRD_LINKS_AK").is_some() {
        println!("cargo::rustc-cfg=ladybird_links_ak");
    }
}
