/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The garbage collector as Rust reaches it: a small layer over LibGC's C interface (Libraries/LibGC/CAPI.h), which
//! every Rust crate that defines or traces cells goes through.
//!
//! - [`Visitor`] and [`Trace`], with `#[derive(Trace)]`, for visiting the edges of cells.
//! - [`MemberSlot`], [`CellPointer`] and [`NanBoxedValue`], which a crate implements for its own pointer types to have
//!   the visitor take them, and the compressed pointer encoding of [`member`].
//! - [`WeakImpl`], weak references to cells, and [`ForeignCellRoot`], roots of cells by their address.
//! - [`DefersCollections`], the guards that keep the heap from collecting.
//! - [`walk`], the cells, the roots and the edges of a heap, for code that looks for cells it knows nothing of.
//! - [`cell`], the header, type info, allocation and destruction of cells whose types Rust defines.
//! - [`capi`], the raw declarations, for what the rest does not cover.

extern crate self as libgc_api;

pub mod capi;
pub mod cell;
pub mod deferral;
pub mod layout;
pub mod member;
pub mod root;
pub mod visitor;
pub mod walk;
pub mod weak;

/// Makes it an error for this thread to reach the heap, for one that runs beside the thread of a heap.
pub use capi::gc_forbid_heap_access_on_this_thread as forbid_heap_access_on_this_thread;
pub use deferral::DefersCollections;
pub use libgc_api_macros::Trace;
pub use root::ForeignCellRoot;
pub use visitor::{CellPointer, MemberSlot, NanBoxedValue, Trace, Visitor};
pub use weak::WeakImpl;
