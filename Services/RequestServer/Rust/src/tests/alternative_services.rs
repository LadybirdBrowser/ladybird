/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::net::{Ipv4Addr, UdpSocket};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use libhttp_rust::cache::CacheMode;

use super::certificate_exceptions::{CA_CERTIFICATE, DEVICE_NAME_CERTIFICATE, DEVICE_NAME_KEY, run_test_trusting};
use super::harness::start_request;
use super::http2_connection_specific_fields::{
    CLIENT_PREFACE, FLAG_ACK, FLAG_END_HEADERS, FLAG_END_STREAM, FRAME_HEADER_SIZE, FRAME_TYPE_HEADERS,
    FRAME_TYPE_SETTINGS, append_frame, append_literal_field,
};
use super::tls_server::{ApplicationProtocol, TlsServer, TlsStream};
use crate::ipc_types::{HTTP_CacheMode, HTTP_Cookie_IncludeCredentials, RequestServer_SiteBinding, request_server};

/// Answers every request of an HTTP/2 client, on the stream that it came on, with the given fields and no body, until
/// the client closes the connection.
pub(super) fn serve_every_request(stream: &mut TlsStream, response_fields: &[(&str, &str)]) {
    let mut settings = Vec::new();
    append_frame(&mut settings, FRAME_TYPE_SETTINGS, 0, 0, &[]);
    append_frame(&mut settings, FRAME_TYPE_SETTINGS, FLAG_ACK, 0, &[]);
    if !stream.write_all(&settings) {
        return;
    }

    let mut received = Vec::new();
    let mut offset = 0;
    let mut chunk = [0; 4096];
    loop {
        let Some(count) = stream.read(&mut chunk) else {
            return;
        };
        received.extend_from_slice(&chunk[..count]);
        if offset == 0 {
            if received.len() < CLIENT_PREFACE.len() {
                continue;
            }
            offset = CLIENT_PREFACE.len();
        }
        while received.len() >= offset + FRAME_HEADER_SIZE {
            let length = usize::from(received[offset]) << 16
                | usize::from(received[offset + 1]) << 8
                | usize::from(received[offset + 2]);
            if received.len() < offset + FRAME_HEADER_SIZE + length {
                break;
            }
            if received[offset + 3] == FRAME_TYPE_HEADERS {
                let stream_id = u32::from_be_bytes(
                    received[offset + 5..offset + 9]
                        .try_into()
                        .expect("a frame header ends with a stream identifier"),
                ) & 0x7fff_ffff;
                // ":status: 200", from the static table.
                let mut block = vec![0x88];
                for (name, value) in response_fields {
                    append_literal_field(&mut block, name, value);
                }
                let mut response = Vec::new();
                append_frame(
                    &mut response,
                    FRAME_TYPE_HEADERS,
                    FLAG_END_HEADERS | FLAG_END_STREAM,
                    stream_id,
                    &block,
                );
                if !stream.write_all(&response) {
                    return;
                }
            }
            offset += FRAME_HEADER_SIZE + length;
        }
    }
}

// An origin that advertises HTTP/3 as an alternative service is still reached over the HTTP/2 connection that is open
// to it, rather than over a new connection to the alternative.
#[test]
fn request_reuses_open_http2_connection_over_alternative_service() {
    run_test_trusting(CA_CERTIFICATE, async |mut service| {
        // Nothing answers on the port of the alternative, so anything sent there stays in the socket to be read.
        let alternative = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).expect("a local port for the alternative");
        alternative
            .set_nonblocking(true)
            .expect("the socket of the alternative does not block");
        let alt_svc = format!(
            "h3=\":{}\"",
            alternative.local_addr().expect("the address of the alternative").port()
        );

        let connections = Arc::new(AtomicUsize::new(0));
        let server = TlsServer::start(DEVICE_NAME_CERTIFICATE, DEVICE_NAME_KEY, ApplicationProtocol::Http2, {
            let connections = connections.clone();
            move |stream| {
                connections.fetch_add(1, Ordering::Relaxed);
                serve_every_request(stream, &[("alt-svc", &alt_svc)]);
            }
        });

        let mut client = service.connect_client(RequestServer_SiteBinding::Unrestricted).await;
        for request_id in 1..=2 {
            client.post(request_server::messages::StartRequest {
                cache_mode: HTTP_CacheMode(CacheMode::NoStore),
                include_credentials: HTTP_Cookie_IncludeCredentials::No,
                ..start_request(request_id, &format!("https://device.test:{}/", server.port()))
            });
            let headers = client.wait_for_headers(request_id).await;
            assert_eq!(headers.http_version.0, b"http/2");
            let finished = client.wait_for_request_finished(request_id).await;
            assert_eq!(finished.network_error, None);
        }

        let mut buffer = [0; 2048];
        assert!(
            alternative.recv(&mut buffer).is_err(),
            "nothing is sent to the alternative service"
        );
        assert_eq!(connections.load(Ordering::Relaxed), 1);
    });
}
