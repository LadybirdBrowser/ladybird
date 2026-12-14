/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::decoders::registry::decoder_capabilities;
use crate::media_source_extensions::byte_stream_parser::{ByteStreamParser, DemuxedCodedFrame, SegmentType};
use crate::media_source_extensions::source_buffer_demuxer::{
    ChangeBatch, EarliestEvictableGroup, LatestEvictableFrame, SourceBufferDemuxer,
};
use crate::media_source_extensions::track_buffer::TrackBuffer;
use ak::time::Duration;
use libmedia_rust::decoder_error::{DecoderErrorCategory, DecoderErrorOr};
use libmedia_rust::media_stream::MediaStreamCursor;
use libmedia_rust::readonly_bytes_cursor::ReadonlyBytesCursor;
use libmedia_rust::time_ranges::TrackBufferedRanges;
use libmedia_rust::track::Track;
use libmedia_rust::track_type::TrackType;
use std::cmp::max;
use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;

use libmedia_rust::media_source_extensions::source_buffer_processor::{AppendMode, AppendState, PublishedState};

pub struct InitializationSegmentData {
    pub demuxer: Arc<SourceBufferDemuxer>,
    pub audio_tracks: Vec<Track>,
    pub video_tracks: Vec<Track>,
    pub text_tracks: Vec<Track>,
}

// Every mutation of the processor is a command, so that ordering between them is the queue's
// order rather than the caller's control flow. Each corresponds to a spec algorithm or an
// attribute setter's mutating steps.
pub mod commands {
    use super::{AppendMode, ByteStreamParser, Duration};

    pub struct SetParser {
        pub parser: Box<dyn ByteStreamParser>,
    }

    // https://w3c.github.io/media-source/#sourcebuffer-buffer-append
    pub struct BufferAppend {
        pub data: Vec<u8>,
    }

    // https://w3c.github.io/media-source/#sourcebuffer-reset-parser-state
    pub struct ResetParserState;

    // https://w3c.github.io/media-source/#sourcebuffer-coded-frame-removal
    pub struct CodedFrameRemoval {
        pub start: Duration,
        pub end: Duration,
    }

    // https://w3c.github.io/media-source/#sourcebuffer-coded-frame-eviction
    pub struct CodedFrameEviction {
        pub new_data_size: usize,
        pub current_time: Duration,
    }

    // https://w3c.github.io/media-source/#dom-sourcebuffer-mode
    pub struct SetMode {
        pub mode: AppendMode,
    }

    // https://w3c.github.io/media-source/#dom-sourcebuffer-timestampoffset
    pub struct SetTimestampOffset {
        pub timestamp_offset: Duration,
    }

    // https://w3c.github.io/media-source/#dfn-append-window
    pub struct SetAppendWindow {
        pub start: Duration,
        pub end: Duration,
    }

    // https://w3c.github.io/media-source/#dfn-generate-timestamps-flag
    pub struct SetGenerateTimestampsFlag {
        pub flag: bool,
    }

    // https://w3c.github.io/media-source/#dfn-pending-initialization-segment-for-changetype-flag
    pub struct SetPendingInitializationSegmentForChangeTypeFlag {
        pub flag: bool,
    }

    pub struct SetReachedEndOfStream {
        pub reached: bool,
    }
}

pub enum Command {
    SetParser(commands::SetParser),
    BufferAppend(commands::BufferAppend),
    ResetParserState(commands::ResetParserState),
    CodedFrameRemoval(commands::CodedFrameRemoval),
    CodedFrameEviction(commands::CodedFrameEviction),
    SetMode(commands::SetMode),
    SetTimestampOffset(commands::SetTimestampOffset),
    SetAppendWindow(commands::SetAppendWindow),
    SetGenerateTimestampsFlag(commands::SetGenerateTimestampsFlag),
    SetPendingInitializationSegmentForChangeTypeFlag(commands::SetPendingInitializationSegmentForChangeTypeFlag),
    SetReachedEndOfStream(commands::SetReachedEndOfStream),
}

pub type DurationChangeCallback = Box<dyn FnMut(f64)>;
pub type InitializationSegmentCallback = Box<dyn FnMut(InitializationSegmentData)>;
pub type AppendErrorCallback = Box<dyn FnMut()>;
pub type CodedFrameProcessingDoneCallback = Box<dyn FnMut(Duration)>;
pub type AppendDoneCallback = Box<dyn FnMut()>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
enum SegmentParserLoopOutcome {
    NeedMoreData,
    AppendError,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
enum InitializationSegmentOutcome {
    Accepted,
    AppendError,
}

pub struct SourceBufferProcessor {
    pending_commands: VecDeque<Command>,
    running_commands: bool,

    published_state: PublishedState,

    // https://w3c.github.io/media-source/#dfn-input-buffer
    input_buffer: Vec<u8>,
    parser: Option<Box<dyn ByteStreamParser>>,
    cursor_position: usize,
    track_buffers: BTreeMap<u64, TrackBuffer>,
    demuxer: Option<Arc<SourceBufferDemuxer>>,

    duration_change_callback: Option<DurationChangeCallback>,
    first_initialization_segment_callback: Option<InitializationSegmentCallback>,
    append_error_callback: Option<AppendErrorCallback>,
    coded_frame_processing_done_callback: Option<CodedFrameProcessingDoneCallback>,
    append_done_callback: Option<AppendDoneCallback>,

    // https://w3c.github.io/media-source/#dfn-append-state
    append_state: AppendState,
    // https://w3c.github.io/media-source/#dom-appendmode
    mode: AppendMode,
    // https://w3c.github.io/media-source/#dfn-group-start-timestamp
    group_start_timestamp: Option<Duration>,
    // https://w3c.github.io/media-source/#dfn-group-end-timestamp
    group_end_timestamp: Duration,
    // https://w3c.github.io/media-source/#dom-sourcebuffer-timestampoffset
    timestamp_offset: Duration,
    // https://w3c.github.io/media-source/#dom-sourcebuffer-appendwindowstart
    append_window_start: Duration,
    // https://w3c.github.io/media-source/#dom-sourcebuffer-appendwindowend
    append_window_end: Duration,
    // https://w3c.github.io/media-source/#dfn-generate-timestamps-flag
    generate_timestamps_flag: bool,
    // https://w3c.github.io/media-source/#dfn-first-initialization-segment-received-flag
    first_initialization_segment_received_flag: bool,
    // https://w3c.github.io/media-source/#dfn-pending-initialization-segment-for-changetype-flag
    pending_initialization_segment_for_change_type_flag: bool,
    // https://w3c.github.io/media-source/#dfn-buffer-full-flag
    buffer_full_flag: bool,
}

// Subtitle tracks have no decoder to ask, so only the media tracks are checked.
fn codecs_are_supported(tracks: &[Track]) -> bool {
    for track in tracks {
        if track.r#type() == TrackType::Subtitles {
            continue;
        }
        if decoder_capabilities(track.parsed_codec()).is_none() {
            return false;
        }
    }
    true
}

const MIB: usize = 1024 * 1024;
const AUDIO_TRACK_BYTE_CAPACITY: usize = 12 * MIB;
const VIDEO_TRACK_BYTE_CAPACITY: usize = 150 * MIB;
const TEXT_TRACK_BYTE_CAPACITY: usize = MIB;

impl Default for SourceBufferProcessor {
    fn default() -> Self {
        Self::new()
    }
}

impl SourceBufferProcessor {
    pub fn new() -> Self {
        Self {
            pending_commands: VecDeque::new(),
            running_commands: false,
            published_state: PublishedState::default(),
            input_buffer: Vec::new(),
            parser: None,
            cursor_position: 0,
            track_buffers: BTreeMap::new(),
            demuxer: None,
            duration_change_callback: None,
            first_initialization_segment_callback: None,
            append_error_callback: None,
            coded_frame_processing_done_callback: None,
            append_done_callback: None,
            append_state: AppendState::WaitingForSegment,
            mode: AppendMode::Segments,
            group_start_timestamp: None,
            group_end_timestamp: Duration::zero(),
            timestamp_offset: Duration::zero(),
            append_window_start: Duration::zero(),
            append_window_end: Duration::max(),
            generate_timestamps_flag: false,
            first_initialization_segment_received_flag: false,
            pending_initialization_segment_for_change_type_flag: false,
            buffer_full_flag: false,
        }
    }

    pub fn published_state(&self) -> &PublishedState {
        &self.published_state
    }

    // NB: The spec runs most mutating steps synchronously, and only the buffer append algorithm
    //     asynchronously — so a caller either runs a command immediately, or enqueues it and lets
    //     the algorithm's own task run the queue.
    pub fn run(&mut self, command: Command) {
        self.enqueue(command);
        self.run_pending_commands();
    }

    pub fn enqueue(&mut self, command: Command) {
        self.pending_commands.push_back(command);
    }

    pub fn run_pending_commands(&mut self) {
        // NB: Executing a command can enqueue further ones — the append-error path resets the parser
        //     state — so the queue is drained rather than iterated.
        if self.running_commands {
            return;
        }
        self.running_commands = true;
        while let Some(command) = self.pending_commands.pop_front() {
            self.execute(command);
            self.publish();
        }
        self.running_commands = false;
    }

    fn execute(&mut self, command: Command) {
        match command {
            Command::SetParser(set_parser) => {
                self.parser = Some(set_parser.parser);
                if let Some(demuxer) = &self.demuxer {
                    demuxer.set_container_id(self.parser.as_ref().unwrap().container_id());
                }
            }
            Command::BufferAppend(buffer_append) => {
                // https://w3c.github.io/media-source/#dom-sourcebuffer-appendbuffer
                // 2. Add data to the end of the [[input buffer]].
                // NB: The spec adds the data in appendBuffer() before the buffer append algorithm is
                //     run. It is added here so that a reset queued ahead of this append still empties
                //     the input buffer the append then writes into.
                self.input_buffer.extend_from_slice(&buffer_append.data);
                self.run_segment_parser_loop();
            }
            Command::ResetParserState(_) => {
                self.reset_parser_state();
            }
            Command::CodedFrameRemoval(removal) => {
                self.run_coded_frame_removal(removal.start, removal.end);
            }
            Command::CodedFrameEviction(eviction) => {
                self.run_coded_frame_eviction(eviction.new_data_size, eviction.current_time);
            }
            Command::SetMode(set_mode) => {
                // https://w3c.github.io/media-source/#dom-sourcebuffer-mode
                // 6. If the new value equals "sequence", then set the [[group start timestamp]] to the
                //    [[group end timestamp]].
                if set_mode.mode == AppendMode::Sequence {
                    self.group_start_timestamp = Some(self.group_end_timestamp);
                }
                // 7. Update the attribute to the new value.
                self.mode = set_mode.mode;
            }
            Command::SetTimestampOffset(set_timestamp_offset) => {
                // https://w3c.github.io/media-source/#dom-sourcebuffer-timestampoffset
                // 6. If the mode attribute equals "sequence", then set the [[group start timestamp]] to
                //    new timestamp offset.
                if self.mode == AppendMode::Sequence {
                    self.group_start_timestamp = Some(set_timestamp_offset.timestamp_offset);
                }
                // 7. Update the attribute to new timestamp offset.
                self.timestamp_offset = set_timestamp_offset.timestamp_offset;
            }
            Command::SetAppendWindow(set_append_window) => {
                self.append_window_start = set_append_window.start;
                self.append_window_end = set_append_window.end;
            }
            Command::SetGenerateTimestampsFlag(set_flag) => {
                self.generate_timestamps_flag = set_flag.flag;
            }
            Command::SetPendingInitializationSegmentForChangeTypeFlag(set_flag) => {
                self.pending_initialization_segment_for_change_type_flag = set_flag.flag;
            }
            Command::SetReachedEndOfStream(reached_end_of_stream) => {
                self.set_reached_end_of_stream(reached_end_of_stream.reached);
            }
        }
    }

    fn publish(&mut self) {
        self.published_state = PublishedState {
            track_buffered_ranges: self.track_buffered_ranges(),
            buffered_ranges_policy: SourceBufferDemuxer::buffered_ranges_policy(),
            timestamp_offset: self.timestamp_offset,
            append_state: self.append_state,
            mode: self.mode,
            generate_timestamps_flag: self.generate_timestamps_flag,
            buffer_full: self.buffer_full_flag,
            highest_presentation_timestamp: self.highest_presentation_timestamp(),
            highest_end_time: self.highest_end_time(),
            buffered_bytes: self.total_buffered_bytes() as u64,
            capacity_bytes: self.capacity_in_bytes() as u64,
            ..PublishedState::default()
        };
    }

    fn total_buffered_bytes(&self) -> usize {
        let mut total: usize = 0;
        for track_buffer in self.track_buffers.values() {
            total = total.wrapping_add(track_buffer.demuxer().total_bytes(track_buffer.track()));
        }
        total
    }

    fn capacity_in_bytes(&self) -> usize {
        let mut total: usize = 0;
        for track_buffer in self.track_buffers.values() {
            match track_buffer.track().r#type() {
                TrackType::Audio => {
                    total = total.wrapping_add(AUDIO_TRACK_BYTE_CAPACITY);
                }
                TrackType::Video => {
                    total = total.wrapping_add(VIDEO_TRACK_BYTE_CAPACITY);
                }
                TrackType::Subtitles => {
                    total = total.wrapping_add(TEXT_TRACK_BYTE_CAPACITY);
                }
                TrackType::Unknown => {}
            }
        }
        total
    }

    // The size of the coded frames that eviction would remove first at the given playback position, which never
    // exceeds what it would make room for.
    pub fn evictable_bytes(&self, current_time: Duration) -> usize {
        let mut total: usize = 0;
        for track_buffer in self.track_buffers.values() {
            total = total.wrapping_add(
                track_buffer
                    .demuxer()
                    .evictable_bytes_when_taking_all_earliest_frames(track_buffer.track(), current_time),
            );
        }
        total
    }

    pub fn set_duration_change_callback(&mut self, callback: Option<DurationChangeCallback>) {
        self.duration_change_callback = callback;
    }

    pub fn set_first_initialization_segment_callback(&mut self, callback: Option<InitializationSegmentCallback>) {
        self.first_initialization_segment_callback = callback;
    }

    pub fn set_append_error_callback(&mut self, callback: Option<AppendErrorCallback>) {
        self.append_error_callback = callback;
    }

    pub fn set_coded_frame_processing_done_callback(&mut self, callback: Option<CodedFrameProcessingDoneCallback>) {
        self.coded_frame_processing_done_callback = callback;
    }

    pub fn set_append_done_callback(&mut self, callback: Option<AppendDoneCallback>) {
        self.append_done_callback = callback;
    }

    fn run_segment_parser_loop(&mut self) {
        match self.run_segment_parser_loop_steps() {
            SegmentParserLoopOutcome::NeedMoreData => {
                (self.append_done_callback.as_mut().unwrap())();
            }
            SegmentParserLoopOutcome::AppendError => {
                (self.append_error_callback.as_mut().unwrap())();
            }
        }
    }

    fn run_parser_on_input_buffer<T>(
        &mut self,
        operation: impl FnOnce(&mut dyn ByteStreamParser, &mut dyn MediaStreamCursor) -> DecoderErrorOr<T>,
    ) -> DecoderErrorOr<T> {
        let mut cursor = ReadonlyBytesCursor::new(&self.input_buffer);
        cursor.seek_to_position(self.cursor_position).unwrap();
        let result = operation(self.parser.as_deref_mut().unwrap(), &mut cursor);
        self.cursor_position = cursor.position();
        result
    }

    // https://w3c.github.io/media-source/#sourcebuffer-segment-parser-loop
    fn run_segment_parser_loop_steps(&mut self) -> SegmentParserLoopOutcome {
        assert!(self.parser.is_some());

        // NB: Let the demuxer itself defer changes until the segment parser loop completes to avoid unnecessary work.
        let mut change_batch: Option<ChangeBatch> = None;

        loop {
            // 1. Loop Top: If the [[input buffer]] is empty, then jump to the need more data step below.
            if self.cursor_position >= self.input_buffer.len() {
                break;
            }

            // 2. If the [[input buffer]] contains bytes that violate the SourceBuffer byte stream format specification,
            //    then run the append error algorithm and abort this algorithm.
            // AD-HOC: We'll react to this below when actually parsing the segments.

            // 3. Remove any bytes that the byte stream format specifications say MUST be ignored from the start of
            //    the [[input buffer]].
            {
                let skip_result = self.run_parser_on_input_buffer(|parser, cursor| parser.skip_ignored_bytes(cursor));
                if let Err(error) = skip_result {
                    if error.category() == DecoderErrorCategory::EndOfStream {
                        break;
                    }
                    return SegmentParserLoopOutcome::AppendError;
                }
                // AD-HOC: Removal costs a copy every time, so it is deferred until the loop exits.
            }

            // 4. If the [[append state]] equals WAITING_FOR_SEGMENT, then run the following steps:
            if self.append_state == AppendState::WaitingForSegment {
                let sniff_result = self.run_parser_on_input_buffer(|parser, cursor| parser.sniff_segment_type(cursor));
                let Ok(segment_type) = sniff_result else {
                    return SegmentParserLoopOutcome::AppendError;
                };

                // 1. If the beginning of the [[input buffer]] indicates the start of an initialization segment, set the
                //    [[append state]] to PARSING_INIT_SEGMENT.
                if segment_type == SegmentType::InitializationSegment {
                    self.append_state = AppendState::ParsingInitSegment;
                    // 2. If the beginning of the [[input buffer]] indicates the start of a media segment, set [[append
                    //    state]] to PARSING_MEDIA_SEGMENT.
                } else if segment_type == SegmentType::MediaSegment {
                    self.append_state = AppendState::ParsingMediaSegment;
                } else if segment_type == SegmentType::Incomplete {
                    // NB: If we cannot determine the type due to an incomplete segment, this is equivalent to if we
                    //     were parsing an initialization segment and didn't have enough data, which would result in
                    //     jumping to the need more data step.
                    break;
                } else {
                    assert!(segment_type == SegmentType::Unknown);
                    return SegmentParserLoopOutcome::AppendError;
                }

                // 3. Jump to the loop top step above.
                continue;
            }

            // 5. If the [[append state]] equals PARSING_INIT_SEGMENT, then run the following steps:
            if self.append_state == AppendState::ParsingInitSegment {
                // 1. If the [[input buffer]] does not contain a complete initialization segment yet, then jump to the
                //    need more data step below.
                let parse_result =
                    self.run_parser_on_input_buffer(|parser, cursor| parser.parse_initialization_segment(cursor));
                if let Err(error) = parse_result {
                    if error.category() == DecoderErrorCategory::EndOfStream {
                        break;
                    }

                    // AD-HOC: Handle bytes that violate the byte stream format specification as specified above.
                    return SegmentParserLoopOutcome::AppendError;
                }

                // 2. Run the initialization segment received algorithm.
                // AD-HOC: If the initialization-segment-received algorithm must run the append-error algorithm, abort
                //         this. Otherwise, this loop would complete normally and invoke the append done callback — and
                //         the buffer-append algorithm would complete the failed append, firing update and updateend
                //         events after the error and updateend events queued by the append-error algorithm.
                if self.initialization_segment_received() == InitializationSegmentOutcome::AppendError {
                    return SegmentParserLoopOutcome::AppendError;
                }

                // 3. Remove the initialization segment bytes from the beginning of the [[input buffer]].
                // AD-HOC: Removal costs a copy every time, so it is deferred until the loop exits.

                // 4. Set [[append state]] to WAITING_FOR_SEGMENT.
                self.append_state = AppendState::WaitingForSegment;

                // 5. Jump to the loop top step above.
                continue;
            }

            // 6. If the [[append state]] equals PARSING_MEDIA_SEGMENT, then run the following steps:
            if self.append_state == AppendState::ParsingMediaSegment {
                // 1. If the [[first initialization segment received flag]] is false or the [[pending initialization
                //    segment for changeType flag]] is true, then run the append error algorithm and abort this
                //    algorithm.
                if !self.first_initialization_segment_received_flag
                    || self.pending_initialization_segment_for_change_type_flag
                {
                    return SegmentParserLoopOutcome::AppendError;
                }

                {
                    // 2. If the [[input buffer]] contains one or more complete coded frames, then run the coded frame
                    //    processing algorithm.
                    let parse_result =
                        self.run_parser_on_input_buffer(|parser, cursor| parser.parse_media_segment(cursor));
                    let Ok(mut parse_result) = parse_result else {
                        // AD-HOC: Handle bytes that violate the byte stream format specification as specified above.
                        return SegmentParserLoopOutcome::AppendError;
                    };

                    // NB: The demuxer may have been created by an initialization segment earlier in this loop.
                    if change_batch.is_none() {
                        change_batch = Some(ChangeBatch::new(self.demuxer.clone()));
                    }
                    self.run_coded_frame_processing(&mut parse_result.coded_frames);

                    // 3. If this SourceBuffer is full and cannot accept more media data, then set the [[buffer full
                    //    flag]] to true.
                    if self.total_buffered_bytes() >= self.capacity_in_bytes() {
                        self.buffer_full_flag = true;
                    }

                    // 4. If the [[input buffer]] does not contain a complete media segment, then jump to the need more
                    //    data step below.
                    if !parse_result.completed_segment {
                        break;
                    }
                }

                // 5. Remove the media segment bytes from the beginning of the [[input buffer]].
                // AD-HOC: Removal costs a copy every time, so it is deferred until the loop exits.

                // 6. Set [[append state]] to WAITING_FOR_SEGMENT.
                self.append_state = AppendState::WaitingForSegment;

                // 7. Jump to the loop top step above.
                continue;
            }

            break;
        }

        // 7. Need more data: Return control to the calling algorithm.
        self.drop_consumed_bytes_from_input_buffer();
        SegmentParserLoopOutcome::NeedMoreData
    }

    // https://w3c.github.io/media-source/#sourcebuffer-reset-parser-state
    fn reset_parser_state(&mut self) {
        // 1. If the [[append state]] equals PARSING_MEDIA_SEGMENT and the [[input buffer]] contains some
        //    complete coded frames, then run the coded frame processing algorithm until all of these
        //    complete coded frames have been processed.
        if self.append_state == AppendState::ParsingMediaSegment {
            // FIXME: Process any complete coded frames
        }

        if let Some(parser) = &mut self.parser {
            parser.reset_parser_state();
        }

        // 2. Unset the last decode timestamp on all track buffers.
        // 3. Unset the last frame duration on all track buffers.
        // 4. Unset the highest end timestamp on all track buffers.
        self.unset_all_track_buffer_timestamps();

        // 5. Set the need random access point flag on all track buffers to true.
        self.set_need_random_access_point_flag_on_all_track_buffers(true);

        // 6. If the mode attribute equals "sequence", then
        if self.mode == AppendMode::Sequence {
            // set the [[group start timestamp]] to the [[group end timestamp]]
            self.group_start_timestamp = Some(self.group_end_timestamp);
        }

        // 7. Remove all bytes from the [[input buffer]].
        self.input_buffer = Vec::new();
        self.cursor_position = 0;

        // 8. Set [[append state]] to WAITING_FOR_SEGMENT.
        self.append_state = AppendState::WaitingForSegment;
    }

    // https://w3c.github.io/media-source/#sourcebuffer-init-segment-received
    // AD-HOC: Returns false if the append-error algorithm was run — so that the segment parser loop can abort.
    fn initialization_segment_received(&mut self) -> InitializationSegmentOutcome {
        // 1. Update the duration attribute if it currently equals NaN:
        // AD-HOC: Pass off the duration to the callback, and allow it to check for NaN.
        {
            // If the initialization segment contains a duration:
            if let Some(duration) = self.parser.as_ref().unwrap().duration() {
                // Run the duration change algorithm with new duration set to the duration in the initialization
                // segment.
                (self.duration_change_callback.as_mut().unwrap())(duration.to_seconds_f64());
            }
            // Otherwise:
            else {
                // Run the duration change algorithm with new duration set to positive Infinity.
                (self.duration_change_callback.as_mut().unwrap())(f64::INFINITY);
            }
        }

        let parser = self.parser.as_deref().unwrap();

        // 2. If the initialization segment has no audio, video, or text tracks, then run the append error algorithm
        //    and abort these steps.
        if parser.video_tracks().is_empty() && parser.audio_tracks().is_empty() && parser.text_tracks().is_empty() {
            return InitializationSegmentOutcome::AppendError;
        }

        // 3. If the [[first initialization segment received flag]] is true, then run the following steps:
        if self.first_initialization_segment_received_flag {
            // 1. Verify the following properties. If any of the checks fail then run the append error algorithm
            //    and abort these steps.
            //        - The number of audio, video, and text tracks match what was in the first initialization segment.
            //        - If more than one track for a single type are present (e.g., 2 audio tracks), then the Track IDs
            //          match the ones in the first initialization segment.
            //        - The codecs for each track are supported by the user agent.
            // NB: Track buffers are keyed by Track ID, so finding one of a matching type for every track in this
            //     segment and counting the same number of them covers both of the first two checks.
            let mut track_count: usize = 0;
            for tracks in [parser.audio_tracks(), parser.video_tracks(), parser.text_tracks()] {
                for track in tracks {
                    track_count = track_count.wrapping_add(1);
                    let track_buffer = self.track_buffers.get(&(track.identifier() as u64));
                    if track_buffer.is_none_or(|track_buffer| track_buffer.track().r#type() != track.r#type()) {
                        return InitializationSegmentOutcome::AppendError;
                    }
                }
                if !codecs_are_supported(tracks) {
                    return InitializationSegmentOutcome::AppendError;
                }
            }
            if track_count != self.track_buffers.len() {
                return InitializationSegmentOutcome::AppendError;
            }

            // 2. Add the appropriate track descriptions from this initialization segment to each of the track buffers.
            // NB: A track's description travels with its coded frames, since the parser gives the first frame that
            //     follows an initialization segment the codec and configuration that it selects.

            // 3. Set the need random access point flag on all track buffers to true.
            self.set_need_random_access_point_flag_on_all_track_buffers(true);
        }

        // 4. Let active track flag equal false.
        // NB: active track flag is never true unless [[first initialization segment received flag]] is true, and it is
        //     used only by the synchronous code, so we handle this in the callback invoked below.

        // 5. If the [[first initialization segment received flag]] is false, then run the following steps:
        if !self.first_initialization_segment_received_flag {
            let parser = self.parser.as_deref().unwrap();

            // 1. If the initialization segment contains tracks with codecs the user agent does not support, then run
            //    the append error algorithm and abort these steps.
            for tracks in [parser.audio_tracks(), parser.video_tracks(), parser.text_tracks()] {
                if !codecs_are_supported(tracks) {
                    return InitializationSegmentOutcome::AppendError;
                }
            }

            // AD-HOC: The coded frames of all of this SourceBuffer's track buffers are stored by one demuxer, since the
            //         buffered ranges that limit playback of each track are shared by all of them.
            let mut all_tracks = Vec::new();
            all_tracks.extend_from_slice(parser.audio_tracks());
            all_tracks.extend_from_slice(parser.video_tracks());
            all_tracks.extend_from_slice(parser.text_tracks());
            let demuxer = SourceBufferDemuxer::new(&all_tracks);
            demuxer.set_container_id(parser.container_id());
            self.demuxer = Some(demuxer.clone());

            let track_buffers = &mut self.track_buffers;
            let mut build_tracks = |tracks: &[Track]| {
                // 2. For each audio track in the initialization segment, run following steps:
                // 3. For each video track in the initialization segment, run following steps:
                // 4. For each text track in the initialization segment, run following steps:
                for track in tracks {
                    // AD-HOC: Steps 1-6 are handled in the callback invoked below.

                    // 7. Create a new track buffer to store coded frames for this track.
                    // 8. Add the track description for this track to the track buffer.
                    track_buffers.insert(track.identifier() as u64, TrackBuffer::new(demuxer.clone(), track));
                }
                // AD-HOC: Pass off the track information to the callback so that it can initialize the DOM objects.
                tracks.to_vec()
            };

            let segment = InitializationSegmentData {
                demuxer: demuxer.clone(),
                audio_tracks: build_tracks(parser.audio_tracks()),
                video_tracks: build_tracks(parser.video_tracks()),
                text_tracks: build_tracks(parser.text_tracks()),
            };
            (self.first_initialization_segment_callback.as_mut().unwrap())(segment);

            // 6. Set [[first initialization segment received flag]] to true.
            self.first_initialization_segment_received_flag = true;
        }

        // 6. Set [[pending initialization segment for changeType flag]] to false.
        self.pending_initialization_segment_for_change_type_flag = false;

        // 7. If the active track flag equals true, then run the following steps:
        // NB: Steps 8-9 (updating the element's readyState) are handled by the initialization segment callback invoked
        //     above. Since active track flag is only true if the first initialization segment was being received, this
        //     will only need to happen when that callback is invoked, so we don't need separate one.

        InitializationSegmentOutcome::Accepted
    }

    // https://w3c.github.io/media-source/#sourcebuffer-coded-frame-processing
    fn run_coded_frame_processing(&mut self, coded_frames: &mut Vec<DemuxedCodedFrame>) {
        // 1. For each coded frame in the media segment run the following steps:
        'coded_frames: for demuxed_frame in coded_frames.drain(..) {
            let mut frame = demuxed_frame.coded_frame;

            // 1. Loop Top:
            'loop_top: loop {
                // FIXME: If generate timestamps flag equals true:
                //            1. Let presentation timestamp equal 0.
                //            2. Let decode timestamp equal 0.
                //        Otherwise:
                //            1. Let presentation timestamp be a double precision floating point representation
                //               of the coded frame's presentation timestamp in seconds.
                //            2. Let decode timestamp be a double precision floating point representation
                //               of the coded frame's decode timestamp in seconds.
                let mut presentation_timestamp = frame.presentation_timestamp();
                let mut decode_timestamp = frame.decode_timestamp();

                // 2. Let frame duration be a double precision floating point representation of the coded
                //    frame's duration in seconds.
                let mut frame_duration = frame.duration();

                // 3. If mode equals "sequence" and [[group start timestamp]] is set, then run the following steps:
                if self.mode == AppendMode::Sequence
                    && let Some(group_start_timestamp) = self.group_start_timestamp
                {
                    // 1. Set timestampOffset equal to [[group start timestamp]] minus presentation timestamp.
                    self.timestamp_offset = group_start_timestamp - presentation_timestamp;

                    // 2. Set [[group end timestamp]] equal to [[group start timestamp]].
                    self.group_end_timestamp = group_start_timestamp;

                    // 3. Set the need random access point flag on all track buffers to true.
                    self.set_need_random_access_point_flag_on_all_track_buffers(true);

                    // 4. Unset [[group start timestamp]].
                    self.group_start_timestamp = None;
                }

                // 4. If timestampOffset is not 0, then run the following steps:
                if !self.timestamp_offset.is_zero() {
                    // 1. Add timestampOffset to the presentation timestamp.
                    presentation_timestamp += self.timestamp_offset;
                    // 2. Add timestampOffset to the decode timestamp.
                    decode_timestamp += self.timestamp_offset;
                }

                // 5. Let track buffer equal the track buffer that the coded frame will be added to.
                let maybe_track_buffer = self.track_buffers.get_mut(&demuxed_frame.track_number);

                // AD-HOC: If we're passed a media segment containing coded frames from a track we don't know about,
                //         don't crash on it.
                let Some(track_buffer) = maybe_track_buffer else {
                    continue 'coded_frames;
                };
                let demuxer = track_buffer.demuxer().clone();
                let track = track_buffer.track().clone();

                let last_decode_timestamp = track_buffer.last_decode_timestamp();
                let last_frame_duration = track_buffer.last_frame_duration();
                assert!(last_decode_timestamp.is_some() == last_frame_duration.is_some());

                // 6.
                if
                // -> If last decode timestamp for track buffer is set
                (last_decode_timestamp.is_some()
                    //  and decode timestamp is less than last decode timestamp:
                    && decode_timestamp < last_decode_timestamp.unwrap())
                    // OR
                    ||
                    // -> If last decode timestamp for track buffer is set
                    (last_decode_timestamp.is_some()
                        // and the difference between decode timestamp and last decode timestamp is greater than 2 times
                        // last frame duration:
                        && decode_timestamp - last_decode_timestamp.unwrap()
                            > (last_frame_duration.unwrap() + last_frame_duration.unwrap()))
                {
                    // 1. -> If mode equals "segments":
                    if self.mode == AppendMode::Segments {
                        //       Set [[group end timestamp]] to presentation timestamp.
                        self.group_end_timestamp = presentation_timestamp;
                    }
                    //    -> If mode equals "sequence":
                    else if self.mode == AppendMode::Sequence {
                        //       Set [[group start timestamp]] equal to the [[group end timestamp]].
                        self.group_start_timestamp = Some(self.group_end_timestamp);
                    }

                    for track_buffer in self.track_buffers.values_mut() {
                        // 2. Unset the last decode timestamp on all track buffers.
                        track_buffer.unset_last_decode_timestamp();

                        // 3. Unset the last frame duration on all track buffers.
                        track_buffer.unset_last_frame_duration();

                        // 4. Unset the highest end timestamp on all track buffers.
                        track_buffer.unset_highest_end_timestamp();

                        // 5. Set the need random access point flag on all track buffers to true.
                        track_buffer.set_need_random_access_point_flag(true);
                    }
                    // 6. Jump to the Loop Top step above to restart processing of the current coded frame.
                    continue 'loop_top;
                }

                // 7. Let frame end timestamp equal the sum of presentation timestamp and frame duration.
                let mut frame_end_timestamp = presentation_timestamp + frame_duration;

                // AD-HOC: If we're appending audio, splice audio as the spec notes that we can, such that we don't lose
                //         any samples at the leading and trailing edges of the append window.
                let is_audio = track.r#type() == TrackType::Audio;

                // 8. If presentation timestamp is less than appendWindowStart, then set the need random access point
                //    flag to true, drop the coded frame, and jump to the top of the loop.
                if presentation_timestamp < self.append_window_start {
                    if !is_audio || frame_end_timestamp <= self.append_window_start {
                        track_buffer.set_need_random_access_point_flag(true);
                        demuxer.carry_codec_configuration_of_dropped_frame(&track, &frame);
                        continue 'coded_frames;
                    }
                    let discarded_duration = self.append_window_start - presentation_timestamp;
                    frame.set_leading_discard(frame.leading_discard() + discarded_duration);
                    presentation_timestamp += discarded_duration;
                    decode_timestamp += discarded_duration;
                    frame_duration -= discarded_duration;
                }

                // 9. If frame end timestamp is greater than appendWindowEnd, then set the need random access point flag
                //    to true, drop the coded frame, and jump to the top of the loop.
                if frame_end_timestamp > self.append_window_end {
                    if !is_audio || presentation_timestamp >= self.append_window_end {
                        track_buffer.set_need_random_access_point_flag(true);
                        demuxer.carry_codec_configuration_of_dropped_frame(&track, &frame);
                        continue 'coded_frames;
                    }
                    let discarded_duration = frame_end_timestamp - self.append_window_end;
                    frame.set_trailing_discard(frame.trailing_discard() + discarded_duration);
                    frame_duration -= discarded_duration;
                    frame_end_timestamp = self.append_window_end;
                }

                // 10. If the need random access point flag on track buffer equals true, then run the following steps:
                if track_buffer.need_random_access_point_flag() {
                    // 1. If the coded frame is not a random access point, then drop the coded frame and jump to
                    //    the top of the loop.
                    if !frame.is_keyframe() {
                        demuxer.carry_codec_configuration_of_dropped_frame(&track, &frame);
                        continue 'coded_frames;
                    }
                    // 2. Set the need random access point flag on track buffer to false.
                    track_buffer.set_need_random_access_point_flag(false);
                }

                // FIXME: 11. Let spliced audio frame be an unset variable for holding audio splice information

                // FIXME: 12. Let spliced timed text frame be an unset variable for holding timed text splice
                //            information

                // FIXME: 13. If last decode timestamp for track buffer is unset and presentation timestamp falls within
                //            the presentation interval of a coded frame in track buffer, then run the following steps:

                // 14. Remove existing coded frames in track buffer:
                let highest_end_timestamp = track_buffer.highest_end_timestamp();
                // -> If highest end timestamp for track buffer is not set:
                if highest_end_timestamp.is_none() {
                    //    Remove all coded frames from track buffer that have a presentation timestamp greater than
                    //    or equal to presentation timestamp and less than frame end timestamp.
                    demuxer.remove_coded_frames_and_dependants_in_range(
                        &track,
                        presentation_timestamp,
                        frame_end_timestamp,
                    );
                }
                // -> If highest end timestamp for track buffer is set and less than or equal to presentation timestamp:
                else if let Some(highest_end_timestamp) = highest_end_timestamp
                    && highest_end_timestamp <= presentation_timestamp
                {
                    //    Remove all coded frames from track buffer that have a presentation timestamp greater than
                    //    or equal to highest end timestamp and less than frame end timestamp.
                    demuxer.remove_coded_frames_and_dependants_in_range(
                        &track,
                        highest_end_timestamp,
                        frame_end_timestamp,
                    );
                }

                // 15. Remove all possible decoding dependencies on the coded frames removed in the previous two
                //     steps by removing all coded frames from track buffer between those frames removed in the
                //     previous two steps and the next random access point after those removed frames.
                // NB: This step is done as part of the removal above.

                // 16. If spliced audio frame is set:
                //         Add spliced audio frame to the track buffer.
                //     If spliced timed text frame is set:
                //         Add spliced timed text frame to the track buffer.
                //     Otherwise:
                //         Add the coded frame with the presentation timestamp, decode timestamp, and frame
                //         duration to the track buffer.
                frame.set_presentation_timestamp(presentation_timestamp);
                frame.set_decode_timestamp(decode_timestamp);
                frame.set_duration(frame_duration);
                demuxer.add_coded_frame(&track, frame);

                // 17. Set last decode timestamp for track buffer to decode timestamp.
                track_buffer.set_last_decode_timestamp(decode_timestamp);

                // 18. Set last frame duration for track buffer to frame duration.
                track_buffer.set_last_frame_duration(frame_duration);

                // 19. If highest end timestamp for track buffer is unset or frame end timestamp is greater
                //     than highest end timestamp, then
                if track_buffer
                    .highest_end_timestamp()
                    .is_none_or(|highest_end_timestamp| frame_end_timestamp > highest_end_timestamp)
                {
                    // set highest end timestamp for track buffer to frame end timestamp.
                    track_buffer.set_highest_end_timestamp(frame_end_timestamp);
                }

                // 20. If frame end timestamp is greater than group end timestamp, then set group end timestamp
                //     equal to frame end timestamp.
                if frame_end_timestamp > self.group_end_timestamp {
                    self.group_end_timestamp = frame_end_timestamp;
                }

                // FIXME: 21. If generate timestamps flag equals true, then set timestampOffset equal to
                //            frame end timestamp.
                break 'loop_top;
            }
        }

        // AD-HOC: Steps 2-5 are handled by the callback, as they mutate the DOM.
        (self.coded_frame_processing_done_callback.as_mut().unwrap())(self.group_end_timestamp);
    }

    // https://w3c.github.io/media-source/#dfn-coded-frame-removal
    fn run_coded_frame_removal(&mut self, start: Duration, end: Duration) {
        // NB: Let the demuxer itself defer changes until removal is complete to avoid unnecessary work.
        let _change_batch = ChangeBatch::new(self.demuxer.clone());

        // 1. Let start be the starting presentation timestamp for the removal range.
        // 2. Let end be the end presentation timestamp for the removal range.

        // 3. For each track buffer in this SourceBuffer, run the following steps:
        let track_ids: Vec<u64> = self.track_buffers.keys().copied().collect();
        for track_id in track_ids {
            let track_buffer = &self.track_buffers[&track_id];
            // 1. Let remove end timestamp be the current value of duration
            // 2. If this track buffer has a random access point timestamp that is greater than or equal to end, then
            //    update remove end timestamp to that random access point timestamp.
            // NB: The removal below runs on to the next random access point, which is where remove end timestamp
            //     would land.

            // 3. Remove all media data, from this track buffer, that contain starting timestamps greater than or
            //    equal to start and less than the remove end timestamp.
            let removed_frame_presentation_timestamp = track_buffer
                .demuxer()
                .remove_coded_frames_and_dependants_in_range_returning_presentation_timestamp_at(
                    track_buffer.track(),
                    start,
                    end,
                    track_buffer.last_decode_timestamp(),
                );

            //     1. For each removed frame, if the frame has a decode timestamp equal to the last decode timestamp
            //        for the frame's track, run the following steps:
            if let Some(removed_frame_presentation_timestamp) = removed_frame_presentation_timestamp {
                // -> If mode equals "segments":
                if self.mode == AppendMode::Segments {
                    //    Set [[group end timestamp]] to presentation timestamp.
                    self.group_end_timestamp = removed_frame_presentation_timestamp;
                }
                // -> If mode equals "sequence":
                else if self.mode == AppendMode::Sequence {
                    //    Set [[group start timestamp]] equal to the [[group end timestamp]].
                    self.group_start_timestamp = Some(self.group_end_timestamp);
                }

                // AD-HOC: The spec doesn't nest the steps below under step 1's if statement, but clearing the last
                //         decode timestamp upon every removal here would potentially force a RAP unexpectedly.
                //         https://github.com/w3c/media-source/issues/290

                // 2. Unset the last decode timestamp on all track buffers.
                // 3. Unset the last frame duration on all track buffers.
                // 4. Unset the highest end timestamp on all track buffers.
                self.unset_all_track_buffer_timestamps();
                // 5. Set the need random access point flag on all track buffers to true.
                self.set_need_random_access_point_flag_on_all_track_buffers(true);
            }

            // 4. Remove all possible decoding dependencies on the coded frames removed in the previous step by
            //    removing all coded frames from this track buffer between those frames removed in the previous step
            //    and the next random access point after those removed frames.
            // NB: This is taken care of by the SourceBufferDemuxer above.

            // 5. If this object is in activeSourceBuffers, the current playback position is greater than or equal to
            //    start and less than the remove end timestamp, and HTMLMediaElement's readyState is greater than
            //    HAVE_METADATA, then set the HTMLMediaElement's readyState attribute to HAVE_METADATA and stall
            //    playback.
            // NB: SourceBuffer invokes the unified readyState update method on HTMLMediaElement once this algorithm
            //     has removed frames from every track buffer.
        }

        // 4. If the [[buffer full flag]] equals true and this object is ready to accept more bytes, then set the
        //    [[buffer full flag]] to false.
        if self.total_buffered_bytes() < self.capacity_in_bytes() {
            self.buffer_full_flag = false;
        }
    }

    // https://w3c.github.io/media-source/#sourcebuffer-coded-frame-eviction
    fn run_coded_frame_eviction(&mut self, new_data_size: usize, current_time: Duration) {
        // NB: Let the demuxer itself defer changes until eviction is done to avoid unnecessary work.
        let _change_batch = ChangeBatch::new(self.demuxer.clone());

        // https://w3c.github.io/media-source/#dfn-coded-frame-removal
        // AD-HOC: We'll run some of the final steps from the coded frame removal algorithm below.
        //         We explicitly do not remove dependencies here (step 4), since that may evict data ahead of what the
        //         demuxer needs still for its clients.
        //         We also skip the ready state change here (step 5), since we explicitly avoid evicting current data.

        // NB: Before the first initialization segment has been parsed, no track buffers exist and there is nothing to
        //     evict.
        // AD-HOC: Set the buffer full flag based on the projected size of the buffer after appending the new data.
        //         If we don't do so here, we will not trigger removal until after an append throws a
        //         QuotaExceededError.
        //         https://github.com/w3c/media-source/issues/289
        if self.track_buffers.is_empty() {
            return;
        }
        let current_bytes = self.total_buffered_bytes();
        let current_capacity_in_bytes = self.capacity_in_bytes();
        let consumed_bytes_after_append = current_bytes.wrapping_add(new_data_size);
        self.buffer_full_flag = consumed_bytes_after_append > current_capacity_in_bytes;

        // 1. Let new data equal the data that is about to be appended to this SourceBuffer.
        // 2. If the [[buffer full flag]] equals false, then abort these steps.
        if !self.buffer_full_flag {
            return;
        }

        // AD-HOC: Steps 3 and 4 run twice, removing frames relative to the current playback position. We first evict
        //         frames strictly before current_time across all tracks (oldest first), and if more room is needed,
        //         evict frames beyond the buffered segment containing current_time (latest first). The per-track
        //         demuxer enforces the "don't break the currently-playing segment" boundary so seeks naturally preserve
        //         data around the new position.

        assert!(consumed_bytes_after_append > current_capacity_in_bytes);
        let bytes_to_evict = consumed_bytes_after_append.wrapping_sub(current_capacity_in_bytes);
        let mut bytes_evicted: usize = 0;

        {
            // 3. Let removal ranges equal a list of presentation time ranges that can be evicted from the presentation
            //    to make room for the new data.
            struct EarliestRemovalRange<'a> {
                track_buffer: &'a TrackBuffer,
                evictable_groups: Vec<EarliestEvictableGroup>,
                group_count: usize,
            }

            impl EarliestRemovalRange<'_> {
                fn freed_bytes(&self) -> usize {
                    if self.group_count == 0 {
                        return 0;
                    }
                    self.evictable_groups[self.group_count.wrapping_sub(1)].bytes_freed_by_evicting_through_this_group
                }
            }

            let mut removal_ranges = Vec::new();
            for track_buffer in self.track_buffers.values() {
                removal_ranges.push(EarliestRemovalRange {
                    track_buffer,
                    evictable_groups: track_buffer.demuxer().earliest_evictable_groups(
                        track_buffer.track(),
                        current_time,
                        bytes_to_evict,
                    ),
                    group_count: 0,
                });
            }

            let mut planned_bytes: usize = 0;
            while planned_bytes < bytes_to_evict {
                let mut oldest_range: Option<usize> = None;
                let mut oldest_timestamp = Duration::zero();
                for (index, range) in removal_ranges.iter().enumerate() {
                    if range.group_count == range.evictable_groups.len() {
                        continue;
                    }
                    let candidate = range.evictable_groups[range.group_count].presentation_timestamp;
                    if oldest_range.is_none() || candidate < oldest_timestamp {
                        oldest_range = Some(index);
                        oldest_timestamp = candidate;
                    }
                }
                let Some(oldest_range) = oldest_range else {
                    break;
                };
                let oldest_range = &mut removal_ranges[oldest_range];
                planned_bytes = planned_bytes.wrapping_sub(oldest_range.freed_bytes());
                oldest_range.group_count = oldest_range.group_count.wrapping_add(1);
                planned_bytes = planned_bytes.wrapping_add(oldest_range.freed_bytes());
            }

            // 4. For each range in removal ranges, run the coded frame removal algorithm with start and end equal to
            //    the removal range start and end timestamp respectively.
            for range in &removal_ranges {
                if range.group_count > 0 {
                    bytes_evicted = bytes_evicted.wrapping_add(
                        range
                            .track_buffer
                            .demuxer()
                            .take_earliest_groups(range.track_buffer.track(), range.group_count),
                    );
                }
            }
        }

        if bytes_evicted < bytes_to_evict {
            let remaining_bytes_to_evict = bytes_to_evict.wrapping_sub(bytes_evicted);

            // 3. Let removal ranges equal a list of presentation time ranges that can be evicted from the presentation
            //    to make room for the new data.
            struct LatestRemovalRange {
                track_id: u64,
                evictable_frames: Vec<LatestEvictableFrame>,
                frame_count: usize,
            }
            let mut removal_ranges = Vec::new();
            for (&track_id, track_buffer) in &self.track_buffers {
                removal_ranges.push(LatestRemovalRange {
                    track_id,
                    evictable_frames: track_buffer.demuxer().latest_evictable_frames(
                        track_buffer.track(),
                        current_time,
                        remaining_bytes_to_evict,
                    ),
                    frame_count: 0,
                });
            }

            let mut removal_order: Vec<usize> = Vec::new();
            let mut planned_bytes: usize = 0;
            while planned_bytes < remaining_bytes_to_evict {
                let mut latest_range: Option<usize> = None;
                let mut latest_timestamp = Duration::zero();
                for (index, range) in removal_ranges.iter().enumerate() {
                    if range.frame_count == range.evictable_frames.len() {
                        continue;
                    }
                    let candidate = range.evictable_frames[range.frame_count].presentation_timestamp;
                    if latest_range.is_none() || candidate > latest_timestamp {
                        latest_range = Some(index);
                        latest_timestamp = candidate;
                    }
                }
                let Some(latest_range) = latest_range else {
                    break;
                };
                let range = &mut removal_ranges[latest_range];
                planned_bytes = planned_bytes.wrapping_add(range.evictable_frames[range.frame_count].byte_count);
                range.frame_count = range.frame_count.wrapping_add(1);
                removal_order.push(latest_range);
            }

            // 4. For each range in removal ranges, run the coded frame removal algorithm with start and end equal to
            //    the removal range start and end timestamp respectively.
            for range in &removal_ranges {
                if range.frame_count > 0 {
                    let track_buffer = &self.track_buffers[&range.track_id];
                    bytes_evicted = bytes_evicted.wrapping_add(
                        track_buffer
                            .demuxer()
                            .take_latest_frames(track_buffer.track(), range.frame_count),
                    );
                }
            }

            // https://w3c.github.io/media-source/#dfn-coded-frame-removal
            // AD-HOC: Steps starting from 3.3.1 are implemented here, for each removed frame in the order it was
            //         removed.
            for range in &mut removal_ranges {
                range.frame_count = 0;
            }
            for range_index in removal_order {
                let range = &mut removal_ranges[range_index];
                let removed_frame = range.evictable_frames[range.frame_count];
                range.frame_count = range.frame_count.wrapping_add(1);
                let last_decode_timestamp = self.track_buffers[&range.track_id].last_decode_timestamp();

                // 1. For each removed frame, if the frame has a decode timestamp equal to the last decode timestamp for
                //    the frame's track, run the following steps:
                // AD-HOC: The spec doesn't nest steps 2-5 below under step 1's if statement, but clearing the last
                //         decode timestamp upon every removal here would potentially force a RAP unexpectedly.
                //         https://github.com/w3c/media-source/issues/290
                if last_decode_timestamp == Some(removed_frame.decode_timestamp) {
                    // -> If mode equals "segments":
                    if self.mode == AppendMode::Segments {
                        // Set [[group end timestamp]] to presentation timestamp.
                        self.group_end_timestamp = removed_frame.presentation_timestamp;
                    }
                    // -> If mode equals "sequence":
                    else if self.mode == AppendMode::Sequence {
                        // Set [[group start timestamp]] equal to the [[group end timestamp]].
                        self.group_start_timestamp = Some(self.group_end_timestamp);
                    }
                    // 2. Unset the last decode timestamp on all track buffers.
                    // 3. Unset the last frame duration on all track buffers.
                    // 4. Unset the highest end timestamp on all track buffers.
                    self.unset_all_track_buffer_timestamps();
                    // 5. Set the need random access point flag on all track buffers to true.
                    self.set_need_random_access_point_flag_on_all_track_buffers(true);
                }
            }
        }

        // https://w3c.github.io/media-source/#dfn-coded-frame-removal
        // 4. If the [[buffer full flag]] equals true and this object is ready to accept more bytes, then set the
        //    [[buffer full flag]] to false.
        if self.total_buffered_bytes().wrapping_add(new_data_size) <= current_capacity_in_bytes {
            self.buffer_full_flag = false;
        }
    }

    fn drop_consumed_bytes_from_input_buffer(&mut self) {
        let consumed = self.cursor_position;
        if consumed == 0 {
            return;
        }
        assert!(consumed <= self.input_buffer.len());
        self.input_buffer.drain(..consumed);
        self.cursor_position = 0;
    }

    fn unset_all_track_buffer_timestamps(&mut self) {
        for track_buffer in self.track_buffers.values_mut() {
            track_buffer.unset_last_decode_timestamp();
            track_buffer.unset_last_frame_duration();
            track_buffer.unset_highest_end_timestamp();
        }
    }

    fn set_need_random_access_point_flag_on_all_track_buffers(&mut self, flag: bool) {
        for track_buffer in self.track_buffers.values_mut() {
            track_buffer.set_need_random_access_point_flag(flag);
        }
    }

    fn set_reached_end_of_stream(&mut self, reached: bool) {
        let Some(demuxer) = &self.demuxer else {
            return;
        };
        if reached {
            demuxer.set_reached_end_of_stream();
        } else {
            demuxer.clear_reached_end_of_stream();
        }
    }

    fn highest_presentation_timestamp(&self) -> Duration {
        let mut highest_presentation_timestamp = Duration::zero();
        for track_buffer in self.track_buffers.values() {
            highest_presentation_timestamp = max(
                highest_presentation_timestamp,
                track_buffer
                    .demuxer()
                    .highest_presentation_timestamp(track_buffer.track()),
            );
        }
        highest_presentation_timestamp
    }

    fn highest_end_time(&self) -> Duration {
        let mut highest_end_time = Duration::zero();
        for track_buffer in self.track_buffers.values() {
            let end_time = track_buffer
                .demuxer()
                .track_buffer_ranges(track_buffer.track())
                .highest_end_time();
            highest_end_time = max(highest_end_time, end_time);
        }
        highest_end_time
    }

    fn track_buffered_ranges(&self) -> Vec<TrackBufferedRanges> {
        let Some(demuxer) = &self.demuxer else {
            return Vec::new();
        };
        demuxer.track_buffered_ranges()
    }
}

#[cfg(test)]
mod tests;
