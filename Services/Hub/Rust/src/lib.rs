/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#[cfg(feature = "allocator")]
extern crate ladybird_allocator;

#[path = "../../../../Libraries/RustDemangle.rs"]
mod rust_demangle;

#[path = "../../../../Libraries/RustPanic.rs"]
mod rust_panic;

mod browser;
mod commands;
mod connection;
mod geolocation;
mod ipc_types;
mod process;
mod prompts;
mod replies;
mod requests;
mod ui;
mod ui_exit;
mod view;
mod windows;
