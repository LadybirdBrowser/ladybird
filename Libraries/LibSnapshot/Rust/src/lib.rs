/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What it takes to keep a live page on the disk, with the whole state of its scripts and its document, and to bring it
//! back after the browser was closed or the computer restarted.
//!
//! - `container` is the file that such a page is in, compressed and sealed.

// The unit tests link through it what the libraries that link the crate link it with.
#[cfg(test)]
use ladybird_test_links as _;

pub mod container;
