/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// A stream of a display capture session that Hub granted the renderer, whose frames go to the reader attached to it.

use crate::client::Client;
use crate::event_loop::current_event_loop;
use crate::ipc_types::ScreenCapture_OpenResult;
use crate::ipc_types::{
    ScreenCapture_StreamConfiguration, ScreenCapture_StreamOpenFailure, ScreenCapture_SurfaceKind,
    screen_capture_server,
};
use libcore_rust::event_loop_handle::ThreadBound;
use libipc_rust::ChannelEnd;
use libmedia_rust::ipc_types::picture_feed_server;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

pub type SurfaceKind = ScreenCapture_SurfaceKind;
pub type StreamConfiguration = ScreenCapture_StreamConfiguration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpenFailure {
    /// The session ended before the stream could open, such as when Hub ended it or its source went away.
    SessionEnded,
    /// The session has as many streams as it may have.
    TooManyStreams,
    /// The server could not capture the source.
    Failed,
    /// No server could be reached, or the server went away before it answered.
    ServerGone,
}

impl From<ScreenCapture_StreamOpenFailure> for OpenFailure {
    fn from(failure: ScreenCapture_StreamOpenFailure) -> Self {
        match failure {
            ScreenCapture_StreamOpenFailure::SessionEnded => Self::SessionEnded,
            ScreenCapture_StreamOpenFailure::TooManyStreams => Self::TooManyStreams,
            ScreenCapture_StreamOpenFailure::Failed => Self::Failed,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StreamState {
    Opening,
    Open(SurfaceKind),
    OpenFailed(OpenFailure),
    /// The session ended, or the connection to the server was lost.
    Ended,
    Closed,
}

impl StreamState {
    fn is_live(self) -> bool {
        matches!(self, Self::Opening | Self::Open(_))
    }
}

// What a stream tells its holder on its thread's event loop, until it fails to open, ends or is closed.
pub trait StreamEvents {
    // The stream captures its frames at the frame rate for as long as it is open.
    fn opened(&self, kind: SurfaceKind, frame_rate: f64);
    fn open_failed(&self, failure: OpenFailure);
    // Told from the stream's first frame on, and again whenever the size of its frames changes.
    fn size_changed(&self, width: u32, height: u32);
    // A muted source shows nothing for now, such as a minimized window, and the stream has no frames until it unmutes.
    fn muted_changed(&self, muted: bool);
    fn ended(&self);
}

#[derive(Debug, PartialEq, Eq)]
pub struct InvalidConfiguration;

/// Whether the server takes the configuration, as it closes the connection of a renderer that sends any other: no
/// maximum size is zero, and a maximum frame rate is finite and positive.
pub fn configuration_is_valid(configuration: &StreamConfiguration) -> bool {
    configuration.max_width != Some(0)
        && configuration.max_height != Some(0)
        && configuration
            .max_frame_rate
            .is_none_or(|frame_rate| frame_rate.is_finite() && frame_rate > 0.0)
}

pub struct CaptureStream {
    id: u64,
    // Let go of once the stream is over.
    client: RefCell<Option<Rc<Client>>>,
    state: Cell<StreamState>,
    events: RefCell<Option<Rc<dyn StreamEvents>>>,
}

impl CaptureStream {
    /// Opens a stream of the session on the connection of this thread to its server, which is made if there is none.
    pub fn open(
        session_id: u64,
        configuration: &StreamConfiguration,
        events: Rc<dyn StreamEvents>,
    ) -> Result<Rc<Self>, InvalidConfiguration> {
        if !configuration_is_valid(configuration) {
            return Err(InvalidConfiguration);
        }
        let client = match Client::acquire() {
            Ok(client) => client,
            Err(error) => {
                ak::dbgln!("ScreenCapture: Not opening a stream: {error}");
                let stream = Rc::new(Self {
                    id: 0,
                    client: RefCell::new(None),
                    state: Cell::new(StreamState::OpenFailed(OpenFailure::ServerGone)),
                    events: RefCell::new(Some(events)),
                });
                stream.tell_open_failed_later(OpenFailure::ServerGone);
                return Ok(stream);
            }
        };
        let id = client.allocate_stream_id();
        let stream = Rc::new(Self {
            id,
            client: RefCell::new(Some(Rc::clone(&client))),
            state: Cell::new(StreamState::Opening),
            events: RefCell::new(Some(events)),
        });
        client.register_stream(&stream);
        let request = screen_capture_server::messages::OpenStream {
            stream_id: id,
            session_id,
            configuration: configuration.clone(),
        };
        let opening = ThreadBound::new((Rc::downgrade(&client), Rc::downgrade(&stream)));
        let result = client.connection.call(request, move |response| {
            let (client, stream) = opening.into_inner();
            let Some(client) = client.upgrade() else { return };
            let Ok(response) = response else {
                client.shutdown_from_event_loop();
                return;
            };
            match response.result {
                ScreenCapture_OpenResult::Opened(info) if !info.frame_rate.is_finite() || info.frame_rate <= 0.0 => {
                    client.shutdown();
                }
                ScreenCapture_OpenResult::Opened(info) => {
                    if let Some(stream) = stream.upgrade() {
                        stream.server_opened(info.kind, info.frame_rate);
                    }
                }
                ScreenCapture_OpenResult::Failed(failure) => {
                    if let Some(stream) = stream.upgrade() {
                        stream.server_failed_to_open(failure.into());
                    }
                }
            }
        });
        if let Err(unsent) = result {
            unsent.fail();
        }
        Ok(stream)
    }

    pub(crate) fn id(&self) -> u64 {
        self.id
    }

    pub fn state(&self) -> StreamState {
        self.state.get()
    }

    // The reader, the end of a picture feed, replaces the one attached before; a stream that is over drops it.
    pub fn attach_reader(&self, reader: ChannelEnd<{ picture_feed_server::ENDPOINT_MAGIC }>) {
        if let Some(client) = self.client.borrow().as_ref() {
            client.post(screen_capture_server::messages::AttachStreamReader {
                stream_id: self.id,
                reader,
            });
        }
    }

    // The stream tells its holder nothing more. Closing the last stream of a session ends the session.
    pub fn close(&self) {
        let events = self.events.borrow_mut().take();
        drop(events);
        if !self.state.get().is_live() {
            return;
        }
        self.state.set(StreamState::Closed);
        let client = self.client.borrow_mut().take();
        let Some(client) = client else {
            return;
        };
        client.post(screen_capture_server::messages::CloseStream { stream_id: self.id });
        client.unregister_stream(self.id);
    }

    fn events(&self) -> Option<Rc<dyn StreamEvents>> {
        self.events.borrow().clone()
    }

    fn tell_open_failed_later(self: &Rc<Self>, failure: OpenFailure) {
        let stream = Rc::downgrade(self);
        current_event_loop().deferred_invoke_local(move || {
            let events = stream.upgrade().and_then(|stream| stream.events.borrow_mut().take());
            if let Some(events) = events {
                events.open_failed(failure);
            }
        });
    }

    fn finish(&self, state: StreamState) {
        self.state.set(state);
        let client = self.client.borrow_mut().take();
        if let Some(client) = client {
            client.unregister_stream(self.id);
        }
    }

    pub(crate) fn server_opened(&self, kind: SurfaceKind, frame_rate: f64) {
        if self.state.get() != StreamState::Opening {
            return;
        }
        self.state.set(StreamState::Open(kind));
        if let Some(events) = self.events() {
            events.opened(kind, frame_rate);
        }
    }

    pub(crate) fn server_failed_to_open(&self, failure: OpenFailure) {
        if self.state.get() != StreamState::Opening {
            return;
        }
        self.finish(StreamState::OpenFailed(failure));
        let events = self.events.borrow_mut().take();
        if let Some(events) = events {
            events.open_failed(failure);
        }
    }

    pub(crate) fn server_size_changed(&self, width: u32, height: u32) {
        if !self.state.get().is_live() {
            return;
        }
        if let Some(events) = self.events() {
            events.size_changed(width, height);
        }
    }

    pub(crate) fn server_muted_changed(&self, muted: bool) {
        if !self.state.get().is_live() {
            return;
        }
        if let Some(events) = self.events() {
            events.muted_changed(muted);
        }
    }

    pub(crate) fn server_ended(&self) {
        if !self.state.get().is_live() {
            return;
        }
        self.finish(StreamState::Ended);
        let events = self.events.borrow_mut().take();
        if let Some(events) = events {
            events.ended();
        }
    }

    pub(crate) fn connection_lost(&self) {
        match self.state.get() {
            StreamState::Opening => self.server_failed_to_open(OpenFailure::ServerGone),
            StreamState::Open(_) => self.server_ended(),
            StreamState::OpenFailed(_) | StreamState::Ended | StreamState::Closed => {}
        }
    }
}

impl Drop for CaptureStream {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(test)]
mod tests;
