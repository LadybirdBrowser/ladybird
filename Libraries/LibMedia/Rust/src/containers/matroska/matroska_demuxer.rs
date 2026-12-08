/*
 * Copyright (c) 2026-present, the Ladybird developers.
 * Copyright (c) 2022-2025, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::document::{
    Block, TrackEntry, TrackType as MatroskaTrackType, codec_id_from_matroska_track_entry, track_from_track_entry,
    track_has_alpha_in_block_additions,
};
use super::reader::{IterationDecision, Reader};
use super::sample_iterator::{Frames, SampleIterator};
use super::utilities;
use crate::codec_id::CodecID;
use crate::coded_frame::CodedFrame;
use crate::container_id::{ContainerID, ContainerMediaType, ContainerMimeType};
use crate::decoder_error::{DecoderError, DecoderErrorCategory, DecoderErrorOr};
use crate::demuxer::{
    CursorTrackControl, Demuxer, DemuxerSeekOptions, DemuxerSeekResult, DemuxerTrackControl, DemuxerTrackReader,
    ScanStateChangeHandler, has_flag,
};
use crate::demuxer_scan_state::DemuxerScanState;
use crate::demuxer_scan_thread::DemuxerScanThread;
use crate::frame_flags::FrameFlags;
use crate::media_stream::{Availability, MediaStream, MediaStreamCursor};
use crate::seek_mode::SeekMode;
use crate::time_ranges::TimeRanges;
use crate::track::Track;
use crate::track_type::TrackType;
use ak::time::Duration;
use libcore_rust::event_loop_handle::EventLoopHandle;
use std::collections::HashSet;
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
        demuxer.start_buffered_scan_thread(Reader::from_stream(&mut *stream.create_cursor())?);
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

    fn start_buffered_scan_thread(&mut self, mut scan_reader: Reader) {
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
        ));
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
            status: TrackStatus::new(iterator),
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
                Ok(IterationDecision::Continue)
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
                Ok(IterationDecision::Break)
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

    fn duration_of_track(&self, _track: &Track) -> DecoderErrorOr<Duration> {
        self.total_duration()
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
        self.scan_thread().set_change_handler(
            event_loop,
            Some(Box::new(move || {
                if let Some(handler) = &handler {
                    handler(&TimeRanges::new());
                }
            })),
        );
    }
}

struct TrackStatus {
    iterator: SampleIterator,
    block: Option<Block>,
    frames: Frames,
    frame_index: usize,
    last_keyframe_timestamp: Option<Duration>,
    needs_codec_configuration: bool,
}

impl TrackStatus {
    fn new(iterator: SampleIterator) -> Self {
        Self {
            iterator,
            block: None,
            frames: Frames::new(),
            frame_index: 0,
            last_keyframe_timestamp: None,
            needs_codec_configuration: true,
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

        if has_flag(options, DemuxerSeekOptions::NeedCodecConfiguration) {
            track_status.needs_codec_configuration = true;
        }

        let seeked_iterator =
            self.reader
                .seek_to_random_access_point(&mut *self.cursor, track_status.iterator.clone(), timestamp)?;

        if !has_flag(options, DemuxerSeekOptions::Force) && track_status.last_keyframe_timestamp.is_some() {
            let mut keyframe_iterator = seeked_iterator.clone();
            let keyframe = keyframe_iterator.next_block(&mut *self.cursor);
            if let Ok(keyframe) = keyframe
                && keyframe.timestamp() == track_status.last_keyframe_timestamp
            {
                return Ok(DemuxerSeekResult::KeptCurrentPosition);
            }
        }

        track_status.iterator = seeked_iterator;
        track_status.block = None;
        track_status.frames = Frames::new();
        track_status.frame_index = 0;
        track_status.last_keyframe_timestamp = None;
        Ok(DemuxerSeekResult::MovedPosition)
    }

    fn get_next_sample_for_track(&mut self) -> DecoderErrorOr<CodedFrame> {
        let status = &mut self.status;

        if status.block.is_none() || (!status.frames.is_empty() && status.frame_index >= status.frames.len()) {
            status.block = Some(status.iterator.next_block(&mut *self.cursor)?);
            status.frames.clear();
            status.frame_index = 0;
            let block = status.block.as_ref().unwrap();
            // Treat the first frame as a random access point, since the file must begin with one to decode.
            if block.only_keyframes() || status.last_keyframe_timestamp.is_none() {
                status.last_keyframe_timestamp = block.timestamp();
            }
        }
        if status.frames.is_empty() {
            status.frames = status
                .iterator
                .get_frames(&mut *self.cursor, status.block.clone().unwrap())?;
            assert!(!status.frames.is_empty());
        }

        assert!(status.block.is_some());
        let block = status.block.as_ref().unwrap();

        let track_entry = self.reader.track_for_track_number(self.track.identifier() as u64)?;
        let codec_id = codec_id_from_matroska_track_entry(&track_entry);

        // A block has the alpha of one picture. It is read before anything of the frame is taken, so that a read that
        // is aborted leaves the frame to be handed out when it is asked for again.
        let alpha_is_coded_beside_pictures = track_has_alpha_in_block_additions(&track_entry);
        let mut alpha_data: Option<Box<[u8]>> = None;
        if status.frame_index == 0 && alpha_is_coded_beside_pictures {
            alpha_data = status.iterator.get_alpha_data(&mut *self.cursor, block)?;
        }

        let mut codec_configuration: Option<Box<[u8]>> = None;
        if status.needs_codec_configuration {
            status.needs_codec_configuration = false;
            let codec_private_data = track_entry.codec_private_data();
            let mut configuration = Vec::new();
            crate::decoder_try_alloc!(configuration.try_reserve_exact(codec_private_data.len()));
            configuration.extend_from_slice(codec_private_data);
            codec_configuration = Some(configuration.into_boxed_slice());
        }

        let timestamp = block.timestamp().unwrap();
        let duration = block.duration().unwrap_or(Duration::zero());
        let mut flags = if block.only_keyframes() {
            FrameFlags::Keyframe
        } else {
            FrameFlags::None
        };
        if alpha_is_coded_beside_pictures {
            flags |= FrameFlags::AlphaIsCodedBesidePictures;
        }

        let maximum_scene_luminance = block.maximum_scene_luminance();
        let data = std::mem::take(&mut status.frames[status.frame_index]);
        status.frame_index = status.frame_index.wrapping_add(1);
        let mut frame = CodedFrame::new(
            codec_id,
            timestamp,
            timestamp,
            duration,
            flags,
            data,
            codec_configuration,
        );
        frame.set_maximum_scene_luminance(maximum_scene_luminance);
        if let Some(alpha_data) = alpha_data {
            frame.set_alpha_data(alpha_data);
        }
        Ok(frame)
    }

    fn control(&self) -> Arc<dyn DemuxerTrackControl> {
        self.control.clone()
    }
}

#[cfg(test)]
mod tests;
