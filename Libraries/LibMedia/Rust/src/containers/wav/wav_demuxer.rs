/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::codec_id::CodecID;
use crate::codec_parameters::ParsedCodec;
use crate::coded_frame::CodedFrame;
use crate::container_id::{ContainerID, ContainerMediaType, ContainerMimeType};
use crate::containers::wav::reader::Reader;
use crate::decoder_error::{DecoderError, DecoderErrorCategory, DecoderErrorOr};
use crate::demuxer::{
    CursorTrackControl, Demuxer, DemuxerSeekOptions, DemuxerSeekResult, DemuxerTrackControl, DemuxerTrackReader,
    ScanStateChangeHandler, has_flag,
};
use crate::demuxer_scan_state::DemuxerScanState;
use crate::demuxer_scan_thread::DemuxerScanThread;
use crate::frame_flags::FrameFlags;
use crate::media_stream::{ByteRange, MediaStream, MediaStreamCursor};
use crate::seek_mode::SeekMode;
use crate::time_ranges::{BufferedRangesScan, TimeRanges};
use crate::track::{self, AudioData, Track};
use crate::track_type::TrackType;
use ak::time::Duration;
use libaudio_rust::sample_specification::SampleSpecification;
use libcore_rust::event_loop_handle::EventLoopHandle;
use std::cmp::{max, min};
use std::sync::{Arc, Mutex};

// Packets hold whole sample frames up to this size, a few milliseconds of audio at common rates.
const TARGET_PACKET_BYTE_COUNT: usize = 4096;

fn create_track(reader: &Reader) -> Track {
    let mut track = Track::new(
        TrackType::Audio,
        0,
        track::Kind::Main,
        Default::default(),
        Default::default(),
    );
    track.set_audio_data(AudioData {
        sample_specification: SampleSpecification::new(
            reader.sample_format().sample_rate,
            reader.sample_format().channel_map,
        ),
    });
    track.set_parsed_codec(ParsedCodec::new(reader.sample_format().codec_id));
    track
}

pub struct WAVDemuxer {
    stream: Arc<dyn MediaStream>,
    reader: Reader,
    track: Track,
    packet_byte_count: usize,
    buffered_scan_thread: Option<Arc<DemuxerScanThread>>,
    track_context_was_created: Mutex<bool>,
}

impl WAVDemuxer {
    pub fn supports_container_mime_type(mime_type: ContainerMimeType) -> bool {
        mime_type.container_id == ContainerID::WAV && mime_type.media_type == ContainerMediaType::Audio
    }

    pub fn supports_codec_in_container(container_id: ContainerID, codec_id: CodecID) -> bool {
        container_id == ContainerID::WAV
            && matches!(
                codec_id,
                CodecID::U8
                    | CodecID::S16LE
                    | CodecID::S24LE
                    | CodecID::S32LE
                    | CodecID::F32LE
                    | CodecID::ALaw
                    | CodecID::MuLaw
            )
    }

    pub fn from_stream(stream: &Arc<dyn MediaStream>) -> DecoderErrorOr<Arc<dyn Demuxer>> {
        let reader = Reader::from_stream(&mut *stream.create_cursor())?;
        let mut demuxer = WAVDemuxer::new(stream, reader, create_track(&reader));
        demuxer.start_buffered_scan_thread();
        Ok(Arc::new(demuxer))
    }

    fn new(stream: &Arc<dyn MediaStream>, reader: Reader, track: Track) -> Self {
        let bytes_per_frame = usize::from(reader.sample_format().bytes_per_frame);
        let packet_byte_count = max(
            bytes_per_frame,
            TARGET_PACKET_BYTE_COUNT
                .checked_div(bytes_per_frame)
                .unwrap()
                .wrapping_mul(bytes_per_frame),
        );
        Self {
            stream: stream.clone(),
            reader,
            track,
            packet_byte_count,
            buffered_scan_thread: None,
            track_context_was_created: Mutex::new(false),
        }
    }

    fn start_buffered_scan_thread(&mut self) {
        let initial_state = DemuxerScanState {
            duration: self.reader.duration(),
            ..DemuxerScanState::default()
        };

        let reader = self.reader;
        self.buffered_scan_thread = Some(DemuxerScanThread::start(
            self.stream.clone(),
            initial_state,
            Box::new(move |availability| {
                DemuxerScanState::create_from_track_scans(
                    vec![buffered_time_ranges(&reader, &availability.byte_ranges)],
                    reader.duration(),
                    availability.closing_bytes_are_available(),
                )
            }),
        ));
    }

    fn buffered_scan_thread(&self) -> &Arc<DemuxerScanThread> {
        self.buffered_scan_thread.as_ref().unwrap()
    }
}

impl Drop for WAVDemuxer {
    fn drop(&mut self) {
        if let Some(buffered_scan_thread) = &self.buffered_scan_thread {
            buffered_scan_thread.shutdown();
        }
    }
}

fn buffered_time_ranges(reader: &Reader, byte_ranges: &[ByteRange]) -> BufferedRangesScan {
    let sample_data_start = reader.sample_data_offset() as u64;
    let sample_data_end = reader.sample_data_end().unwrap_or(u64::MAX);
    let time_at = |position: u64| {
        Duration::from_time_units(
            ak::math::clamp_to::<i64, _>(position.wrapping_sub(sample_data_start)),
            1,
            reader.sample_format().bytes_per_second,
        )
    };

    let mut scan = BufferedRangesScan::default();
    for byte_range in byte_ranges {
        let start = max(byte_range.start as u64, sample_data_start);
        let end = min(byte_range.end as u64, sample_data_end);
        if start < end {
            scan.time_ranges
                .add_range(time_at(start), time_at(end), Duration::zero());
        }
    }
    if let Some(last) = byte_ranges.last() {
        scan.last_byte_range_has_samples = last.end as u64 > sample_data_start && (last.start as u64) < sample_data_end;
    }
    scan
}

impl Demuxer for WAVDemuxer {
    fn create_context_for_track(&self, track: &Track) -> DecoderErrorOr<Box<dyn DemuxerTrackReader>> {
        assert!(*track == self.track);

        let mut cursor = self.stream.create_cursor();
        cursor.set_is_blocking(true);

        let mut track_context_was_created = self.track_context_was_created.lock().unwrap();
        assert!(!*track_context_was_created);
        *track_context_was_created = true;
        let control = Arc::new(CursorTrackControl {
            cursor_control: cursor.control(),
        });
        Ok(Box::new(TrackContext {
            reader: self.reader,
            packet_byte_count: self.packet_byte_count,
            status: TrackStatus {
                cursor,
                position: self.reader.sample_data_offset() as u64,
                needs_codec_configuration: true,
            },
            control,
        }))
    }

    fn get_tracks_for_type(&self, track_type: TrackType) -> DecoderErrorOr<Vec<Track>> {
        let mut tracks = Vec::new();
        if track_type == TrackType::Audio {
            tracks.push(self.track.clone());
        }
        Ok(tracks)
    }

    fn get_preferred_track_for_type(&self, track_type: TrackType) -> DecoderErrorOr<Option<Track>> {
        if track_type != TrackType::Audio {
            return Ok(None);
        }
        Ok(Some(self.track.clone()))
    }

    fn name(&self) -> String {
        "WAV Demuxer".into()
    }

    fn select_fast_seek_target_for_track(&self, _track: &Track, target: Duration, _: SeekMode) -> Duration {
        target
    }

    fn duration_of_track(&self, _: &Track) -> DecoderErrorOr<Duration> {
        self.total_duration()
    }

    fn total_duration(&self) -> DecoderErrorOr<Duration> {
        Ok(self.reader.duration())
    }

    fn scan_state(&self) -> Arc<DemuxerScanState> {
        self.buffered_scan_thread().main_thread_state()
    }

    fn set_scan_state_change_handler(&self, event_loop: EventLoopHandle, handler: Option<ScanStateChangeHandler>) {
        self.buffered_scan_thread().set_change_handler(
            event_loop,
            Some(Box::new(move || {
                if let Some(handler) = &handler {
                    handler(&TimeRanges::default());
                }
            })),
        );
    }
}

struct TrackStatus {
    cursor: Box<dyn MediaStreamCursor>,
    position: u64,
    needs_codec_configuration: bool,
}

struct TrackContext {
    reader: Reader,
    packet_byte_count: usize,
    status: TrackStatus,
    control: Arc<CursorTrackControl>,
}

impl DemuxerTrackReader for TrackContext {
    fn get_next_sample_for_track(&mut self) -> DecoderErrorOr<CodedFrame> {
        let status = &mut self.status;
        let sample_format = self.reader.sample_format();
        let bytes_per_frame = u64::from(sample_format.bytes_per_frame);

        let mut byte_count = self.packet_byte_count as u64;
        if let Some(sample_data_end) = self.reader.sample_data_end() {
            if status.position >= sample_data_end {
                return Err(DecoderError::with_description(
                    DecoderErrorCategory::EndOfStream,
                    "End of stream",
                ));
            }
            byte_count = min(byte_count, sample_data_end.wrapping_sub(status.position));
        }
        let frame_count = byte_count.checked_div(bytes_per_frame).unwrap();
        if frame_count == 0 {
            return Err(DecoderError::with_description(
                DecoderErrorCategory::EndOfStream,
                "End of stream",
            ));
        }

        let data_size = frame_count.wrapping_mul(bytes_per_frame) as usize;
        let mut data = Vec::new();
        crate::decoder_try_alloc!(data.try_reserve_exact(data_size));
        data.resize(data_size, 0);
        status.cursor.seek_to_position(status.position as usize)?;
        let read_byte_count = status.cursor.read_into(&mut data)? as u64;
        // A stream that ends before its header said, or never said, delivers what it has in whole frames.
        let read_frame_count = read_byte_count.checked_div(bytes_per_frame).unwrap();
        if read_frame_count == 0 {
            return Err(DecoderError::with_description(
                DecoderErrorCategory::EndOfStream,
                "End of stream",
            ));
        }
        if read_frame_count != frame_count {
            let read_data = &data[..read_frame_count.wrapping_mul(bytes_per_frame) as usize];
            let mut trimmed_data = Vec::new();
            crate::decoder_try_alloc!(trimmed_data.try_reserve_exact(read_data.len()));
            trimmed_data.extend_from_slice(read_data);
            data = trimmed_data;
        }

        // A decoder needs no configuration beyond the frames themselves, but it does need one frame to be
        // marked as the start of a decode sequence.
        let mut codec_configuration = None;
        if status.needs_codec_configuration {
            status.needs_codec_configuration = false;
            codec_configuration = Some(Box::default());
        }

        let first_frame_index = status
            .position
            .wrapping_sub(self.reader.sample_data_offset() as u64)
            .checked_div(bytes_per_frame)
            .unwrap();
        let timestamp = Duration::from_time_units(
            ak::math::clamp_to::<i64, _>(first_frame_index),
            1,
            sample_format.sample_rate,
        );
        let duration = Duration::from_time_units(
            ak::math::clamp_to::<i64, _>(read_frame_count),
            1,
            sample_format.sample_rate,
        );
        status.position = status
            .position
            .wrapping_add(read_frame_count.wrapping_mul(bytes_per_frame));

        Ok(CodedFrame::new(
            sample_format.codec_id,
            timestamp,
            timestamp,
            duration,
            FrameFlags::Keyframe,
            data.into_boxed_slice(),
            codec_configuration,
        ))
    }

    fn seek_to_most_recent_keyframe(
        &mut self,
        timestamp: Duration,
        options: DemuxerSeekOptions,
    ) -> DecoderErrorOr<DemuxerSeekResult> {
        let status = &mut self.status;
        let sample_format = self.reader.sample_format();

        if has_flag(options, DemuxerSeekOptions::NeedCodecConfiguration) {
            status.needs_codec_configuration = true;
        }

        let position = (max(0, timestamp.to_time_units(1, sample_format.sample_rate)) as u64)
            .checked_mul(u64::from(sample_format.bytes_per_frame))
            .and_then(|position| position.checked_add(self.reader.sample_data_offset() as u64));
        let sample_data_end = self.reader.sample_data_end().unwrap_or(u64::MAX);
        match position {
            Some(position) if position <= sample_data_end => status.position = position,
            _ => status.position = sample_data_end,
        }
        Ok(DemuxerSeekResult::MovedPosition)
    }

    fn control(&self) -> Arc<dyn DemuxerTrackControl> {
        self.control.clone()
    }
}

#[cfg(test)]
mod tests;
