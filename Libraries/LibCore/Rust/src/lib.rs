/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#[cfg(feature = "ffi")]
extern crate ladybird_allocator;

#[cfg(feature = "ffi")]
#[path = "../../../RustDemangle.rs"]
mod rust_demangle;

#[cfg(feature = "ffi")]
#[path = "../../../RustPanic.rs"]
mod rust_panic;

pub mod anonymous_buffer;
pub mod args_parser;
pub mod core_event_loop;
#[cfg(target_vendor = "apple")]
pub mod core_foundation;
pub mod event_loop_handle;
#[cfg(target_vendor = "apple")]
pub mod io_surface;
pub mod process;
#[cfg(feature = "ffi")]
mod process_priority_ffi;
#[cfg(unix)]
pub mod system;
#[cfg(any(test, feature = "test-support"))]
pub mod test_support;
pub mod thread_pool;
#[cfg(feature = "ffi")]
mod thread_qos_ffi;
