/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::connection_from_controller::{CONTROLLER, ConnectionFromController};
use crate::decoders::decoder_registrations::audio_decoders;
use crate::decoders::registry::install_audio_decoders;
use crate::decoders::registry::tests::lock_installed_decoders_for_test;
use crate::ipc_types::media_client::Message as ClientMessage;
use crate::ipc_types::media_server_control::{self, messages as control_messages};
use crate::ipc_types::media_server_control_client::{self, Message as ControlClientMessage, messages as broker};
use crate::tests::{TimeLimit, read_test_file};
use ak::time::Duration;
use libaudio_rust::playback_group_id::PlaybackGroupId;
use libcore_rust::core_event_loop::OwnedCoreEventLoop;
use libipc_rust::wire::{Endpoint, EndpointMessage, SyncMessage, Utf8String};
use libipc_rust::{ConnectionClosed, Dispatcher};
use libmedia_rust::media_source_extensions::MAXIMUM_SOURCE_BUFFERS_PER_PLAYBACK_SESSION;
use libmedia_rust::media_support::MediaSupport;
use libmedia_rust::playback_mode::PlaybackMode;
use libmedia_rust::playback_states::playback_state::PlaybackState;
use libmedia_rust::seek_mode::SeekMode;
use libmedia_rust::video_sink_handle::VideoSinkHandle;
use libmediadecoders_rust::ffi::load_bundled_ffmpeg;
use std::sync::MutexGuard;

// The Browser's or a renderer's end of a connection, which sends what a test scripts and takes what the server
// sends.
struct Peer<Local: Endpoint, Remote: Endpoint> {
    connection: Arc<Connection<Local, Remote>>,
    dispatcher: Dispatcher<Local, Remote>,
}

type RendererPeer = Peer<media_client::Endpoint, media_server_endpoint::Endpoint>;
type ControllerPeer = Peer<media_server_control_client::Endpoint, media_server_control::Endpoint>;

impl<Local: Endpoint, Remote: Endpoint> Peer<Local, Remote> {
    fn connect(transport: Transport) -> Self {
        let (connection, dispatcher) = Connection::new(transport, |_| {});
        Peer { connection, dispatcher }
    }

    fn post<Message: EndpointMessage<Endpoint = Remote>>(&self, message: Message) {
        self.connection.post(message).unwrap();
    }

    fn reply<Response: EndpointMessage<Endpoint = Local>>(&self, request_id: u64, response: Response) {
        let poster: Arc<dyn libipc_rust::ReplyPoster> = self.connection.clone();
        libipc_rust::Reply::new(libipc_rust::ReplyTo::new(Arc::downgrade(&poster), request_id)).send(response);
    }

    // Blocks another thread on the request while the server's event loop runs here.
    fn request<Request>(&self, event_loop: &OwnedCoreEventLoop, request: Request) -> Request::Response
    where
        Request: SyncMessage<Endpoint = Remote> + Send,
        Request::Response: Send,
    {
        let time_limit = TimeLimit::start();
        std::thread::scope(|scope| {
            let requester = scope.spawn(|| self.connection.request(request));
            while !requester.is_finished() {
                assert!(!time_limit.has_passed(), "The request was not answered");
                event_loop.pump();
                std::thread::yield_now();
            }
            requester.join().unwrap().unwrap()
        })
    }

    // Runs the server until it sends a message that take() takes, dropping those before it.
    fn wait_for<T>(&mut self, event_loop: &OwnedCoreEventLoop, mut take: impl FnMut(Local::Message) -> Option<T>) -> T {
        let time_limit = TimeLimit::start_with_limit(Duration::from_seconds(10));
        loop {
            while let Some(message) = self
                .dispatcher
                .next_message()
                .expect("The server closed the connection")
            {
                if let Some(taken) = take(message) {
                    return taken;
                }
            }
            assert!(!time_limit.has_passed(), "The server did not send the message");
            event_loop.pump();
            std::thread::yield_now();
        }
    }

    fn wait_until_closed(&mut self, event_loop: &OwnedCoreEventLoop) {
        let time_limit = TimeLimit::start();
        loop {
            match self.dispatcher.next_message() {
                Err(ConnectionClosed) => return,
                Ok(Some(_)) => continue,
                Ok(None) => {}
            }
            assert!(!time_limit.has_passed(), "The server did not close the connection");
            event_loop.pump();
            std::thread::yield_now();
        }
    }
}

thread_local! {
    static TERMINATION_STATUS: Cell<Option<i32>> = const { Cell::new(None) };
}

// A unit test runs on a thread of the test process, so it records the termination instead of ending the process.
fn terminate_immediately(status: i32) {
    TERMINATION_STATUS.set(Some(status));
}

fn take_termination_status() -> Option<i32> {
    TERMINATION_STATUS.take()
}

// Unit tests play into null outputs, as the process has one connection to the AudioServer.
fn create_audio_output_factory(_: &Arc<OutputSession>) -> Arc<AudioOutputFactory> {
    AudioOutputFactory::create_null()
}

// The server's event loop and its connections, which are let go of before the loop.
struct Server {
    event_loop: OwnedCoreEventLoop,
}

impl Server {
    fn create() -> Server {
        assert!(take_termination_status().is_none());
        Server {
            event_loop: OwnedCoreEventLoop::create(),
        }
    }

    fn connect_controller(&self) -> (Rc<ConnectionFromController>, ControllerPeer) {
        let (transport, handle) = Transport::create_paired().unwrap();
        let controller = ConnectionFromController::create(
            transport,
            self.event_loop.handle(),
            ProcessHooks {
                terminate_immediately,
                create_audio_output_factory,
            },
        );
        (controller, Peer::connect(Transport::from_handle(handle).unwrap()))
    }

    fn connect_renderer(&self, controller: &ControllerPeer) -> (i32, RendererPeer) {
        let response = controller.request(&self.event_loop, control_messages::ConnectNewClient);
        let handle = response.handle.expect("The server connected no renderer");
        (
            response.client_id,
            Peer::connect(Transport::from_handle(handle.0).unwrap()),
        )
    }

    fn pump(&self) {
        self.event_loop.pump();
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let connections = CONNECTIONS.with_borrow_mut(std::mem::take);
        drop(connections);
        drop(CONTROLLER.take());
        self.event_loop.pump();
        take_termination_status();
    }
}

fn install_decoders() -> MutexGuard<'static, ()> {
    let installed_decoders = lock_installed_decoders_for_test();
    load_bundled_ffmpeg().unwrap();
    install_audio_decoders(vec![audio_decoders()]);
    installed_decoders
}

fn create_playback_session(renderer: &RendererPeer, session_id: u64) {
    renderer.post(messages::CreatePlaybackSession {
        session_id,
        audio_group: PlaybackGroupId::new(1),
        mode: PlaybackMode::Default,
    });
}

#[test]
fn a_misbehaving_controller_is_disconnected_and_ends_the_server() {
    let server = Server::create();
    let (_, mut controller_peer) = server.connect_controller();

    controller_peer.reply(1, broker::RequestAudioServerConnectionResponse { handle: None });
    controller_peer.wait_until_closed(&server.event_loop);
    assert!(CONTROLLER.with_borrow(Option::is_none));
    assert_eq!(take_termination_status(), Some(0));
}

#[test]
fn a_misbehaving_renderer_is_disconnected() {
    let server = Server::create();
    let (_, controller_peer) = server.connect_controller();
    let (first_renderer_id, mut first_renderer) = server.connect_renderer(&controller_peer);
    let (second_renderer_id, mut second_renderer) = server.connect_renderer(&controller_peer);

    first_renderer.post(messages::SetPlaybackRate {
        session_id: 1,
        rate: -1.0,
    });
    first_renderer.wait_until_closed(&server.event_loop);
    assert!(find_connection(first_renderer_id).is_none());
    // Another renderer remains, so the server stays up for it.
    assert_eq!(take_termination_status(), None);

    controller_peer.post(control_messages::ConnectVideoPresentationChannel {
        client_id: first_renderer_id,
        handle: TransportHandle(Transport::create_paired().unwrap().1),
    });
    server.pump();
    assert_eq!(take_termination_status(), None);

    second_renderer.post(messages::SetPlaybackRate {
        session_id: 1,
        rate: f32::NAN,
    });
    second_renderer.wait_until_closed(&server.event_loop);
    assert!(find_connection(second_renderer_id).is_none());
    assert_eq!(take_termination_status(), Some(0));
}

#[test]
fn misbehavior_within_a_session_disconnects_the_renderer() {
    let server = Server::create();
    let (_, controller_peer) = server.connect_controller();
    let (_, mut renderer) = server.connect_renderer(&controller_peer);

    create_playback_session(&renderer, 1);
    renderer.post(messages::CreateSourceBuffer {
        session_id: 1,
        source_buffer_id: 1,
    });
    renderer.post(messages::CreateSourceBuffer {
        session_id: 1,
        source_buffer_id: 1,
    });
    renderer.wait_until_closed(&server.event_loop);
    assert_eq!(take_termination_status(), Some(0));
}

#[test]
fn connect_new_client_connects_a_renderer() {
    let server = Server::create();
    let (controller, controller_peer) = server.connect_controller();
    let (renderer_id, mut renderer) = server.connect_renderer(&controller_peer);

    assert!(find_connection(renderer_id).is_some());
    drop(controller);

    create_playback_session(&renderer, 7);
    let session_id = renderer.wait_for(&server.event_loop, |message| match message {
        ClientMessage::PlaybackSessionClockChanged(clock_changed) => Some(clock_changed.session_id),
        _ => None,
    });
    assert_eq!(session_id, 7);
}

#[test]
fn a_media_stream_plays_to_its_end_with_reports_carrying_seek_request_ids() {
    let _installed_decoders = install_decoders();
    let server = Server::create();
    let (_, controller_peer) = server.connect_controller();
    let (_, mut renderer) = server.connect_renderer(&controller_peer);

    create_playback_session(&renderer, 1);
    renderer.post(messages::CreateMediaStream { stream_id: 2 });
    let wait_for_data_request = |renderer: &mut RendererPeer| {
        renderer.wait_for(&server.event_loop, |message| match message {
            ClientMessage::MediaStreamDataRequested(requested) if requested.stream_id == 2 => Some(requested.offset),
            _ => None,
        })
    };
    // A stream that may idle stops asking for data while nothing waits for it, and asks again once something does.
    renderer.post(messages::SetMediaStreamMayIdle {
        stream_id: 2,
        may_idle: true,
    });
    assert_eq!(wait_for_data_request(&mut renderer), None);
    renderer.post(messages::SetMediaStreamMayIdle {
        stream_id: 2,
        may_idle: false,
    });
    renderer.post(messages::AddMediaStreamSource {
        session_id: 1,
        stream_id: 2,
    });
    assert_eq!(wait_for_data_request(&mut renderer), Some(0));

    let data = read_test_file("Ogg/sine_opus_1005ms.ogg");
    renderer.post(messages::SetMediaStreamExpectedSize {
        stream_id: 2,
        size: data.len() as u64,
    });
    renderer.post(messages::AddMediaStreamChunk {
        stream_id: 2,
        offset: 0,
        data,
    });
    renderer.post(messages::CloseMediaStream { stream_id: 2 });

    let audio_track = renderer.wait_for(&server.event_loop, |message| match message {
        ClientMessage::PlaybackSessionMediaSourceAdded(added) => {
            assert_eq!((added.session_id, added.stream_id), (1, 2));
            assert!(added.video_tracks.is_empty());
            assert_eq!(added.preferred_audio_track.as_ref(), added.audio_tracks.first());
            Some(added.audio_tracks[0].clone())
        }
        ClientMessage::PlaybackSessionMediaStreamSourceFailed(failed) => {
            panic!("The source failed: {}", failed.error.description())
        }
        _ => None,
    });

    renderer.post(messages::SetAudioTrackEnabled {
        session_id: 1,
        seek_request_id: 1,
        track_identifier: audio_track.identifier() as u64,
        enabled: true,
        resume_ended_playback: false,
    });
    renderer.post(messages::StartPlayback {
        session_id: 1,
        seek_request_id: 2,
    });
    renderer.post(messages::Play { session_id: 1 });
    renderer.wait_for(&server.event_loop, |message| match message {
        ClientMessage::PlaybackSessionStateChanged(changed)
            if changed.applied_seek_request_id == 2 && changed.state == PlaybackState::Playing =>
        {
            Some(())
        }
        _ => None,
    });

    renderer.post(messages::Seek {
        session_id: 1,
        seek_request_id: 3,
        timestamp: Duration::from_milliseconds(900),
        mode: SeekMode::Accurate,
    });
    // Every report sent once the seek is applied carries its ID, the first of them being the decision.
    let mut seek_was_decided = false;
    let mut reports_after_the_seek = Vec::new();
    renderer.wait_for(&server.event_loop, |message| match message {
        ClientMessage::PlaybackSessionSeekDecided(decided) => {
            assert_eq!(decided.seek_request_id, 3);
            assert!(reports_after_the_seek.is_empty());
            seek_was_decided = true;
            None
        }
        ClientMessage::PlaybackSessionStateChanged(changed) => {
            if !seek_was_decided {
                assert_eq!(changed.applied_seek_request_id, 2);
                return None;
            }
            assert_eq!(changed.applied_seek_request_id, 3);
            reports_after_the_seek.push(changed.state);
            (changed.state == PlaybackState::Ended).then_some(())
        }
        _ => None,
    });
    assert!(reports_after_the_seek.len() >= 2);
    assert!(reports_after_the_seek.contains(&PlaybackState::Playing));
}

#[test]
fn requests_for_a_track_that_a_session_does_not_have_change_nothing_but_the_applied_seek_request() {
    let _installed_decoders = install_decoders();
    let server = Server::create();
    let (_, controller_peer) = server.connect_controller();
    let (client_id, mut renderer) = server.connect_renderer(&controller_peer);

    create_playback_session(&renderer, 1);
    renderer.post(messages::CreateMediaStream { stream_id: 2 });
    renderer.post(messages::AddMediaStreamSource {
        session_id: 1,
        stream_id: 2,
    });
    let data = read_test_file("Ogg/sine_opus_1005ms.ogg");
    renderer.post(messages::SetMediaStreamExpectedSize {
        stream_id: 2,
        size: data.len() as u64,
    });
    renderer.post(messages::AddMediaStreamChunk {
        stream_id: 2,
        offset: 0,
        data,
    });
    renderer.post(messages::CloseMediaStream { stream_id: 2 });
    let audio_track = renderer.wait_for(&server.event_loop, |message| match message {
        ClientMessage::PlaybackSessionMediaSourceAdded(added) => Some(added.audio_tracks[0].clone()),
        ClientMessage::PlaybackSessionMediaStreamSourceFailed(failed) => {
            panic!("The source failed: {}", failed.error.description())
        }
        _ => None,
    });
    let audio_track_identifier = audio_track.identifier() as u64;
    let unknown_track_identifier = audio_track_identifier + 1000;

    let wait_for_report_of = |renderer: &mut RendererPeer, seek_request_id: u64| {
        renderer.wait_for(&server.event_loop, |message| match message {
            ClientMessage::PlaybackSessionStateChanged(changed)
                if changed.applied_seek_request_id == seek_request_id =>
            {
                Some(changed.state)
            }
            _ => None,
        })
    };

    renderer.post(messages::SetAudioTrackEnabled {
        session_id: 1,
        seek_request_id: 1,
        track_identifier: unknown_track_identifier,
        enabled: true,
        resume_ended_playback: false,
    });
    wait_for_report_of(&mut renderer, 1);
    renderer.post(messages::SetAudioTrackEnabled {
        session_id: 1,
        seek_request_id: 2,
        track_identifier: unknown_track_identifier,
        enabled: false,
        resume_ended_playback: false,
    });
    wait_for_report_of(&mut renderer, 2);
    // The session has no video track at all, so neither the audio track's identifier nor an unknown one finds one.
    for (seek_request_id, track_identifier) in [(3, unknown_track_identifier), (4, audio_track_identifier)] {
        renderer.post(messages::ReserveVideoSink {
            session_id: 1,
            seek_request_id,
            track_identifier,
            handle: VideoSinkHandle::new(u64::MAX - seek_request_id),
            resume_ended_playback: false,
        });
        wait_for_report_of(&mut renderer, seek_request_id);
    }
    let connection = CONNECTIONS.with_borrow(|connections| connections.get(&client_id).cloned());
    let session = connection.unwrap().find_playback_session(1).unwrap();
    assert!(!session.manager().track_is_enabled(&session.manager().audio_tracks()[0]));

    // The session still takes requests for the track that it has.
    renderer.post(messages::SetAudioTrackEnabled {
        session_id: 1,
        seek_request_id: 5,
        track_identifier: audio_track_identifier,
        enabled: true,
        resume_ended_playback: false,
    });
    wait_for_report_of(&mut renderer, 5);
    assert!(session.manager().track_is_enabled(&session.manager().audio_tracks()[0]));
}

#[test]
fn a_video_sink_handle_that_is_reserved_again_is_misbehavior() {
    let _installed_decoders = install_decoders();
    let server = Server::create();
    let (_, controller_peer) = server.connect_controller();
    let (_, mut renderer) = server.connect_renderer(&controller_peer);

    create_playback_session(&renderer, 1);
    renderer.post(messages::CreateMediaStream { stream_id: 2 });
    renderer.post(messages::AddMediaStreamSource {
        session_id: 1,
        stream_id: 2,
    });
    let data = read_test_file("vp9_in_webm.webm");
    renderer.post(messages::SetMediaStreamExpectedSize {
        stream_id: 2,
        size: data.len() as u64,
    });
    renderer.post(messages::AddMediaStreamChunk {
        stream_id: 2,
        offset: 0,
        data,
    });
    renderer.post(messages::CloseMediaStream { stream_id: 2 });
    let video_track = renderer.wait_for(&server.event_loop, |message| match message {
        ClientMessage::PlaybackSessionMediaSourceAdded(added) => Some(added.video_tracks[0].clone()),
        ClientMessage::PlaybackSessionMediaStreamSourceFailed(failed) => {
            panic!("The source failed: {}", failed.error.description())
        }
        _ => None,
    });

    let handle = VideoSinkHandle::new(u64::MAX - 1);
    renderer.post(messages::ReserveVideoSink {
        session_id: 1,
        seek_request_id: 1,
        track_identifier: video_track.identifier() as u64,
        handle,
        resume_ended_playback: false,
    });
    renderer.wait_for(&server.event_loop, |message| match message {
        ClientMessage::PlaybackSessionStateChanged(changed) if changed.applied_seek_request_id == 1 => Some(()),
        _ => None,
    });
    assert!(PlaybackManager::video_sink_handle_is_registered(handle));

    renderer.post(messages::ReserveVideoSink {
        session_id: 1,
        seek_request_id: 2,
        track_identifier: video_track.identifier() as u64,
        handle,
        resume_ended_playback: false,
    });
    renderer.wait_until_closed(&server.event_loop);
    assert_eq!(take_termination_status(), Some(0));
}

#[test]
fn eviction_requested_synchronously_answers_with_the_published_state() {
    let server = Server::create();
    let (_, controller_peer) = server.connect_controller();
    let (_, renderer) = server.connect_renderer(&controller_peer);

    create_playback_session(&renderer, 1);
    renderer.post(messages::CreateSourceBuffer {
        session_id: 1,
        source_buffer_id: 2,
    });
    renderer.post(messages::SetSourceBufferContentType {
        session_id: 1,
        source_buffer_id: 2,
        subtype: Utf8String::from("webm"),
    });

    let response = renderer.request(
        &server.event_loop,
        messages::RunSourceBufferCodedFrameEvictionSynchronously {
            session_id: 1,
            source_buffer_id: 2,
            new_data_size: 1024,
        },
    );
    let state = response.state.expect("The source buffer published no state");
    assert_eq!(state.buffered_bytes, 0);
    assert_eq!(state.evictable_bytes, 0);
    assert!(!state.buffer_full);
    assert_eq!(state.evictable_bytes_position, Duration::zero());

    for (session_id, source_buffer_id) in [(1, 3), (2, 2)] {
        let response = renderer.request(
            &server.event_loop,
            messages::RunSourceBufferCodedFrameEvictionSynchronously {
                session_id,
                source_buffer_id,
                new_data_size: 1024,
            },
        );
        assert!(response.state.is_none());
    }
}

#[test]
fn a_playback_session_beyond_the_limit_fails() {
    let server = Server::create();
    let (_, controller_peer) = server.connect_controller();
    let (client_id, mut renderer) = server.connect_renderer(&controller_peer);

    let refused_session_id = MAXIMUM_PLAYBACK_SESSIONS_PER_CLIENT as u64 + 1;
    for session_id in 1..=refused_session_id {
        create_playback_session(&renderer, session_id);
    }
    let refused = renderer.wait_for(&server.event_loop, |message| match message {
        ClientMessage::PlaybackSessionRefused(refused) => Some(refused.session_id),
        _ => None,
    });
    assert_eq!(refused, refused_session_id);
    let connection = find_connection(client_id).unwrap();
    assert!(connection.find_playback_session(refused_session_id).is_none());

    // A session that goes away makes room for another.
    renderer.post(messages::DestroyPlaybackSession { session_id: 1 });
    create_playback_session(&renderer, refused_session_id + 1);
    let time_limit = TimeLimit::start();
    while connection.find_playback_session(refused_session_id + 1).is_none() {
        assert!(!time_limit.has_passed());
        server.pump();
    }
    assert!(renderer.connection.is_open());
}

#[test]
fn a_source_buffer_beyond_the_limit_is_misbehavior() {
    let server = Server::create();
    let (_, controller_peer) = server.connect_controller();
    let (client_id, mut renderer) = server.connect_renderer(&controller_peer);

    create_playback_session(&renderer, 1);
    let last_source_buffer_id = MAXIMUM_SOURCE_BUFFERS_PER_PLAYBACK_SESSION as u64;
    for source_buffer_id in 1..=last_source_buffer_id {
        renderer.post(messages::CreateSourceBuffer {
            session_id: 1,
            source_buffer_id,
        });
    }

    // A source buffer that goes away makes room for another.
    renderer.post(messages::DestroySourceBuffer {
        session_id: 1,
        source_buffer_id: 1,
    });
    renderer.post(messages::CreateSourceBuffer {
        session_id: 1,
        source_buffer_id: last_source_buffer_id + 1,
    });
    let time_limit = TimeLimit::start();
    let connection = find_connection(client_id).unwrap();
    while connection
        .find_playback_session(1)
        .and_then(|session| session.source_buffer_published_state(last_source_buffer_id + 1))
        .is_none()
    {
        assert!(!time_limit.has_passed());
        server.pump();
    }
    assert!(renderer.connection.is_open());

    renderer.post(messages::CreateSourceBuffer {
        session_id: 1,
        source_buffer_id: last_source_buffer_id + 2,
    });
    renderer.wait_until_closed(&server.event_loop);
}

#[test]
fn a_source_from_a_media_stream_beyond_the_limit_fails() {
    let server = Server::create();
    let (_, controller_peer) = server.connect_controller();
    let (client_id, mut renderer) = server.connect_renderer(&controller_peer);

    let refused_stream_id = MAXIMUM_MEDIA_STREAMS_PER_CLIENT as u64 + 1;
    for stream_id in 1..=refused_stream_id {
        renderer.post(messages::CreateMediaStream { stream_id });
    }
    create_playback_session(&renderer, 1);
    renderer.post(messages::AddMediaStreamSource {
        session_id: 1,
        stream_id: refused_stream_id,
    });
    let failed_stream_id = renderer.wait_for(&server.event_loop, |message| match message {
        ClientMessage::PlaybackSessionMediaStreamSourceFailed(failed) => {
            assert_eq!(failed.session_id, 1);
            Some(failed.stream_id)
        }
        _ => None,
    });
    assert_eq!(failed_stream_id, refused_stream_id);
    let connection = find_connection(client_id).unwrap();
    assert!(connection.find_media_stream(refused_stream_id - 1).is_some());
    assert!(connection.find_media_stream(refused_stream_id).is_none());
    assert!(renderer.connection.is_open());
}

fn shared_buffer_holding(data: &[u8]) -> AnonymousBuffer {
    let buffer = AnonymousBuffer::create(data.len()).unwrap();
    buffer.map_read_write().unwrap().copy_from(0, data).unwrap();
    buffer
}

#[test]
fn audio_data_is_decoded_to_shared_planar_samples() {
    let _installed_decoders = install_decoders();
    let server = Server::create();
    let (_, controller_peer) = server.connect_controller();
    let (_, mut renderer) = server.connect_renderer(&controller_peer);

    renderer.post(messages::DecodeAudioData {
        request_id: 4,
        data: shared_buffer_holding(&read_test_file("WAV/tone_8000_stereo.wav")),
        output_sample_rate: 8000,
    });
    renderer.post(messages::DecodeAudioData {
        request_id: 5,
        data: shared_buffer_holding(b"This is not audio."),
        output_sample_rate: 8000,
    });

    let mut decoded = None;
    let mut failed = None;
    renderer.wait_for(&server.event_loop, |message| {
        match message {
            ClientMessage::AudioDataDecoded(audio_data) => decoded = Some(audio_data),
            ClientMessage::AudioDataDecodeFailed(failure) => failed = Some(failure),
            _ => {}
        }
        (decoded.is_some() && failed.is_some()).then_some(())
    });

    let decoded = decoded.unwrap();
    assert_eq!(decoded.request_id, 4);
    assert_eq!(decoded.sample_rate, 8000);
    assert_eq!(decoded.channel_count, 2);
    assert_eq!(decoded.frame_count, 40000);
    let planar_samples = decoded.planar_samples.map_read_only().unwrap();
    assert_eq!(planar_samples.len(), 2 * 40000 * size_of::<f32>());
    let mut samples = vec![0; planar_samples.len()];
    planar_samples.copy_to(0, &mut samples).unwrap();
    let samples: Vec<f32> = samples
        .as_chunks::<4>()
        .0
        .iter()
        .map(|bytes| f32::from_ne_bytes(*bytes))
        .collect();
    assert!(samples.iter().any(|sample| sample.abs() > 0.1));
    assert!(samples.iter().all(|sample| sample.abs() <= 1.0));

    assert_eq!(failed.unwrap().request_id, 5);

    // A request that can't be answered is misbehavior.
    renderer.post(messages::DecodeAudioData {
        request_id: 6,
        data: shared_buffer_holding(&read_test_file("WAV/tone_8000_stereo.wav")),
        output_sample_rate: 0,
    });
    renderer.wait_until_closed(&server.event_loop);
}

#[test]
fn audio_data_larger_than_any_array_buffer_fails_to_decode() {
    let server = Server::create();
    let (_, controller_peer) = server.connect_controller();
    let (_, mut renderer) = server.connect_renderer(&controller_peer);

    let byte_count = usize::try_from(MAXIMUM_MEDIA_DATA_BYTES + 1).unwrap();
    renderer.post(messages::DecodeAudioData {
        request_id: 7,
        data: AnonymousBuffer::create(byte_count).unwrap(),
        output_sample_rate: 8000,
    });
    let failure = renderer.wait_for(&server.event_loop, |message| match message {
        ClientMessage::AudioDataDecodeFailed(failure) => Some(failure),
        _ => None,
    });
    assert_eq!(failure.request_id, 7);
    assert_eq!(failure.error.category(), DecoderErrorCategory::Memory);
}

#[test]
fn empty_audio_data_fails_to_decode() {
    let server = Server::create();
    let (_, controller_peer) = server.connect_controller();
    let (_, mut renderer) = server.connect_renderer(&controller_peer);

    let Ok(empty) = AnonymousBuffer::create(0) else {
        return;
    };
    renderer.post(messages::DecodeAudioData {
        request_id: 8,
        data: empty,
        output_sample_rate: 8000,
    });
    let failure = renderer.wait_for(&server.event_loop, |message| match message {
        ClientMessage::AudioDataDecodeFailed(failure) => Some(failure),
        _ => None,
    });
    assert_eq!(failure.request_id, 8);
    assert_eq!(failure.error.category(), DecoderErrorCategory::Corrupted);
    assert!(renderer.connection.is_open());
}

#[test]
fn an_empty_media_stream_chunk_is_misbehavior() {
    let server = Server::create();
    let (_, controller_peer) = server.connect_controller();
    let (_, mut renderer) = server.connect_renderer(&controller_peer);

    renderer.post(messages::CreateMediaStream { stream_id: 1 });
    renderer.post(messages::AddMediaStreamChunk {
        stream_id: 1,
        offset: 0,
        data: Vec::new(),
    });
    renderer.wait_until_closed(&server.event_loop);
}

#[test]
fn a_media_stream_chunk_ending_past_the_largest_byte_offset_is_misbehavior() {
    let server = Server::create();
    let (_, controller_peer) = server.connect_controller();
    let (_, mut renderer) = server.connect_renderer(&controller_peer);

    renderer.post(messages::CreateMediaStream { stream_id: 1 });
    renderer.post(messages::AddMediaStreamChunk {
        stream_id: 1,
        offset: u64::MAX - 1,
        data: vec![1, 2],
    });
    renderer.wait_until_closed(&server.event_loop);
}

fn demux_video_frames(
    server: &Server,
    renderer: &mut RendererPeer,
    request_id: u64,
    media: AnonymousBuffer,
) -> client_messages::VideoFramesDemuxed {
    renderer.post(messages::DemuxVideoFrames { request_id, media });
    renderer.wait_for(&server.event_loop, |message| match message {
        ClientMessage::VideoFramesDemuxed(reply) => Some(reply),
        _ => None,
    })
}

#[test]
fn video_frames_are_demuxed_into_shared_memory() {
    let server = Server::create();
    let (_, controller_peer) = server.connect_controller();
    let (_, mut renderer) = server.connect_renderer(&controller_peer);

    let media = read_test_file("vp9_in_webm.webm");
    let reply = demux_video_frames(&server, &mut renderer, 8, shared_buffer_holding(&media));
    assert_eq!(reply.request_id, 8);
    assert_eq!(reply.codec_id, CodecID::VP9);
    assert_eq!(reply.frame_sizes.len(), 25);
    assert_eq!(reply.frame_durations.len(), 25);
    assert_eq!(reply.frame_keyframe_flags.len(), 25);
    assert!(reply.frame_keyframe_flags[0]);

    let stream = crate::tests::streams::load_test_file("vp9_in_webm.webm");
    let demuxer = crate::tests::streams::create_demuxer(&stream);
    let track = demuxer.get_preferred_track_for_type(TrackType::Video).unwrap().unwrap();
    let mut reader = demuxer.create_context_for_track(&track).unwrap();
    let frame_data = reply.frame_data.map_read_only().unwrap();
    let mut offset = 0;
    for index in 0..25 {
        let frame = reader.get_next_sample_for_track().unwrap();
        assert_eq!(reply.frame_sizes[index], frame.data().len() as u64);
        assert_eq!(reply.frame_durations[index], frame.duration());
        assert_eq!(reply.frame_keyframe_flags[index], frame.is_keyframe());
        let mut data = vec![0; frame.data().len()];
        frame_data.copy_to(offset, &mut data).unwrap();
        assert_eq!(data, frame.data());
        offset += data.len();
    }
}

#[test]
fn media_without_a_readable_video_track_is_demuxed_to_no_frames() {
    let server = Server::create();
    let (_, controller_peer) = server.connect_controller();
    let (_, mut renderer) = server.connect_renderer(&controller_peer);

    let too_large = AnonymousBuffer::create(usize::try_from(MAXIMUM_MEDIA_DATA_BYTES + 1).unwrap()).unwrap();
    let mut truncated = read_test_file("vp9_in_webm.webm");
    truncated.truncate(truncated.len() / 2);
    let mut unreadable = vec![
        shared_buffer_holding(b"This is not media."),
        shared_buffer_holding(&read_test_file("WAV/tone_8000_stereo.wav")),
        shared_buffer_holding(&truncated),
        too_large,
    ];
    if let Ok(empty) = AnonymousBuffer::create(0) {
        unreadable.push(empty);
    }
    for (request_id, media) in (20..).zip(unreadable) {
        let reply = demux_video_frames(&server, &mut renderer, request_id, media);
        assert_eq!(reply.request_id, request_id);
        assert!(reply.frame_sizes.is_empty());
        assert!(reply.frame_durations.is_empty());
        assert!(reply.frame_keyframe_flags.is_empty());
        assert!(reply.frame_data.shared_memory.is_none());
    }
    assert!(renderer.connection.is_open());
}

#[test]
fn a_video_frame_demux_request_without_media_is_misbehavior() {
    let server = Server::create();
    let (_, controller_peer) = server.connect_controller();
    let (_, mut renderer) = server.connect_renderer(&controller_peer);

    renderer.post(messages::DemuxVideoFrames {
        request_id: 9,
        media: AnonymousBuffer::empty(),
    });
    renderer.wait_until_closed(&server.event_loop);
}

// An iterator that claims more values than any vector can hold.
struct ClaimsTooManyValues;

impl Iterator for ClaimsTooManyValues {
    type Item = u64;

    fn next(&mut self) -> Option<u64> {
        None
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        (usize::MAX, Some(usize::MAX))
    }
}

impl ExactSizeIterator for ClaimsTooManyValues {}

#[test]
fn demuxed_frame_values_that_memory_cannot_hold_fail_to_collect() {
    let error = try_collect(ClaimsTooManyValues).unwrap_err();
    assert_eq!(error.category(), DecoderErrorCategory::Memory);
}

#[test]
fn requests_beyond_the_thread_pool_work_limit_fail() {
    let server = Server::create();
    let (_, controller_peer) = server.connect_controller();
    let (client_id, mut renderer) = server.connect_renderer(&controller_peer);

    // Work that waits for the sender to go away fills the renderer's share of the pool.
    let (release_sender, release_receiver) = std::sync::mpsc::channel::<()>();
    let release_receiver = Arc::new(std::sync::Mutex::new(release_receiver));
    let connection = find_connection(client_id).unwrap();
    for _ in 0..MAXIMUM_THREAD_POOL_WORK_PER_CLIENT {
        let release_receiver = release_receiver.clone();
        assert!(connection.thread_pool_work_limit.submit(Box::new(move || {
            let _ = release_receiver.lock().unwrap().recv();
        })));
    }
    drop(connection);

    renderer.post(messages::DecodeAudioData {
        request_id: 10,
        data: shared_buffer_holding(&read_test_file("WAV/tone_8000_stereo.wav")),
        output_sample_rate: 8000,
    });
    let failure = renderer.wait_for(&server.event_loop, |message| match message {
        ClientMessage::AudioDataDecodeFailed(failure) => Some(failure),
        _ => None,
    });
    assert_eq!(failure.request_id, 10);

    let media = read_test_file("vp9_in_webm.webm");
    let reply = demux_video_frames(&server, &mut renderer, 11, shared_buffer_holding(&media));
    assert_eq!(reply.request_id, 11);
    assert_eq!(reply.codec_id, CodecID::Unknown);
    assert!(reply.frame_sizes.is_empty());
    assert!(reply.frame_data.shared_memory.is_none());

    drop(release_sender);
    let time_limit = TimeLimit::start();
    let mut request_id = 12;
    loop {
        let reply = demux_video_frames(&server, &mut renderer, request_id, shared_buffer_holding(&media));
        assert_eq!(reply.request_id, request_id);
        if reply.frame_sizes.len() == 25 {
            break;
        }
        assert!(!time_limit.has_passed(), "The pool's work never finished");
        request_id += 1;
    }
    assert!(renderer.connection.is_open());
}

#[test]
fn capabilities_and_media_support_are_reported_by_request_id() {
    let _installed_decoders = install_decoders();
    let server = Server::create();
    let (_, controller_peer) = server.connect_controller();
    let (_, mut renderer) = server.connect_renderer(&controller_peer);

    renderer.post(messages::RequestDecoderCapabilities {
        request_id: 1,
        codecs_parameter: Utf8String::from("opus, flac"),
    });
    renderer.post(messages::RequestDecoderCapabilities {
        request_id: 2,
        codecs_parameter: Utf8String::from("opus,unknown"),
    });
    renderer.post(messages::RequestFileMediaSupport {
        request_id: 3,
        r#type: Utf8String::from("audio"),
        subtype: Utf8String::from("ogg"),
        codecs_parameter: Some(Utf8String::from("opus")),
    });
    renderer.post(messages::RequestFileMediaSupport {
        request_id: 4,
        r#type: Utf8String::from("audio"),
        subtype: Utf8String::from("x-unknown"),
        codecs_parameter: None,
    });

    let mut capabilities = HashMap::new();
    let mut support = HashMap::new();
    renderer.wait_for(&server.event_loop, |message| {
        match message {
            ClientMessage::DecoderCapabilitiesReported(reported) => {
                capabilities.insert(reported.request_id, reported.capabilities);
            }
            ClientMessage::FileMediaSupportReported(reported) => {
                support.insert(reported.request_id, reported.info.support);
            }
            _ => {}
        }
        (capabilities.len() == 2 && support.len() == 2).then_some(())
    });
    assert!(capabilities[&1].is_some());
    assert!(capabilities[&2].is_none());
    assert_eq!(support[&3], MediaSupport::Probably);
    assert_eq!(support[&4], MediaSupport::NotSupported);
}

#[test]
fn audio_server_transports_are_answered_by_request_id() {
    let server = Server::create();
    let (controller, mut controller_peer) = server.connect_controller();

    let answers: Arc<std::sync::Mutex<Vec<(u64, bool)>>> = Arc::default();
    for request in [1, 2] {
        let answers = answers.clone();
        controller.request_audio_server_transport(Box::new(move |handle| {
            answers.lock().unwrap().push((request, handle.is_ok()));
        }));
    }
    let mut requests = 0;
    controller_peer.wait_for(&server.event_loop, |message| {
        if let ControlClientMessage::RequestAudioServerConnection(_) = message {
            requests += 1;
        }
        (requests == 2).then_some(())
    });
    assert_eq!(requests, 2);

    let (_audio_server_end, handle) = Transport::create_paired().unwrap();
    controller_peer.reply(
        2,
        broker::RequestAudioServerConnectionResponse {
            handle: Some(TransportHandle(handle)),
        },
    );
    controller_peer.reply(1, broker::RequestAudioServerConnectionResponse { handle: None });
    let time_limit = TimeLimit::start();
    while answers.lock().unwrap().len() < 2 {
        assert!(!time_limit.has_passed());
        server.pump();
    }
    assert_eq!(*answers.lock().unwrap(), [(2, true), (1, false)]);

    // Each request is answered once.
    controller_peer.reply(1, broker::RequestAudioServerConnectionResponse { handle: None });
    controller_peer.wait_until_closed(&server.event_loop);
    assert_eq!(take_termination_status(), Some(0));
}

#[test]
fn video_decoder_server_transports_are_answered_by_request_id() {
    let server = Server::create();
    let (controller, mut controller_peer) = server.connect_controller();

    let answers: Arc<std::sync::Mutex<Vec<(u64, bool)>>> = Arc::default();
    for request in [1, 2] {
        let answers = answers.clone();
        controller.request_video_decoder_server_transport(Box::new(move |transport| {
            answers.lock().unwrap().push((request, transport.is_ok()));
        }));
    }
    controller.report_unresponsive_video_decoder_server();
    let mut requests = 0;
    controller_peer.wait_for(&server.event_loop, |message| {
        match message {
            ControlClientMessage::RequestVideoDecoderServerConnection(_) => requests += 1,
            ControlClientMessage::VideoDecoderServerUnresponsive(_) => return Some(()),
            _ => {}
        }
        None
    });
    assert_eq!(requests, 2);

    controller_peer.reply(1, broker::RequestVideoDecoderServerConnectionResponse { handle: None });
    let (_video_decoder_server_end, handle) = Transport::create_paired().unwrap();
    controller_peer.reply(
        2,
        broker::RequestVideoDecoderServerConnectionResponse {
            handle: Some(TransportHandle(handle)),
        },
    );
    let time_limit = TimeLimit::start();
    while answers.lock().unwrap().len() < 2 {
        assert!(!time_limit.has_passed());
        server.pump();
    }
    assert_eq!(*answers.lock().unwrap(), [(1, false), (2, true)]);

    controller_peer.reply(3, broker::RequestVideoDecoderServerConnectionResponse { handle: None });
    controller_peer.wait_until_closed(&server.event_loop);
}

#[test]
fn video_decoder_server_transport_requests_are_answered_when_the_controller_goes_away() {
    let server = Server::create();
    let (controller, controller_peer) = server.connect_controller();

    let answers: Arc<std::sync::Mutex<Vec<bool>>> = Arc::default();
    {
        let answers = answers.clone();
        controller.request_video_decoder_server_transport(Box::new(move |transport| {
            answers.lock().unwrap().push(transport.is_ok());
        }));
    }
    drop(controller_peer);
    let time_limit = TimeLimit::start();
    while answers.lock().unwrap().is_empty() {
        assert!(!time_limit.has_passed());
        server.pump();
    }
    assert_eq!(*answers.lock().unwrap(), [false]);
    assert_eq!(take_termination_status(), Some(0));
}

#[test]
fn a_renderer_that_goes_away_takes_its_sessions_with_it() {
    let server = Server::create();
    let (controller, controller_peer) = server.connect_controller();
    let (first_renderer_id, first_renderer) = server.connect_renderer(&controller_peer);
    let (second_renderer_id, second_renderer) = server.connect_renderer(&controller_peer);

    create_playback_session(&first_renderer, 1);
    first_renderer.post(messages::CreateMediaStream { stream_id: 1 });
    first_renderer.post(messages::CreateSourceBuffer {
        session_id: 1,
        source_buffer_id: 1,
    });
    let first_connection = find_connection(first_renderer_id).unwrap();
    let time_limit = TimeLimit::start();
    while first_connection.find_playback_session(1).is_none() || first_connection.find_media_stream(1).is_none() {
        assert!(!time_limit.has_passed());
        server.pump();
    }
    let session = Rc::downgrade(&first_connection.find_playback_session(1).unwrap());
    let first_connection = {
        let first_connection = first_connection;
        Rc::downgrade(&first_connection)
    };

    drop(first_renderer);
    let time_limit = TimeLimit::start();
    while first_connection.upgrade().is_some() || session.upgrade().is_some() {
        assert!(
            !time_limit.has_passed(),
            "The renderer's connection and session were kept"
        );
        server.pump();
    }
    assert!(find_connection(first_renderer_id).is_none());
    // A renderer can be connected while the previous one is going away, and the server must stay up for it.
    assert_eq!(take_termination_status(), None);

    drop(second_renderer);
    let time_limit = TimeLimit::start();
    while find_connection(second_renderer_id).is_some() {
        assert!(!time_limit.has_passed());
        server.pump();
    }
    assert_eq!(take_termination_status(), Some(0));

    drop(controller);
    controller_peer.connection.close();
    let time_limit = TimeLimit::start();
    while CONTROLLER.with_borrow(Option::is_some) {
        assert!(!time_limit.has_passed());
        server.pump();
    }
    assert_eq!(take_termination_status(), Some(0));
}
