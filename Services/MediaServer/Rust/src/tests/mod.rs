/*
 * Copyright (c) 2026-present, the Ladybird developers.
 * Copyright (c) 2022-2025, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

pub use libcore_rust::event_loop_handle::EventLoopHandle;
pub use libcore_rust::test_support::ManuallyPumpedEventLoop;
pub use libmedia_rust::test_support::*;
pub use libmediadecoders_rust::test_support::SetsFlagWhenDropped;

#[cfg(cpp_media_libraries)]
mod demuxed_media_decoding;
pub mod read_counting_cursor;
// The helpers that decode test media.
pub mod streams;
#[cfg(not(cpp_media_libraries))]
pub mod video_frame_pool_stand_in;
pub mod withholding_video_decoder;
