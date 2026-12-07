/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libhttp_rust::cache::CacheMode;

use super::certificate_exceptions::{CA_CERTIFICATE, DEVICE_NAME_CERTIFICATE, DEVICE_NAME_KEY, run_test_trusting};
use super::harness::{header, start_request};
use super::tls_server::{ApplicationProtocol, TlsServer, TlsStream};
use crate::ipc_types::{
    HTTP_CacheMode, HTTP_Cookie_IncludeCredentials, RequestServer_SiteBinding, request_client, request_server,
};

pub(super) const CLIENT_PREFACE: &[u8] = b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n";
pub(super) const FRAME_HEADER_SIZE: usize = 9;
pub(super) const FRAME_TYPE_HEADERS: u8 = 0x1;
pub(super) const FRAME_TYPE_SETTINGS: u8 = 0x4;
pub(super) const FLAG_END_STREAM: u8 = 0x1;
pub(super) const FLAG_ACK: u8 = 0x1;
pub(super) const FLAG_END_HEADERS: u8 = 0x4;

pub(super) fn append_frame(buffer: &mut Vec<u8>, frame_type: u8, flags: u8, stream_id: u32, payload: &[u8]) {
    buffer.extend_from_slice(&(payload.len() as u32).to_be_bytes()[1..]);
    buffer.extend_from_slice(&[frame_type, flags]);
    buffer.extend_from_slice(&stream_id.to_be_bytes());
    buffer.extend_from_slice(payload);
}

// HPACK: a literal field without indexing, with a literal name (RFC 7541, section 6.2.2).
pub(super) fn append_literal_field(block: &mut Vec<u8>, name: &str, value: &str) {
    block.push(0x00);
    block.push(name.len() as u8);
    block.extend_from_slice(name.as_bytes());
    block.push(value.len() as u8);
    block.extend_from_slice(value.as_bytes());
}

/// Answers the first request of an HTTP/2 client with the given fields.
fn serve(stream: &mut TlsStream, response_fields: &[(&str, &str)]) {
    // Read the client's preface and frames until its request (a HEADERS frame on stream 1) has arrived.
    let mut received = Vec::new();
    let mut offset = 0;
    let mut has_request = false;
    let mut chunk = [0; 4096];
    while !has_request {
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
                has_request = true;
            }
            offset += FRAME_HEADER_SIZE + length;
        }
    }

    let mut response = Vec::new();
    append_frame(&mut response, FRAME_TYPE_SETTINGS, 0, 0, &[]);
    append_frame(&mut response, FRAME_TYPE_SETTINGS, FLAG_ACK, 0, &[]);
    // ":status: 200", from the static table.
    let mut block = vec![0x88];
    for (name, value) in response_fields {
        append_literal_field(&mut block, name, value);
    }
    append_frame(
        &mut response,
        FRAME_TYPE_HEADERS,
        FLAG_END_HEADERS | FLAG_END_STREAM,
        1,
        &block,
    );
    if !stream.write_all(&response) {
        return;
    }

    // Hold the connection open until the client is done with it.
    while stream.read(&mut chunk).is_some() {}
}

// A connection-specific field isn't allowed in an HTTP/2 response, but some servers send one. The response is still
// delivered, without that field, rather than failing.
#[test]
fn http2_response_with_connection_specific_fields_is_delivered() {
    run_test_trusting(CA_CERTIFICATE, async |mut service| {
        let server = TlsServer::start(
            DEVICE_NAME_CERTIFICATE,
            DEVICE_NAME_KEY,
            ApplicationProtocol::Http2,
            |stream| {
                serve(
                    stream,
                    &[
                        ("connection", "close"),
                        ("keep-alive", "timeout=5"),
                        ("x-test", "delivered"),
                    ],
                );
            },
        );

        let mut client = service.connect_client(RequestServer_SiteBinding::Unrestricted).await;
        client.post(request_server::messages::StartRequest {
            cache_mode: HTTP_CacheMode(CacheMode::NoStore),
            include_credentials: HTTP_Cookie_IncludeCredentials::No,
            ..start_request(1, &format!("https://device.test:{}/", server.port()))
        });

        let mut response = None;
        let finished = client
            .wait_for(|message| match message {
                request_client::Message::HeadersBecameAvailable(headers) if headers.request_id == 1 => {
                    response = Some(headers);
                    None
                }
                request_client::Message::RequestFinished(finished) if finished.request_id == 1 => Some(finished),
                _ => None,
            })
            .await;
        let response = response.expect("the head of the response arrives before the request finishes");

        assert_eq!(finished.network_error, None);
        assert_eq!(response.status_code, Some(200));
        assert_eq!(response.http_version.0, b"http/2");
        assert!(response.response_headers.contains(&header("x-test", "delivered")));
        assert!(!response.response_headers.contains(&header("connection", "close")));
    });
}
