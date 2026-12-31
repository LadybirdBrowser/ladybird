/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::codec_id::CodecID;
use crate::codec_parameters::ParsedCodec;
use crate::coded_frame::CodedFrame;
use crate::container_id::{ContainerID, ContainerMediaType, ContainerMimeType};
use crate::containers::audio_frames::reader::{FrameIterator, Reader, Resynchronize};
use crate::containers::audio_frames::{AudioTiming, FrameHeader};
use crate::containers::frame_scan_timeline::{
    self, DurationSource, FrameScanTimeline, SampleDuration, absorb_data_errors, duration_from_ticks,
    frame_duration_in_ticks,
};
use crate::decoder_error::{DecoderError, DecoderErrorCategory, DecoderErrorOr, try_copy_bytes};
use crate::demuxer::{
    CursorTrackControl, Demuxer, DemuxerSeekOptions, DemuxerSeekResult, DemuxerTrackControl, DemuxerTrackReader,
    ScanStateChangeHandler, has_flag,
};
use crate::demuxer_scan_state::DemuxerScanState;
use crate::demuxer_scan_thread::DemuxerScanThread;
use crate::frame_flags::FrameFlags;
use crate::media_stream::{MediaStream, MediaStreamCursor};
use crate::time_ranges::{BufferedRangesScan, TimeRanges};
use crate::track::{self, AudioData, Track};
use crate::track_type::TrackType;
use ak::time::Duration;
use libaudio_rust::channel_map::{Channel, ChannelMap};
use libaudio_rust::sample_specification::SampleSpecification;
use libcore_rust::event_loop_handle::EventLoopHandle;
use std::marker::PhantomData;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

struct FrameScanSource<Header>(PhantomData<Header>);

impl<Header: FrameHeader> frame_scan_timeline::FrameScanSource for FrameScanSource<Header> {
    fn next_frame(
        &self,
        cursor: &mut dyn MediaStreamCursor,
        position: usize,
    ) -> DecoderErrorOr<Option<frame_scan_timeline::Frame>> {
        let mut iterator = FrameIterator::<Header, _>::new(cursor, position, Resynchronize::Yes);
        let frame = absorb_data_errors(iterator.next())?;
        let Some(frame) = frame else {
            return Ok(None);
        };

        Ok(Some(frame_scan_timeline::Frame {
            position: frame.position,
            byte_size: usize::from(frame.header.frame_byte_size()),
            duration: SampleDuration {
                sample_count: u32::from(frame.header.sample_count()),
                sample_rate: frame.header.sample_rate(),
            },
        }))
    }

    fn find_boundary_at_or_after(
        &self,
        cursor: &mut dyn MediaStreamCursor,
        start_byte: usize,
        upper_bound: usize,
    ) -> DecoderErrorOr<Option<usize>> {
        absorb_data_errors(Reader::<Header>::find_frame_boundary_at_or_after(
            cursor,
            start_byte,
            upper_bound,
        ))
    }

    fn find_boundary_at_or_before(
        &self,
        cursor: &mut dyn MediaStreamCursor,
        target_byte: usize,
        lower_bound: usize,
        upper_bound: usize,
    ) -> DecoderErrorOr<Option<usize>> {
        absorb_data_errors(Reader::<Header>::find_frame_boundary_at_or_before(
            cursor,
            target_byte,
            lower_bound,
            upper_bound,
        ))
    }
}

fn channel_map_from_channel_count(channel_count: u8) -> ChannelMap {
    match channel_count {
        1 => ChannelMap::mono(),
        2 => ChannelMap::stereo(),
        3 => ChannelMap::new([Channel::FrontLeft, Channel::FrontRight, Channel::FrontCenter]),
        4 => ChannelMap::new([
            Channel::FrontLeft,
            Channel::FrontRight,
            Channel::FrontCenter,
            Channel::BackCenter,
        ]),
        5 => ChannelMap::new([
            Channel::FrontLeft,
            Channel::FrontRight,
            Channel::FrontCenter,
            Channel::BackLeft,
            Channel::BackRight,
        ]),
        6 => ChannelMap::surround_5_1(),
        8 => ChannelMap::new([
            Channel::FrontLeft,
            Channel::FrontRight,
            Channel::FrontCenter,
            Channel::LowFrequency,
            Channel::BackLeft,
            Channel::BackRight,
            Channel::FrontLeftOfCenter,
            Channel::FrontRightOfCenter,
        ]),
        _ => ChannelMap::invalid(),
    }
}

fn create_track<Header: FrameHeader>(header: &Header, codec: ParsedCodec) -> Track {
    let mut track = Track::new(
        TrackType::Audio,
        0,
        track::Kind::Main,
        Default::default(),
        Default::default(),
    );
    track.set_audio_data(AudioData {
        sample_specification: SampleSpecification::new(
            header.sample_rate(),
            channel_map_from_channel_count(header.channel_count()),
        ),
    });
    track.set_parsed_codec(codec);
    track
}

pub struct AudioFrameDemuxer<Header> {
    stream: Arc<dyn MediaStream>,
    reader: Reader<Header>,
    track: Track,
    codec_configuration: Arc<[u8]>,

    buffered_scan_thread: Option<Arc<DemuxerScanThread>>,
    timeline: Arc<FrameScanTimeline>,

    seek_scanning_cursor: Arc<Mutex<Box<dyn MediaStreamCursor>>>,

    track_context_was_created: AtomicBool,
}

impl<Header: FrameHeader> AudioFrameDemuxer<Header> {
    pub fn supports_container_mime_type(mime_type: ContainerMimeType) -> bool {
        mime_type.container_id == Header::CONTAINER_ID && mime_type.media_type == ContainerMediaType::Audio
    }

    pub fn supports_codec_in_container(container_id: ContainerID, codec_id: CodecID) -> bool {
        container_id == Header::CONTAINER_ID && codec_id == Header::CODEC_ID
    }

    pub fn from_stream(stream: &Arc<dyn MediaStream>) -> DecoderErrorOr<Arc<dyn Demuxer>> {
        let reader = Reader::<Header>::from_stream(&mut *stream.create_cursor())?;
        let Some(reader) = reader else {
            return Err(DecoderError::with_description(
                DecoderErrorCategory::UnrecognizedFormat,
                "Found no audio frames in the stream",
            ));
        };

        let (codec, codec_configuration) = reader.frame_header().codec()?;
        let track = create_track(reader.frame_header(), codec);
        let mut demuxer = Self::new(stream, reader, track, codec_configuration);
        demuxer.start_buffered_scan_thread()?;
        Ok(Arc::new(demuxer))
    }

    fn new(
        stream: &Arc<dyn MediaStream>,
        reader: Reader<Header>,
        track: Track,
        codec_configuration: Box<[u8]>,
    ) -> Self {
        let mut seek_scanning_cursor = stream.create_cursor();
        seek_scanning_cursor.set_is_blocking(false);
        let duration_source = if reader.duration_is_estimated() {
            DurationSource::Estimated
        } else {
            DurationSource::Declared
        };
        let timeline = Arc::new(FrameScanTimeline::new(
            Box::new(FrameScanSource::<Header>(PhantomData)),
            reader.first_audio_frame_position(),
            reader.duration(),
            duration_source,
            reader.declared_audio_byte_count(),
        ));
        Self {
            stream: stream.clone(),
            reader,
            track,
            codec_configuration: Arc::from(codec_configuration),
            buffered_scan_thread: None,
            timeline,
            seek_scanning_cursor: Arc::new(Mutex::new(seek_scanning_cursor)),
            track_context_was_created: AtomicBool::new(false),
        }
    }

    fn start_buffered_scan_thread(&mut self) -> DecoderErrorOr<()> {
        let mut scan_cursor = self.stream.create_cursor();
        scan_cursor.set_is_blocking(false);

        let initial_state = DemuxerScanState {
            duration: self.reported_duration(),
            ..DemuxerScanState::default()
        };

        let timeline = self.timeline.clone();
        let timing = self.reader.timing();
        self.buffered_scan_thread = Some(DemuxerScanThread::start(
            self.stream.clone(),
            initial_state,
            Box::new(move |availability| {
                let byte_ranges = &availability.byte_ranges;
                let mut scan = BufferedRangesScan::default();
                if !byte_ranges.is_empty() {
                    scan = timeline.buffered_time_ranges(&mut *scan_cursor, byte_ranges, availability.expected_size);
                }
                if !timing.delay.is_zero() || timing.output_end.is_some() {
                    let mut presented = TimeRanges::new();
                    for range in &scan.time_ranges {
                        presented.add_range(
                            (range.start - timing.delay).max(Duration::zero()),
                            (range.end - timing.delay).min(timing.output_end.unwrap_or(Duration::max())),
                            Duration::zero(),
                        );
                    }
                    scan.time_ranges = presented;
                }
                DemuxerScanState::create_from_track_scans(
                    vec![scan],
                    timing.presented_duration(timeline.duration()),
                    availability.closing_bytes_are_available(),
                )
            }),
        )?);
        Ok(())
    }

    fn buffered_scan_thread(&self) -> &Arc<DemuxerScanThread> {
        self.buffered_scan_thread.as_ref().unwrap()
    }

    fn reported_duration(&self) -> Duration {
        // Like the timeline's, an estimated duration is unbounded until the size of the stream is known.
        if self.reader.duration_is_estimated() && self.stream.expected_size().is_none() {
            return Duration::max();
        }
        self.reader.timing().presented_duration(self.reader.duration())
    }
}

impl<Header> Drop for AudioFrameDemuxer<Header> {
    fn drop(&mut self) {
        if let Some(buffered_scan_thread) = &self.buffered_scan_thread {
            buffered_scan_thread.shutdown();
        }
    }
}

impl<Header: FrameHeader> Demuxer for AudioFrameDemuxer<Header> {
    fn create_context_for_track(&self, track: &Track) -> DecoderErrorOr<Box<dyn DemuxerTrackReader>> {
        assert!(*track == self.track);

        let mut cursor = self.stream.create_cursor();
        cursor.set_is_blocking(true);

        assert!(!self.track_context_was_created.swap(true, Ordering::SeqCst));
        let control = Arc::new(CursorTrackControl {
            cursor_control: cursor.control(),
        });
        Ok(Box::new(TrackContext::<Header> {
            stream: self.stream.clone(),
            codec_configuration: self.codec_configuration.clone(),
            timeline: self.timeline.clone(),
            seek_scanning_cursor: self.seek_scanning_cursor.clone(),
            timing: self.reader.timing(),
            status: TrackStatus {
                iterator: FrameIterator::new(cursor, self.reader.first_audio_frame_position(), Resynchronize::Yes),
                read_start_timestamp: Duration::zero(),
                ticks_read_since_start: 0,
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
        Header::DEMUXER_NAME.into()
    }

    fn total_duration(&self) -> DecoderErrorOr<Duration> {
        Ok(self.reported_duration())
    }

    fn scan_state(&self) -> Arc<DemuxerScanState> {
        self.buffered_scan_thread().main_thread_state()
    }

    fn set_scan_state_change_handler(&self, event_loop: EventLoopHandle, handler: Option<ScanStateChangeHandler>) {
        self.buffered_scan_thread().set_change_handler(event_loop, handler);
    }
}

struct TrackStatus<Header> {
    iterator: FrameIterator<Header, Box<dyn MediaStreamCursor>>,
    read_start_timestamp: Duration,
    ticks_read_since_start: u64,
    needs_codec_configuration: bool,
}

struct TrackContext<Header> {
    timing: AudioTiming,
    stream: Arc<dyn MediaStream>,
    codec_configuration: Arc<[u8]>,
    timeline: Arc<FrameScanTimeline>,
    seek_scanning_cursor: Arc<Mutex<Box<dyn MediaStreamCursor>>>,
    status: TrackStatus<Header>,
    control: Arc<CursorTrackControl>,
}

impl<Header: FrameHeader> DemuxerTrackReader for TrackContext<Header> {
    fn get_next_sample_for_track(&mut self) -> DecoderErrorOr<CodedFrame> {
        let status = &mut self.status;

        let frame = status.iterator.read_next_frame()?;
        let Some(frame) = frame else {
            return Err(DecoderError::with_description(
                DecoderErrorCategory::EndOfStream,
                "End of stream",
            ));
        };

        let sample_duration = SampleDuration {
            sample_count: u32::from(frame.header.sample_count()),
            sample_rate: frame.header.sample_rate(),
        };
        let duration = Duration::from_time_units(i64::from(frame.header.sample_count()), 1, frame.header.sample_rate());
        let timestamp = status.read_start_timestamp + duration_from_ticks(status.ticks_read_since_start);
        status.ticks_read_since_start = status
            .ticks_read_since_start
            .saturating_add(frame_duration_in_ticks(&sample_duration));

        // Even a decoder that needs no configuration needs one frame to be marked as the start of a decode
        // sequence.
        let mut codec_configuration = None;
        if status.needs_codec_configuration {
            status.needs_codec_configuration = false;
            codec_configuration = Some(try_copy_bytes(&self.codec_configuration)?);
        }

        let timestamp = timestamp - self.timing.delay;
        let mut coded_frame = CodedFrame::new(
            Header::CODEC_ID,
            timestamp,
            timestamp,
            duration,
            FrameFlags::Keyframe,
            frame.data,
            codec_configuration,
        );
        if let Some(end) = self.timing.output_end {
            coded_frame.constrain_output(Duration::zero()..end);
        }
        Ok(coded_frame)
    }

    fn seek_to_most_recent_keyframe(
        &mut self,
        timestamp: Duration,
        options: DemuxerSeekOptions,
    ) -> DecoderErrorOr<DemuxerSeekResult> {
        let status = &mut self.status;

        let timestamp = if timestamp > Duration::zero() {
            timestamp + (self.timing.delay - self.timing.seek_preroll)
        } else {
            Duration::zero()
        };
        let seeked = self.timeline.seek_to_timestamp(
            &mut **self.seek_scanning_cursor.lock().unwrap(),
            status.iterator.cursor(),
            &*self.stream,
            timestamp,
        )?;
        if has_flag(options, DemuxerSeekOptions::NeedCodecConfiguration) {
            status.needs_codec_configuration = true;
        }

        status
            .iterator
            .restart_at(seeked.byte_position as usize, Resynchronize::Yes);
        status.read_start_timestamp = seeked.timestamp;
        status.ticks_read_since_start = 0;
        Ok(DemuxerSeekResult::MovedPosition)
    }

    fn control(&self) -> Arc<dyn DemuxerTrackControl> {
        self.control.clone()
    }
}

#[cfg(test)]
mod tests;
