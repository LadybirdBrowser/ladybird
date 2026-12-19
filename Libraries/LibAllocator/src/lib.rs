/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Allocation domains for Ladybird. See Documentation/HeapPartitioning.md.

#![no_std]

mod domain;
pub use domain::{Domain, PARTITIONS};

#[cfg(feature = "std")]
extern crate std;

#[cfg(feature = "std")]
mod runtime;
#[cfg(feature = "std")]
pub use runtime::Global;
