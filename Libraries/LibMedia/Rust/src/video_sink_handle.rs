/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libipc_rust::wire::{Decode, Encode};

unsafe extern "C" {
    fn ladybird_media_process_next_video_sink_handle() -> u64;
}

// Opaque, process-unique reference to a registered video producer, resolved to a DisplayingVideoSink later.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Encode, Decode)]
pub struct VideoSinkHandle(u64);

impl VideoSinkHandle {
    pub const fn new(value: u64) -> Self {
        Self(value)
    }

    pub const fn value(&self) -> u64 {
        self.0
    }
}

pub fn allocate_video_sink_handle() -> VideoSinkHandle {
    // SAFETY: The counter is an atomic on the other side of the boundary.
    VideoSinkHandle(unsafe { ladybird_media_process_next_video_sink_handle() })
}

#[cfg(test)]
mod tests {
    use super::*;
    use libipc_rust::wire::{Decoder, Encoder};

    #[test]
    fn handles_are_told_apart() {
        let first = allocate_video_sink_handle();
        let second = allocate_video_sink_handle();
        assert_ne!(first, second);
        assert_ne!(first.value(), 0);
    }

    #[test]
    fn handles_go_as_their_number() {
        let handle = VideoSinkHandle::new(0x0102_0304_0506_0708);
        let mut encoder = Encoder::new();
        encoder.encode(&handle).unwrap();
        let (bytes, _) = encoder.finish();
        assert_eq!(bytes, 0x0102_0304_0506_0708u64.to_ne_bytes());
        assert_eq!(Decoder::new(&bytes, []).decode::<VideoSinkHandle>(), Ok(handle));
    }
}
