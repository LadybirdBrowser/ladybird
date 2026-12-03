/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use ak::Base64Alphabet;
use libcrypto_rust::{ShaHashKind, sha_digest};
use libhttp_rust::cache::CacheMode;
use libipc_rust::wire::ByteString;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use super::harness::{TestHttpServer, TestService, default_options, run_test, start_request, wire_url};
use crate::ipc_types::{
    HTTP_CacheMode, HTTP_Cookie_IncludeCredentials, HTTP_Cookie_SameSiteContext, HTTP_Cookie_SameSiteStatus,
    RequestServer_SiteBinding, Requests_NetworkUsage, request_client, request_server, request_server_control,
    request_server_control_client,
};

/// Takes one message of RequestServer as the UI process: keeps a report of network usage, and answers a cookie lookup
/// with no cookies.
async fn handle_control_message(service: &mut TestService, network_usage: &mut Vec<Requests_NetworkUsage>) {
    match service.wait_for(Some).await {
        request_server_control_client::Message::RetrieveHttpCookie(retrieve) => {
            service.post(request_server_control::messages::RetrievedHttpCookie {
                client_id: retrieve.client_id,
                request_id: retrieve.request_id,
                request_type: retrieve.request_type,
                cookie_request_id: retrieve.cookie_request_id,
                cookie: "".into(),
            });
        }
        request_server_control_client::Message::NetworkUsage(message) => network_usage.extend(message.usage),
        _ => {}
    }
}

/// Waits until RequestServer has reported at least this much traffic.
async fn wait_for_network_usage(
    service: &mut TestService,
    network_usage: &mut Vec<Requests_NetworkUsage>,
    download_bytes: u64,
    upload_bytes: u64,
) {
    loop {
        let downloaded: u64 = network_usage.iter().map(|entry| entry.download_bytes).sum();
        let uploaded: u64 = network_usage.iter().map(|entry| entry.upload_bytes).sum();
        if downloaded >= download_bytes && uploaded >= upload_bytes {
            return;
        }
        handle_control_message(service, network_usage).await;
    }
}

/// A local WebSocket server that greets every client with a text message. Returns the URL that it serves.
async fn start_websocket_server(greeting: &'static str) -> (String, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind(("127.0.0.1", 0))
        .await
        .expect("a local port to listen on");
    let port = listener.local_addr().expect("the address of the listener").port();

    let accept_task = tokio::task::spawn_local(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            tokio::task::spawn_local(async move {
                let mut request = Vec::new();
                let mut buffer = [0; 4096];
                while !request.windows(4).any(|window| window == b"\r\n\r\n") {
                    match socket.read(&mut buffer).await {
                        Ok(0) | Err(_) => return,
                        Ok(byte_count) => request.extend_from_slice(&buffer[..byte_count]),
                    }
                }

                let request = String::from_utf8_lossy(&request).into_owned();
                let key = request
                    .lines()
                    .find_map(|line| {
                        let (name, value) = line.split_once(':')?;
                        name.eq_ignore_ascii_case("Sec-WebSocket-Key").then(|| value.trim())
                    })
                    .expect("the opening handshake of a WebSocket has a key");
                let digest = sha_digest(
                    ShaHashKind::Sha1,
                    format!("{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11").as_bytes(),
                )
                .expect("SHA-1 digests any input");
                let accept = ak::encode_base64(&digest, Base64Alphabet::Base64, false);
                let accept = String::from_utf16_lossy(&accept.to_utf16());

                let mut response = format!(
                    "HTTP/1.1 101 Switching Protocols\r\n\
                     Upgrade: websocket\r\n\
                     Connection: Upgrade\r\n\
                     Sec-WebSocket-Accept: {accept}\r\n\
                     \r\n"
                )
                .into_bytes();
                // An unmasked text frame that is the whole message.
                response.extend_from_slice(&[0x81, greeting.len() as u8]);
                response.extend_from_slice(greeting.as_bytes());
                if socket.write_all(&response).await.is_err() {
                    return;
                }

                // Hold the connection open until the client is done with it.
                while matches!(socket.read(&mut buffer).await, Ok(byte_count) if byte_count > 0) {}
            });
        }
    });

    (format!("ws://127.0.0.1:{port}/"), accept_task)
}

#[test]
fn request_traffic_is_reported_under_the_client_that_made_it() {
    run_test(default_options(), async |mut service| {
        let client = service.connect_client(RequestServer_SiteBinding::Unrestricted).await;
        service.post(request_server_control::messages::SetPerformanceMonitorEnabled { enabled: true });

        let body = "x".repeat(1000);
        let server = TestHttpServer::start(format!(
            "HTTP/1.1 200 OK\r\nContent-Length: 1000\r\nConnection: close\r\n\r\n{body}"
        ))
        .await;

        client.post(request_server::messages::StartRequest {
            cache_mode: HTTP_CacheMode(CacheMode::NoStore),
            include_credentials: HTTP_Cookie_IncludeCredentials::No,
            originating_page_id: 42,
            ..start_request(1, &server.url("/"))
        });

        let mut usage = Vec::new();
        wait_for_network_usage(&mut service, &mut usage, 1000, 0).await;
        for entry in &usage {
            assert_eq!(entry.client_id, client.id);
            assert_eq!(entry.page_id, 42);
        }
        assert_eq!(usage.iter().map(|entry| entry.download_bytes).sum::<u64>(), 1000);
    });
}

#[test]
fn websocket_traffic_is_reported_as_it_crosses_the_socket() {
    run_test(default_options(), async |mut service| {
        let mut client = service.connect_client(RequestServer_SiteBinding::Unrestricted).await;
        service.post(request_server_control::messages::SetPerformanceMonitorEnabled { enabled: true });

        let (url, websocket_server) = start_websocket_server("hello").await;

        client.post(request_server::messages::WebsocketConnect {
            websocket_id: 1,
            url: wire_url(&url),
            network_isolation_key: None,
            origin: ByteString(b"http://127.0.0.1".to_vec()),
            protocols: Vec::new(),
            extensions: Vec::new(),
            additional_request_headers: Vec::new(),
            originating_page_id: 42,
            same_site_context: HTTP_Cookie_SameSiteContext {
                status: HTTP_Cookie_SameSiteStatus::CrossSite,
                is_top_level_navigation: false,
                is_safe_method: false,
            },
            include_credentials: HTTP_Cookie_IncludeCredentials::Yes,
        });

        // NB: The WebSocket connects once the UI process has answered the lookup of its cookies.
        let mut usage = Vec::new();
        {
            let connected = client.wait_for(|message| match message {
                request_client::Message::WebsocketConnected(connected) if connected.websocket_id == 1 => Some(()),
                _ => None,
            });
            tokio::pin!(connected);
            loop {
                tokio::select! {
                    () = &mut connected => break,
                    () = handle_control_message(&mut service, &mut usage) => {}
                }
            }
        }

        client.post(request_server::messages::WebsocketSend {
            websocket_id: 1,
            is_text: true,
            data: b"hi there".to_vec(),
        });

        // The server's frame has a 2-byte header, and ours a 2-byte header and a 4-byte mask.
        wait_for_network_usage(&mut service, &mut usage, 2 + 5, 6 + 8).await;
        for entry in &usage {
            assert_eq!(entry.client_id, client.id);
            assert_eq!(entry.page_id, 42);
        }
        assert_eq!(usage.iter().map(|entry| entry.download_bytes).sum::<u64>(), 2 + 5);
        assert_eq!(usage.iter().map(|entry| entry.upload_bytes).sum::<u64>(), 6 + 8);

        websocket_server.abort();
    });
}
