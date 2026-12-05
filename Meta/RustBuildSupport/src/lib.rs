/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the build scripts of the workspace's crates share.

use std::env;
use std::process::Command;

/// The minimum macOS version rustc builds the crate's own code for, which C++ or assembly built into it has to match.
pub fn macos_deployment_target() -> Option<String> {
    println!("cargo:rerun-if-env-changed=MACOSX_DEPLOYMENT_TARGET");
    if let Ok(target) = env::var("MACOSX_DEPLOYMENT_TARGET") {
        return Some(target);
    }
    let rustc = env::var("RUSTC").unwrap_or_else(|_| "rustc".to_string());
    let target = env::var("TARGET").ok()?;
    let output = Command::new(rustc)
        .args(["--print", "deployment-target", "--target", &target])
        .output()
        .ok()?;
    String::from_utf8(output.stdout)
        .ok()?
        .trim()
        .strip_prefix("MACOSX_DEPLOYMENT_TARGET=")
        .map(str::to_string)
}
