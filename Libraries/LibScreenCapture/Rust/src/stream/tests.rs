/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::connection::scripted_peer::{
    connect_again, connections_made, disconnect_server, fail_to_connect_with, send_from_server, take_posted,
    take_posted_message_ids,
};
use crate::event_loop::testing::{pump, pump_until};
use crate::ipc_types::{screen_capture_client, screen_capture_server::messages};
use crate::test_support::{
    Event, FRAME_RATE, Recorder, configuration, open_stream, reader_and_writer, reader_hears_writer, stream_opened,
    stream_size_changed,
};
use libipc_rust::wire::EndpointMessage;

fn open_and_wait_until_opened(session_id: u64) -> (Rc<CaptureStream>, Rc<Recorder>) {
    let (stream, recorder) = open_stream(session_id);
    assert_eq!(take_posted_message_ids(), [messages::OpenStream::MESSAGE_ID]);
    send_from_server(stream_opened(stream.id(), SurfaceKind::Monitor));
    assert!(pump_until(|| recorder.event_count() == 1));
    assert_eq!(
        recorder.take_events(),
        [Event::Opened(SurfaceKind::Monitor, FRAME_RATE)]
    );
    (stream, recorder)
}

fn attached_stream_ids() -> Vec<u64> {
    take_posted::<messages::AttachStreamReader>()
        .into_iter()
        .map(|attach| attach.stream_id)
        .collect()
}

#[test]
fn each_stream_has_an_id_greater_than_the_one_before_and_says_how_it_opened() {
    let (first, first_recorder) = open_stream(7);
    let (second, second_recorder) = open_stream(8);
    assert_eq!(connections_made(), 1);

    let opened_streams = take_posted::<messages::OpenStream>();
    let ids: Vec<(u64, u64)> = opened_streams
        .iter()
        .map(|open| (open.stream_id, open.session_id))
        .collect();
    assert_eq!(ids, [(1, 7), (2, 8)]);
    assert_eq!(opened_streams[0].configuration, configuration());
    assert_eq!(first.state(), StreamState::Opening);

    send_from_server(stream_opened(1, SurfaceKind::Window));
    send_from_server(screen_capture_client::messages::StreamOpenFailed {
        stream_id: 2,
        failure: ScreenCapture_StreamOpenFailure::SessionEnded,
    });
    assert!(pump_until(|| second_recorder.event_count() == 1));
    assert_eq!(
        first_recorder.take_events(),
        [Event::Opened(SurfaceKind::Window, FRAME_RATE)]
    );
    assert_eq!(first.state(), StreamState::Open(SurfaceKind::Window));
    assert_eq!(
        second_recorder.take_events(),
        [Event::OpenFailed(OpenFailure::SessionEnded)]
    );
    assert_eq!(second.state(), StreamState::OpenFailed(OpenFailure::SessionEnded));

    // A stream that failed to open has nothing to close.
    second.close();
    first.close();
    let closed: Vec<u64> = take_posted::<messages::CloseStream>()
        .into_iter()
        .map(|close| close.stream_id)
        .collect();
    assert_eq!(closed, [1]);
}

#[test]
fn a_configuration_that_the_server_would_refuse_is_never_sent() {
    let (_stream, _recorder) = open_stream(1);
    let refused = [
        StreamConfiguration {
            max_width: Some(0),
            ..configuration()
        },
        StreamConfiguration {
            max_height: Some(0),
            ..configuration()
        },
        StreamConfiguration {
            max_frame_rate: Some(0.0),
            ..configuration()
        },
        StreamConfiguration {
            max_frame_rate: Some(-1.0),
            ..configuration()
        },
        StreamConfiguration {
            max_frame_rate: Some(f64::NAN),
            ..configuration()
        },
        StreamConfiguration {
            max_frame_rate: Some(f64::INFINITY),
            ..configuration()
        },
    ];
    for configuration in &refused {
        assert!(!configuration_is_valid(configuration));
        assert!(CaptureStream::open(1, configuration, Rc::new(Recorder::default())).is_err());
    }
    assert_eq!(take_posted_message_ids(), [messages::OpenStream::MESSAGE_ID]);
}

#[test]
fn without_a_server_a_stream_fails_to_open_from_the_event_loop() {
    fail_to_connect_with("The Browser did not connect a screen capture server");
    let (stream, recorder) = open_stream(1);
    assert_eq!(stream.state(), StreamState::OpenFailed(OpenFailure::ServerGone));
    assert_eq!(recorder.event_count(), 0);
    pump();
    assert_eq!(recorder.take_events(), [Event::OpenFailed(OpenFailure::ServerGone)]);

    // Hub hands out a connection once a server is there.
    connect_again();
    let (_stream, _recorder) = open_and_wait_until_opened(2);
    assert_eq!(connections_made(), 1);
}

#[test]
fn the_size_of_the_frames_is_told_while_the_stream_is_live() {
    let (stream, recorder) = open_and_wait_until_opened(1);
    send_from_server(stream_size_changed(1, 1280, 720));
    send_from_server(stream_size_changed(1, 640, 360));
    assert!(pump_until(|| recorder.event_count() == 2));
    assert_eq!(
        recorder.take_events(),
        [Event::SizeChanged(1280, 720), Event::SizeChanged(640, 360)]
    );

    stream.close();
    assert_eq!(take_posted_message_ids(), [messages::CloseStream::MESSAGE_ID]);
    send_from_server(stream_size_changed(1, 1920, 1080));
    let (_other_stream, _other_recorder) = open_and_wait_until_opened(2);
    assert!(recorder.take_events().is_empty());
}

#[test]
fn a_reader_is_attached_while_the_stream_is_opening_or_open() {
    let (stream, recorder) = open_stream(1);
    assert_eq!(take_posted_message_ids(), [messages::OpenStream::MESSAGE_ID]);
    let (reader, _writer) = reader_and_writer();
    stream.attach_reader(reader);
    assert_eq!(attached_stream_ids(), [1]);

    send_from_server(stream_opened(1, SurfaceKind::Monitor));
    assert!(pump_until(|| recorder.event_count() == 1));
    let (reader, writer) = reader_and_writer();
    stream.attach_reader(reader);
    let mut attached = take_posted::<messages::AttachStreamReader>();
    assert_eq!(attached.len(), 1);
    assert_eq!(attached[0].stream_id, 1);
    // The reader that the server gets is the end of the channel that was attached.
    assert!(reader_hears_writer(attached.pop().unwrap().reader, &writer));
}

#[test]
fn no_reader_is_attached_to_a_stream_that_is_over() {
    fail_to_connect_with("The Browser did not connect a screen capture server");
    let (without_server, without_server_recorder) = open_stream(1);
    pump();
    assert_eq!(
        without_server_recorder.take_events(),
        [Event::OpenFailed(OpenFailure::ServerGone)]
    );
    without_server.attach_reader(reader_and_writer().0);
    connect_again();

    let (closed, _closed_recorder) = open_and_wait_until_opened(1);
    closed.close();
    closed.attach_reader(reader_and_writer().0);
    assert_eq!(take_posted_message_ids(), [messages::CloseStream::MESSAGE_ID]);

    let (ended, ended_recorder) = open_and_wait_until_opened(2);
    send_from_server(screen_capture_client::messages::StreamEnded { stream_id: 2 });
    assert!(pump_until(|| ended_recorder.event_count() == 1));
    ended.attach_reader(reader_and_writer().0);

    let (failed, failed_recorder) = open_stream(3);
    send_from_server(screen_capture_client::messages::StreamOpenFailed {
        stream_id: 3,
        failure: ScreenCapture_StreamOpenFailure::Failed,
    });
    assert!(pump_until(|| failed_recorder.event_count() == 1));
    failed.attach_reader(reader_and_writer().0);
    assert_eq!(take_posted_message_ids(), [messages::OpenStream::MESSAGE_ID]);
}

#[test]
fn muting_is_told_while_the_stream_is_live() {
    let (stream, recorder) = open_and_wait_until_opened(1);
    for muted in [true, false] {
        send_from_server(screen_capture_client::messages::StreamMutedChanged { stream_id: 1, muted });
    }
    assert!(pump_until(|| recorder.event_count() == 2));
    assert_eq!(
        recorder.take_events(),
        [Event::MutedChanged(true), Event::MutedChanged(false)]
    );

    stream.close();
    assert_eq!(take_posted_message_ids(), [messages::CloseStream::MESSAGE_ID]);
    send_from_server(screen_capture_client::messages::StreamMutedChanged {
        stream_id: 1,
        muted: true,
    });
    let (_other_stream, _other_recorder) = open_and_wait_until_opened(2);
    assert!(recorder.take_events().is_empty());
    assert_eq!(stream.state(), StreamState::Closed);
}

#[test]
fn losing_the_connection_ends_open_streams_and_fails_opening_ones() {
    let (open, open_recorder) = open_and_wait_until_opened(1);
    let (opening, opening_recorder) = open_stream(2);

    disconnect_server();
    assert!(pump_until(|| open_recorder.event_count() == 1));
    assert_eq!(open_recorder.take_events(), [Event::Ended]);
    assert_eq!(open.state(), StreamState::Ended);
    assert_eq!(
        opening_recorder.take_events(),
        [Event::OpenFailed(OpenFailure::ServerGone)]
    );
    assert_eq!(opening.state(), StreamState::OpenFailed(OpenFailure::ServerGone));

    // The next stream is on the connection to the server that Hub launched since, whose ids start over.
    let (_next, _next_recorder) = open_stream(3);
    assert_eq!(connections_made(), 2);
    let opened_streams = take_posted::<messages::OpenStream>();
    assert_eq!(opened_streams.len(), 1);
    assert_eq!(opened_streams[0].stream_id, 1);
}

#[test]
fn dropping_a_stream_closes_it() {
    let (stream, _recorder) = open_and_wait_until_opened(1);
    drop(stream);
    assert_eq!(take_posted_message_ids(), [messages::CloseStream::MESSAGE_ID]);
}
