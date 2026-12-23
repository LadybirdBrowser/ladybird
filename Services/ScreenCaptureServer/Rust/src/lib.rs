/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// The ScreenCaptureServer captures the monitors and windows that Hub grants one renderer, for the readers it attaches.

#![cfg_attr(not(test), deny(clippy::arithmetic_side_effects))]

// The unit tests link through it what the libraries that link the crate link it with.
#[cfg(test)]
use ladybird_test_links as _;

#[cfg(feature = "allocator")]
extern crate ladybird_allocator;

#[path = "../../../../Libraries/RustDemangle.rs"]
mod rust_demangle;

#[path = "../../../../Libraries/RustPanic.rs"]
mod rust_panic;

pub mod backend;
#[path = "../../../../Libraries/LibScreenCapture/ChosenSourcePayload.rs"]
pub mod chosen_source_payload;
mod entry;
pub mod frame_rate;
pub mod ipc_types;
#[cfg(any(target_os = "linux", test))]
pub mod pipewire;
pub mod pixels;
pub mod scaling;
#[cfg(target_os = "macos")]
mod screen_capture_kit;
pub mod service;
pub mod synthetic_backend;
#[cfg(any(windows, test))]
pub mod windows_graphics_capture;
