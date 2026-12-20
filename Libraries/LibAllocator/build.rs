/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=LADYBIRD_LINKS_AK");
    println!("cargo::rustc-check-cfg=cfg(ladybird_links_ak)");
    println!("cargo::rustc-check-cfg=cfg(ladybird_native_heap)");
    if std::env::var_os("LADYBIRD_LINKS_AK").is_some() {
        // Shared libraries must all use the same heap, even if Cargo
        // unified their features with those of a standalone client.
        println!("cargo::rustc-cfg=ladybird_links_ak");
    } else if std::env::var_os("CARGO_FEATURE_NATIVE_HEAP").is_some()
        && std::env::var_os("CARGO_CFG_MIRI").is_none()
        && matches!(
            std::env::var("CARGO_CFG_TARGET_OS").as_deref(),
            Ok("linux" | "macos" | "windows")
        )
        && std::env::var("CARGO_CFG_TARGET_POINTER_WIDTH").as_deref() == Ok("64")
    {
        println!("cargo::rustc-cfg=ladybird_native_heap");
    }
}
