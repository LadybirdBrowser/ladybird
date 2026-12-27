/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! How much of what a client sends over a WebSocket RequestServer holds for it.

use std::sync::Mutex;

use libwebsocket_rust::{FRAGMENT_OVERHEAD, MAXIMUM_UNWRITTEN_MESSAGE_SIZE};

use tokio::io::AsyncReadExt as _;
use tokio::net::TcpListener;
use tokio::sync::oneshot;

use super::certificate_exceptions::{SELF_SIGNED_A_CERTIFICATE, SELF_SIGNED_A_KEY, run_test_trusting};
use super::harness::{
    ReadsMessages, TIMEOUT, TestClient, TestService, accept_websocket, default_options, network_isolation_key,
    run_test, start_websocket_server, websocket_connect, websocket_finish, websocket_handshake_response,
};
use super::tls_server::{ApplicationProtocol, TlsServer};
use crate::ipc_types::{
    RequestServer_SiteBinding, request_client, request_server, request_server_control, request_server_control_client,
};
use crate::server::{MAXIMUM_CLOSE_REASON_SIZE, MAXIMUM_FINISHING_WEBSOCKET_SIZE_PER_SITE};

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
                accept_websocket(&mut socket, "hello").await.expect("a handshake");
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
                stream.write_all(&websocket_handshake_response(&head, "hello"));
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
