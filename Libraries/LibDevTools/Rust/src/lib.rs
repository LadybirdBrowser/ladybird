/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The server side of the Firefox DevTools protocol.
//!
//! An actor is added in a file of its own in `actors`. It implements `actor::Actor`, answers each request through its
//! `reply::Reply`, and asks the browser through `host::InspectedTab`. Its tests use `fake_host::TestBench`.

#[cfg(feature = "allocator")]
extern crate ladybird_allocator;

#[path = "../../../RustDemangle.rs"]
mod rust_demangle;

#[path = "../../../RustPanic.rs"]
mod rust_panic;

pub mod actor;
pub mod actors;
pub mod dom_nodes;
#[cfg(test)]
pub(crate) mod fake_host;
pub mod ffi;
#[cfg(test)]
mod ffi_test_stubs;
pub mod host;
pub mod json;
pub mod node_tree;
pub mod packet;
pub mod reply;
pub mod scope;
pub mod server;
pub mod session;
pub mod storage_helpers;
#[cfg(test)]
mod tests;
