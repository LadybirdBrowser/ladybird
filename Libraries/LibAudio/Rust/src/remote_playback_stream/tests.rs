/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::channel_map::ChannelMap;
use crate::ipc_types::audio_server::messages as server_messages;
use crate::playback_group_id::PlaybackGroupId;
use crate::playback_stream;
use crate::test_support::*;
use ak::error::Error;
use ak::time::{Duration, MonotonicTime};
use libcore_rust::core_event_loop::OwnedCoreEventLoop;
use libipc_rust::TransportHandle;
use libipc_rust::transport::Transport;
use std::sync::MutexGuard;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};

const CHANNEL_COUNT: usize = AudioServerFixture::CHANNEL_COUNT;
const SAMPLE_RATE: u32 = AudioServerFixture::SAMPLE_RATE;
const AUTHORIZED_GROUP: PlaybackGroupId = AudioServerFixture::AUTHORIZED_GROUP;
const OTHER_GROUP: PlaybackGroupId = PlaybackGroupId::new(2);

fn ignore_completion() -> PlaybackStreamRequestCompletion {
    Box::new(|_| {})
}

// A flag that the completion raises once the request succeeded.
fn completion_flag() -> (Arc<AtomicBool>, PlaybackStreamRequestCompletion) {
    let flag = Arc::new(AtomicBool::new(false));
    let completion: PlaybackStreamRequestCompletion = Box::new({
        let flag = flag.clone();
        move |result| {
            if result.is_ok() {
                flag.store(true, Ordering::SeqCst);
            }
        }
    });
    (flag, completion)
}

fn is_set(flag: &AtomicBool) -> bool {
    flag.load(Ordering::SeqCst)
}

// A mixer on a fake device, a server connection serving it, and a client connection on the other end of a paired
// transport, all on one event loop.
struct RemoteFixture {
    client: Option<Arc<ClientConnection>>,
    client_weak: Weak<ClientConnection>,
    server: Option<AudioServerConnection>,
    closed_server: Option<AudioServerConnection>,
    session: Arc<OutputSession>,
    server_fixture: AudioServerFixture,
    event_loop: OwnedCoreEventLoop,
    _process_connection: MutexGuard<'static, ()>,
}

impl RemoteFixture {
    const TARGET_LATENCY_MS: u32 = 100;
    const DEVICE_LATENCY_MS: u32 = 40;
    // What the client keeps in its ring: the budget less the device's share.
    const RING_LATENCY_MS: u32 = Self::TARGET_LATENCY_MS - Self::DEVICE_LATENCY_MS;

    fn create() -> Self {
        let process_connection = use_the_process_connection();
        let event_loop = OwnedCoreEventLoop::create();
        let server_fixture = AudioServerFixture::create(Self::DEVICE_LATENCY_MS);
        let (client_transport, server_handle) = Transport::create_paired().unwrap();
        let server = server_fixture.connect(TransportHandle(server_handle), 1);
        let client = ClientConnection::construct_on(client_transport, event_loop.handle());
        Self {
            client_weak: Arc::downgrade(&client),
            client: Some(client),
            server: Some(server),
            closed_server: None,
            session: OutputSession::create(event_loop.handle(), AUTHORIZED_GROUP),
            server_fixture,
            event_loop,
            _process_connection: process_connection,
        }
    }

    fn client(&self) -> &Arc<ClientConnection> {
        self.client.as_ref().unwrap()
    }

    fn server(&self) -> &AudioServerConnection {
        self.server.as_ref().unwrap()
    }

    fn server_died(&self) -> bool {
        self.server.as_ref().or(self.closed_server.as_ref()).unwrap().has_died()
    }

    // Dropping the server end closes the transport.
    fn close_server(&mut self) {
        let server = self.server.take().unwrap();
        server.close();
        self.closed_server = Some(server);
    }

    fn pump_until(&self, condition: impl FnMut() -> bool) -> bool {
        pump_until(&self.event_loop, condition, PUMP_TIMEOUT)
    }

    fn pump_until_with_timeout(&self, condition: impl FnMut() -> bool, timeout: Duration) -> bool {
        pump_until(&self.event_loop, condition, timeout)
    }

    fn create_stream(&self, initial_state: OutputState, source: &Arc<Source>) -> Arc<RemotePlaybackStream> {
        self.create_stream_in_session(initial_state, source, self.session.clone())
    }

    fn create_stream_in_session(
        &self,
        initial_state: OutputState,
        source: &Arc<Source>,
        stream_session: Arc<OutputSession>,
    ) -> Arc<RemotePlaybackStream> {
        let created = Arc::new(Mutex::new(None));
        self.client().create_stream(
            initial_state,
            Self::TARGET_LATENCY_MS,
            stream_session,
            source.callback(),
            Box::new({
                let created = created.clone();
                move |stream| *created.lock().unwrap() = Some(stream)
            }),
        );
        assert!(self.pump_until(|| created.lock().unwrap().is_some()));
        let stream = created.lock().unwrap().take().unwrap();
        assert!(stream.is_ok());
        stream.unwrap()
    }

    // Keeps the fake device rendering while waiting, the way a real device would.
    fn render_until(&self, mut condition: impl FnMut() -> bool) -> bool {
        self.pump_until(|| {
            if self.server_fixture.device_is_playing() {
                let _ = self.server_fixture.render(480);
            }
            condition()
        })
    }

    // Renders until the pump has filled a whole buffer with the expected value; the pump pushes into the ring some
    // time after the data request callback returns.
    fn render_until_full_buffer_of(&self, expected: f32) -> bool {
        self.pump_until(|| {
            if !self.server_fixture.device_is_playing() {
                return false;
            }
            self.server_fixture.render(480).iter().all(|sample| *sample == expected)
        })
    }

    // The server answers a playing stream's resume once it has handled every message sent before it.
    fn wait_for_the_server_to_catch_up(&self, stream: &RemotePlaybackStream) {
        let (answered, completion) = completion_flag();
        stream.resume(completion);
        assert!(self.pump_until(|| is_set(&answered)));
    }

    // Renders until the source has supplied another tenth of a second, none of which may be heard.
    fn expect_to_play_unheard(&self, source: &Source) {
        let frames_supplied_before = source.frames_supplied.load(Ordering::SeqCst);
        let mut heard = false;
        assert!(self.pump_until(|| {
            if self.server_fixture.device_is_playing() {
                heard |= self.server_fixture.render(480).iter().any(|sample| *sample != 0.0);
            }
            source.frames_supplied.load(Ordering::SeqCst) > frames_supplied_before + u64::from(SAMPLE_RATE / 10)
        }));
        assert!(!heard);
    }
}

// The client goes first, and the loop runs until both ends are gone for good: a stream's last reference may be the
// pump's, whose goodbye is deferred on this loop, and the server's shutdown is deferred with a reference of its own.
impl Drop for RemoteFixture {
    fn drop(&mut self) {
        self.client = None;
        let client_is_gone = self.pump_until(|| self.client_weak.strong_count() == 0);
        let server_died = self.server.is_none() || self.pump_until(|| self.server().has_died());
        if self.server.is_some() {
            self.close_server();
        }
        let server_is_gone = self.pump_until(|| self.closed_server.as_ref().unwrap().is_destroyed());
        if !std::thread::panicking() {
            assert!(client_is_gone);
            assert!(server_died);
            assert!(server_is_gone);
        }
    }
}

#[test]
fn stream_is_created_with_the_device_format() {
    let source = Source::new();
    let fixture = RemoteFixture::create();
    let stream = fixture.create_stream(OutputState::Suspended, &source);
    assert_eq!(stream.sample_specification().sample_rate(), SAMPLE_RATE);
    assert_eq!(
        usize::from(stream.sample_specification().channel_count()),
        CHANNEL_COUNT
    );
    // Nothing is attached to the mixer until the stream plays.
    assert!(!fixture.server_fixture.has_clients());
    assert_eq!(source.requests.load(Ordering::SeqCst), 0);
}

#[test]
fn resume_attaches_a_ring_that_the_pump_fills() {
    let source = Source::new();
    let fixture = RemoteFixture::create();
    let stream = fixture.create_stream(OutputState::Suspended, &source);

    let (resumed, completion) = completion_flag();
    stream.resume(completion);
    assert!(fixture.pump_until(|| {
        is_set(&resumed) && fixture.server_fixture.has_clients() && fixture.server_fixture.device_is_playing()
    }));
    assert!(fixture.render_until_full_buffer_of(1.0));
}

#[test]
fn pump_dates_each_buffer_by_what_the_ring_still_holds() {
    let source = Source::new();
    let fixture = RemoteFixture::create();
    let stream = fixture.create_stream(OutputState::Suspended, &source);
    stream.resume(ignore_completion());

    // The first buffer fills the empty ring up to its share of the budget, so it plays at once.
    let target_frames =
        Duration::from_milliseconds(i64::from(RemoteFixture::RING_LATENCY_MS)).to_time_units(1, SAMPLE_RATE);
    assert!(fixture.pump_until(|| source.frames_supplied.load(Ordering::SeqCst) >= target_frames as u64));
    let first_request = source.latest();
    assert!(first_request.buffer_starts_playing_at <= first_request.requested_at);
    let requests_before_consuming = source.requests.load(Ordering::SeqCst);

    // Renders until the device takes some of that fill: a push lands whole, so until then it takes nothing.
    let mut rendered_at = MonotonicTime::now();
    let mut frames_consumed: u64 = 0;
    let mut frames_consumed_before_render: u64 = 0;
    assert!(fixture.pump_until(|| {
        if !fixture.server_fixture.device_is_playing() {
            return false;
        }
        frames_consumed_before_render = frames_consumed;
        rendered_at = MonotonicTime::now();
        let consumed_samples = fixture
            .server_fixture
            .render(480)
            .iter()
            .filter(|sample| **sample == 1.0)
            .count() as u64;
        frames_consumed += consumed_samples / CHANNEL_COUNT as u64;
        frames_consumed > frames_consumed_before_render
    }));

    // However late the pump comes around, it dates the replacement from that render by what the ring held then.
    assert!(fixture.pump_until(|| source.requests.load(Ordering::SeqCst) > requests_before_consuming));
    let request = source.latest();
    let frames_held_at_render = request.frames_supplied_before - frames_consumed_before_render;
    let expected = rendered_at + Duration::from_time_units(frames_held_at_render as i64, 1, SAMPLE_RATE);
    // The mixer reads its clock inside the render, after the test did, and the pump rounds to a frame. A pump starved
    // past what the ring held finds it empty and dates by its own clock, never later than the request's.
    assert!(request.buffer_starts_playing_at >= expected - Duration::from_milliseconds(1));
    assert!(request.buffer_starts_playing_at <= (expected + Duration::from_milliseconds(20)).max(request.requested_at));
}

#[test]
fn resume_after_a_drain_plays_again() {
    let source = Source::new();
    let fixture = RemoteFixture::create();
    let stream = fixture.create_stream(OutputState::Suspended, &source);
    stream.resume(ignore_completion());
    assert!(fixture.render_until_full_buffer_of(1.0));
    let (drained, completion) = completion_flag();
    stream.drain_buffer_and_suspend(completion);
    assert!(fixture.render_until(|| is_set(&drained)));

    let (resumed, completion) = completion_flag();
    stream.resume(completion);
    assert!(fixture.render_until_full_buffer_of(1.0));
    assert!(fixture.pump_until(|| is_set(&resumed)));
}

#[test]
fn stream_created_playing_starts_at_once() {
    let source = Source::new();
    let fixture = RemoteFixture::create();
    let _stream = fixture.create_stream(OutputState::Playing, &source);
    assert!(
        fixture.pump_until(
            || fixture.server_fixture.device_is_playing() && source.frames_supplied.load(Ordering::SeqCst) > 0
        )
    );
}

#[test]
fn drain_completes_once_the_device_has_played_the_ring_out() {
    let source = Source::new();
    let fixture = RemoteFixture::create();
    let stream = fixture.create_stream(OutputState::Suspended, &source);
    stream.resume(ignore_completion());
    assert!(fixture.pump_until(|| source.frames_supplied.load(Ordering::SeqCst) >= 480));

    // Stop supplying, then drain: the request completes only after the fake has rendered everything.
    source.starved.store(true, Ordering::SeqCst);
    let (drained, completion) = completion_flag();
    stream.drain_buffer_and_suspend(completion);
    fixture.event_loop.pump();
    assert!(!is_set(&drained));
    assert!(fixture.render_until(|| is_set(&drained)));
    assert!(fixture.pump_until(|| !fixture.server_fixture.device_is_playing()));
}

#[test]
fn discard_drops_the_ring_and_suspends() {
    let source = Source::new();
    let fixture = RemoteFixture::create();
    let stream = fixture.create_stream(OutputState::Suspended, &source);
    stream.resume(ignore_completion());
    assert!(fixture.pump_until(|| source.frames_supplied.load(Ordering::SeqCst) >= 480));

    let (discarded, completion) = completion_flag();
    stream.discard_buffer_and_suspend(completion);
    assert!(fixture.pump_until(|| is_set(&discarded) && !fixture.server_fixture.device_is_playing()));
    let requests_after_discard = source.requests.load(Ordering::SeqCst);

    // Nothing plays and the pump has stopped asking.
    let output = fixture.server_fixture.render(480);
    for sample in output {
        assert_eq!(sample, 0.0);
    }
    fixture.pump_until_with_timeout(|| false, Duration::from_milliseconds(100));
    assert_eq!(source.requests.load(Ordering::SeqCst), requests_after_discard);
}

#[test]
fn a_starved_stream_waits_for_notify_data_available() {
    let source = Source::new();
    let fixture = RemoteFixture::create();
    source.starved.store(true, Ordering::SeqCst);
    let stream = fixture.create_stream(OutputState::Suspended, &source);
    stream.resume(ignore_completion());
    assert!(fixture.pump_until(|| source.requests.load(Ordering::SeqCst) >= 1));
    let requests_while_starved = source.requests.load(Ordering::SeqCst);

    // The pump parks after the empty return: no further requests over several periods.
    fixture.pump_until_with_timeout(|| false, Duration::from_milliseconds(150));
    assert_eq!(source.requests.load(Ordering::SeqCst), requests_while_starved);

    source.starved.store(false, Ordering::SeqCst);
    stream.notify_data_available();
    assert!(fixture.pump_until(|| source.frames_supplied.load(Ordering::SeqCst) > 0));
}

#[test]
fn a_notification_during_a_starved_request_is_not_lost() {
    let source = Source::new();
    source.starved.store(true, Ordering::SeqCst);
    let fixture = RemoteFixture::create();
    let stream = fixture.create_stream(OutputState::Suspended, &source);
    // Data arrives while the pump is still inside the request that finds nothing: the pump must ask again.
    source.set_on_starved_request(Box::new({
        let source = Arc::downgrade(&source);
        let stream = Arc::downgrade(&stream);
        move || {
            if let Some(source) = source.upgrade() {
                source.starved.store(false, Ordering::SeqCst);
            }
            if let Some(stream) = stream.upgrade() {
                stream.notify_data_available();
            }
        }
    }));
    stream.resume(ignore_completion());
    assert!(fixture.pump_until(|| source.frames_supplied.load(Ordering::SeqCst) > 0));
}

#[test]
fn volume_reaches_the_mix() {
    let source = Source::new();
    let fixture = RemoteFixture::create();
    let stream = fixture.create_stream(OutputState::Suspended, &source);
    stream.set_volume(0.25, ignore_completion());
    stream.resume(ignore_completion());
    assert!(fixture.render_until_full_buffer_of(0.25));
}

#[test]
fn a_volume_outside_the_unit_range_disconnects_the_client() {
    for volume in [-0.5f32, 1.5, f32::NAN] {
        let source = Source::new();
        let fixture = RemoteFixture::create();
        let stream = fixture.create_stream(OutputState::Suspended, &source);
        fixture.client().post(server_messages::SetStreamVolume {
            stream_id: stream.stream_id(),
            volume,
        });
        assert!(fixture.pump_until(|| fixture.server_died()));
    }
}

#[test]
fn a_session_rebound_before_its_first_stream_is_declared_with_its_new_group() {
    let source = Source::new();
    let fixture = RemoteFixture::create();
    let session = OutputSession::create(fixture.event_loop.handle(), OTHER_GROUP);
    session.set_group(AUTHORIZED_GROUP);
    let stream = fixture.create_stream_in_session(OutputState::Suspended, &source, session);
    stream.resume(ignore_completion());
    assert!(fixture.render_until_full_buffer_of(1.0));
}

#[test]
fn a_session_rebound_while_its_stream_is_created_takes_the_stream_along() {
    let source = Source::new();
    let fixture = RemoteFixture::create();
    let stream = Arc::new(Mutex::new(None));
    {
        let session = OutputSession::create(fixture.event_loop.handle(), OTHER_GROUP);
        fixture.client().create_stream(
            OutputState::Playing,
            RemoteFixture::TARGET_LATENCY_MS,
            session.clone(),
            source.callback(),
            Box::new({
                let stream = stream.clone();
                move |created| *stream.lock().unwrap() = created.ok()
            }),
        );
        session.set_group(AUTHORIZED_GROUP);
    }
    // The creation holds the session's last reference until the stream takes it over.
    assert!(fixture.pump_until(|| stream.lock().unwrap().is_some()));
    assert!(fixture.render_until_full_buffer_of(1.0));
    drop(stream.lock().unwrap().take());
}

#[test]
fn rebinding_a_session_moves_its_playing_streams() {
    let source = Source::new();
    let fixture = RemoteFixture::create();
    let stream = fixture.create_stream(OutputState::Suspended, &source);
    stream.resume(ignore_completion());
    assert!(fixture.render_until_full_buffer_of(1.0));

    fixture.session.set_group(OTHER_GROUP);
    fixture.wait_for_the_server_to_catch_up(&stream);
    fixture.expect_to_play_unheard(&source);

    fixture.session.set_group(AUTHORIZED_GROUP);
    assert!(fixture.render_until_full_buffer_of(1.0));
}

#[test]
fn naming_an_undeclared_session_disconnects_the_client() {
    const UNDECLARED_SESSION_ID: u64 = 1234;
    let misbehaviours: [fn(&ClientConnection); 3] = [
        |client| {
            client.post(server_messages::CreateStream {
                stream_id: 1,
                session_id: UNDECLARED_SESSION_ID,
            });
        },
        |client| {
            client.post(server_messages::RebindSession {
                session_id: UNDECLARED_SESSION_ID,
                group: AUTHORIZED_GROUP,
            });
        },
        |client| {
            client.post(server_messages::DestroySession {
                session_id: UNDECLARED_SESSION_ID,
            });
        },
    ];
    for misbehave in misbehaviours {
        let fixture = RemoteFixture::create();
        misbehave(fixture.client());
        assert!(fixture.pump_until(|| fixture.server_died()));
    }
}

#[test]
fn declaring_a_session_twice_disconnects_the_client() {
    let fixture = RemoteFixture::create();
    fixture.client().post(server_messages::DeclareSession {
        session_id: 1234,
        group: OTHER_GROUP,
    });
    fixture.client().post(server_messages::DeclareSession {
        session_id: 1234,
        group: AUTHORIZED_GROUP,
    });
    assert!(fixture.pump_until(|| fixture.server_died()));
}

#[test]
fn losing_the_connection_reports_output_lost_and_settles_requests() {
    let source = Source::new();
    let mut fixture = RemoteFixture::create();
    let stream = fixture.create_stream(OutputState::Suspended, &source);
    stream.resume(ignore_completion());
    assert!(fixture.pump_until(|| source.frames_supplied.load(Ordering::SeqCst) >= 480));

    let output_lost = Arc::new(AtomicBool::new(false));
    stream.set_on_output_lost(Some(Box::new({
        let output_lost = output_lost.clone();
        move || output_lost.store(true, Ordering::SeqCst)
    })));

    // Dropping the server end closes the transport; the client notices and tells its streams.
    fixture.close_server();
    assert!(fixture.pump_until(|| is_set(&output_lost)));

    let (drained, completion) = completion_flag();
    stream.drain_buffer_and_suspend(completion);
    assert!(fixture.pump_until(|| is_set(&drained)));
    let requests_at_loss = source.requests.load(Ordering::SeqCst);
    fixture.pump_until_with_timeout(|| false, Duration::from_milliseconds(50));
    assert_eq!(source.requests.load(Ordering::SeqCst), requests_at_loss);
}

// A data callback that parks on entry until it is released, and tells of its invocations and of its destruction.
struct ParkingSource {
    state: Mutex<ParkingSourceState>,
    changed: std::sync::Condvar,
    callback_was_destroyed: AtomicBool,
    callback_was_destroyed_on: Mutex<Option<std::thread::ThreadId>>,
}

#[derive(Default)]
struct ParkingSourceState {
    invocation_count: usize,
    is_parked: bool,
    is_released: bool,
}

struct TellsOfDestruction(Arc<ParkingSource>);

impl Drop for TellsOfDestruction {
    fn drop(&mut self) {
        *self.0.callback_was_destroyed_on.lock().unwrap() = Some(std::thread::current().id());
        self.0.callback_was_destroyed.store(true, Ordering::SeqCst);
    }
}

impl ParkingSource {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::default(),
            changed: std::sync::Condvar::new(),
            callback_was_destroyed: AtomicBool::new(false),
            callback_was_destroyed_on: Mutex::new(None),
        })
    }

    fn callback(self: &Arc<Self>) -> AudioDataRequestCallback {
        let source = self.clone();
        let tells_of_destruction = TellsOfDestruction(self.clone());
        Box::new(move |buffer, _| {
            let _tells_of_destruction = &tells_of_destruction;
            let mut state = source.state.lock().unwrap();
            state.invocation_count += 1;
            state.is_parked = true;
            source.changed.notify_all();
            while !state.is_released {
                state = source.changed.wait(state).unwrap();
            }
            state.is_parked = false;
            buffer.fill(0.0);
            buffer.len()
        })
    }

    fn wait_until_parked(&self) {
        let mut state = self.state.lock().unwrap();
        while !state.is_parked {
            state = self.changed.wait(state).unwrap();
        }
    }

    fn release(&self) {
        self.state.lock().unwrap().is_released = true;
        self.changed.notify_all();
    }

    fn invocation_count(&self) -> usize {
        self.state.lock().unwrap().invocation_count
    }
}

// What a stream's owner hears of its loss: how often, on which thread, and whether the data callback was gone by then.
struct LossReport {
    count: AtomicUsize,
    was_on: Mutex<Option<std::thread::ThreadId>>,
    callback_was_destroyed_by_then: AtomicBool,
}

impl LossReport {
    fn of(stream: &RemotePlaybackStream, source: Option<&Arc<ParkingSource>>) -> Arc<Self> {
        let report = Arc::new(Self {
            count: AtomicUsize::new(0),
            was_on: Mutex::new(None),
            callback_was_destroyed_by_then: AtomicBool::new(false),
        });
        stream.set_on_output_lost(Some(Box::new({
            let report = report.clone();
            let source = source.cloned();
            move || {
                report.count.fetch_add(1, Ordering::SeqCst);
                *report.was_on.lock().unwrap() = Some(std::thread::current().id());
                if let Some(source) = source {
                    report
                        .callback_was_destroyed_by_then
                        .store(is_set(&source.callback_was_destroyed), Ordering::SeqCst);
                }
            }
        })));
        report
    }

    fn count(&self) -> usize {
        self.count.load(Ordering::SeqCst)
    }
}

impl RemoteFixture {
    fn create_stream_with_callback(&self, callback: AudioDataRequestCallback) -> Arc<RemotePlaybackStream> {
        let created = Arc::new(Mutex::new(None));
        self.client().create_stream(
            OutputState::Suspended,
            Self::TARGET_LATENCY_MS,
            self.session.clone(),
            callback,
            Box::new({
                let created = created.clone();
                move |stream| *created.lock().unwrap() = Some(stream)
            }),
        );
        assert!(self.pump_until(|| created.lock().unwrap().is_some()));
        let stream = created.lock().unwrap().take().unwrap();
        stream.unwrap()
    }
}

#[test]
fn a_loss_is_reported_once_the_running_data_callback_has_returned() {
    let source = ParkingSource::new();
    let fixture = RemoteFixture::create();
    let stream = fixture.create_stream_with_callback(source.callback());
    let loss = LossReport::of(&stream, Some(&source));
    stream.resume(ignore_completion());
    source.wait_until_parked();

    fixture.client().shutdown();
    assert_eq!(loss.count(), 0);
    // A request to a lost stream completes at once, before its owner hears of the loss.
    let (resumed, completion) = completion_flag();
    stream.resume(completion);
    assert!(is_set(&resumed));
    fixture.pump_until_with_timeout(|| false, Duration::from_milliseconds(50));
    assert_eq!(loss.count(), 0);
    assert!(!is_set(&source.callback_was_destroyed));

    source.release();
    assert!(fixture.pump_until(|| loss.count() > 0));
    let control_thread = std::thread::current().id();
    assert_eq!(*loss.was_on.lock().unwrap(), Some(control_thread));
    assert!(is_set(&loss.callback_was_destroyed_by_then));
    assert_eq!(*source.callback_was_destroyed_on.lock().unwrap(), Some(control_thread));
    fixture.pump_until_with_timeout(|| false, Duration::from_milliseconds(50));
    assert_eq!(loss.count(), 1);
    assert_eq!(source.invocation_count(), 1);
}

#[test]
fn suspensions_complete_once_the_running_data_callback_has_returned() {
    let source = ParkingSource::new();
    let fixture = RemoteFixture::create();
    let stream = fixture.create_stream_with_callback(source.callback());
    stream.resume(ignore_completion());
    source.wait_until_parked();

    let (discarded, discard_completion) = completion_flag();
    stream.discard_buffer_and_suspend(discard_completion);
    let (drained, drain_completion) = completion_flag();
    stream.drain_buffer_and_suspend(drain_completion);
    fixture.pump_until_with_timeout(|| false, Duration::from_milliseconds(50));
    assert!(!is_set(&discarded));
    assert!(!is_set(&drained));

    source.release();
    assert!(fixture.pump_until(|| is_set(&discarded) && is_set(&drained)));
    fixture.pump_until_with_timeout(|| false, Duration::from_milliseconds(50));
    assert_eq!(source.invocation_count(), 1);
}

#[test]
fn a_resume_after_a_discard_waits_for_the_running_data_callback() {
    const DISCARDED_VALUE: f32 = 1.0;
    const RESUMED_VALUE: f32 = 0.5;

    let source = ParkingSource::new();
    let fixture = RemoteFixture::create();
    let stream = fixture.create_stream_with_callback({
        let source = source.clone();
        let mut callback = source.callback();
        Box::new(move |buffer, buffer_starts_playing_at| {
            let written = callback(buffer, buffer_starts_playing_at);
            let is_first_invocation = source.invocation_count() == 1;
            buffer[..written].fill(if is_first_invocation {
                DISCARDED_VALUE
            } else {
                RESUMED_VALUE
            });
            written
        })
    });
    stream.resume(ignore_completion());
    source.wait_until_parked();

    let completed = Arc::new(Mutex::new(Vec::new()));
    let record_completion = |name: &'static str| -> PlaybackStreamRequestCompletion {
        let completed = completed.clone();
        Box::new(move |_| completed.lock().unwrap().push(name))
    };
    stream.discard_buffer_and_suspend(record_completion("discard"));
    stream.resume(record_completion("resume"));
    fixture.pump_until_with_timeout(|| false, Duration::from_milliseconds(50));
    let completed_while_running = completed.lock().unwrap().clone();

    source.release();
    // Frames may still be heard until the discard completes, so nothing is rendered before then.
    assert!(fixture.pump_until(|| completed.lock().unwrap().len() == 2));
    let mut heard_discarded_frames = false;
    let heard_resumed_frames = fixture.pump_until(|| {
        if !fixture.server_fixture.device_is_playing() {
            return false;
        }
        let rendered = fixture.server_fixture.render(480);
        heard_discarded_frames |= rendered.contains(&DISCARDED_VALUE);
        rendered.iter().all(|sample| *sample == RESUMED_VALUE)
    });
    assert!(heard_resumed_frames);
    assert!(!heard_discarded_frames);
    assert!(completed_while_running.is_empty());
    assert_eq!(*completed.lock().unwrap(), ["discard", "resume"]);
}

#[test]
fn a_resumed_stream_asks_for_no_data_until_its_discard_has_completed() {
    let source = ParkingSource::new();
    let fixture = RemoteFixture::create();
    let stream = fixture.create_stream_with_callback(one_frame_at_a_time(source.callback()));
    stream.resume(ignore_completion());
    source.wait_until_parked();

    let invocation_count_at_completion = Arc::new(AtomicUsize::new(0));
    stream.discard_buffer_and_suspend(Box::new({
        let source = source.clone();
        let invocation_count_at_completion = invocation_count_at_completion.clone();
        move |_| invocation_count_at_completion.store(source.invocation_count(), Ordering::SeqCst)
    }));
    stream.resume(ignore_completion());
    source.release();
    // The control thread is kept from handling the discard meanwhile.
    std::thread::sleep(std::time::Duration::from_millis(100));
    assert!(fixture.pump_until(|| invocation_count_at_completion.load(Ordering::SeqCst) > 0));
    assert_eq!(invocation_count_at_completion.load(Ordering::SeqCst), 1);
    assert!(fixture.pump_until(|| source.invocation_count() > 1));
}

#[test]
fn a_drain_cancelled_by_a_resume_does_not_complete_a_later_drain() {
    let source = Source::new();
    let fixture = RemoteFixture::create();
    let stream = fixture.create_stream(OutputState::Suspended, &source);
    stream.resume(ignore_completion());
    // The ring stays full, since the device does not render.
    assert!(fixture.pump_until(|| source.frames_supplied.load(Ordering::SeqCst) > 0));

    let (cancelled_drain_completed, completion) = completion_flag();
    stream.drain_buffer_and_suspend(completion);
    stream.resume(ignore_completion());
    let (drained, completion) = completion_flag();
    stream.drain_buffer_and_suspend(completion);
    assert!(fixture.pump_until(|| is_set(&cancelled_drain_completed)));

    let (drained_again, completion) = completion_flag();
    stream.drain_buffer_and_suspend(completion);
    fixture.pump_until_with_timeout(|| false, Duration::from_milliseconds(50));
    assert!(!is_set(&drained));
    assert!(!is_set(&drained_again));
    assert!(fixture.render_until(|| is_set(&drained) && is_set(&drained_again)));
}

// Asks for data on every round of the pump, since the ring never fills up.
fn one_frame_at_a_time(mut callback: AudioDataRequestCallback) -> AudioDataRequestCallback {
    Box::new(move |buffer, buffer_starts_playing_at| callback(&mut buffer[..CHANNEL_COUNT], buffer_starts_playing_at))
}

#[test]
fn a_discard_during_the_data_callback_of_another_stream_keeps_its_own_from_being_called() {
    let parking_source = ParkingSource::new();
    let other_source = ParkingSource::new();
    other_source.release();
    let fixture = RemoteFixture::create();
    // The pump asks the streams for data in the order they were created in.
    let parking_stream = fixture.create_stream_with_callback(parking_source.callback());
    let other_stream = fixture.create_stream_with_callback(one_frame_at_a_time(other_source.callback()));
    other_stream.resume(ignore_completion());
    assert!(fixture.pump_until(|| other_source.invocation_count() > 0));
    parking_stream.resume(ignore_completion());
    parking_source.wait_until_parked();

    let invocation_count = other_source.invocation_count();
    let (discarded, completion) = completion_flag();
    other_stream.discard_buffer_and_suspend(completion);
    parking_source.release();
    assert!(fixture.pump_until(|| is_set(&discarded)));
    assert_eq!(other_source.invocation_count(), invocation_count);
}

#[test]
fn a_dropped_stream_is_not_kept_alive_by_its_requests() {
    let source = ParkingSource::new();
    let fixture = RemoteFixture::create();
    let stream = fixture.create_stream_with_callback(one_frame_at_a_time(source.callback()));
    let (resumed, resume_completion) = completion_flag();
    stream.resume(resume_completion);
    source.wait_until_parked();
    let (resumed_again, second_resume_completion) = completion_flag();
    stream.resume(second_resume_completion);

    drop(stream);
    source.release();
    // The control thread is kept from sending the requests meanwhile.
    std::thread::sleep(std::time::Duration::from_millis(100));
    assert_eq!(source.invocation_count(), 1);

    assert!(fixture.pump_until(|| is_set(&resumed) && is_set(&resumed_again)));
    assert!(!fixture.server_died());
}

#[test]
fn each_stream_hears_of_a_loss_as_soon_as_its_data_callback_is_not_running() {
    let suspended_source = Source::new();
    let starved_source = Source::new();
    starved_source.starved.store(true, Ordering::SeqCst);
    let parking_source = ParkingSource::new();
    let fixture = RemoteFixture::create();
    let suspended_stream = fixture.create_stream(OutputState::Suspended, &suspended_source);
    let starved_stream = fixture.create_stream(OutputState::Suspended, &starved_source);
    let parking_stream = fixture.create_stream_with_callback(parking_source.callback());
    let suspended_loss = LossReport::of(&suspended_stream, None);
    let starved_loss = LossReport::of(&starved_stream, None);
    let parking_loss = LossReport::of(&parking_stream, Some(&parking_source));

    // The starved stream stops asking for data before the pump gets stuck in the callback that parks.
    starved_stream.resume(ignore_completion());
    assert!(fixture.pump_until(|| starved_source.requests.load(Ordering::SeqCst) > 0));
    let starved_requests = starved_source.requests.load(Ordering::SeqCst);
    parking_stream.resume(ignore_completion());
    parking_source.wait_until_parked();

    fixture.client().shutdown();
    assert_eq!(suspended_loss.count(), 1);
    assert_eq!(starved_loss.count(), 1);
    assert_eq!(parking_loss.count(), 0);

    parking_source.release();
    assert!(fixture.pump_until(|| parking_loss.count() > 0));
    assert!(is_set(&parking_loss.callback_was_destroyed_by_then));
    fixture.pump_until_with_timeout(|| false, Duration::from_milliseconds(50));
    assert_eq!(
        (suspended_loss.count(), starved_loss.count(), parking_loss.count()),
        (1, 1, 1)
    );
    assert_eq!(parking_source.invocation_count(), 1);
    assert_eq!(starved_source.requests.load(Ordering::SeqCst), starved_requests);
}

#[test]
fn a_stream_let_go_of_on_the_pump_thread_destroys_its_callbacks_on_the_control_thread() {
    let source = ParkingSource::new();
    let fixture = RemoteFixture::create();
    let stream = fixture.create_stream_with_callback(source.callback());
    stream.resume(ignore_completion());
    source.wait_until_parked();

    // The pump thread holds the last reference while it runs the callback.
    drop(stream);
    assert!(!is_set(&source.callback_was_destroyed));
    source.release();
    assert!(fixture.pump_until(|| is_set(&source.callback_was_destroyed)));
    assert_eq!(
        *source.callback_was_destroyed_on.lock().unwrap(),
        Some(std::thread::current().id())
    );
}

#[test]
fn shutting_down_the_connection_reports_output_lost_at_once_when_no_data_callback_runs_and_closes_it() {
    let source = Source::new();
    let fixture = RemoteFixture::create();
    let stream = fixture.create_stream(OutputState::Suspended, &source);

    let output_lost = Arc::new(AtomicBool::new(false));
    stream.set_on_output_lost(Some(Box::new({
        let output_lost = output_lost.clone();
        move || output_lost.store(true, Ordering::SeqCst)
    })));

    fixture.client().shutdown();
    assert!(is_set(&output_lost));
    assert!(fixture.pump_until(|| fixture.server_died()));

    let (resumed, completion) = completion_flag();
    stream.resume(completion);
    assert!(fixture.pump_until(|| is_set(&resumed)));
    fixture.client().shutdown();
}

#[test]
fn losing_the_device_reports_output_lost_and_answers_what_was_sent_before_the_news() {
    let source = Source::new();
    let replacement_source = Source::new();
    let fixture = RemoteFixture::create();
    fixture.server_fixture.forward_device_loss_to_servers();
    let stream = fixture.create_stream(OutputState::Suspended, &source);

    let output_lost = Arc::new(AtomicBool::new(false));
    stream.set_on_output_lost(Some(Box::new({
        let output_lost = output_lost.clone();
        move || output_lost.store(true, Ordering::SeqCst)
    })));

    // The ring and the resume are on their way when the device goes, so the server finds them for a lost stream.
    let (resumed, completion) = completion_flag();
    stream.resume(completion);
    fixture.server_fixture.lose_device_output();
    assert!(fixture.pump_until(|| is_set(&output_lost) && is_set(&resumed)));
    assert!(!fixture.server_died());
    assert!(!fixture.server_fixture.has_clients());

    // The client carries on with a new stream in the new device's format, over the same connection.
    replacement_source.set_value(0.5);
    let _replacement = fixture.create_stream(OutputState::Playing, &replacement_source);
    assert!(fixture.render_until_full_buffer_of(0.5));
}

#[test]
fn destroying_a_stream_removes_it_from_the_mixer() {
    let source = Source::new();
    let fixture = RemoteFixture::create();
    let stream = fixture.create_stream(OutputState::Suspended, &source);
    stream.resume(ignore_completion());
    assert!(fixture.pump_until(|| fixture.server_fixture.has_clients()));
    drop(stream);
    assert!(
        fixture.pump_until(|| !fixture.server_fixture.has_clients() && !fixture.server_fixture.device_is_playing())
    );
}

#[test]
fn streams_created_while_the_connection_is_requested_open_on_the_one_connection_in_order() {
    let source = Source::new();
    let resolved_stream_indices = Arc::new(Mutex::new(Vec::new()));
    let streams: Arc<Mutex<Vec<Arc<dyn PlaybackStream>>>> = Arc::default();
    let fixture = RemoteSinkFixture::create();
    fixture.set_holds_connection_requests(true);
    let session = OutputSession::create(fixture.event_loop.handle(), AUTHORIZED_GROUP);

    for stream_index in 0..2usize {
        playback_stream::create(
            OutputState::Playing,
            RemoteFixture::TARGET_LATENCY_MS,
            session.clone(),
            source.callback(),
            Box::new({
                let resolved_stream_indices = resolved_stream_indices.clone();
                let streams = streams.clone();
                move |stream| {
                    resolved_stream_indices.lock().unwrap().push(stream_index);
                    streams.lock().unwrap().push(stream.unwrap());
                }
            }),
        );
    }
    fixture.pump_until_with_timeout(|| false, Duration::from_milliseconds(10));
    assert_eq!(fixture.connections_requested(), 1);
    assert!(streams.lock().unwrap().is_empty());

    fixture.answer_held_connection_requests();
    assert!(fixture.pump_until(|| streams.lock().unwrap().len() == 2));
    assert_eq!(fixture.connections_requested(), 1);
    assert_eq!(*resolved_stream_indices.lock().unwrap(), vec![0, 1]);
    for stream in streams.lock().unwrap().iter() {
        assert_eq!(stream.name(), "Remote");
    }

    streams.lock().unwrap().clear();
    fixture.set_accepting_connections(false);
    fixture.clear_servers();
    assert!(fixture.pump_until(|| ClientConnection::acquire().is_err()));
}

#[test]
fn streams_waiting_on_a_refused_connection_request_play_into_null_outputs() {
    let source = Source::new();
    let streams: Arc<Mutex<Vec<Arc<dyn PlaybackStream>>>> = Arc::default();
    let fixture = RemoteSinkFixture::create();
    fixture.set_holds_connection_requests(true);
    let session = OutputSession::create(fixture.event_loop.handle(), AUTHORIZED_GROUP);

    for _ in 0..2 {
        playback_stream::create(
            OutputState::Suspended,
            RemoteFixture::TARGET_LATENCY_MS,
            session.clone(),
            source.callback(),
            Box::new({
                let streams = streams.clone();
                move |stream| streams.lock().unwrap().push(stream.unwrap())
            }),
        );
    }
    assert_eq!(fixture.connections_requested(), 1);

    fixture.set_accepting_connections(false);
    fixture.answer_held_connection_requests();
    assert_eq!(streams.lock().unwrap().len(), 2);
    for stream in streams.lock().unwrap().iter() {
        assert_eq!(stream.name(), "Null");
    }
    assert_eq!(fixture.connections_requested(), 1);
}

#[test]
fn a_connection_acquired_from_another_thread_is_requested_on_the_control_thread() {
    let fixture = RemoteSinkFixture::create();
    let acquisition_succeeded = Arc::new(Mutex::new(None));
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let acquisition_succeeded = acquisition_succeeded.clone();
            ClientConnection::acquire_asynchronously(Box::new(move |connection| {
                *acquisition_succeeded.lock().unwrap() = Some(connection.is_ok());
            }));
        });
    });
    assert!(fixture.pump_until(|| acquisition_succeeded.lock().unwrap().is_some()));
    assert_eq!(*acquisition_succeeded.lock().unwrap(), Some(true));
    assert_eq!(fixture.connections_requested(), 1);
}

// Counts the callbacks that have been destroyed.
struct CountsWhenDropped(Arc<AtomicU32>);

impl Drop for CountsWhenDropped {
    fn drop(&mut self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

// What a caller of the client keeps, as MediaServer does behind its own types.
struct ForeignCaller {
    control_thread: std::thread::ThreadId,
    refuses_transport_requests: AtomicBool,
    transport_requests: AtomicUsize,
    stream: Mutex<Option<Arc<dyn PlaybackStream>>>,
    completed_requests: AtomicUsize,
    every_callback_but_data_requests_ran_on_the_control_thread: AtomicBool,
    output_was_lost: AtomicBool,
    any_data_request_ran_on_the_control_thread: AtomicBool,
    samples_supplied: AtomicU64,
    destroyed_callbacks: Arc<AtomicU32>,
}

impl ForeignCaller {
    const SAMPLE_VALUE: f32 = 0.5;

    fn note_control_thread_callback(&self) {
        if std::thread::current().id() != self.control_thread {
            self.every_callback_but_data_requests_ran_on_the_control_thread
                .store(false, Ordering::SeqCst);
        }
    }

    fn counts_when_dropped(&self) -> CountsWhenDropped {
        CountsWhenDropped(self.destroyed_callbacks.clone())
    }

    fn request_completed_callback(self: &Arc<Self>) -> PlaybackStreamRequestCompletion {
        let caller = self.clone();
        let counts_when_dropped = self.counts_when_dropped();
        Box::new(move |result| {
            let _ = &counts_when_dropped;
            assert!(result.is_ok());
            caller.note_control_thread_callback();
            caller.completed_requests.fetch_add(1, Ordering::SeqCst);
        })
    }

    fn completed_requests(&self) -> usize {
        self.completed_requests.load(Ordering::SeqCst)
    }
}

#[test]
fn a_stream_opened_through_the_transport_factory_plays_through_the_audio_server() {
    let caller = Arc::new(ForeignCaller {
        control_thread: std::thread::current().id(),
        refuses_transport_requests: AtomicBool::new(false),
        transport_requests: AtomicUsize::new(0),
        stream: Mutex::new(None),
        completed_requests: AtomicUsize::new(0),
        every_callback_but_data_requests_ran_on_the_control_thread: AtomicBool::new(true),
        output_was_lost: AtomicBool::new(false),
        any_data_request_ran_on_the_control_thread: AtomicBool::new(false),
        samples_supplied: AtomicU64::new(0),
        destroyed_callbacks: Arc::default(),
    });
    let fixture = RemoteSinkFixture::create();

    let (client_end, server_end) = Transport::create_paired().unwrap();
    fixture.connect_server(TransportHandle(server_end), 1);
    let client_end = Arc::new(Mutex::new(Some(client_end)));

    // The request is answered from another thread, as the service may answer it from wherever it hears back from its
    // controller.
    ClientConnection::set_transport_factory(
        &fixture.event_loop.handle(),
        Some(Box::new({
            let caller = caller.clone();
            move |callback| {
                caller.note_control_thread_callback();
                caller.transport_requests.fetch_add(1, Ordering::SeqCst);
                if caller.refuses_transport_requests.load(Ordering::SeqCst) {
                    callback(Err(Error::from_string_literal(
                        "The Browser did not connect an audio server",
                    )));
                    return;
                }
                let client_end = client_end.lock().unwrap().take().unwrap();
                std::thread::spawn(move || callback(Ok(client_end)));
            }
        })),
    );

    let session = OutputSession::create(fixture.event_loop.handle(), OTHER_GROUP);
    session.set_group(AUTHORIZED_GROUP);

    let data_request_callback: AudioDataRequestCallback = Box::new({
        let caller = caller.clone();
        let counts_when_dropped = caller.counts_when_dropped();
        move |buffer, buffer_starts_playing_at| {
            let _ = &counts_when_dropped;
            if std::thread::current().id() == caller.control_thread {
                caller
                    .any_data_request_ran_on_the_control_thread
                    .store(true, Ordering::SeqCst);
            }
            assert!(buffer_starts_playing_at <= MonotonicTime::now() + Duration::from_seconds(1));
            buffer.fill(ForeignCaller::SAMPLE_VALUE);
            caller.samples_supplied.fetch_add(buffer.len() as u64, Ordering::SeqCst);
            buffer.len()
        }
    });
    let created_callback: crate::playback_stream::PlaybackStreamCreationCompletion = Box::new({
        let caller = caller.clone();
        let counts_when_dropped = caller.counts_when_dropped();
        move |stream| {
            let _ = &counts_when_dropped;
            assert!(stream.is_ok());
            caller.note_control_thread_callback();
            *caller.stream.lock().unwrap() = stream.ok();
        }
    });
    playback_stream::create(
        OutputState::Suspended,
        RemoteFixture::TARGET_LATENCY_MS,
        session.clone(),
        data_request_callback,
        created_callback,
    );
    assert_eq!(caller.transport_requests.load(Ordering::SeqCst), 1);
    assert!(caller.stream.lock().unwrap().is_none());
    assert!(fixture.pump_until(|| caller.stream.lock().unwrap().is_some()));
    // The created callback goes once it has been called.
    assert!(fixture.pump_until(|| caller.destroyed_callbacks.load(Ordering::SeqCst) == 1));

    let stream = caller.stream.lock().unwrap().clone().unwrap();
    assert_eq!(stream.name(), "Remote");
    assert_eq!(
        stream.sample_specification(),
        SampleSpecification::new(SAMPLE_RATE, ChannelMap::stereo())
    );

    stream.set_on_output_lost(Some(Box::new({
        let caller = caller.clone();
        let counts_when_dropped = caller.counts_when_dropped();
        move || {
            let _ = &counts_when_dropped;
            caller.note_control_thread_callback();
            caller.output_was_lost.store(true, Ordering::SeqCst);
        }
    })));

    assert_eq!(caller.samples_supplied.load(Ordering::SeqCst), 0);
    stream.resume(caller.request_completed_callback());
    assert_eq!(caller.completed_requests(), 0);
    assert!(fixture.pump_until(|| caller.completed_requests() == 1));
    assert!(fixture.render_until_full_buffer_of(ForeignCaller::SAMPLE_VALUE));
    assert!(caller.samples_supplied.load(Ordering::SeqCst) > 0);

    stream.notify_data_available();
    stream.set_volume(0.5, caller.request_completed_callback());
    assert!(fixture.pump_until(|| caller.completed_requests() == 2));
    assert!(fixture.render_until_full_buffer_of(ForeignCaller::SAMPLE_VALUE * 0.5));

    stream.drain_buffer_and_suspend(caller.request_completed_callback());
    assert!(fixture.pump_until(|| {
        fixture.with_server_fixture(|server_fixture| {
            if server_fixture.device_is_playing() {
                let _ = server_fixture.render(480);
            }
        });
        caller.completed_requests() == 3
    }));
    stream.resume(caller.request_completed_callback());
    assert!(fixture.pump_until(|| caller.completed_requests() == 4));
    stream.discard_buffer_and_suspend(caller.request_completed_callback());
    assert!(fixture.pump_until(|| caller.completed_requests() == 5));
    assert!(!caller.output_was_lost.load(Ordering::SeqCst));

    caller.refuses_transport_requests.store(true, Ordering::SeqCst);
    fixture.clear_servers();
    assert!(fixture.pump_until(|| caller.output_was_lost.load(Ordering::SeqCst)));
    assert!(
        caller
            .every_callback_but_data_requests_ran_on_the_control_thread
            .load(Ordering::SeqCst)
    );
    assert!(!caller.any_data_request_ran_on_the_control_thread.load(Ordering::SeqCst));

    // The stream goes on another thread, as a frame or sink may drop it on any thread.
    *caller.stream.lock().unwrap() = None;
    std::thread::spawn(move || {
        drop(stream);
        drop(session);
    })
    .join()
    .unwrap();

    // Every callback but the transport factory is destroyed: the created callback, five completions, the output lost
    // callback, and the data request callback once the pump lets go of the stream.
    assert!(fixture.pump_until(|| caller.destroyed_callbacks.load(Ordering::SeqCst) == 8));
    assert!(fixture.pump_until(|| ClientConnection::acquire().is_err()));
}
