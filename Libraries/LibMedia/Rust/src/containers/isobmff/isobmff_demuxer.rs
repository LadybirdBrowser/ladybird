/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::codec_id::CodecID;
use crate::coded_frame::CodedFrame;
use crate::container_id::{ContainerID, ContainerMediaType, ContainerMimeType};
use crate::containers::isobmff::box_types::*;
use crate::containers::isobmff::boxes::{HandlerType, Movie, track_from_track_entry, track_type_from_handler_type};
use crate::containers::isobmff::fragment_sample_iterator::Sample;
use crate::containers::isobmff::reader::Reader;
use crate::containers::isobmff::sample_iterator::SampleIterator;
use crate::containers::isobmff::streamer::Streamer;
use crate::decoder_error::{DecoderError, DecoderErrorCategory, DecoderErrorOr, try_copy_bytes};
use crate::decoder_try_alloc;
use crate::demuxer::{
    CursorTrackControl, Demuxer, DemuxerSeekOptions, DemuxerSeekResult, DemuxerTrackControl, DemuxerTrackReader,
    ScanStateChangeHandler, has_flag,
};
use crate::demuxer_scan_state::DemuxerScanState;
use crate::demuxer_scan_thread::DemuxerScanThread;
use crate::frame_flags::FrameFlags;
use crate::media_stream::{MediaStream, MediaStreamCursor, MediaStreamCursorControl};
use crate::seek_mode::SeekMode;
use crate::time_ranges::{Range, TimeRanges, TrackBufferedRanges};
use crate::track::Track;
use crate::track_type::TrackType;
use ak::time::Duration;
use libcore_rust::event_loop_handle::EventLoopHandle;
use std::cmp::{max, min};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

#[derive(Default)]
struct Durations {
    tracks: HashMap<u32, Duration>,
    total: Duration,
}

#[derive(Clone)]
struct SeekPoint {
    iterator: SampleIterator,
    sample: Sample,
}

pub struct ISOBMFFDemuxer {
    stream: Arc<dyn MediaStream>,
    movie: Movie,
    movie_end: usize,
    earliest_possible_position: Duration,
    durations: Arc<Mutex<Durations>>,
    scan: Option<Arc<DemuxerScanThread>>,
    scan_cursor_control: Option<Arc<dyn MediaStreamCursorControl>>,

    tracks_with_contexts: Mutex<HashSet<Track>>,
}

impl ISOBMFFDemuxer {
    pub fn from_stream(source: &Arc<dyn MediaStream>) -> DecoderErrorOr<Arc<dyn Demuxer>> {
        let mut cursor = source.create_cursor();
        let mut stream = Streamer::new(&mut *cursor);
        let first = Reader::read_box_header(&mut stream);
        let mut header = match first {
            Ok(first)
                if matches!(
                    first.r#type,
                    FILE_TYPE_BOX | MOVIE_BOX | FREE_SPACE_BOX | MEDIA_DATA_BOX | SKIP_BOX | WIDE_ATOM
                ) =>
            {
                first
            }
            _ => {
                return Err(DecoderError::with_description(
                    DecoderErrorCategory::UnrecognizedFormat,
                    "Stream is not ISO BMFF",
                ));
            }
        };
        loop {
            if header.r#type == MOVIE_BOX {
                let movie = Reader::parse_movie_box(&mut stream, &header)?;
                let movie_end = header.end_position().unwrap_or(stream.position());
                let mut demuxer = ISOBMFFDemuxer::new(source.clone(), movie, movie_end);
                demuxer.earliest_possible_position = demuxer.find_earliest_possible_position();
                demuxer.start_scan()?;
                return Ok(Arc::new(demuxer));
            }
            let Some(end_position) = header.end_position() else {
                return Err(DecoderError::corrupted("ISO BMFF stream has no movie box"));
            };
            stream.seek_to_position(end_position)?;
            header = Reader::read_box_header(&mut stream)?;
        }
    }

    pub fn supports_container_mime_type(r#type: ContainerMimeType) -> bool {
        r#type.container_id == ContainerID::ISOBMFF && r#type.media_type != ContainerMediaType::Application
    }

    pub fn supports_codec_in_container(container: ContainerID, codec: CodecID) -> bool {
        container == ContainerID::ISOBMFF && Reader::supports_codec(codec)
    }

    fn new(stream: Arc<dyn MediaStream>, movie: Movie, movie_end: usize) -> Self {
        let mut durations = Durations {
            total: movie.duration_as_time().unwrap_or_default(),
            ..Durations::default()
        };
        for (id, track) in movie.tracks.iter() {
            let duration = track.edit_duration_as_time(movie.timescale).unwrap_or_else(|| {
                Duration::from_time_units(
                    ak::math::clamp_to::<i64, _>(track.duration.unwrap_or(0)),
                    1,
                    track.timescale,
                )
            });
            durations.tracks.insert(id, duration);
            durations.total = max(durations.total, duration);
        }
        Self {
            stream,
            movie,
            movie_end,
            earliest_possible_position: Duration::zero(),
            durations: Arc::new(Mutex::new(durations)),
            scan: None,
            scan_cursor_control: None,
            tracks_with_contexts: Mutex::new(HashSet::new()),
        }
    }

    fn find_earliest_possible_position(&self) -> Duration {
        let mut cursor = self.stream.create_cursor();
        let mut earliest: Option<Duration> = None;
        for (id, track) in self.movie.tracks.iter() {
            if !matches!(track.handler_type, HandlerType::Audio | HandlerType::Video) {
                continue;
            }
            let Ok(mut iterator) = SampleIterator::create(&self.movie, id, self.movie_end) else {
                continue;
            };
            let Ok(Some(first_sample)) = iterator.next(&mut *cursor) else {
                continue;
            };
            earliest = Some(min(
                earliest.unwrap_or(Duration::max()),
                first_sample.presentation_timestamp,
            ));
        }
        max(earliest.unwrap_or(Duration::zero()), Duration::zero())
    }

    fn start_scan(&mut self) -> DecoderErrorOr<()> {
        let mut cursor = self.stream.create_cursor();
        cursor.set_is_blocking(false);
        let initial = DemuxerScanState {
            duration: self.durations.lock().unwrap().total,
            ..DemuxerScanState::default()
        };
        let movie = self.movie.clone();
        let movie_end = self.movie_end;
        self.scan_cursor_control = Some(cursor.control());
        let durations = self.durations.clone();
        self.scan = Some(DemuxerScanThread::start(
            self.stream.clone(),
            initial,
            Box::new(move |availability| {
                let mut state = DemuxerScanState::default();
                {
                    let durations = durations.lock().unwrap();
                    state.duration = durations.total;
                }
                state.reached_end_of_stream = availability.closing_bytes_are_available();
                let ranges = &availability.byte_ranges;
                for (id, track) in movie.tracks.iter() {
                    if !matches!(track.handler_type, HandlerType::Audio | HandlerType::Video) {
                        continue;
                    }
                    let mut buffered = TimeRanges::default();
                    let mut duration = Duration::zero();
                    let edit_end = track.edit_duration_as_time(movie.timescale).unwrap_or(Duration::max());
                    let iterator = SampleIterator::create(&movie, id, movie_end);
                    // Available samples from a sync sample onward in decode order are playable through their latest
                    // end.
                    let mut decodable_run: Option<Range> = None;
                    let end_decodable_run = |buffered: &mut TimeRanges, decodable_run: &mut Option<Range>| {
                        if let Some(run) = decodable_run
                            && run.end > run.start
                        {
                            buffered.add_range(run.start, run.end, Duration::zero());
                        }
                        *decodable_run = None;
                    };
                    let mut last_sample_available = false;
                    let mut sample_is_first_of_track = true;
                    let mut track_reached_end = availability.closing_bytes_are_available();
                    if let Ok(mut iterator) = iterator {
                        loop {
                            let next = iterator.next(&mut *cursor);
                            let Ok(next) = next else {
                                track_reached_end = false;
                                break;
                            };
                            let Some(sample) = next else {
                                break;
                            };
                            let sample_is_first = std::mem::replace(&mut sample_is_first_of_track, false);
                            let end = (sample.presentation_timestamp + sample.duration).min(edit_end);
                            duration = max(duration, end);
                            state.duration = max(state.duration, end);
                            let available = ranges.iter().any(|range| {
                                sample.data_position >= range.start
                                    && sample.data_position <= range.end
                                    && sample.data_size <= range.end.wrapping_sub(sample.data_position)
                            });
                            last_sample_available = available;
                            if !available {
                                end_decodable_run(&mut buffered, &mut decodable_run);
                                continue;
                            }
                            if let Some(run) = &mut decodable_run {
                                run.end = max(run.end, end);
                            } else if sample.is_sync_sample {
                                // Data from the start of the track is playable from the start of the timeline.
                                let start = if sample_is_first {
                                    Duration::zero()
                                } else {
                                    max(sample.presentation_timestamp, Duration::zero())
                                };
                                decodable_run = Some(Range { start, end });
                            }
                        }
                        end_decodable_run(&mut buffered, &mut decodable_run);
                    } else {
                        track_reached_end = false;
                    }
                    track_reached_end &= last_sample_available;
                    state.track_buffered_ranges.push(TrackBufferedRanges {
                        track_identifier: u64::from(id),
                        time_ranges: buffered,
                        reached_end_of_stream: track_reached_end,
                    });
                    state.reached_end_of_stream &= track_reached_end;
                    {
                        let mut durations = durations.lock().unwrap();
                        let track_duration = durations.tracks.get_mut(&id).unwrap();
                        *track_duration = max(*track_duration, duration);
                    }
                }
                {
                    let mut durations = durations.lock().unwrap();
                    durations.total = max(durations.total, state.duration);
                }
                state
            }),
        )?);
        Ok(())
    }
}

impl Drop for ISOBMFFDemuxer {
    fn drop(&mut self) {
        if let Some(scan) = &self.scan {
            self.scan_cursor_control.as_ref().unwrap().abort();
            scan.shutdown();
        }
    }
}

fn find_seek_point(
    cursor: &mut dyn MediaStreamCursor,
    movie: &Movie,
    movie_end: usize,
    track: &Track,
    target: Duration,
    mode: SeekMode,
) -> DecoderErrorOr<Option<SeekPoint>> {
    let mut iterator = SampleIterator::create(movie, track.identifier() as u32, movie_end)?;
    let mut before: Option<SeekPoint> = None;
    let mut after: Option<SeekPoint> = None;
    let mut first_sample = true;
    loop {
        let next = iterator.next(cursor);
        if let Err(error) = &next
            && error.category() == DecoderErrorCategory::NeedsMoreInput
            && (before.is_some() || after.is_some())
        {
            break;
        }
        let Some(sample) = next? else {
            break;
        };
        if first_sample || sample.is_sync_sample {
            let pts = sample.presentation_timestamp;
            if pts <= target
                && before
                    .as_ref()
                    .is_none_or(|before| pts > before.sample.presentation_timestamp)
            {
                before = Some(SeekPoint {
                    iterator: iterator.clone(),
                    sample,
                });
            }
            if pts > target
                && after
                    .as_ref()
                    .is_none_or(|after| pts < after.sample.presentation_timestamp)
            {
                after = Some(SeekPoint {
                    iterator: iterator.clone(),
                    sample,
                });
            }
        }
        first_sample = false;
        if mode == SeekMode::FastAfter {
            if after.is_some() {
                break;
            }
        } else if sample.presentation_timestamp >= target || sample.presentation_timestamp + sample.duration > target {
            // Reordering may leave a closer keyframe ahead in decode order; decoding forward is sufficient.
            break;
        }
    }
    if mode == SeekMode::FastAfter {
        return Ok(after);
    }
    Ok(if before.is_some() { before } else { after })
}

struct ISOBMFFTrackReader {
    movie: Movie,
    movie_end: usize,
    track: Track,
    cursor: Box<dyn MediaStreamCursor>,
    iterator: SampleIterator,
    pending_sample: Option<Sample>,
    audio_edit_end: Option<Duration>,
    last_keyframe_decode_timestamp: Option<Duration>,
    description_index: Option<u32>,
    control: Arc<CursorTrackControl>,
}

impl DemuxerTrackReader for ISOBMFFTrackReader {
    fn get_next_sample_for_track(&mut self) -> DecoderErrorOr<CodedFrame> {
        if self.pending_sample.is_none() {
            self.pending_sample = self.iterator.next(&mut *self.cursor)?;
        }
        let Some(sample) = self.pending_sample.filter(|sample| {
            self.audio_edit_end
                .is_none_or(|end| sample.presentation_timestamp < end)
        }) else {
            return Err(DecoderError::with_description(
                DecoderErrorCategory::EndOfStream,
                "No more ISO BMFF samples",
            ));
        };
        let mut stream = Streamer::new(&mut *self.cursor);
        stream.seek_to_position(sample.data_position)?;
        let data = stream.read_bytes(sample.data_size)?;
        let track = self.movie.tracks.get(self.track.identifier() as u32).unwrap();
        let Some(entry) = track.sample_entry_for_description_index(sample.sample_description_index) else {
            return Err(DecoderError::corrupted("Invalid sample description index"));
        };
        let mut configuration: Option<Box<[u8]>> = None;
        if self.description_index != Some(sample.sample_description_index) {
            configuration = Some(try_copy_bytes(&entry.codec_initialization_data)?);
        }
        self.description_index = Some(sample.sample_description_index);
        // Treat the first frame as a random access point, since the file must begin with one to decode.
        if sample.is_sync_sample || self.last_keyframe_decode_timestamp.is_none() {
            self.last_keyframe_decode_timestamp = Some(sample.decode_timestamp);
        }
        let flags = if sample.is_sync_sample {
            FrameFlags::Keyframe
        } else {
            FrameFlags::None
        };
        let mut frame = CodedFrame::new(
            entry.codec_id,
            sample.presentation_timestamp,
            sample.decode_timestamp,
            sample.duration,
            flags,
            data,
            configuration,
        );
        if let Some(end) = self.audio_edit_end {
            frame.constrain_output(Duration::zero()..end);
        }
        self.pending_sample = None;
        Ok(frame)
    }

    fn seek_to_most_recent_keyframe(
        &mut self,
        target: Duration,
        options: DemuxerSeekOptions,
    ) -> DecoderErrorOr<DemuxerSeekResult> {
        if has_flag(options, DemuxerSeekOptions::NeedCodecConfiguration) {
            self.description_index = None;
        }
        let point = find_seek_point(
            &mut *self.cursor,
            &self.movie,
            self.movie_end,
            &self.track,
            target,
            SeekMode::FastBefore,
        )?;
        let Some(mut point) = point else {
            return Err(DecoderError::with_description(
                DecoderErrorCategory::EndOfStream,
                "Track has no samples",
            ));
        };
        if let Some(preroll) = point.iterator.seek_to_preroll(&*self.cursor)? {
            point.sample = preroll;
        }
        if !has_flag(options, DemuxerSeekOptions::Force)
            && self.last_keyframe_decode_timestamp == Some(point.sample.decode_timestamp)
        {
            return Ok(DemuxerSeekResult::KeptCurrentPosition);
        }
        self.iterator = point.iterator;
        self.pending_sample = Some(point.sample);
        self.last_keyframe_decode_timestamp = Some(point.sample.decode_timestamp);
        Ok(DemuxerSeekResult::MovedPosition)
    }

    fn control(&self) -> Arc<dyn DemuxerTrackControl> {
        self.control.clone()
    }
}

impl Demuxer for ISOBMFFDemuxer {
    fn create_context_for_track(&self, track: &Track) -> DecoderErrorOr<Box<dyn DemuxerTrackReader>> {
        let cursor = self.stream.create_cursor();
        let iterator = SampleIterator::create(&self.movie, track.identifier() as u32, self.movie_end)?;
        {
            let mut tracks_with_contexts = self.tracks_with_contexts.lock().unwrap();
            assert!(tracks_with_contexts.insert(track.clone()));
        }
        let control = Arc::new(CursorTrackControl {
            cursor_control: cursor.control(),
        });
        Ok(Box::new(ISOBMFFTrackReader {
            movie: self.movie.clone(),
            movie_end: self.movie_end,
            track: track.clone(),
            cursor,
            iterator,
            pending_sample: None,
            audio_edit_end: if track.r#type() == TrackType::Audio {
                self.movie
                    .tracks
                    .get(track.identifier() as u32)
                    .unwrap()
                    .edit_duration_as_time(self.movie.timescale)
            } else {
                None
            },
            last_keyframe_decode_timestamp: None,
            description_index: None,
            control,
        }))
    }

    fn get_tracks_for_type(&self, track_type: TrackType) -> DecoderErrorOr<Vec<Track>> {
        let mut tracks: Vec<Track> = Vec::new();
        for (_, entry) in self.movie.tracks.iter() {
            if track_type_from_handler_type(entry.handler_type) == track_type {
                let track = track_from_track_entry(entry, tracks.is_empty());
                decoder_try_alloc!(tracks.try_reserve(1));
                tracks.push(track);
            }
        }
        Ok(tracks)
    }

    fn get_preferred_track_for_type(&self, track_type: TrackType) -> DecoderErrorOr<Option<Track>> {
        let tracks = self.get_tracks_for_type(track_type)?;
        for track in &tracks {
            if self.movie.tracks.get(track.identifier() as u32).unwrap().is_enabled {
                return Ok(Some(track.clone()));
            }
        }
        Ok(tracks.into_iter().next())
    }

    fn name(&self) -> String {
        String::from("ISOBMFF Demuxer")
    }

    fn select_fast_seek_target_for_track(&self, track: &Track, target: Duration, mode: SeekMode) -> Duration {
        let mut cursor = self.stream.create_cursor();
        cursor.set_is_blocking(false);
        let point = find_seek_point(&mut *cursor, &self.movie, self.movie_end, track, target, mode);
        let Ok(Some(point)) = point else {
            return target;
        };
        point.sample.presentation_timestamp
    }

    fn duration_of_track(&self, track: &Track) -> DecoderErrorOr<Duration> {
        let durations = self.durations.lock().unwrap();
        let Some(duration) = durations.tracks.get(&(track.identifier() as u32)) else {
            return Err(DecoderError::corrupted("Unknown track"));
        };
        Ok(*duration)
    }

    fn total_duration(&self) -> DecoderErrorOr<Duration> {
        let durations = self.durations.lock().unwrap();
        Ok(durations.total)
    }

    fn earliest_possible_position(&self) -> Duration {
        self.earliest_possible_position
    }

    fn scan_state(&self) -> Arc<DemuxerScanState> {
        self.scan.as_ref().unwrap().main_thread_state()
    }

    fn set_scan_state_change_handler(&self, event_loop: EventLoopHandle, handler: Option<ScanStateChangeHandler>) {
        self.scan.as_ref().unwrap().set_change_handler(event_loop, handler);
    }
}

#[cfg(test)]
mod tests;
