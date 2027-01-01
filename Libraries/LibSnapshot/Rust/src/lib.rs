/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What it takes to keep a live page on the disk, with the whole state of its scripts and its document, and to bring it
//! back after the browser was closed or the computer restarted.
//!
//! - `container` is the file that such a page is in, compressed and sealed.
//! - `stream` has the bytes of the values in it, `wire` the types of these values.

// The unit tests link through it what the libraries that link the crate link it with.
#[cfg(test)]
use ladybird_test_links as _;

pub mod container;
mod refusal;
pub mod stream;
pub mod wire;

pub use refusal::Refusal;

#[cfg(test)]
#[path = "../../../../AK/Rust/strings_without_ak.rs"]
mod strings_without_ak;
