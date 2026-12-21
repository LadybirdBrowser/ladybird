/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::control_loop::run_on_control_loop;
use crate::ipc_types::audio_client::{self, messages as client_messages};
use crate::ipc_types::audio_server::{self, messages};
use crate::limits::MAX_AUDIO_SAMPLE_RATE;
use crate::output_session::OutputSession;
use crate::playback_group_id::PlaybackGroupId;
use crate::playback_stream::{AudioDataRequestCallback, OutputState, PlaybackStreamRequestCompletion};
use crate::remote_playback_stream::RemotePlaybackStream;
use ak::error::{Error, ErrorOr};
use ak::time::Duration;
use libcore_rust::event_loop_handle::EventLoopHandle;
use libipc_rust::transport::{Transport, TransportCallback};
use libipc_rust::wire::{EndpointMessage, Misbehavior};
use libipc_rust::{Connection, DispatcherSlot};
use std::collections::BTreeMap;
use std::collections::btree_map::Entry;
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::thread::JoinHandle;

// The ring only has to cover the pump's cadence; the device's own buffer spends the rest of a stream's budget.
const MINIMUM_RING_LATENCY_MS: u32 = 30;

type ServerConnection = Connection<audio_client::Endpoint, audio_server::Endpoint>;
type ServerDispatcherSlot = DispatcherSlot<audio_client::Endpoint, audio_server::Endpoint>;

// The factory reaches the Browser, which brokers the connection. It calls the callback once with the transport of a
// new connection, or the reason there is none. The factory is called on the thread of the event loop that it was
// installed with, and the connection is made there. Any thread may call the callback.
pub type TransportFactory = Box<dyn Fn(TransportCallback) + Send + Sync>;
pub type AcquisitionCallback = Box<dyn FnOnce(ErrorOr<Arc<ClientConnection>>) + Send>;
// Resolves once the server reports the device format; rejects if it cannot open a device or dies first.
pub type StreamCreationCompletion = Box<dyn FnOnce(ErrorOr<Arc<RemotePlaybackStream>>) + Send>;
// Control thread. on_complete runs here when the server reports the request done or the connection dies, with the
// stream if it is still alive; it holds no reference to the stream.
pub(crate) type RequestCompletion = Box<dyn FnOnce(Option<Arc<RemotePlaybackStream>>) + Send>;

struct InstalledTransportFactory {
    factory: Arc<TransportFactory>,
    control_loop: EventLoopHandle,
}

struct ProcessState {
    transport_factory: Option<InstalledTransportFactory>,
    connection: Option<Arc<ClientConnection>>,
    acquisitions_awaiting_transport: Vec<AcquisitionCallback>,
    transport_is_requested: bool,
}

static PROCESS_STATE: Mutex<ProcessState> = Mutex::new(ProcessState {
    transport_factory: None,
    connection: None,
    acquisitions_awaiting_transport: Vec::new(),
    transport_is_requested: false,
});

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StreamRequest {
    Resume,
    Drain,
    Discard,
}

struct PendingRequest {
    stream_id: u64,
    on_complete: RequestCompletion,
}

struct PendingStream {
    completion: StreamCreationCompletion,
    session: Arc<OutputSession>,
    callback: AudioDataRequestCallback,
    initial_state: OutputState,
    target_latency_ms: u32,
}

struct ControlState {
    next_stream_id: u64,
    next_request_id: u64,
    pending_streams: BTreeMap<u64, PendingStream>,
    pending_requests: BTreeMap<u64, PendingRequest>,
    is_dead: bool,
}

struct QueuedRequest {
    // Weak, so that a request does not keep the pump calling the data callback of a stream that was dropped.
    stream: Weak<RemotePlaybackStream>,
    request: StreamRequest,
    completion: PlaybackStreamRequestCompletion,
}

struct PumpState {
    // Streams register themselves for their lifetime; the pump takes a reference only if one is still alive.
    streams: Vec<(u64, Weak<RemotePlaybackStream>)>,
    requests: Vec<QueuedRequest>,
    pump_should_exit: bool,
    pump_woken: bool,
    pump_period: Duration,
}

struct Pump {
    mutex: Mutex<PumpState>,
    condition: Condvar,
}

// A process's connection to the AudioServer, with the one pump thread that keeps every stream's ring filled.
pub struct ClientConnection {
    control_loop: EventLoopHandle,
    connection: Arc<ServerConnection>,
    dispatcher: ServerDispatcherSlot,
    control: Mutex<ControlState>,
    pump: Arc<Pump>,
    pump_thread: Option<JoinHandle<()>>,
}

impl ClientConnection {
    // The connections that the factory makes belong to the event loop, which must be that of the calling thread.
    pub fn set_transport_factory(event_loop: &EventLoopHandle, factory: Option<TransportFactory>) {
        let factory = factory.map(|factory| InstalledTransportFactory {
            factory: Arc::new(factory),
            control_loop: event_loop.clone(),
        });
        let replaced_factory = std::mem::replace(&mut PROCESS_STATE.lock().unwrap().transport_factory, factory);
        drop(replaced_factory);
    }

    pub fn has_transport_factory() -> bool {
        PROCESS_STATE.lock().unwrap().transport_factory.is_some()
    }

    // The process's connection, established on first use and replaced after it dies. Every request made while it is
    // being established is answered by that one attempt, in the order the requests were made.
    pub fn acquire_asynchronously(callback: AcquisitionCallback) {
        let mut process_state = PROCESS_STATE.lock().unwrap();
        if let Some(connection) = process_state.connection.clone() {
            drop(process_state);
            callback(Ok(connection));
            return;
        }
        let Some(transport_factory) = &process_state.transport_factory else {
            drop(process_state);
            callback(Err(Error::from_string_literal(
                "No audio server transport factory is installed",
            )));
            return;
        };
        let factory = transport_factory.factory.clone();
        let control_loop = transport_factory.control_loop.clone();

        process_state.acquisitions_awaiting_transport.push(callback);
        if process_state.transport_is_requested {
            return;
        }
        process_state.transport_is_requested = true;
        drop(process_state);
        let factory_loop = control_loop.clone();
        let on_transport: TransportCallback = Box::new(move |transport| {
            let connection_loop = control_loop.clone();
            run_on_control_loop(&control_loop, move || {
                let mut process_state = PROCESS_STATE.lock().unwrap();
                assert!(process_state.transport_is_requested);
                process_state.transport_is_requested = false;
                let acquisitions = std::mem::take(&mut process_state.acquisitions_awaiting_transport);
                let transport = match transport {
                    Ok(transport) => transport,
                    Err(error) => {
                        drop(process_state);
                        for acquisition in acquisitions {
                            acquisition(Err(error));
                        }
                        return;
                    }
                };

                let connection = ClientConnection::construct_on(transport, connection_loop);
                process_state.connection = Some(connection.clone());
                drop(process_state);
                for acquisition in acquisitions {
                    acquisition(Ok(connection.clone()));
                }
            });
        });
        run_on_control_loop(&factory_loop, move || factory(on_transport));
    }

    // The process's connection, if it has one now.
    pub fn established() -> Option<Arc<ClientConnection>> {
        PROCESS_STATE.lock().unwrap().connection.clone()
    }

    // Fails unless the connection exists or the factory answers before it returns.
    pub fn acquire() -> ErrorOr<Arc<ClientConnection>> {
        let result = Arc::new(Mutex::new(None));
        ClientConnection::acquire_asynchronously(Box::new({
            let result = result.clone();
            move |connection| *result.lock().unwrap() = Some(connection)
        }));
        let result = result.lock().unwrap().take();
        result.unwrap_or(Err(Error::from_string_literal(
            "The audio server connection is still being established",
        )))
    }

    // The connection belongs to the event loop, which must be that of the calling thread.
    pub(crate) fn construct_on(transport: Transport, control_loop: EventLoopHandle) -> Arc<ClientConnection> {
        Arc::new_cyclic(|weak_self: &Weak<ClientConnection>| {
            let (connection, dispatcher) = ServerDispatcherSlot::connect(transport, {
                let arrival_target = weak_self.clone();
                let event_loop = control_loop.clone();
                move || {
                    let arrival_target = arrival_target.clone();
                    event_loop.deferred_invoke(move || {
                        if let Some(connection) = arrival_target.upgrade() {
                            connection.dispatch();
                        }
                    });
                }
            });
            let pump = Arc::new(Pump {
                mutex: Mutex::new(PumpState {
                    streams: Vec::new(),
                    requests: Vec::new(),
                    pump_should_exit: false,
                    pump_woken: false,
                    pump_period: Duration::from_milliseconds(25),
                }),
                condition: Condvar::new(),
            });
            let pump_thread = std::thread::Builder::new()
                .name("Audio Pump".into())
                .spawn({
                    let pump = pump.clone();
                    let control_loop = control_loop.clone();
                    move || {
                        #[cfg(target_vendor = "apple")]
                        libipc_rust::mach::set_current_thread_qos_to_user_interactive();
                        pump_thread_main(&pump, &control_loop);
                    }
                })
                .expect("the pump thread starts");
            ClientConnection {
                control_loop,
                connection,
                dispatcher,
                control: Mutex::new(ControlState {
                    next_stream_id: 1,
                    next_request_id: 1,
                    pending_streams: BTreeMap::new(),
                    pending_requests: BTreeMap::new(),
                    is_dead: false,
                }),
                pump,
                pump_thread: Some(pump_thread),
            }
        })
    }

    pub fn event_loop(&self) -> &EventLoopHandle {
        &self.control_loop
    }

    pub fn post<Message: EndpointMessage<Endpoint = audio_server::Endpoint>>(&self, message: Message) {
        let _ = self.connection.post(message);
    }

    fn dispatch(self: &Arc<Self>) {
        let mut handler = self.clone();
        self.dispatcher.dispatch_arrived(&mut handler);
    }

    // Closes the connection and dies at once, as when the server goes away. Must be called on the connection's thread.
    pub fn shutdown(self: &Arc<Self>) {
        assert!(self.control_loop.is_current());
        if self.is_dead() {
            return;
        }
        self.dispatcher.close();
        self.die();
    }

    fn is_dead(&self) -> bool {
        self.control.lock().unwrap().is_dead
    }

    fn die(self: &Arc<Self>) {
        // NB: Forgetting this connection below can drop the last reference to it.
        let _keep_alive_until_death_is_handled = self.clone();
        self.control.lock().unwrap().is_dead = true;
        {
            let mut process_state = PROCESS_STATE.lock().unwrap();
            if process_state
                .connection
                .as_ref()
                .is_some_and(|connection| Arc::ptr_eq(connection, self))
            {
                process_state.connection = None;
            }
        }

        let pending_streams = std::mem::take(&mut self.control.lock().unwrap().pending_streams);
        for (_, pending) in pending_streams {
            (pending.completion)(Err(Error::from_string_literal(
                "Audio server connection died before the stream was created",
            )));
        }

        let live_streams: Vec<Arc<RemotePlaybackStream>> = {
            let pump_state = self.pump.mutex.lock().unwrap();
            pump_state
                .streams
                .iter()
                .filter_map(|(_, stream)| stream.upgrade())
                .collect()
        };
        for stream in &live_streams {
            stream.connection_lost();
        }

        let pending_requests = std::mem::take(&mut self.control.lock().unwrap().pending_requests);
        for (_, request) in pending_requests {
            (request.on_complete)(self.find_live_stream(request.stream_id));
        }
    }

    fn find_live_stream(&self, stream_id: u64) -> Option<Arc<RemotePlaybackStream>> {
        let pump_state = self.pump.mutex.lock().unwrap();
        pump_state
            .streams
            .iter()
            .filter(|(id, _)| *id == stream_id)
            .find_map(|(_, stream)| stream.upgrade())
    }

    // Resolves once the server reports the device format; rejects if it cannot open a device or dies first. The stream
    // keeps its session, as does its creation until then.
    pub fn create_stream(
        self: &Arc<Self>,
        initial_state: OutputState,
        target_latency_ms: u32,
        session: Arc<OutputSession>,
        callback: AudioDataRequestCallback,
        completion: StreamCreationCompletion,
    ) {
        if self.is_dead() {
            completion(Err(Error::from_string_literal("Audio server connection has died")));
            return;
        }
        session.declare_on(self);
        let session_id = session.id();
        let stream_id = {
            let mut control = self.control.lock().unwrap();
            let stream_id = control.next_stream_id;
            control.next_stream_id = stream_id.wrapping_add(1);
            control.pending_streams.insert(
                stream_id,
                PendingStream {
                    completion,
                    session,
                    callback,
                    initial_state,
                    target_latency_ms,
                },
            );
            stream_id
        };
        self.post(messages::CreateStream { stream_id, session_id });
    }

    pub(crate) fn session_rebound(&self, session_id: u64, group: PlaybackGroupId) {
        if self.is_dead() {
            return;
        }
        self.post(messages::RebindSession { session_id, group });
    }

    pub(crate) fn session_destroyed(&self, session_id: u64) {
        if self.is_dead() {
            return;
        }
        self.post(messages::DestroySession { session_id });
    }

    pub(crate) fn send_request(&self, stream_id: u64, request: StreamRequest, on_complete: RequestCompletion) {
        let request_id = {
            let mut control = self.control.lock().unwrap();
            if control.is_dead {
                drop(control);
                on_complete(self.find_live_stream(stream_id));
                return;
            }
            let request_id = control.next_request_id;
            control.next_request_id = request_id.wrapping_add(1);
            control
                .pending_requests
                .insert(request_id, PendingRequest { stream_id, on_complete });
            request_id
        };
        match request {
            StreamRequest::Resume => self.post(messages::ResumeStream { stream_id, request_id }),
            StreamRequest::Drain => self.post(messages::DrainStream { stream_id, request_id }),
            StreamRequest::Discard => self.post(messages::DiscardStream { stream_id, request_id }),
        }
    }

    pub(crate) fn stream_destroyed(&self, stream_id: u64) {
        if self.is_dead() {
            return;
        }
        self.post(messages::DestroyStream { stream_id });
    }

    pub(crate) fn register_stream(&self, stream_id: u64, stream: Weak<RemotePlaybackStream>) {
        let mut pump_state = self.pump.mutex.lock().unwrap();
        pump_state.streams.push((stream_id, stream));
        pump_state.pump_woken = true;
        self.pump.condition.notify_one();
    }

    pub(crate) fn unregister_stream(&self, stream: *const RemotePlaybackStream) {
        let mut pump_state = self.pump.mutex.lock().unwrap();
        if let Some(index) = pump_state
            .streams
            .iter()
            .position(|(_, candidate)| std::ptr::eq(candidate.as_ptr(), stream))
        {
            pump_state.streams.remove(index);
        }
    }

    // Any thread. The pump applies the requests in order, while no data callback is running.
    pub(crate) fn queue_request(
        &self,
        stream: Weak<RemotePlaybackStream>,
        request: StreamRequest,
        completion: PlaybackStreamRequestCompletion,
    ) {
        let mut pump_state = self.pump.mutex.lock().unwrap();
        pump_state.requests.push(QueuedRequest {
            stream,
            request,
            completion,
        });
        pump_state.pump_woken = true;
        self.pump.condition.notify_one();
    }

    // Any thread.
    pub(crate) fn wake_pump(&self) {
        let mut pump_state = self.pump.mutex.lock().unwrap();
        pump_state.pump_woken = true;
        self.pump.condition.notify_one();
    }
}

impl Drop for ClientConnection {
    fn drop(&mut self) {
        {
            let mut pump_state = self.pump.mutex.lock().unwrap();
            pump_state.pump_should_exit = true;
            self.pump.condition.notify_all();
        }
        if let Some(pump_thread) = self.pump_thread.take()
            && pump_thread.thread().id() != std::thread::current().id()
        {
            let _ = pump_thread.join();
        }
    }
}

impl audio_client::Handler for Arc<ClientConnection> {
    fn stream_created(&mut self, message: client_messages::StreamCreated) -> Result<(), Misbehavior> {
        let client_messages::StreamCreated {
            stream_id,
            sample_specification,
            device_latency_ms,
        } = message;
        let pending = self.control.lock().unwrap().pending_streams.remove(&stream_id);
        let Some(pending) = pending else {
            self.post(messages::DestroyStream { stream_id });
            return Ok(());
        };
        if !sample_specification.is_valid() || sample_specification.sample_rate() > MAX_AUDIO_SAMPLE_RATE {
            self.post(messages::DestroyStream { stream_id });
            (pending.completion)(Err(Error::from_string_literal(
                "Audio server reported an invalid device format",
            )));
            return Ok(());
        }
        let mut ring_latency_ms = MINIMUM_RING_LATENCY_MS;
        if pending.target_latency_ms > device_latency_ms.wrapping_add(MINIMUM_RING_LATENCY_MS) {
            ring_latency_ms = pending.target_latency_ms.wrapping_sub(device_latency_ms);
        }
        {
            let mut pump_state = self.pump.mutex.lock().unwrap();
            pump_state.pump_period = pump_state
                .pump_period
                .min(Duration::from_milliseconds(i64::from((ring_latency_ms / 4).max(1))));
        }
        let stream = RemotePlaybackStream::create(
            self,
            stream_id,
            pending.session,
            sample_specification,
            ring_latency_ms,
            pending.initial_state,
            pending.callback,
        );
        (pending.completion)(Ok(stream));
        Ok(())
    }

    fn stream_creation_failed(&mut self, message: client_messages::StreamCreationFailed) -> Result<(), Misbehavior> {
        let pending = self.control.lock().unwrap().pending_streams.remove(&message.stream_id);
        let Some(pending) = pending else {
            return Ok(());
        };
        (pending.completion)(Err(Error::from_string_literal(
            "Audio server could not open an output device",
        )));
        Ok(())
    }

    fn stream_request_completed(
        &mut self,
        message: client_messages::StreamRequestCompleted,
    ) -> Result<(), Misbehavior> {
        let request = match self.control.lock().unwrap().pending_requests.entry(message.request_id) {
            Entry::Vacant(_) => return Ok(()),
            Entry::Occupied(entry) if entry.get().stream_id != message.stream_id => {
                return Err(Misbehavior("Request completed for another stream"));
            }
            Entry::Occupied(entry) => entry.remove(),
        };
        (request.on_complete)(self.find_live_stream(message.stream_id));
        Ok(())
    }

    fn stream_lost(&mut self, message: client_messages::StreamLost) -> Result<(), Misbehavior> {
        if let Some(stream) = self.find_live_stream(message.stream_id) {
            stream.connection_lost();
        }
        Ok(())
    }

    fn devices_changed(&mut self, _: client_messages::DevicesChanged) -> Result<(), Misbehavior> {
        Ok(())
    }

    fn record_stream_created(&mut self, message: client_messages::RecordStreamCreated) -> Result<(), Misbehavior> {
        self.post(messages::DestroyRecordStream {
            stream_id: message.stream_id,
        });
        Ok(())
    }

    fn record_stream_creation_failed(
        &mut self,
        _: client_messages::RecordStreamCreationFailed,
    ) -> Result<(), Misbehavior> {
        Ok(())
    }

    fn record_stream_closed(&mut self, _: client_messages::RecordStreamClosed) -> Result<(), Misbehavior> {
        Ok(())
    }

    fn peer_disconnected(&mut self) {
        self.die();
    }
}

// Must not be called while a data callback is running.
fn apply_queued_requests(pump: &Pump, control_loop: &EventLoopHandle) {
    let requests = std::mem::take(&mut pump.mutex.lock().unwrap().requests);
    for queued in requests {
        if let Some(stream) = queued.stream.upgrade() {
            stream.apply_request(queued.request, queued.completion);
        } else {
            control_loop.deferred_invoke(move || (queued.completion)(Ok(())));
        }
    }
}

fn pump_thread_main(pump: &Pump, control_loop: &EventLoopHandle) {
    let mut scratch = Vec::new();
    let mut streams: Vec<Arc<RemotePlaybackStream>> = Vec::new();
    let mut locker = pump.mutex.lock().unwrap();
    while !locker.pump_should_exit {
        streams.extend(locker.streams.iter().filter_map(|(_, stream)| stream.upgrade()));
        locker.pump_woken = false;

        if streams.is_empty() && locker.requests.is_empty() {
            locker = pump.condition.wait(locker).unwrap();
            continue;
        }

        let period = locker.pump_period;
        drop(locker);
        apply_queued_requests(pump, control_loop);
        for stream in &streams {
            stream.fill(&mut scratch);
            // A request that came during the callback applies before the next stream is asked for data.
            apply_queued_requests(pump, control_loop);
        }
        // Drop the references before sleeping, so a stream's last reference does not idle here.
        streams.clear();
        locker = pump.mutex.lock().unwrap();

        if !locker.pump_woken && !locker.pump_should_exit {
            locker = pump.condition.wait_timeout(locker, period.to_std_duration()).unwrap().0;
        }
    }
    drop(locker);
    // The requests that are left are for streams that are gone, and still have to complete.
    apply_queued_requests(pump, control_loop);
}

#[cfg(all(test, unix))]
mod tests;
