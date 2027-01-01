/*
 * Copyright (c) 2026-present, the Ladybird developers.
 * Copyright (c) 2022-2025, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::block_frame_reader::BlockFrameReader;
use super::document::{Block, TrackEntry, TrackType as MatroskaTrackType, track_from_track_entry};
use super::reader::Reader;
use super::sample_iterator::SampleIterator;
use super::streamer::Streamer;
use super::utilities;
use crate::codec_id::CodecID;
use crate::coded_frame::CodedFrame;
use crate::container_id::{ContainerID, ContainerMediaType, ContainerMimeType};
use crate::decoder_error::{DecoderError, DecoderErrorCategory, DecoderErrorOr, try_copy_bytes};
use crate::demuxer::{
    CursorTrackControl, Demuxer, DemuxerSeekOptions, DemuxerSeekResult, DemuxerTrackControl, DemuxerTrackReader,
    ScanStateChangeHandler, has_flag,
};
use crate::demuxer_scan_state::DemuxerScanState;
use crate::demuxer_scan_thread::DemuxerScanThread;
use crate::media_stream::{Availability, MediaStream, MediaStreamCursor};
use crate::seek_mode::SeekMode;
use crate::track::Track;
use crate::track_type::TrackType;
use ak::time::Duration;
use libcore_rust::event_loop_handle::EventLoopHandle;
use std::collections::HashSet;
use std::ops::ControlFlow;
use std::sync::{Arc, Mutex};

pub struct MatroskaDemuxer {
    stream: Arc<dyn MediaStream>,
    reader: Arc<Reader>,
    earliest_possible_position: Duration,
    buffered_scan_thread: Option<Arc<DemuxerScanThread>>,

    tracks_with_contexts: Mutex<HashSet<Track>>,
}

impl MatroskaDemuxer {
    pub fn supports_container_mime_type(mime_type: ContainerMimeType) -> bool {
        if mime_type.media_type == ContainerMediaType::Application {
            return false;
        }
        mime_type.container_id == ContainerID::Matroska || mime_type.container_id == ContainerID::WebM
    }

    pub fn supports_codec_in_container(container_id: ContainerID, codec_id: CodecID) -> bool {
        utilities::supports_codec_in_container(container_id, codec_id)
    }

    pub fn from_stream(stream: &Arc<dyn MediaStream>) -> DecoderErrorOr<Arc<dyn Demuxer>> {
        if !Reader::is_matroska_or_webm(&mut *stream.create_cursor()) {
            return Err(DecoderError::with_description(
                DecoderErrorCategory::UnrecognizedFormat,
                "Stream is not Matroska or WebM",
            ));
        }

        let mut demuxer = MatroskaDemuxer::new(stream.clone(), Reader::from_stream(&mut *stream.create_cursor())?);
        demuxer.earliest_possible_position = demuxer.reader.earliest_possible_position(&mut *stream.create_cursor());
        let mut non_blocking_cursor = stream.create_cursor();
        non_blocking_cursor.set_is_blocking(false);
        demuxer.reader.load_cues_if_available(&mut *non_blocking_cursor);
        demuxer.start_buffered_scan_thread()?;
        Ok(Arc::new(demuxer))
    }

    fn new(stream: Arc<dyn MediaStream>, reader: Reader) -> Self {
        Self {
            stream,
            reader: Arc::new(reader),
            earliest_possible_position: Duration::zero(),
            buffered_scan_thread: None,
            tracks_with_contexts: Mutex::new(HashSet::new()),
        }
    }

    fn start_buffered_scan_thread(&mut self) -> DecoderErrorOr<()> {
        let mut scan_reader = Reader::clone(&self.reader);
        let mut scan_cursor = self.stream.create_cursor();
        scan_cursor.set_is_blocking(false);

        let initial_state = DemuxerScanState {
            duration: self.reader.duration().unwrap_or(Duration::zero()),
            ..DemuxerScanState::default()
        };
        self.buffered_scan_thread = Some(DemuxerScanThread::start(
            self.stream.clone(),
            initial_state,
            Box::new(move |availability: &Availability| {
                let byte_ranges = &availability.byte_ranges;
                let mut scans = Vec::new();
                if !byte_ranges.is_empty() {
                    scans = scan_reader.buffered_time_ranges_by_track(&mut *scan_cursor, byte_ranges);
                }
                DemuxerScanState::create_from_track_scans(
                    scans,
                    scan_reader.duration().unwrap_or(Duration::zero()),
                    availability.closing_bytes_are_available(),
                )
            }),
        )?);
        Ok(())
    }

    fn scan_thread(&self) -> &Arc<DemuxerScanThread> {
        self.buffered_scan_thread.as_ref().unwrap()
    }
}

impl Drop for MatroskaDemuxer {
    fn drop(&mut self) {
        if let Some(buffered_scan_thread) = &self.buffered_scan_thread {
            buffered_scan_thread.shutdown();
        }
    }
}

fn matroska_track_type_from_track_type(r#type: TrackType) -> MatroskaTrackType {
    match r#type {
        TrackType::Video => MatroskaTrackType::Video,
        TrackType::Audio => MatroskaTrackType::Audio,
        TrackType::Subtitles => MatroskaTrackType::Subtitle,
        TrackType::Unknown => MatroskaTrackType::Invalid,
    }
}

impl Demuxer for MatroskaDemuxer {
    fn create_context_for_track(&self, track: &Track) -> DecoderErrorOr<Box<dyn DemuxerTrackReader>> {
        let cursor = self.stream.create_cursor();
        let iterator = self.reader.create_sample_iterator(Some(track.identifier() as u64))?;
        let entry = self.reader.track_for_track_number(track.identifier() as u64)?;
        let frame_reader = BlockFrameReader::new(entry, iterator.timestamp_precision());
        {
            let mut tracks_with_contexts = self.tracks_with_contexts.lock().unwrap();
            assert!(tracks_with_contexts.insert(track.clone()));
        }
        let control = Arc::new(CursorTrackControl {
            cursor_control: cursor.control(),
        });
        Ok(Box::new(MatroskaTrackReader {
            reader: self.reader.clone(),
            track: track.clone(),
            cursor,
            status: TrackStatus::new(iterator, frame_reader),
            control,
        }))
    }

    fn get_tracks_for_type(&self, r#type: TrackType) -> DecoderErrorOr<Vec<Track>> {
        let matroska_track_type = matroska_track_type_from_track_type(r#type);
        let mut tracks = Vec::new();
        let mut is_first = true;
        self.reader
            .for_each_track_of_type(matroska_track_type, &mut |track_entry: &TrackEntry| {
                assert!(track_entry.track_type() == matroska_track_type);
                crate::decoder_try_alloc!(tracks.try_reserve(1));
                tracks.push(track_from_track_entry(track_entry, is_first));
                is_first = false;
                Ok(ControlFlow::Continue(()))
            })?;
        Ok(tracks)
    }

    fn get_preferred_track_for_type(&self, r#type: TrackType) -> DecoderErrorOr<Option<Track>> {
        let matroska_track_type = matroska_track_type_from_track_type(r#type);
        let mut result: Option<Track> = None;
        self.reader
            .for_each_track_of_type(matroska_track_type, &mut |track_entry: &TrackEntry| {
                assert!(track_entry.track_type() == matroska_track_type);
                result = Some(track_from_track_entry(track_entry, true));
                Ok(ControlFlow::Break(()))
            })?;
        Ok(result)
    }

    fn name(&self) -> String {
        if self.reader.is_webm() {
            return "WebM Demuxer".to_string();
        }
        "Matroska Demuxer".to_string()
    }

    fn select_fast_seek_target_for_track(&self, track: &Track, target: Duration, mode: SeekMode) -> Duration {
        // NB: If this would have to wait for the cues, the target is sought as it is.
        let mut cursor = self.stream.create_cursor();
        cursor.set_is_blocking(false);
        self.reader.load_cues_if_available(&mut *cursor);

        let cue_points = self.reader.cue_points_for_track(track.identifier() as u64);
        let Some(points) = cue_points.filter(|cue_points| !cue_points.is_empty()) else {
            return target;
        };
        let at_or_before = Reader::find_cue_point_index_at_or_before(points, self.reader.duration(), target);

        let cue_at_or_before = &points[at_or_before];
        if mode == SeekMode::FastBefore {
            return cue_at_or_before.timestamp;
        }

        assert!(mode == SeekMode::FastAfter);
        let after_index = at_or_before.wrapping_add(1);
        if after_index >= points.len() {
            return target;
        }
        points[after_index].timestamp
    }

    fn total_duration(&self) -> DecoderErrorOr<Duration> {
        let duration = self.reader.duration();
        Ok(duration.unwrap_or(Duration::zero()))
    }

    fn earliest_possible_position(&self) -> Duration {
        self.earliest_possible_position
    }

    fn scan_state(&self) -> Arc<DemuxerScanState> {
        self.scan_thread().main_thread_state()
    }

    fn set_scan_state_change_handler(&self, event_loop: EventLoopHandle, handler: Option<ScanStateChangeHandler>) {
        self.scan_thread().set_change_handler(event_loop, handler);
    }
}

struct TrackStatus {
    iterator: SampleIterator,
    frame_reader: BlockFrameReader,
    block: Option<Block>,
    frames: std::vec::IntoIter<CodedFrame>,
    last_keyframe_timestamp: Option<Duration>,
}

impl TrackStatus {
    fn new(iterator: SampleIterator, frame_reader: BlockFrameReader) -> Self {
        Self {
            iterator,
            frame_reader,
            block: None,
            frames: Default::default(),
            last_keyframe_timestamp: None,
        }
    }
}

struct MatroskaTrackReader {
    reader: Arc<Reader>,
    track: Track,
    cursor: Box<dyn MediaStreamCursor>,
    status: TrackStatus,
    control: Arc<CursorTrackControl>,
}

impl DemuxerTrackReader for MatroskaTrackReader {
    fn seek_to_most_recent_keyframe(
        &mut self,
        timestamp: Duration,
        options: DemuxerSeekOptions,
    ) -> DecoderErrorOr<DemuxerSeekResult> {
        let track_status = &mut self.status;

        let seeked_iterator =
            self.reader
                .seek_to_random_access_point(&mut *self.cursor, track_status.iterator.clone(), timestamp)?;

        if !has_flag(options, DemuxerSeekOptions::Force) && track_status.last_keyframe_timestamp.is_some() {
            let mut keyframe_iterator = seeked_iterator.clone();
            let keyframe = keyframe_iterator.next_block(&mut *self.cursor);
            if let Ok(keyframe) = keyframe
                && keyframe.timestamp() == track_status.last_keyframe_timestamp
            {
                if has_flag(options, DemuxerSeekOptions::NeedCodecConfiguration) {
                    if let Some(frame) = track_status.frames.as_mut_slice().first_mut() {
                        let entry = self.reader.track_for_track_number(self.track.identifier() as u64)?;
                        frame.set_new_codec_configuration(try_copy_bytes(entry.codec_private_data())?);
                    } else {
                        track_status.frame_reader.request_codec_configuration();
                    }
                }
                return Ok(DemuxerSeekResult::KeptCurrentPosition);
            }
        }

        track_status.iterator = seeked_iterator;
        track_status.frame_reader.reset();
        if has_flag(options, DemuxerSeekOptions::NeedCodecConfiguration) {
            track_status.frame_reader.request_codec_configuration();
        }
        track_status.block = None;
        track_status.frames = Default::default();
        track_status.last_keyframe_timestamp = None;
        Ok(DemuxerSeekResult::MovedPosition)
    }

    fn get_next_sample_for_track(&mut self) -> DecoderErrorOr<CodedFrame> {
        let status = &mut self.status;

        if let Some(frame) = status.frames.next() {
            return Ok(frame);
        }
        if status.block.is_none() {
            status.block = Some(status.iterator.next_block(&mut *self.cursor)?);
        }
        let block = status.block.as_ref().unwrap();
        let frames = status
            .frame_reader
            .read_frames(&mut Streamer::new(&mut *self.cursor), block)?;
        if block.only_keyframes() || status.last_keyframe_timestamp.is_none() {
            status.last_keyframe_timestamp = block.timestamp();
        }
        status.block = None;
        status.frames = frames.into_iter();
        Ok(status.frames.next().unwrap())
    }

    fn control(&self) -> Arc<dyn DemuxerTrackControl> {
        self.control.clone()
    }
}

#[cfg(test)]
mod tests;
