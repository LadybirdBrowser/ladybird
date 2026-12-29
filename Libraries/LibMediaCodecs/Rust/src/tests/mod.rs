/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

pub use crate::test_support::*;
pub use libmedia_rust::test_support::*;

// The helpers that decode test media.
pub mod streams;

// The helpers that decode test media through hardware decoders.
#[cfg(all(
    feature = "platform-decoders",
    cpp_media_libraries,
    any(windows, target_os = "linux")
))]
pub mod hardware_decode_test_harness;

#[cfg(all(
    feature = "platform-decoders",
    cpp_media_libraries,
    any(windows, target_os = "macos")
))]
pub mod platform_aac_decoding;
