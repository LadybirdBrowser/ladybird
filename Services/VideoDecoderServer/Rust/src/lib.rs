/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#![cfg_attr(not(test), deny(clippy::arithmetic_side_effects))]

#[cfg(feature = "allocator")]
extern crate ladybird_allocator;

#[path = "../../../../Libraries/RustDemangle.rs"]
mod rust_demangle;

#[path = "../../../../Libraries/RustPanic.rs"]
mod rust_panic;

pub mod control_connection;
mod entry;
pub mod ipc_types;
pub mod video_decoder_server_connection;
