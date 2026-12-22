/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use libcore_rust::test_support::{ManuallyPumpedEventLoop, TEST_TIME_LIMIT};
use libipc_rust::{DispatchStatus, Encoder, MessageHeader, RequestError};

const CREATION_FAILED: &str = "Audio server could not open an output device";
const CONNECTION_DIED: &str = "Audio server connection died before the stream was created";

// A client connection whose other end the test speaks through, as the server would.
struct ScriptedServer {
    client: Arc<ClientConnection>,
    server: Arc<Transport>,
    event_loop: Arc<ManuallyPumpedEventLoop>,
    session: Arc<OutputSession>,
    // What the creation of each stream ended with, in order.
    creation_outcomes: Arc<Mutex<Vec<(u64, String)>>>,
}

impl ScriptedServer {
    fn create() -> Self {
        let event_loop = ManuallyPumpedEventLoop::create();
        let (server, client_handle) = Transport::create_paired().unwrap();
        let client =
            ClientConnection::construct_on(Transport::from_handle(client_handle).unwrap(), event_loop.handle());
        Self {
            client,
            server: Arc::new(server),
            session: OutputSession::create(event_loop.handle(), PlaybackGroupId::new(1)),
            event_loop,
            creation_outcomes: Arc::new(Mutex::new(Vec::new())),
        }
    }

    // Asks for a stream, whose ID is returned. The hook runs once the creation has ended, in the handler of the
    // message that ended it.
    fn create_stream(&self, once_ended: impl FnOnce() + Send + 'static) -> u64 {
        let stream_id = self.client.control.lock().unwrap().next_stream_id;
        let creation_outcomes = self.creation_outcomes.clone();
        self.client.create_stream(
            OutputState::Suspended,
            100,
            self.session.clone(),
            Box::new(|_, _| 0),
            Box::new(move |stream| {
                let outcome = match stream {
                    Ok(_) => "created".to_string(),
                    Err(error) => error.to_string(),
                };
                creation_outcomes.lock().unwrap().push((stream_id, outcome));
                once_ended();
            }),
        );
        stream_id
    }

    fn creation_outcomes(&self) -> Vec<(u64, String)> {
        self.creation_outcomes.lock().unwrap().clone()
    }
}

fn send<Message: EndpointMessage<Endpoint = audio_server::Endpoint>>(
    server: &Transport,
    request_id: u64,
    message: Message,
) {
    let (mut bytes, attachments) = message.encode_message().unwrap();
    libipc_rust::wire::set_request_id(&mut bytes, request_id);
    server.post_message(bytes, attachments).unwrap();
}

// Waits until everything that the server sent before it went away has arrived, and the client was told of it.
fn wait_until_the_server_is_seen_gone(client: &ClientConnection) {
    assert!(matches!(
        client
            .connection
            .wait_for_message::<client_messages::DevicesChanged>(None),
        Err(RequestError::Disconnected)
    ));
}

#[test]
fn what_arrives_while_a_handler_reenters_the_control_loop_is_handled_afterwards_in_order() {
    let scripted = ScriptedServer::create();
    let first_stream = scripted.create_stream({
        let server = scripted.server.clone();
        let client = Arc::downgrade(&scripted.client);
        let event_loop = scripted.event_loop.clone();
        move || {
            // The server sends more and goes away, all of which arrives while this handler runs the control loop.
            send(
                &server,
                2,
                messages::CreateStreamResponse {
                    sample_specification: None,
                    device_latency_ms: 0,
                },
            );
            server.close();
            wait_until_the_server_is_seen_gone(&client.upgrade().unwrap());
            assert!(event_loop.pump() > 0);
        }
    });
    let second_stream = scripted.create_stream(|| {});
    assert_eq!((first_stream, second_stream), (1, 2));

    send(
        &scripted.server,
        first_stream,
        messages::CreateStreamResponse {
            sample_specification: None,
            device_latency_ms: 0,
        },
    );
    assert!(
        scripted
            .event_loop
            .pump_until(|| scripted.client.is_dead(), TEST_TIME_LIMIT)
    );
    assert_eq!(
        scripted.creation_outcomes(),
        [
            (first_stream, CREATION_FAILED.to_string()),
            (second_stream, CREATION_FAILED.to_string())
        ]
    );
    let mut handler = scripted.client.clone();
    assert_eq!(
        scripted.client.dispatcher.dispatch_arrived(&mut handler),
        DispatchStatus::Closed
    );
    scripted.event_loop.pump();
    assert_eq!(scripted.creation_outcomes().len(), 2);
}

#[test]
fn a_message_that_the_client_cannot_take_ends_the_connection() {
    let header = MessageHeader::of::<client_messages::StreamLost>();
    let encoded_header = |header: MessageHeader| {
        let mut encoder = Encoder::new();
        encoder.encode(&header).unwrap();
        encoder.finish().0
    };
    let unknown_message = encoded_header(MessageHeader {
        message_id: 100_000,
        ..header
    });
    let truncated_message = encoded_header(header);
    let unknown_endpoint = encoded_header(MessageHeader {
        endpoint_magic: u32::MAX,
        ..header
    });
    for bytes in [vec![0], unknown_message, truncated_message, unknown_endpoint] {
        let scripted = ScriptedServer::create();
        let first_stream = scripted.create_stream(|| {});
        let second_stream = scripted.create_stream(|| {});
        send(
            &scripted.server,
            first_stream,
            messages::CreateStreamResponse {
                sample_specification: None,
                device_latency_ms: 0,
            },
        );
        scripted.server.post_message(bytes, Vec::new()).unwrap();
        send(
            &scripted.server,
            second_stream,
            messages::CreateStreamResponse {
                sample_specification: None,
                device_latency_ms: 0,
            },
        );
        assert!(
            scripted
                .event_loop
                .pump_until(|| scripted.client.is_dead(), TEST_TIME_LIMIT)
        );
        assert_eq!(
            scripted.creation_outcomes(),
            [
                (first_stream, CREATION_FAILED.to_string()),
                (second_stream, CONNECTION_DIED.to_string())
            ]
        );
        assert!(!scripted.client.connection.is_open());
    }
}

#[test]
fn a_reply_for_another_stream_operation_ends_the_connection_and_completes_the_request() {
    let scripted = ScriptedServer::create();
    let completed = Arc::new(Mutex::new(false));
    scripted.client.send_request(
        1,
        StreamRequest::Resume,
        Box::new({
            let completed = completed.clone();
            move |_| *completed.lock().unwrap() = true
        }),
    );
    send(&scripted.server, 1, messages::DrainStreamResponse);
    assert!(
        scripted
            .event_loop
            .pump_until(|| scripted.client.is_dead(), TEST_TIME_LIMIT)
    );
    assert!(*completed.lock().unwrap());
    assert!(!scripted.client.connection.is_open());
}
