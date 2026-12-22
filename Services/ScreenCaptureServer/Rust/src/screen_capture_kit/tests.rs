/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::frameworks::CMTime;
use super::picker::{
    DISPLAY_LABEL, PICKER_MODE_SINGLE_DISPLAY, PICKER_MODE_SINGLE_WINDOW, WINDOW_LABEL, label_for, offers,
    picker_modes, selection_error_for_failure_to_start, surface_kind_of_style,
};
use super::stream::host_ticks_to_nanoseconds;
use super::stream_driver::{
    FrameStatus, OutputConfiguration, StreamDriver, StreamPlatform, size_in_pixels, source_end_for_error,
    source_size_of_frame,
};
use crate::backend::{
    FRAME_STORAGE_PER_STREAM, SelectionError, SelectionOptions, SourceEnd, StreamConfiguration, StreamSink, SurfaceKind,
};
use ak::time::{Duration, MonotonicTime};
use libmedia_rust::gfx::Size;
use libmedia_rust::picture_feed::frame_storage::{FrameBuffer, FrameStorage};
use libmedia_rust::picture_feed::picture_format::PictureFormat;
use std::sync::{Arc, Mutex};

fn options(offer_monitors: bool, offer_windows: bool) -> SelectionOptions {
    SelectionOptions {
        offer_monitors,
        offer_windows,
    }
}

fn configuration(max_width: Option<u32>, max_height: Option<u32>, max_frame_rate: Option<f64>) -> StreamConfiguration {
    StreamConfiguration {
        max_width,
        max_height,
        max_frame_rate,
        show_cursor: true,
    }
}

#[test]
fn picker_offers_the_kinds_of_source_that_the_selection_does() {
    assert_eq!(picker_modes(&options(false, true)), PICKER_MODE_SINGLE_WINDOW);
    assert_eq!(picker_modes(&options(true, false)), PICKER_MODE_SINGLE_DISPLAY);
    assert_eq!(
        picker_modes(&options(true, true)),
        PICKER_MODE_SINGLE_WINDOW | PICKER_MODE_SINGLE_DISPLAY
    );
}

#[test]
fn content_filter_captures_a_window_or_a_display() {
    assert_eq!(surface_kind_of_style(1), Some(SurfaceKind::Window));
    assert_eq!(surface_kind_of_style(2), Some(SurfaceKind::Monitor));
    // No style, and an application, which the picker is never asked to offer.
    assert_eq!(surface_kind_of_style(0), None);
    assert_eq!(surface_kind_of_style(3), None);

    assert!(offers(&options(true, false), SurfaceKind::Monitor));
    assert!(!offers(&options(true, false), SurfaceKind::Window));
    assert!(offers(&options(false, true), SurfaceKind::Window));
}

#[test]
fn picker_that_fails_to_start_fails_the_selection_by_why() {
    assert_eq!(
        selection_error_for_failure_to_start(true, -3801),
        SelectionError::CancelledByUser
    );
    assert_eq!(
        selection_error_for_failure_to_start(true, -3803),
        SelectionError::NotAvailable
    );
    assert_eq!(
        selection_error_for_failure_to_start(true, -3823),
        SelectionError::NotAvailable
    );
    assert_eq!(
        selection_error_for_failure_to_start(true, -3802),
        SelectionError::Failed
    );
    assert_eq!(
        selection_error_for_failure_to_start(false, -3801),
        SelectionError::Failed
    );
}

#[test]
fn source_is_labelled_by_its_window_title_or_application() {
    let some = |text: &str| Some(text.to_string());
    assert_eq!(label_for(SurfaceKind::Window, some("Inbox"), some("Mail")), "Inbox");
    assert_eq!(label_for(SurfaceKind::Window, some("  "), some("Mail")), "Mail");
    assert_eq!(label_for(SurfaceKind::Window, None, some("Mail")), "Mail");
    assert_eq!(label_for(SurfaceKind::Window, None, some("")), WINDOW_LABEL);
    assert_eq!(label_for(SurfaceKind::Window, None, None), WINDOW_LABEL);
    assert_eq!(
        label_for(SurfaceKind::Monitor, some("Inbox"), some("Mail")),
        DISPLAY_LABEL
    );
}

#[test]
fn frame_status_is_read_as_screen_capture_kit_numbers_it() {
    let statuses: Vec<_> = (0..=6).map(FrameStatus::from_raw).collect();
    assert_eq!(
        statuses,
        [
            Some(FrameStatus::Complete),
            Some(FrameStatus::Idle),
            Some(FrameStatus::Blank),
            Some(FrameStatus::Suspended),
            Some(FrameStatus::Started),
            Some(FrameStatus::Stopped),
            None,
        ]
    );
    assert_eq!(FrameStatus::from_raw(-1), None);
}

#[test]
fn stream_that_the_system_stops_ends_by_why() {
    assert_eq!(source_end_for_error(true, -3817), SourceEnd::StoppedBySystem);
    assert_eq!(source_end_for_error(true, -3821), SourceEnd::StoppedBySystem);
    assert_eq!(source_end_for_error(true, -3815), SourceEnd::Gone);
    assert_eq!(source_end_for_error(true, -3813), SourceEnd::Gone);
    assert_eq!(source_end_for_error(true, -3814), SourceEnd::Gone);
    assert_eq!(source_end_for_error(true, -3811), SourceEnd::Failed);
    assert_eq!(source_end_for_error(false, -3817), SourceEnd::Failed);
}

#[test]
fn source_is_measured_in_pixels() {
    assert_eq!(size_in_pixels(1512.0, 982.0, 2.0), Some(Size::new(3024, 1964)));
    assert_eq!(size_in_pixels(0.2, 0.0, 1.0), Some(Size::new(1, 1)));
    assert_eq!(size_in_pixels(-10.0, 10.0, 1.0), None);
    assert_eq!(size_in_pixels(f64::NAN, 10.0, 1.0), None);
    assert_eq!(size_in_pixels(100_000.0, 10.0, 1.0), None);

    // A window of 1000 by 800 points on a display of two pixels a point, which the stream scales to half its size.
    assert_eq!(
        source_size_of_frame(500.0, 400.0, 0.5, 2.0),
        Some(Size::new(2000, 1600))
    );
    assert_eq!(
        source_size_of_frame(1000.0, 800.0, 1.0, 1.0),
        Some(Size::new(1000, 800))
    );
    assert_eq!(source_size_of_frame(500.0, 400.0, 0.0, 2.0), None);
    assert_eq!(source_size_of_frame(500.0, 400.0, f64::INFINITY, 2.0), None);
}

#[test]
fn frame_interval_is_exact_at_the_rates_of_video() {
    let interval = |frame_rate| CMTime::frame_interval_at(frame_rate);
    assert_eq!(
        interval(30.0),
        CMTime {
            value: 1000,
            timescale: 30_000,
            flags: 1,
            epoch: 0,
        }
    );
    assert_eq!(interval(29.97).timescale, 29_970);
    assert_eq!(interval(60.0).timescale, 60_000);
}

#[test]
fn host_ticks_are_converted_by_the_timebase() {
    // Apple silicon counts 24 million ticks a second, and Intel counts nanoseconds.
    assert_eq!(host_ticks_to_nanoseconds(24, 125, 3), 1000);
    assert_eq!(host_ticks_to_nanoseconds(1000, 1, 1), 1000);
    assert_eq!(host_ticks_to_nanoseconds(1000, 1, 0), 0);
    assert_eq!(host_ticks_to_nanoseconds(u64::MAX, 125, 3), i64::MAX);
}

#[derive(Debug, PartialEq)]
enum SinkEvent {
    Frame { captured_at: MonotonicTime },
    Muted(bool),
    Ended(SourceEnd),
}

#[derive(Default)]
struct RecordingSink(Mutex<Vec<SinkEvent>>);

impl RecordingSink {
    fn take(&self) -> Vec<SinkEvent> {
        std::mem::take(&mut *self.0.lock().unwrap())
    }
}

impl StreamSink for RecordingSink {
    fn frame_captured(&self, _frame: FrameBuffer, captured_at: MonotonicTime, _send_at: MonotonicTime) {
        self.0.lock().unwrap().push(SinkEvent::Frame { captured_at });
    }

    fn muted_changed(&self, muted: bool) {
        self.0.lock().unwrap().push(SinkEvent::Muted(muted));
    }

    fn ended(&self, end: SourceEnd) {
        self.0.lock().unwrap().push(SinkEvent::Ended(end));
    }
}

#[derive(Default)]
struct FakePlatform(Mutex<Vec<OutputConfiguration>>);

impl FakePlatform {
    fn take_requests(&self) -> Vec<OutputConfiguration> {
        std::mem::take(&mut *self.0.lock().unwrap())
    }
}

impl StreamPlatform for FakePlatform {
    fn request_output(&self, output: OutputConfiguration) {
        self.0.lock().unwrap().push(output);
    }
}

struct DrivenStream {
    driver: StreamDriver<FakePlatform>,
    sink: Arc<RecordingSink>,
    storage: FrameStorage,
    started_at: MonotonicTime,
}

impl DrivenStream {
    fn new(configuration: &StreamConfiguration, source_size: Size<u32>) -> Self {
        let sink = Arc::new(RecordingSink::default());
        Self {
            driver: StreamDriver::new(configuration, source_size, sink.clone(), FakePlatform::default()),
            sink,
            storage: FrameStorage::new(PictureFormat::SRGB_I420, FRAME_STORAGE_PER_STREAM),
            started_at: MonotonicTime::now(),
        }
    }

    fn frame(&self, status: FrameStatus, source_size: Option<Size<u32>>) -> MonotonicTime {
        let captured_at = self.started_at + Duration::from_milliseconds(100);
        // Each frame is dropped by the sink, which leaves the storage of the stream free for the next.
        self.driver.frame_arrived(status, source_size, captured_at, || {
            Some(self.storage.take(Size::new(2, 2)).unwrap())
        });
        captured_at
    }

    fn requests(&self) -> Vec<OutputConfiguration> {
        self.driver.platform().take_requests()
    }
}

fn output(width: u32, height: u32, frame_rate: f64) -> OutputConfiguration {
    OutputConfiguration {
        size: Size::new(width, height),
        frame_rate,
        shows_cursor: true,
    }
}

#[test]
fn stream_starts_with_the_whole_source_scaled_to_its_maximum() {
    let stream = DrivenStream::new(&configuration(Some(1920), None, None), Size::new(3024, 1964));
    assert_eq!(stream.driver.requested_output(), output(1920, 1246, 30.0));
    let stream = DrivenStream::new(&configuration(None, None, Some(120.0)), Size::new(801, 601));
    assert_eq!(stream.driver.requested_output(), output(800, 600, 60.0));
    assert!(stream.requests().is_empty());
}

#[test]
fn complete_and_first_frames_reach_the_sink() {
    let stream = DrivenStream::new(&configuration(None, None, Some(25.0)), Size::new(800, 600));
    let complete_frame_captured_at = stream.frame(FrameStatus::Complete, Some(Size::new(800, 600)));
    let first_frame_captured_at = stream.frame(FrameStatus::Started, None);
    let frame = |captured_at| SinkEvent::Frame { captured_at };
    assert_eq!(
        stream.sink.take(),
        [frame(complete_frame_captured_at), frame(first_frame_captured_at)]
    );
    assert!(stream.requests().is_empty());
}

#[test]
fn idle_frame_tells_nothing() {
    let stream = DrivenStream::new(&configuration(None, None, None), Size::new(800, 600));
    stream.frame(FrameStatus::Idle, None);
    assert!(stream.sink.take().is_empty());
}

#[test]
fn source_that_shows_nothing_mutes_the_stream_until_it_shows_something() {
    let stream = DrivenStream::new(&configuration(None, None, None), Size::new(800, 600));
    stream.frame(FrameStatus::Blank, None);
    stream.frame(FrameStatus::Suspended, None);
    stream.frame(FrameStatus::Idle, None);
    assert_eq!(stream.sink.take(), [SinkEvent::Muted(true)]);

    let captured_at = stream.frame(FrameStatus::Complete, None);
    assert_eq!(
        stream.sink.take(),
        [SinkEvent::Muted(false), SinkEvent::Frame { captured_at }]
    );
}

#[test]
fn frame_without_pixels_neither_unmutes_nor_reaches_the_sink() {
    let stream = DrivenStream::new(&configuration(None, None, None), Size::new(800, 600));
    stream.frame(FrameStatus::Blank, None);
    stream
        .driver
        .frame_arrived(FrameStatus::Complete, None, MonotonicTime::now(), || None);
    assert_eq!(stream.sink.take(), [SinkEvent::Muted(true)]);
}

#[test]
fn windows_that_close_and_open_again_mute_and_unmute_the_stream() {
    let stream = DrivenStream::new(&configuration(None, None, None), Size::new(800, 600));
    stream.driver.activity_changed(false);
    stream.driver.activity_changed(false);
    stream.driver.activity_changed(true);
    assert_eq!(stream.sink.take(), [SinkEvent::Muted(true), SinkEvent::Muted(false)]);
}

#[test]
fn stopped_frame_ends_the_stream_once() {
    let stream = DrivenStream::new(&configuration(None, None, None), Size::new(800, 600));
    stream.frame(FrameStatus::Stopped, None);
    stream.frame(FrameStatus::Complete, None);
    stream.driver.source_ended(SourceEnd::Gone);
    stream.driver.activity_changed(false);
    assert_eq!(stream.sink.take(), [SinkEvent::Ended(SourceEnd::StoppedBySystem)]);
}

#[test]
fn source_ends_once() {
    let stream = DrivenStream::new(&configuration(None, None, None), Size::new(800, 600));
    stream.driver.source_ended(SourceEnd::Gone);
    stream.driver.source_ended(SourceEnd::Failed);
    assert_eq!(stream.sink.take(), [SinkEvent::Ended(SourceEnd::Gone)]);
}

#[test]
fn stopped_stream_tells_the_sink_nothing_and_asks_nothing() {
    let stream = DrivenStream::new(&configuration(None, None, None), Size::new(800, 600));
    stream.driver.stop();
    stream.frame(FrameStatus::Complete, Some(Size::new(1600, 1200)));
    stream.frame(FrameStatus::Blank, None);
    stream.driver.activity_changed(false);
    stream.driver.source_ended(SourceEnd::Gone);
    assert!(stream.sink.take().is_empty());
    assert!(stream.requests().is_empty());
}

#[test]
fn stream_that_stops_while_a_frame_is_copied_tells_the_sink_nothing() {
    let stream = DrivenStream::new(&configuration(None, None, None), Size::new(800, 600));
    stream.frame(FrameStatus::Blank, None);
    assert_eq!(stream.sink.take(), [SinkEvent::Muted(true)]);
    stream
        .driver
        .frame_arrived(FrameStatus::Complete, None, MonotonicTime::now(), || {
            stream.driver.stop();
            Some(stream.storage.take(Size::new(2, 2)).unwrap())
        });
    assert!(stream.sink.take().is_empty());
    assert_eq!(stream.storage.frames_out(), 0);
}

#[test]
fn source_that_is_resized_is_captured_whole_at_its_new_size() {
    let stream = DrivenStream::new(&configuration(Some(1280), Some(720), None), Size::new(800, 600));
    assert_eq!(stream.driver.requested_output(), output(800, 600, 30.0));

    // The window grows past the maximum, so it is scaled down to fit it, keeping its aspect ratio.
    stream.frame(FrameStatus::Complete, Some(Size::new(1600, 1200)));
    assert_eq!(stream.requests(), [output(960, 720, 30.0)]);
    // Frames that ScreenCaptureKit made before it was reconfigured say the same size, which it was asked for already.
    stream.frame(FrameStatus::Complete, Some(Size::new(1600, 1200)));
    stream.frame(FrameStatus::Idle, Some(Size::new(1600, 1200)));
    assert!(stream.requests().is_empty());

    // A source of the same aspect ratio that is larger still comes to the same output.
    stream.frame(FrameStatus::Complete, Some(Size::new(3200, 2400)));
    assert!(stream.requests().is_empty());

    // The window shrinks below the maximum, which it is never scaled up to.
    stream.frame(FrameStatus::Complete, Some(Size::new(640, 480)));
    assert_eq!(stream.requests(), [output(640, 480, 30.0)]);
    assert_eq!(stream.driver.requested_output(), output(640, 480, 30.0));
    assert_eq!(stream.sink.take().len(), 4);
}

#[test]
fn stream_without_a_cursor_asks_for_frames_without_it() {
    let mut without_cursor = configuration(Some(640), None, Some(15.0));
    without_cursor.show_cursor = false;
    let stream = DrivenStream::new(&without_cursor, Size::new(1280, 720));
    assert_eq!(
        stream.driver.requested_output(),
        OutputConfiguration {
            shows_cursor: false,
            ..output(640, 360, 15.0)
        }
    );
}
