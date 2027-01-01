/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#[cfg(feature = "allocator")]
extern crate ladybird_allocator;

#[path = "../../../RustDemangle.rs"]
mod rust_demangle;

#[path = "../../../RustPanic.rs"]
mod rust_panic;

#[cfg(test)]
mod ffi_test_stubs;
#[cfg(test)]
#[path = "../../../../AK/Rust/strings_without_ak.rs"]
mod strings_without_ak;

pub mod fetch;
pub mod gamepad;
pub mod high_resolution_time;
pub mod html;
pub mod indexed_db;
pub mod infra;
pub mod json;
pub mod loader;
pub mod mime_sniff;
pub mod referrer_policy;
pub mod web_extensions;
