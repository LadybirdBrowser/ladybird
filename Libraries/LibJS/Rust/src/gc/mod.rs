/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The Rust side of LibGC: the cells the runtime defines are allocated from, marked by and swept by the C++ heap
//! through the C interface in Libraries/LibGC/CAPI.h.

pub mod class;
pub mod class_id;
pub mod defer_gc;
pub mod embedder_cell;
pub mod foreign;
pub mod gc_ref_cell;
pub mod heap;
pub mod heap_function;
pub mod interpreter_buffer;
pub mod lint_markers;
pub mod owned;
pub mod primitive_storage;
pub mod root;
pub mod shared_memory;
pub mod sweep;
pub mod visitor;
pub mod weak;
pub mod weak_container;
