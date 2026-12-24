/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::ipc_types::video_decoder_client;
use crate::ipc_types::{Media_DecoderCreationResult, Media_HostedDecoderInfo, video_decoder_server};
use ak::error::{Error, ErrorOr};
use ak::time::{Duration, MonotonicTime};
use libcore_rust::anonymous_buffer::{AnonymousBuffer, WritableSharedMemoryMapping};
use libcore_rust::event_loop_handle::EventLoopHandle;
use libipc_rust::transport::{Transport, TransportCallback};
use libipc_rust::wire::Misbehavior;
use libipc_rust::{Connection, DispatcherSlot};
use libmedia_rust::codec_id::{CodecID, track_type_from_codec_id};
use libmedia_rust::codec_parameters::ParsedCodec;
use libmedia_rust::codecs::vp9;
use libmedia_rust::coded_frame::CodedFrame;
use libmedia_rust::color::color_metadata::ColorMetadata;
use libmedia_rust::decoder_capabilities::{DecoderCapabilities, VideoDecoderCapabilitiesTable};
use libmedia_rust::decoder_error::{
    DecoderError, DecoderErrorCategory, DecoderErrorOr, is_stream_control_flow, try_copy_bytes,
};
use libmedia_rust::decoder_selection::MAXIMUM_DECODER_COUNT_IN_SET;
use libmedia_rust::thread_safe_weakable::{ThreadSafeWeakRef, ThreadSafeWeakable};
use libmedia_rust::track_type::TrackType;
use libmedia_rust::video_decoder::{
    DecodeCompletedCallback, DecodeCompletion, DecodeIntent, StorageFreedCallback, VideoDecoder,
};
use libmedia_rust::video_decoder_registry::{DecoderSearch, VideoDecoderInSet};
use libmedia_rust::video_frame::VideoFrame;
use libmedia_rust::video_frame_pool::create_received_video_frame;
use libmediadecoders_rust::ready_outputs::ReadyOutputs;
use libmediadecoders_rust::video_bitstream_analysis::VideoBitstreamAnalysis;
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, SendError, Sender, channel, sync_channel};
use std::sync::{Arc, Condvar, Mutex, OnceLock, Weak};
use std::thread::ThreadId;

const MINIMUM_RING_SIZE: usize = 4 * 1024 * 1024;
const MAXIMUM_RING_SIZE: usize = 256 * 1024 * 1024;

fn size_of_ring_to_replace(ring_size: usize, frame_size: usize) -> usize {
    let mut new_ring_size = ring_size.wrapping_mul(2).max(MINIMUM_RING_SIZE);
    while new_ring_size < frame_size.wrapping_mul(4) && new_ring_size < MAXIMUM_RING_SIZE {
        new_ring_size = new_ring_size.wrapping_mul(2);
    }
    new_ring_size.min(MAXIMUM_RING_SIZE)
}

type ServerConnection = Connection<video_decoder_client::Endpoint, video_decoder_server::Endpoint>;
type ServerDispatcherSlot = DispatcherSlot<video_decoder_client::Endpoint, video_decoder_server::Endpoint>;

type ConnectionEventLoopTask = Box<dyn FnOnce() + Send>;

struct ConnectionEventLoop {
    task_sender: Sender<ConnectionEventLoopTask>,
}

impl ConnectionEventLoop {
    fn new() -> (Self, Receiver<ConnectionEventLoopTask>) {
        let (task_sender, task_receiver) = channel();
        (Self { task_sender }, task_receiver)
    }

    fn deferred_invoke(&self, invokee: impl FnOnce() + Send + 'static) {
        // A task posted after the thread is gone is leaked, since it may hold what only that thread may drop.
        if let Err(SendError(task)) = self.task_sender.send(Box::new(invokee)) {
            std::mem::forget(task);
        }
    }

    fn exec(task_receiver: Receiver<ConnectionEventLoopTask>) {
        for task in task_receiver {
            task();
        }
    }
}

struct EventLoopThread {
    event_loop: ConnectionEventLoop,
    thread_id: ThreadId,
}

fn is_current_thread(thread_id: ThreadId) -> bool {
    std::thread::current().id() == thread_id
}

struct Output {
    frame: Arc<VideoFrame>,
    decoder_name: String,
}

// A coded frame the server has yet to answer, whose data occupies its range of the ring until then.
struct SubmissionInFlight {
    ring_serial: u64,
    offset: u64,
    size: u64,
    generation: u32,
}

struct State {
    connection: ThreadSafeWeakRef<VideoDecoderClientConnection>,
    decoder_id: u64,
    generation: u32,
    connection_was_lost: bool,
    // The server's answers are not wanted anymore, though the frames the decoder handed out still go back to it.
    decoder_was_destroyed: bool,

    outputs: ReadyOutputs<Output>,
    submissions_in_flight: VecDeque<SubmissionInFlight>,
    // Each frame submitted in this generation may fail once, and the session itself may fail once.
    failures_the_server_may_report: usize,
    // When the server last showed that it is not stuck, by answering or by being given something new to answer.
    last_progress_time: MonotonicTime,
    server_decoder_has_any_decode_in_progress: bool,
    // Which of the server's decoders it created, once it has, and that decoder's latest name.
    created_decoder: Option<Media_HostedDecoderInfo>,
    decoder_name: String,

    // Called under the mutex when the server reports something the decoder's caller is not already waiting for, so
    // that destroying the decoder, which clears it, ends its calls.
    decode_completed_callback: Option<DecodeCompletedCallback>,
    caller_is_waiting_for_output: bool,

    // Set once before any frame is submitted, and called after the mutex is released.
    storage_freed_callback: Option<Arc<dyn Fn() + Send + Sync>>,
    // Set while the server waits for a frame to be released, which our caller is then answered TryAgain for. The server
    // reports nothing else while it waits, so anything it reports for the generation it waited in ends the wait too.
    server_is_waiting_for_storage: bool,
}

impl State {
    fn submissions_in_flight_of_current_generation(&self) -> usize {
        let mut count: usize = 0;
        for submission in &self.submissions_in_flight {
            if submission.generation == self.generation {
                count = count.wrapping_add(1);
            }
        }
        count
    }

    // Returns whether the server was waiting for storage, so that the storage freed callback must be called.
    #[must_use]
    fn clear_server_wait_for_storage_while_locked(&mut self) -> bool {
        if !std::mem::replace(&mut self.server_is_waiting_for_storage, false) {
            return false;
        }
        self.note_progress_while_locked();
        true
    }

    fn note_progress_while_locked(&mut self) {
        self.last_progress_time = MonotonicTime::now_coarse();
    }

    // Returns whether the server was waiting for this release, so that the storage freed callback must be called.
    #[must_use]
    fn release_frame_to_server_while_locked(&mut self, frame_id: u64) -> bool {
        self.connection.with_target(|connection| {
            connection.async_release_frame(frame_id);
        });
        self.clear_server_wait_for_storage_while_locked()
    }

    fn has_any_decode_in_progress_while_locked(&self) -> bool {
        if self.submissions_in_flight_of_current_generation() > 0 || self.server_decoder_has_any_decode_in_progress {
            return true;
        }
        !self.outputs.is_empty()
    }

    fn tell_caller_of_new_state_while_locked(&self, completion: DecodeCompletion) {
        if !self.caller_is_waiting_for_output
            && let Some(decode_completed_callback) = &self.decode_completed_callback
        {
            decode_completed_callback(completion);
        }
    }
}

// Shared by a decoder with the connection that routes its server's answers to it.
struct SharedState {
    mutex: Mutex<State>,
    server_decoder_state_changed: Condvar,
}

impl SharedState {
    fn new() -> Self {
        Self {
            mutex: Mutex::new(State {
                connection: ThreadSafeWeakRef::default(),
                decoder_id: 0,
                generation: 0,
                connection_was_lost: false,
                decoder_was_destroyed: false,
                outputs: ReadyOutputs::new(),
                submissions_in_flight: VecDeque::new(),
                failures_the_server_may_report: 1,
                last_progress_time: MonotonicTime::now_coarse(),
                server_decoder_has_any_decode_in_progress: false,
                created_decoder: None,
                decoder_name: String::new(),
                decode_completed_callback: None,
                caller_is_waiting_for_output: false,
                storage_freed_callback: None,
                server_is_waiting_for_storage: false,
            }),
            server_decoder_state_changed: Condvar::new(),
        }
    }

    // The outputs are returned to be dropped after the mutex is released, since releasing their frames takes it.
    #[must_use]
    fn forget_server_while_locked(&self, state: &mut State) -> ReadyOutputs<Output> {
        state.connection_was_lost = true;
        state.connection = ThreadSafeWeakRef::default();
        let forgotten_outputs = std::mem::take(&mut state.outputs);
        state.server_is_waiting_for_storage = false;
        state.submissions_in_flight.clear();
        state.failures_the_server_may_report = 1;
        state.server_decoder_has_any_decode_in_progress = false;
        state.created_decoder = None;
        self.server_decoder_state_changed.notify_all();
        forgotten_outputs
    }
}

// The requester is called on the event loop of the thread installing it, and answers through the callback on that
// thread, at once or later. Decoders are created on other threads, which wait for the answer; the installing thread
// never creates one, since it could not return to its event loop while waiting.
pub type TransportRequester = Box<dyn Fn(TransportCallback) + Send + Sync>;
// Called on the same event loop as the requester, so the report comes before the request for a replacement.
pub type UnresponsiveServerReporter = Box<dyn Fn() + Send + Sync>;
// Gets the bytes of a VideoDecoderCapabilitiesTable, or nothing if no server could say what it can decode.
pub type CapabilitiesCallback = Box<dyn FnOnce(Option<Vec<u8>>) + Send>;
// Called on that event loop as well, and answers through the callback, or drops it if there is nobody to ask.
pub type CapabilitiesRequester = Box<dyn Fn(CapabilitiesCallback) + Send + Sync>;

struct ServerBroker {
    transport_requester: Option<TransportRequester>,
    unresponsive_server_reporter: Option<UnresponsiveServerReporter>,
    capabilities_requester: Option<CapabilitiesRequester>,
    transport_requester_event_loop: EventLoopHandle,
}

static SERVER_BROKER: Mutex<Option<Arc<ServerBroker>>> = Mutex::new(None);
static MILLISECONDS_WITHOUT_PROGRESS_UNTIL_SERVER_IS_STUCK: AtomicI64 = AtomicI64::new(10_000);

fn server_broker() -> Option<Arc<ServerBroker>> {
    SERVER_BROKER.lock().unwrap().clone()
}

fn transport_requester_is_installed() -> bool {
    server_broker().is_some_and(|broker| broker.transport_requester.is_some())
}

struct TransportRequest {
    is_in_flight: bool,
    requests_answered: u64,
}

// A request for a transport is in flight until its answer has been turned into a connection, or found to be none.
static TRANSPORT_REQUEST_MUTEX: Mutex<TransportRequest> = Mutex::new(TransportRequest {
    is_in_flight: false,
    requests_answered: 0,
});
static TRANSPORT_REQUEST_CONDITION: Condvar = Condvar::new();

// What the Browser last said that the decoders of a server can decode. While there is no table, that is not known, which
// is not to say that they can decode nothing.
static CAPABILITIES: Mutex<Option<VideoDecoderCapabilitiesTable>> = Mutex::new(None);

fn read_capabilities(table: &[u8]) -> Option<VideoDecoderCapabilitiesTable> {
    VideoDecoderCapabilitiesTable::from_bytes(table)
        .inspect_err(|error| ak::dbgln!("Could not read what the video decoder server can decode: {:?}", error))
        .ok()
}

static NEXT_DECODER_ID: AtomicU64 = AtomicU64::new(1);

fn run_on_thread<T: Send + 'static>(thread: &EventLoopThread, function: impl FnOnce() -> T + Send + 'static) -> T {
    if is_current_thread(thread.thread_id) {
        return function();
    }

    let (sender, receiver) = sync_channel(1);
    thread.event_loop.deferred_invoke(move || {
        let _ = sender.send(function());
    });
    receiver.recv().unwrap()
}

// The connection's answers are handled here rather than on a busy event loop, since each one can hold up a decode.
// This thread never waits on another.
fn connection_thread() -> &'static EventLoopThread {
    static CONNECTION_THREAD: OnceLock<EventLoopThread> = OnceLock::new();
    CONNECTION_THREAD.get_or_init(|| {
        let (event_loop, task_receiver) = ConnectionEventLoop::new();
        let thread = std::thread::Builder::new()
            .name("VideoDecoderIPC".to_string())
            .spawn(move || ConnectionEventLoop::exec(task_receiver))
            .unwrap();
        EventLoopThread {
            event_loop,
            thread_id: thread.thread().id(),
        }
    })
}

fn run_on_connection_thread<T: Send + 'static>(function: impl FnOnce() -> T + Send + 'static) -> T {
    run_on_thread(connection_thread(), function)
}

thread_local! {
    // Only the connection thread uses this.
    static CONNECTION: RefCell<Option<OwnedConnection>> = const { RefCell::new(None) };
}
// The connection that is open, for other threads to reach.
static CURRENT_CONNECTION: Mutex<Option<ThreadSafeWeakRef<VideoDecoderClientConnection>>> = Mutex::new(None);

// What the decoder's caller is told of once the mutex is released: new state to take, through the decode completed
// callback unless it is already waiting, and the end of a wait for storage it was answered TryAgain for, through
// the storage freed callback.
#[derive(Default)]
struct CallerWakeup {
    has_something_to_take: bool,
    storage_was_freed: bool,
}

// The connection thread's hold on the connection, with what other threads reach it through.
struct OwnedConnection {
    connection: Arc<VideoDecoderClientConnection>,
    weakable: ThreadSafeWeakable<VideoDecoderClientConnection>,
}

// The connection to the VideoDecoderServer, used only on the connection thread except through weak references, whose
// targets are reached under the reference's lock.
struct VideoDecoderClientConnection {
    connection: Arc<ServerConnection>,

    // Only the connection thread uses these.
    dispatcher: ServerDispatcherSlot,
    died: AtomicBool,

    decoders: Mutex<HashMap<u64, Arc<SharedState>>>,
}

impl VideoDecoderClientConnection {
    fn acquire() -> ErrorOr<ThreadSafeWeakRef<VideoDecoderClientConnection>> {
        assert!(!is_current_thread(connection_thread().thread_id));
        if let Some(connection) = Self::current() {
            return Ok(connection);
        }

        let broker = server_broker();
        let Some(broker) = broker.filter(|broker| broker.transport_requester.is_some()) else {
            return Err(Error::from_string_literal(
                "No video decoder server transport requester is installed",
            ));
        };
        // The requester answers through its thread's event loop, which that thread could not return to while waiting.
        assert!(!broker.transport_requester_event_loop.is_current());

        let mut transport_request = TRANSPORT_REQUEST_MUTEX.lock().unwrap();
        // A request answered since the check above has already connected.
        if let Some(connection) = Self::current() {
            return Ok(connection);
        }
        let requests_answered = transport_request.requests_answered;
        if !transport_request.is_in_flight {
            transport_request.is_in_flight = true;
            let requesting_broker = broker.clone();
            broker.transport_requester_event_loop.deferred_invoke(move || {
                (requesting_broker.transport_requester.as_ref().unwrap())(Box::new(Self::transport_answered));
            });
        }
        let _transport_request = TRANSPORT_REQUEST_CONDITION
            .wait_while(transport_request, |transport_request| {
                transport_request.requests_answered == requests_answered
            })
            .unwrap();

        if let Some(connection) = Self::current() {
            return Ok(connection);
        }
        Err(Error::from_string_literal(
            "Could not connect to a video decoder server",
        ))
    }

    fn transport_answered(transport: ErrorOr<Transport>) {
        assert!(server_broker().is_some_and(|broker| broker.transport_requester_event_loop.is_current()));
        match transport {
            Err(error) => {
                ak::dbgln!("Could not get a transport to a video decoder server: {}", error);
            }
            Ok(transport) => {
                run_on_connection_thread(move || {
                    let created_connection = VideoDecoderClientConnection::new(transport);
                    let weakable = ThreadSafeWeakable::new(created_connection.clone());
                    let connection = weakable.make_weak_ref();
                    let replaced_connection = CONNECTION.with_borrow_mut(|current_connection| {
                        current_connection.replace(OwnedConnection {
                            connection: created_connection,
                            weakable,
                        })
                    });
                    if let Some(replaced_connection) = replaced_connection {
                        replaced_connection.weakable.revoke_weak_refs();
                    }
                    let mut current_connection = CURRENT_CONNECTION.lock().unwrap();
                    *current_connection = Some(connection);
                });
            }
        }

        let mut transport_request = TRANSPORT_REQUEST_MUTEX.lock().unwrap();
        transport_request.is_in_flight = false;
        transport_request.requests_answered = transport_request.requests_answered.wrapping_add(1);
        TRANSPORT_REQUEST_CONDITION.notify_all();
    }

    // Reports the server and shuts the connection down on its own thread, where its death is handled, for a caller
    // that found the server stuck from any other thread. The report is posted before the death is handled, so that it
    // reaches the reporter's event loop before any request for a replacement.
    fn disconnect_from_unresponsive_server(connection: ThreadSafeWeakRef<VideoDecoderClientConnection>) {
        connection_thread().event_loop.deferred_invoke(move || {
            // Shutting down revokes the weak reference, so it happens outside the reference's lock.
            let Some(strong_connection) = Self::current_on_connection_thread() else {
                return;
            };
            let is_current_connection =
                connection.with_target(|target| std::ptr::eq(target, Arc::as_ptr(&strong_connection)));
            if is_current_connection != Some(true) {
                return;
            }
            if let Some(broker) = server_broker()
                && broker.unresponsive_server_reporter.is_some()
            {
                let reporting_broker = broker.clone();
                broker.transport_requester_event_loop.deferred_invoke(move || {
                    (reporting_broker.unresponsive_server_reporter.as_ref().unwrap())();
                });
            }
            strong_connection.shutdown();
        });
    }

    fn register_decoder(&self, decoder_id: u64, state: Arc<SharedState>) {
        let mut decoders = self.decoders.lock().unwrap();
        decoders.insert(decoder_id, state);
    }

    fn unregister_decoder(&self, decoder_id: u64) {
        let mut decoders = self.decoders.lock().unwrap();
        decoders.remove(&decoder_id);
    }

    fn new(transport: Transport) -> Arc<Self> {
        Arc::new_cyclic(|connection: &Weak<Self>| {
            let arrival_target = connection.clone();
            let (server_connection, dispatcher) = ServerDispatcherSlot::connect(transport, move || {
                let arrival_target = arrival_target.clone();
                connection_thread().event_loop.deferred_invoke(move || {
                    if let Some(connection) = arrival_target.upgrade() {
                        connection.dispatch();
                    }
                });
            });
            Self {
                connection: server_connection,
                dispatcher,
                died: AtomicBool::new(false),
                decoders: Mutex::new(HashMap::new()),
            }
        })
    }

    fn current_on_connection_thread() -> Option<Arc<VideoDecoderClientConnection>> {
        CONNECTION.with_borrow(|current_connection| {
            current_connection
                .as_ref()
                .map(|current_connection| current_connection.connection.clone())
        })
    }

    fn revoke_weak_refs(&self) {
        CONNECTION.with_borrow(|current_connection| {
            // Only the connection that this thread has open still has weak references to revoke.
            if let Some(current_connection) = current_connection
                && std::ptr::eq(Arc::as_ptr(&current_connection.connection), self)
            {
                current_connection.weakable.revoke_weak_refs();
            }
        });
    }

    fn current() -> Option<ThreadSafeWeakRef<VideoDecoderClientConnection>> {
        let current_connection = CURRENT_CONNECTION.lock().unwrap();
        current_connection.clone()
    }

    fn dispatch(self: &Arc<Self>) {
        let mut handler = self.clone();
        self.dispatcher.dispatch_arrived(&mut handler);
    }

    fn shutdown(self: &Arc<Self>) {
        if self.died.swap(true, Ordering::Relaxed) {
            return;
        }
        self.dispatcher.close();
        self.die();
    }

    fn die(self: &Arc<Self>) {
        // NB: Forgetting this connection below can drop the last reference to it.
        let _keep_alive_until_death_is_handled = self.clone();
        self.revoke_weak_refs();
        let forgotten_connection = CONNECTION.with_borrow_mut(|connection| {
            if !connection
                .as_ref()
                .is_some_and(|connection| Arc::ptr_eq(&connection.connection, self))
            {
                return None;
            }
            let mut current_connection = CURRENT_CONNECTION.lock().unwrap();
            *current_connection = None;
            connection.take()
        });
        drop(forgotten_connection);

        let decoders = {
            let mut decoders = self.decoders.lock().unwrap();
            std::mem::take(&mut *decoders)
        };
        for (decoder_id, state) in decoders {
            let forgotten_outputs;
            {
                let mut locked_state = state.mutex.lock().unwrap();
                if locked_state.decoder_id != decoder_id {
                    continue;
                }
                forgotten_outputs = state.forget_server_while_locked(&mut locked_state);
                locked_state.tell_caller_of_new_state_while_locked(DecodeCompletion::ProducedOutput);
            }
            drop(forgotten_outputs);
        }
    }

    fn find_decoder(&self, decoder_id: u64) -> Option<Arc<SharedState>> {
        let decoders = self.decoders.lock().unwrap();
        decoders.get(&decoder_id).cloned()
    }

    // Returns whether the server reported for a decoder that is still known.
    fn with_decoder(&self, decoder_id: u64, callback: impl FnOnce(&mut State) -> CallerWakeup) -> bool {
        let Some(state) = self.find_decoder(decoder_id) else {
            return false;
        };
        let mut storage_freed_callback = None;
        {
            let mut locked_state = state.mutex.lock().unwrap();
            if locked_state.decoder_id != decoder_id || locked_state.decoder_was_destroyed {
                return false;
            }
            let any_decode_was_in_progress = locked_state.has_any_decode_in_progress_while_locked();
            let wakeup = callback(&mut locked_state);
            state.server_decoder_state_changed.notify_all();
            if wakeup.has_something_to_take {
                locked_state.tell_caller_of_new_state_while_locked(DecodeCompletion::ProducedOutput);
            } else if any_decode_was_in_progress && !locked_state.has_any_decode_in_progress_while_locked() {
                locked_state.tell_caller_of_new_state_while_locked(DecodeCompletion::ProducedNothing);
            }
            if wakeup.storage_was_freed {
                storage_freed_callback = locked_state.storage_freed_callback.clone();
            }
        }
        if let Some(storage_freed_callback) = storage_freed_callback {
            storage_freed_callback();
        }
        true
    }

    // A server that breaks the protocol is treated as lost, so that its decoders start over with a new one.
    fn disconnect_misbehaving_server(&self, reason: &'static str, error: &Error) -> Misbehavior {
        ak::dbgln!(
            "The video decoder server misbehaved ({}: {}), disconnecting.",
            reason,
            error
        );
        Misbehavior(reason)
    }

    fn async_release_frame(&self, frame_id: u64) {
        let _ = self
            .connection
            .post(video_decoder_server::messages::ReleaseFrame { frame_id });
    }
}

impl video_decoder_client::Handler for Arc<VideoDecoderClientConnection> {
    fn frame_decoded(&mut self, message: video_decoder_client::messages::FrameDecoded) -> Result<(), Misbehavior> {
        let video_decoder_client::messages::FrameDecoded {
            decoder_id,
            generation,
            frame_id,
            metadata,
            pixels,
        } = message;
        let Some(state) = self.find_decoder(decoder_id) else {
            self.async_release_frame(frame_id);
            return Ok(());
        };

        // A frame can outlive the server it came from, whose replacement must not hear of its release.
        let release_to_server = move || {
            let mut storage_freed_callback = None;
            {
                let mut locked_state = state.mutex.lock().unwrap();
                if locked_state.decoder_id != decoder_id {
                    return;
                }
                let server_was_waiting_for_storage = locked_state.release_frame_to_server_while_locked(frame_id);
                if server_was_waiting_for_storage {
                    storage_freed_callback = locked_state.storage_freed_callback.clone();
                }
            }
            if let Some(storage_freed_callback) = storage_freed_callback {
                storage_freed_callback();
            }
        };
        let frame = match create_received_video_frame(&metadata, pixels, None, 0, Some(Box::new(release_to_server))) {
            Ok(frame) => frame,
            Err(error) => return Err(self.disconnect_misbehaving_server("unusable frame", &error)),
        };

        // A frame nobody takes is dropped after the mutex is released, since releasing it takes the mutex.
        let mut frame = Some(frame);
        self.with_decoder(decoder_id, |state| {
            if generation != state.generation {
                return CallerWakeup::default();
            }
            let storage_was_freed = state.clear_server_wait_for_storage_while_locked();
            state.note_progress_while_locked();
            let decoder_name = state.decoder_name.clone();
            state.outputs.push(Output {
                frame: frame.take().unwrap(),
                decoder_name,
            });
            CallerWakeup {
                has_something_to_take: true,
                storage_was_freed,
            }
        });
        drop(frame);
        Ok(())
    }

    fn decoder_waiting_for_storage(
        &mut self,
        message: video_decoder_client::messages::DecoderWaitingForStorage,
    ) -> Result<(), Misbehavior> {
        self.with_decoder(message.decoder_id, |state| {
            if message.generation == state.generation {
                state.server_is_waiting_for_storage = true;
            }
            CallerWakeup::default()
        });
        Ok(())
    }

    fn any_decode_in_progress_changed(
        &mut self,
        message: video_decoder_client::messages::AnyDecodeInProgressChanged,
    ) -> Result<(), Misbehavior> {
        self.with_decoder(message.decoder_id, |state| {
            state.server_decoder_has_any_decode_in_progress = message.any_decode_is_in_progress;
            CallerWakeup::default()
        });
        Ok(())
    }

    fn decoder_renamed(&mut self, message: video_decoder_client::messages::DecoderRenamed) -> Result<(), Misbehavior> {
        self.with_decoder(message.decoder_id, |state| {
            state.decoder_name = String::from_utf8_lossy(message.name.as_bytes()).into_owned();
            CallerWakeup::default()
        });
        Ok(())
    }

    fn decoder_failed(&mut self, message: video_decoder_client::messages::DecoderFailed) -> Result<(), Misbehavior> {
        let video_decoder_client::messages::DecoderFailed {
            decoder_id,
            generation,
            error,
        } = message;
        if is_stream_control_flow(error.category()) {
            return Err(self.disconnect_misbehaving_server(
                "decoder failure",
                &Error::from_string_literal("Failed with a category that only a media stream reports"),
            ));
        }
        if matches!(
            error.category(),
            DecoderErrorCategory::NeedsMoreInput
                | DecoderErrorCategory::TryAgain
                | DecoderErrorCategory::EndOfStream
                | DecoderErrorCategory::NeedsResubmission
        ) {
            return Err(self.disconnect_misbehaving_server(
                "decoder failure",
                &Error::from_string_literal("Failed with a category that is not a failure"),
            ));
        }
        let mut failed_more_often_than_allowed = false;
        self.with_decoder(decoder_id, |state| {
            if generation != state.generation {
                return CallerWakeup::default();
            }
            let Some(failures_the_server_may_still_report) = state.failures_the_server_may_report.checked_sub(1) else {
                failed_more_often_than_allowed = true;
                return CallerWakeup::default();
            };
            state.failures_the_server_may_report = failures_the_server_may_still_report;
            let storage_was_freed = state.clear_server_wait_for_storage_while_locked();
            state.note_progress_while_locked();
            state.outputs.push_failure(error);
            CallerWakeup {
                has_something_to_take: true,
                storage_was_freed,
            }
        });
        if failed_more_often_than_allowed {
            return Err(self.disconnect_misbehaving_server(
                "decoder failure",
                &Error::from_string_literal("Reported more failures than frames were submitted"),
            ));
        }
        Ok(())
    }

    fn peer_disconnected(&mut self) {
        if self.died.swap(true, Ordering::Relaxed) {
            return;
        }
        self.die();
    }
}

// Decodes in the VideoDecoderServer, with the first of the server's decoders that can decode the codec, starting at a
// given index. Creating the decoder waits for the server to have created its own. Coded frames are written to a
// shared-memory ring and submitted without waiting,
// and the server answers each one once it has consumed it. Output is waited for once the current generation's frames
// the server has yet to answer reach the maximum in flight, unless the server waits for one of its slots to be
// released here, which is answered with TryAgain.
//
// If the server is lost, or makes no progress for too long while it is waited on, the next call reports
// NeedsResubmission, and the coded frames submitted after it, starting from a keyframe, go to a new server. A decoder
// that cannot get a new server, which whoever launches them decides, answers NotImplemented instead, so that its stream
// falls back to the next decoder. A server found stuck is reported, so that whoever launched it can end it.
pub struct RemoteVideoDecoder {
    codec: ParsedCodec,
    codec_configuration: Vec<u8>,
    // The decoder to start from on the server, which, once the server has created one, is the one it created, so that
    // a replacement server creates the same one again.
    hosted_decoder_index: u32,
    decoder_search: DecoderSearch,
    name: String,
    state: Arc<SharedState>,

    // Only the caller's thread uses these.
    // Follows the frames given to the server's decoder, from its creation on.
    bitstream_analysis: Option<VideoBitstreamAnalysis>,
    reached_end_of_stream: bool,
    server_loss_was_reported: bool,
    output_target: Option<Duration>,
    ring: Option<WritableSharedMemoryMapping>,
    ring_serial: u64,
    ring_write_offset: u64,
}

impl RemoteVideoDecoder {
    pub const MAXIMUM_FRAMES_IN_FLIGHT: usize = 2;

    #[cfg(test)]
    pub fn set_time_without_progress_until_server_is_stuck(duration: Duration) {
        MILLISECONDS_WITHOUT_PROGRESS_UNTIL_SERVER_IS_STUCK.store(duration.to_milliseconds(), Ordering::Relaxed);
    }

    // Must be called on the thread of the event loop that it is given.
    pub fn set_server_broker(
        event_loop: EventLoopHandle,
        requester: Option<TransportRequester>,
        reporter: Option<UnresponsiveServerReporter>,
        capabilities_requester: Option<CapabilitiesRequester>,
    ) {
        assert!(
            SERVER_BROKER.lock().unwrap().is_none(),
            "The server broker is set only once, since a transport request in flight expects its event loop"
        );
        *SERVER_BROKER.lock().unwrap() = Some(Arc::new(ServerBroker {
            transport_requester: requester,
            unresponsive_server_reporter: reporter,
            capabilities_requester,
            transport_requester_event_loop: event_loop,
        }));
    }

    pub fn set_capabilities(table: Option<&[u8]>) {
        *CAPABILITIES.lock().unwrap() = table.and_then(read_capabilities);
    }

    pub fn capabilities(codec: &ParsedCodec) -> Option<DecoderCapabilities> {
        // The server decodes only video, so no other question waits for the table or is let through without it.
        if track_type_from_codec_id(codec.codec_id()) != TrackType::Video {
            return None;
        }
        let broker = server_broker().filter(|broker| broker.capabilities_requester.is_some())?;

        if let Some(table) = CAPABILITIES.lock().unwrap().as_ref() {
            return table.capabilities(codec);
        }

        // The answer arrives on this event loop, so it cannot be waited for here. The codec is let through, since the
        // decoder that is then created for it finds out.
        if broker.transport_requester_event_loop.is_current() {
            return Some(DecoderCapabilities::default());
        }

        // Only the answer to this request ends the wait. A table that is set or forgotten meanwhile does not.
        let (sender, answer) = sync_channel(1);
        let requesting_broker = broker.clone();
        broker.transport_requester_event_loop.deferred_invoke(move || {
            (requesting_broker.capabilities_requester.as_ref().unwrap())(Box::new(move |table| {
                let _ = sender.send(table);
            }));
        });
        // Without a table even now, no server can be had to ask. The next question asks again.
        let table = answer.recv().ok().flatten()?;
        read_capabilities(&table)?.capabilities(codec)
    }

    // Returns the decoder along with the index of the server's decoder it decodes with.
    pub fn try_create(
        codec: &ParsedCodec,
        codec_initialization_data: &[u8],
        first_hosted_decoder_index: u32,
        decoder_search: DecoderSearch,
    ) -> DecoderErrorOr<VideoDecoderInSet> {
        let codec_configuration = try_copy_bytes(codec_initialization_data)?.into_vec();
        let state = Arc::new(SharedState::new());
        let mut decoder = Box::new(RemoteVideoDecoder::new(
            *codec,
            codec_configuration,
            first_hosted_decoder_index,
            decoder_search,
            state,
        ));
        decoder.start_server_decoder()?;
        let hosted_decoder_index = decoder.hosted_decoder_index;
        Ok(VideoDecoderInSet {
            decoder,
            index: hosted_decoder_index,
        })
    }

    fn new(
        codec: ParsedCodec,
        codec_configuration: Vec<u8>,
        first_hosted_decoder_index: u32,
        decoder_search: DecoderSearch,
        state: Arc<SharedState>,
    ) -> Self {
        Self {
            codec,
            codec_configuration,
            hosted_decoder_index: first_hosted_decoder_index,
            decoder_search,
            name: String::new(),
            state,
            bitstream_analysis: None,
            reached_end_of_stream: false,
            server_loss_was_reported: false,
            output_target: None,
            ring: None,
            ring_serial: 0,
            ring_write_offset: 0,
        }
    }

    fn start_server_decoder(&mut self) -> DecoderErrorOr<()> {
        // A server lost before it answered is replaced like one lost later, for as long as new servers are launched.
        loop {
            self.request_server_decoder()?;
            let Some(restricts_to_base_layer) = self.wait_for_server_decoder_creation()? else {
                continue;
            };
            self.bitstream_analysis = Some(VideoBitstreamAnalysis::new(
                self.codec.codec_id(),
                &self.codec_configuration,
                restricts_to_base_layer,
            )?);
            return Ok(());
        }
    }

    fn request_server_decoder(&mut self) -> DecoderErrorOr<()> {
        if !transport_requester_is_installed() {
            return Err(DecoderError::with_description(
                DecoderErrorCategory::NotImplemented,
                "This process cannot reach a video decoder server",
            ));
        }

        let connection = match VideoDecoderClientConnection::acquire() {
            Ok(connection) => connection,
            Err(error) => {
                return Err(DecoderError::format(
                    DecoderErrorCategory::NotImplemented,
                    format_args!("Could not reach the video decoder server: {error}"),
                ));
            }
        };

        let decoder_id = NEXT_DECODER_ID.fetch_add(1, Ordering::Relaxed);
        let generation;
        let _forgotten_outputs;
        {
            let mut state = self.state.mutex.lock().unwrap();
            _forgotten_outputs = self.state.forget_server_while_locked(&mut state);
            state.connection_was_lost = false;
            state.connection = connection.clone();
            state.decoder_id = decoder_id;
            state.note_progress_while_locked();
            generation = state.generation;
        }
        self.ring = None;
        self.server_loss_was_reported = false;

        let first_hosted_decoder_index = self.hosted_decoder_index;
        let decoder_search = self.decoder_search;
        let connection_is_open = connection.with_target(|connection| {
            connection.register_decoder(decoder_id, self.state.clone());
            connection
                .connection
                .call(
                    video_decoder_server::messages::CreateDecoder {
                        decoder_id,
                        generation,
                        codec: self.codec,
                        first_hosted_decoder_index,
                        decoder_search,
                        codec_initialization_data: self.codec_configuration.clone(),
                    },
                    move |response| {
                        let Some(connection) = VideoDecoderClientConnection::current_on_connection_thread() else {
                            return;
                        };
                        let result = match response {
                            Ok(response) => response.result,
                            Err(libipc_rust::CallError::Disconnected) => return,
                            Err(libipc_rust::CallError::Abandoned) => {
                                Media_DecoderCreationResult::Failed(DecoderError::with_description(
                                    DecoderErrorCategory::Memory,
                                    "Could not start a video decoder",
                                ))
                            }
                        };
                        let mut valid = true;
                        connection.with_decoder(decoder_id, |state| {
                            state.note_progress_while_locked();
                            match result {
                                Media_DecoderCreationResult::Created(info)
                                    if info.hosted_decoder_index < MAXIMUM_DECODER_COUNT_IN_SET
                                        && info.hosted_decoder_index >= first_hosted_decoder_index
                                        && (decoder_search != DecoderSearch::OnlyAtIndex
                                            || info.hosted_decoder_index == first_hosted_decoder_index) =>
                                {
                                    state.decoder_name = String::from_utf8_lossy(info.name.as_bytes()).into_owned();
                                    state.created_decoder = Some(info);
                                }
                                Media_DecoderCreationResult::Failed(error)
                                    if !is_stream_control_flow(error.category()) =>
                                {
                                    state.outputs.push_failure(error);
                                }
                                _ => valid = false,
                            }
                            CallerWakeup::default()
                        });
                        if !valid {
                            ak::dbgln!("Invalid decoder creation reply, disconnecting.");
                            connection.shutdown();
                        }
                    },
                )
                .is_ok()
        });
        if connection_is_open != Some(true) {
            let _outputs_of_the_unopened_connection;
            let mut state = self.state.mutex.lock().unwrap();
            _outputs_of_the_unopened_connection = self.state.forget_server_while_locked(&mut state);
        }
        Ok(())
    }

    // Returns whether the created decoder restricts H.265 streams to their base layer, or nothing if the server was lost
    // before it answered.
    fn wait_for_server_decoder_creation(&mut self) -> DecoderErrorOr<Option<bool>> {
        let time_without_progress_until_stuck =
            Duration::from_milliseconds(MILLISECONDS_WITHOUT_PROGRESS_UNTIL_SERVER_IS_STUCK.load(Ordering::Relaxed));
        let mut server_was_found_stuck = false;

        let mut state = self.state.mutex.lock().unwrap();
        state.caller_is_waiting_for_output = true;
        let result = loop {
            if state.connection_was_lost {
                break Ok(None);
            }
            if let Some(info) = state.created_decoder.take() {
                self.hosted_decoder_index = info.hosted_decoder_index;
                self.name = state.decoder_name.clone();
                break Ok(Some(info.restricts_to_base_layer));
            }
            if let Some(failure) = state.outputs.take_failure_at_front() {
                break Err(failure);
            }
            // Once the server is found stuck, its connection's death ends the wait.
            if server_was_found_stuck {
                state = self.state.server_decoder_state_changed.wait(state).unwrap();
                continue;
            }
            let time_until_stuck =
                state.last_progress_time + time_without_progress_until_stuck - MonotonicTime::now_coarse();
            if time_until_stuck > Duration::zero() {
                state = self
                    .state
                    .server_decoder_state_changed
                    .wait_timeout(state, time_until_stuck.to_std_duration())
                    .unwrap()
                    .0;
                continue;
            }
            ak::dbgln!(
                "The video decoder server has made no progress for {} ms while creating a decoder, disconnecting.",
                time_without_progress_until_stuck.to_milliseconds()
            );
            server_was_found_stuck = true;
            VideoDecoderClientConnection::disconnect_from_unresponsive_server(state.connection.clone());
        };
        state.caller_is_waiting_for_output = false;
        result
    }

    fn report_server_loss(&mut self) -> DecoderError {
        self.server_loss_was_reported = true;
        DecoderError::with_description(
            DecoderErrorCategory::NeedsResubmission,
            "The video decoder server was lost",
        )
    }

    fn ring_size(&self) -> usize {
        self.ring.as_ref().map_or(0, |ring| ring.len())
    }

    fn write_to_ring(&mut self, data: &[u8]) -> DecoderErrorOr<u64> {
        let ring_size = self.ring_size();
        let ring_serial = self.ring_serial;
        let range_is_free = |state: &State, offset: u64| {
            if offset.wrapping_add(data.len() as u64) > ring_size as u64 {
                return false;
            }
            for submission in &state.submissions_in_flight {
                if submission.ring_serial != ring_serial {
                    continue;
                }
                if offset < submission.offset.wrapping_add(submission.size)
                    && submission.offset < offset.wrapping_add(data.len() as u64)
                {
                    return false;
                }
            }
            true
        };

        let mut offset = None;
        {
            let state = self.state.mutex.lock().unwrap();
            if self.ring.is_some() {
                if range_is_free(&state, self.ring_write_offset) {
                    offset = Some(self.ring_write_offset);
                } else if range_is_free(&state, 0) {
                    offset = Some(0);
                }
            }
        }

        let offset = match offset {
            Some(offset) => offset,
            None => {
                // The frames still in the old ring keep it alive on the server until it has consumed them.
                let ring_size = size_of_ring_to_replace(ring_size, data.len());
                if data.len() > ring_size {
                    return Err(DecoderError::with_description(
                        DecoderErrorCategory::Memory,
                        "A coded video frame is too large to submit",
                    ));
                }
                let ring = libmedia_rust::decoder_try_alloc!(AnonymousBuffer::create(ring_size));
                self.ring = Some(libmedia_rust::decoder_try_alloc!(ring.map_read_write()));
                self.ring_serial = self.ring_serial.wrapping_add(1);

                let state = self.state.mutex.lock().unwrap();
                state.connection.with_target(|connection| {
                    let _ = connection
                        .connection
                        .post(video_decoder_server::messages::ReplaceCodedDataRing {
                            decoder_id: state.decoder_id,
                            ring,
                        });
                });
                0
            }
        };

        let ring = self.ring.as_ref().unwrap();
        assert!(offset as usize <= ring.len() && data.len() <= ring.len().wrapping_sub(offset as usize));
        // SAFETY: The range was just checked to lie within the ring, which is mapped for writing and is not the data.
        unsafe { std::ptr::copy_nonoverlapping(data.as_ptr(), ring.as_mut_ptr().add(offset as usize), data.len()) };
        self.ring_write_offset = offset.wrapping_add(data.len() as u64);
        Ok(offset)
    }
}

impl Drop for RemoteVideoDecoder {
    fn drop(&mut self) {
        let connection;
        let decoder_id;
        let outputs;
        {
            let mut state = self.state.mutex.lock().unwrap();
            connection = state.connection.clone();
            decoder_id = state.decoder_id;
            outputs = std::mem::take(&mut state.outputs);
            state.decoder_was_destroyed = true;
            state.decode_completed_callback = None;
        }
        connection.with_target(|connection| {
            let _ = connection
                .connection
                .post(video_decoder_server::messages::DestroyDecoder { decoder_id });
            connection.unregister_decoder(decoder_id);
        });
        drop(outputs);
    }
}

impl VideoDecoder for RemoteVideoDecoder {
    fn set_storage_freed_callback(&mut self, callback: Option<StorageFreedCallback>) {
        let mut state = self.state.mutex.lock().unwrap();
        state.storage_freed_callback = callback.map(Arc::from);
    }

    fn set_decode_completed_callback(&mut self, callback: Option<DecodeCompletedCallback>) {
        let mut state = self.state.mutex.lock().unwrap();
        state.decode_completed_callback = callback;
    }

    fn has_any_decode_in_progress(&self) -> bool {
        let state = self.state.mutex.lock().unwrap();
        state.has_any_decode_in_progress_while_locked()
    }

    fn receive_coded_data(&mut self, coded_frame: &CodedFrame, intent: DecodeIntent) -> DecoderErrorOr<()> {
        if self.reached_end_of_stream {
            return Err(DecoderError::with_description(
                DecoderErrorCategory::EndOfStream,
                "The decoder has been drained",
            ));
        }

        {
            let state = self.state.mutex.lock().unwrap();
            if state.connection_was_lost && !self.server_loss_was_reported {
                drop(state);
                return Err(self.report_server_loss());
            }
        }
        if self.server_loss_was_reported {
            self.start_server_decoder()?;
        }

        let analyzed_frame = self.bitstream_analysis.as_mut().unwrap().analyze(coded_frame)?;
        let frame_to_send = analyzed_frame.restricted_frame.as_ref().unwrap_or(coded_frame);
        let ring_offset = self.write_to_ring(frame_to_send.data())?;

        let mut new_codec_configuration = None;
        if let Some(configuration) = frame_to_send.new_codec_configuration() {
            new_codec_configuration = Some(try_copy_bytes(configuration)?.into_vec());
        }
        if let Some(configuration) = coded_frame.new_codec_configuration() {
            self.codec_configuration = try_copy_bytes(configuration)?.into_vec();
        }

        let mut frame_count = 1;
        if self.codec.codec_id() == CodecID::VP9 {
            frame_count = vp9::frame_count(frame_to_send.data()).max(1);
        }

        let mut state = self.state.mutex.lock().unwrap();
        state.failures_the_server_may_report = state.failures_the_server_may_report.saturating_add(frame_count);
        let generation = state.generation;
        state.submissions_in_flight.push_back(SubmissionInFlight {
            ring_serial: self.ring_serial,
            offset: ring_offset,
            size: frame_to_send.data().len() as u64,
            generation,
        });
        state.note_progress_while_locked();
        let decoder_id = state.decoder_id;
        let submission = video_decoder_server::messages::SubmitCodedFrame {
            decoder_id,
            generation,
            ring_offset,
            size: frame_to_send.data().len() as u64,
            presentation_timestamp: coded_frame.presentation_timestamp(),
            decode_timestamp: coded_frame.decode_timestamp(),
            duration: coded_frame.duration(),
            flags: coded_frame.flags(),
            maximum_scene_luminance: coded_frame.maximum_scene_luminance(),
            bitstream_metadata: analyzed_frame.bitstream_metadata,
            new_codec_configuration,
            intent,
            output_target: self.output_target,
        };
        state.connection.with_target(|connection| {
            let _ = connection.connection.call(submission, move |response| {
                // Connection loss wakes all decoders, and a decoder that is gone answers nothing.
                if response.is_err() {
                    return;
                }
                let Some(connection) = VideoDecoderClientConnection::current_on_connection_thread() else {
                    return;
                };
                connection.with_decoder(decoder_id, |state| {
                    state.submissions_in_flight.pop_front();
                    state.note_progress_while_locked();
                    CallerWakeup::default()
                });
            });
        });
        Ok(())
    }

    fn signal_end_of_stream(&mut self) {
        self.reached_end_of_stream = true;
        let mut state = self.state.mutex.lock().unwrap();
        state.note_progress_while_locked();
        let decoder_id = state.decoder_id;
        let generation = state.generation;
        state.connection.with_target(|connection| {
            if connection
                .connection
                .call(
                    video_decoder_server::messages::SignalEndOfStream { decoder_id },
                    move |response| {
                        // A flush or a decoder failure interrupts the drain. Connection loss wakes all decoders.
                        if response.is_err() {
                            return;
                        }
                        let Some(connection) = VideoDecoderClientConnection::current_on_connection_thread() else {
                            return;
                        };
                        connection.with_decoder(decoder_id, |state| {
                            if generation != state.generation {
                                return CallerWakeup::default();
                            }
                            let storage_was_freed = state.clear_server_wait_for_storage_while_locked();
                            state.note_progress_while_locked();
                            state.outputs.mark_end_of_stream();
                            CallerWakeup {
                                has_something_to_take: true,
                                storage_was_freed,
                            }
                        });
                    },
                )
                .is_err()
            {
                VideoDecoderClientConnection::disconnect_from_unresponsive_server(state.connection.clone());
            }
        });
    }

    fn take_next_output(
        &mut self,
        container_color_metadata: &ColorMetadata,
        target: Option<Duration>,
    ) -> DecoderErrorOr<Arc<VideoFrame>> {
        // The server hears of the target with the next submission, which follows the flush that any new target comes
        // after.
        self.output_target = target;

        let time_without_progress_until_stuck =
            Duration::from_milliseconds(MILLISECONDS_WITHOUT_PROGRESS_UNTIL_SERVER_IS_STUCK.load(Ordering::Relaxed));
        let mut server_was_found_stuck = false;

        let frame;
        {
            let mut state = self.state.mutex.lock().unwrap();
            loop {
                if state.connection_was_lost {
                    if !self.server_loss_was_reported {
                        drop(state);
                        return Err(self.report_server_loss());
                    }
                    // Nothing is decoding until the frames are submitted again.
                    if self.reached_end_of_stream {
                        return Err(DecoderError::with_description(
                            DecoderErrorCategory::EndOfStream,
                            "The decoder has been drained",
                        ));
                    }
                    return Err(DecoderError::with_description(
                        DecoderErrorCategory::NeedsMoreInput,
                        "The decoder needs its frames submitted again",
                    ));
                }

                match state.outputs.pop_front() {
                    Some(Ok(output)) => {
                        self.name = output.decoder_name;
                        frame = output.frame;
                        break;
                    }
                    Some(Err(failure)) => return Err(failure),
                    None => {}
                }
                if self.reached_end_of_stream {
                    if state.outputs.reached_end_of_stream() {
                        return Err(DecoderError::with_description(
                            DecoderErrorCategory::EndOfStream,
                            "The decoder has been drained",
                        ));
                    }
                } else if state.submissions_in_flight_of_current_generation() < Self::MAXIMUM_FRAMES_IN_FLIGHT {
                    return Err(DecoderError::with_description(
                        DecoderErrorCategory::NeedsMoreInput,
                        "The video decoder server has no frame ready",
                    ));
                }
                // Its answer waits on a slot that only our caller's consumers can release, however long they take.
                if state.server_is_waiting_for_storage {
                    return Err(DecoderError::with_description(
                        DecoderErrorCategory::TryAgain,
                        "Every slot of the video decoder server is held",
                    ));
                }
                state.caller_is_waiting_for_output = true;
                // Once the server is found stuck, its connection's death ends the wait.
                if server_was_found_stuck {
                    state = self.state.server_decoder_state_changed.wait(state).unwrap();
                    state.caller_is_waiting_for_output = false;
                    continue;
                }
                let time_until_stuck =
                    state.last_progress_time + time_without_progress_until_stuck - MonotonicTime::now_coarse();
                if time_until_stuck > Duration::zero() {
                    state = self
                        .state
                        .server_decoder_state_changed
                        .wait_timeout(state, time_until_stuck.to_std_duration())
                        .unwrap()
                        .0;
                    state.caller_is_waiting_for_output = false;
                    continue;
                }
                ak::dbgln!(
                    "The video decoder server has made no progress for {} ms, disconnecting.",
                    time_without_progress_until_stuck.to_milliseconds()
                );
                server_was_found_stuck = true;
                VideoDecoderClientConnection::disconnect_from_unresponsive_server(state.connection.clone());
                state.caller_is_waiting_for_output = false;
            }
        }

        let mut color_metadata = *container_color_metadata;
        color_metadata.adopt_specified_values(frame.color_metadata());
        Ok(Arc::new(VideoFrame::new(
            frame.timestamp(),
            frame.duration(),
            frame.size(),
            frame.bit_depth(),
            frame.subsampling(),
            color_metadata,
            frame.storage().clone(),
            frame.alpha_type(),
        )))
    }

    fn flush(&mut self) {
        self.reached_end_of_stream = false;
        self.output_target = None;
        if let Some(bitstream_analysis) = &mut self.bitstream_analysis {
            bitstream_analysis.forget_stream();
        }

        let outputs;
        {
            let mut state = self.state.mutex.lock().unwrap();
            state.generation = state.generation.wrapping_add(1);
            state.failures_the_server_may_report = 1;
            outputs = std::mem::take(&mut state.outputs);
            state.server_is_waiting_for_storage = false;
            state.note_progress_while_locked();
            state.connection.with_target(|connection| {
                let _ = connection.connection.post(video_decoder_server::messages::Flush {
                    decoder_id: state.decoder_id,
                    generation: state.generation,
                });
            });
        }
        drop(outputs);
    }

    // The name of the server's decoder, as of the latest output taken.
    fn name(&self) -> String {
        self.name.clone()
    }
}

#[cfg(test)]
mod tests;
