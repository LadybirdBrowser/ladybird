/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::decoders::raw_yuv::RawYUVFormat;
use crate::live_playback_delay::LivePlaybackDelay;
use ak::time::{Duration, MonotonicTime};
use libaudio_rust::sample_specification::SampleSpecification;
use libcore_rust::event_loop_handle::EventLoopHandle;
use libipc_rust::wire::Utf16String;
use libmedia_rust::codec_id::{CodecID, track_type_from_codec_id};
use libmedia_rust::codec_parameters::{ParsedCodec, parsed_codec_of_annex_b_frame};
use libmedia_rust::codecs::stream_format_tracker::StreamFormatTracker;
use libmedia_rust::coded_frame::CodedFrame;
use libmedia_rust::decoder_error::{DecoderError, DecoderErrorCategory, DecoderErrorOr};
use libmedia_rust::demuxer;
use libmedia_rust::demuxer::{
    Demuxer, DemuxerSeekOptions, DemuxerSeekResult, DemuxerTrackControl, DemuxerTrackReader, ScanStateChangeHandler,
};
use libmedia_rust::demuxer_scan_state::DemuxerScanState;
use libmedia_rust::frame_flags::{FrameFlags, has_flag};
use libmedia_rust::gfx::IntSize;
use libmedia_rust::media_stream::{ReadBlocked, ReadBlockedChangeHandler};
use libmedia_rust::media_time::{MediaTimeReader, TimeState};
use libmedia_rust::seek_mode::SeekMode;
use libmedia_rust::time_ranges::{TimeRanges, TrackBufferedRanges};
use libmedia_rust::track::{AudioData, Kind, Track, VideoData};
use libmedia_rust::track_type::TrackType;
use libmedia_rust::video_frame_pool::VideoFrameStorage;
use std::cmp::{max, min};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Weak};

const AUDIO_BLOCK_DURATION: Duration = Duration::from_milliseconds(10);
const DEFAULT_VIDEO_FRAME_DURATION: Duration = Duration::from_milliseconds(33);
const MAXIMUM_VIDEO_FRAME_DURATION: Duration = Duration::from_milliseconds(200);

pub type KeyframeNeededHandler = Box<dyn Fn() + Send + Sync>;

// Where the clock was at a monotonic time, taken from the clock after a seek and kept once the clock has started
// advancing. Media is placed on the playback's timeline from it.
#[derive(Clone, Copy)]
struct ClockAnchor {
    monotonic_time: MonotonicTime,
    time: Duration,
    is_advancing: bool,
}

struct PendingAudio {
    captured_at: MonotonicTime,
    samples: Arc<[f32]>,
    frames_taken: usize,
}

#[derive(Clone)]
struct PendingVideoFrame {
    codec_id: CodecID,
    flags: FrameFlags,
    captured_at: MonotonicTime,
    duration: Duration,
    data: Box<[u8]>,
    // What the frame is decoded with, if its codec needs a configuration.
    codec_configuration: Option<Arc<[u8]>>,
    // A raw picture, which is in a frame's storage instead of the data.
    picture_storage: Option<Arc<VideoFrameStorage>>,
}

#[derive(Default)]
struct VideoFrameQueue {
    frames: VecDeque<PendingVideoFrame>,
    read_count: usize,
    read_byte_count: usize,
}

impl VideoFrameQueue {
    fn iter(&self) -> impl Iterator<Item = &PendingVideoFrame> {
        self.frames.iter()
    }

    fn is_empty(&self) -> bool {
        self.frames.is_empty()
    }

    fn read_count(&self) -> usize {
        self.read_count
    }

    fn read_byte_count(&self) -> usize {
        self.read_byte_count
    }

    fn unread_count(&self) -> usize {
        self.frames.len().wrapping_sub(self.read_count)
    }

    fn push_back(&mut self, frame: PendingVideoFrame) {
        self.frames.push_back(frame);
    }

    fn next_unread(&mut self) -> Option<PendingVideoFrame> {
        // A raw picture holds a slot of its source's pool, and needs no decoder to start over from.
        if self.frames.get(self.read_count)?.picture_storage.is_some() {
            return self.frames.remove(self.read_count);
        }
        let frame = self.frames.get(self.read_count)?.clone();
        self.read_count = self.read_count.wrapping_add(1);
        self.read_byte_count = self.read_byte_count.wrapping_add(frame.data.len());
        Some(frame)
    }

    fn clear(&mut self) {
        *self = Self::default();
    }

    fn forget_read(&mut self) {
        self.drop_before(self.read_count);
    }

    fn mark_all_unread(&mut self) {
        self.read_count = 0;
        self.read_byte_count = 0;
    }

    fn drop_before(&mut self, index: usize) {
        for frame in self.frames.drain(..index).take(self.read_count) {
            self.read_byte_count = self.read_byte_count.wrapping_sub(frame.data.len());
        }
        self.read_count = self.read_count.saturating_sub(index);
    }

    // A read picture stays held by the reader, so only an unread one is let go of.
    fn remove_first_unread_picture(&mut self) -> bool {
        let Some(index) = self
            .frames
            .range(self.read_count..)
            .position(|frame| frame.picture_storage.is_some())
        else {
            return false;
        };
        self.frames.remove(self.read_count.wrapping_add(index));
        true
    }
}

struct State {
    track: Track,
    ended: bool,
    needs_codec_configuration: bool,
    time_reader: Option<MediaTimeReader>,
    playback_delay: Arc<LivePlaybackDelay>,
    read_blocked_change_handler: Option<ReadBlockedChangeHandler>,
    read_is_blocked: bool,

    clock_anchor: Option<ClockAnchor>,

    pending_audio: VecDeque<PendingAudio>,
    // Where the audio read last ended, so that the next audio follows on from it.
    next_audio_frame_index: Option<i64>,

    // Kept from the keyframe of the frames read, for a reader that starts over.
    video_frames: VideoFrameQueue,
    live_pictures: Vec<Weak<VideoFrameStorage>>,
    waiting_for_keyframe: bool,
    // Like a file's headers, a video track's first keyframe tells what the track holds, and the track isn't reported
    // until one has arrived or the track has ended.
    video_track_is_known: bool,
    keyframe_request_is_pending: bool,
    last_keyframe_request_time: Option<MonotonicTime>,
    reader_requested_keyframe: bool,
    // Whether so much video has gone unread that it was let go of, and nothing has read any since.
    video_is_going_unread: bool,
    enabled: bool,
    // The size of the pictures that the latest keyframe started, and of the black frame shown while disabled.
    video_size: Option<IntSize>,
    black_frame_size: Option<IntSize>,
    reader_depends_on_earlier_frames: bool,
    last_video_captured_at: Option<MonotonicTime>,
    // When the end of the media given so far was captured.
    given_media_captured_until: Option<MonotonicTime>,
    video_format_tracker: Option<Box<StreamFormatTracker>>,
    video_codec_configuration: Option<Arc<[u8]>>,
    raw_picture_configuration: Option<(RawYUVFormat, Arc<[u8]>)>,
    // The decoder is configured anew when a frame needs a different codec or configuration from the one read before.
    last_read_codec_id: Option<CodecID>,
    last_read_codec_configuration: Option<Arc<[u8]>>,
    last_video_timestamp: Option<Duration>,
}

fn is_same_codec_configuration(a: Option<&Arc<[u8]>>, b: Option<&Arc<[u8]>>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => Arc::ptr_eq(a, b),
        (None, None) => true,
        _ => false,
    }
}

// A live track, whose media plays a fixed delay after it was captured, on the clock of the playback reading it. Only
// what can still be shown is held: the media from the live position on, and for video, from the keyframe before it.
// Video is handed out as a container would, with a configuration record, and H.264 and H.265 are taken in the byte
// stream format of Annex B, as WebRTC carries them, and handed out with length-prefixed NAL units.
pub struct LiveDemuxer {
    weak_self: Weak<LiveDemuxer>,
    track_type: TrackType,
    audio_data: Option<AudioData>,
    event_loop: EventLoopHandle,

    mutex: Mutex<State>,
    data_changed: Condvar,
    aborted: AtomicBool,

    // Called on the thread that created the demuxer, when the frames to come can't be decoded without a keyframe.
    on_keyframe_needed: Mutex<Option<Arc<KeyframeNeededHandler>>>,

    // Only touched on the thread that created the demuxer.
    scan_state: Mutex<Arc<DemuxerScanState>>,
    scan_state_change_handler: Mutex<Option<Arc<ScanStateChangeHandler>>>,
}

impl LiveDemuxer {
    // Audio is placed right after the audio before it when its time is this close to following on from it.
    pub const AUDIO_CONTIGUITY_TOLERANCE: Duration = Duration::from_milliseconds(10);
    // Video that isn't being read piles up to this many frames, after which a new keyframe is needed. It is asked for
    // once something reads the video, since a keyframe costs its sender, such as a remote peer, a lot of bandwidth.
    pub const MAXIMUM_QUEUED_VIDEO_FRAMES: usize = 120;
    // A playback holds a picture from when it arrives until it is shown, LivePlaybackDelay::MINIMUM later unless its
    // audio is late, which is 9 pictures at 60 a second, and a few more after they are shown. A playback that holds
    // this many takes no more, so that one that is paused leaves room for the others.
    const MAXIMUM_LIVE_PICTURES: usize = 16;
    // Video that was read is kept up to these limits, past which a reader that starts over needs a new keyframe.
    pub const MAXIMUM_KEPT_READ_VIDEO_FRAMES: usize = Self::MAXIMUM_QUEUED_VIDEO_FRAMES;
    pub const MAXIMUM_KEPT_READ_VIDEO_BYTES: usize = 8 * 1024 * 1024;
    // While a keyframe is awaited, it is asked for again at most this often.
    pub const KEYFRAME_REQUEST_INTERVAL: Duration = Duration::from_milliseconds(500);

    // Audio is interleaved 32-bit float PCM in the given specification.
    pub fn create_for_audio(
        event_loop: EventLoopHandle,
        track_identifier: u64,
        sample_specification: SampleSpecification,
        label: Utf16String,
    ) -> Arc<LiveDemuxer> {
        assert!(sample_specification.is_valid());
        let mut track = Track::new(
            TrackType::Audio,
            track_identifier as usize,
            Kind::Main,
            label,
            Utf16String::default(),
        );
        track.set_audio_data(AudioData { sample_specification });
        track.set_parsed_codec(ParsedCodec::new(CodecID::F32LE));
        Self::new(event_loop, track)
    }

    pub fn create_for_video(
        event_loop: EventLoopHandle,
        track_identifier: u64,
        label: Utf16String,
    ) -> Arc<LiveDemuxer> {
        let track = Track::new(
            TrackType::Video,
            track_identifier as usize,
            Kind::Main,
            label,
            Utf16String::default(),
        );
        Self::new(event_loop, track)
    }

    fn new(event_loop: EventLoopHandle, track: Track) -> Arc<LiveDemuxer> {
        // A live track's duration is unknown until it ends. Nothing of it is buffered, as only its present is played.
        let mut scan_state = DemuxerScanState {
            duration: Duration::max(),
            ..DemuxerScanState::default()
        };
        scan_state.track_buffered_ranges.push(TrackBufferedRanges {
            track_identifier: track.identifier() as u64,
            time_ranges: TimeRanges::default(),
            reached_end_of_stream: false,
        });

        let track_type = track.r#type();
        let audio_data = if track_type == TrackType::Audio {
            Some(*track.audio_data())
        } else {
            None
        };
        Arc::new_cyclic(|weak_self| LiveDemuxer {
            weak_self: weak_self.clone(),
            track_type,
            audio_data,
            event_loop,
            mutex: Mutex::new(State {
                track,
                ended: false,
                needs_codec_configuration: true,
                time_reader: None,
                playback_delay: Arc::default(),
                read_blocked_change_handler: None,
                read_is_blocked: false,
                clock_anchor: None,
                pending_audio: VecDeque::new(),
                next_audio_frame_index: None,
                video_frames: VideoFrameQueue::default(),
                live_pictures: Vec::new(),
                waiting_for_keyframe: true,
                video_track_is_known: false,
                keyframe_request_is_pending: false,
                last_keyframe_request_time: None,
                reader_requested_keyframe: false,
                video_is_going_unread: false,
                enabled: true,
                video_size: None,
                black_frame_size: None,
                reader_depends_on_earlier_frames: false,
                last_video_captured_at: None,
                given_media_captured_until: None,
                video_format_tracker: None,
                video_codec_configuration: None,
                raw_picture_configuration: None,
                last_read_codec_id: None,
                last_read_codec_configuration: None,
                last_video_timestamp: None,
            }),
            data_changed: Condvar::new(),
            aborted: AtomicBool::new(false),
            on_keyframe_needed: Mutex::new(None),
            scan_state: Mutex::new(Arc::new(scan_state)),
            scan_state_change_handler: Mutex::new(None),
        })
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.mutex.lock().unwrap()
    }

    pub(crate) fn audio_data(&self) -> &AudioData {
        self.audio_data.as_ref().unwrap()
    }

    pub fn track(&self) -> Track {
        self.lock().track.clone()
    }

    pub fn track_type(&self) -> TrackType {
        self.track_type
    }

    pub fn set_on_keyframe_needed(&self, handler: Option<KeyframeNeededHandler>) {
        *self.on_keyframe_needed.lock().unwrap() = handler.map(Arc::new);
    }

    // The clock of the playback reading this track, and the delay that all of its tracks play with.
    pub fn set_playback_timing(&self, time_reader: MediaTimeReader, playback_delay: Arc<LivePlaybackDelay>) {
        let mut state = self.lock();
        state.time_reader = Some(time_reader);
        state.playback_delay = playback_delay;
        state.clock_anchor = None;
        self.data_changed.notify_all();
    }

    fn timestamp_of_while_locked(state: &mut State, captured_at: MonotonicTime) -> Duration {
        // The anchor is taken again until the clock is seen advancing, since a stopped clock says nothing of where it
        // will be when it starts.
        if state.clock_anchor.is_none_or(|anchor| !anchor.is_advancing) {
            let now = MonotonicTime::now();
            let time_state = match &state.time_reader {
                Some(time_reader) => time_reader.time_state(now),
                None => TimeState {
                    time: Duration::zero(),
                    is_advancing: false,
                },
            };
            state.clock_anchor = Some(ClockAnchor {
                monotonic_time: now,
                time: time_state.time,
                is_advancing: time_state.is_advancing,
            });
        }
        let clock_anchor = state.clock_anchor.unwrap();
        let timestamp =
            clock_anchor.time + (captured_at - clock_anchor.monotonic_time) + state.playback_delay.current();
        max(timestamp, Duration::zero())
    }

    fn frame_index_at(&self, time: Duration) -> i64 {
        time.to_time_units(1, self.audio_data().sample_specification.sample_rate())
    }

    fn time_at_frame_index(&self, frame_index: i64) -> Duration {
        Duration::from_time_units(frame_index, 1, self.audio_data().sample_specification.sample_rate())
    }

    fn live_position(state: &State) -> MonotonicTime {
        MonotonicTime::now() - state.playback_delay.current()
    }

    // Media is held only twice as far past the live position as media captured now is, so that a source whose capture
    // times run ahead can't make the demuxer hold media that would only play much later.
    fn is_too_far_past_the_live_position(state: &State, captured_at: MonotonicTime) -> bool {
        captured_at > MonotonicTime::now() + state.playback_delay.current()
    }

    fn drop_media_before_the_live_position_while_locked(&self, state: &mut State) {
        // What was captured before the live position can no longer be shown, except to decode the frames after it. So
        // everything before the last keyframe captured by then is let go of. For audio, every block is a keyframe.
        let live_position = Self::live_position(state);
        if self.track_type == TrackType::Audio {
            while state.pending_audio.len() >= 2 && state.pending_audio[1].captured_at <= live_position {
                state.pending_audio.pop_front();
            }
            return;
        }

        let mut last_keyframe_index: Option<usize> = None;
        for (i, frame) in state.video_frames.iter().enumerate() {
            if frame.captured_at > live_position {
                break;
            }
            if has_flag(frame.flags, FrameFlags::Keyframe) {
                last_keyframe_index = Some(i);
            }
        }
        if let Some(last_keyframe_index) = last_keyframe_index
            && last_keyframe_index > 0
        {
            state.video_frames.drop_before(last_keyframe_index);
        }
    }

    fn set_read_is_blocked_while_locked(state: &mut State, blocked: bool) {
        if state.read_is_blocked == blocked {
            return;
        }
        state.read_is_blocked = blocked;
        if let Some(handler) = &mut state.read_blocked_change_handler {
            handler(if blocked { ReadBlocked::Yes } else { ReadBlocked::No });
        }
    }

    // Takes whole frames of native-endian 32-bit float samples, the first of which was captured at the given time.
    #[cfg(test)]
    pub fn push_audio(&self, interleaved_samples: &[u8], captured_at: MonotonicTime) {
        let channels = usize::from(self.audio_data().sample_specification.channel_count());
        if !interleaved_samples
            .len()
            .is_multiple_of(channels.wrapping_mul(size_of::<f32>()))
        {
            return;
        }
        let samples = interleaved_samples
            .as_chunks::<{ size_of::<f32>() }>()
            .0
            .iter()
            .map(|bytes| f32::from_ne_bytes(*bytes))
            .collect();
        self.push_audio_samples(samples, captured_at);
    }

    pub(crate) fn push_audio_samples(&self, samples: Arc<[f32]>, captured_at: MonotonicTime) {
        let channel_count = usize::from(self.audio_data().sample_specification.channel_count());
        let frame_count = samples.len().checked_div(channel_count).unwrap();
        if frame_count == 0 {
            return;
        }

        let mut state = self.lock();
        if state.ended || Self::is_too_far_past_the_live_position(&state, captured_at) {
            return;
        }

        state
            .playback_delay
            .note_arrival_of_audio(captured_at, MonotonicTime::now());
        state.given_media_captured_until = Some(
            captured_at
                + Duration::from_time_units(
                    frame_count as i64,
                    1,
                    self.audio_data().sample_specification.sample_rate(),
                ),
        );
        let pending = PendingAudio {
            captured_at,
            samples,
            frames_taken: 0,
        };
        // Capture times alone do not bound the queue if the renderer repeats a timestamp.
        if state.pending_audio.len() >= 512 {
            state.pending_audio.pop_front();
        }
        state.pending_audio.push_back(pending);
        self.drop_media_before_the_live_position_while_locked(&mut state);
        Self::set_read_is_blocked_while_locked(&mut state, false);
        self.data_changed.notify_all();
    }

    fn request_keyframe_again_while_locked(&self, state: &mut State) {
        if state.video_is_going_unread {
            return;
        }
        // Each frame that arrives while a keyframe is awaited asks again, in case the request went nowhere, so these
        // are spaced out.
        if let Some(last_keyframe_request_time) = state.last_keyframe_request_time
            && MonotonicTime::now() - last_keyframe_request_time < Self::KEYFRAME_REQUEST_INTERVAL
        {
            return;
        }
        self.request_keyframe_while_locked(state);
    }

    fn request_keyframe_while_locked(&self, state: &mut State) {
        if state.keyframe_request_is_pending {
            return;
        }
        let Some(this) = self.weak_self.upgrade() else {
            return;
        };
        state.keyframe_request_is_pending = true;
        state.last_keyframe_request_time = Some(MonotonicTime::now());
        self.event_loop.deferred_invoke(move || {
            {
                let mut state = this.lock();
                state.keyframe_request_is_pending = false;
                let reader_requested_keyframe = std::mem::take(&mut state.reader_requested_keyframe);
                if !state.waiting_for_keyframe && !reader_requested_keyframe {
                    return;
                }
            }
            let on_keyframe_needed = this.on_keyframe_needed.lock().unwrap().clone();
            if let Some(on_keyframe_needed) = on_keyframe_needed {
                on_keyframe_needed();
            }
        });
    }

    pub fn push_video_frame(&self, codec_id: CodecID, flags: FrameFlags, captured_at: MonotonicTime, data: Box<[u8]>) {
        assert!(self.track_type == TrackType::Video);
        assert!(track_type_from_codec_id(codec_id) == TrackType::Video);
        let mut state = self.lock();
        if state.ended {
            return;
        }
        if Self::is_too_far_past_the_live_position(&state, captured_at) {
            // The frames after this one can't be decoded without it.
            state.waiting_for_keyframe = true;
            self.request_keyframe_again_while_locked(&mut state);
            return;
        }

        Self::follow_video_format_while_locked(&mut state, codec_id, &data);
        let codec_configuration = state.video_codec_configuration.clone();
        if !state.video_track_is_known {
            let codec = *state.video_format_tracker.as_ref().unwrap().parsed_codec();
            state.track.set_parsed_codec(codec);
        }

        let is_keyframe = has_flag(flags, FrameFlags::Keyframe);
        let mut keyframe_size: Option<IntSize> = None;
        if is_keyframe {
            keyframe_size = state.video_format_tracker.as_ref().unwrap().picture_size();
        }

        if !state.enabled {
            // A disabled track shows black, at the size that its keyframes say its pictures are.
            if let Some(size) = keyframe_size {
                Self::note_video_size_while_locked(&mut state, size);
                if keyframe_size != state.black_frame_size {
                    self.queue_black_frame_while_locked(&mut state, captured_at);
                }
            }
            return;
        }

        if state.waiting_for_keyframe {
            // Decoding starts from a keyframe whose headers have said what the decoder needs to know, such as the
            // parameter sets that it refers to. An H.264 or H.265 decoder is chosen by the SPS in the keyframe itself.
            let mut keyframe_describes_format = codec_configuration.is_some();
            if matches!(codec_id, CodecID::H264 | CodecID::H265) {
                keyframe_describes_format =
                    keyframe_size.is_some() && parsed_codec_of_annex_b_frame(codec_id, &data).is_some();
            }
            if !is_keyframe || !keyframe_describes_format {
                self.request_keyframe_again_while_locked(&mut state);
                return;
            }
            state.waiting_for_keyframe = false;
            // The keyframe answered the requests so far, so the next time one is needed, it is asked for at once.
            state.last_keyframe_request_time = None;
        }

        if let Some(size) = keyframe_size {
            Self::note_video_size_while_locked(&mut state, size);
        }
        if !state.video_track_is_known {
            assert!(is_keyframe);
            state.video_track_is_known = true;
        }
        self.queue_video_frame_while_locked(
            &mut state,
            PendingVideoFrame {
                codec_id,
                flags,
                captured_at,
                duration: Duration::zero(),
                data,
                codec_configuration,
                picture_storage: None,
            },
        );
    }

    pub fn push_raw_video_picture(
        &self,
        format: RawYUVFormat,
        captured_at: MonotonicTime,
        storage: Arc<VideoFrameStorage>,
    ) {
        assert!(self.track_type == TrackType::Video);
        let mut state = self.lock();
        if state.ended || Self::is_too_far_past_the_live_position(&state, captured_at) {
            return;
        }
        if !state.video_track_is_known {
            state.track.set_parsed_codec(ParsedCodec::new(CodecID::RawYUV));
        }
        if !state.enabled {
            Self::note_video_size_while_locked(&mut state, format.size);
            if Some(format.size) != state.black_frame_size {
                self.queue_black_frame_while_locked(&mut state, captured_at);
            }
            return;
        }

        // The pictures that were read stay held until they pass the live position.
        self.drop_media_before_the_live_position_while_locked(&mut state);
        state.live_pictures.retain(|picture| picture.strong_count() > 0);
        if state.live_pictures.len() >= Self::MAXIMUM_LIVE_PICTURES {
            if !state.video_frames.remove_first_unread_picture() {
                return;
            }
            state.live_pictures.retain(|picture| picture.strong_count() > 0);
        }

        // A separate handle lets this playback count its own holds even while another playback holds the same slot.
        let Ok(pixels) = storage.pixels().duplicate() else {
            return;
        };
        let picture_storage = Arc::new(VideoFrameStorage::new(pixels, 0, Some(Box::new(move || drop(storage)))));
        state.live_pictures.push(Arc::downgrade(&picture_storage));
        state.waiting_for_keyframe = false;
        state.last_keyframe_request_time = None;
        Self::note_video_size_while_locked(&mut state, format.size);
        // The decoder is configured anew for each new configuration, so the one of the same format is kept.
        let configuration = match &state.raw_picture_configuration {
            Some((configured_format, configuration)) if *configured_format == format => configuration.clone(),
            _ => {
                let configuration: Arc<[u8]> = Arc::from(format.to_configuration());
                state.raw_picture_configuration = Some((format, configuration.clone()));
                configuration
            }
        };

        self.queue_video_frame_while_locked(
            &mut state,
            PendingVideoFrame {
                codec_id: CodecID::RawYUV,
                flags: FrameFlags::Keyframe,
                captured_at,
                duration: Duration::zero(),
                data: Box::default(),
                codec_configuration: Some(configuration),
                picture_storage: Some(picture_storage),
            },
        );
    }

    fn note_video_size_while_locked(state: &mut State, size: IntSize) {
        if !state.video_track_is_known {
            state.track.set_video_data(VideoData {
                pixel_width: size.width() as u64,
                pixel_height: size.height() as u64,
                color_metadata: Default::default(),
            });
        }
        state.video_track_is_known = true;
        state.video_size = Some(size);
    }

    // Takes a frame that the track gave, which lasts until the next one.
    fn queue_video_frame_while_locked(&self, state: &mut State, mut frame: PendingVideoFrame) {
        frame.duration = DEFAULT_VIDEO_FRAME_DURATION;
        if let Some(last_video_captured_at) = state.last_video_captured_at
            && frame.captured_at > last_video_captured_at
        {
            frame.duration = min(frame.captured_at - last_video_captured_at, MAXIMUM_VIDEO_FRAME_DURATION);
        }
        let captured_at = frame.captured_at;
        let duration = frame.duration;
        if !self.append_video_frame_while_locked(state, frame) {
            return;
        }
        state.last_video_captured_at = Some(captured_at);
        state.given_media_captured_until = Some(captured_at + duration);
    }

    // Returns whether the frame was kept.
    fn append_video_frame_while_locked(&self, state: &mut State, frame: PendingVideoFrame) -> bool {
        if state.video_frames.unread_count() >= Self::MAXIMUM_QUEUED_VIDEO_FRAMES {
            // Nothing is reading, so only the frames from here on are worth keeping.
            state.video_frames.clear();
            if !has_flag(frame.flags, FrameFlags::Keyframe) {
                state.waiting_for_keyframe = true;
                state.video_is_going_unread = true;
                return false;
            }
        }

        state.video_frames.push_back(frame);
        self.drop_media_before_the_live_position_while_locked(state);
        Self::set_read_is_blocked_while_locked(state, false);
        self.data_changed.notify_all();
        true
    }

    fn queue_black_frame_while_locked(&self, state: &mut State, captured_at: MonotonicTime) {
        let Some(video_size) = state.video_size else {
            return;
        };
        state.black_frame_size = state.video_size;
        let configuration: Arc<[u8]> = Arc::from(RawYUVFormat::of_black_picture(video_size).to_configuration());
        // A raw frame without data is black, which the decoder fills in. It lasts until another frame replaces it, so
        // that a seek or a display that has fallen behind can't pass it by while nothing comes after it. It isn't media
        // that the track gave, so the track's end doesn't wait for it.
        let _ = self.append_video_frame_while_locked(
            state,
            PendingVideoFrame {
                codec_id: CodecID::RawYUV,
                flags: FrameFlags::Keyframe,
                captured_at,
                duration: Duration::max(),
                data: Box::default(),
                codec_configuration: Some(configuration),
                picture_storage: None,
            },
        );
    }

    // A disabled video track shows a black frame instead of the pictures it is given, at their size, from the first one
    // that says it.
    pub fn set_enabled(&self, enabled: bool) {
        let mut state = self.lock();
        // Disabled audio arrives as silence already.
        if self.track_type != TrackType::Video || state.ended {
            state.enabled = enabled;
            return;
        }
        if state.enabled == enabled {
            return;
        }
        state.enabled = enabled;

        if enabled {
            state.black_frame_size = None;
            state.waiting_for_keyframe = true;
            self.request_keyframe_while_locked(&mut state);
            return;
        }
        // What the track gave before it was disabled isn't shown anymore, and the black frame is shown from now on.
        state.video_frames.clear();
        let live_position = Self::live_position(&state);
        self.queue_black_frame_while_locked(&mut state, live_position);
    }

    fn follow_video_format_while_locked(state: &mut State, codec_id: CodecID, data: &[u8]) {
        if state
            .video_format_tracker
            .as_ref()
            .is_none_or(|tracker| tracker.codec_id() != codec_id)
        {
            state.video_format_tracker = Some(StreamFormatTracker::create(&ParsedCodec::new(codec_id), &[]).unwrap());
            state.video_codec_configuration = None;
        }
        let video_format_tracker = state.video_format_tracker.as_mut().unwrap();
        // A frame whose headers can't be read still goes to the decoder, which decides what to do with it.
        let format_changed = video_format_tracker.apply_frame_data(data);
        if format_changed.is_err() || !format_changed.unwrap() {
            return;
        }
        // The decoder is configured anew for each new configuration, so an unchanged one is kept.
        let record = video_format_tracker.configuration_record();
        if let Some(record) = record
            && state
                .video_codec_configuration
                .as_ref()
                .is_none_or(|configuration| **configuration != *record)
        {
            state.video_codec_configuration = Some(Arc::from(record));
        }
    }

    // Once the media given so far has played, the track has reached its end.
    pub fn end(&self) {
        let end_time;
        {
            let mut state = self.lock();
            if state.ended {
                return;
            }
            state.ended = true;
            // A track that was given nothing ends as if its last media had been captured as it ended.
            let captured_until = state.given_media_captured_until.unwrap_or(MonotonicTime::now());
            end_time = Self::timestamp_of_while_locked(&mut state, captured_until);
            Self::set_read_is_blocked_while_locked(&mut state, false);
            self.data_changed.notify_all();
        }

        // The media that was given is reported as reaching the end time, so that playback knows when the track has
        // played out without having to decode it.
        let mut given_media = TimeRanges::default();
        given_media.add_range(Duration::zero(), end_time, Duration::zero());
        {
            let mut scan_state_slot = self.scan_state.lock().unwrap();
            let mut scan_state = DemuxerScanState::clone(&scan_state_slot);
            scan_state.reached_end_of_stream = true;
            scan_state.track_buffered_ranges[0].time_ranges = given_media;
            scan_state.track_buffered_ranges[0].reached_end_of_stream = true;
            *scan_state_slot = Arc::new(scan_state);
        }
        let scan_state_change_handler = self.scan_state_change_handler.lock().unwrap().clone();
        if let Some(scan_state_change_handler) = scan_state_change_handler {
            scan_state_change_handler(&TimeRanges::default());
        }
    }

    fn get_next_sample_for_track(&self) -> DecoderErrorOr<CodedFrame> {
        if self.track_type == TrackType::Audio {
            return self.get_next_audio_block();
        }
        self.get_next_video_frame()
    }

    fn get_next_audio_block(&self) -> DecoderErrorOr<CodedFrame> {
        let sample_rate = self.audio_data().sample_specification.sample_rate();
        let channel_count = usize::from(self.audio_data().sample_specification.channel_count());
        let block_frame_count = max(1_i64, self.frame_index_at(AUDIO_BLOCK_DURATION)) as usize;

        let mut state = self.lock();
        let result = loop {
            if self.aborted.load(Ordering::SeqCst) {
                break Err(DecoderError::with_description(
                    DecoderErrorCategory::Aborted,
                    "Read aborted",
                ));
            }

            if !state.pending_audio.is_empty() {
                let pending = &state.pending_audio[0];
                let frames_left = pending
                    .samples
                    .len()
                    .checked_div(channel_count)
                    .unwrap()
                    .wrapping_sub(pending.frames_taken);
                let frame_count = min(frames_left, block_frame_count);
                let captured_at =
                    pending.captured_at + Duration::from_time_units(pending.frames_taken as i64, 1, sample_rate);

                // Audio that nearly follows on from the audio before it goes right after it, so that jitter in capture
                // times leaves neither small gaps nor small overlaps.
                let mut start_frame_index =
                    self.frame_index_at(Self::timestamp_of_while_locked(&mut state, captured_at));
                if let Some(next_audio_frame_index) = state.next_audio_frame_index
                    && start_frame_index
                        .saturating_sub(next_audio_frame_index)
                        .saturating_abs()
                        <= self.frame_index_at(Self::AUDIO_CONTIGUITY_TOLERANCE)
                {
                    start_frame_index = next_audio_frame_index;
                }
                state.next_audio_frame_index = Some(start_frame_index.saturating_add(frame_count as i64));

                let pending = &mut state.pending_audio[0];
                let first_sample = pending.frames_taken.wrapping_mul(channel_count);
                let data: Box<[u8]> = pending.samples
                    [first_sample..first_sample.wrapping_add(frame_count.wrapping_mul(channel_count))]
                    .iter()
                    .flat_map(|sample| sample.to_ne_bytes())
                    .collect();
                pending.frames_taken = pending.frames_taken.wrapping_add(frame_count);
                if pending.frames_taken.wrapping_mul(channel_count) == pending.samples.len() {
                    state.pending_audio.pop_front();
                }

                // PCM needs no configuration data, but the first frame must still start a decode sequence.
                let mut codec_configuration: Option<Box<[u8]>> = None;
                if state.needs_codec_configuration {
                    state.needs_codec_configuration = false;
                    codec_configuration = Some(Box::default());
                }
                let timestamp = self.time_at_frame_index(start_frame_index);
                let duration =
                    self.time_at_frame_index(start_frame_index.saturating_add(frame_count as i64)) - timestamp;
                break Ok(CodedFrame::new(
                    CodecID::F32LE,
                    timestamp,
                    timestamp,
                    duration,
                    FrameFlags::Keyframe,
                    data,
                    codec_configuration,
                ));
            }

            if state.ended {
                break Err(DecoderError::with_description(
                    DecoderErrorCategory::EndOfStream,
                    "End of stream",
                ));
            }
            Self::set_read_is_blocked_while_locked(&mut state, true);
            state = self.data_changed.wait(state).unwrap();
        };
        Self::set_read_is_blocked_while_locked(&mut state, false);
        result
    }

    fn let_go_of_read_video_past_its_limits_while_locked(state: &mut State) {
        if state.video_frames.read_count() <= Self::MAXIMUM_KEPT_READ_VIDEO_FRAMES
            && state.video_frames.read_byte_count() <= Self::MAXIMUM_KEPT_READ_VIDEO_BYTES
        {
            return;
        }
        state.video_frames.forget_read();
    }

    fn get_next_video_frame(&self) -> DecoderErrorOr<CodedFrame> {
        let mut state = self.lock();
        let result = loop {
            if std::mem::take(&mut state.video_is_going_unread) && state.waiting_for_keyframe {
                self.request_keyframe_while_locked(&mut state);
            }
            if self.aborted.load(Ordering::SeqCst) {
                break Err(DecoderError::with_description(
                    DecoderErrorCategory::Aborted,
                    "Read aborted",
                ));
            }
            if let Some(pending) = state.video_frames.next_unread() {
                Self::let_go_of_read_video_past_its_limits_while_locked(&mut state);
                let mut timestamp = Self::timestamp_of_while_locked(&mut state, pending.captured_at);
                // Frames are decoded in the order that they arrive, so their timestamps have to say the same.
                if let Some(last_video_timestamp) = state.last_video_timestamp
                    && timestamp <= last_video_timestamp
                {
                    timestamp = last_video_timestamp + Duration::from_microseconds(1);
                }
                state.last_video_timestamp = Some(timestamp);

                let mut frame = CodedFrame::new(
                    pending.codec_id,
                    timestamp,
                    timestamp,
                    pending.duration,
                    pending.flags,
                    pending.data,
                    None,
                );
                if let Some(picture_storage) = pending.picture_storage {
                    frame.set_picture_storage(picture_storage);
                }
                if state.needs_codec_configuration
                    || Some(pending.codec_id) != state.last_read_codec_id
                    || !is_same_codec_configuration(
                        pending.codec_configuration.as_ref(),
                        state.last_read_codec_configuration.as_ref(),
                    )
                {
                    state.needs_codec_configuration = false;
                    state.last_read_codec_id = Some(pending.codec_id);
                    state.last_read_codec_configuration = pending.codec_configuration.clone();
                    let mut configuration: Box<[u8]> = Box::default();
                    if let Some(codec_configuration) = &pending.codec_configuration {
                        configuration = Box::from(&**codec_configuration);
                    }
                    frame.set_new_codec_configuration(configuration);
                }
                state.reader_depends_on_earlier_frames = true;
                break Ok(frame);
            }
            if state.ended {
                break Err(DecoderError::with_description(
                    DecoderErrorCategory::EndOfStream,
                    "End of stream",
                ));
            }
            Self::set_read_is_blocked_while_locked(&mut state, true);
            state = self.data_changed.wait(state).unwrap();
        };
        Self::set_read_is_blocked_while_locked(&mut state, false);
        result
    }

    fn seek_to_most_recent_keyframe(&self, _timestamp: Duration, options: DemuxerSeekOptions) -> DemuxerSeekResult {
        let mut state = self.lock();

        if demuxer::has_flag(options, DemuxerSeekOptions::NeedCodecConfiguration) {
            state.needs_codec_configuration = true;
        }

        // A seek moves the clock, so where it is is taken again. What is held is still the live media, which is placed
        // from there.
        state.clock_anchor = None;
        state.last_video_timestamp = None;
        state.next_audio_frame_index = None;

        if self.track_type == TrackType::Audio || !demuxer::has_flag(options, DemuxerSeekOptions::Force) {
            return DemuxerSeekResult::MovedPosition;
        }

        // The reader starts decoding anew, which it can only do from a keyframe: the last one captured by the live
        // position if there is one, or else the first one after it.
        self.drop_media_before_the_live_position_while_locked(&mut state);
        let keyframe_index = state
            .video_frames
            .iter()
            .position(|frame| has_flag(frame.flags, FrameFlags::Keyframe));
        if !state.enabled {
            // A disabled track has given its black frame already, so it is given again.
            state.video_frames.clear();
            state.black_frame_size = None;
            let live_position = Self::live_position(&state);
            self.queue_black_frame_while_locked(&mut state, live_position);
        } else if let Some(keyframe_index) = keyframe_index {
            state.video_frames.drop_before(keyframe_index);
            state.video_frames.mark_all_unread();
        } else if state.reader_depends_on_earlier_frames || !state.video_frames.is_empty() {
            state.video_frames.clear();
            state.waiting_for_keyframe = true;
            self.request_keyframe_while_locked(&mut state);
        }
        state.reader_depends_on_earlier_frames = false;
        DemuxerSeekResult::MovedPosition
    }
}

impl Demuxer for LiveDemuxer {
    fn create_context_for_track(&self, track: &Track) -> DecoderErrorOr<Box<dyn DemuxerTrackReader>> {
        assert!(*track == self.lock().track);
        Ok(Box::new(LiveDemuxerTrackReader {
            demuxer: self.weak_self.upgrade().unwrap(),
        }))
    }

    fn get_tracks_for_type(&self, track_type: TrackType) -> DecoderErrorOr<Vec<Track>> {
        let mut tracks = Vec::new();
        if track_type != self.track_type {
            return Ok(tracks);
        }

        let state = self
            .data_changed
            .wait_while(self.lock(), |state| {
                self.track_type == TrackType::Video
                    && !state.video_track_is_known
                    && !state.ended
                    && !self.aborted.load(Ordering::SeqCst)
            })
            .unwrap();
        tracks.push(state.track.clone());
        Ok(tracks)
    }

    fn get_preferred_track_for_type(&self, track_type: TrackType) -> DecoderErrorOr<Option<Track>> {
        if track_type != self.track_type {
            return Ok(None);
        }
        let state = self.lock();
        Ok(Some(state.track.clone()))
    }

    fn name(&self) -> String {
        "Live Source".to_string()
    }

    fn select_fast_seek_target_for_track(&self, _track: &Track, target: Duration, _mode: SeekMode) -> Duration {
        target
    }

    fn duration_of_track(&self, _track: &Track) -> DecoderErrorOr<Duration> {
        self.total_duration()
    }

    fn total_duration(&self) -> DecoderErrorOr<Duration> {
        Ok(Duration::max())
    }

    fn scan_state(&self) -> Arc<DemuxerScanState> {
        self.scan_state.lock().unwrap().clone()
    }

    fn set_scan_state_change_handler(&self, _event_loop: EventLoopHandle, handler: Option<ScanStateChangeHandler>) {
        *self.scan_state_change_handler.lock().unwrap() = handler.map(Arc::new);
    }
}

impl DemuxerTrackControl for LiveDemuxer {
    fn request_keyframe_for_track(&self) {
        let mut state = self.lock();
        if self.track_type != TrackType::Video || state.ended {
            return;
        }
        state.reader_requested_keyframe = true;
        self.request_keyframe_while_locked(&mut state);
    }

    fn reader_is_caught_up_with_live_source(&self) -> bool {
        let state = self.lock();
        self.track_type == TrackType::Video && !state.ended && state.video_frames.unread_count() == 0
    }

    fn set_blocking_reads_aborted_for_track(&self) {
        let _state = self.lock();
        self.aborted.store(true, Ordering::SeqCst);
        self.data_changed.notify_all();
    }

    fn reset_blocking_reads_aborted_for_track(&self) {
        self.aborted.store(false, Ordering::SeqCst);
    }

    fn set_read_blocked_change_handler_for_track(&self, handler: Option<ReadBlockedChangeHandler>) {
        let mut state = self.lock();
        state.read_blocked_change_handler = handler;
    }
}

struct LiveDemuxerTrackReader {
    demuxer: Arc<LiveDemuxer>,
}

impl DemuxerTrackReader for LiveDemuxerTrackReader {
    fn get_next_sample_for_track(&mut self) -> DecoderErrorOr<CodedFrame> {
        self.demuxer.get_next_sample_for_track()
    }

    fn seek_to_most_recent_keyframe(
        &mut self,
        timestamp: Duration,
        options: DemuxerSeekOptions,
    ) -> DecoderErrorOr<DemuxerSeekResult> {
        Ok(self.demuxer.seek_to_most_recent_keyframe(timestamp, options))
    }

    fn control(&self) -> Arc<dyn DemuxerTrackControl> {
        self.demuxer.clone()
    }
}

#[cfg(test)]
mod tests;
