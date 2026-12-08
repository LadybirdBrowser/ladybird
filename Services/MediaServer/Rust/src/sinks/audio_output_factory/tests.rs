/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// The outputs that sinks open through the AudioServer, which these tests host as Tests/AudioServer's
// TestRemotePlaybackStream.cpp does.

use super::*;
use crate::sinks::audio_playback_sink::AudioPlaybackSink;
use crate::tests::{SetsFlagWhenDropped, TimeLimit};
use ak::error::Error;
use ak::time::Duration;
use ak::time::MonotonicTime;
use libaudio_rust::channel_map::ChannelMap;
use libaudio_rust::client_connection::ClientConnection;
use libaudio_rust::playback_group_id::PlaybackGroupId;
use libaudio_rust::playback_stream::{PlaybackStream, PlaybackStreamRequestCompletion};
use libaudio_rust::sample_specification::SampleSpecification;
use libaudio_rust::test_support::{AudioServerFixture, RemoteSinkFixture, Source, use_the_process_connection};
use libcore_rust::core_event_loop::OwnedCoreEventLoop;
use libmedia_rust::media_clock::MediaClock;
use libmedia_rust::sinks::audio_output_sink::AudioOutputSink;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::thread::ThreadId;

const AUTHORIZED_GROUP: PlaybackGroupId = AudioServerFixture::AUTHORIZED_GROUP;
const OTHER_GROUP: PlaybackGroupId = PlaybackGroupId::new(2);
const TARGET_LATENCY_MS: u32 = 100;

fn create_sink(fixture: &RemoteSinkFixture, remote_output_factory: Arc<AudioOutputFactory>) -> Arc<AudioPlaybackSink> {
    AudioPlaybackSink::try_create(
        fixture.event_loop.handle(),
        Some(Box::new(|_, _| {})),
        remote_output_factory,
    )
    .unwrap()
}

#[test]
fn audio_playback_sink_reopens_its_output_after_loss_with_a_seek_in_flight() {
    let fixture = RemoteSinkFixture::create();
    let remote_output_factory =
        AudioOutputFactory::create_for_session(OutputSession::create(fixture.event_loop.handle(), AUTHORIZED_GROUP));
    let sink = create_sink(&fixture, remote_output_factory);
    sink.start();
    sink.resume();
    assert!(fixture.pump_until(|| fixture.with_server_fixture(|server| server.active_client_count() == 1)));
    assert_eq!(fixture.connections_requested(), 1);

    // The server goes away with the seek's request unanswered: the sink hears of the loss, then of the request's fate.
    sink.seek(Duration::from_seconds(1));
    fixture.clear_servers();
    assert!(fixture.pump_until(|| fixture.connections_requested() == 2));

    // The new stream seeks to the pending target and plays on.
    assert!(fixture.pump_until(|| {
        fixture.with_server_fixture(|server| server.active_client_count() == 1) && fixture.server_count() == 1
    }));
    let time_reader = sink.time_reader();
    assert!(fixture.pump_until(|| time_reader.current_time() >= Duration::from_seconds(1)));

    fixture.close_connections_and_wait_for_the_client_to_die();
    drop(sink);
    fixture.pump_until_with_timeout(|| false, Duration::from_milliseconds(10));
}

#[test]
fn audio_playback_sink_reopens_its_output_on_the_same_connection_after_the_device_is_lost() {
    let fixture = RemoteSinkFixture::create();
    fixture.with_server_fixture(AudioServerFixture::forward_device_loss_to_servers);
    let remote_output_factory =
        AudioOutputFactory::create_for_session(OutputSession::create(fixture.event_loop.handle(), AUTHORIZED_GROUP));
    let sink = create_sink(&fixture, remote_output_factory);
    sink.start();
    sink.resume();
    assert!(fixture.pump_until(|| fixture.with_server_fixture(|server| server.active_client_count() == 1)));

    let lost_device = fixture.with_server_fixture(AudioServerFixture::device_generation);
    fixture.with_server_fixture(AudioServerFixture::lose_device_output);
    assert_eq!(fixture.with_server_fixture(AudioServerFixture::active_client_count), 0);

    // The sink's new stream plays on the device that replaced the lost one.
    assert!(fixture.pump_until(|| fixture.with_server_fixture(|server| server.active_client_count() == 1)));
    assert_ne!(
        fixture.with_server_fixture(AudioServerFixture::device_generation),
        lost_device
    );
    assert!(fixture.with_server_fixture(AudioServerFixture::device_is_playing));
    assert_eq!(fixture.connections_requested(), 1);

    fixture.close_connections_and_wait_for_the_client_to_die();
    drop(sink);
    fixture.pump_until_with_timeout(|| false, Duration::from_milliseconds(10));
}

#[test]
fn a_session_rebound_while_playing_keeps_its_new_group_through_output_loss() {
    let source = Source::new();
    let fixture = RemoteSinkFixture::create();
    fixture.with_server_fixture(|server| server.set_group_authorization(OTHER_GROUP, true));
    let session = OutputSession::create(fixture.event_loop.handle(), OTHER_GROUP);
    // Outputs open the way a sink opens them, again after losing one.
    let output_factory = AudioOutputFactory::create_for_session(session.clone());
    let open_stream = || {
        let stream = Arc::new(Mutex::new(None));
        output_factory.open_output(
            OutputState::Playing,
            TARGET_LATENCY_MS,
            source.callback(),
            Box::new({
                let stream = stream.clone();
                move |created| *stream.lock().unwrap() = created.ok()
            }),
        );
        assert!(fixture.pump_until(|| stream.lock().unwrap().is_some()));
        stream.lock().unwrap().take().unwrap()
    };
    let mut stream = open_stream();
    assert!(fixture.render_until_full_buffer_of(1.0));

    // Once the rebinding lands, the stream is heard with no group but its new one authorized.
    session.set_group(AUTHORIZED_GROUP);
    let rebound = Arc::new(AtomicBool::new(false));
    stream.resume(Box::new({
        let rebound = rebound.clone();
        move |result| rebound.store(result.is_ok(), Ordering::SeqCst)
    }));
    assert!(fixture.pump_until(|| rebound.load(Ordering::SeqCst)));
    fixture.with_server_fixture(|server| server.set_group_authorization(OTHER_GROUP, false));
    assert!(fixture.render_until_full_buffer_of(1.0));

    // The connection goes away, and the stream that replaces it is heard as part of the group the session has now.
    let output_lost = Arc::new(AtomicBool::new(false));
    stream.set_on_output_lost(Some(Box::new({
        let output_lost = output_lost.clone();
        move || output_lost.store(true, Ordering::SeqCst)
    })));
    fixture.clear_servers();
    assert!(fixture.pump_until(|| output_lost.load(Ordering::SeqCst)));
    stream = open_stream();
    assert_eq!(fixture.connections_requested(), 2);
    assert!(fixture.render_until_full_buffer_of(1.0));

    // The client goes before the loop does.
    output_lost.store(false, Ordering::SeqCst);
    stream.set_on_output_lost(Some(Box::new({
        let output_lost = output_lost.clone();
        move || output_lost.store(true, Ordering::SeqCst)
    })));
    fixture.set_accepting_connections(false);
    fixture.clear_servers();
    assert!(fixture.pump_until(|| output_lost.load(Ordering::SeqCst)));
    drop(stream);
    fixture.pump_until_with_timeout(|| false, Duration::from_milliseconds(10));
}

fn pump_until(event_loop: &OwnedCoreEventLoop, mut condition: impl FnMut() -> bool) {
    let time_limit = TimeLimit::start();
    while !condition() {
        assert!(!time_limit.has_passed());
        event_loop.pump();
        std::thread::yield_now();
    }
}

struct OpenedOutput {
    stream: Arc<Mutex<Option<Arc<dyn PlaybackStream>>>>,
    requested_sample_count: Arc<AtomicUsize>,
    data_requests_were_made_on_the_opening_thread: Arc<AtomicBool>,
    data_request_callback_was_destroyed: Arc<AtomicBool>,
}

fn open_output(factory: &AudioOutputFactory) -> OpenedOutput {
    let output = OpenedOutput {
        stream: Arc::default(),
        requested_sample_count: Arc::default(),
        data_requests_were_made_on_the_opening_thread: Arc::default(),
        data_request_callback_was_destroyed: Arc::default(),
    };
    let opening_thread = std::thread::current().id();
    factory.open_output(
        OutputState::Suspended,
        100,
        Box::new({
            let requested_sample_count = output.requested_sample_count.clone();
            let data_requests_were_made_on_the_opening_thread =
                output.data_requests_were_made_on_the_opening_thread.clone();
            let sets_flag_when_dropped = SetsFlagWhenDropped(output.data_request_callback_was_destroyed.clone());
            move |buffer, buffer_starts_playing_at| {
                let _ = &sets_flag_when_dropped;
                assert!(!buffer.is_empty());
                assert!(buffer_starts_playing_at <= MonotonicTime::now() + Duration::from_seconds(1));
                if std::thread::current().id() == opening_thread {
                    data_requests_were_made_on_the_opening_thread.store(true, Ordering::SeqCst);
                }
                buffer.fill(0.25);
                requested_sample_count.fetch_add(buffer.len(), Ordering::SeqCst);
                buffer.len()
            }
        }),
        Box::new({
            let stream = output.stream.clone();
            move |created_stream| {
                assert_eq!(std::thread::current().id(), opening_thread);
                *stream.lock().unwrap() = Some(created_stream.unwrap());
            }
        }),
    );
    output
}

// Returns the thread that the request was completed on.
fn complete_request(
    event_loop: &OwnedCoreEventLoop,
    request: impl FnOnce(PlaybackStreamRequestCompletion),
) -> ThreadId {
    let (sender, receiver) = mpsc::channel();
    request(Box::new(move |result| {
        result.unwrap();
        sender.send(std::thread::current().id()).unwrap();
    }));
    let mut completing_thread = None;
    pump_until(event_loop, || {
        completing_thread = receiver.try_recv().ok();
        completing_thread.is_some()
    });
    completing_thread.unwrap()
}

fn exercise_null_stream(event_loop: &OwnedCoreEventLoop, output: &OpenedOutput) {
    let stream = output.stream.lock().unwrap().clone().unwrap();
    assert_eq!(stream.name(), "Null");
    assert_eq!(
        stream.sample_specification(),
        SampleSpecification::new(44100, ChannelMap::stereo())
    );
    stream.set_on_output_lost(Some(Box::new(|| panic!("A null stream has no output to lose"))));

    assert_eq!(output.requested_sample_count.load(Ordering::SeqCst), 0);
    let this_thread = std::thread::current().id();
    // A null stream completes its requests on the thread that it pulls audio on.
    let stream_thread = complete_request(event_loop, |completion| stream.resume(completion));
    assert_ne!(stream_thread, this_thread);
    pump_until(event_loop, || output.requested_sample_count.load(Ordering::SeqCst) > 0);
    assert!(
        !output
            .data_requests_were_made_on_the_opening_thread
            .load(Ordering::SeqCst)
    );

    stream.notify_data_available();
    assert_eq!(
        complete_request(event_loop, |completion| stream.set_volume(0.5, completion)),
        stream_thread
    );
    assert_eq!(
        complete_request(event_loop, |completion| stream.drain_buffer_and_suspend(completion)),
        stream_thread
    );
    assert_eq!(
        complete_request(event_loop, |completion| stream.resume(completion)),
        stream_thread
    );
    assert_eq!(
        complete_request(event_loop, |completion| stream.discard_buffer_and_suspend(completion)),
        stream_thread
    );

    stream.set_on_output_lost(None);
    *output.stream.lock().unwrap() = None;
    drop(stream);
    pump_until(event_loop, || {
        output.data_request_callback_was_destroyed.load(Ordering::SeqCst)
    });
}

// The process has one connection to the AudioServer and one transport factory, so the test holds them.
#[test]
fn an_output_is_a_null_stream_when_the_audio_server_cannot_be_reached() {
    let _process_connection = use_the_process_connection();
    let event_loop = OwnedCoreEventLoop::create();
    let session = OutputSession::create(event_loop.handle(), PlaybackGroupId::new(1));
    session.set_group(PlaybackGroupId::new(2));
    let factory = AudioOutputFactory::create_for_session(session.clone());

    // Without a transport factory, the output is opened before open_output() returns.
    let output = open_output(&factory);
    assert!(output.stream.lock().unwrap().is_some());
    exercise_null_stream(&event_loop, &output);

    // With one, the output is opened once the request for a transport is answered, here by a refusal from another
    // thread.
    let transport_request_count = Arc::new(AtomicUsize::new(0));
    let control_thread = std::thread::current().id();
    ClientConnection::set_transport_factory(
        &event_loop.handle(),
        Some(Box::new({
            let transport_request_count = transport_request_count.clone();
            move |callback| {
                assert_eq!(std::thread::current().id(), control_thread);
                transport_request_count.fetch_add(1, Ordering::SeqCst);
                std::thread::spawn(move || {
                    callback(Err(Error::from_string_literal(
                        "The Browser did not connect an audio server",
                    )));
                });
            }
        })),
    );
    let output = open_output(&factory);
    assert_eq!(transport_request_count.load(Ordering::SeqCst), 1);
    assert!(output.stream.lock().unwrap().is_none());
    pump_until(&event_loop, || output.stream.lock().unwrap().is_some());
    exercise_null_stream(&event_loop, &output);

    ClientConnection::set_transport_factory(&event_loop.handle(), None);
    drop(factory);
    drop(session);
    event_loop.pump();
}
