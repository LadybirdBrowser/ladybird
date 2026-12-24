/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::connection::scripted_peer::{send_from_server, take_posted, take_posted_message_ids};
use crate::event_loop::testing::pump_until;
use crate::ipc_types::{screen_capture_client, screen_capture_server::messages};
use crate::test_support::{FRAME_RATE, reader_and_writer, reader_hears_writer, stream_opened, stream_size_changed};
use libipc_rust::wire::EndpointMessage;
use std::cell::RefCell;

#[derive(Default)]
struct Received {
    opened: Vec<(FfiSurfaceKind, f64)>,
    open_failures: Vec<FfiOpenFailure>,
    sizes: Vec<(u32, u32)>,
    muted: Vec<bool>,
    ended: usize,
    destroyed: bool,
}

type SharedReceived = RefCell<Received>;

fn received_of(context: *mut c_void) -> &'static SharedReceived {
    // SAFETY: The context is the one that events_for() leaked, which lives until the end of the test.
    unsafe { &*context.cast::<SharedReceived>() }
}

unsafe extern "C" fn opened(context: *mut c_void, kind: FfiSurfaceKind, frame_rate: f64) {
    received_of(context).borrow_mut().opened.push((kind, frame_rate));
}

unsafe extern "C" fn open_failed(context: *mut c_void, failure: FfiOpenFailure) {
    received_of(context).borrow_mut().open_failures.push(failure);
}

unsafe extern "C" fn size_changed(context: *mut c_void, width: u32, height: u32) {
    received_of(context).borrow_mut().sizes.push((width, height));
}

unsafe extern "C" fn muted_changed(context: *mut c_void, muted: bool) {
    received_of(context).borrow_mut().muted.push(muted);
}

unsafe extern "C" fn ended(context: *mut c_void) {
    received_of(context).borrow_mut().ended += 1;
}

unsafe extern "C" fn destroy(context: *mut c_void) {
    received_of(context).borrow_mut().destroyed = true;
}

fn events_for(received: &'static SharedReceived) -> FfiStreamEvents {
    FfiStreamEvents {
        context: (&raw const *received).cast_mut().cast(),
        opened,
        open_failed,
        size_changed,
        muted_changed,
        ended,
        destroy,
    }
}

fn leak_received() -> &'static SharedReceived {
    Box::leak(Box::new(RefCell::new(Received::default())))
}

fn configuration() -> FfiStreamConfiguration {
    FfiStreamConfiguration {
        has_max_width: true,
        max_width: 640,
        has_max_height: false,
        max_height: 0,
        has_max_frame_rate: true,
        max_frame_rate: 4.0,
        show_cursor: false,
    }
}

// Takes what the stream posted to open.
fn open_and_wait_until_opened(received: &'static SharedReceived) -> (*const CaptureStream, Vec<messages::OpenStream>) {
    let stream = screen_capture_stream_open(3, configuration(), events_for(received));
    assert!(!stream.is_null());
    let opened_streams = take_posted::<messages::OpenStream>();
    send_from_server(stream_opened(1, SurfaceKind::Window));
    assert!(pump_until(|| !received.borrow().opened.is_empty()));
    assert_eq!(received.borrow().opened, [(FfiSurfaceKind::Window, FRAME_RATE)]);
    (stream, opened_streams)
}

#[test]
fn a_stream_is_opened_with_the_configuration_that_cpp_gives() {
    let received = leak_received();
    let (stream, opened_streams) = open_and_wait_until_opened(received);
    assert_eq!(opened_streams.len(), 1);
    assert_eq!(opened_streams[0].session_id, 3);
    assert_eq!(
        opened_streams[0].configuration,
        StreamConfiguration {
            max_width: Some(640),
            max_height: None,
            max_frame_rate: Some(4.0),
            show_cursor: false,
        }
    );

    // SAFETY: The stream is the one opened above, which this gives up.
    unsafe { screen_capture_stream_release(stream) };
    assert!(received.borrow().destroyed);
    assert_eq!(take_posted_message_ids(), [messages::CloseStream::MESSAGE_ID]);
}

#[test]
fn a_configuration_that_the_server_would_refuse_opens_no_stream() {
    let received = leak_received();
    let refused = FfiStreamConfiguration {
        has_max_height: true,
        max_height: 0,
        ..configuration()
    };
    assert!(screen_capture_stream_open(1, refused, events_for(received)).is_null());
    assert!(received.borrow().destroyed);
}

#[test]
fn the_size_reaches_cpp() {
    let received = leak_received();
    let (stream, _) = open_and_wait_until_opened(received);
    send_from_server(stream_size_changed(1, 1280, 720));
    assert!(pump_until(|| !received.borrow().sizes.is_empty()));
    assert_eq!(received.borrow().sizes, [(1280, 720)]);

    // SAFETY: The stream is the one opened above, which this gives up.
    unsafe { screen_capture_stream_release(stream) };
}

#[cfg(unix)]
#[test]
fn the_reader_that_cpp_attaches_reaches_the_server() {
    use libipc_rust::transport_handle_ffi::with_transport_handle_for_cpp;

    let received = leak_received();
    let (stream, _) = open_and_wait_until_opened(received);
    let (reader, writer) = reader_and_writer();
    with_transport_handle_for_cpp(reader, |reader| {
        // SAFETY: The stream is a live one, and the handle owns what it names.
        unsafe { screen_capture_stream_attach_reader(&*stream, reader) };
    });
    let mut attached = take_posted::<messages::AttachStreamReader>();
    assert_eq!(attached.len(), 1);
    assert_eq!(attached[0].stream_id, 1);
    assert!(reader_hears_writer(attached.pop().unwrap().reader, &writer));

    // SAFETY: The stream is the one opened above, which this gives up.
    unsafe { screen_capture_stream_release(stream) };
}

#[test]
fn the_stream_says_muting_and_its_end_to_cpp_then_lets_go_of_the_context() {
    let received = leak_received();
    let (stream, _) = open_and_wait_until_opened(received);
    send_from_server(screen_capture_client::messages::StreamMutedChanged {
        stream_id: 1,
        muted: true,
    });
    send_from_server(screen_capture_client::messages::StreamEnded { stream_id: 1 });
    assert!(pump_until(|| received.borrow().ended == 1));
    assert_eq!(received.borrow().muted, [true]);
    assert!(received.borrow().destroyed);

    // SAFETY: The stream is the one opened above, which this gives up.
    unsafe { screen_capture_stream_release(stream) };
    assert!(take_posted_message_ids().is_empty());
}
