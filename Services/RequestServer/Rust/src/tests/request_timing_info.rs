/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::time::{Duration, Instant};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use libipc_rust::wire::{Decoder, Encoder};

use super::cookie_responses::{answer_cookie_request, take_cookie_request};
use super::harness::{TestHttpServer, TestService, default_options, run_test, start_request};
use crate::ipc_types::{
    HTTP_Cookie_IncludeCredentials, RequestServer_SiteBinding, Requests_ALPNHttpVersion, Requests_NetworkError,
    Requests_RequestTimingInfo, request_server,
};

struct FinishedRequest {
    timing_info: Requests_RequestTimingInfo,
    network_error: Option<Requests_NetworkError>,
    /// Wall-clock time from starting the request until RequestServer reported it finished.
    elapsed: Duration,
}

/// Fetches a small response from a local HTTP server.
async fn fetch(service: &mut TestService) -> FinishedRequest {
    let server = TestHttpServer::start(
        "HTTP/1.1 200 OK\r\n\
         Content-Type: text/plain\r\n\
         Content-Length: 5\r\n\
         Cache-Control: no-store\r\n\
         Connection: close\r\n\
         \r\n\
         hello",
    )
    .await;

    let mut client = service.connect_client(RequestServer_SiteBinding::Unrestricted).await;
    let started_at = Instant::now();
    client.post(request_server::messages::StartRequest {
        include_credentials: HTTP_Cookie_IncludeCredentials::No,
        ..start_request(1, &server.url("/resource"))
    });
    let finished = client.wait_for_request_finished(1).await;

    FinishedRequest {
        timing_info: finished.timing_info,
        network_error: finished.network_error,
        elapsed: started_at.elapsed(),
    }
}

fn assert_phases_are_ordered(timing: &Requests_RequestTimingInfo) {
    assert!(timing.domain_lookup_start_microseconds >= 0);
    assert!(timing.domain_lookup_end_microseconds >= timing.domain_lookup_start_microseconds);
    assert!(timing.connect_start_microseconds >= timing.domain_lookup_end_microseconds);
    assert!(timing.connect_end_microseconds >= timing.connect_start_microseconds);
    assert!(timing.request_start_microseconds >= timing.connect_end_microseconds);
    assert!(timing.request_end_microseconds >= timing.request_start_microseconds);
    assert!(timing.response_start_microseconds >= timing.request_end_microseconds);
    assert!(timing.response_end_microseconds >= timing.response_start_microseconds);
}

#[test]
fn request_timing_info_rejects_invalid_alpn_version() {
    let mut encoder = Encoder::new();
    encoder
        .encode(&Requests_RequestTimingInfo::default())
        .expect("timing info encodes");
    let (mut bytes, _) = encoder.finish();

    // NB: The version is the last of what the timing info is encoded as.
    let invalid_version = Requests_ALPNHttpVersion::Http3 as i32 + 1;
    let version_offset = bytes.len() - size_of::<i32>();
    bytes[version_offset..].copy_from_slice(&invalid_version.to_ne_bytes());

    let mut decoder = Decoder::new(&bytes, std::iter::empty());
    assert!(decoder.decode::<Requests_RequestTimingInfo>().is_err());
}

// Every timing phase is an offset from the start of the request, so they must be ordered and none may exceed the
// wall-clock time the request took.
#[test]
fn timing_phases_are_ordered_and_bounded_by_the_request_duration() {
    run_test(default_options(), async |mut service| {
        let finished = fetch(&mut service).await;
        assert_eq!(finished.network_error, None);

        let timing = finished.timing_info;
        assert_phases_are_ordered(&timing);
        assert!(timing.response_end_microseconds > 0);
        assert!(i128::from(timing.response_end_microseconds) <= finished.elapsed.as_micros() as i128);

        assert_eq!(timing.encoded_body_size, 5);
        assert_eq!(timing.http_version_alpn_identifier, Requests_ALPNHttpVersion::Http1_1);
    });
}

// The client measures from when it made the request, so what happens before curl gets the transfer counts as well.
#[test]
fn timing_phases_include_the_time_before_the_transfer_starts() {
    const COOKIE_DELAY: Duration = Duration::from_millis(200);

    run_test(default_options(), async |mut service| {
        let server =
            TestHttpServer::start("HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello").await;
        let mut client = service.connect_client(RequestServer_SiteBinding::Unrestricted).await;
        client.post(request_server::messages::StartRequest {
            include_credentials: HTTP_Cookie_IncludeCredentials::Yes,
            ..start_request(1, &server.url("/resource"))
        });

        let (_, cookie_reply) = take_cookie_request(&mut service).await;
        tokio::time::sleep(COOKIE_DELAY).await;
        answer_cookie_request(cookie_reply);
        let finished = client.wait_for_request_finished(1).await;
        assert_eq!(finished.network_error, None);

        // The host is looked up before the cookies are asked for.
        let timing = finished.timing_info;
        assert_phases_are_ordered(&timing);
        assert!(
            i128::from(timing.connect_start_microseconds - timing.domain_lookup_end_microseconds)
                >= COOKIE_DELAY.as_micros() as i128
        );
    });
}

// A request on a reused connection has no connect, which takes no time, and the phases stay in order.
#[test]
fn timing_phases_are_ordered_on_a_reused_connection() {
    run_test(default_options(), async |mut service| {
        let listener = TcpListener::bind(("127.0.0.1", 0))
            .await
            .expect("a local port to listen on");
        let port = listener.local_addr().expect("the address of the listener").port();
        // NB: Only one connection is accepted, so the second request is only answered if it reuses that one.
        tokio::task::spawn_local(async move {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            let mut request = Vec::new();
            let mut buffer = [0; 4096];
            loop {
                match socket.read(&mut buffer).await {
                    Ok(0) | Err(_) => return,
                    Ok(byte_count) => request.extend_from_slice(&buffer[..byte_count]),
                }
                if request.ends_with(b"\r\n\r\n") {
                    request.clear();
                    let _ = socket
                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nCache-Control: no-store\r\n\r\nhello")
                        .await;
                }
            }
        });

        let mut client = service.connect_client(RequestServer_SiteBinding::Unrestricted).await;
        for request_id in 1..=2 {
            client.post(request_server::messages::StartRequest {
                include_credentials: HTTP_Cookie_IncludeCredentials::No,
                ..start_request(request_id, &format!("http://127.0.0.1:{port}/resource"))
            });
            let finished = client.wait_for_request_finished(request_id).await;
            assert_eq!(finished.network_error, None);
            assert_phases_are_ordered(&finished.timing_info);
        }
    });
}

// Without a TLS handshake there is no secure connection start, rather than one coinciding with the TCP connection.
#[test]
fn plain_http_has_no_secure_connection_start() {
    run_test(default_options(), async |mut service| {
        let finished = fetch(&mut service).await;
        assert_eq!(finished.timing_info.secure_connect_start_microseconds, 0);
    });
}

// The request ends once its last byte is sent, so the time the server takes to answer comes after it.
#[test]
fn request_ends_before_the_server_answers() {
    const SERVER_DELAY: Duration = Duration::from_millis(200);

    run_test(default_options(), async |mut service| {
        let listener = TcpListener::bind(("127.0.0.1", 0))
            .await
            .expect("a local port to listen on");
        let port = listener.local_addr().expect("the address of the listener").port();
        tokio::task::spawn_local(async move {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            let mut request = Vec::new();
            let mut buffer = [0; 4096];
            while !request.windows(4).any(|window| window == b"\r\n\r\n") {
                match socket.read(&mut buffer).await {
                    Ok(0) | Err(_) => return,
                    Ok(byte_count) => request.extend_from_slice(&buffer[..byte_count]),
                }
            }
            tokio::time::sleep(SERVER_DELAY).await;
            let _ = socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello")
                .await;
            let _ = socket.shutdown().await;
        });

        let mut client = service.connect_client(RequestServer_SiteBinding::Unrestricted).await;
        client.post(request_server::messages::StartRequest {
            include_credentials: HTTP_Cookie_IncludeCredentials::No,
            ..start_request(1, &format!("http://127.0.0.1:{port}/resource"))
        });
        let finished = client.wait_for_request_finished(1).await;
        assert_eq!(finished.network_error, None);

        let timing = finished.timing_info;
        assert!(timing.request_end_microseconds >= timing.request_start_microseconds);
        assert!(
            i128::from(timing.response_start_microseconds - timing.request_end_microseconds)
                >= SERVER_DELAY.as_micros() as i128
        );
    });
}
