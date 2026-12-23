/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The records of Fetch, https://fetch.spec.whatwg.org/

// The unit tests link through it what the libraries that link the crate link it with.
#[cfg(test)]
use ladybird_test_links as _;

#[cfg(feature = "allocator")]
extern crate ladybird_allocator;

#[cfg(feature = "cpp")]
#[path = "../../../RustDemangle.rs"]
mod rust_demangle;

#[cfg(any(feature = "cpp", test))]
#[path = "../../../RustPanic.rs"]
mod rust_panic;

#[cfg(any(feature = "cpp", test))]
mod content_blocker;
pub mod content_security_policy;
#[cfg(feature = "cpp")]
mod cpp;
pub mod ffi;
#[cfg(test)]
mod ffi_test_stubs;
pub mod infrastructure;
#[cfg(any(feature = "cpp", test))]
mod memory_cache;
#[cfg(any(feature = "cpp", test))]
mod preflight_cache;
pub mod sri;

/// The objects of the embedder of Fetch that its records refer to.
pub trait Embedder {
    /// https://fetch.spec.whatwg.org/#concept-request-client
    type Client: Clone;

    /// https://html.spec.whatwg.org/multipage/browsers.html#policy-container
    type PolicyContainer: Clone;

    /// https://fetch.spec.whatwg.org/#concept-body
    type Body: Clone;
}
