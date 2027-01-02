/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// The unit tests link through it what the libraries that link the crate link it with.
#[cfg(test)]
use ladybird_test_links as _;

#[cfg(feature = "allocator")]
extern crate ladybird_allocator;

#[cfg(feature = "cpp")]
#[path = "../../../RustDemangle.rs"]
mod rust_demangle;

#[cfg(feature = "cpp")]
#[path = "../../../RustPanic.rs"]
mod rust_panic;

pub mod authentication;
pub mod cache;
pub mod cookie;
#[cfg(any(feature = "disk-cache", test))]
pub mod disk_cache;
#[cfg(feature = "cpp")]
pub mod ffi;
pub mod header;
pub mod header_list;
pub mod hsts;
pub mod http;
#[cfg(feature = "ipc")]
pub mod ipc_types;
#[cfg(feature = "link-header")]
pub mod link_header;
pub mod port;
pub mod proxy;
pub mod status;
