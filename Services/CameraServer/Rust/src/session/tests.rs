/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::conversion::{MAXIMUM_PICTURE_DIMENSION, PixelFormat, RawFrame};
use crate::input::BUFFER_COUNT;
use libcore_rust::test_support::{ManuallyPumpedEventLoop, TEST_TIME_LIMIT, TimeLimit};
use libipc_rust::wire::EndpointMessage;
use libmedia_rust::ipc_types::picture_feed_server::messages::ReleaseFrame;
use libmedia_rust::picture_feed::i420_planes::tight_i420_layout;
use libmedia_rust::picture_feed::picture_format::{PictureColor, PictureLayout};
use libmedia_rust::test_support::picture_feed::PictureFeedReader;

const WIDTH: u32 = 4;
const HEIGHT: u32 = 2;
const MILLISECOND: i64 = 1_000_000;

fn at(nanoseconds: i64) -> MonotonicTime {
    MonotonicTime::from_nanoseconds(nanoseconds)
}

// The time of the frame of that number from a camera of the rate.
fn frame_time(frame: i64, frame_rate: i64) -> i64 {
    frame * 1_000_000_000 / frame_rate
}

#[derive(Default)]
struct TestClient {
    ready: RefCell<Vec<(Size<u32>, u32)>>,
    ended: RefCell<Vec<CaptureFailure>>,
    on_ended: RefCell<Option<Box<dyn FnOnce()>>>,
}

impl SessionClient for TestClient {
    fn ready(&self, picture_size: Size<u32>, frame_rate: u32) {
        self.ready.borrow_mut().push((picture_size, frame_rate));
    }

    fn ended(&self, failure: CaptureFailure) {
        self.ended.borrow_mut().push(failure);
        if let Some(on_ended) = self.on_ended.take() {
            on_ended();
        }
    }
}

struct Harness {
    event_loop: Arc<ManuallyPumpedEventLoop>,
    client: Rc<TestClient>,
    session: Option<Rc<CaptureSession>>,
    input: Arc<FrameInput>,
    camera_size: Size<u32>,
}

impl Harness {
    fn new(request: StreamRequest) -> Self {
        let event_loop = ManuallyPumpedEventLoop::create();
        let client = Rc::new(TestClient::default());
        let session = CaptureSession::create(event_loop.handle(), request, client.clone());
        Self {
            input: session.input(),
            event_loop,
            client,
            session: Some(session),
            camera_size: Size::new(WIDTH, HEIGHT),
        }
    }

    // A session whose camera opened with pictures of the test's size at 30 fps, and its reader.
    fn open_with_reader(request: StreamRequest) -> (Self, PictureFeedReader) {
        let mut harness = Self::new(request);
        harness.open(WIDTH, HEIGHT, 30);
        let reader = harness.attach_reader();
        (harness, reader)
    }

    fn session(&self) -> &Rc<CaptureSession> {
        self.session.as_ref().unwrap()
    }

    // Runs what the input posted, and what that posts in turn.
    fn run(&self) {
        while self.event_loop.pump() != 0 {}
    }

    fn open(&mut self, width: u32, height: u32, frame_rate: u32) {
        self.camera_size = Size::new(width, height);
        self.input.format_decided(width, height, frame_rate);
        self.run();
    }

    fn deliver_pixels(&self, size: Size<u32>, pixels: &[u8], captured_at: i64) {
        self.input.frame_arrived(
            &RawFrame {
                format: PixelFormat::I420,
                width: size.width(),
                height: size.height(),
                data: pixels,
                bytes_per_row: size.width() as usize,
            },
            at(captured_at),
        );
    }

    fn deliver_frame_of(&self, size: Size<u32>, luma: u8, captured_at: i64) {
        let layout = tight_i420_layout(size).unwrap();
        let mut pixels = vec![luma; layout.byte_count];
        pixels[layout.u_offset..].fill(128);
        self.deliver_pixels(size, &pixels, captured_at);
    }

    fn deliver_at(&self, luma: u8, captured_at: i64) {
        self.deliver_frame_of(self.camera_size, luma, captured_at);
    }

    fn deliver(&self, luma: u8) {
        self.deliver_at(luma, 0);
    }

    // A frame that cannot be converted, as its planes are cut short.
    fn deliver_truncated_at(&self, captured_at: i64) {
        self.deliver_pixels(self.camera_size, &[0], captured_at);
    }

    fn attach_reader(&self) -> PictureFeedReader {
        let (transport, reader_handle) = Transport::create_paired().unwrap();
        self.session().attach_reader(transport);
        let mut reader = PictureFeedReader::new(Transport::from_handle(reader_handle).unwrap());
        self.read(&mut reader);
        reader
    }

    // Takes what the session sent the reader so far, once what was posted on the loop has run.
    fn read(&self, reader: &mut PictureFeedReader) {
        self.run();
        if let Some(session) = &self.session {
            session.flush_reader();
        }
        reader.read_arrived();
    }

    fn wait_until_let_go_of(&self, reader: &mut PictureFeedReader) {
        let time_limit = TimeLimit::start();
        while !reader.is_disconnected {
            assert!(!time_limit.has_passed(), "the session holds on to the reader");
            self.read(reader);
        }
    }

    fn wait_until_frames_out_are(&self, frame_count: usize) {
        assert!(
            self.event_loop
                .pump_until(|| self.input.frames_out() == frame_count, TEST_TIME_LIMIT),
            "{} frames are out, not {frame_count}",
            self.input.frames_out()
        );
    }

    // Delivers each frame with nothing else held, and returns the times of those the reader got.
    fn capture_times_kept(&self, reader: &mut PictureFeedReader, capture_times: &[i64]) -> Vec<i64> {
        let mut kept = Vec::new();
        for &captured_at in capture_times {
            self.deliver_at(1, captured_at);
            self.read(reader);
            for frame in std::mem::take(&mut reader.frames) {
                kept.push(frame.captured_at.nanoseconds());
                reader.release(frame.frame_id);
            }
            self.wait_until_frames_out_are(0);
        }
        kept
    }

    fn ready(&self) -> Vec<(Size<u32>, u32)> {
        self.client.ready.borrow().clone()
    }

    fn ended(&self) -> Vec<CaptureFailure> {
        self.client.ended.borrow().clone()
    }
}

#[test]
fn the_owner_hears_of_the_stream_once_the_camera_says_its_size() {
    let mut harness = Harness::new(StreamRequest::default());
    harness.input.format_decided(WIDTH, HEIGHT, 30);
    assert!(harness.ready().is_empty());
    harness.run();
    assert_eq!(harness.ready(), [(Size::new(WIDTH, HEIGHT), 30)]);

    let reader = harness.attach_reader();
    let start = &reader.starts[0];
    assert_eq!(
        (start.width, start.height, start.layout, start.color, start.pitch),
        (WIDTH, HEIGHT, PictureLayout::I420, PictureColor::Unspecified, 0)
    );
    assert_eq!(reader.buffers.len(), BUFFER_COUNT);
    for buffer in &reader.buffers {
        assert!(buffer.len() >= tight_i420_layout(Size::new(WIDTH, HEIGHT)).unwrap().byte_count);
    }

    harness.open(WIDTH, HEIGHT, 30);
    assert_eq!(harness.ready().len(), 1);
    assert!(harness.ended().is_empty());
}

#[test]
fn a_frame_lands_in_a_buffer_the_reader_is_not_reading() {
    let (harness, mut reader) = Harness::open_with_reader(StreamRequest::default());
    for luma in 1..=BUFFER_COUNT as u8 {
        harness.deliver(luma);
    }
    harness.read(&mut reader);
    let mut buffer_indices: Vec<u32> = reader.frames.iter().map(|frame| frame.buffer_index).collect();
    buffer_indices.sort_unstable();
    assert_eq!(buffer_indices, [0, 1, 2]);
    let lumas: Vec<u8> = reader.frames.iter().map(|frame| reader.first_sample(frame)).collect();
    assert_eq!(lumas, [1, 2, 3]);

    // With every buffer held, a frame is dropped and overwrites none of them.
    harness.deliver(9);
    harness.read(&mut reader);
    assert_eq!(reader.frames.len(), 3);
    assert_eq!(harness.input.frames_out(), 3);
    let lumas: Vec<u8> = reader.frames.iter().map(|frame| reader.first_sample(frame)).collect();
    assert_eq!(lumas, [1, 2, 3]);

    let (released_frame_id, released_buffer_index) = (reader.frames[1].frame_id, reader.frames[1].buffer_index);
    reader.release(released_frame_id);
    // A release of a frame that was not lent, or was released already, changes nothing.
    reader.release(released_frame_id);
    reader.release(99);
    harness.wait_until_frames_out_are(2);
    harness.deliver(10);
    harness.read(&mut reader);
    let latest = reader.frames.last().unwrap();
    assert_eq!(latest.buffer_index, released_buffer_index);
    assert_eq!(latest.frame_id, 4);
    assert_eq!(reader.first_sample(latest), 10);
}

#[test]
fn a_frame_before_the_size_or_of_another_size_is_dropped() {
    let mut harness = Harness::new(StreamRequest::default());
    harness.deliver(1);
    harness.run();
    assert_eq!(harness.input.frames_out(), 0);

    harness.open(WIDTH, HEIGHT, 30);
    let mut reader = harness.attach_reader();
    harness.deliver_frame_of(Size::new(WIDTH / 2, HEIGHT), 1, 0);
    assert_eq!(harness.input.frames_out(), 0);
    harness.read(&mut reader);
    assert!(reader.frames.is_empty());
    assert!(harness.ended().is_empty());
}

#[test]
fn a_camera_that_changes_its_size_ends_the_stream_once() {
    let (harness, mut reader) = Harness::open_with_reader(StreamRequest::default());
    harness.input.format_decided(WIDTH * 2, HEIGHT, 30);
    harness.deliver(1);
    harness.input.ended(CaptureFailure::DeviceUnavailable);
    harness.input.format_decided(WIDTH, HEIGHT, 30);
    harness.read(&mut reader);
    assert_eq!(harness.ready().len(), 1);
    assert_eq!(harness.ended(), [CaptureFailure::DeviceUnavailable]);
    assert!(reader.frames.is_empty());
}

#[test]
fn a_size_that_cannot_be_used_ends_the_stream_before_it_is_ready() {
    for (width, height) in [(0, HEIGHT), (WIDTH, 0), (MAXIMUM_PICTURE_DIMENSION + 1, HEIGHT)] {
        let mut harness = Harness::new(StreamRequest::default());
        harness.open(width, height, 30);
        assert!(harness.ready().is_empty());
        assert_eq!(harness.ended(), [CaptureFailure::DeviceUnavailable]);
    }
}

#[test]
fn a_camera_that_fails_says_why_once() {
    for failure in [CaptureFailure::Refused, CaptureFailure::DeviceUnavailable] {
        let harness = Harness::new(StreamRequest::default());
        harness.input.ended(failure);
        harness.input.ended(CaptureFailure::DeviceUnavailable);
        harness.run();
        assert_eq!(harness.ended(), [failure]);
    }

    // A camera that ends once open says so the same way, and its owner tells it from a failure to open.
    let mut harness = Harness::new(StreamRequest::default());
    harness.open(WIDTH, HEIGHT, 30);
    harness.input.ended(CaptureFailure::DeviceUnavailable);
    harness.run();
    assert_eq!(harness.ready().len(), 1);
    assert_eq!(harness.ended(), [CaptureFailure::DeviceUnavailable]);
}

#[test]
fn a_closed_session_says_nothing_more() {
    let (harness, mut reader) = Harness::open_with_reader(StreamRequest::default());
    let other = Harness::new(StreamRequest::default());
    other.input.format_decided(WIDTH, HEIGHT, 30);

    harness.deliver(1);
    harness.input.ended(CaptureFailure::DeviceUnavailable);
    other.input.ended(CaptureFailure::DeviceUnavailable);
    // Everything above is still on its way to the owners when they close their sessions.
    harness.session().close();
    harness.session().close();
    other.session().close();
    harness.read(&mut reader);
    other.run();
    assert!(reader.frames.is_empty());
    assert!(harness.ended().is_empty());
    assert!(other.ready().is_empty());
    assert!(other.ended().is_empty());
    assert_eq!(harness.input.frames_out(), 0);

    // The input of a closed session takes nothing more, and the reader was let go of.
    harness.deliver(2);
    assert_eq!(harness.input.frames_out(), 0);
    harness.wait_until_let_go_of(&mut reader);
    assert!(reader.frames.is_empty());
}

#[test]
fn a_session_closed_and_destroyed_from_its_own_end_goes_quietly() {
    let (mut harness, _reader) = Harness::open_with_reader(StreamRequest::default());
    let session = Rc::new(RefCell::new(harness.session.take()));
    let session_of_callback = session.clone();
    *harness.client.on_ended.borrow_mut() = Some(Box::new(move || {
        let session = session_of_callback.borrow_mut().take().unwrap();
        session.close();
        drop(session);
    }));
    harness.deliver(1);
    harness.input.ended(CaptureFailure::DeviceUnavailable);
    harness.run();
    assert_eq!(harness.ended(), [CaptureFailure::DeviceUnavailable]);
    assert!(session.borrow().is_none());

    // The backend may still call the input, which outlives the session.
    harness.deliver(2);
    harness.input.ended(CaptureFailure::DeviceUnavailable);
    harness.run();
    assert_eq!(harness.input.frames_out(), 0);
    assert_eq!(harness.ended().len(), 1);
}

#[test]
fn pictures_larger_than_asked_for_are_scaled_down() {
    let mut harness = Harness::new(StreamRequest {
        width: 4,
        height: 2,
        ..StreamRequest::default()
    });
    harness.open(8, 8, 30);
    assert_eq!(harness.ready(), [(Size::new(4, 2), 30)]);
    let mut reader = harness.attach_reader();
    assert_eq!((reader.starts[0].width, reader.starts[0].height), (4, 2));
    harness.deliver(99);
    harness.read(&mut reader);
    let picture = reader.picture(&reader.frames[0]);
    let layout = tight_i420_layout(Size::new(4, 2)).unwrap();
    assert!(picture[..layout.u_offset].iter().all(|&sample| sample == 99));
    assert!(picture[layout.u_offset..].iter().all(|&sample| sample == 128));
}

#[test]
fn frames_faster_than_asked_for_are_dropped() {
    let (harness, mut reader) = Harness::open_with_reader(StreamRequest {
        frame_rate: 15,
        ..StreamRequest::default()
    });
    assert_eq!(harness.ready()[0].1, 15);
    let capture_times: Vec<i64> = (0..30).map(|frame| frame_time(frame, 30)).collect();
    let kept = harness.capture_times_kept(&mut reader, &capture_times);
    let expected: Vec<i64> = (0..30).step_by(2).map(|frame| frame_time(frame, 30)).collect();
    assert_eq!(kept, expected);
}

#[test]
fn a_camera_no_faster_than_asked_for_keeps_its_frames() {
    let (harness, mut reader) = Harness::open_with_reader(StreamRequest {
        frame_rate: 60,
        ..StreamRequest::default()
    });
    assert_eq!(harness.ready()[0].1, 30);
    let capture_times: Vec<i64> = (0..3).map(|frame| frame_time(frame, 30)).collect();
    assert_eq!(harness.capture_times_kept(&mut reader, &capture_times), capture_times);
}

#[test]
fn frames_a_little_early_are_kept_and_a_stall_is_not_made_up_for() {
    let (harness, mut reader) = Harness::open_with_reader(StreamRequest {
        frame_rate: 15,
        ..StreamRequest::default()
    });
    // Due every 66.7 ms, and early by up to a quarter of that: 55 ms is close enough, and 110 ms is not.
    let kept = harness.capture_times_kept(
        &mut reader,
        &[0, 55 * MILLISECOND, 110 * MILLISECOND, 120 * MILLISECOND],
    );
    assert_eq!(kept, [0, 55 * MILLISECOND, 120 * MILLISECOND]);

    // A stall moves the next frame's time to the end of the stall, so the frames after it are not all kept to catch up.
    let stall_end = 1000 * MILLISECOND;
    let after_stall: Vec<i64> = (0..6).map(|frame| stall_end + frame_time(frame, 30)).collect();
    let kept = harness.capture_times_kept(&mut reader, &after_stall);
    assert_eq!(kept, [after_stall[0], after_stall[1], after_stall[2], after_stall[4]]);
}

#[test]
fn a_camera_that_changes_its_rate_is_paced_to_it_and_announced_once() {
    let mut harness = Harness::new(StreamRequest {
        frame_rate: 15,
        ..StreamRequest::default()
    });
    harness.open(WIDTH, HEIGHT, 10);
    assert_eq!(harness.ready(), [(Size::new(WIDTH, HEIGHT), 10)]);
    let mut reader = harness.attach_reader();
    let slow: Vec<i64> = (0..3).map(|frame| frame_time(frame, 10)).collect();
    assert_eq!(harness.capture_times_kept(&mut reader, &slow), slow);

    harness.open(WIDTH, HEIGHT, 30);
    assert_eq!(harness.ready().len(), 1);
    let start = frame_time(3, 10);
    let fast: Vec<i64> = (0..4).map(|frame| start + frame_time(frame, 30)).collect();
    assert_eq!(harness.capture_times_kept(&mut reader, &fast), [fast[0], fast[2]]);
}

#[test]
fn a_frame_that_cannot_be_converted_gives_its_buffer_back_and_spends_its_turn() {
    let (harness, mut reader) = Harness::open_with_reader(StreamRequest {
        frame_rate: 15,
        ..StreamRequest::default()
    });
    harness.deliver_truncated_at(0);
    assert_eq!(harness.input.frames_out(), 0);
    harness.read(&mut reader);
    assert!(reader.frames.is_empty());

    let kept = harness.capture_times_kept(&mut reader, &[frame_time(1, 30), frame_time(2, 30)]);
    assert_eq!(kept, [frame_time(2, 30)]);
}

#[test]
fn a_reader_that_goes_gives_its_frames_back_and_no_more_are_made() {
    let (harness, mut reader) = Harness::open_with_reader(StreamRequest::default());
    harness.deliver(1);
    harness.deliver(2);
    harness.read(&mut reader);
    assert_eq!(reader.frames.len(), 2);
    reader.transport.close();
    harness.wait_until_frames_out_are(0);

    // Without a reader a frame is not converted, so it takes no buffer even for a moment.
    harness.deliver(3);
    assert_eq!(harness.input.frames_out(), 0);

    // A replacement gets the buffers and the next frame, without the camera opening again.
    let mut replacement = harness.attach_reader();
    assert_eq!(replacement.starts.len(), 1);
    assert_eq!(replacement.buffers.len(), BUFFER_COUNT);
    harness.deliver(4);
    harness.read(&mut replacement);
    assert_eq!(replacement.frames.len(), 1);
    assert_eq!(replacement.frames[0].frame_id, 1);
    assert_eq!(replacement.first_sample(&replacement.frames[0]), 4);
    assert_eq!(harness.ready().len(), 1);
}

#[test]
fn a_detached_reader_is_let_go_of_and_gets_nothing_more() {
    let (harness, mut reader) = Harness::open_with_reader(StreamRequest::default());
    harness.deliver(1);
    harness.read(&mut reader);
    assert_eq!(reader.frames.len(), 1);
    harness.deliver(2);
    harness.session().detach_reader();
    harness.wait_until_let_go_of(&mut reader);
    assert_eq!(reader.frames.len(), 1);
    assert_eq!(harness.input.frames_out(), 0);
    harness.deliver(3);
    assert_eq!(harness.input.frames_out(), 0);
}

#[test]
fn a_frame_on_its_way_to_a_replaced_reader_and_a_late_release_from_it_change_nothing() {
    let mut harness = Harness::new(StreamRequest::default());
    harness.open(WIDTH, HEIGHT, 30);
    let mut old_reader = harness.attach_reader();
    harness.deliver(1);
    harness.read(&mut old_reader);
    assert_eq!(old_reader.frames[0].frame_id, 1);

    // This frame is made for the old reader, and is still on its way when the new one takes its place.
    harness.deliver(2);
    assert_eq!(harness.input.frames_out(), 2);
    let mut new_reader = harness.attach_reader();
    assert!(new_reader.frames.is_empty());
    harness.wait_until_frames_out_are(0);

    harness.deliver(3);
    harness.read(&mut new_reader);
    assert_eq!(new_reader.frames.len(), 1);
    assert_eq!(new_reader.frames[0].frame_id, 1);
    assert_eq!(harness.input.frames_out(), 1);

    // The old reader releases its frame of the same id, which is no release of the new reader's.
    let _ = old_reader
        .transport
        .post_message(ReleaseFrame { frame_id: 1 }.encode_message().unwrap().0, Vec::new());
    harness.run();
    assert_eq!(harness.input.frames_out(), 1);
    new_reader.release(1);
    harness.wait_until_frames_out_are(0);
}

#[test]
fn a_reader_of_a_stream_that_is_not_ready_is_let_go_of() {
    let harness = Harness::new(StreamRequest::default());
    let mut reader = harness.attach_reader();
    harness.wait_until_let_go_of(&mut reader);
    assert!(reader.starts.is_empty());
}
