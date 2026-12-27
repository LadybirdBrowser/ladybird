/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! How much of what a client and a server send each other over a WebSocket RequestServer holds.

use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use libipc_rust::wire::ByteString;
use libwebsocket_rust::{FRAGMENT_OVERHEAD, MAXIMUM_UNWRITTEN_MESSAGE_SIZE, ReadyState};

use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;
use tokio::sync::oneshot;

use super::certificate_exceptions::{SELF_SIGNED_A_CERTIFICATE, SELF_SIGNED_A_KEY, run_test_trusting};
use super::harness::{
    ANSWER_TO_FIRST_MESSAGE, ReadsMessages, TIMEOUT, TestClient, TestService, accept_websocket, default_options,
    network_isolation_key, run_test, start_websocket_server, start_websocket_server_with_frames, websocket_connect,
    websocket_finish, websocket_handshake_response,
};
use super::tls_server::{ApplicationProtocol, TlsServer};
use crate::ipc_types::{
    RequestServer_SiteBinding, request_client, request_server, request_server_control, request_server_control_client,
};
use crate::server::{MAXIMUM_CLOSE_REASON_SIZE, MAXIMUM_FINISHING_WEBSOCKET_SIZE_PER_SITE};
use crate::websocket::{MAXIMUM_UNTAKEN_SIZE, PART_OVERHEAD};

const LARGEST_FRAGMENT: usize = (MAXIMUM_UNWRITTEN_MESSAGE_SIZE - FRAGMENT_OVERHEAD) as usize;
/// What the opening handshake counts for is more than nothing, and less than this.
const HANDSHAKE_ALLOWANCE: usize = 8192;
const LARGEST_THAT_FINISHES: usize =
    (MAXIMUM_FINISHING_WEBSOCKET_SIZE_PER_SITE - FRAGMENT_OVERHEAD) as usize - HANDSHAKE_ALLOWANCE;
const TOO_LARGE_TO_FINISH: usize = LARGEST_THAT_FINISHES + HANDSHAKE_ALLOWANCE;

async fn connect(service: &mut TestService, reads_messages: ReadsMessages) -> TestClient {
    let (url, _) = start_websocket_server("hello", reads_messages).await;
    connect_to(service, &url, None).await
}

async fn connect_to(service: &mut TestService, url: &str, sites: Option<(&str, &str)>) -> TestClient {
    let mut client = service.connect_client(RequestServer_SiteBinding::Unrestricted).await;
    connect_websocket(service, &mut client, url, sites).await;
    client
}

async fn connect_websocket(service: &mut TestService, client: &mut TestClient, url: &str, sites: Option<(&str, &str)>) {
    client.post(request_server::messages::WebsocketConnect {
        network_isolation_key: sites
            .map(|(top_level_site, frame_site)| network_isolation_key(top_level_site, Some(frame_site))),
        ..websocket_connect(1, url)
    });

    let retrieve = service
        .wait_for(|message| match message {
            request_server_control_client::Message::RetrieveHttpCookie(retrieve) => Some(retrieve),
            _ => None,
        })
        .await;
    service.post(request_server_control::messages::RetrievedHttpCookie {
        client_id: retrieve.client_id,
        request_id: retrieve.request_id,
        request_type: retrieve.request_type,
        cookie_request_id: retrieve.cookie_request_id,
        cookie: "".into(),
        authorization: None,
        authentication_entry_id: None,
    });
    client
        .wait_for(|message| matches!(message, request_client::Message::WebsocketConnected(_)).then_some(()))
        .await;
}

fn fragment(size: usize) -> request_server::messages::WebsocketSend {
    request_server::messages::WebsocketSend {
        websocket_id: 1,
        is_text: false,
        data: vec![0; size],
        is_final_fragment: false,
    }
}

#[test]
fn a_client_that_waits_for_its_fragments_to_be_written_sends_as_much_as_it_wants() {
    run_test(default_options(), async |mut service| {
        let mut client = connect(&mut service, ReadsMessages::Yes).await;
        for size in [LARGEST_FRAGMENT, 0, LARGEST_FRAGMENT, 1] {
            client.post(fragment(size));
            let mut unwritten_bytes = size as u64;
            loop {
                let (byte_count, fragment_count) = client
                    .wait_for(|message| match message {
                        request_client::Message::WebsocketTransmitted(transmitted) => {
                            Some((transmitted.message_byte_count, transmitted.fragment_count))
                        }
                        _ => None,
                    })
                    .await;
                unwritten_bytes -= byte_count;
                assert_eq!(fragment_count, u64::from(unwritten_bytes == 0));
                if fragment_count == 1 {
                    break;
                }
            }
        }
    });
}

#[test]
fn a_client_that_sends_too_large_a_fragment_is_disconnected() {
    run_test(default_options(), async |mut service| {
        let mut client = connect(&mut service, ReadsMessages::Yes).await;
        client.post(fragment(LARGEST_FRAGMENT + 1));
        client.wait_until_closed().await;
    });
}

#[test]
fn a_client_that_does_not_wait_for_a_server_that_does_not_read_is_disconnected() {
    run_test(default_options(), async |mut service| {
        let mut client = connect(&mut service, ReadsMessages::No).await;
        // More than the system buffers for a connection.
        for _ in 0..256 {
            client.post(fragment(LARGEST_FRAGMENT / 2));
        }
        client.wait_until_closed().await;
    });
}

#[test]
fn what_a_client_sent_is_written_after_it_is_gone() {
    for has_closed in [true, false] {
        run_test(default_options(), async |mut service| {
            // The larger one is more than the system buffers for a connection.
            let message_size = if has_closed { 8 * 1024 * 1024 } else { LARGEST_FRAGMENT };

            let listener = TcpListener::bind(("127.0.0.1", 0)).await.expect("a local port");
            let url = format!("ws://{}/", listener.local_addr().expect("the address of the listener"));
            let (client_is_gone, wait_for_client_to_go) = oneshot::channel();
            let server = tokio::task::spawn_local(async move {
                let (mut socket, _) = listener.accept().await.expect("a connection");
                accept_websocket(&mut socket, &[]).await.expect("a handshake");
                wait_for_client_to_go.await.expect("the client goes");
                // The header of a masked frame with a 64-bit length, and its data.
                let mut message = vec![0; 14 + message_size];
                socket.read_exact(&mut message).await.expect("the whole message");
                assert_eq!(message[..2], [0x82, 0xff]);
                assert_eq!(message[2..10], (message_size as u64).to_be_bytes());
                // Masking turns the zeros of the message into copies of the key.
                let (key, data) = message[10..].split_at(4);
                assert!(data.chunks(4).all(|chunk| *chunk == key[..chunk.len()]));
                // The rest ends with the connection if there is no Close frame. The answer to one is not needed here.
                let mut close_frame = [0; 8];
                match socket.read_exact(&mut close_frame).await {
                    Ok(_) => {
                        assert_eq!(close_frame[..2], [0x88, 0x82]);
                        Some(u16::from_be_bytes([
                            close_frame[6] ^ close_frame[2],
                            close_frame[7] ^ close_frame[3],
                        ]))
                    }
                    Err(_) => None,
                }
            });

            let mut client = connect_to(&mut service, &url, None).await;
            if has_closed {
                assert!(client.finish_websocket(1, &[message_size]).await);
            } else {
                client.post(request_server::messages::WebsocketSend {
                    is_final_fragment: true,
                    ..fragment(message_size)
                });
                // There's no room for this, so it's dropped along with its Close.
                assert!(!client.finish_websocket(1, &[TOO_LARGE_TO_FINISH]).await);
            }
            drop(client);
            service
                .wait_for(|message| {
                    matches!(message, request_server_control_client::Message::ClientDisconnected(_)).then_some(())
                })
                .await;
            client_is_gone.send(()).expect("the server waits");
            let close_code = server.await.expect("the server gets the message");
            assert_eq!(close_code, has_closed.then_some(1001));
        });
    }
}

#[test]
fn what_waits_for_a_secure_connection_is_written_after_the_client_is_gone() {
    run_test_trusting(SELF_SIGNED_A_CERTIFICATE, async |mut service| {
        // More than the system buffers for a connection.
        const FRAGMENT_SIZE: usize = 8 * 1024 * 1024;
        const FRAGMENT_COUNT: usize = 3;
        const FRAME_SIZE: usize = 14 + FRAGMENT_SIZE;
        // With a Close frame that has a code.
        const TOTAL_SIZE: usize = FRAGMENT_COUNT * FRAME_SIZE + 8;

        let (tell_server, wait_for_client) = std::sync::mpsc::channel();
        let (send_received_size, received_size) = oneshot::channel();
        let send_received_size = Mutex::new(Some(send_received_size));
        let server = TlsServer::start(
            SELF_SIGNED_A_CERTIFICATE,
            SELF_SIGNED_A_KEY,
            ApplicationProtocol::Unnegotiated,
            move |stream| {
                let head = stream.read_request_head().expect("an opening handshake");
                stream.write_all(&websocket_handshake_response(&head, b"\x81\x05hello"));
                wait_for_client.recv_timeout(TIMEOUT).expect("the client sends");
                let mut buffer = vec![0; 16 * 1024];
                let mut size = 0;
                let mut has_client = true;
                while size < TOTAL_SIZE {
                    // The first frame is written in full, and the writing of the others blocks.
                    if has_client && size >= FRAME_SIZE {
                        wait_for_client.recv_timeout(TIMEOUT).expect("the client goes");
                        has_client = false;
                    }
                    let Some(count) = stream.read(&mut buffer) else {
                        break;
                    };
                    size += count;
                }
                if let Some(send_received_size) = send_received_size.lock().unwrap().take() {
                    let _ = send_received_size.send(size);
                }
            },
        );

        let mut client = connect_to(&mut service, &format!("wss://127.0.0.1:{}/", server.port()), None).await;
        assert!(client.finish_websocket(1, &[FRAGMENT_SIZE; FRAGMENT_COUNT]).await);
        tell_server.send(()).expect("the server waits");
        client
            .wait_for(|message| match message {
                request_client::Message::WebsocketTransmitted(transmitted) if transmitted.fragment_count > 0 => {
                    Some(())
                }
                _ => None,
            })
            .await;
        drop(client);
        service
            .wait_for(|message| {
                matches!(message, request_server_control_client::Message::ClientDisconnected(_)).then_some(())
            })
            .await;
        tell_server.send(()).expect("the server waits");
        let received_size = received_size.await.expect("the server reads");
        assert_eq!(received_size, TOTAL_SIZE);
    });
}

#[test]
fn what_a_gone_client_did_not_take_does_not_keep_its_messages_from_being_written() {
    run_test(default_options(), async |mut service| {
        const INCOMING_SIZE: usize = 32 * MAXIMUM_UNTAKEN_SIZE as usize;
        // More than the system buffers for a connection.
        const FRAGMENT_SIZE: usize = 8 * 1024 * 1024;

        let listener = TcpListener::bind(("127.0.0.1", 0)).await.expect("a local port");
        let url = format!("ws://{}/", listener.local_addr().expect("the address of the listener"));
        let server = tokio::task::spawn_local(async move {
            let (mut socket, _) = listener.accept().await.expect("a connection");
            let mut frame = vec![0x82, 127];
            frame.extend_from_slice(&(INCOMING_SIZE as u64).to_be_bytes());
            frame.resize(frame.len() + INCOMING_SIZE, 0);
            // This only returns once RequestServer has read most of it.
            accept_websocket(&mut socket, &frame).await.expect("a handshake");
            // The rest ends with the connection, so only the first fragment is sure to arrive.
            let mut first_frame = vec![0; 14 + FRAGMENT_SIZE];
            socket.read_exact(&mut first_frame).await.expect("the whole frame");
        });

        let mut client = connect_to(&mut service, &url, None).await;
        receive_until_full(&mut client).await;
        assert!(client.finish_websocket(1, &[FRAGMENT_SIZE; 2]).await);
        drop(client);
        server.await.expect("the server gets the first fragment");
    });
}

#[test]
fn a_client_that_finishes_sends_the_rest_without_waiting() {
    run_test(default_options(), async |mut service| {
        let mut client = connect(&mut service, ReadsMessages::Yes).await;
        client.post(fragment(LARGEST_FRAGMENT));
        client.post(websocket_finish(1, &[LARGEST_FRAGMENT; 8]));
        let mut unwritten_bytes = 9 * LARGEST_FRAGMENT as u64;
        while unwritten_bytes > 0 {
            unwritten_bytes -= client
                .wait_for(|message| match message {
                    request_client::Message::WebsocketTransmitted(transmitted) => Some(transmitted.message_byte_count),
                    _ => None,
                })
                .await;
        }
    });
}

#[test]
fn a_client_that_closes_with_too_long_a_reason_is_disconnected() {
    for finishes in [false, true] {
        for reason_size in [MAXIMUM_CLOSE_REASON_SIZE, MAXIMUM_CLOSE_REASON_SIZE + 1] {
            run_test(default_options(), async move |mut service| {
                let mut client = connect(&mut service, ReadsMessages::No).await;
                let reason = ByteString(vec![b'a'; reason_size]);
                if finishes {
                    client.post(request_server::messages::WebsocketFinish {
                        reason,
                        ..websocket_finish(1, &[1])
                    });
                } else {
                    client.post(request_server::messages::WebsocketClose {
                        websocket_id: 1,
                        code: 1000,
                        reason,
                    });
                }
                if reason_size > MAXIMUM_CLOSE_REASON_SIZE {
                    client.wait_until_closed().await;
                    return;
                }
                client
                    .wait_for(|message| {
                        matches!(message, request_client::Message::WebsocketReadyStateChanged(change)
                            if change.ready_state == ReadyState::Closing as u32)
                        .then_some(())
                    })
                    .await;
            });
        }
    }
}

#[test]
fn a_site_that_finishes_a_lot_leaves_room_for_the_others() {
    run_test(default_options(), async |mut service| {
        let (url, _) = start_websocket_server("hello", ReadsMessages::No).await;
        let site = "https://a.example";
        let mut client = connect_to(&mut service, &url, Some((site, site))).await;
        assert!(!client.finish_websocket(1, &[TOO_LARGE_TO_FINISH]).await);
        assert!(client.finish_websocket(1, &[LARGEST_THAT_FINISHES]).await);

        let mut clients = vec![client];
        for (top_level_site, frame_site, size, has_room) in [
            (site, site, 0, false),
            (site, "https://frame.example", LARGEST_THAT_FINISHES, true),
            (site, "https://other-frame.example", 0, false),
            ("https://b.example", site, 0, true),
        ] {
            let mut client = connect_to(&mut service, &url, Some((top_level_site, frame_site))).await;
            assert_eq!(
                client.finish_websocket(1, &[size]).await,
                has_room,
                "{frame_site} in {top_level_site}"
            );
            clients.push(client);
        }
    });
}

#[test]
fn what_a_client_finishes_without_an_isolation_key_counts_for_its_site() {
    run_test(default_options(), async |mut service| {
        let (url, _) = start_websocket_server("hello", ReadsMessages::No).await;
        let site = "https://a.example";
        let frame_site = "https://frame.example";
        let mut clients = Vec::new();
        for (sites, size, has_room) in [
            (Some((site, site)), LARGEST_THAT_FINISHES, true),
            (Some((site, frame_site)), LARGEST_THAT_FINISHES, true),
            (None, 0, false),
        ] {
            let mut client = service.connect_client(RequestServer_SiteBinding::Bound).await;
            for frame_site in [site, frame_site] {
                service
                    .bind_client_to_site(client.id, site, Some(frame_site), true, true)
                    .await;
            }
            connect_websocket(&mut service, &mut client, &url, sites).await;
            assert_eq!(client.finish_websocket(1, &[size]).await, has_room);
            clients.push(client);
        }
    });
}

#[test]
fn giving_up_on_a_websocket_does_not_close_it_cleanly() {
    run_test(default_options(), async |mut service| {
        let mut client = connect(&mut service, ReadsMessages::No).await;
        client.post(request_server::messages::WebsocketGiveUp { websocket_id: 1 });
        let closed = client
            .wait_for(|message| match message {
                request_client::Message::WebsocketClosed(closed) => Some(closed),
                _ => None,
            })
            .await;
        assert_eq!(closed.code, 1006);
        assert!(!closed.clean);
    });
}

const LARGE_MESSAGE_SIZE: usize = 64 * 1024 * 1024;

fn large_message() -> Vec<u8> {
    large_frame(0x82)
}

fn large_frame(first_byte: u8) -> Vec<u8> {
    let mut frame = vec![first_byte, 127];
    frame.extend_from_slice(&(LARGE_MESSAGE_SIZE as u64).to_be_bytes());
    frame.resize(frame.len() + LARGE_MESSAGE_SIZE, 0);
    frame
}

async fn next_part(client: &mut TestClient) -> request_client::messages::WebsocketReceived {
    client
        .wait_for(|message| match message {
            request_client::Message::WebsocketReceived(part) => Some(part),
            _ => None,
        })
        .await
}

/// Receives message parts without reporting any as taken, until no more of them arrive. Returns how many there were,
/// and the size of their data.
async fn receive_until_full(client: &mut TestClient) -> (u64, u64) {
    let (mut byte_count, mut part_count) = (0, 0);
    while byte_count + part_count * PART_OVERHEAD < MAXIMUM_UNTAKEN_SIZE {
        byte_count += next_part(client).await.data.len() as u64;
        part_count += 1;
    }
    let next = tokio::time::timeout(Duration::from_millis(200), next_part(client)).await;
    assert!(next.is_err());
    (byte_count, part_count)
}

fn took(byte_count: u64, part_count: u64) -> request_server::messages::WebsocketTookMessageData {
    request_server::messages::WebsocketTookMessageData {
        websocket_id: 1,
        byte_count,
        part_count,
    }
}

#[test]
fn a_client_gets_the_rest_of_a_message_once_it_took_the_parts_before() {
    run_test(default_options(), async |mut service| {
        let (url, _) = start_websocket_server_with_frames(large_message(), ReadsMessages::Yes).await;
        let mut client = connect_to(&mut service, &url, None).await;
        let (mut received, part_count) = receive_until_full(&mut client).await;
        client.post(took(received, part_count));

        loop {
            let part = next_part(&mut client).await;
            assert!(!part.is_text);
            let byte_count = part.data.len() as u64;
            received += byte_count;
            assert_eq!(part.is_final_part, received == LARGE_MESSAGE_SIZE as u64);
            if part.is_final_part {
                break;
            }
            client.post(took(byte_count, 1));
        }
    });
}

#[test]
fn frames_that_come_after_what_a_client_has_not_taken_are_acted_on_later() {
    run_test(default_options(), async |mut service| {
        // A fragment, a ping, the last fragment, and a Close frame with code 1000.
        let mut frames = large_frame(0x02);
        frames.extend_from_slice(&[0x89, 0, 0x80, 1, 7, 0x88, 2, 0x03, 0xe8]);
        let (url, _) = start_websocket_server_with_frames(frames, ReadsMessages::Yes).await;
        let mut client = connect_to(&mut service, &url, None).await;
        let (byte_count, part_count) = receive_until_full(&mut client).await;
        client.post(took(byte_count, part_count));
        loop {
            let part = next_part(&mut client).await;
            client.post(took(part.data.len() as u64, 1));
            if part.is_final_part {
                assert_eq!(part.data, [7]);
                break;
            }
        }
        client
            .wait_for(|message| {
                matches!(
                    message,
                    request_client::Message::WebsocketReadyStateChanged(change)
                        if change.ready_state == ReadyState::Closing as u32
                )
                .then_some(())
            })
            .await;
    });
}

#[test]
fn a_client_that_takes_nothing_gets_a_limited_number_of_empty_messages() {
    run_test(default_options(), async |mut service| {
        let message_count = 8 * MAXIMUM_UNTAKEN_SIZE / PART_OVERHEAD;
        let frames = [0x82, 0].repeat(message_count as usize);
        let (url, _) = start_websocket_server_with_frames(frames, ReadsMessages::Yes).await;
        let mut client = connect_to(&mut service, &url, None).await;

        let mut received = MAXIMUM_UNTAKEN_SIZE / PART_OVERHEAD;
        for _ in 0..received {
            next_part(&mut client).await;
        }
        while tokio::time::timeout(Duration::from_millis(200), next_part(&mut client))
            .await
            .is_ok()
        {
            received += 1;
        }
        assert!(received < message_count / 2);
        client.post(took(0, received));
        next_part(&mut client).await;
    });
}

#[test]
fn a_websocket_closes_while_its_client_takes_nothing() {
    run_test(default_options(), async |mut service| {
        let (url, _) = start_websocket_server_with_frames(large_message(), ReadsMessages::UntilTheFirst).await;
        let mut client = connect_to(&mut service, &url, None).await;
        receive_until_full(&mut client).await;

        client.post(request_server::messages::WebsocketClose {
            websocket_id: 1,
            code: 1000,
            reason: ByteString(Vec::new()),
        });
        client
            .wait_for(|message| match message {
                request_client::Message::WebsocketReceived(_) => panic!("The message goes on after the close"),
                request_client::Message::WebsocketClosed(_) => Some(()),
                _ => None,
            })
            .await;
    });
}

#[test]
fn a_client_gets_what_arrived_before_writing_failed() {
    run_test(default_options(), async |mut service| {
        let frames = [0x82, 0].repeat((MAXIMUM_UNTAKEN_SIZE / PART_OVERHEAD) as usize);
        let (url, _) = start_websocket_server_with_frames(frames, ReadsMessages::UntilTheFirst).await;
        let mut client = connect_to(&mut service, &url, None).await;
        let (byte_count, part_count) = receive_until_full(&mut client).await;

        // The server answers the first of these and closes the connection, so writing the later ones fails.
        let fragment_count = 20;
        for _ in 0..fragment_count {
            client.post(fragment(1));
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        client.post(took(byte_count, part_count));

        let mut written_fragment_count = 0;
        let answer = client
            .wait_for(|message| match message {
                request_client::Message::WebsocketTransmitted(transmitted) => {
                    written_fragment_count += transmitted.fragment_count;
                    None
                }
                request_client::Message::WebsocketReceived(part) => Some(part.data),
                _ => None,
            })
            .await;
        assert!(written_fragment_count < fragment_count);
        assert_eq!(answer, ANSWER_TO_FIRST_MESSAGE);
        client
            .wait_for(|message| matches!(message, request_client::Message::WebsocketClosed(_)).then_some(()))
            .await;
    });
}

#[test]
fn a_server_that_keeps_sending_does_not_keep_other_connections_waiting() {
    let (url_sender, url_receiver) = std::sync::mpsc::channel();
    let has_other_connection = Arc::new(AtomicBool::new(false));
    let may_stop = has_other_connection.clone();
    let server = std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("the runtime starts");
        runtime.block_on(async {
            let listener = TcpListener::bind(("127.0.0.1", 0)).await.expect("a local port");
            let port = listener.local_addr().expect("the address of the listener").port();
            url_sender
                .send(format!("ws://127.0.0.1:{port}/"))
                .expect("the test waits for the URL");

            let (mut socket, _) = listener.accept().await.expect("the client connects");
            accept_websocket(&mut socket, &[0x02, 0]).await.expect("a handshake");

            // Empty fragments, which the client isn't told about.
            let fragments = vec![0; 1024 * 1024];
            let start = Instant::now();
            while !may_stop.load(Ordering::Relaxed) && start.elapsed() < TIMEOUT / 2 {
                let _ = socket.write_all(&fragments).await;
            }
            may_stop.load(Ordering::Relaxed)
        })
    });
    let url = url_receiver.recv().expect("the server starts");

    run_test(default_options(), async |mut service| {
        let _client = connect_to(&mut service, &url, None).await;
        let _other_client = connect(&mut service, ReadsMessages::Yes).await;
        has_other_connection.store(true, Ordering::Relaxed);
    });

    let connected_while_the_server_was_sending = server.join().expect("the server stops");
    assert!(connected_while_the_server_was_sending);
}

#[test]
fn a_client_that_takes_more_than_it_was_sent_is_disconnected() {
    for (byte_count, part_count) in [("hello".len() as u64 + 1, 1), (0, 2), (u64::MAX, 1), (0, u64::MAX)] {
        run_test(default_options(), async move |mut service| {
            let mut client = connect(&mut service, ReadsMessages::Yes).await;
            next_part(&mut client).await;
            client.post(took(byte_count, part_count));
            client.wait_until_closed().await;
        });
    }
}
