/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// The CameraServer's frame path: what makes each stream's pictures of a camera's frames.

#![cfg_attr(not(test), deny(clippy::arithmetic_side_effects))]

#[cfg(feature = "allocator")]
extern crate ladybird_allocator;

#[path = "../../../../Libraries/RustDemangle.rs"]
mod rust_demangle;

#[path = "../../../../Libraries/RustPanic.rs"]
mod rust_panic;

pub mod conversion;
pub mod ffi;
pub mod input;
mod libyuv;
mod owner_loop_weak;
pub mod scaling;
pub mod session;
#[cfg(test)]
mod test_pictures;
