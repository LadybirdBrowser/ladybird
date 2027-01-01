/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use ak::time::Duration;
use libcore_rust::event_loop_handle::EventLoopHandle;
use libmedia_rust::coded_frame::CodedFrame;
use libmedia_rust::container_id::ContainerID;
use libmedia_rust::decoder_error::{DecoderError, DecoderErrorCategory, DecoderErrorOr};
use libmedia_rust::demuxer::{
    Demuxer, DemuxerSeekOptions, DemuxerSeekResult, DemuxerTrackControl, DemuxerTrackReader, ScanStateChangeHandler,
    has_flag,
};
use libmedia_rust::demuxer_scan_state::{BufferedRangesPolicy, DemuxerScanState};
use libmedia_rust::media_stream::{ReadBlocked, ReadBlockedChangeHandler};
use libmedia_rust::seek_mode::SeekMode;
use libmedia_rust::time_ranges::{Range, TimeRanges, TrackBufferedRanges};
use libmedia_rust::track::Track;
use libmedia_rust::track_type::TrackType;
use std::cmp::{max, min};
use std::mem;
use std::ops::ControlFlow;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Weak};

#[derive(Clone, Copy, Debug)]
pub struct EarliestEvictableGroup {
    pub presentation_timestamp: Duration,
    pub bytes_freed_by_evicting_through_this_group: usize,
}

#[derive(Clone, Copy, Debug)]
pub struct LatestEvictableFrame {
    pub presentation_timestamp: Duration,
    pub decode_timestamp: Duration,
    pub byte_count: usize,
}

#[derive(Default)]
pub struct FrameRun {
    pub frames: Vec<CodedFrame>,
    pub presentation_start: Duration,
    pub highest_presentation_start: Duration,
    pub presentation_end: Duration,
}

// The cursor advances one frame at a time until something displaces it, in which case the codec
// configuration to decode from must be resolved rather than carried over from the previous frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum CursorContinuity {
    #[default]
    Continuous,
    Jumped,
    NeedsReanchoring,
}

// Where a track's reads continue from in its runs.
#[derive(Clone, Copy, Debug, Default)]
pub struct Cursor {
    pub run: usize,
    pub frame: usize,
    pub continuity: CursorContinuity,
    pub presentation_timestamp: Option<Duration>,
}

// Defers internal bookkeeping until this goes out of scope to avoid unnecessary work.
pub struct ChangeBatch {
    demuxer: Option<Arc<SourceBufferDemuxer>>,
}

impl ChangeBatch {
    pub fn new(demuxer: Option<Arc<SourceBufferDemuxer>>) -> Self {
        if let Some(demuxer) = &demuxer {
            let mut state = demuxer.lock();
            assert!(!state.in_change_batch);
            state.in_change_batch = true;
        }
        Self { demuxer }
    }
}

impl Drop for ChangeBatch {
    fn drop(&mut self) {
        let Some(demuxer) = &self.demuxer else {
            return;
        };
        let mut state = demuxer.lock();
        assert!(state.in_change_batch);
        state.in_change_batch = false;
        if state.has_unpublished_changes {
            demuxer.publish_buffered_data_changes_while_locked(&mut state);
        }
    }
}

struct TrackData {
    track: Track,

    runs: Vec<FrameRun>,
    runs_need_reordering: bool,
    cursor: Cursor,
    // The presentation time that reads have reached in the buffered ranges, which a read may only move past
    // within the range that contains it. Seeking sets it to the seek's target.
    read_anchor: Option<Duration>,
    // What the consumer was given and may still hold since the last seek.
    highest_delivered_presentation_end: Option<Duration>,
    delivered_end_of_stream: bool,

    run_ending_with_last_appended_frame: Option<usize>,
    reader_seeked_since_last_appended_run_began: bool,
    last_delivered_codec_configuration: Option<Box<[u8]>>,
    last_appended_codec_configuration: Option<Box<[u8]>>,
    codec_configuration_of_dropped_frame: Option<Box<[u8]>>,

    track_buffer_ranges: TimeRanges,
    track_buffer_ranges_maximum_gap: Duration,
    frame_intervals_to_add_to_ranges: Vec<Range>,
    track_buffer_ranges_need_rebuild: bool,
    maximum_frame_duration: Duration,
    frames_at_maximum_duration: usize,
    total_bytes: usize,
    read_blocked_change_handler: Option<ReadBlockedChangeHandler>,
    blocked_seek_target: Option<Duration>,
    read_is_blocked: bool,
}

impl TrackData {
    fn new(track: &Track) -> Self {
        Self {
            track: track.clone(),
            runs: Vec::new(),
            runs_need_reordering: false,
            cursor: Cursor::default(),
            read_anchor: None,
            highest_delivered_presentation_end: None,
            delivered_end_of_stream: false,
            run_ending_with_last_appended_frame: None,
            reader_seeked_since_last_appended_run_began: false,
            last_delivered_codec_configuration: None,
            last_appended_codec_configuration: None,
            codec_configuration_of_dropped_frame: None,
            track_buffer_ranges: TimeRanges::default(),
            track_buffer_ranges_maximum_gap: Duration::zero(),
            frame_intervals_to_add_to_ranges: Vec::new(),
            track_buffer_ranges_need_rebuild: false,
            maximum_frame_duration: Duration::zero(),
            frames_at_maximum_duration: 0,
            total_bytes: 0,
            read_blocked_change_handler: None,
            blocked_seek_target: None,
            read_is_blocked: false,
        }
    }
}

struct TrackHandle {
    track: Track,
    aborted: AtomicBool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
enum ReadProgress {
    FrameAtCursor,
    Aborted,
    EndOfStream,
    Blocked,
}

// The frames that eviction leaves in place, so that playback and any reader, including one that has yet to
// seek or is about to seek, keep the data they read next.
struct ProtectedPresentationRange {
    start: Duration,
    end: Duration,
}

struct State {
    tracks: Vec<TrackData>,

    container_id: Option<ContainerID>,
    reached_end_of_stream: bool,

    // The ranges in which every audio and video track has data, which bound what reads may deliver.
    buffered_ranges: TimeRanges,

    in_change_batch: bool,
    has_unpublished_changes: bool,

    // Guarded by m_mutex, so that track buffer mutations may move off the main thread.
    scan_state_change_handler_event_loop: Option<EventLoopHandle>,
    scan_state_change_dispatch_pending: bool,
    // Reported, then reset, by the next scan state change dispatch.
    invalidated_ranges: TimeRanges,
    frame_intervals_to_invalidate: Vec<Range>,
}

// SourceBufferDemuxer stores the coded frames of every track of a SourceBuffer and implements the Demuxer
// interface so that it can be used as a media source for PlaybackManager's data providers. It is shared between
// the SourceBuffer's track buffers (which write frames) and PlaybackManager (which reads them).
pub struct SourceBufferDemuxer {
    weak_self: Weak<SourceBufferDemuxer>,
    track_handles: Vec<TrackHandle>,

    mutex: Mutex<State>,
    data_changed: Condvar,

    // Owned by the thread that installed the change handler; mutated only via its event loop.
    scan_state: Mutex<Arc<DemuxerScanState>>,
    scan_state_change_handler: Mutex<Option<Arc<ScanStateChangeHandler>>>,
}

fn buffered_byte_count(frame: &CodedFrame) -> usize {
    let mut byte_count = SourceBufferDemuxer::BUFFERED_BYTES_PER_FRAME
        .wrapping_add(frame.data().len())
        .wrapping_add(frame.alpha_data().map_or(0, <[u8]>::len));
    if let Some(configuration) = frame.new_codec_configuration() {
        byte_count = byte_count.wrapping_add(configuration.len());
    }
    byte_count
}

const _: () = assert!(mem::size_of::<CodedFrame>() <= SourceBufferDemuxer::BUFFERED_BYTES_PER_FRAME);

impl SourceBufferDemuxer {
    // Every buffered frame is charged its own storage in addition to its data.
    pub const BUFFERED_BYTES_PER_FRAME: usize = 136;

    pub const fn buffered_ranges_policy() -> BufferedRangesPolicy {
        BufferedRangesPolicy::AllTracks
    }

    pub fn new(tracks: &[Track]) -> Arc<SourceBufferDemuxer> {
        let scan_state = DemuxerScanState {
            buffered_ranges_policy: Self::buffered_ranges_policy(),
            ..DemuxerScanState::default()
        };
        let mut track_handles = Vec::new();
        let mut track_datas = Vec::new();
        for track in tracks {
            track_handles.push(TrackHandle {
                track: track.clone(),
                aborted: AtomicBool::new(false),
            });
            track_datas.push(TrackData::new(track));
        }
        Arc::new_cyclic(|weak_self| SourceBufferDemuxer {
            weak_self: weak_self.clone(),
            track_handles,
            mutex: Mutex::new(State {
                tracks: track_datas,
                container_id: None,
                reached_end_of_stream: false,
                buffered_ranges: TimeRanges::default(),
                in_change_batch: false,
                has_unpublished_changes: false,
                scan_state_change_handler_event_loop: None,
                scan_state_change_dispatch_pending: false,
                invalidated_ranges: TimeRanges::default(),
                frame_intervals_to_invalidate: Vec::new(),
            }),
            data_changed: Condvar::new(),
            scan_state: Mutex::new(Arc::new(scan_state)),
            scan_state_change_handler: Mutex::new(None),
        })
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.mutex.lock().unwrap()
    }

    // The container of the media segments that are appended, which a change of type can change.
    pub fn set_container_id(&self, container_id: ContainerID) {
        let mut state = self.lock();
        state.container_id = Some(container_id);
    }

    // The tracks are fixed at construction, so looking one up needs no lock.
    fn track_index(&self, track: &Track) -> usize {
        for (index, handle) in self.track_handles.iter().enumerate() {
            if handle.track == *track {
                return index;
            }
        }
        unreachable!();
    }

    fn contributes_to_buffered_ranges(data: &TrackData) -> bool {
        data.track.r#type() == TrackType::Audio || data.track.r#type() == TrackType::Video
    }

    fn maximum_time_range_gap(data: &TrackData) -> Duration {
        data.maximum_frame_duration + data.maximum_frame_duration
    }

    // https://w3c.github.io/media-source/#presentation-start-time
    fn is_within_start_gap_allowance(timestamp: Duration, first_data_start: Duration) -> bool {
        // NOTE: For the purposes of determining if HTMLMediaElement's buffered contains a TimeRanges that includes the
        //       current playback position, implementations MAY choose to allow a current playback position at or after
        //       presentation start time and before the first TimeRanges to play the first TimeRanges if that TimeRanges
        //       starts within a reasonably short time, like 1 second, after presentation start time.
        const START_GAP_ALLOWANCE: Duration = Duration::from_seconds(1);
        timestamp >= Duration::zero() && timestamp < first_data_start && first_data_start <= START_GAP_ALLOWANCE
    }

    fn bring_track_buffer_ranges_up_to_date(data: &mut TrackData) {
        // https://w3c.github.io/media-source/#track-buffer-ranges
        // NOTE: Implementations MAY coalesce adjacent ranges separated by a gap smaller than 2 times the
        //       maximum frame duration buffered so far in this track buffer.
        let maximum_gap = Self::maximum_time_range_gap(data);

        if data.track_buffer_ranges_need_rebuild {
            data.track_buffer_ranges_need_rebuild = false;
            data.frame_intervals_to_add_to_ranges.clear();
            let mut frame_intervals = Vec::new();
            for run in &data.runs {
                for frame in &run.frames {
                    frame_intervals.push(Range {
                        start: frame.presented_start_timestamp(),
                        end: frame.presented_end_timestamp(),
                    });
                }
            }
            data.track_buffer_ranges = TimeRanges::default();
            data.track_buffer_ranges.add_ranges(&frame_intervals, maximum_gap);
            data.track_buffer_ranges_maximum_gap = maximum_gap;
            return;
        }

        // Only erasing frames can narrow the gap, and that rebuilds the ranges.
        assert!(maximum_gap >= data.track_buffer_ranges_maximum_gap);
        if maximum_gap > data.track_buffer_ranges_maximum_gap {
            data.track_buffer_ranges = data.track_buffer_ranges.coalesced(maximum_gap);
            data.track_buffer_ranges_maximum_gap = maximum_gap;
        }
        if !data.frame_intervals_to_add_to_ranges.is_empty() {
            data.track_buffer_ranges
                .add_ranges(&data.frame_intervals_to_add_to_ranges, maximum_gap);
            data.frame_intervals_to_add_to_ranges = Vec::new();
        }
    }

    pub fn track_buffer_ranges(&self, track: &Track) -> TimeRanges {
        let state = self.lock();
        state.tracks[self.track_index(track)].track_buffer_ranges.clone()
    }

    pub fn buffered_ranges(&self) -> TimeRanges {
        let state = self.lock();
        state.buffered_ranges.clone()
    }

    fn highest_end_time_while_locked(state: &State) -> Duration {
        let mut highest_end_time = Duration::zero();
        for data in &state.tracks {
            highest_end_time = max(highest_end_time, data.track_buffer_ranges.highest_end_time());
        }
        highest_end_time
    }

    fn track_buffered_ranges_while_locked(state: &State) -> Vec<TrackBufferedRanges> {
        let mut track_buffered_ranges = Vec::new();
        for data in &state.tracks {
            if Self::contributes_to_buffered_ranges(data) {
                track_buffered_ranges.push(TrackBufferedRanges {
                    track_identifier: data.track.identifier() as u64,
                    time_ranges: data.track_buffer_ranges.clone(),
                    reached_end_of_stream: state.reached_end_of_stream,
                });
            }
        }
        track_buffered_ranges
    }

    pub fn track_buffered_ranges(&self) -> Vec<TrackBufferedRanges> {
        let state = self.lock();
        Self::track_buffered_ranges_while_locked(&state)
    }

    fn scan_state_while_locked(state: &State) -> DemuxerScanState {
        DemuxerScanState {
            track_buffered_ranges: Self::track_buffered_ranges_while_locked(state),
            buffered_ranges_policy: Self::buffered_ranges_policy(),
            reached_end_of_stream: state.reached_end_of_stream,
            duration: Self::highest_end_time_while_locked(state),
            ..DemuxerScanState::default()
        }
    }

    fn buffered_data_changed_while_locked(&self, state: &mut State) {
        state.has_unpublished_changes = true;
        if !state.in_change_batch {
            self.publish_buffered_data_changes_while_locked(state);
        }
    }

    fn publish_buffered_data_changes_while_locked(&self, state: &mut State) {
        state.has_unpublished_changes = false;
        for data in &mut state.tracks {
            Self::bring_track_buffer_ranges_up_to_date(data);
        }
        if !state.frame_intervals_to_invalidate.is_empty() {
            state
                .invalidated_ranges
                .add_ranges(&state.frame_intervals_to_invalidate, Duration::zero());
            state.frame_intervals_to_invalidate = Vec::new();
        }

        state.buffered_ranges = Self::scan_state_while_locked(state).buffered_ranges();
        self.unblock_reads_that_can_progress_while_locked(state);
        self.data_changed.notify_all();
        self.queue_scan_state_change_dispatch_while_locked(state);
    }

    fn extend_run_bounds_for_frame(run: &mut FrameRun, frame: &CodedFrame) {
        let start = frame.presented_start_timestamp();
        let end = frame.presented_end_timestamp();
        if run.frames.is_empty() {
            run.presentation_start = start;
            run.highest_presentation_start = start;
            run.presentation_end = end;
        } else {
            run.presentation_start = min(run.presentation_start, start);
            run.highest_presentation_start = max(run.highest_presentation_start, start);
            run.presentation_end = max(run.presentation_end, end);
        }
    }

    fn recalculate_run_bounds(run: &mut FrameRun) {
        assert!(!run.frames.is_empty());
        run.presentation_start = run.frames[0].presented_start_timestamp();
        run.highest_presentation_start = run.presentation_start;
        run.presentation_end = run.presentation_start;
        for frame in &run.frames {
            let start = frame.presented_start_timestamp();
            let end = frame.presented_end_timestamp();
            run.presentation_start = min(run.presentation_start, start);
            run.highest_presentation_start = max(run.highest_presentation_start, start);
            run.presentation_end = max(run.presentation_end, end);
        }
    }

    // A run's first frame carries the codec configuration to decode it from, so a run never has to be searched
    // past to find one.
    fn codec_configuration_after_frame_prefix(run: &FrameRun, frame_count: usize) -> Option<&[u8]> {
        assert!(frame_count <= run.frames.len());
        run.frames[..frame_count]
            .iter()
            .rev()
            .find_map(|frame| frame.new_codec_configuration())
    }

    pub fn highest_presentation_timestamp(&self, track: &Track) -> Duration {
        let state = self.lock();
        let mut highest_presentation_timestamp = Duration::zero();
        for run in &state.tracks[self.track_index(track)].runs {
            highest_presentation_timestamp = max(highest_presentation_timestamp, run.highest_presentation_start);
        }
        highest_presentation_timestamp
    }

    pub fn carry_codec_configuration_of_dropped_frame(&self, track: &Track, frame: &CodedFrame) {
        let Some(configuration) = frame.new_codec_configuration() else {
            return;
        };
        let mut state = self.lock();
        state.tracks[self.track_index(track)].codec_configuration_of_dropped_frame = Some(Box::from(configuration));
    }

    pub fn add_coded_frame(&self, track: &Track, mut frame: CodedFrame) {
        let mut state = self.lock();
        let index = self.track_index(track);
        let data = &mut state.tracks[index];

        if data.codec_configuration_of_dropped_frame.is_some() {
            if frame.new_codec_configuration().is_none() {
                frame.set_new_codec_configuration(data.codec_configuration_of_dropped_frame.take().unwrap());
            }
            data.codec_configuration_of_dropped_frame = None;
        }

        let update_last_appended_codec_configuration = |data: &mut TrackData, frame: &CodedFrame| {
            if let Some(configuration) = frame.new_codec_configuration() {
                data.last_appended_codec_configuration = Some(Box::from(configuration));
            }
        };

        // A frame continues the run of the last appended frame when it decodes no earlier than that frame, without a
        // gap that would make the two sides separately decodable.
        let mut run_to_continue = data.run_ending_with_last_appended_frame;
        if let Some(run_index) = run_to_continue {
            let previous = data.runs[run_index].frames.last().unwrap();
            let delta = frame.decode_timestamp() - previous.decode_timestamp();
            let maximum_duration = data.maximum_frame_duration.max(previous.duration());
            if delta < Duration::zero() || delta > maximum_duration + maximum_duration {
                run_to_continue = None;
            }
        }

        // AD-HOC: Coded frame eviction can remove the random access point that a frame decodes from after its
        //         coded frame group began, leaving the frame with nothing to be decoded from.
        if run_to_continue.is_none() && !frame.is_keyframe() {
            update_last_appended_codec_configuration(data, &frame);
            return;
        }

        Self::count_frame_duration(data, frame.presented_duration());
        data.frame_intervals_to_add_to_ranges.push(Range {
            start: frame.presented_start_timestamp(),
            end: frame.presented_end_timestamp(),
        });

        if let Some(run_index) = run_to_continue {
            Self::extend_run_bounds_for_frame(&mut data.runs[run_index], &frame);
            update_last_appended_codec_configuration(data, &frame);
            data.total_bytes = data.total_bytes.wrapping_add(buffered_byte_count(&frame));
            data.runs[run_index].frames.push(frame);
            Self::note_run_start_changed(data, run_index);
            Self::restore_run_order(data);
            self.buffered_data_changed_while_locked(&mut state);
            return;
        }

        let mut run = FrameRun::default();
        if frame.new_codec_configuration().is_none()
            && let Some(last_appended_codec_configuration) = &data.last_appended_codec_configuration
        {
            frame.set_new_codec_configuration(last_appended_codec_configuration.clone());
        }
        Self::extend_run_bounds_for_frame(&mut run, &frame);
        update_last_appended_codec_configuration(data, &frame);
        data.total_bytes = data.total_bytes.wrapping_add(buffered_byte_count(&frame));
        run.frames.push(frame);

        let insert_index = Self::first_run_starting_at_or_after(data, run.presentation_start);
        data.runs.insert(insert_index, run);
        Self::verify_runs_are_ordered_around_index(data, insert_index);
        if insert_index <= data.cursor.run && !data.runs.is_empty() {
            data.cursor.run = min(data.cursor.run.wrapping_add(1), data.runs.len().wrapping_sub(1));
        }
        data.run_ending_with_last_appended_frame = Some(insert_index);
        data.reader_seeked_since_last_appended_run_began = false;

        self.buffered_data_changed_while_locked(&mut state);
    }

    // Delivery is in decode order, so a reordered frame's presentation can end after that of a later delivered frame.
    fn note_delivered_frame(data: &mut TrackData, frame: &CodedFrame) {
        let end = frame.presented_end_timestamp();
        if data
            .highest_delivered_presentation_end
            .is_none_or(|highest_end| end > highest_end)
        {
            data.highest_delivered_presentation_end = Some(end);
        }
    }

    fn note_cursor_jumped(cursor: &mut Cursor) {
        if cursor.continuity == CursorContinuity::Continuous {
            cursor.continuity = CursorContinuity::Jumped;
        }
    }

    fn first_run_starting_at_or_after(data: &TrackData, presentation_start: Duration) -> usize {
        data.runs
            .partition_point(|run| run.presentation_start < presentation_start)
    }

    fn note_run_start_changed(data: &mut TrackData, run_index: usize) {
        let start = data.runs[run_index].presentation_start;
        if run_index > 0 && data.runs[run_index.wrapping_sub(1)].presentation_start > start {
            data.runs_need_reordering = true;
        }
        if run_index.wrapping_add(1) < data.runs.len()
            && start > data.runs[run_index.wrapping_add(1)].presentation_start
        {
            data.runs_need_reordering = true;
        }
    }

    // Operations walk the runs by index while changing them, so the order is only restored once they are done.
    fn restore_run_order(data: &mut TrackData) {
        if !data.runs_need_reordering {
            return;
        }
        data.runs_need_reordering = false;

        let mut old_indices: Vec<usize> = (0..data.runs.len()).collect();
        old_indices.sort_by(|&a, &b| data.runs[a].presentation_start.cmp(&data.runs[b].presentation_start));

        let mut runs = Vec::with_capacity(data.runs.len());
        let mut current_run = data.cursor.run;
        let mut run_ending_with_last_appended_frame = None;
        for (new_index, &old_index) in old_indices.iter().enumerate() {
            if old_index == data.cursor.run {
                current_run = new_index;
            }
            if data.run_ending_with_last_appended_frame == Some(old_index) {
                run_ending_with_last_appended_frame = Some(new_index);
            }
            runs.push(mem::take(&mut data.runs[old_index]));
        }
        data.runs = runs;
        data.cursor.run = current_run;
        data.run_ending_with_last_appended_frame = run_ending_with_last_appended_frame;
    }

    fn verify_runs_are_ordered_around_index(data: &TrackData, run_index: usize) {
        if run_index > 0 {
            assert!(data.runs[run_index.wrapping_sub(1)].presentation_start <= data.runs[run_index].presentation_start);
        }
        if run_index.wrapping_add(1) < data.runs.len() {
            assert!(data.runs[run_index].presentation_start <= data.runs[run_index.wrapping_add(1)].presentation_start);
        }
    }

    fn split_run(data: &mut TrackData, run_index: usize, split_at: usize, codec_configuration_before_tail: Box<[u8]>) {
        let run = &mut data.runs[run_index];
        assert!(split_at > 0 && split_at < run.frames.len());

        let mut tail = FrameRun {
            frames: run.frames.split_off(split_at),
            ..FrameRun::default()
        };
        if tail.frames[0].new_codec_configuration().is_none() {
            data.total_bytes = data.total_bytes.wrapping_add(codec_configuration_before_tail.len());
            tail.frames[0].set_new_codec_configuration(codec_configuration_before_tail);
        }
        Self::recalculate_run_bounds(&mut data.runs[run_index]);
        Self::recalculate_run_bounds(&mut tail);

        let insert_index = run_index.wrapping_add(1);
        data.runs.insert(insert_index, tail);
        Self::note_run_start_changed(data, run_index);
        Self::note_run_start_changed(data, insert_index);
        if data.cursor.run == run_index && data.cursor.frame >= split_at {
            data.cursor.run = insert_index;
            data.cursor.frame = data.cursor.frame.wrapping_sub(split_at);
        } else if data.cursor.run >= insert_index {
            data.cursor.run = data.cursor.run.wrapping_add(1);
        }
        if data.run_ending_with_last_appended_frame == Some(run_index) {
            data.run_ending_with_last_appended_frame = Some(insert_index);
        } else if let Some(run_ending_with_last_appended_frame) = data.run_ending_with_last_appended_frame
            && run_ending_with_last_appended_frame >= insert_index
        {
            data.run_ending_with_last_appended_frame = Some(run_ending_with_last_appended_frame.wrapping_add(1));
        }
    }

    fn removed_frames_overlap_group_of_pictures_being_read(
        cursor_run: &FrameRun,
        cursor_frame_index: usize,
        first_removed_frame_index: usize,
        removed_frame_count: usize,
    ) -> bool {
        assert!(!cursor_run.frames.is_empty());
        let last_frame_index = cursor_run.frames.len().wrapping_sub(1);
        let frame_index_in_group = min(cursor_frame_index, last_frame_index);

        let mut group_start_index = frame_index_in_group;
        while group_start_index > 0 && !cursor_run.frames[group_start_index].is_keyframe() {
            group_start_index = group_start_index.wrapping_sub(1);
        }
        let mut group_end_index = frame_index_in_group.wrapping_add(1);
        while group_end_index < cursor_run.frames.len() && !cursor_run.frames[group_end_index].is_keyframe() {
            group_end_index = group_end_index.wrapping_add(1);
        }

        first_removed_frame_index < group_end_index
            && first_removed_frame_index.wrapping_add(removed_frame_count) > group_start_index
    }

    fn erase_frames_and_dependants(
        frame_intervals_to_invalidate: &mut Vec<Range>,
        data: &mut TrackData,
        run_index: usize,
        first_frame: usize,
        minimum_frame_count: usize,
    ) -> usize {
        let run = &data.runs[run_index];
        assert!(minimum_frame_count > 0);
        assert!(first_frame.wrapping_add(minimum_frame_count) <= run.frames.len());
        let total_bytes_before_erasing = data.total_bytes;

        let mut bytes: usize = 0;
        let mut frame_count: usize = 0;
        let mut removed_frames_with_the_maximum_duration: usize = 0;
        for frame in &run.frames[first_frame..] {
            if frame_count >= minimum_frame_count && frame.is_keyframe() {
                break;
            }
            if let Some(highest_delivered_presentation_end) = data.highest_delivered_presentation_end
                && frame.presented_start_timestamp() < highest_delivered_presentation_end
            {
                frame_intervals_to_invalidate.push(Range {
                    start: frame.presented_start_timestamp(),
                    end: frame.presented_end_timestamp(),
                });
            }
            bytes = bytes.wrapping_add(buffered_byte_count(frame));
            if frame.presented_duration() == data.maximum_frame_duration {
                removed_frames_with_the_maximum_duration = removed_frames_with_the_maximum_duration.wrapping_add(1);
            }
            frame_count = frame_count.wrapping_add(1);
        }

        let mut codec_configuration_before_remaining_frames: Box<[u8]> = Box::default();
        if first_frame.wrapping_add(frame_count) < run.frames.len() {
            let configuration =
                Self::codec_configuration_after_frame_prefix(run, first_frame.wrapping_add(frame_count));
            if let Some(configuration) = configuration {
                codec_configuration_before_remaining_frames = Box::from(configuration);
            }
        }

        // The frames replacing the group being read may land in another run, so reads must find them by time.
        if data.cursor.run == run_index
            && Self::removed_frames_overlap_group_of_pictures_being_read(
                run,
                data.cursor.frame,
                first_frame,
                frame_count,
            )
        {
            data.cursor.continuity = CursorContinuity::NeedsReanchoring;
        }

        if data.run_ending_with_last_appended_frame == Some(run_index)
            && first_frame.wrapping_add(frame_count) == run.frames.len()
        {
            data.run_ending_with_last_appended_frame = None;
        }

        data.total_bytes = data.total_bytes.wrapping_sub(bytes);
        data.runs[run_index]
            .frames
            .drain(first_frame..first_frame.wrapping_add(frame_count));
        data.track_buffer_ranges_need_rebuild = true;
        Self::decrement_frames_with_maximum_duration(data, removed_frames_with_the_maximum_duration);

        if data.cursor.run == run_index {
            if data.cursor.frame >= first_frame.wrapping_add(frame_count) {
                data.cursor.frame = data.cursor.frame.wrapping_sub(frame_count);
            } else if data.cursor.frame >= first_frame {
                data.cursor.frame = first_frame;
                Self::note_cursor_jumped(&mut data.cursor);
            }
        }

        if data.runs[run_index].frames.is_empty() {
            data.runs.remove(run_index);
            if let Some(run_ending_with_last_appended_frame) = data.run_ending_with_last_appended_frame
                && run_ending_with_last_appended_frame > run_index
            {
                data.run_ending_with_last_appended_frame = Some(run_ending_with_last_appended_frame.wrapping_sub(1));
            }
            if data.cursor.run > run_index {
                data.cursor.run = data.cursor.run.wrapping_sub(1);
            } else if data.cursor.run == run_index {
                data.cursor.continuity = CursorContinuity::NeedsReanchoring;
            }
            return total_bytes_before_erasing.saturating_sub(data.total_bytes);
        }

        if first_frame == 0 {
            if data.runs[run_index].frames[0].new_codec_configuration().is_none() {
                data.total_bytes = data
                    .total_bytes
                    .wrapping_add(codec_configuration_before_remaining_frames.len());
                data.runs[run_index].frames[0].set_new_codec_configuration(codec_configuration_before_remaining_frames);
            }
        } else if first_frame < data.runs[run_index].frames.len() {
            assert!(data.runs[run_index].frames[first_frame].is_keyframe());
            Self::split_run(
                data,
                run_index,
                first_frame,
                codec_configuration_before_remaining_frames,
            );
            return total_bytes_before_erasing.saturating_sub(data.total_bytes);
        }
        Self::recalculate_run_bounds(&mut data.runs[run_index]);
        Self::note_run_start_changed(data, run_index);
        total_bytes_before_erasing.saturating_sub(data.total_bytes)
    }

    pub fn remove_coded_frames_and_dependants_in_range(&self, track: &Track, start: Duration, end: Duration) {
        let _ = self
            .remove_coded_frames_and_dependants_in_range_returning_presentation_timestamp_at(track, start, end, None);
    }

    pub fn remove_coded_frames_and_dependants_in_range_returning_presentation_timestamp_at(
        &self,
        track: &Track,
        start: Duration,
        end: Duration,
        last_decode_timestamp: Option<Duration>,
    ) -> Option<Duration> {
        let mut state = self.lock();
        let index = self.track_index(track);
        let State {
            tracks,
            frame_intervals_to_invalidate,
            ..
        } = &mut *state;
        let data = &mut tracks[index];

        let mut removed_frame_presentation_timestamp = None;

        for run_index in (0..data.runs.len()).rev() {
            let run = &data.runs[run_index];
            if run.presentation_end <= start || run.presentation_start >= end {
                continue;
            }

            let mut first_index = None;
            let mut last_index: usize = 0;
            for (index, frame) in run.frames.iter().enumerate() {
                let timestamp = frame.presented_start_timestamp();
                if timestamp < start || timestamp >= end {
                    continue;
                }
                if first_index.is_none() {
                    first_index = Some(index);
                }
                last_index = index;
            }
            let Some(first_index) = first_index else {
                continue;
            };

            for (index, frame) in run.frames.iter().enumerate().skip(first_index) {
                if index > last_index && frame.is_keyframe() {
                    break;
                }
                if last_decode_timestamp == Some(frame.decode_timestamp()) {
                    removed_frame_presentation_timestamp = Some(frame.presented_start_timestamp());
                }
            }

            Self::erase_frames_and_dependants(
                frame_intervals_to_invalidate,
                data,
                run_index,
                first_index,
                last_index.wrapping_sub(first_index).wrapping_add(1),
            );
        }

        Self::restore_run_order(data);
        self.buffered_data_changed_while_locked(&mut state);

        removed_frame_presentation_timestamp
    }

    pub fn total_bytes(&self, track: &Track) -> usize {
        let state = self.lock();
        state.tracks[self.track_index(track)].total_bytes
    }

    fn protected_presentation_range_while_locked(
        state: &State,
        data: &TrackData,
        current_time: Duration,
    ) -> ProtectedPresentationRange {
        let mut range = ProtectedPresentationRange {
            start: current_time,
            end: current_time,
        };
        let mut include = |timestamp: Duration| {
            range.start = min(range.start, timestamp);
            range.end = max(range.end, timestamp);
        };
        if let Some(presentation_timestamp) = data.cursor.presentation_timestamp
            && !Self::reader_has_yet_to_seek_to_while_locked(state, data, current_time)
        {
            include(presentation_timestamp);
        }
        // A reader's first read follows a seek to the playback position, and a later seek can move its cursor back to a
        // keyframe before the position, so the frame that a seek to the position would land on is always protected.
        // Neither a reader arriving nor a seek moving forward can then make frames unevictable after they were counted.
        let mut cursor_of_a_reader_seeking_now = Cursor::default();
        if Self::move_cursor_to_presentation_time_while_locked(
            state,
            data,
            &mut cursor_of_a_reader_seeking_now,
            current_time,
        ) {
            include(cursor_of_a_reader_seeking_now.presentation_timestamp.unwrap());
        }
        range
    }

    fn range_being_played_while_locked(state: &State, data: &TrackData, current_time: Duration) -> Option<Range> {
        // Playback stalls at the end of a range, or slightly past it when another track's data reaches further.
        let maximum_gap = Self::maximum_time_range_gap(data);
        let range_at = |timestamp: Duration| {
            data.track_buffer_ranges
                .iter()
                .find(|range| range.start <= timestamp && timestamp <= range.end + maximum_gap)
                .copied()
        };
        if let Some(range) = range_at(current_time) {
            return Some(range);
        }

        let mut cursor = Cursor::default();
        if !Self::move_cursor_to_presentation_time_while_locked(state, data, &mut cursor, current_time) {
            return None;
        }
        range_at(cursor.presentation_timestamp.unwrap())
    }

    // Reads stay within one buffered range, so a cursor in another range than the playback position is left over from
    // before a seek. It stays there for as long as the data at the seek's target is missing.
    fn reader_has_yet_to_seek_to_while_locked(state: &State, data: &TrackData, current_time: Duration) -> bool {
        let Some(timestamp) = data.cursor.presentation_timestamp else {
            return false;
        };
        Self::range_being_played_while_locked(state, data, current_time)
            .is_none_or(|range| timestamp < range.start || timestamp > range.end)
    }

    // Data may be appended at a seek's target ahead of the seek, so the last appended run is only given up once a seek
    // has gone elsewhere.
    fn last_appended_run_is_evictable_while_locked(state: &State, data: &TrackData, current_time: Duration) -> bool {
        let Some(run_index) = data.run_ending_with_last_appended_frame else {
            return false;
        };
        let seeked = data.reader_seeked_since_last_appended_run_began
            || Self::reader_has_yet_to_seek_to_while_locked(state, data, current_time);
        let run = &data.runs[run_index];
        seeked
            && Self::range_being_played_while_locked(state, data, current_time)
                .is_none_or(|range| run.presentation_end < range.start || run.presentation_start > range.end)
    }

    fn run_ends_at_last_appended_frame(data: &TrackData, run_index: usize) -> bool {
        data.run_ending_with_last_appended_frame == Some(run_index)
    }

    fn for_each_earliest_evictable_group(
        data: &TrackData,
        protected_start: Duration,
        mut callback: impl FnMut(Duration, usize) -> ControlFlow<()>,
    ) {
        let mut bytes: usize = 0;
        for run_index in 0..data.runs.len() {
            let frames = &data.runs[run_index].frames;

            // Eviction that stops within a run moves the last evicted configuration onto the first remaining frame.
            let mut last_evicted_configuration_size: usize = 0;

            let mut group_start: usize = 0;
            while group_start < frames.len() {
                let mut group_end = group_start.wrapping_add(1);
                while group_end < frames.len() && !frames[group_end].is_keyframe() {
                    group_end = group_end.wrapping_add(1);
                }

                let mut group_bytes: usize = 0;
                let mut group_configuration_size = None;
                for frame in &frames[group_start..group_end] {
                    if frame.presented_start_timestamp() >= protected_start {
                        return;
                    }
                    group_bytes = group_bytes.wrapping_add(buffered_byte_count(frame));
                    if let Some(configuration) = frame.new_codec_configuration() {
                        group_configuration_size = Some(configuration.len());
                    }
                }
                if group_end == frames.len() && Self::run_ends_at_last_appended_frame(data, run_index) {
                    return;
                }

                bytes = bytes.wrapping_add(group_bytes);
                if let Some(group_configuration_size) = group_configuration_size {
                    last_evicted_configuration_size = group_configuration_size;
                }

                let mut freed_bytes = bytes;
                if group_end < frames.len() && frames[group_end].new_codec_configuration().is_none() {
                    freed_bytes = freed_bytes.wrapping_sub(last_evicted_configuration_size);
                }
                if callback(frames[group_start].presented_start_timestamp(), freed_bytes).is_break() {
                    return;
                }
                group_start = group_end;
            }
        }
    }

    pub fn evictable_bytes_when_taking_all_earliest_frames(&self, track: &Track, current_time: Duration) -> usize {
        let state = self.lock();
        let mut bytes: usize = 0;
        let data = &state.tracks[self.track_index(track)];
        Self::for_each_earliest_evictable_group(
            data,
            Self::protected_presentation_range_while_locked(&state, data, current_time).start,
            |_, freed_bytes| {
                bytes = freed_bytes;
                ControlFlow::Continue(())
            },
        );
        bytes
    }

    // The groups are listed in the order that eviction takes them, until evicting them would free the wanted bytes.
    pub fn earliest_evictable_groups(
        &self,
        track: &Track,
        current_time: Duration,
        wanted_bytes: usize,
    ) -> Vec<EarliestEvictableGroup> {
        let state = self.lock();
        let mut groups = Vec::new();
        let data = &state.tracks[self.track_index(track)];
        Self::for_each_earliest_evictable_group(
            data,
            Self::protected_presentation_range_while_locked(&state, data, current_time).start,
            |presentation_timestamp, freed_bytes| {
                groups.push(EarliestEvictableGroup {
                    presentation_timestamp,
                    bytes_freed_by_evicting_through_this_group: freed_bytes,
                });
                if freed_bytes >= wanted_bytes {
                    return ControlFlow::Break(());
                }
                ControlFlow::Continue(())
            },
        );
        groups
    }

    pub fn take_earliest_groups(&self, track: &Track, mut group_count: usize) -> usize {
        let mut state = self.lock();
        assert!(!state.reached_end_of_stream);
        let index = self.track_index(track);
        let State {
            tracks,
            frame_intervals_to_invalidate,
            ..
        } = &mut *state;
        let data = &mut tracks[index];

        let mut bytes: usize = 0;
        while group_count > 0 {
            assert!(!data.runs.is_empty());
            let frames = &data.runs[0].frames;
            let mut frame_count: usize = 0;
            while group_count > 0 && frame_count < frames.len() {
                frame_count = frame_count.wrapping_add(1);
                while frame_count < frames.len() && !frames[frame_count].is_keyframe() {
                    frame_count = frame_count.wrapping_add(1);
                }
                group_count = group_count.wrapping_sub(1);
            }
            bytes = bytes.wrapping_add(Self::erase_frames_and_dependants(
                frame_intervals_to_invalidate,
                data,
                0,
                0,
                frame_count,
            ));
        }
        Self::restore_run_order(data);
        self.buffered_data_changed_while_locked(&mut state);
        bytes
    }

    // The frames are listed in the order that eviction takes them, until evicting them would free the wanted bytes.
    pub fn latest_evictable_frames(
        &self,
        track: &Track,
        current_time: Duration,
        wanted_bytes: usize,
    ) -> Vec<LatestEvictableFrame> {
        let state = self.lock();
        let data = &state.tracks[self.track_index(track)];

        let protected_end = Self::protected_presentation_range_while_locked(&state, data, current_time).end;
        let may_evict_last_appended_run = Self::last_appended_run_is_evictable_while_locked(&state, data, current_time);
        let mut evictable_frames = Vec::new();
        let mut bytes: usize = 0;
        for run_index in (0..data.runs.len()).rev() {
            if Self::run_ends_at_last_appended_frame(data, run_index) && !may_evict_last_appended_run {
                break;
            }
            let frames = &data.runs[run_index].frames;
            for frame in frames.iter().rev() {
                if frame.presented_start_timestamp() <= protected_end {
                    return evictable_frames;
                }
                let byte_count = buffered_byte_count(frame);
                evictable_frames.push(LatestEvictableFrame {
                    presentation_timestamp: frame.presented_start_timestamp(),
                    decode_timestamp: frame.decode_timestamp(),
                    byte_count,
                });
                bytes = bytes.wrapping_add(byte_count);
                if bytes >= wanted_bytes {
                    return evictable_frames;
                }
            }
        }
        evictable_frames
    }

    pub fn take_latest_frames(&self, track: &Track, mut frame_count: usize) -> usize {
        let mut state = self.lock();
        assert!(!state.reached_end_of_stream);
        let index = self.track_index(track);
        let State {
            tracks,
            frame_intervals_to_invalidate,
            ..
        } = &mut *state;
        let data = &mut tracks[index];

        let mut bytes: usize = 0;
        while frame_count > 0 {
            assert!(!data.runs.is_empty());
            let run_index = data.runs.len().wrapping_sub(1);
            let run_frame_count = data.runs[run_index].frames.len();
            let count = min(frame_count, run_frame_count);
            bytes = bytes.wrapping_add(Self::erase_frames_and_dependants(
                frame_intervals_to_invalidate,
                data,
                run_index,
                run_frame_count.wrapping_sub(count),
                count,
            ));
            frame_count = frame_count.wrapping_sub(count);
        }
        Self::restore_run_order(data);
        self.buffered_data_changed_while_locked(&mut state);
        bytes
    }

    pub fn set_reached_end_of_stream(&self) {
        let mut state = self.lock();
        state.reached_end_of_stream = true;
        self.buffered_data_changed_while_locked(&mut state);
    }

    pub fn clear_reached_end_of_stream(&self) {
        let mut state = self.lock();
        state.reached_end_of_stream = false;
        let State {
            tracks,
            invalidated_ranges,
            ..
        } = &mut *state;
        for data in tracks {
            if !data.delivered_end_of_stream {
                continue;
            }
            data.delivered_end_of_stream = false;
            invalidated_ranges.add_range(
                data.highest_delivered_presentation_end.unwrap_or(Duration::zero()),
                Duration::max(),
                Duration::zero(),
            );
        }
        self.buffered_data_changed_while_locked(&mut state);
    }

    fn count_frame_duration(data: &mut TrackData, duration: Duration) {
        if duration > data.maximum_frame_duration {
            data.maximum_frame_duration = duration;
            data.frames_at_maximum_duration = 1;
            return;
        }
        if duration == data.maximum_frame_duration {
            data.frames_at_maximum_duration = data.frames_at_maximum_duration.wrapping_add(1);
        }
    }

    fn decrement_frames_with_maximum_duration(data: &mut TrackData, count: usize) {
        assert!(data.frames_at_maximum_duration >= count);
        data.frames_at_maximum_duration = data.frames_at_maximum_duration.wrapping_sub(count);

        if data.frames_at_maximum_duration == 0 {
            data.maximum_frame_duration = Duration::zero();
            let runs = mem::take(&mut data.runs);
            for run in &runs {
                for frame in &run.frames {
                    Self::count_frame_duration(data, frame.presented_duration());
                }
            }
            data.runs = runs;
        }
    }

    fn find_run_to_play_from_while_locked(state: &State, data: &TrackData, timestamp: Duration) -> Option<usize> {
        if data.runs.is_empty() {
            return None;
        }

        for (index, run) in data.runs.iter().enumerate() {
            if run.presentation_start > timestamp {
                // A hole no wider than the permitted gap size plays from the preceding run first.
                if index > 0
                    && run.presentation_start - data.runs[index.wrapping_sub(1)].presentation_end
                        <= Self::maximum_time_range_gap(data)
                {
                    return Some(index.wrapping_sub(1));
                }
                // Resolve seeks to the following run if they are within the permitted gap size.
                if run.presentation_start - timestamp <= Self::maximum_time_range_gap(data) {
                    return Some(index);
                }
                if index == 0 && Self::is_within_start_gap_allowance(timestamp, run.presentation_start) {
                    return Some(index);
                }
                return None;
            }

            if timestamp < run.presentation_end {
                return Some(index);
            }
        }

        if state.reached_end_of_stream {
            return Some(data.runs.len().wrapping_sub(1));
        }
        None
    }

    fn codec_configuration_at_position(runs: &[FrameRun], run_index: usize, frame_index: usize) -> Option<&[u8]> {
        let run = &runs[run_index];
        assert!(frame_index < run.frames.len());
        Self::codec_configuration_after_frame_prefix(run, frame_index.wrapping_add(1))
    }

    fn may_read_frame_while_locked(state: &State, data: &TrackData, frame: &CodedFrame) -> bool {
        if !Self::contributes_to_buffered_ranges(data) || data.read_anchor.is_none() {
            return true;
        }

        // Frames up to the anchor are reordered frames, or the ones that a seek's target is decoded from.
        let anchor = data.read_anchor.unwrap();
        if frame.presented_start_timestamp() <= anchor {
            return true;
        }

        // A read may only move forward within the buffered range that it is already in. A seek target shortly before a
        // range plays from that range, as the track's own seeks do.
        let Some(range) = state.buffered_ranges.range_at_or_after(anchor) else {
            return false;
        };
        if range.start > anchor + Self::maximum_time_range_gap(data)
            && !Self::is_within_start_gap_allowance(anchor, state.buffered_ranges[0].start)
        {
            return false;
        }
        frame.presented_start_timestamp() < range.end
    }

    fn continue_into_next_run_while_locked(data: &TrackData, cursor: &mut Cursor) -> bool {
        if cursor.run.wrapping_add(1) >= data.runs.len() {
            return false;
        }
        let current_run = &data.runs[cursor.run];
        let next_run = &data.runs[cursor.run.wrapping_add(1)];
        let gap = next_run.presentation_start - current_run.presentation_end;
        if gap > Self::maximum_time_range_gap(data) {
            return false;
        }

        cursor.run = cursor.run.wrapping_add(1);
        cursor.frame = 0;
        Self::note_cursor_jumped(cursor);

        true
    }

    fn advance_cursor_to_next_readable_frame_while_locked(
        &self,
        state: &State,
        track_index: usize,
        cursor: &mut Cursor,
    ) -> ReadProgress {
        let data = &state.tracks[track_index];
        loop {
            let mut has_frame_at_cursor = false;
            if cursor.continuity == CursorContinuity::NeedsReanchoring {
                let anchor = cursor.presentation_timestamp.unwrap_or(Duration::zero());
                if Self::move_cursor_to_presentation_time_while_locked(state, data, cursor, anchor) {
                    continue;
                }
            } else if cursor.run < data.runs.len() && cursor.frame < data.runs[cursor.run].frames.len() {
                has_frame_at_cursor = true;
                if Self::may_read_frame_while_locked(state, data, &data.runs[cursor.run].frames[cursor.frame]) {
                    return ReadProgress::FrameAtCursor;
                }
            } else if Self::continue_into_next_run_while_locked(data, cursor) {
                continue;
            }
            if self.track_handles[track_index].aborted.load(Ordering::SeqCst) {
                return ReadProgress::Aborted;
            }
            // Once the stream has ended, a frame outside the buffered ranges will never become readable.
            if state.reached_end_of_stream && (has_frame_at_cursor || cursor.run.wrapping_add(1) >= data.runs.len()) {
                return ReadProgress::EndOfStream;
            }
            return ReadProgress::Blocked;
        }
    }

    fn set_read_is_blocked_while_locked(data: &mut TrackData, blocked: bool) {
        if data.read_is_blocked == blocked {
            return;
        }
        data.read_is_blocked = blocked;
        if let Some(read_blocked_change_handler) = &mut data.read_blocked_change_handler {
            read_blocked_change_handler(if blocked { ReadBlocked::Yes } else { ReadBlocked::No });
        }
    }

    fn unblock_reads_that_can_progress_while_locked(&self, state: &mut State) {
        for index in 0..state.tracks.len() {
            if !state.tracks[index].read_is_blocked {
                continue;
            }
            if let Some(blocked_seek_target) = state.tracks[index].blocked_seek_target {
                if Self::find_run_to_play_from_while_locked(&*state, &state.tracks[index], blocked_seek_target)
                    .is_some()
                {
                    Self::set_read_is_blocked_while_locked(&mut state.tracks[index], false);
                }
                continue;
            }
            // Later appends may still change where the reader continues from, so only a copy of its cursor moves here.
            let mut cursor = state.tracks[index].cursor;
            if self.advance_cursor_to_next_readable_frame_while_locked(state, index, &mut cursor)
                != ReadProgress::Blocked
            {
                Self::set_read_is_blocked_while_locked(&mut state.tracks[index], false);
            }
        }
    }

    pub fn get_next_sample_for_track(&self, track: &Track) -> DecoderErrorOr<CodedFrame> {
        let mut state = self.lock();
        let index = self.track_index(track);
        // Eviction protects the frames that a reader's first seek would land on, so a reader must seek before reading.
        assert!(state.tracks[index].cursor.presentation_timestamp.is_some());

        let mut cursor = state.tracks[index].cursor;
        let mut progress = self.advance_cursor_to_next_readable_frame_while_locked(&state, index, &mut cursor);
        state.tracks[index].cursor = cursor;
        while progress == ReadProgress::Blocked {
            Self::set_read_is_blocked_while_locked(&mut state.tracks[index], true);
            state = self.data_changed.wait(state).unwrap();
            let mut cursor = state.tracks[index].cursor;
            progress = self.advance_cursor_to_next_readable_frame_while_locked(&state, index, &mut cursor);
            state.tracks[index].cursor = cursor;
        }
        let data = &mut state.tracks[index];
        Self::set_read_is_blocked_while_locked(data, false);

        if progress == ReadProgress::Aborted {
            return Err(DecoderError::with_description(
                DecoderErrorCategory::Aborted,
                "Read aborted",
            ));
        }
        if progress == ReadProgress::EndOfStream {
            data.delivered_end_of_stream = true;
            return Err(DecoderError::with_description(
                DecoderErrorCategory::EndOfStream,
                "End of stream",
            ));
        }

        let run_index = data.cursor.run;
        let frame_index = data.cursor.frame;
        let stored_presentation_timestamp = data.runs[run_index].frames[frame_index].presented_start_timestamp();
        if data
            .read_anchor
            .is_none_or(|read_anchor| stored_presentation_timestamp > read_anchor)
        {
            data.read_anchor = Some(stored_presentation_timestamp);
        }

        if data.cursor.continuity == CursorContinuity::Jumped {
            data.cursor.continuity = CursorContinuity::Continuous;
            let configuration = Self::codec_configuration_at_position(&data.runs, run_index, frame_index);
            let configuration_is_new =
                configuration.is_some_and(|configuration| {
                    data.last_delivered_codec_configuration.as_deref().is_none_or(
                        |last_delivered_codec_configuration| configuration != last_delivered_codec_configuration,
                    )
                });
            if configuration_is_new {
                data.last_delivered_codec_configuration = Some(Box::from(configuration.unwrap()));
            }

            // The first frame of a run always includes a codec configuration, but we only want to emit it if it differs
            // from the config at the end of the last run.
            let stored_frame = &data.runs[run_index].frames[frame_index];
            if configuration_is_new || stored_frame.new_codec_configuration().is_some() {
                let mut new_codec_configuration = None;
                if configuration_is_new {
                    new_codec_configuration = data.last_delivered_codec_configuration.clone();
                }
                let mut frame = stored_frame.with_data(Box::from(stored_frame.data()), new_codec_configuration);
                if let Some(alpha_data) = stored_frame.alpha_data() {
                    frame.set_alpha_data(Box::from(alpha_data));
                }
                data.cursor.presentation_timestamp = Some(frame.presented_start_timestamp());
                Self::note_delivered_frame(data, &frame);
                data.cursor.frame = data.cursor.frame.wrapping_add(1);
                return Ok(frame);
            }
        } else if let Some(configuration) = data.runs[run_index].frames[frame_index].new_codec_configuration() {
            data.last_delivered_codec_configuration = Some(Box::from(configuration));
        }

        let stored_frame = data.runs[run_index].frames[frame_index].clone();
        data.cursor.presentation_timestamp = Some(stored_frame.presented_start_timestamp());
        Self::note_delivered_frame(data, &stored_frame);
        data.cursor.frame = data.cursor.frame.wrapping_add(1);
        Ok(stored_frame)
    }

    pub fn select_fast_seek_target_for_track(&self, track: &Track, target: Duration, mode: SeekMode) -> Duration {
        let state = self.lock();

        let mut best_timestamp: Option<Duration> = None;
        for run in &state.tracks[self.track_index(track)].runs {
            for frame in &run.frames {
                if !frame.is_keyframe() {
                    continue;
                }
                let timestamp = frame.presented_start_timestamp();
                if mode == SeekMode::FastBefore {
                    if timestamp <= target && best_timestamp.is_none_or(|best_timestamp| timestamp > best_timestamp) {
                        best_timestamp = Some(timestamp);
                    }
                } else {
                    assert!(mode == SeekMode::FastAfter);
                    if timestamp >= target && best_timestamp.is_none_or(|best_timestamp| timestamp < best_timestamp) {
                        best_timestamp = Some(timestamp);
                    }
                }
            }
        }
        best_timestamp.unwrap_or(target)
    }

    fn move_cursor_to_presentation_time_while_locked(
        state: &State,
        data: &TrackData,
        cursor: &mut Cursor,
        timestamp: Duration,
    ) -> bool {
        let Some(run_index) = Self::find_run_to_play_from_while_locked(state, data, timestamp) else {
            return false;
        };

        let run = &data.runs[run_index];
        assert!(run.frames[0].is_keyframe());
        let mut keyframe_index: usize = 0;
        for (index, frame) in run.frames.iter().enumerate().skip(1) {
            if !frame.is_keyframe() || frame.presented_start_timestamp() > timestamp {
                continue;
            }
            if frame.presented_start_timestamp() >= run.frames[keyframe_index].presented_start_timestamp() {
                keyframe_index = index;
            }
        }

        cursor.run = run_index;
        cursor.frame = keyframe_index;
        cursor.presentation_timestamp = Some(run.frames[cursor.frame].presented_start_timestamp());
        cursor.continuity = CursorContinuity::Jumped;
        true
    }

    pub fn seek_to_most_recent_keyframe(
        &self,
        track: &Track,
        timestamp: Duration,
        options: DemuxerSeekOptions,
    ) -> DecoderErrorOr<DemuxerSeekResult> {
        let mut state = self.lock();
        let index = self.track_index(track);

        // Forget what the consumer was sent, so that the configuration in effect is delivered again.
        if has_flag(options, DemuxerSeekOptions::NeedCodecConfiguration) {
            state.tracks[index].last_delivered_codec_configuration = None;
        }

        let result = loop {
            if self.track_handles[index].aborted.load(Ordering::SeqCst) {
                break Err(DecoderError::with_description(
                    DecoderErrorCategory::Aborted,
                    "Seek aborted",
                ));
            }

            let mut cursor = state.tracks[index].cursor;
            let moved = Self::move_cursor_to_presentation_time_while_locked(
                &state,
                &state.tracks[index],
                &mut cursor,
                timestamp,
            );
            state.tracks[index].cursor = cursor;
            if moved {
                let data = &mut state.tracks[index];
                data.reader_seeked_since_last_appended_run_began = true;
                data.read_anchor = Some(timestamp);
                data.highest_delivered_presentation_end = None;
                data.delivered_end_of_stream = false;
                self.data_changed.notify_all();
                break Ok(DemuxerSeekResult::MovedPosition);
            }

            let data = &mut state.tracks[index];
            data.blocked_seek_target = Some(timestamp);
            Self::set_read_is_blocked_while_locked(data, true);
            state = self.data_changed.wait(state).unwrap();
        };

        let data = &mut state.tracks[index];
        data.blocked_seek_target = None;
        Self::set_read_is_blocked_while_locked(data, false);
        result
    }

    fn queue_scan_state_change_dispatch_while_locked(&self, state: &mut State) {
        if state.scan_state_change_dispatch_pending {
            return;
        }
        let Some(event_loop) = &state.scan_state_change_handler_event_loop else {
            return;
        };
        state.scan_state_change_dispatch_pending = true;
        let this = self.weak_self.upgrade().unwrap();
        event_loop.deferred_invoke(move || {
            let scan_state;
            let invalidated_ranges;
            {
                let mut state = this.lock();
                state.scan_state_change_dispatch_pending = false;
                scan_state = Self::scan_state_while_locked(&state);
                invalidated_ranges = mem::take(&mut state.invalidated_ranges);
            }
            *this.scan_state.lock().unwrap() = Arc::new(scan_state);
            let scan_state_change_handler = this.scan_state_change_handler.lock().unwrap().clone();
            if let Some(scan_state_change_handler) = scan_state_change_handler {
                scan_state_change_handler(&invalidated_ranges);
            }
        });
    }

    pub fn set_blocking_reads_aborted_for_track(&self, track: &Track) {
        self.track_handles[self.track_index(track)]
            .aborted
            .store(true, Ordering::SeqCst);
        let _state = self.lock();
        self.data_changed.notify_all();
    }

    pub fn reset_blocking_reads_aborted_for_track(&self, track: &Track) {
        self.track_handles[self.track_index(track)]
            .aborted
            .store(false, Ordering::SeqCst);
    }

    pub fn set_read_blocked_change_handler_for_track(&self, track: &Track, handler: Option<ReadBlockedChangeHandler>) {
        let mut state = self.lock();
        let index = self.track_index(track);
        state.tracks[index].read_blocked_change_handler = handler;
    }
}

impl Demuxer for SourceBufferDemuxer {
    fn create_context_for_track(&self, track: &Track) -> DecoderErrorOr<Box<dyn DemuxerTrackReader>> {
        Ok(Box::new(SourceBufferDemuxerTrackReader {
            demuxer: self.weak_self.upgrade().unwrap(),
            track: track.clone(),
        }))
    }

    fn get_tracks_for_type(&self, track_type: TrackType) -> DecoderErrorOr<Vec<Track>> {
        let mut tracks = Vec::new();
        for handle in &self.track_handles {
            if handle.track.r#type() == track_type {
                tracks.push(handle.track.clone());
            }
        }
        Ok(tracks)
    }

    fn get_preferred_track_for_type(&self, track_type: TrackType) -> DecoderErrorOr<Option<Track>> {
        for handle in &self.track_handles {
            if handle.track.r#type() == track_type {
                return Ok(Some(handle.track.clone()));
            }
        }
        Ok(None)
    }

    fn name(&self) -> String {
        let state = self.lock();
        let Some(container_id) = state.container_id else {
            return "Source Buffer".to_string();
        };
        format!("{container_id} Source Buffer")
    }

    fn select_fast_seek_target_for_track(&self, track: &Track, target: Duration, mode: SeekMode) -> Duration {
        SourceBufferDemuxer::select_fast_seek_target_for_track(self, track, target, mode)
    }

    fn duration_of_track(&self, _track: &Track) -> DecoderErrorOr<Duration> {
        Ok(Duration::zero())
    }

    fn total_duration(&self) -> DecoderErrorOr<Duration> {
        let state = self.lock();
        Ok(Self::highest_end_time_while_locked(&state))
    }

    fn scan_state(&self) -> Arc<DemuxerScanState> {
        self.scan_state.lock().unwrap().clone()
    }

    fn set_scan_state_change_handler(&self, event_loop: EventLoopHandle, handler: Option<ScanStateChangeHandler>) {
        *self.scan_state_change_handler.lock().unwrap() = handler.map(Arc::new);
        let mut state = self.lock();
        state.scan_state_change_handler_event_loop = Some(event_loop);
        // Deliver any state that was built up before a home event loop existed.
        self.queue_scan_state_change_dispatch_while_locked(&mut state);
    }
}

struct SourceBufferDemuxerTrackReader {
    demuxer: Arc<SourceBufferDemuxer>,
    track: Track,
}

impl DemuxerTrackReader for SourceBufferDemuxerTrackReader {
    fn get_next_sample_for_track(&mut self) -> DecoderErrorOr<CodedFrame> {
        self.demuxer.get_next_sample_for_track(&self.track)
    }

    fn seek_to_most_recent_keyframe(
        &mut self,
        timestamp: Duration,
        options: DemuxerSeekOptions,
    ) -> DecoderErrorOr<DemuxerSeekResult> {
        self.demuxer
            .seek_to_most_recent_keyframe(&self.track, timestamp, options)
    }

    fn control(&self) -> Arc<dyn DemuxerTrackControl> {
        Arc::new(SourceBufferDemuxerTrackControl {
            demuxer: self.demuxer.clone(),
            track: self.track.clone(),
        })
    }
}

struct SourceBufferDemuxerTrackControl {
    demuxer: Arc<SourceBufferDemuxer>,
    track: Track,
}

impl DemuxerTrackControl for SourceBufferDemuxerTrackControl {
    fn set_blocking_reads_aborted_for_track(&self) {
        self.demuxer.set_blocking_reads_aborted_for_track(&self.track);
    }

    fn reset_blocking_reads_aborted_for_track(&self) {
        self.demuxer.reset_blocking_reads_aborted_for_track(&self.track);
    }

    fn set_read_blocked_change_handler_for_track(&self, handler: Option<ReadBlockedChangeHandler>) {
        self.demuxer
            .set_read_blocked_change_handler_for_track(&self.track, handler);
    }
}

#[cfg(test)]
mod tests;
