/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::sinks::live_audio_sink::LiveAudioSink;
use crate::tests::*;
use libaudio_rust::channel_map::ChannelMap;
use libcore_rust::anonymous_buffer::AnonymousBuffer;
use libmedia_rust::media_time::MediaTimeProgression;
use libmedia_rust::video_frame::VideoFramePixels;
use std::sync::atomic::AtomicUsize;

const SAMPLE_RATE: u32 = 48_000;
const DELAY: Duration = LivePlaybackDelay::MINIMUM;

fn advancing_clock_at(time: Duration) -> AnchoredClock {
    AnchoredClock::new(time, MediaTimeProgression::Advancing)
}

fn stopped_clock_at(time: Duration) -> AnchoredClock {
    AnchoredClock::new(time, MediaTimeProgression::Stopped)
}

fn create_audio_demuxer(event_loop: &Arc<ManuallyPumpedEventLoop>, clock: &AnchoredClock) -> Arc<LiveDemuxer> {
    let demuxer = LiveDemuxer::create_for_audio(
        event_loop.handle(),
        1,
        SampleSpecification::new(SAMPLE_RATE, ChannelMap::stereo()),
        Utf16String::default(),
    );
    demuxer.set_playback_timing(clock.reader(), Arc::default());
    demuxer
}

fn create_video_demuxer(event_loop: &Arc<ManuallyPumpedEventLoop>, clock: &AnchoredClock) -> Arc<LiveDemuxer> {
    let demuxer = LiveDemuxer::create_for_video(event_loop.handle(), 1, Utf16String::default());
    demuxer.set_playback_timing(clock.reader(), Arc::default());
    demuxer
}

fn create_reader(demuxer: &LiveDemuxer) -> Box<dyn DemuxerTrackReader> {
    demuxer.create_context_for_track(&demuxer.track()).unwrap()
}

fn count_keyframe_requests(demuxer: &LiveDemuxer) -> Arc<AtomicUsize> {
    let keyframe_requests = Arc::new(AtomicUsize::new(0));
    let counter = keyframe_requests.clone();
    demuxer.set_on_keyframe_needed(Some(Box::new(move || {
        counter.fetch_add(1, Ordering::SeqCst);
    })));
    keyframe_requests
}

fn push_audio(demuxer: &LiveDemuxer, frame_count: usize, value: f32, captured_at: MonotonicTime) {
    let samples = vec![value; frame_count * 2];
    let bytes: Vec<u8> = samples.iter().flat_map(|sample| sample.to_ne_bytes()).collect();
    demuxer.push_audio(&bytes, captured_at);
}

fn first_sample_of(frame: &CodedFrame) -> f32 {
    assert!(frame.data().len() >= size_of::<f32>());
    f32::from_ne_bytes(frame.data()[..size_of::<f32>()].try_into().unwrap())
}

// RFC 6386, 9.1: A VP8 keyframe header for the given size.
fn push_vp8_keyframe_of_size(demuxer: &LiveDemuxer, width: u16, height: u16, captured_at: MonotonicTime) {
    let keyframe: [u8; 10] = [
        0x10,
        0x02,
        0x00,
        0x9d,
        0x01,
        0x2a,
        width as u8,
        (width >> 8) as u8,
        height as u8,
        (height >> 8) as u8,
    ];
    demuxer.push_video_frame(CodecID::VP8, FrameFlags::Keyframe, captured_at, Box::new(keyframe));
}

fn push_video_frame(demuxer: &LiveDemuxer, is_keyframe: bool, captured_at: MonotonicTime) {
    if is_keyframe {
        push_vp8_keyframe_of_size(demuxer, 320, 240, captured_at);
        return;
    }
    // RFC 6386, 9.1: An interframe's tag has its lowest bit set.
    let interframe: [u8; 3] = [0x11, 0x02, 0x00];
    demuxer.push_video_frame(CodecID::VP8, FrameFlags::None, captured_at, Box::new(interframe));
}

#[test]
fn audio_plays_the_delay_after_it_was_captured() {
    let event_loop = ManuallyPumpedEventLoop::create();
    let clock = advancing_clock_at(Duration::from_seconds(1));
    let demuxer = create_audio_demuxer(&event_loop, &clock);
    let mut reader = create_reader(&demuxer);

    push_audio(
        &demuxer,
        SAMPLE_RATE as usize / 100,
        0.5,
        clock.anchor + milliseconds(20),
    );

    let block = reader.get_next_sample_for_track().unwrap();
    assert_eq!(block.codec_id(), CodecID::F32LE);
    assert_eq!(
        block.presentation_timestamp(),
        Duration::from_seconds(1) + milliseconds(20) + DELAY
    );
    assert_eq!(block.duration(), milliseconds(10));
    assert_eq!(first_sample_of(&block), 0.5);
    // The first block starts a decode sequence.
    assert!(block.new_codec_configuration().is_some());
}

#[test]
fn late_audio_delays_all_the_media_of_its_playback() {
    let event_loop = ManuallyPumpedEventLoop::create();
    let clock = advancing_clock_at(Duration::from_seconds(5));
    let audio = create_audio_demuxer(&event_loop, &clock);
    let video = create_video_demuxer(&event_loop, &clock);
    let delay = Arc::<LivePlaybackDelay>::default();
    audio.set_playback_timing(clock.reader(), delay.clone());
    video.set_playback_timing(clock.reader(), delay.clone());

    let captured_at = MonotonicTime::now() - milliseconds(200);
    push_audio(&audio, 480, 0.5, captured_at);
    push_video_frame(&video, true, captured_at);
    assert!(delay.current() > milliseconds(200) + LiveAudioSink::OUTPUT_LATENCY);

    let expected_timestamp = Duration::from_seconds(5) + (captured_at - clock.anchor) + delay.current();
    for demuxer in [audio, video] {
        let frame = create_reader(&demuxer).get_next_sample_for_track().unwrap();
        let error = (frame.presentation_timestamp() - expected_timestamp).to_milliseconds();
        assert!(error.abs() <= 1, "off by {error} ms");
    }
}

#[test]
fn a_seek_places_media_from_where_the_clock_is_after_it() {
    let event_loop = ManuallyPumpedEventLoop::create();
    let mut clock = advancing_clock_at(Duration::from_seconds(1));
    let demuxer = create_audio_demuxer(&event_loop, &clock);
    let mut reader = create_reader(&demuxer);

    push_audio(&demuxer, SAMPLE_RATE as usize / 100, 0.5, clock.anchor);
    assert_eq!(
        reader.get_next_sample_for_track().unwrap().presentation_timestamp(),
        Duration::from_seconds(1) + DELAY
    );

    // Resuming after a pause carries on from where the clock stopped, which media captured since is placed after.
    let resumed_at = MonotonicTime::now();
    clock.writer.publish_monotonic_anchor(
        resumed_at,
        Duration::from_seconds(3),
        1.0,
        MediaTimeProgression::Advancing,
    );
    reader
        .seek_to_most_recent_keyframe(Duration::from_seconds(3), DemuxerSeekOptions::None)
        .unwrap();
    push_audio(&demuxer, SAMPLE_RATE as usize / 100, 0.5, resumed_at);
    assert_eq!(
        reader.get_next_sample_for_track().unwrap().presentation_timestamp(),
        Duration::from_seconds(3) + DELAY
    );
}

#[test]
fn audio_that_nearly_follows_on_from_the_audio_before_it_plays_right_after_it() {
    let event_loop = ManuallyPumpedEventLoop::create();
    let clock = advancing_clock_at(Duration::from_seconds(1));
    let demuxer = create_audio_demuxer(&event_loop, &clock);
    let mut reader = create_reader(&demuxer);

    push_audio(&demuxer, SAMPLE_RATE as usize / 100, 1.0, clock.anchor);
    // Captured 2 ms after the first block ended, which is jitter.
    push_audio(
        &demuxer,
        SAMPLE_RATE as usize / 100,
        2.0,
        clock.anchor + milliseconds(12),
    );
    // Captured 50 ms after the second block ended, which is a gap.
    push_audio(
        &demuxer,
        SAMPLE_RATE as usize / 100,
        3.0,
        clock.anchor + milliseconds(70),
    );

    let start = Duration::from_seconds(1) + DELAY;
    assert_eq!(
        reader.get_next_sample_for_track().unwrap().presentation_timestamp(),
        start
    );
    assert_eq!(
        reader.get_next_sample_for_track().unwrap().presentation_timestamp(),
        start + milliseconds(10)
    );
    assert_eq!(
        reader.get_next_sample_for_track().unwrap().presentation_timestamp(),
        start + milliseconds(70)
    );
}

#[test]
fn audio_from_before_the_live_position_is_let_go_of() {
    let event_loop = ManuallyPumpedEventLoop::create();
    let clock = advancing_clock_at(Duration::from_seconds(1));
    let demuxer = create_audio_demuxer(&event_loop, &clock);
    let mut reader = create_reader(&demuxer);

    let now = MonotonicTime::now();
    push_audio(
        &demuxer,
        SAMPLE_RATE as usize / 100,
        1.0,
        now - Duration::from_seconds(2),
    );
    push_audio(
        &demuxer,
        SAMPLE_RATE as usize / 100,
        2.0,
        now - Duration::from_seconds(1),
    );
    push_audio(&demuxer, SAMPLE_RATE as usize / 100, 3.0, now);

    // The block that covers the live position is kept, along with what came after it.
    assert_eq!(first_sample_of(&reader.get_next_sample_for_track().unwrap()), 2.0);
    assert_eq!(first_sample_of(&reader.get_next_sample_for_track().unwrap()), 3.0);
}

#[test]
fn media_from_far_past_the_live_position_is_not_held() {
    let event_loop = ManuallyPumpedEventLoop::create();
    let clock = advancing_clock_at(Duration::from_seconds(1));
    let audio_demuxer = create_audio_demuxer(&event_loop, &clock);
    let now = MonotonicTime::now();
    push_audio(
        &audio_demuxer,
        SAMPLE_RATE as usize / 100,
        1.0,
        now + Duration::from_seconds(60),
    );
    push_audio(&audio_demuxer, SAMPLE_RATE as usize / 100, 2.0, now + Duration::max());
    push_audio(&audio_demuxer, SAMPLE_RATE as usize / 100, 3.0, now);
    audio_demuxer.end();
    let mut audio_reader = create_reader(&audio_demuxer);
    assert_eq!(first_sample_of(&audio_reader.get_next_sample_for_track().unwrap()), 3.0);
    assert!(audio_reader.get_next_sample_for_track().is_err());

    // The video after a frame that isn't held can't be decoded without a new keyframe.
    let video_demuxer = create_video_demuxer(&event_loop, &clock);
    let keyframe_requests = count_keyframe_requests(&video_demuxer);
    push_video_frame(&video_demuxer, true, now);
    push_video_frame(&video_demuxer, false, now + Duration::from_seconds(60));
    event_loop.pump();
    assert_eq!(keyframe_requests.load(Ordering::SeqCst), 1);
    push_video_frame(&video_demuxer, false, now + milliseconds(33));
    video_demuxer.end();
    let mut video_reader = create_reader(&video_demuxer);
    assert!(video_reader.get_next_sample_for_track().unwrap().is_keyframe());
    assert!(video_reader.get_next_sample_for_track().is_err());
}

#[test]
fn a_read_with_nothing_to_read_is_blocked_until_media_arrives() {
    let event_loop = ManuallyPumpedEventLoop::create();
    let clock = advancing_clock_at(Duration::from_seconds(1));
    let demuxer = create_audio_demuxer(&event_loop, &clock);
    let mut reader = create_reader(&demuxer);
    let read_is_blocked = Arc::new(AtomicBool::new(false));
    let handler_read_is_blocked = read_is_blocked.clone();
    reader
        .control()
        .set_read_blocked_change_handler_for_track(Some(Box::new(move |blocked| {
            handler_read_is_blocked.store(blocked == ReadBlocked::Yes, Ordering::SeqCst);
        })));

    let read_returned = Arc::new(AtomicBool::new(false));
    let thread_read_returned = read_returned.clone();
    let reader_thread = std::thread::Builder::new()
        .name("Reader".to_string())
        .spawn(move || {
            let _ = reader.get_next_sample_for_track();
            thread_read_returned.store(true, Ordering::SeqCst);
        })
        .unwrap();
    while !read_is_blocked.load(Ordering::SeqCst) {
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert!(!read_returned.load(Ordering::SeqCst));

    push_audio(&demuxer, SAMPLE_RATE as usize / 100, 0.5, clock.anchor);
    reader_thread.join().unwrap();
    assert!(read_returned.load(Ordering::SeqCst));
    assert!(!read_is_blocked.load(Ordering::SeqCst));
}

#[test]
fn an_ended_audio_track_plays_out_what_it_has() {
    let event_loop = ManuallyPumpedEventLoop::create();
    let clock = stopped_clock_at(Duration::zero());
    let demuxer = create_audio_demuxer(&event_loop, &clock);
    let mut reader = create_reader(&demuxer);

    push_audio(&demuxer, SAMPLE_RATE as usize / 100, 0.5, MonotonicTime::now());
    demuxer.end();
    assert!(demuxer.scan_state().reached_end_of_stream);

    let block = reader.get_next_sample_for_track().unwrap();
    assert_eq!(first_sample_of(&block), 0.5);
    let end = reader.get_next_sample_for_track();
    assert!(end.is_err());
    assert_eq!(end.unwrap_err().category(), DecoderErrorCategory::EndOfStream);
}

#[test]
fn video_starts_from_a_keyframe() {
    let event_loop = ManuallyPumpedEventLoop::create();
    let clock = advancing_clock_at(Duration::from_seconds(1));
    let demuxer = create_video_demuxer(&event_loop, &clock);
    let keyframe_requests = count_keyframe_requests(&demuxer);

    push_video_frame(&demuxer, false, clock.anchor);
    event_loop.pump();
    assert_eq!(keyframe_requests.load(Ordering::SeqCst), 1);

    push_video_frame(&demuxer, true, clock.anchor + milliseconds(33));
    push_video_frame(&demuxer, false, clock.anchor + milliseconds(66));
    demuxer.end();
    let mut reader = create_reader(&demuxer);

    let keyframe = reader.get_next_sample_for_track().unwrap();
    assert!(keyframe.is_keyframe());
    assert_eq!(keyframe.codec_id(), CodecID::VP8);
    assert_eq!(
        keyframe.presentation_timestamp(),
        Duration::from_seconds(1) + milliseconds(33) + DELAY
    );

    let delta_frame = reader.get_next_sample_for_track().unwrap();
    assert!(!delta_frame.is_keyframe());
    assert_eq!(
        delta_frame.presentation_timestamp(),
        Duration::from_seconds(1) + milliseconds(66) + DELAY
    );
    assert_eq!(delta_frame.duration(), milliseconds(33));

    let end = reader.get_next_sample_for_track();
    assert!(end.is_err());
    assert_eq!(end.unwrap_err().category(), DecoderErrorCategory::EndOfStream);
}

// An Annex B access unit as WebRTC delivers it: an access unit delimiter, the parameter sets of a 854x480 stream, and
// for a keyframe, the start of an IDR slice, or else the start of another slice.
fn h264_access_unit(is_keyframe: bool) -> Box<[u8]> {
    let mut data: Vec<u8> = vec![0, 0, 0, 1, 0x09, 0xf0];
    if is_keyframe {
        data.extend_from_slice(&[
            0, 0, 0, 1, 0x67, 0x42, 0xc0, 0x1f, 0xd9, 0x00, 0xd8, 0x3d, 0xe6, 0xff, 0xf0, 0x35, 0x50, 0x35, 0x61, 0x00,
            0x00, 0x03, 0x00, 0x01, 0x00, 0x00, 0x03, 0x00, 0x3c, 0x0f, 0x18, 0x32, 0x48,
        ]);
        data.extend_from_slice(&[0, 0, 1, 0x68, 0xcb, 0x8c, 0xb2]);
        data.extend_from_slice(&[0, 0, 1, 0x65, 0x88, 0x84, 0x0e]);
    } else {
        data.extend_from_slice(&[0, 0, 1, 0x41, 0x9a, 0x02, 0x04]);
    }
    data.into_boxed_slice()
}

#[test]
fn h264_is_handed_out_as_given_without_a_configuration_record() {
    let event_loop = ManuallyPumpedEventLoop::create();
    let clock = advancing_clock_at(Duration::from_seconds(1));
    let demuxer = create_video_demuxer(&event_loop, &clock);
    let mut reader = create_reader(&demuxer);
    demuxer.push_video_frame(
        CodecID::H264,
        FrameFlags::Keyframe,
        clock.anchor,
        h264_access_unit(true),
    );
    demuxer.push_video_frame(
        CodecID::H264,
        FrameFlags::None,
        clock.anchor + milliseconds(33),
        h264_access_unit(false),
    );
    demuxer.push_video_frame(
        CodecID::H264,
        FrameFlags::Keyframe,
        clock.anchor + milliseconds(66),
        h264_access_unit(true),
    );

    let tracks = demuxer.get_tracks_for_type(TrackType::Video).unwrap();
    assert_eq!(tracks[0].video_data().pixel_width, 854);
    assert_eq!(tracks[0].video_data().pixel_height, 480);

    let keyframe = reader.get_next_sample_for_track().unwrap();
    assert_eq!(keyframe.new_codec_configuration(), Some(&[][..]));
    assert_eq!(*keyframe.data(), *h264_access_unit(true));

    let delta_frame = reader.get_next_sample_for_track().unwrap();
    assert!(delta_frame.new_codec_configuration().is_none());
    assert_eq!(*delta_frame.data(), *h264_access_unit(false));
    assert!(
        reader
            .get_next_sample_for_track()
            .unwrap()
            .new_codec_configuration()
            .is_none()
    );
}

// The decoder is chosen by the SPS of the frame it starts from, so parameter sets that came earlier are not enough.
#[test]
fn an_h264_keyframe_needs_its_own_sequence_parameter_set_to_start_from() {
    let event_loop = ManuallyPumpedEventLoop::create();
    let clock = advancing_clock_at(Duration::from_seconds(1));
    let demuxer = create_video_demuxer(&event_loop, &clock);
    let mut reader = create_reader(&demuxer);

    let mut parameter_sets_alone = h264_access_unit(true).into_vec();
    parameter_sets_alone.truncate(parameter_sets_alone.len() - 7);
    demuxer.push_video_frame(
        CodecID::H264,
        FrameFlags::None,
        clock.anchor,
        parameter_sets_alone.into_boxed_slice(),
    );
    let idr_slice_alone: [u8; 8] = [0, 0, 0, 1, 0x65, 0x88, 0x84, 0x0e];
    demuxer.push_video_frame(
        CodecID::H264,
        FrameFlags::Keyframe,
        clock.anchor + milliseconds(33),
        Box::new(idr_slice_alone),
    );
    demuxer.push_video_frame(
        CodecID::H264,
        FrameFlags::Keyframe,
        clock.anchor + milliseconds(66),
        h264_access_unit(true),
    );
    demuxer.end();
    let keyframe = reader.get_next_sample_for_track().unwrap();
    assert_eq!(
        keyframe.presentation_timestamp(),
        Duration::from_seconds(1) + milliseconds(66) + DELAY
    );
}

#[test]
fn an_h264_keyframe_needs_its_parameter_sets_to_start_from() {
    let event_loop = ManuallyPumpedEventLoop::create();
    let clock = advancing_clock_at(Duration::from_seconds(1));
    let demuxer = create_video_demuxer(&event_loop, &clock);
    let mut reader = create_reader(&demuxer);
    let keyframe_requests = count_keyframe_requests(&demuxer);

    let idr_slice_alone: [u8; 8] = [0, 0, 0, 1, 0x65, 0x88, 0x84, 0x0e];
    demuxer.push_video_frame(
        CodecID::H264,
        FrameFlags::Keyframe,
        clock.anchor,
        Box::new(idr_slice_alone),
    );
    event_loop.pump();
    assert_eq!(keyframe_requests.load(Ordering::SeqCst), 1);

    demuxer.push_video_frame(
        CodecID::H264,
        FrameFlags::Keyframe,
        clock.anchor + milliseconds(33),
        h264_access_unit(true),
    );
    demuxer.end();
    let keyframe = reader.get_next_sample_for_track().unwrap();
    assert_eq!(
        keyframe.presentation_timestamp(),
        Duration::from_seconds(1) + milliseconds(33) + DELAY
    );
    assert_eq!(keyframe.new_codec_configuration(), Some(&[][..]));
}

#[test]
fn a_video_track_is_reported_with_the_size_of_its_first_keyframe() {
    let event_loop = ManuallyPumpedEventLoop::create();
    let clock = advancing_clock_at(Duration::from_seconds(1));
    let demuxer = create_video_demuxer(&event_loop, &clock);

    let tracks_returned = Arc::new(AtomicBool::new(false));
    let thread_demuxer = demuxer.clone();
    let thread_tracks_returned = tracks_returned.clone();
    let reader_thread = std::thread::Builder::new()
        .name("Reader".to_string())
        .spawn(move || {
            let tracks = thread_demuxer.get_tracks_for_type(TrackType::Video).unwrap();
            thread_tracks_returned.store(true, Ordering::SeqCst);
            tracks
        })
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(20));
    assert!(!tracks_returned.load(Ordering::SeqCst));

    // RFC 6386, 9.1: A VP8 keyframe of 640x360.
    let keyframe: [u8; 10] = [0x10, 0x02, 0x00, 0x9d, 0x01, 0x2a, 0x80, 0x02, 0x68, 0x01];
    demuxer.push_video_frame(CodecID::VP8, FrameFlags::Keyframe, clock.anchor, Box::new(keyframe));
    let tracks = reader_thread.join().unwrap();
    assert!(tracks_returned.load(Ordering::SeqCst));
    assert_eq!(tracks.len(), 1);
    assert_eq!(tracks[0].video_data().pixel_width, 640);
    assert_eq!(tracks[0].video_data().pixel_height, 360);
}

// A track that ended before it gave anything to play is still reported, so that it plays out its nothing.
#[test]
fn a_video_track_that_ends_without_a_keyframe_is_reported_without_a_size() {
    let event_loop = ManuallyPumpedEventLoop::create();
    let clock = advancing_clock_at(Duration::from_seconds(1));
    let demuxer = create_video_demuxer(&event_loop, &clock);
    push_video_frame(&demuxer, false, clock.anchor);
    demuxer.end();
    let tracks = demuxer.get_tracks_for_type(TrackType::Video).unwrap();
    assert_eq!(tracks.len(), 1);
    assert_eq!(tracks[0].video_data().pixel_width, 0);
    let end = create_reader(&demuxer).get_next_sample_for_track();
    assert!(end.is_err());
    assert_eq!(end.unwrap_err().category(), DecoderErrorCategory::EndOfStream);
}

fn raw_frame_size(frame: &CodedFrame) -> Option<IntSize> {
    if frame.codec_id() != CodecID::RawYUV || frame.new_codec_configuration().is_none() {
        return None;
    }
    let format = RawYUVFormat::from_configuration(frame.new_codec_configuration().unwrap());
    let Ok(format) = format else {
        return None;
    };
    Some(format.size)
}

#[test]
fn a_disabled_video_track_shows_a_black_frame_at_the_size_of_its_keyframes() {
    let event_loop = ManuallyPumpedEventLoop::create();
    let clock = advancing_clock_at(Duration::from_seconds(1));
    let demuxer = create_video_demuxer(&event_loop, &clock);
    let mut reader = create_reader(&demuxer);
    let keyframe_requests = count_keyframe_requests(&demuxer);

    push_vp8_keyframe_of_size(&demuxer, 640, 360, clock.anchor);
    assert_eq!(reader.get_next_sample_for_track().unwrap().codec_id(), CodecID::VP8);

    demuxer.set_enabled(false);
    let black = reader.get_next_sample_for_track().unwrap();
    assert!(black.is_keyframe());
    assert_eq!(raw_frame_size(&black), Some(IntSize::new(640, 360)));

    // What the track gives meanwhile isn't shown, but a keyframe of a new size changes the black frame's.
    push_video_frame(&demuxer, false, clock.anchor + milliseconds(10));
    push_vp8_keyframe_of_size(&demuxer, 640, 360, clock.anchor + milliseconds(20));
    push_vp8_keyframe_of_size(&demuxer, 1280, 720, clock.anchor + milliseconds(30));
    let resized_black = reader.get_next_sample_for_track().unwrap();
    assert_eq!(raw_frame_size(&resized_black), Some(IntSize::new(1280, 720)));

    // Once enabled, the track goes on from its next keyframe, which is asked for.
    demuxer.set_enabled(true);
    event_loop.pump();
    assert_eq!(keyframe_requests.load(Ordering::SeqCst), 1);
    push_video_frame(&demuxer, false, clock.anchor + milliseconds(40));
    push_vp8_keyframe_of_size(&demuxer, 1280, 720, clock.anchor + milliseconds(50));
    demuxer.end();
    let keyframe = reader.get_next_sample_for_track().unwrap();
    assert_eq!(keyframe.codec_id(), CodecID::VP8);
    assert!(keyframe.new_codec_configuration().is_some());
    assert!(keyframe.is_keyframe());
}

#[test]
fn a_video_track_disabled_from_the_start_is_reported_at_the_size_of_its_first_keyframe() {
    let event_loop = ManuallyPumpedEventLoop::create();
    let clock = advancing_clock_at(Duration::from_seconds(1));
    let demuxer = create_video_demuxer(&event_loop, &clock);
    let mut reader = create_reader(&demuxer);
    demuxer.set_enabled(false);
    push_vp8_keyframe_of_size(&demuxer, 64, 36, clock.anchor);
    let tracks = demuxer.get_tracks_for_type(TrackType::Video).unwrap();
    assert_eq!(tracks.len(), 1);
    assert_eq!(tracks[0].video_data().pixel_width, 64);
    assert_eq!(
        raw_frame_size(&reader.get_next_sample_for_track().unwrap()),
        Some(IntSize::new(64, 36))
    );

    push_vp8_keyframe_of_size(&demuxer, 128, 72, clock.anchor + milliseconds(10));
    assert_eq!(
        raw_frame_size(&reader.get_next_sample_for_track().unwrap()),
        Some(IntSize::new(128, 72))
    );
}

// A black frame lasts until a frame replaces it, so that a reader seeking past where it was placed, or a display that
// has fallen behind it, still shows it. The track's end doesn't wait for it.
#[test]
fn a_black_frame_lasts_until_another_frame_replaces_it() {
    let event_loop = ManuallyPumpedEventLoop::create();
    let clock = stopped_clock_at(Duration::from_seconds(1));
    let demuxer = create_video_demuxer(&event_loop, &clock);
    let mut reader = create_reader(&demuxer);
    demuxer.set_enabled(false);
    push_vp8_keyframe_of_size(&demuxer, 64, 36, clock.anchor);
    let black = reader.get_next_sample_for_track().unwrap();
    assert!(black.presentation_timestamp() + black.duration() > Duration::from_seconds(60));

    demuxer.end();
    let scan_state = demuxer.scan_state();
    let given_media = &scan_state.track_buffered_ranges[0].time_ranges;
    assert!(given_media.highest_end_time() < Duration::from_seconds(2));
}

#[test]
fn video_timestamps_always_increase() {
    let event_loop = ManuallyPumpedEventLoop::create();
    let clock = advancing_clock_at(Duration::from_seconds(1));
    let demuxer = create_video_demuxer(&event_loop, &clock);
    let mut reader = create_reader(&demuxer);

    push_video_frame(&demuxer, true, clock.anchor + milliseconds(33));
    // Frames are decoded in the order they arrive, which their timestamps have to follow.
    push_video_frame(&demuxer, false, clock.anchor);

    let first = reader.get_next_sample_for_track().unwrap().presentation_timestamp();
    assert_eq!(
        reader.get_next_sample_for_track().unwrap().presentation_timestamp(),
        first + Duration::from_microseconds(1)
    );
}

#[test]
fn video_is_held_from_the_keyframe_before_the_live_position() {
    let event_loop = ManuallyPumpedEventLoop::create();
    let clock = advancing_clock_at(Duration::from_seconds(1));
    let demuxer = create_video_demuxer(&event_loop, &clock);
    let mut reader = create_reader(&demuxer);

    let now = MonotonicTime::now();
    push_video_frame(&demuxer, true, now - Duration::from_seconds(2));
    push_video_frame(&demuxer, false, now - milliseconds(1900));
    push_video_frame(&demuxer, true, now - Duration::from_seconds(1));
    push_video_frame(&demuxer, false, now - milliseconds(900));
    push_video_frame(&demuxer, false, now);

    // The frames from the last keyframe before the live position on are what the live frame needs to be decoded.
    let first = reader.get_next_sample_for_track().unwrap();
    assert!(first.is_keyframe());
    let keyframe_timestamp = Duration::from_seconds(1) + ((now - Duration::from_seconds(1)) - clock.anchor) + DELAY;
    assert!(first.presentation_timestamp() > keyframe_timestamp - milliseconds(1));
    assert!(first.presentation_timestamp() < keyframe_timestamp + milliseconds(1));
    let second = reader.get_next_sample_for_track().unwrap();
    assert!(!second.is_keyframe());
    assert_eq!(
        second.presentation_timestamp() - first.presentation_timestamp(),
        milliseconds(100)
    );
}

#[test]
fn frames_that_arrive_while_a_keyframe_is_awaited_ask_for_it_now_and_then() {
    let event_loop = ManuallyPumpedEventLoop::create();
    let clock = advancing_clock_at(Duration::from_seconds(1));
    let demuxer = create_video_demuxer(&event_loop, &clock);
    let keyframe_requests = count_keyframe_requests(&demuxer);

    for _ in 0..5 {
        push_video_frame(&demuxer, false, MonotonicTime::now());
        event_loop.pump();
    }
    assert_eq!(keyframe_requests.load(Ordering::SeqCst), 1);
}

// A keyframe answers the requests made before it, so one that is needed afterwards is asked for at once.
#[test]
fn a_keyframe_needed_after_one_has_arrived_is_asked_for_at_once() {
    let event_loop = ManuallyPumpedEventLoop::create();
    let clock = advancing_clock_at(Duration::from_seconds(1));
    let demuxer = create_video_demuxer(&event_loop, &clock);
    let keyframe_requests = count_keyframe_requests(&demuxer);

    push_video_frame(&demuxer, false, MonotonicTime::now());
    event_loop.pump();
    assert_eq!(keyframe_requests.load(Ordering::SeqCst), 1);
    push_video_frame(&demuxer, true, MonotonicTime::now());

    // A frame captured too far past the live position is dropped, and the frames after it need a new keyframe.
    push_video_frame(&demuxer, false, MonotonicTime::now() + Duration::from_seconds(10));
    event_loop.pump();
    assert_eq!(keyframe_requests.load(Ordering::SeqCst), 2);
}

// The source spaces out the keyframe requests it sends, so a reader's requests are only coalesced while one is pending.
#[test]
fn keyframe_requests_for_a_reader_are_coalesced_but_not_spaced_out() {
    let event_loop = ManuallyPumpedEventLoop::create();
    let clock = advancing_clock_at(Duration::from_seconds(1));
    let demuxer = create_video_demuxer(&event_loop, &clock);
    let keyframe_requests = count_keyframe_requests(&demuxer);
    push_video_frame(&demuxer, true, MonotonicTime::now());
    event_loop.pump();
    assert_eq!(keyframe_requests.load(Ordering::SeqCst), 0);

    for _ in 0..3 {
        demuxer.request_keyframe_for_track();
    }
    event_loop.pump();
    assert_eq!(keyframe_requests.load(Ordering::SeqCst), 1);

    demuxer.request_keyframe_for_track();
    event_loop.pump();
    assert_eq!(keyframe_requests.load(Ordering::SeqCst), 2);

    event_loop.pump();
    assert_eq!(keyframe_requests.load(Ordering::SeqCst), 2);
}

#[test]
fn video_that_is_not_read_needs_a_new_keyframe_once_it_is_read() {
    let event_loop = ManuallyPumpedEventLoop::create();
    let clock = stopped_clock_at(Duration::zero());
    let demuxer = create_video_demuxer(&event_loop, &clock);
    let mut reader = create_reader(&demuxer);
    let keyframe_requests = count_keyframe_requests(&demuxer);

    // The frames are all needed to decode the live frame, as they follow on from the only keyframe.
    let first_captured_at = clock.anchor - Duration::from_seconds(5);
    push_video_frame(&demuxer, true, first_captured_at);
    for i in 1..=LiveDemuxer::MAXIMUM_QUEUED_VIDEO_FRAMES {
        push_video_frame(&demuxer, false, first_captured_at + milliseconds(i as i64 * 33));
    }
    push_video_frame(&demuxer, false, MonotonicTime::now());
    event_loop.pump();
    assert_eq!(keyframe_requests.load(Ordering::SeqCst), 0);

    let frame = std::thread::scope(|scope| {
        let read = scope.spawn(|| reader.get_next_sample_for_track().unwrap());
        while keyframe_requests.load(Ordering::SeqCst) == 0 {
            event_loop.pump();
            std::thread::yield_now();
        }
        push_video_frame(&demuxer, true, MonotonicTime::now());
        read.join().unwrap()
    });
    assert_eq!(keyframe_requests.load(Ordering::SeqCst), 1);
    assert!(frame.is_keyframe());
    assert!(frame.presentation_timestamp() > Duration::zero());
}

#[test]
fn video_that_is_not_read_does_not_need_a_new_keyframe_if_one_comes_anyway() {
    let event_loop = ManuallyPumpedEventLoop::create();
    let clock = stopped_clock_at(Duration::zero());
    let demuxer = create_video_demuxer(&event_loop, &clock);
    let mut reader = create_reader(&demuxer);
    let keyframe_requests = count_keyframe_requests(&demuxer);

    let first_captured_at = clock.anchor - Duration::from_seconds(5);
    push_video_frame(&demuxer, true, first_captured_at);
    for i in 1..=LiveDemuxer::MAXIMUM_QUEUED_VIDEO_FRAMES {
        push_video_frame(&demuxer, false, first_captured_at + milliseconds(i as i64 * 33));
    }
    push_video_frame(&demuxer, true, MonotonicTime::now());
    assert!(reader.get_next_sample_for_track().unwrap().is_keyframe());
    event_loop.pump();
    assert_eq!(keyframe_requests.load(Ordering::SeqCst), 0);
}

#[test]
fn a_reader_already_waiting_when_too_much_video_arrives_gets_a_new_keyframe() {
    let event_loop = ManuallyPumpedEventLoop::create();
    let clock = stopped_clock_at(Duration::zero());
    let demuxer = create_video_demuxer(&event_loop, &clock);
    let mut reader = create_reader(&demuxer);
    let keyframe_requests = count_keyframe_requests(&demuxer);

    let keyframe_was_requested = std::thread::scope(|scope| {
        let read = scope.spawn(|| reader.get_next_sample_for_track().unwrap());
        while !demuxer.lock().read_is_blocked {
            std::thread::yield_now();
        }
        {
            // The reader can't take any of the frames that wake it while this holds the lock.
            let mut state = demuxer.lock();
            state.waiting_for_keyframe = false;
            for _ in 0..=LiveDemuxer::MAXIMUM_QUEUED_VIDEO_FRAMES {
                demuxer.append_video_frame_while_locked(
                    &mut state,
                    PendingVideoFrame {
                        codec_id: CodecID::VP8,
                        flags: FrameFlags::None,
                        captured_at: MonotonicTime::now(),
                        duration: Duration::zero(),
                        data: Box::new([0x11, 0x02, 0x00]),
                        codec_configuration: None,
                        picture_storage: None,
                    },
                );
            }
        }
        let keyframe_was_requested =
            event_loop.pump_until(|| keyframe_requests.load(Ordering::SeqCst) == 1, TEST_TIME_LIMIT);
        push_video_frame(&demuxer, true, MonotonicTime::now());
        assert!(read.join().unwrap().is_keyframe());
        keyframe_was_requested
    });
    assert!(keyframe_was_requested);
}

fn push_video_interframe_of_byte_count(demuxer: &LiveDemuxer, byte_count: usize, captured_at: MonotonicTime) {
    let mut interframe = vec![0_u8; byte_count];
    interframe[..3].copy_from_slice(&[0x11, 0x02, 0x00]);
    demuxer.push_video_frame(
        CodecID::VP8,
        FrameFlags::None,
        captured_at,
        interframe.into_boxed_slice(),
    );
}

fn start_over(reader: &mut Box<dyn DemuxerTrackReader>) {
    let result = reader
        .seek_to_most_recent_keyframe(
            Duration::zero(),
            DemuxerSeekOptions::Force | DemuxerSeekOptions::NeedCodecConfiguration,
        )
        .unwrap();
    assert_eq!(result, DemuxerSeekResult::MovedPosition);
}

#[test]
fn a_reader_that_starts_over_gets_the_keyframe_it_has_read_again() {
    let event_loop = ManuallyPumpedEventLoop::create();
    let clock = stopped_clock_at(Duration::zero());
    let demuxer = create_video_demuxer(&event_loop, &clock);
    let mut reader = create_reader(&demuxer);
    let keyframe_requests = count_keyframe_requests(&demuxer);

    push_video_frame(&demuxer, true, clock.anchor);
    push_video_frame(&demuxer, false, clock.anchor + milliseconds(33));
    push_video_frame(&demuxer, false, clock.anchor + milliseconds(66));
    let keyframe = reader.get_next_sample_for_track().unwrap();
    assert!(keyframe.is_keyframe());
    assert!(!reader.get_next_sample_for_track().unwrap().is_keyframe());

    // The reader's decoder was replaced, and it decodes the group of pictures again from its keyframe.
    start_over(&mut reader);
    let keyframe_again = reader.get_next_sample_for_track().unwrap();
    assert!(keyframe_again.is_keyframe());
    assert!(keyframe_again.new_codec_configuration().is_some());
    assert_eq!(keyframe_again.data(), keyframe.data());
    assert!(!reader.get_next_sample_for_track().unwrap().is_keyframe());
    assert!(!reader.get_next_sample_for_track().unwrap().is_keyframe());
    event_loop.pump();
    assert_eq!(keyframe_requests.load(Ordering::SeqCst), 0);
}

#[test]
fn a_reader_whose_decoder_is_replaced_twice_gets_the_keyframe_it_has_read_each_time() {
    let event_loop = ManuallyPumpedEventLoop::create();
    let clock = stopped_clock_at(Duration::zero());
    let demuxer = create_video_demuxer(&event_loop, &clock);
    let mut reader = create_reader(&demuxer);
    let keyframe_requests = count_keyframe_requests(&demuxer);

    push_video_frame(&demuxer, true, clock.anchor);
    push_video_frame(&demuxer, false, clock.anchor + milliseconds(33));
    for _ in 0..3 {
        let keyframe = reader.get_next_sample_for_track().unwrap();
        assert!(keyframe.is_keyframe());
        assert!(keyframe.new_codec_configuration().is_some());
        assert!(!reader.get_next_sample_for_track().unwrap().is_keyframe());
        start_over(&mut reader);
        event_loop.pump();
        assert_eq!(keyframe_requests.load(Ordering::SeqCst), 0);
    }
}

#[test]
fn a_reader_that_starts_over_after_a_group_of_pictures_with_too_many_frames_gets_a_new_keyframe() {
    let event_loop = ManuallyPumpedEventLoop::create();
    let clock = stopped_clock_at(Duration::zero());
    let demuxer = create_video_demuxer(&event_loop, &clock);
    let mut reader = create_reader(&demuxer);
    let keyframe_requests = count_keyframe_requests(&demuxer);

    let first_captured_at = clock.anchor - Duration::from_seconds(5);
    push_video_frame(&demuxer, true, first_captured_at);
    assert!(reader.get_next_sample_for_track().unwrap().is_keyframe());
    for i in 1..=LiveDemuxer::MAXIMUM_KEPT_READ_VIDEO_FRAMES {
        push_video_frame(&demuxer, false, first_captured_at + milliseconds(i as i64 * 33));
        assert!(!reader.get_next_sample_for_track().unwrap().is_keyframe());
    }

    start_over(&mut reader);
    event_loop.pump();
    assert_eq!(keyframe_requests.load(Ordering::SeqCst), 1);
    push_video_frame(&demuxer, false, clock.anchor);
    push_video_frame(&demuxer, true, clock.anchor + milliseconds(33));
    assert!(reader.get_next_sample_for_track().unwrap().is_keyframe());
}

#[test]
fn a_reader_that_starts_over_after_a_group_of_pictures_with_too_many_bytes_gets_a_new_keyframe() {
    let event_loop = ManuallyPumpedEventLoop::create();
    let clock = stopped_clock_at(Duration::zero());
    let demuxer = create_video_demuxer(&event_loop, &clock);
    let mut reader = create_reader(&demuxer);
    let keyframe_requests = count_keyframe_requests(&demuxer);

    let frame_byte_count = LiveDemuxer::MAXIMUM_KEPT_READ_VIDEO_BYTES / 4;
    push_video_frame(&demuxer, true, clock.anchor);
    for i in 1..=4 {
        push_video_interframe_of_byte_count(&demuxer, frame_byte_count, clock.anchor + milliseconds(i * 33));
    }
    for _ in 0..5 {
        reader.get_next_sample_for_track().unwrap();
    }

    start_over(&mut reader);
    event_loop.pump();
    assert_eq!(keyframe_requests.load(Ordering::SeqCst), 1);
}

#[test]
fn video_let_go_of_before_the_live_position_is_not_read_again() {
    let event_loop = ManuallyPumpedEventLoop::create();
    let clock = advancing_clock_at(Duration::from_seconds(1));
    let demuxer = create_video_demuxer(&event_loop, &clock);
    let mut reader = create_reader(&demuxer);

    let now = MonotonicTime::now();
    push_video_frame(&demuxer, true, now - Duration::from_seconds(2));
    push_video_frame(&demuxer, false, now - milliseconds(1900));
    reader.get_next_sample_for_track().unwrap();
    reader.get_next_sample_for_track().unwrap();

    // The keyframe lets go of the group before it, which was read, and the reader goes on from the keyframe.
    push_video_frame(&demuxer, true, now - Duration::from_seconds(1));
    push_video_frame(&demuxer, false, now - milliseconds(900));
    push_video_frame(&demuxer, false, now - milliseconds(800));
    demuxer.end();
    let keyframe = reader.get_next_sample_for_track().unwrap();
    assert!(keyframe.is_keyframe());
    let keyframe_timestamp = Duration::from_seconds(1) + ((now - Duration::from_seconds(1)) - clock.anchor) + DELAY;
    assert!(keyframe.presentation_timestamp() > keyframe_timestamp - milliseconds(1));
    assert!(keyframe.presentation_timestamp() < keyframe_timestamp + milliseconds(1));
    assert!(!reader.get_next_sample_for_track().unwrap().is_keyframe());
    assert!(!reader.get_next_sample_for_track().unwrap().is_keyframe());
}

#[test]
fn only_video_that_is_not_read_counts_towards_the_queue_limit() {
    let event_loop = ManuallyPumpedEventLoop::create();
    let clock = stopped_clock_at(Duration::zero());
    let demuxer = create_video_demuxer(&event_loop, &clock);
    let mut reader = create_reader(&demuxer);
    let keyframe_requests = count_keyframe_requests(&demuxer);

    let first_captured_at = clock.anchor - Duration::from_seconds(5);
    push_video_frame(&demuxer, true, first_captured_at);
    assert!(reader.get_next_sample_for_track().unwrap().is_keyframe());
    for i in 1..=LiveDemuxer::MAXIMUM_QUEUED_VIDEO_FRAMES {
        push_video_frame(&demuxer, false, first_captured_at + milliseconds(i as i64 * 33));
    }
    demuxer.end();
    event_loop.pump();
    assert_eq!(keyframe_requests.load(Ordering::SeqCst), 0);
    for _ in 0..LiveDemuxer::MAXIMUM_QUEUED_VIDEO_FRAMES {
        assert!(!reader.get_next_sample_for_track().unwrap().is_keyframe());
    }
}

fn push_raw_picture(demuxer: &LiveDemuxer, captured_at: MonotonicTime) {
    let format = RawYUVFormat {
        size: IntSize::new(16, 16),
        ..RawYUVFormat::default()
    };
    let pixels = VideoFramePixels::SharedMemory(AnonymousBuffer::create(1024).unwrap());
    demuxer.push_raw_video_picture(format, captured_at, Arc::new(VideoFrameStorage::new(pixels, 0, None)));
}

#[test]
fn raw_pictures_that_were_read_make_room_for_more_once_past_the_live_position() {
    let event_loop = ManuallyPumpedEventLoop::create();
    let clock = advancing_clock_at(Duration::zero());
    let demuxer = create_video_demuxer(&event_loop, &clock);
    let mut reader = create_reader(&demuxer);

    let first_captured_at = MonotonicTime::now() - DELAY + milliseconds(10);
    for i in 0..LiveDemuxer::MAXIMUM_LIVE_PICTURES {
        push_raw_picture(&demuxer, first_captured_at + Duration::from_microseconds(i as i64));
        reader.get_next_sample_for_track().unwrap();
    }
    std::thread::sleep(std::time::Duration::from_millis(20));

    push_raw_picture(&demuxer, MonotonicTime::now());
    demuxer.end();
    assert!(reader.get_next_sample_for_track().is_ok());
}

#[test]
fn a_reader_that_starts_over_starts_from_the_keyframe_before_the_live_position() {
    let event_loop = ManuallyPumpedEventLoop::create();
    let clock = advancing_clock_at(Duration::from_seconds(1));
    let demuxer = create_video_demuxer(&event_loop, &clock);
    let mut reader = create_reader(&demuxer);

    let now = MonotonicTime::now();
    push_video_frame(&demuxer, true, now - DELAY - milliseconds(200));
    push_video_frame(&demuxer, false, now - DELAY - milliseconds(100));
    push_video_frame(&demuxer, false, now);
    push_video_frame(&demuxer, true, now + milliseconds(100));
    demuxer.end();

    // The frames up to the keyframe after the live position are still to be shown.
    reader
        .seek_to_most_recent_keyframe(Duration::zero(), DemuxerSeekOptions::Force)
        .unwrap();
    assert!(reader.get_next_sample_for_track().unwrap().is_keyframe());
    assert!(!reader.get_next_sample_for_track().unwrap().is_keyframe());
    assert!(!reader.get_next_sample_for_track().unwrap().is_keyframe());
    assert!(reader.get_next_sample_for_track().unwrap().is_keyframe());
}

#[test]
fn a_disabled_video_track_gives_its_black_frame_again_to_a_reader_that_starts_over() {
    let event_loop = ManuallyPumpedEventLoop::create();
    let clock = advancing_clock_at(Duration::from_seconds(1));
    let demuxer = create_video_demuxer(&event_loop, &clock);
    let mut reader = create_reader(&demuxer);
    demuxer.set_enabled(false);
    push_vp8_keyframe_of_size(&demuxer, 64, 36, clock.anchor);
    assert_eq!(
        raw_frame_size(&reader.get_next_sample_for_track().unwrap()),
        Some(IntSize::new(64, 36))
    );
    demuxer.end();

    reader
        .seek_to_most_recent_keyframe(Duration::zero(), DemuxerSeekOptions::Force)
        .unwrap();
    assert_eq!(
        raw_frame_size(&reader.get_next_sample_for_track().unwrap()),
        Some(IntSize::new(64, 36))
    );
}
