/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The records of Fetch, https://fetch.spec.whatwg.org/

pub mod ffi;
pub mod infrastructure;

/// The objects of the embedder of Fetch that its records refer to.
pub trait Embedder {
    /// https://fetch.spec.whatwg.org/#concept-request-client
    type Client: Clone;

    /// https://html.spec.whatwg.org/multipage/browsers.html#policy-container
    type PolicyContainer: Clone;

    /// https://fetch.spec.whatwg.org/#concept-body
    type Body: Clone;
}
