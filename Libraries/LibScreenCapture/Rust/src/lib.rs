/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// The renderer's client of its ScreenCaptureServer, for the display capture sessions that Hub granted the renderer.

#![cfg_attr(not(test), deny(clippy::arithmetic_side_effects))]

pub mod client;
mod connection;
mod event_loop;
pub mod ffi;
pub mod ipc_types;
pub mod stream;
#[cfg(test)]
mod test_support;
