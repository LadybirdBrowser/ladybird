/*
 * Copyright (c) 2026-present, the Ladybird developers.
 * Copyright (c) 2022-2025, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::coded_frame::CodedFrame;
use crate::decoder_error::DecoderErrorOr;
use crate::demuxer_scan_state::DemuxerScanState;
use crate::media_stream::{MediaStreamCursorControl, ReadBlockedChangeHandler};
use crate::seek_mode::SeekMode;
use crate::time_ranges::TimeRanges;
use crate::track::Track;
use crate::track_type::TrackType;
use ak::time::{Duration, UnixDateTime};
use libcore_rust::event_loop_handle::EventLoopHandle;
use std::ops::{BitAnd, BitAndAssign, BitOr, BitOrAssign};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct DemuxerSeekOptions(u8);

#[allow(non_upper_case_globals)]
impl DemuxerSeekOptions {
    pub const None: Self = Self(0);
    pub const Force: Self = Self(1 << 0);
    pub const NeedCodecConfiguration: Self = Self(1 << 1);
}

pub const fn has_flag(value: DemuxerSeekOptions, flag: DemuxerSeekOptions) -> bool {
    (value.0 & flag.0) == flag.0
}

impl BitOr for DemuxerSeekOptions {
    type Output = Self;

    fn bitor(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

impl BitOrAssign for DemuxerSeekOptions {
    fn bitor_assign(&mut self, other: Self) {
        self.0 |= other.0;
    }
}

impl BitAnd for DemuxerSeekOptions {
    type Output = Self;

    fn bitand(self, other: Self) -> Self {
        Self(self.0 & other.0)
    }
}

impl BitAndAssign for DemuxerSeekOptions {
    fn bitand_assign(&mut self, other: Self) {
        self.0 &= other.0;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum DemuxerSeekResult {
    MovedPosition,
    KeptCurrentPosition,
}

// Also passes the time ranges of delivered data that has since been replaced or ended early, which the consumer
// must read again.
pub type ScanStateChangeHandler = Box<dyn Fn(&TimeRanges) + Send + Sync>;

// What other threads may do to a track's reader while the thread that owns the reader reads from it.
pub trait DemuxerTrackControl: Send + Sync {
    fn set_blocking_reads_aborted_for_track(&self);
    fn reset_blocking_reads_aborted_for_track(&self);
    fn set_read_blocked_change_handler_for_track(&self, handler: Option<ReadBlockedChangeHandler>);

    // Does nothing if the source can't send a keyframe on request.
    fn request_keyframe_for_track(&self) {}

    // Whether the source is live and its reader has been given all that it has so far, so that nothing says when more
    // follows.
    fn reader_is_caught_up_with_live_source(&self) -> bool {
        false
    }
}

// The control of a track whose reader reads the stream through a separate cursor.
pub struct CursorTrackControl {
    pub cursor_control: Arc<dyn MediaStreamCursorControl>,
}

impl DemuxerTrackControl for CursorTrackControl {
    fn set_blocking_reads_aborted_for_track(&self) {
        self.cursor_control.abort();
    }

    fn reset_blocking_reads_aborted_for_track(&self) {
        self.cursor_control.reset_abort();
    }

    fn set_read_blocked_change_handler_for_track(&self, handler: Option<ReadBlockedChangeHandler>) {
        self.cursor_control.set_blocked_change_handler(handler);
    }
}

// A demuxer's context for one track, which the thread that reads the track owns.
pub trait DemuxerTrackReader: Send {
    fn get_next_sample_for_track(&mut self) -> DecoderErrorOr<CodedFrame>;

    // Moves to the keyframe prior to the target. If the track is already reading within the GOP for that keyframe, it
    // will remain where it was unless the seek is forced. Thus, it may return with the track reading a frame past the
    // target, so the caller should ensure that a backwards seek is forced.
    fn seek_to_most_recent_keyframe(
        &mut self,
        timestamp: Duration,
        options: DemuxerSeekOptions,
    ) -> DecoderErrorOr<DemuxerSeekResult>;

    fn control(&self) -> Arc<dyn DemuxerTrackControl>;
}

pub trait Demuxer: Send + Sync {
    fn create_context_for_track(&self, track: &Track) -> DecoderErrorOr<Box<dyn DemuxerTrackReader>>;

    fn get_tracks_for_type(&self, track_type: TrackType) -> DecoderErrorOr<Vec<Track>>;
    // Returns the container's preferred track for a given track type. This must return a value if any track of the
    // given type is present.
    fn get_preferred_track_for_type(&self, track_type: TrackType) -> DecoderErrorOr<Option<Track>>;

    // Describes the demuxer and what it reads, for people diagnosing playback.
    fn name(&self) -> String;

    // A container without an index of its keyframes can't pick a better target than the one asked for.
    fn select_fast_seek_target_for_track(&self, _track: &Track, target: Duration, _mode: SeekMode) -> Duration {
        target
    }

    fn duration_of_track(&self, _track: &Track) -> DecoderErrorOr<Duration> {
        self.total_duration()
    }
    fn total_duration(&self) -> DecoderErrorOr<Duration>;

    // Returns the timeline offset if the media resource provides one.
    fn start_time_realtime(&self) -> Option<UnixDateTime> {
        None
    }

    // The earliest presentation time among the first samples of the audio and video tracks, never negative.
    fn earliest_possible_position(&self) -> Duration {
        Duration::zero()
    }

    fn scan_state(&self) -> Arc<DemuxerScanState>;
    // The handler is called on the event loop given.
    fn set_scan_state_change_handler(&self, event_loop: EventLoopHandle, handler: Option<ScanStateChangeHandler>);
}
