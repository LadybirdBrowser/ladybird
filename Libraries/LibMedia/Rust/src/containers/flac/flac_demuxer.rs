/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::reader::{Frame, FrameIterator, Reader, Resynchronize};
use crate::codec_id::CodecID;
use crate::codec_parameters::ParsedCodec;
use crate::codecs::flac;
use crate::coded_frame::CodedFrame;
use crate::container_id::{ContainerID, ContainerMediaType, ContainerMimeType};
use crate::containers::cached_byte_ranges::{self, CachedByteRange, CachedByteRanges, CachedRange, CachedRangeChange};
use crate::decoder_error::{DecoderErrorCategory, DecoderErrorOr};
use crate::decoder_try_alloc;
use crate::demuxer::{
    self, CursorTrackControl, Demuxer, DemuxerSeekOptions, DemuxerSeekResult, DemuxerTrackControl, DemuxerTrackReader,
    ScanStateChangeHandler,
};
use crate::demuxer_scan_state::DemuxerScanState;
use crate::demuxer_scan_thread::DemuxerScanThread;
use crate::frame_flags::FrameFlags;
use crate::media_stream::{Availability, MediaStream};
use crate::seek_mode::SeekMode;
use crate::time_ranges::{BufferedRangesScan, TimeRanges};
use crate::track::{self, AudioData, Track};
use crate::track_type::TrackType;
use ak::time::Duration;
use libaudio_rust::sample_specification::SampleSpecification;
use libcore_rust::event_loop_handle::EventLoopHandle;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

const MIB: usize = 1024 * 1024;

// Probing is capped so that a stream whose frames defy every estimate still gets walked to its target.
const MAXIMUM_SEEK_PROBE_COUNT: usize = 16;
// A scan looks for a frame within this distance of a range's ends, which bounds the work a range of junk costs on
// every change to the buffered data. Any frame of the format heads within it.
const SCAN_WINDOW_BYTE_COUNT: usize = 4 * MIB;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct SeekAnchor {
    byte: usize,
    sample: u64,
}

// Frame positions the scan has seen, so that a seek into buffered data probes close by and fetches nothing.
#[derive(Default)]
struct ScannedAnchors {
    anchors: Mutex<Vec<SeekAnchor>>,
}

struct ScannedByteRange {
    byte_range: CachedByteRange,

    first_frame: Option<SeekAnchor>,
    end: Option<SeekAnchor>,
}

impl CachedRange for ScannedByteRange {
    fn new(start: usize, end: usize) -> Self {
        Self {
            byte_range: CachedByteRange::new(start, end),
            first_frame: None,
            end: None,
        }
    }

    fn byte_range(&self) -> &CachedByteRange {
        &self.byte_range
    }

    fn byte_range_mut(&mut self) -> &mut CachedByteRange {
        &mut self.byte_range
    }
}

struct TrackStatus {
    iterator: FrameIterator,
    needs_codec_configuration: bool,
}

pub struct FLACDemuxer {
    stream: Arc<dyn MediaStream>,
    reader: Arc<Reader>,
    track: Track,
    buffered_scan_thread: Arc<DemuxerScanThread>,
    scanned_anchors: Arc<ScannedAnchors>,
    has_track_status: AtomicBool,
}

fn create_track(reader: &Reader) -> Track {
    let stream_info = reader.stream_info();
    let mut track = Track::new(
        TrackType::Audio,
        0,
        track::Kind::Main,
        Default::default(),
        Default::default(),
    );
    track.set_audio_data(AudioData {
        sample_specification: SampleSpecification::new(
            stream_info.sample_rate,
            flac::channel_map(stream_info.channel_count),
        ),
    });
    track.set_parsed_codec(ParsedCodec::new(CodecID::FLAC));
    track
}

impl FLACDemuxer {
    pub fn supports_container_mime_type(mime_type: ContainerMimeType) -> bool {
        mime_type.container_id == ContainerID::FLAC && mime_type.media_type == ContainerMediaType::Audio
    }

    pub fn supports_codec_in_container(container_id: ContainerID, codec_id: CodecID) -> bool {
        container_id == ContainerID::FLAC && codec_id == CodecID::FLAC
    }

    pub fn from_stream(stream: &Arc<dyn MediaStream>) -> DecoderErrorOr<Arc<dyn Demuxer>> {
        let reader = Reader::from_stream(&mut *stream.create_cursor())?;
        let track = create_track(&reader);
        Ok(Arc::new(FLACDemuxer::new(stream, reader, track)))
    }

    fn new(stream: &Arc<dyn MediaStream>, reader: Reader, track: Track) -> Self {
        let reader = Arc::new(reader);
        let scanned_anchors = Arc::new(ScannedAnchors::default());
        let buffered_scan_thread = start_buffered_scan_thread(stream, &reader, &scanned_anchors);
        Self {
            stream: stream.clone(),
            reader,
            track,
            buffered_scan_thread,
            scanned_anchors,
            has_track_status: AtomicBool::new(false),
        }
    }
}

impl Drop for FLACDemuxer {
    fn drop(&mut self) {
        self.buffered_scan_thread.shutdown();
    }
}

fn start_buffered_scan_thread(
    stream: &Arc<dyn MediaStream>,
    reader: &Arc<Reader>,
    scanned_anchors: &Arc<ScannedAnchors>,
) -> Arc<DemuxerScanThread> {
    let mut scan_cursor = stream.create_cursor();
    scan_cursor.set_is_blocking(false);

    let initial_state = DemuxerScanState {
        duration: reader.duration(),
        ..Default::default()
    };

    let reader = reader.clone();
    let mut scanner = FrameIterator::new(
        scan_cursor,
        *reader.frame_sync(),
        reader.first_frame_position(),
        Resynchronize::Yes,
    );
    let mut scanned_ranges = CachedByteRanges::<ScannedByteRange>::new();
    let scanned_anchors = scanned_anchors.clone();
    DemuxerScanThread::start(
        stream.clone(),
        initial_state,
        Box::new(move |availability: &Availability| {
            let stream_info = reader.stream_info();
            scanned_ranges.update(&availability.byte_ranges, |range, change| {
                let scan_start = range.byte_range.byte_start.max(reader.first_frame_position());
                let reaches_stream_end = availability
                    .expected_size
                    .is_some_and(|expected_size| range.byte_range.byte_end as u64 >= expected_size);
                if cached_byte_ranges::has_flag(change, CachedRangeChange::Start) || range.first_frame.is_none() {
                    range.first_frame = None;
                    scanner.set_position(scan_start);
                    let resynced = scanner.resync_forward(
                        range
                            .byte_range
                            .byte_end
                            .min(scan_start.wrapping_add(SCAN_WINDOW_BYTE_COUNT)),
                    );
                    if let Ok(true) = resynced
                        && let Ok(frame) = scanner.read_next_frame()
                    {
                        range.first_frame = Some(SeekAnchor {
                            byte: frame.header.position,
                            sample: frame.header.sample_number,
                        });
                    }
                }
                if cached_byte_ranges::has_flag(change, CachedRangeChange::End) || range.end.is_none() {
                    range.end = None;
                    let search_start = scan_start.max(if range.byte_range.byte_end > SCAN_WINDOW_BYTE_COUNT {
                        range.byte_range.byte_end.wrapping_sub(SCAN_WINDOW_BYTE_COUNT)
                    } else {
                        0
                    });
                    // The last frame of a range is complete only when the stream ends with it.
                    if let Some(header) = scanner.find_last_header_before(range.byte_range.byte_end, search_start) {
                        if reaches_stream_end {
                            range.end = Some(SeekAnchor {
                                byte: range.byte_range.byte_end,
                                sample: header.sample_number.wrapping_add(u64::from(header.block_size)),
                            });
                        } else {
                            range.end = Some(SeekAnchor {
                                byte: header.position,
                                sample: header.sample_number,
                            });
                        }
                    }
                    // A sample past the stream's last is a false sync code.
                    if stream_info.total_sample_count != 0
                        && range.end.is_some_and(|end| end.sample > stream_info.total_sample_count)
                    {
                        range.end = None;
                    }
                }
            });

            let time_of = |sample: u64| {
                Duration::from_time_units(ak::math::clamp_to::<i64, _>(sample), 1, stream_info.sample_rate)
            };
            let mut scan = BufferedRangesScan {
                time_ranges: TimeRanges::new(),
                last_byte_range_has_samples: false,
                track_identifier: 0,
            };
            let mut anchors = Vec::new();
            for range in scanned_ranges.ranges() {
                let has_samples = match (range.first_frame, range.end) {
                    (Some(first_frame), Some(end)) => first_frame.sample < end.sample,
                    _ => false,
                };
                scan.last_byte_range_has_samples = has_samples;
                if !has_samples {
                    continue;
                }
                let first_frame = range.first_frame.unwrap();
                let end = range.end.unwrap();
                scan.time_ranges
                    .add_range(time_of(first_frame.sample), time_of(end.sample), Duration::zero());
                anchors.push(first_frame);
                anchors.push(end);
            }
            *scanned_anchors.anchors.lock().unwrap() = anchors;
            DemuxerScanState::create_from_track_scans(
                vec![scan],
                reader.duration(),
                availability.closing_bytes_are_available(),
            )
        }),
    )
}

struct FLACTrackReader {
    stream: Arc<dyn MediaStream>,
    reader: Arc<Reader>,
    scanned_anchors: Arc<ScannedAnchors>,
    status: TrackStatus,
    control: Arc<CursorTrackControl>,
}

impl Demuxer for FLACDemuxer {
    fn create_context_for_track(&self, track: &Track) -> DecoderErrorOr<Box<dyn DemuxerTrackReader>> {
        assert!(*track == self.track);

        let mut cursor = self.stream.create_cursor();
        cursor.set_is_blocking(true);
        let control = Arc::new(CursorTrackControl {
            cursor_control: cursor.control(),
        });

        assert!(!self.has_track_status.swap(true, Ordering::Relaxed));
        Ok(Box::new(FLACTrackReader {
            stream: self.stream.clone(),
            reader: self.reader.clone(),
            scanned_anchors: self.scanned_anchors.clone(),
            status: TrackStatus {
                iterator: FrameIterator::new(
                    cursor,
                    *self.reader.frame_sync(),
                    self.reader.first_frame_position(),
                    Resynchronize::Yes,
                ),
                needs_codec_configuration: true,
            },
            control,
        }))
    }

    fn get_tracks_for_type(&self, r#type: TrackType) -> DecoderErrorOr<Vec<Track>> {
        let mut tracks = Vec::new();
        if r#type == TrackType::Audio {
            tracks.push(self.track.clone());
        }
        Ok(tracks)
    }

    fn get_preferred_track_for_type(&self, r#type: TrackType) -> DecoderErrorOr<Option<Track>> {
        if r#type != TrackType::Audio {
            return Ok(None);
        }
        Ok(Some(self.track.clone()))
    }

    fn name(&self) -> String {
        "FLAC Demuxer".into()
    }

    fn select_fast_seek_target_for_track(&self, _track: &Track, target: Duration, _mode: SeekMode) -> Duration {
        target
    }

    fn total_duration(&self) -> DecoderErrorOr<Duration> {
        Ok(self.reader.duration())
    }

    fn duration_of_track(&self, _track: &Track) -> DecoderErrorOr<Duration> {
        self.total_duration()
    }

    fn scan_state(&self) -> Arc<DemuxerScanState> {
        self.buffered_scan_thread.main_thread_state()
    }

    fn set_scan_state_change_handler(&self, event_loop: EventLoopHandle, handler: Option<ScanStateChangeHandler>) {
        self.buffered_scan_thread.set_change_handler(
            event_loop,
            Some(Box::new(move || {
                if let Some(handler) = &handler {
                    handler(&TimeRanges::new());
                }
            })),
        );
    }
}

fn read_frame_at_or_after(iterator: &mut FrameIterator, position: usize) -> DecoderErrorOr<Option<Frame>> {
    let mut probe = iterator.copy();
    probe.set_position(position);
    if !probe.resync_forward(usize::MAX)? {
        return Ok(None);
    }
    let frame = probe.read_next_frame();
    match frame {
        Err(error) => {
            if error.category() == DecoderErrorCategory::EndOfStream {
                return Ok(None);
            }
            Err(error)
        }
        Ok(frame) => Ok(Some(frame)),
    }
}

fn find_frame_position_for_sample(
    stream: &dyn MediaStream,
    reader: &Reader,
    scanned_anchors: &ScannedAnchors,
    iterator: &mut FrameIterator,
    target_sample: u64,
) -> DecoderErrorOr<usize> {
    let stream_info = reader.stream_info();
    let stream_size = stream.expected_size();

    // The anchors are the frames known to lie closest to the target on either side.
    let mut low = SeekAnchor {
        byte: reader.first_frame_position(),
        sample: 0,
    };
    let mut high: Option<SeekAnchor> = None;
    {
        let mut consider = |anchor: SeekAnchor| {
            if let Some(stream_size) = stream_size
                && anchor.byte as u64 > stream_size
            {
                return;
            }
            if anchor.sample <= target_sample {
                if anchor.sample >= low.sample {
                    low = anchor;
                }
            } else if high.is_none_or(|high| anchor.sample < high.sample) {
                high = Some(anchor);
            }
        };
        if let Some(stream_size) = stream_size
            && stream_info.total_sample_count != 0
        {
            consider(SeekAnchor {
                byte: stream_size as usize,
                sample: stream_info.total_sample_count,
            });
        }
        for point in reader.seek_points() {
            let byte = usize::try_from(point.byte_offset)
                .ok()
                .and_then(|byte_offset| reader.first_frame_position().checked_add(byte_offset));
            if let Some(byte) = byte {
                consider(SeekAnchor {
                    byte,
                    sample: point.sample_number,
                });
            }
        }
        {
            let anchors = scanned_anchors.anchors.lock().unwrap();
            for anchor in anchors.iter() {
                consider(*anchor);
            }
        }
    }
    if high.is_some_and(|high| high.byte <= low.byte) {
        high = None;
    }

    let mut underestimate_target_by = u64::from(stream_info.sample_rate / 2);
    let mut overshot_frame: Option<Frame> = None;
    for _ in 0..MAXIMUM_SEEK_PROBE_COUNT {
        if target_sample.wrapping_sub(low.sample) <= underestimate_target_by {
            break;
        }
        if high.is_some_and(|high| high.byte <= low.byte.wrapping_add(1)) {
            break;
        }
        let aim = target_sample.wrapping_sub(underestimate_target_by);
        let mut guess: usize;
        if let Some(overshot_frame) = &overshot_frame {
            // If we overshot the target, jump back based on the found frame's bitrate.
            let header = &overshot_frame.header;
            let bytes_per_sample = overshot_frame.data.len() as f64 / f64::from(header.block_size);
            let step_back = (header.sample_number.wrapping_sub(aim) as f64 * bytes_per_sample) as usize;
            guess = if header.position > step_back {
                header.position.wrapping_sub(step_back)
            } else {
                0
            };
        } else if let Some(high) = high
            && high.sample > low.sample
        {
            let sample_fraction = aim.wrapping_sub(low.sample) as f64 / high.sample.wrapping_sub(low.sample) as f64;
            guess = low
                .byte
                .wrapping_add((high.byte.wrapping_sub(low.byte) as f64 * sample_fraction) as usize);
        } else {
            break;
        }
        let guess_maximum = match high {
            Some(high) => high.byte.wrapping_sub(1),
            None => usize::MAX,
        };
        guess = guess.clamp(low.byte.wrapping_add(1), guess_maximum);

        let frame = read_frame_at_or_after(iterator, guess)?;
        let Some(frame) = frame else {
            break;
        };

        let header = frame.header;
        if header.sample_number <= target_sample
            && target_sample < header.sample_number.wrapping_add(u64::from(header.block_size))
        {
            return Ok(header.position);
        }
        if header.sample_number < target_sample {
            low = SeekAnchor {
                byte: frame.end_position(),
                sample: header.sample_number.wrapping_add(u64::from(header.block_size)),
            };
            overshot_frame = None;
        } else {
            high = Some(SeekAnchor {
                byte: header.position,
                sample: header.sample_number,
            });
            overshot_frame = Some(frame);
            underestimate_target_by = underestimate_target_by.wrapping_mul(2);
        }
    }

    let mut walker = iterator.copy();
    walker.set_position(low.byte);
    loop {
        let frame = walker.read_next_frame();
        let frame = match frame {
            Err(error) => {
                if error.category() == DecoderErrorCategory::EndOfStream {
                    return Ok(walker.position());
                }
                return Err(error);
            }
            Ok(frame) => frame,
        };
        if frame
            .header
            .sample_number
            .wrapping_add(u64::from(frame.header.block_size))
            > target_sample
        {
            return Ok(frame.header.position);
        }
    }
}

impl DemuxerTrackReader for FLACTrackReader {
    fn get_next_sample_for_track(&mut self) -> DecoderErrorOr<CodedFrame> {
        let status = &mut self.status;
        let sample_rate = self.reader.stream_info().sample_rate;

        let frame = status.iterator.read_next_frame()?;

        let mut codec_configuration: Option<Box<[u8]>> = None;
        if status.needs_codec_configuration {
            status.needs_codec_configuration = false;
            let codec_initialization_data = self.reader.codec_initialization_data();
            let mut configuration = Vec::new();
            decoder_try_alloc!(configuration.try_reserve_exact(codec_initialization_data.len()));
            configuration.extend_from_slice(codec_initialization_data);
            codec_configuration = Some(configuration.into_boxed_slice());
        }

        let timestamp =
            Duration::from_time_units(ak::math::clamp_to::<i64, _>(frame.header.sample_number), 1, sample_rate);
        let duration = Duration::from_time_units(i64::from(frame.header.block_size), 1, sample_rate);
        Ok(CodedFrame::new(
            CodecID::FLAC,
            timestamp,
            timestamp,
            duration,
            FrameFlags::Keyframe,
            frame.data,
            codec_configuration,
        ))
    }

    fn seek_to_most_recent_keyframe(
        &mut self,
        timestamp: Duration,
        options: DemuxerSeekOptions,
    ) -> DecoderErrorOr<DemuxerSeekResult> {
        let status = &mut self.status;

        if demuxer::has_flag(options, DemuxerSeekOptions::NeedCodecConfiguration) {
            status.needs_codec_configuration = true;
        }

        let target_sample = 0i64.max(timestamp.to_time_units(1, self.reader.stream_info().sample_rate)) as u64;
        let position = find_frame_position_for_sample(
            &*self.stream,
            &self.reader,
            &self.scanned_anchors,
            &mut status.iterator,
            target_sample,
        )?;
        status.iterator.set_position(position);
        Ok(DemuxerSeekResult::MovedPosition)
    }

    fn control(&self) -> Arc<dyn DemuxerTrackControl> {
        self.control.clone()
    }
}

#[cfg(test)]
mod tests;
