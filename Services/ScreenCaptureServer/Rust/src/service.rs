/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// The sessions and streams of the server, which live on the event loop of its main thread.
// A session ends once, however it ends, and both Hub and the renderer hear of it.

mod hub;
mod renderer;
mod stream_reader;
#[cfg(test)]
mod tests;

use crate::backend::{
    Backend, CaptureStream, MAX_FRAMES_HELD_PER_STREAM, PendingSelection, SelectedSource, Selection, SelectionError,
    SelectionResult, SourceEnd, StreamSink, SurfaceKind,
};
use crate::ipc_types::{
    ScreenCapture_SelectionFailure, ScreenCapture_SessionEndReason, ScreenCapture_SourceDescription,
    screen_capture_client, screen_capture_server, screen_capture_server_control, screen_capture_server_control_client,
};
use ak::time::{Duration, MonotonicTime};
use libcore_rust::event_loop_handle::{EventLoopHandle, LoopBoundWeak, Timer};
use libipc_rust::transport::Transport;
use libipc_rust::wire::EndpointMessage;
use libipc_rust::{Connection, DispatcherSlot};
use libmedia_rust::gfx::Size;
use libmedia_rust::picture_feed::frame_storage::FrameBuffer;
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use stream_reader::StreamReader;

/// The most sessions that are being selected, or were selected and have not ended.
pub const MAX_LIVE_SESSIONS: usize = 8;

/// The most streams that a session has open.
pub const MAX_STREAMS_PER_SESSION: usize = 4;

/// The longest label that Hub is told, in bytes, as ScreenCapture::SourceDescription allows.
const MAX_LABEL_BYTES: usize = 1024;

type HubConnection =
    Connection<screen_capture_server_control::Endpoint, screen_capture_server_control_client::Endpoint>;
type HubDispatcherSlot =
    DispatcherSlot<screen_capture_server_control::Endpoint, screen_capture_server_control_client::Endpoint>;
type RendererConnection = Connection<screen_capture_server::Endpoint, screen_capture_client::Endpoint>;
type RendererDispatcherSlot = DispatcherSlot<screen_capture_server::Endpoint, screen_capture_client::Endpoint>;

type SessionEndReason = ScreenCapture_SessionEndReason;

enum Session {
    Selecting(Box<dyn PendingSelection>),
    // Hub cancelled the selection, whose picker stays up. Hub hears that only once the picker is answered, so that it
    // starts no selection that the answer could be taken for.
    CancelledWithPickerUp,
    Selected(SelectedSession),
    // The selection failed or was cancelled, so Hub granted the session to no renderer.
    NotSelected,
    Ended,
}

struct SelectedSession {
    source: Box<dyn SelectedSource>,
    kind: SurfaceKind,
    stream_ids: Vec<u64>,
}

struct Stream {
    session_id: u64,
    capture: Box<dyn CaptureStream>,
    frame_delivery: Arc<FrameDelivery>,
    muted: bool,
    size_told_to_renderer: Option<Size<u32>>,
    latest_frame: Option<Arc<HeldFrame>>,
    reader: Option<StreamReader>,
}

// Its storage goes back to the stream, and the stream's next frame may come in, once the service lets go of it.
struct HeldFrame {
    buffer: FrameBuffer,
    captured_at: MonotonicTime,
    _admission: FrameAdmission,
}

struct State {
    // Every session that Hub started, including those that are over, so that Hub starting one again is found out, and
    // so is the renderer naming one that no source was selected for.
    sessions: HashMap<u64, Session>,
    streams: HashMap<u64, Stream>,
    newest_stream_id: Option<u64>,
    next_stream_reader_id: u64,
}

struct RendererLink {
    connection: Arc<RendererConnection>,
    dispatcher: RendererDispatcherSlot,
}

pub struct Service {
    weak_self: LoopBoundWeak<Service>,
    event_loop: EventLoopHandle,
    terminate_immediately: fn(status: i32),

    hub: Arc<HubConnection>,
    hub_dispatcher: HubDispatcherSlot,
    renderer: OnceCell<RendererLink>,
    renderer_is_gone: Cell<bool>,

    backend: RefCell<Box<dyn Backend>>,
    state: RefCell<State>,
}

impl Service {
    /// Serves Hub over the transport, on the event loop, whose thread this must be. The process ends through
    /// terminate_immediately() once Hub is gone.
    pub fn construct(
        hub_transport: Transport,
        event_loop: EventLoopHandle,
        backend: Box<dyn Backend>,
        terminate_immediately: fn(status: i32),
    ) -> Rc<Service> {
        Rc::new_cyclic(|weak_self: &Weak<Service>| {
            let weak_self = LoopBoundWeak::new(event_loop.clone(), weak_self.clone());
            let dispatching_service = weak_self.clone();
            let (hub, hub_dispatcher) = HubDispatcherSlot::connect(hub_transport, move || {
                dispatching_service.post(|service| service.dispatch_hub());
            });
            Service {
                weak_self,
                event_loop,
                terminate_immediately,
                hub,
                hub_dispatcher,
                renderer: OnceCell::new(),
                renderer_is_gone: Cell::new(false),
                backend: RefCell::new(backend),
                state: RefCell::new(State {
                    sessions: HashMap::new(),
                    streams: HashMap::new(),
                    newest_stream_id: None,
                    next_stream_reader_id: 1,
                }),
            }
        })
    }

    fn dispatch_hub(self: Rc<Self>) {
        let mut handler = hub::HubMessages(self.clone());
        self.hub_dispatcher.dispatch_arrived(&mut handler);
    }

    fn dispatch_renderer(self: Rc<Self>) {
        if let Some(renderer) = self.renderer.get() {
            let mut handler = renderer::RendererMessages(self.clone());
            renderer.dispatcher.dispatch_arrived(&mut handler);
        }
    }

    fn post_to_hub<Message: EndpointMessage<Endpoint = screen_capture_server_control_client::Endpoint>>(
        &self,
        message: Message,
    ) {
        let _ = self.hub.post(message);
    }

    fn renderer_connection(&self) -> Option<&Arc<RendererConnection>> {
        if self.renderer_is_gone.get() {
            return None;
        }
        self.renderer.get().map(|renderer| &renderer.connection)
    }

    fn post_to_renderer<Message: EndpointMessage<Endpoint = screen_capture_client::Endpoint>>(&self, message: Message) {
        if let Some(connection) = self.renderer_connection() {
            let _ = connection.post(message);
        }
    }

    fn selection_finished(&self, session_id: u64, result: SelectionResult) {
        let mut state = self.state.borrow_mut();
        let Some(session) = state.sessions.get_mut(&session_id) else {
            return;
        };
        if matches!(session, Session::CancelledWithPickerUp) {
            *session = Session::NotSelected;
            drop(state);
            self.post_to_hub(screen_capture_server_control_client::messages::SelectionFailed {
                session_id,
                failure: ScreenCapture_SelectionFailure::CancelledByHub,
            });
            return;
        }
        // A selection that was cancelled meanwhile was answered already.
        if !matches!(session, Session::Selecting(_)) {
            return;
        }
        match result {
            Ok(Selection { kind, label, source }) => {
                let description = ScreenCapture_SourceDescription {
                    kind,
                    label: label_for_hub(label).as_str().into(),
                };
                *session = Session::Selected(SelectedSession {
                    source,
                    kind,
                    stream_ids: Vec::new(),
                });
                drop(state);
                self.post_to_hub(screen_capture_server_control_client::messages::SourceSelected {
                    session_id,
                    source: description,
                });
            }
            Err(error) => {
                *session = Session::NotSelected;
                drop(state);
                let failure = match error {
                    SelectionError::CancelledByUser => ScreenCapture_SelectionFailure::CancelledByUser,
                    SelectionError::NotAvailable => ScreenCapture_SelectionFailure::NotAvailable,
                    SelectionError::Failed => ScreenCapture_SelectionFailure::Failed,
                };
                self.post_to_hub(screen_capture_server_control_client::messages::SelectionFailed {
                    session_id,
                    failure,
                });
            }
        }
    }

    // Stops the streams of a session whose source was selected, and tells the renderer and Hub that it ended. Does
    // nothing to any other session.
    fn end_selected_session(&self, session_id: u64, reason: SessionEndReason) {
        let mut state = self.state.borrow_mut();
        if !matches!(state.sessions.get(&session_id), Some(Session::Selected(_))) {
            return;
        }
        let Some(Session::Selected(session)) = state.sessions.insert(session_id, Session::Ended) else {
            unreachable!();
        };
        let taken_streams: Vec<_> = session
            .stream_ids
            .iter()
            .filter_map(|stream_id| take_stream(&mut state, *stream_id).map(|taken| (*stream_id, taken)))
            .collect();
        drop(state);

        for (stream_id, mut stream) in taken_streams {
            stream.capture.stop();
            drop(stream);
            self.post_to_renderer(screen_capture_client::messages::StreamEnded { stream_id });
        }
        drop(session);
        self.post_to_hub(screen_capture_server_control_client::messages::SessionEnded { session_id, reason });
    }

    fn frame_captured(&self, stream_id: u64, frame: HeldFrame) {
        let frame = Arc::new(frame);
        let mut state = self.state.borrow_mut();
        // A stream that closed meanwhile gets its frame back as it is dropped here.
        let Some(stream) = state.streams.get_mut(&stream_id) else {
            return;
        };
        let size = frame.buffer.size();
        let size_changed = stream.size_told_to_renderer.replace(size) != Some(size);
        let replaced_latest_frame = stream.latest_frame.replace(frame.clone());
        let gone_reader = stream.reader.take_if(|reader| !reader.lend(&frame));
        drop(state);
        drop(replaced_latest_frame);
        drop(gone_reader);

        if size_changed {
            self.post_to_renderer(screen_capture_client::messages::StreamSizeChanged {
                stream_id,
                width: size.width(),
                height: size.height(),
            });
        }
    }

    fn stream_muted_changed(&self, stream_id: u64, muted: bool) {
        let mut state = self.state.borrow_mut();
        let Some(stream) = state.streams.get_mut(&stream_id) else {
            return;
        };
        if stream.muted == muted {
            return;
        }
        stream.muted = muted;
        // What the source showed before it was muted is not what it shows.
        let latest_frame = if muted { stream.latest_frame.take() } else { None };
        drop(state);
        drop(latest_frame);
        self.post_to_renderer(screen_capture_client::messages::StreamMutedChanged { stream_id, muted });
    }

    fn stream_source_ended(&self, stream_id: u64, end: SourceEnd) {
        let session_id = match self.state.borrow().streams.get(&stream_id) {
            Some(stream) => stream.session_id,
            None => return,
        };
        self.end_selected_session(session_id, session_end_reason_for(end));
    }
}

fn session_end_reason_for(end: SourceEnd) -> SessionEndReason {
    match end {
        SourceEnd::Gone => SessionEndReason::SourceEnded,
        SourceEnd::StoppedBySystem => SessionEndReason::StoppedBySystem,
        SourceEnd::Failed => SessionEndReason::Failed,
    }
}

fn label_for_hub(mut label: String) -> String {
    if label.len() > MAX_LABEL_BYTES {
        label.truncate(label.floor_char_boundary(MAX_LABEL_BYTES));
    }
    label
}

// The frames that the stream holds go back to it once it is dropped, which is to be after it stops.
fn take_stream(state: &mut State, stream_id: u64) -> Option<Stream> {
    let stream = state.streams.remove(&stream_id)?;
    stream.frame_delivery.close();
    Some(stream)
}

struct WaitingFrame {
    buffer: FrameBuffer,
    captured_at: MonotonicTime,
    send_at: MonotonicTime,
}

#[derive(Default)]
struct FrameDeliveryState {
    // From when a frame is handed to the service until the service lets go of it.
    held_frame_count: usize,
    waiting_frame: Option<WaitingFrame>,
    is_closed: bool,
}

// A frame waits until it may go on, replaced by any newer one, so the newest frame goes on even if no frame follows it.
struct FrameDelivery {
    service: LoopBoundWeak<Service>,
    stream_id: u64,
    send_timer: Timer,
    state: Mutex<FrameDeliveryState>,
}

struct FrameAdmission(Arc<FrameDelivery>);

impl FrameDelivery {
    fn create(service: LoopBoundWeak<Service>, event_loop: EventLoopHandle, stream_id: u64) -> Arc<Self> {
        Arc::new_cyclic(|weak_self: &std::sync::Weak<Self>| {
            let weak_self = weak_self.clone();
            Self {
                service,
                stream_id,
                send_timer: Timer::create_single_shot(event_loop, Duration::zero(), move || {
                    if let Some(delivery) = weak_self.upgrade() {
                        delivery.send_waiting_frame_if_it_can_go();
                    }
                }),
                state: Mutex::default(),
            }
        })
    }

    fn lock(&self) -> MutexGuard<'_, FrameDeliveryState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn frame_captured(self: &Arc<Self>, buffer: FrameBuffer, captured_at: MonotonicTime, send_at: MonotonicTime) {
        let mut state = self.lock();
        if state.is_closed {
            return;
        }
        // A frame that takes the place of one that waits goes on no later than that one would have.
        let send_at = state
            .waiting_frame
            .as_ref()
            .map_or(send_at, |replaced_frame| replaced_frame.send_at.min(send_at));
        let replaced_frame = state.waiting_frame.replace(WaitingFrame {
            buffer,
            captured_at,
            send_at,
        });
        let admitted_frame = self.admit_waiting_frame(&mut state);
        drop(state);
        drop(replaced_frame);
        self.hand_to_service(admitted_frame);
    }

    fn send_waiting_frame_if_it_can_go(self: &Arc<Self>) {
        let admitted_frame = self.admit_waiting_frame(&mut self.lock());
        self.hand_to_service(admitted_frame);
    }

    // A frame that waits for its time is looked at again when it comes, and one that waits for room when a frame goes.
    fn admit_waiting_frame(self: &Arc<Self>, state: &mut FrameDeliveryState) -> Option<HeldFrame> {
        if state.held_frame_count >= MAX_FRAMES_HELD_PER_STREAM {
            return None;
        }
        let send_at = state.waiting_frame.as_ref()?.send_at;
        let now = MonotonicTime::now();
        if now < send_at {
            self.send_timer.restart_with_interval(send_at - now);
            return None;
        }
        let WaitingFrame {
            buffer, captured_at, ..
        } = state.waiting_frame.take()?;
        state.held_frame_count = state.held_frame_count.wrapping_add(1);
        Some(HeldFrame {
            buffer,
            captured_at,
            _admission: FrameAdmission(self.clone()),
        })
    }

    // NB: Called without the lock: a frame that cannot be posted is let go of here, which takes the lock.
    fn hand_to_service(&self, admitted_frame: Option<HeldFrame>) {
        let Some(frame) = admitted_frame else {
            return;
        };
        let stream_id = self.stream_id;
        self.service
            .post(move |service| service.frame_captured(stream_id, frame));
    }

    fn forget_waiting_frame(&self) {
        let waiting_frame = self.lock().waiting_frame.take();
        drop(waiting_frame);
    }

    fn close(&self) {
        let mut state = self.lock();
        state.is_closed = true;
        let waiting_frame = state.waiting_frame.take();
        drop(state);
        drop(waiting_frame);
        self.send_timer.stop();
    }
}

impl Drop for FrameAdmission {
    fn drop(&mut self) {
        let mut state = self.0.lock();
        state.held_frame_count = state.held_frame_count.saturating_sub(1);
        let admitted_frame = self.0.admit_waiting_frame(&mut state);
        drop(state);
        self.0.hand_to_service(admitted_frame);
    }
}

// Hands what a stream's backend says, on whatever thread it says it, to the service on its event loop.
struct StreamSinkToService(Arc<FrameDelivery>);

impl StreamSink for StreamSinkToService {
    fn frame_captured(&self, frame: FrameBuffer, captured_at: MonotonicTime, send_at: MonotonicTime) {
        self.0.frame_captured(frame, captured_at, send_at);
    }

    fn muted_changed(&self, muted: bool) {
        // A frame that waits shows what the source showed before, and does not follow the word that it shows nothing.
        if muted {
            self.0.forget_waiting_frame();
        }
        let stream_id = self.0.stream_id;
        self.0
            .service
            .post(move |service| service.stream_muted_changed(stream_id, muted));
    }

    fn ended(&self, end: SourceEnd) {
        self.0.forget_waiting_frame();
        let stream_id = self.0.stream_id;
        self.0
            .service
            .post(move |service| service.stream_source_ended(stream_id, end));
    }
}
