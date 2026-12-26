/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Lookups through a DNS server that is asked over HTTPS, and finding the other ways to ask a DNS server.

use std::io::ErrorKind;
use std::net::{Ipv4Addr, TcpListener, UdpSocket};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use libdns_rust::message::{Class, Message, RecordData, ResourceRecord, ResourceType, ResponseCode};
use libipc_rust::wire::ByteString;
use tokio::net::TcpSocket;

use super::certificate_exceptions::{CA_CERTIFICATE, DEVICE_NAME_CERTIFICATE, DEVICE_NAME_KEY, run_test_trusting};
use super::harness::TestService;
use super::tls_server::{ApplicationProtocol, TlsServer, TlsStream};
use crate::ipc_types::{
    RequestServer_SiteBinding, request_client, request_server, request_server_control, request_server_control_client,
};

/// The name that the certificate of every server here is for. The service resolves it to this machine.
const HOST: &str = "device.test";

/// What a server says of the other ways to ask it: the RDATA of SVCB records for "_dns.resolver.arpa".
type Designations = Vec<Vec<u8>>;

/// Answers an A query with 127.0.0.1, an SVCB query with the designations, and any other query with no records.
fn answer(query: &[u8], designations: &Designations) -> Vec<u8> {
    let mut message = Message::from_wire(query).expect("the service sends a query that parses");
    let question = message.questions[0].clone();
    message.header.options.set_is_question(false);
    message.header.options.set_recursion_available(true);
    message.header.additional_count = 0;
    message.additional_records.clear();

    let data: Vec<RecordData> = match question.rtype {
        ResourceType::A => vec![RecordData::A([127, 0, 0, 1].into())],
        ResourceType::SVCB => designations.iter().cloned().map(RecordData::Unknown).collect(),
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

/// The RDATA of an SVCB record, as RFC 9460 lays it out.
fn designation(priority: u16, target: &str, alpn_id: &str, port: u16, dohpath: Option<&str>) -> Vec<u8> {
    let mut rdata = priority.to_be_bytes().to_vec();
    for label in target.split('.') {
        rdata.push(u8::try_from(label.len()).unwrap());
        rdata.extend_from_slice(label.as_bytes());
    }
    rdata.push(0);
    let mut parameter = |key: u16, value: &[u8]| {
        rdata.extend_from_slice(&key.to_be_bytes());
        rdata.extend_from_slice(&u16::try_from(value.len()).unwrap().to_be_bytes());
        rdata.extend_from_slice(value);
    };
    let mut alpn = vec![u8::try_from(alpn_id.len()).unwrap()];
    alpn.extend_from_slice(alpn_id.as_bytes());
    parameter(1, &alpn);
    parameter(3, &port.to_be_bytes());
    if let Some(dohpath) = dohpath {
        parameter(7, dohpath.as_bytes());
    }
    rdata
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
fn start_https_dns_server(designations: Designations) -> (TlsServer, Arc<std::sync::Mutex<Vec<String>>>) {
    start_https_dns_server_at("/dns-query", designations)
}

fn start_https_dns_server_at(
    path: &'static str,
    designations: Designations,
) -> (TlsServer, Arc<std::sync::Mutex<Vec<String>>>) {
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
                let body = answer(&query, &designations);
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

/// A DNS server that is asked over TLS. Counts the queries that it gets.
fn start_tls_dns_server(designations: Designations) -> (TlsServer, Arc<AtomicUsize>) {
    let received = Arc::new(AtomicUsize::new(0));
    let counter = received.clone();
    let server = TlsServer::start(
        DEVICE_NAME_CERTIFICATE,
        DEVICE_NAME_KEY,
        ApplicationProtocol::Unnegotiated,
        move |stream| {
            let mut incoming = Vec::new();
            let mut buffer = [0; 4096];
            loop {
                while let Some(length) = incoming
                    .first_chunk::<2>()
                    .map(|length| usize::from(u16::from_be_bytes(*length)))
                    .filter(|length| incoming.len() >= 2 + length)
                {
                    counter.fetch_add(1, Ordering::Relaxed);
                    let response = answer(&incoming[2..2 + length], &designations);
                    incoming.drain(..2 + length);
                    stream.write_all(&u16::try_from(response.len()).unwrap().to_be_bytes());
                    stream.write_all(&response);
                }
                let Some(count) = stream.read(&mut buffer) else {
                    return;
                };
                incoming.extend_from_slice(&buffer[..count]);
            }
        },
    );
    (server, received)
}

fn start_udp_dns_server(port: u16, designations: Designations) {
    let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, port)).expect("the UDP port");
    serve_udp(socket, designations);
}

fn serve_udp(socket: UdpSocket, designations: Designations) {
    std::thread::spawn(move || {
        let mut buffer = [0u8; 512];
        while let Ok((length, peer)) = socket.recv_from(&mut buffer) {
            let _ = socket.send_to(&answer(&buffer[..length], &designations), peer);
        }
    });
}

fn bind_udp_with_tcp_reserved() -> (TcpSocket, UdpSocket) {
    loop {
        let tcp = TcpSocket::new_v4().unwrap();
        tcp.bind((Ipv4Addr::LOCALHOST, 0).into()).unwrap();
        match UdpSocket::bind(tcp.local_addr().unwrap()) {
            Ok(udp) => return (tcp, udp),
            Err(error) if error.kind() == ErrorKind::AddrInUse => continue,
            Err(error) => panic!("Could not bind the UDP socket: {error}"),
        }
    }
}

#[test]
fn another_server_cannot_listen_on_the_udp_servers_tcp_port() {
    let (_tcp, udp) = bind_udp_with_tcp_reserved();
    let address = udp.local_addr().unwrap();
    assert_eq!(TcpListener::bind(address).unwrap_err().kind(), ErrorKind::AddrInUse);
}

async fn detect(service: &mut TestService, host: &str, port: u16) -> String {
    service.post(request_server_control::messages::DetectDnsServer {
        detection_id: 7,
        host: ByteString(host.as_bytes().to_vec()),
        port,
    });
    // NB: Each transport that detection tries may take a while to give up on, as the settings page allows for.
    let server = service
        .wait_for_within(Duration::from_secs(30), |message| match message {
            request_server_control_client::Message::DetectedDnsServer(detected) if detected.detection_id == 7 => {
                Some(detected.server)
            }
            _ => None,
        })
        .await;
    String::from_utf8(server.0).unwrap()
}

async fn detect_with_tcp_resets(service: &mut TestService, tcp: TcpSocket) -> String {
    let listener = tcp.listen(1).unwrap();
    let port = listener.local_addr().unwrap().port();
    let mut detection = std::pin::pin!(detect(service, HOST, port));
    loop {
        tokio::select! {
            result = &mut detection => return result,
            accepted = listener.accept() => {
                let (stream, _) = accepted.unwrap();
                // NB: This fails if the client has already reset the connection, which is just what is wanted.
                let _ = stream.set_zero_linger();
            }
        }
    }
}

#[test]
fn lookup_through_a_configured_https_dns_server() {
    let (server, heads) = start_https_dns_server(Vec::new());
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
            cache_only: false,
            bypass_cache: false,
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
    let (server, heads) = start_https_dns_server_at("/dns-query?profile=work", Vec::new());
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
            cache_only: false,
            bypass_cache: false,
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

#[test]
fn detection_prefers_tls() {
    let (tls_server, _) = start_tls_dns_server(Vec::new());
    start_udp_dns_server(tls_server.port(), Vec::new());
    run_test_trusting(CA_CERTIFICATE, async move |mut service| {
        let port = tls_server.port();
        assert_eq!(detect(&mut service, HOST, port).await, format!("tls://{HOST}:{port}"));
    });
}

#[test]
fn detection_falls_back_to_https_at_the_conventional_path() {
    let (https_server, _) = start_https_dns_server(Vec::new());
    run_test_trusting(CA_CERTIFICATE, async move |mut service| {
        let port = https_server.port();
        assert_eq!(
            detect(&mut service, HOST, port).await,
            format!("https://{HOST}:{port}/dns-query")
        );
    });
}

#[test]
fn detection_takes_the_https_path_that_the_server_designates() {
    let (https_server, heads) = start_https_dns_server_at("/q", Vec::new());
    let port = https_server.port();
    start_udp_dns_server(
        port,
        vec![
            // Nothing here speaks QUIC.
            designation(1, HOST, "h3", port, Some("/quic{?dns}")),
            designation(2, HOST, "h2", port, Some("/q{?dns}")),
        ],
    );
    run_test_trusting(CA_CERTIFICATE, async move |mut service| {
        assert_eq!(
            detect(&mut service, HOST, port).await,
            format!("https://{HOST}:{port}/q")
        );
        assert!(heads.lock().unwrap().iter().all(|head| head.starts_with("POST /q ")));
    });
}

#[test]
fn detection_takes_the_https_port_that_the_server_designates() {
    let (https_server, _) = start_https_dns_server_at("/q", Vec::new());
    let https_port = https_server.port();
    let (tcp, socket) = bind_udp_with_tcp_reserved();
    serve_udp(socket, vec![designation(1, HOST, "h2", https_port, Some("/q{?dns}"))]);
    run_test_trusting(CA_CERTIFICATE, async move |mut service| {
        assert_eq!(
            detect_with_tcp_resets(&mut service, tcp).await,
            format!("https://{HOST}:{https_port}/q")
        );
    });
}

#[test]
fn detection_falls_back_to_udp() {
    let (tcp, socket) = bind_udp_with_tcp_reserved();
    let port = socket.local_addr().unwrap().port();
    serve_udp(socket, Vec::new());
    run_test_trusting(CA_CERTIFICATE, async move |mut service| {
        assert_eq!(
            detect_with_tcp_resets(&mut service, tcp).await,
            format!("udp://{HOST}:{port}")
        );
    });
}

// Not every server takes the question of how else to ask it. One that turns it down is there to be asked all the same.
#[test]
fn detection_takes_a_server_that_refuses_to_say_how_else_to_ask_it() {
    let (tcp, socket) = bind_udp_with_tcp_reserved();
    let port = socket.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let mut buffer = [0u8; 512];
        while let Ok((length, peer)) = socket.recv_from(&mut buffer) {
            let mut response = Message::from_wire(&answer(&buffer[..length], &Vec::new())).unwrap();
            response.header.options.set_response_code(ResponseCode::REFUSED);
            let _ = socket.send_to(&response.to_wire().unwrap(), peer);
        }
    });
    run_test_trusting(CA_CERTIFICATE, async move |mut service| {
        assert_eq!(
            detect_with_tcp_resets(&mut service, tcp).await,
            format!("udp://{HOST}:{port}")
        );
    });
}

// Anyone on the way to a server that is asked in the clear can answer in its place.
#[test]
fn detection_only_takes_a_certificate_for_the_host_that_was_given() {
    let (tls_server, received_over_tls) = start_tls_dns_server(Vec::new());
    let port = tls_server.port();
    start_udp_dns_server(port, vec![designation(1, HOST, "dot", port, None)]);
    run_test_trusting(CA_CERTIFICATE, async move |mut service| {
        // The certificate is good for the name, but not for the address.
        assert_eq!(
            detect(&mut service, "127.0.0.1", port).await,
            format!("udp://127.0.0.1:{port}")
        );
        assert_eq!(received_over_tls.load(Ordering::Relaxed), 0);
    });
}

#[test]
fn detection_finds_nothing_at_a_host_that_does_not_answer() {
    let (tcp, _udp) = bind_udp_with_tcp_reserved();
    run_test_trusting(CA_CERTIFICATE, async move |mut service| {
        assert_eq!(detect_with_tcp_resets(&mut service, tcp).await, "");
    });
}

// NB: Only on Linux does the UI process look names up for the service, which is how the test answers for it.
#[cfg(target_os = "linux")]
#[test]
fn names_within_exceptions_are_looked_up_with_the_system_resolver() {
    let (server, heads) = start_https_dns_server(Vec::new());
    run_test_trusting(CA_CERTIFICATE, async move |mut service| {
        service.post(request_server_control::messages::SetDnsExceptions {
            domains: vec![ByteString(b"intranet.example".to_vec())],
        });
        service.post(request_server_control::messages::SetDnsOverHttpsServer {
            host_or_address: ByteString(HOST.as_bytes().to_vec()),
            port: server.port(),
            path: ByteString(b"/dns-query".to_vec()),
            validate_dnssec_locally: false,
        });
        let mut client = service.connect_client(RequestServer_SiteBinding::Unrestricted).await;
        client.post(request_server::messages::ResolveHost {
            lookup_id: 1,
            host: ByteString(b"wiki.intranet.example".to_vec()),
            cache_only: false,
            bypass_cache: false,
        });

        let mut looked_up_names = Vec::new();
        let addresses = service
            .handle_messages_until(
                client.wait_for(|message| match message {
                    request_client::Message::HostResolved(resolved) if resolved.lookup_id == 1 => {
                        Some(resolved.addresses)
                    }
                    _ => None,
                }),
                |service, message| {
                    let request_server_control_client::Message::ResolveHostWithSystemResolver(resolve) = message else {
                        return;
                    };
                    let addresses = if resolve.ipv6 {
                        Vec::new()
                    } else {
                        vec![ByteString(b"10.1.2.3".to_vec())]
                    };
                    service.post(request_server_control::messages::ResolvedHostWithSystemResolver {
                        resolution_id: resolve.resolution_id,
                        addresses: Some(addresses),
                        canonical_name: None,
                    });
                    looked_up_names.push(String::from_utf8_lossy(&resolve.host.0).into_owned());
                },
            )
            .await;
        assert_eq!(addresses.len(), 1);
        assert_eq!(addresses[0].0, b"10.1.2.3");
        assert!(looked_up_names.iter().all(|name| name == "wiki.intranet.example"));
        assert!(heads.lock().unwrap().is_empty());
    });
}
