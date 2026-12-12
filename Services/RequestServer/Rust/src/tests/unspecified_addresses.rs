/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use libhttp_rust::cache::CacheMode;
use libipc_rust::wire::ByteString;
use tokio::net::TcpListener;

use super::certificate_exceptions::{CA_CERTIFICATE, DEVICE_NAME_CERTIFICATE, DEVICE_NAME_KEY, run_test_trusting};
use super::harness::{TestService, default_options, run_test, start_request, wire_url};
use super::tls_server::{ApplicationProtocol, TlsServer};
use crate::ipc_types::{
    HTTP_CacheMode, HTTP_Cookie_IncludeCredentials, HTTP_Cookie_SameSiteContext, HTTP_Cookie_SameSiteStatus,
    RequestServer_SiteBinding, Requests_NetworkError, request_client, request_server, request_server_control,
};
use crate::request::addresses_to_connect_to;

/// Answers every A query with 0.0.0.0 and every AAAA query with ::, as resolvers that block names do.
fn start_blocking_dns_server() -> u16 {
    let socket = std::net::UdpSocket::bind("127.0.0.1:0").expect("a UDP port");
    let port = socket.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let mut buffer = [0u8; 512];
        while let Ok((length, peer)) = socket.recv_from(&mut buffer) {
            let query = &buffer[..length];
            if length < 12 {
                continue;
            }
            let mut end = 12;
            while end < length && query[end] != 0 {
                end += usize::from(query[end]) + 1;
            }
            let question_end = end + 5;
            if question_end > length {
                continue;
            }
            let record_type = u16::from_be_bytes([query[end + 1], query[end + 2]]);
            let mut response = query[..question_end].to_vec();
            response[2] = 0x81;
            response[3] = 0x80;
            response[6] = 0;
            response[7] = u8::from(record_type == 1 || record_type == 28);
            response[8..12].fill(0);
            if record_type == 1 {
                response.extend_from_slice(&[0xC0, 0x0C, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4, 0, 0, 0, 0]);
            } else if record_type == 28 {
                response.extend_from_slice(&[0xC0, 0x0C, 0, 28, 0, 1, 0, 0, 0, 60, 0, 16]);
                response.extend_from_slice(&[0; 16]);
            }
            let _ = socket.send_to(&response, peer);
        }
    });
    port
}

/// A local service, which accepts connections and never answers. Counts the connections it accepts.
struct SilentLocalService {
    port: u16,
    accepted: Rc<Cell<usize>>,
}

impl SilentLocalService {
    async fn start() -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0))
            .await
            .expect("a local port to listen on");
        let port = listener.local_addr().expect("the address of the listener").port();
        let accepted = Rc::new(Cell::new(0));
        let accepted_by_listener = accepted.clone();
        tokio::task::spawn_local(async move {
            let mut sockets = Vec::new();
            while let Ok((socket, _)) = listener.accept().await {
                accepted_by_listener.set(accepted_by_listener.get() + 1);
                sockets.push(socket);
            }
        });
        Self { port, accepted }
    }
}

fn use_blocking_dns_server(service: &mut TestService) {
    service.post(request_server_control::messages::SetDnsServer {
        host_or_address: ByteString(b"127.0.0.1".to_vec()),
        port: start_blocking_dns_server(),
        use_tls: false,
        validate_dnssec_locally: false,
    });
}

// A connection to an unspecified address reaches a service on this machine, which might never answer. A name that
// resolves only to such addresses must fail without connecting anywhere.
#[test]
fn request_to_a_name_that_resolves_to_unspecified_addresses_connects_nowhere() {
    run_test(default_options(), async |mut service| {
        let local_service = SilentLocalService::start().await;
        use_blocking_dns_server(&mut service);

        let mut client = service.connect_client(RequestServer_SiteBinding::Unrestricted).await;
        client.post(request_server::messages::StartRequest {
            include_credentials: HTTP_Cookie_IncludeCredentials::No,
            ..start_request(1, &format!("http://blocked.test:{}/", local_service.port))
        });
        let finished = client.wait_for_request_finished(1).await;

        assert_eq!(finished.network_error, Some(Requests_NetworkError::UnableToConnect));
        assert_eq!(local_service.accepted.get(), 0);
    });
}

#[test]
fn websocket_to_a_name_that_resolves_to_unspecified_addresses_connects_nowhere() {
    run_test(default_options(), async |mut service| {
        let local_service = SilentLocalService::start().await;
        use_blocking_dns_server(&mut service);

        let mut client = service.connect_client(RequestServer_SiteBinding::Unrestricted).await;
        client.post(request_server::messages::WebsocketConnect {
            websocket_id: 1,
            url: wire_url(&format!("ws://blocked.test:{}/", local_service.port)),
            network_isolation_key: None,
            origin: ByteString(b"http://blocked.test".to_vec()),
            protocols: Vec::new(),
            extensions: Vec::new(),
            additional_request_headers: Vec::new(),
            originating_page_id: 0,
            same_site_context: HTTP_Cookie_SameSiteContext {
                status: HTTP_Cookie_SameSiteStatus::CrossSite,
                is_top_level_navigation: false,
                is_safe_method: false,
            },
            include_credentials: HTTP_Cookie_IncludeCredentials::No,
            web_request_type: ByteString(Vec::new()),
            web_request_document_url: None,
            web_request_document_namespace_id: None,
            web_request_document_local_id: None,
        });
        let connected = client
            .wait_for(|message| match message {
                request_client::Message::WebsocketConnected(connected) if connected.websocket_id == 1 => Some(true),
                request_client::Message::WebsocketErrored(errored) if errored.websocket_id == 1 => Some(false),
                _ => None,
            })
            .await;

        assert!(!connected);
        assert_eq!(local_service.accepted.get(), 0);
    });
}

#[test]
fn only_names_lose_their_unspecified_addresses() {
    let addresses = || {
        ["0.0.0.0", "192.0.2.1", "::", "::ffff:0.0.0.0", "2001:db8::1"]
            .map(|address| address.parse().expect("an IP address"))
            .to_vec()
    };
    assert_eq!(
        addresses_to_connect_to("blocked.test", addresses()),
        ["192.0.2.1", "2001:db8::1"]
    );
    assert_eq!(addresses_to_connect_to("0.0.0.0", addresses()).len(), 5);
    assert_eq!(addresses_to_connect_to("[::]", addresses()).len(), 5);
}

// An alternative service whose name resolves only to unspecified addresses is given up on, as one that cannot be
// connected to is, so the request and the ones after it go to the origin.
#[test]
fn alternative_service_that_resolves_to_unspecified_addresses_falls_back_to_the_origin() {
    run_test_trusting(CA_CERTIFICATE, async |mut service| {
        use_blocking_dns_server(&mut service);
        let requests = Arc::new(AtomicUsize::new(0));
        let server = TlsServer::start(
            DEVICE_NAME_CERTIFICATE,
            DEVICE_NAME_KEY,
            ApplicationProtocol::Unnegotiated,
            {
                let requests = requests.clone();
                move |stream| {
                    if stream.read_request_head().is_none() {
                        return;
                    }
                    requests.fetch_add(1, Ordering::Relaxed);
                    stream.write_all(
                        b"HTTP/1.1 200 OK\r\n\
                      Alt-Svc: h3=\"blocked.example:443\"\r\n\
                      Content-Length: 0\r\n\
                      Connection: close\r\n\
                      \r\n",
                    );
                }
            },
        );

        let mut client = service.connect_client(RequestServer_SiteBinding::Unrestricted).await;
        for request_id in 1..=3 {
            client.post(request_server::messages::StartRequest {
                cache_mode: HTTP_CacheMode(CacheMode::NoStore),
                include_credentials: HTTP_Cookie_IncludeCredentials::No,
                ..start_request(request_id, &format!("https://device.test:{}/", server.port()))
            });
            let finished = client.wait_for_request_finished(request_id).await;
            assert_eq!(finished.network_error, None);
        }
        assert_eq!(requests.load(Ordering::Relaxed), 3);
    });
}
