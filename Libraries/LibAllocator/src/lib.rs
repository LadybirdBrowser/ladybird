/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Allocation domains for Ladybird. See Documentation/HeapPartitioning.md.

#![no_std]

mod domain;
pub use domain::{Domain, PARTITIONS};

#[cfg(ladybird_native_heap)]
mod heap;
#[cfg(ladybird_native_heap)]
pub use heap::{Allocator, Local, Statistics};

#[cfg(any(test, feature = "std"))]
extern crate std;

#[cfg(all(feature = "std", ladybird_native_heap))]
pub mod process;
#[cfg(feature = "std")]
mod runtime;
#[cfg(feature = "std")]
pub use runtime::Global;

#[cfg(feature = "derive")]
mod element;
#[cfg(feature = "derive")]
pub use allocator_derive::{Element, ObjectField};
#[cfg(feature = "derive")]
pub use element::{Element, NativeObject, ObjectField, Storage};

#[cfg(feature = "collections")]
mod collections;
#[cfg(feature = "collections")]
pub use collections::{BoxedSlice, BoxedValue, InlineVector, IntoIter, NativeBox, Vector};
