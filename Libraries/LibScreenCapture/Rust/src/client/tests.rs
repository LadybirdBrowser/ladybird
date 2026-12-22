/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::connection::scripted_peer::{connections_made, fail_to_connect_with, send_from_server};
use crate::event_loop::testing::pump_until;
use crate::stream::{OpenFailure, StreamState, SurfaceKind};
use crate::test_support::{Event, FRAME_RATE, Recorder, open_stream, stream_opened, stream_size_changed};
use libmedia_rust::limits::MAX_VIDEO_FRAME_DIMENSION;

fn open_and_wait_until_opened(session_id: u64) -> (Rc<CaptureStream>, Rc<Recorder>) {
    let (stream, recorder) = open_stream(session_id);
    stream_opened(stream.id(), SurfaceKind::Monitor);
    assert!(pump_until(|| recorder.event_count() == 1));
    assert_eq!(
        recorder.take_events(),
        [Event::Opened(SurfaceKind::Monitor, FRAME_RATE)]
    );
    (stream, recorder)
}

#[test]
fn a_thread_keeps_its_connection_for_as_long_as_the_server_lives() {
    let first = Client::acquire().unwrap();
    assert!(Rc::ptr_eq(&first, &Client::acquire().unwrap()));
    let (_stream, _recorder) = open_and_wait_until_opened(1);
    assert_eq!(connections_made(), 1);
    assert!(first.is_open());
}

#[test]
fn acquiring_fails_with_the_reason_of_the_transport_factory() {
    fail_to_connect_with("The Browser did not connect a screen capture server");
    assert_eq!(
        Client::acquire().err().as_deref(),
        Some("The Browser did not connect a screen capture server")
    );
    assert!(Client::current_client_of_this_thread().is_none());
}

#[test]
fn a_server_that_names_a_stream_that_was_never_opened_is_hung_up_on() {
    let (stream, recorder) = open_and_wait_until_opened(1);
    stream_opened(2, SurfaceKind::Window);
    assert!(pump_until(|| recorder.event_count() == 1));
    assert_eq!(recorder.take_events(), [Event::Ended]);
    assert_eq!(stream.state(), StreamState::Ended);
    assert!(Client::current_client_of_this_thread().is_none());
}

#[test]
fn a_server_that_says_a_size_of_frames_that_cannot_be_is_hung_up_on() {
    let too_large = MAX_VIDEO_FRAME_DIMENSION + 1;
    let largest = MAX_VIDEO_FRAME_DIMENSION;
    for (width, height) in [(0, 36), (64, 0), (too_large, 36), (64, too_large), (largest, largest)] {
        let (stream, recorder) = open_and_wait_until_opened(1);
        let (opening, opening_recorder) = open_stream(2);
        send_from_server(stream_size_changed(1, 64, 36));
        send_from_server(stream_size_changed(1, width, height));
        assert!(pump_until(|| opening_recorder.event_count() == 1));
        assert_eq!(
            opening_recorder.take_events(),
            [Event::OpenFailed(OpenFailure::ServerGone)]
        );
        assert_eq!(opening.state(), StreamState::OpenFailed(OpenFailure::ServerGone));
        // The first size was said before the server misbehaved, and the stream ended after it.
        assert_eq!(recorder.take_events(), [Event::SizeChanged(64, 36), Event::Ended]);
        assert_eq!(stream.state(), StreamState::Ended);
        assert!(Client::current_client_of_this_thread().is_none());
    }
}

#[test]
fn a_server_that_says_a_frame_rate_that_cannot_be_is_hung_up_on() {
    for frame_rate in [0.0, -30.0, f64::NAN, f64::INFINITY] {
        let (stream, recorder) = open_stream(1);
        crate::connection::scripted_peer::answer_open(
            stream.id(),
            crate::ipc_types::ScreenCapture_OpenResult::Opened(crate::ipc_types::ScreenCapture_StreamInfo {
                kind: SurfaceKind::Monitor,
                frame_rate,
            }),
        );
        assert!(pump_until(|| recorder.event_count() == 1));
        assert_eq!(recorder.take_events(), [Event::OpenFailed(OpenFailure::ServerGone)]);
        assert!(Client::current_client_of_this_thread().is_none());
    }
}
