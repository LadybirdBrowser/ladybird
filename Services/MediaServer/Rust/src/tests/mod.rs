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

/// The methods of a Demuxer that wraps another one, its `inner`, which describe the media and how far it is scanned.
macro_rules! forward_to_inner_demuxer {
    () => {
        fn name(&self) -> String {
            self.inner.name()
        }

        fn select_fast_seek_target_for_track(&self, track: &Track, target: Duration, mode: SeekMode) -> Duration {
            self.inner.select_fast_seek_target_for_track(track, target, mode)
        }

        fn duration_of_track(&self, track: &Track) -> DecoderErrorOr<Duration> {
            self.inner.duration_of_track(track)
        }

        fn total_duration(&self) -> DecoderErrorOr<Duration> {
            self.inner.total_duration()
        }

        fn scan_state(&self) -> Arc<DemuxerScanState> {
            self.inner.scan_state()
        }

        fn set_scan_state_change_handler(&self, event_loop: EventLoopHandle, handler: Option<ScanStateChangeHandler>) {
            self.inner.set_scan_state_change_handler(event_loop, handler);
        }
    };
}
pub(crate) use forward_to_inner_demuxer;
