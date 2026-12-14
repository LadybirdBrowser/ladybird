/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::client_connection::ClientConnection;
use crate::playback_group_id::PlaybackGroupId;
use crate::playback_stream::AudioDataRequestCallback;
use ak::error::{Error, ErrorOr};
use ak::time::{Duration, MonotonicTime};
use libcore_rust::anonymous_buffer::AnonymousBuffer;
use libcore_rust::core_event_loop::OwnedCoreEventLoop;
use libcore_rust::event_loop_handle::ThreadBound;
use libipc_rust::TransportHandle;
use libipc_rust::transport::{Transport, TransportCallback};
use std::cell::RefCell;
use std::ptr::NonNull;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use libipc_rust::transport_handle_ffi::{FfiTransportHandle, with_transport_handle_for_cpp};

// The process has one transport factory and one connection to the AudioServer, so the tests that use them run one at a
// time.
static PROCESS_CONNECTION_USERS: Mutex<()> = Mutex::new(());

pub fn use_the_process_connection() -> MutexGuard<'static, ()> {
    PROCESS_CONNECTION_USERS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

// Pumps the loop until the condition holds, or fails once the timeout passes.
pub fn pump_until(event_loop: &OwnedCoreEventLoop, mut condition: impl FnMut() -> bool, timeout: Duration) -> bool {
    let deadline = MonotonicTime::now() + timeout;
    while !condition() {
        if MonotonicTime::now() > deadline {
            return false;
        }
        event_loop.pump();
    }
    true
}

pub const PUMP_TIMEOUT: Duration = Duration::from_seconds(5);

#[derive(Clone, Copy, Debug)]
pub struct SourceRequest {
    pub requested_at: MonotonicTime,
    pub buffer_starts_playing_at: MonotonicTime,
    pub frames_supplied_before: u64,
}

// What the data request callback hands out.
pub struct Source {
    pub starved: AtomicBool,
    pub requests: AtomicU64,
    pub frames_supplied: AtomicU64,
    latest_request: Mutex<Option<SourceRequest>>,
    value: Mutex<f32>,
    // Runs on the pump thread inside a starved callback, before it returns empty.
    on_starved_request: Mutex<Option<Box<dyn Fn() + Send>>>,
}

impl Source {
    pub fn new() -> Arc<Source> {
        Arc::new(Source {
            starved: AtomicBool::new(false),
            requests: AtomicU64::new(0),
            frames_supplied: AtomicU64::new(0),
            latest_request: Mutex::new(None),
            value: Mutex::new(1.0),
            on_starved_request: Mutex::new(None),
        })
    }

    pub fn set_value(&self, value: f32) {
        *self.value.lock().unwrap() = value;
    }

    pub fn set_on_starved_request(&self, on_starved_request: Box<dyn Fn() + Send>) {
        *self.on_starved_request.lock().unwrap() = Some(on_starved_request);
    }

    pub fn latest(&self) -> SourceRequest {
        self.latest_request.lock().unwrap().unwrap()
    }

    pub fn callback(self: &Arc<Self>) -> AudioDataRequestCallback {
        let source = self.clone();
        Box::new(move |buffer, buffer_starts_playing_at| {
            *source.latest_request.lock().unwrap() = Some(SourceRequest {
                requested_at: MonotonicTime::now(),
                buffer_starts_playing_at,
                frames_supplied_before: source.frames_supplied.load(Ordering::SeqCst),
            });
            source.requests.fetch_add(1, Ordering::SeqCst);
            if source.starved.load(Ordering::SeqCst) {
                if let Some(on_starved_request) = &*source.on_starved_request.lock().unwrap() {
                    on_starved_request();
                }
                return 0;
            }
            buffer.fill(*source.value.lock().unwrap());
            source.frames_supplied.fetch_add(
                (buffer.len() / AudioServerFixture::CHANNEL_COUNT) as u64,
                Ordering::SeqCst,
            );
            buffer.len()
        })
    }
}

struct SinkFixtureState {
    server_fixture: AudioServerFixture,
    servers: Vec<AudioServerConnection>,
    // Servers that have been let go of, which may take a while to go.
    closed_servers: Vec<AudioServerConnection>,
    connections_requested: usize,
    accepting_connections: bool,
    holds_connection_requests: bool,
    held_connection_requests: Vec<TransportCallback>,
}

impl SinkFixtureState {
    fn connect(&mut self) -> ErrorOr<Transport> {
        if !self.accepting_connections {
            return Err(Error::from_string_literal(
                "The fixture is no longer accepting connections",
            ));
        }
        let (client_transport, server_handle) = Transport::create_paired()?;
        let server = self
            .server_fixture
            .connect(TransportHandle(server_handle), self.connections_requested as i32);
        self.servers.push(server);
        Ok(client_transport)
    }
}

// A mixer on a fake device whose server connections are handed out through the process-wide transport factory, the
// way a sink in MediaServer reaches the AudioServer. Each request gets a fresh server end on the same mixer. Its event
// loop is that of the calling thread, which the test pumps.
pub struct RemoteSinkFixture {
    state: Arc<ThreadBound<RefCell<SinkFixtureState>>>,
    pub event_loop: OwnedCoreEventLoop,
    _process_connection: MutexGuard<'static, ()>,
}

impl RemoteSinkFixture {
    pub fn create() -> Self {
        let process_connection = use_the_process_connection();
        let event_loop = OwnedCoreEventLoop::create();
        let server_fixture = AudioServerFixture::create(100);
        let state = Arc::new(ThreadBound::new(RefCell::new(SinkFixtureState {
            server_fixture,
            servers: Vec::new(),
            closed_servers: Vec::new(),
            connections_requested: 0,
            accepting_connections: true,
            holds_connection_requests: false,
            held_connection_requests: Vec::new(),
        })));
        ClientConnection::set_transport_factory(
            &event_loop.handle(),
            Some(Box::new({
                let state = state.clone();
                move |callback: TransportCallback| {
                    let transport = {
                        let mut state = state.get().borrow_mut();
                        state.connections_requested += 1;
                        if state.holds_connection_requests {
                            state.held_connection_requests.push(callback);
                            None
                        } else {
                            Some((state.connect(), callback))
                        }
                    };
                    if let Some((transport, callback)) = transport {
                        callback(transport);
                    }
                }
            })),
        );
        Self {
            state,
            event_loop,
            _process_connection: process_connection,
        }
    }

    fn with_state<R>(&self, function: impl FnOnce(&mut SinkFixtureState) -> R) -> R {
        function(&mut self.state.get().borrow_mut())
    }

    pub fn with_server_fixture<R>(&self, function: impl FnOnce(&AudioServerFixture) -> R) -> R {
        self.with_state(|state| function(&state.server_fixture))
    }

    pub fn server_count(&self) -> usize {
        self.with_state(|state| state.servers.len())
    }

    pub fn connections_requested(&self) -> usize {
        self.with_state(|state| state.connections_requested)
    }

    pub fn set_accepting_connections(&self, accepting_connections: bool) {
        self.with_state(|state| state.accepting_connections = accepting_connections);
    }

    pub fn set_holds_connection_requests(&self, holds_connection_requests: bool) {
        self.with_state(|state| state.holds_connection_requests = holds_connection_requests);
    }

    // Serves a client that reaches the fixture without its transport factory.
    pub fn connect_server(&self, handle: TransportHandle, client_id: i32) {
        self.with_state(|state| {
            let server = state.server_fixture.connect(handle, client_id);
            state.servers.push(server);
        });
    }

    pub fn answer_held_connection_requests(&self) {
        let answers = self.with_state(|state| {
            let requests = std::mem::take(&mut state.held_connection_requests);
            requests
                .into_iter()
                .map(|request| (state.connect(), request))
                .collect::<Vec<_>>()
        });
        for (transport, request) in answers {
            request(transport);
        }
    }

    // Lets go of every server end, each of which closes once nothing else holds it.
    pub fn clear_servers(&self) {
        self.with_state(|state| {
            let servers = std::mem::take(&mut state.servers);
            for server in &servers {
                server.close();
            }
            state.closed_servers.extend(servers);
        });
    }

    pub fn pump_until(&self, condition: impl FnMut() -> bool) -> bool {
        pump_until(&self.event_loop, condition, PUMP_TIMEOUT)
    }

    pub fn pump_until_with_timeout(&self, condition: impl FnMut() -> bool, timeout: Duration) -> bool {
        pump_until(&self.event_loop, condition, timeout)
    }

    pub fn render_until_full_buffer_of(&self, expected: f32) -> bool {
        self.pump_until(|| {
            self.with_server_fixture(|server_fixture| {
                if !server_fixture.device_is_playing() {
                    return false;
                }
                server_fixture.render(480).iter().all(|sample| *sample == expected)
            })
        })
    }

    // Closing every server end makes the client connection die. Done with the sink still alive, so that its reopen
    // asks for a connection and is refused: the sign that the client is gone, before the loop is.
    pub fn close_connections_and_wait_for_the_client_to_die(&self) {
        self.set_accepting_connections(false);
        let requests_before = self.connections_requested();
        self.clear_servers();
        assert!(self.pump_until(|| self.connections_requested() > requests_before));
        self.pump_until_with_timeout(|| false, Duration::from_milliseconds(10));
    }
}

#[repr(C)]
struct CppFixture {
    opaque: [u8; 0],
}

#[repr(C)]
struct CppServer {
    opaque: [u8; 0],
}

#[repr(C)]
struct CppRing {
    opaque: [u8; 0],
}

// The functions of Tests/AudioServer/AudioServerTestHook.cpp.
unsafe extern "C" {
    fn ladybird_audio_test_fixture_create(device_latency_ms: u32) -> *mut CppFixture;
    fn ladybird_audio_test_fixture_destroy(fixture: *mut CppFixture);
    fn ladybird_audio_test_fixture_set_group_authorization(fixture: *mut CppFixture, group: u64, authorized: bool);
    fn ladybird_audio_test_fixture_has_clients(fixture: *mut CppFixture) -> bool;
    fn ladybird_audio_test_fixture_active_client_count(fixture: *mut CppFixture) -> usize;
    fn ladybird_audio_test_fixture_forward_device_loss_to_servers(fixture: *mut CppFixture);
    fn ladybird_audio_test_device_generation(fixture: *mut CppFixture) -> u64;
    fn ladybird_audio_test_device_is_playing(fixture: *mut CppFixture) -> bool;
    fn ladybird_audio_test_device_render(fixture: *mut CppFixture, frame_count: usize, samples: *mut f32) -> usize;
    fn ladybird_audio_test_device_lose_output(fixture: *mut CppFixture);

    fn ladybird_audio_test_server_connect(
        fixture: *mut CppFixture,
        handle: FfiTransportHandle,
        client_id: i32,
    ) -> *mut CppServer;
    fn ladybird_audio_test_server_has_died(server: *mut CppServer) -> bool;
    fn ladybird_audio_test_server_close(server: *mut CppServer);
    fn ladybird_audio_test_server_is_destroyed(server: *mut CppServer) -> bool;
    fn ladybird_audio_test_server_destroy(server: *mut CppServer);

    fn ladybird_audio_test_ring_map(fd: i32, size: u64) -> *mut CppRing;
    fn ladybird_audio_test_ring_destroy(ring: *mut CppRing);
    fn ladybird_audio_test_ring_sample_rate(ring: *mut CppRing) -> u32;
    fn ladybird_audio_test_ring_channel_count(ring: *mut CppRing) -> u32;
    fn ladybird_audio_test_ring_frame_capacity(ring: *mut CppRing) -> usize;
    fn ladybird_audio_test_ring_frames_available(ring: *mut CppRing) -> usize;
    fn ladybird_audio_test_ring_try_pop(ring: *mut CppRing, samples: *mut f32, sample_count: usize) -> usize;
    fn ladybird_audio_test_ring_discard_all(ring: *mut CppRing);
    fn ladybird_audio_test_ring_publish_consumption(ring: *mut CppRing, played_at_ns: i64, playing: bool);
}

struct FixtureHandle(NonNull<CppFixture>);

impl Drop for FixtureHandle {
    fn drop(&mut self) {
        // SAFETY: Every server of the fixture has been forgotten, as each holds the fixture.
        unsafe { ladybird_audio_test_fixture_destroy(self.0.as_ptr()) };
    }
}

// A C++ PlaybackStreamMixer on a fake device, which plays the authorized group 1, on the Core::EventLoop of the
// calling thread. The fixture must be dropped there, once every server it serves is destroyed.
pub struct AudioServerFixture {
    fixture: Rc<FixtureHandle>,
}

impl AudioServerFixture {
    pub const SAMPLE_RATE: u32 = 48000;
    pub const CHANNEL_COUNT: usize = 2;
    pub const AUTHORIZED_GROUP: PlaybackGroupId = PlaybackGroupId::new(1);

    pub fn create(device_latency_ms: u32) -> Self {
        // SAFETY: The function returns a fixture that this owns.
        let fixture = unsafe { ladybird_audio_test_fixture_create(device_latency_ms) };
        Self {
            fixture: Rc::new(FixtureHandle(NonNull::new(fixture).unwrap())),
        }
    }

    fn pointer(&self) -> *mut CppFixture {
        self.fixture.0.as_ptr()
    }

    pub fn set_group_authorization(&self, group: PlaybackGroupId, authorized: bool) {
        // SAFETY: `self.fixture` holds an `Rc` of the fixture, which only the last holder's Drop destroys.
        unsafe { ladybird_audio_test_fixture_set_group_authorization(self.pointer(), group.value(), authorized) };
    }

    pub fn has_clients(&self) -> bool {
        // SAFETY: `self.fixture` holds an `Rc` of the fixture, which only the last holder's Drop destroys.
        unsafe { ladybird_audio_test_fixture_has_clients(self.pointer()) }
    }

    pub fn active_client_count(&self) -> usize {
        // SAFETY: `self.fixture` holds an `Rc` of the fixture, which only the last holder's Drop destroys.
        unsafe { ladybird_audio_test_fixture_active_client_count(self.pointer()) }
    }

    // Each server that is still held hears that the mixer lost its device.
    pub fn forward_device_loss_to_servers(&self) {
        // SAFETY: `self.fixture` holds an `Rc` of the fixture, which only the last holder's Drop destroys.
        unsafe { ladybird_audio_test_fixture_forward_device_loss_to_servers(self.pointer()) };
    }

    // Counts the devices the mixer has opened.
    pub fn device_generation(&self) -> u64 {
        // SAFETY: `self.fixture` holds an `Rc` of the fixture, which only the last holder's Drop destroys.
        unsafe { ladybird_audio_test_device_generation(self.pointer()) }
    }

    pub fn device_is_playing(&self) -> bool {
        // SAFETY: `self.fixture` holds an `Rc` of the fixture, which only the last holder's Drop destroys.
        unsafe { ladybird_audio_test_device_is_playing(self.pointer()) }
    }

    // One device callback worth of output. The device must exist.
    pub fn render(&self, frame_count: usize) -> Vec<f32> {
        let mut buffer = vec![0.0; frame_count * Self::CHANNEL_COUNT];
        // SAFETY: `self.fixture` holds an `Rc` of the fixture, and the buffer has room for the frames.
        let written = unsafe { ladybird_audio_test_device_render(self.pointer(), frame_count, buffer.as_mut_ptr()) };
        assert_eq!(written, buffer.len());
        buffer
    }

    // The device goes away, the way a PulseAudio stream does when its daemon restarts.
    pub fn lose_device_output(&self) {
        // SAFETY: `self.fixture` holds an `Rc` of the fixture, which only the last holder's Drop destroys.
        unsafe { ladybird_audio_test_device_lose_output(self.pointer()) };
    }

    // Serves the client on the other end of the handle with a ServerConnection.
    pub fn connect(&self, handle: TransportHandle, client_id: i32) -> AudioServerConnection {
        let mut server = std::ptr::null_mut();
        with_transport_handle_for_cpp(handle, |handle| {
            // SAFETY: `self.fixture` holds the fixture, and the server takes over the connection end it is handed.
            server = unsafe { ladybird_audio_test_server_connect(self.pointer(), handle, client_id) };
        });
        AudioServerConnection {
            server: NonNull::new(server).expect("the server is connected"),
            fixture: self.fixture.clone(),
        }
    }
}

// A C++ ServerConnection of a fixture. Dropping it lets go of the server and forgets it.
pub struct AudioServerConnection {
    server: NonNull<CppServer>,
    fixture: Rc<FixtureHandle>,
}

impl AudioServerConnection {
    pub fn has_died(&self) -> bool {
        // SAFETY: `self` owns the server handle, which only Drop destroys.
        unsafe { ladybird_audio_test_server_has_died(self.server.as_ptr()) }
    }

    // Lets go of the server, which closes the connection once nothing else holds it.
    pub fn close(&self) {
        // SAFETY: `self` owns the server handle, which only Drop destroys.
        unsafe { ladybird_audio_test_server_close(self.server.as_ptr()) };
    }

    pub fn is_destroyed(&self) -> bool {
        // SAFETY: `self` owns the server handle, which only Drop destroys.
        unsafe { ladybird_audio_test_server_is_destroyed(self.server.as_ptr()) }
    }
}

impl Drop for AudioServerConnection {
    fn drop(&mut self) {
        let _ = &self.fixture;
        // SAFETY: `self` owns the server handle, and `self.fixture` keeps the fixture until after this call.
        unsafe { ladybird_audio_test_server_destroy(self.server.as_ptr()) };
    }
}

// A consumer's mapping of a ring, made by the C++ SharedAudioFrameRing as the AudioServer makes it.
pub struct CppConsumerRing {
    ring: NonNull<CppRing>,
}

impl CppConsumerRing {
    pub fn map(buffer: &AnonymousBuffer) -> Self {
        use std::os::fd::AsRawFd;

        let (size, file) = buffer.shared_memory.as_ref().expect("the ring has memory");
        // SAFETY: The function duplicates the descriptor rather than taking it over.
        let ring = unsafe { ladybird_audio_test_ring_map(file.as_raw_fd(), *size) };
        Self {
            ring: NonNull::new(ring).expect("the ring maps"),
        }
    }

    pub fn sample_rate(&self) -> u32 {
        // SAFETY: `self` owns the ring, which only Drop destroys.
        unsafe { ladybird_audio_test_ring_sample_rate(self.ring.as_ptr()) }
    }

    pub fn channel_count(&self) -> u32 {
        // SAFETY: `self` owns the ring, which only Drop destroys.
        unsafe { ladybird_audio_test_ring_channel_count(self.ring.as_ptr()) }
    }

    pub fn frame_capacity(&self) -> usize {
        // SAFETY: `self` owns the ring, which only Drop destroys.
        unsafe { ladybird_audio_test_ring_frame_capacity(self.ring.as_ptr()) }
    }

    pub fn frames_available(&self) -> usize {
        // SAFETY: `self` owns the ring, which only Drop destroys.
        unsafe { ladybird_audio_test_ring_frames_available(self.ring.as_ptr()) }
    }

    pub fn try_pop(&self, interleaved_samples: &mut [f32]) -> usize {
        // SAFETY: `self` owns the ring until Drop, and the samples are the callee's to write until it returns.
        unsafe {
            ladybird_audio_test_ring_try_pop(
                self.ring.as_ptr(),
                interleaved_samples.as_mut_ptr(),
                interleaved_samples.len(),
            )
        }
    }

    pub fn discard_all(&self) {
        // SAFETY: `self` owns the ring, which only Drop destroys.
        unsafe { ladybird_audio_test_ring_discard_all(self.ring.as_ptr()) };
    }

    pub fn publish_consumption(&self, played_at_ns: i64, playing: bool) {
        // SAFETY: `self` owns the ring, which only Drop destroys.
        unsafe { ladybird_audio_test_ring_publish_consumption(self.ring.as_ptr(), played_at_ns, playing) };
    }
}

impl Drop for CppConsumerRing {
    fn drop(&mut self) {
        // SAFETY: This owns the ring.
        unsafe { ladybird_audio_test_ring_destroy(self.ring.as_ptr()) };
    }
}

// SAFETY: The consumer's side of the C++ ring may be used from any thread, one at a time.
unsafe impl Send for CppConsumerRing {}

impl Drop for RemoteSinkFixture {
    fn drop(&mut self) {
        self.set_accepting_connections(false);
        self.answer_held_connection_requests();
        ClientConnection::set_transport_factory(&self.event_loop.handle(), None);
        // The servers and the client go before the loop does.
        self.clear_servers();
        let every_server_is_gone = self.pump_until(|| {
            self.with_state(|state| state.closed_servers.iter().all(AudioServerConnection::is_destroyed))
        });
        let the_client_is_gone = self.pump_until(|| ClientConnection::acquire().is_err());
        self.with_state(|state| state.closed_servers.clear());
        if !std::thread::panicking() {
            assert!(every_server_is_gone);
            assert!(the_client_is_gone);
        }
    }
}
