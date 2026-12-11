/*
 * Copyright (c) 2026-present, the Ladybird developers.
 * Copyright (c) 2022-2025, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

pub use libcore_rust::event_loop_handle::EventLoopHandle;
pub use libcore_rust::test_support::ManuallyPumpedEventLoop;
pub use libmedia_rust::test_support::*;

#[cfg(cpp_media_libraries)]
mod demuxed_media_decoding;
// The helpers that decode test media.
pub mod streams;
#[cfg(not(cpp_media_libraries))]
pub mod video_frame_pool_stand_in;
pub mod withholding_video_decoder;

// Lets a test see that something it handed over was dropped.
pub struct SetsFlagWhenDropped(pub Arc<AtomicBool>);

impl Drop for SetsFlagWhenDropped {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}
