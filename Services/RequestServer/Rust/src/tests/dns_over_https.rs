/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Lookups through a DNS server that is asked over HTTPS.

use std::sync::Arc;

use libdns_rust::message::{Class, Message, RecordData, ResourceRecord, ResourceType};
use libipc_rust::wire::ByteString;

use super::certificate_exceptions::{CA_CERTIFICATE, DEVICE_NAME_CERTIFICATE, DEVICE_NAME_KEY, run_test_trusting};
use super::tls_server::{ApplicationProtocol, TlsServer, TlsStream};
use crate::ipc_types::{RequestServer_SiteBinding, request_client, request_server, request_server_control};

/// The name that the certificate of every server here is for. The service resolves it to this machine.
const HOST: &str = "device.test";

/// Answers an A query with 127.0.0.1, and any other query with no records.
fn answer(query: &[u8]) -> Vec<u8> {
    let mut message = Message::from_wire(query).expect("the service sends a query that parses");
    let question = message.questions[0].clone();
    message.header.options.set_is_question(false);
    message.header.options.set_recursion_available(true);
    message.header.additional_count = 0;
    message.additional_records.clear();

    let data: Vec<RecordData> = match question.rtype {
        ResourceType::A => vec![RecordData::A([127, 0, 0, 1].into())],
        _ => Vec::new(),
    };
    message.answers = data
        .into_iter()
        .map(|data| ResourceRecord {
            name: question.name.clone(),
            rtype: question.rtype,
            class: Class::IN,
            ttl: 60,
            data,
            raw: None,
        })
        .collect();
    message.header.answer_count = u16::try_from(message.answers.len()).unwrap();
    message.to_wire().expect("the answer encodes")
}

/// Reads one HTTP request with a body. Returns its head and its body.
fn read_request(stream: &mut TlsStream) -> Option<(String, Vec<u8>)> {
    let mut request = Vec::new();
    let mut buffer = [0; 4096];
    loop {
        if let Some(head_end) = request.windows(4).position(|window| window == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&request[..head_end]).into_owned();
            let content_length: usize = head.lines().find_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.eq_ignore_ascii_case("Content-Length")
                    .then(|| value.trim().parse().ok())?
            })?;
            let body_start = head_end + 4;
            if request.len() >= body_start + content_length {
                return Some((head, request[body_start..body_start + content_length].to_vec()));
            }
        }
        let count = stream.read(&mut buffer)?;
        request.extend_from_slice(&buffer[..count]);
    }
}

/// A DNS server that is asked over HTTPS. Keeps the heads of the requests that it gets.
fn start_https_dns_server() -> (TlsServer, Arc<std::sync::Mutex<Vec<String>>>) {
    start_https_dns_server_at("/dns-query")
}

fn start_https_dns_server_at(path: &'static str) -> (TlsServer, Arc<std::sync::Mutex<Vec<String>>>) {
    let heads = Arc::new(std::sync::Mutex::new(Vec::new()));
    let received_heads = heads.clone();
    let server = TlsServer::start(
        DEVICE_NAME_CERTIFICATE,
        DEVICE_NAME_KEY,
        ApplicationProtocol::Unnegotiated,
        move |stream| {
            while let Some((head, query)) = read_request(stream) {
                let is_query = head.starts_with(&format!("POST {path} HTTP/1.1"));
                received_heads.lock().unwrap().push(head);
                if !is_query {
                    stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n");
                    continue;
                }
                let body = answer(&query);
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/dns-message\r\nContent-Length: {}\r\n\r\n",
                    body.len()
                );
                stream.write_all(head.as_bytes());
                stream.write_all(&body);
            }
        },
    );
    (server, heads)
}

#[test]
fn lookup_through_a_configured_https_dns_server() {
    let (server, heads) = start_https_dns_server();
    run_test_trusting(CA_CERTIFICATE, async move |mut service| {
        service.post(request_server_control::messages::SetDnsOverHttpsServer {
            host_or_address: ByteString(HOST.as_bytes().to_vec()),
            port: server.port(),
            path: ByteString(b"/dns-query".to_vec()),
            validate_dnssec_locally: false,
        });
        let mut client = service.connect_client(RequestServer_SiteBinding::Unrestricted).await;
        client.post(request_server::messages::ResolveHost {
            lookup_id: 1,
            host: ByteString(b"example.com".to_vec()),
        });
        let addresses = client
            .wait_for(|message| match message {
                request_client::Message::HostResolved(resolved) if resolved.lookup_id == 1 => Some(resolved.addresses),
                _ => None,
            })
            .await;
        assert_eq!(addresses.len(), 1);
        assert_eq!(addresses[0].0, b"127.0.0.1");

        let heads = heads.lock().unwrap();
        assert!(!heads.is_empty());
        for head in heads.iter() {
            let head = head.to_ascii_lowercase();
            assert!(head.contains("content-type: application/dns-message"), "{head}");
            assert!(head.contains("accept: application/dns-message"), "{head}");
            assert!(head.contains(&format!("host: {HOST}:{}", server.port())), "{head}");
        }
    });
}

// Some servers tell their users apart by a query in the URL.
#[test]
fn lookup_through_an_https_dns_server_at_a_path_with_a_query() {
    let (server, heads) = start_https_dns_server_at("/dns-query?profile=work");
    run_test_trusting(CA_CERTIFICATE, async move |mut service| {
        service.post(request_server_control::messages::SetDnsOverHttpsServer {
            host_or_address: ByteString(HOST.as_bytes().to_vec()),
            port: server.port(),
            path: ByteString(b"/dns-query?profile=work".to_vec()),
            validate_dnssec_locally: false,
        });
        let mut client = service.connect_client(RequestServer_SiteBinding::Unrestricted).await;
        client.post(request_server::messages::ResolveHost {
            lookup_id: 1,
            host: ByteString(b"example.com".to_vec()),
        });
        let addresses = client
            .wait_for(|message| match message {
                request_client::Message::HostResolved(resolved) if resolved.lookup_id == 1 => Some(resolved.addresses),
                _ => None,
            })
            .await;
        assert_eq!(addresses.len(), 1);
        assert!(
            heads
                .lock()
                .unwrap()
                .iter()
                .all(|head| head.starts_with("POST /dns-query?profile=work HTTP/1.1"))
        );
    });
}
