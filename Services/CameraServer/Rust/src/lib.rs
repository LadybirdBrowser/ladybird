/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// The CameraServer's frame path: what makes each stream's pictures of a camera's frames.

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

pub mod conversion;
pub mod ffi;
pub mod input;
mod libyuv;
mod owner_loop_weak;
pub mod scaling;
pub mod session;
#[cfg(test)]
mod test_pictures;
