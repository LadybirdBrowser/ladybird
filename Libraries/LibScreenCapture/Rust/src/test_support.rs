/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// What the unit tests of the client share: a holder of streams that records what they say, and the readers they attach.

use crate::ipc_types::screen_capture_client;
use crate::stream::{CaptureStream, OpenFailure, StreamConfiguration, StreamEvents, SurfaceKind};
use libipc_rust::ChannelEnd;
use libipc_rust::transport::Transport;
use libmedia_rust::ipc_types::picture_feed_server;
use std::cell::RefCell;
use std::rc::Rc;

pub(crate) const FRAME_RATE: f64 = 4.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Event {
    Opened(SurfaceKind, f64),
    OpenFailed(OpenFailure),
    SizeChanged(u32, u32),
    MutedChanged(bool),
    Ended,
}

#[derive(Default)]
pub(crate) struct Recorder {
    events: RefCell<Vec<Event>>,
}

impl Recorder {
    pub(crate) fn take_events(&self) -> Vec<Event> {
        std::mem::take(&mut *self.events.borrow_mut())
    }

    pub(crate) fn event_count(&self) -> usize {
        self.events.borrow().len()
    }
}

impl StreamEvents for Recorder {
    fn opened(&self, kind: SurfaceKind, frame_rate: f64) {
        self.events.borrow_mut().push(Event::Opened(kind, frame_rate));
    }

    fn open_failed(&self, failure: OpenFailure) {
        self.events.borrow_mut().push(Event::OpenFailed(failure));
    }

    fn size_changed(&self, width: u32, height: u32) {
        self.events.borrow_mut().push(Event::SizeChanged(width, height));
    }

    fn muted_changed(&self, muted: bool) {
        self.events.borrow_mut().push(Event::MutedChanged(muted));
    }

    fn ended(&self) {
        self.events.borrow_mut().push(Event::Ended);
    }
}

pub(crate) fn configuration() -> StreamConfiguration {
    StreamConfiguration {
        max_width: Some(1280),
        max_height: None,
        max_frame_rate: Some(30.0),
        show_cursor: true,
    }
}

pub(crate) fn open_stream(session_id: u64) -> (Rc<CaptureStream>, Rc<Recorder>) {
    let recorder = Rc::new(Recorder::default());
    let stream = CaptureStream::open(session_id, &configuration(), recorder.clone()).unwrap();
    (stream, recorder)
}

pub(crate) fn stream_opened(request_id: u64, kind: SurfaceKind) {
    crate::connection::scripted_peer::answer_open(
        request_id,
        crate::ipc_types::ScreenCapture_OpenResult::Opened(crate::ipc_types::ScreenCapture_StreamInfo {
            kind,
            frame_rate: FRAME_RATE,
        }),
    );
}

pub(crate) fn stream_size_changed(
    stream_id: u64,
    width: u32,
    height: u32,
) -> screen_capture_client::messages::StreamSizeChanged {
    screen_capture_client::messages::StreamSizeChanged {
        stream_id,
        width,
        height,
    }
}

type Reader = ChannelEnd<{ picture_feed_server::ENDPOINT_MAGIC }>;

// A reader to attach, and the end of its channel that the test writes to.
pub(crate) fn reader_and_writer() -> (Reader, Transport) {
    let (writer, reader) = Reader::with_transport_of_peer().unwrap();
    (reader, writer)
}

// Whether what the writer posts arrives at the reader, as it does when the reader is the end of the writer's channel.
pub(crate) fn reader_hears_writer(reader: Reader, writer: &Transport) -> bool {
    let reader = reader.into_transport().unwrap();
    writer.post_message(vec![1, 2, 3, 4], Vec::new()).unwrap();
    writer.flush();
    reader.wait_until_incoming_is_current();
    reader.take_incoming().0.len() == 1
}
