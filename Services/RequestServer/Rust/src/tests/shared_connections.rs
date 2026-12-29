/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use libhttp_rust::cache::CacheMode;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::{mpsc, oneshot};

use super::alternative_services::serve_every_request;
use super::certificate_exceptions::{CA_CERTIFICATE, DEVICE_NAME_CERTIFICATE, DEVICE_NAME_KEY, options_trusting};
use super::cookie_responses::{
    adopt, answer_cookie_request, designate_request_adopter, disconnect, take_cookie_request,
};
use super::harness::{
    POLL_INTERVAL, TemporaryDirectory, TestClient, TestService, default_options, network_isolation_key, run_test,
    start_request, wire_url,
};
use super::scripted_http_server::ScriptedHttpServer;
use super::tls_server::{ApplicationProtocol, TlsServer, TlsStream};
use crate::curl::Easy;
use crate::curl_sys::{CURL_CONNECT_ONLY_REUSABLE, CURLE_OK, CURLOPT_CONNECT_ONLY};
use crate::ipc_types::{
    HTTP_CacheMode, HTTP_Cookie_IncludeCredentials as Credentials, RequestServer_CacheLevel,
    RequestServer_IsPrivate as Private, RequestServer_SiteBinding as Binding, request_server, request_server_control,
};

const SITE: &str = "http://127.0.0.1";
const OTHER: &str = "https://other.example";

struct KeepAliveServer {
    port: u16,
    accepted: Rc<Cell<usize>>,
    held: mpsc::UnboundedReceiver<oneshot::Sender<()>>,
    accept_task: tokio::task::JoinHandle<()>,
}

impl KeepAliveServer {
    async fn start() -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let accepted = Rc::new(Cell::new(0));
        let count = accepted.clone();
        let (hold, held) = mpsc::unbounded_channel();
        let accept_task = tokio::task::spawn_local(async move {
            let mut connections = tokio::task::JoinSet::new();
            while let Ok((mut socket, _)) = listener.accept().await {
                count.set(count.get() + 1);
                let hold = hold.clone();
                connections.spawn_local(async move {
                    let mut received = Vec::new();
                    let mut buffer = [0; 4096];
                    while let Ok(n @ 1..) = socket.read(&mut buffer).await {
                        received.extend_from_slice(&buffer[..n]);
                        while let Some(end) = received.windows(4).position(|window| window == b"\r\n\r\n") {
                            let held = received.starts_with(b"GET /hold");
                            received.drain(..end + 4);
                            if socket
                                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nh")
                                .await
                                .is_err()
                            {
                                return;
                            }
                            if held {
                                let (release, wait) = oneshot::channel();
                                if hold.send(release).is_err() || wait.await.is_err() {
                                    return;
                                }
                            }
                            if socket.write_all(b"i").await.is_err() {
                                return;
                            }
                        }
                    }
                });
            }
        });
        Self {
            port,
            accepted,
            held,
            accept_task,
        }
    }

    fn url(&self) -> String {
        format!("{SITE}:{}/", self.port)
    }

    async fn next_response(&mut self) -> oneshot::Sender<()> {
        self.held.recv().await.unwrap()
    }
}

impl Drop for KeepAliveServer {
    fn drop(&mut self) {
        self.accept_task.abort();
    }
}

async fn bind(service: &mut TestService, site: &str, private: Private) -> TestClient {
    let client = service.connect_client_with_privacy(Binding::Bound, private).await;
    service
        .bind_client_to_site(client.id, site, Some(SITE), true, true)
        .await;
    client
}

fn request(id: u64, url: &str, site: Option<&str>) -> request_server::messages::StartRequest {
    request_server::messages::StartRequest {
        cache_mode: HTTP_CacheMode(CacheMode::NoStore),
        include_credentials: Credentials::No,
        network_isolation_key: site.map(|s| network_isolation_key(s, Some(SITE))),
        ..start_request(id, url)
    }
}

fn preconnect(id: u64, url: &str, include_credentials: Credentials) -> request_server::messages::EnsureConnection {
    request_server::messages::EnsureConnection {
        request_id: id,
        url: wire_url(url),
        cache_level: RequestServer_CacheLevel::CreateConnection,
        include_credentials,
    }
}

/// Whether requests can use the connections of preconnects, which takes our patch to curl.
fn curl_reuses_preconnected_connections() -> bool {
    let easy = Easy::new().expect("an easy handle");
    easy.set_long(CURLOPT_CONNECT_ONLY, CURL_CONNECT_ONLY_REUSABLE) == CURLE_OK
}

async fn finish(client: &mut TestClient, id: u64) {
    assert_eq!(client.wait_for_request_finished(id).await.network_error, None);
}

fn check_connection_limit(dedicated: bool) {
    run_test(default_options(), async move |mut service| {
        if dedicated {
            service.post(request_server_control::messages::SetTopLevelSite {
                top_level_site: SITE.into(),
            });
        }
        let mut server = KeepAliveServer::start().await;
        let mut clients = Vec::new();
        for i in 0..40 {
            let client = bind(&mut service, SITE, Private::No).await;
            client.post(request(1, &format!("{}hold/{i}", server.url()), Some(SITE)));
            clients.push(client);
        }
        let mut held = Vec::new();
        for _ in 0..6 {
            held.push(server.next_response().await);
        }
        let other = KeepAliveServer::start().await;
        clients[0].post(request(2, &other.url(), Some(SITE)));
        finish(&mut clients[0], 2).await;
        assert_eq!(server.accepted.get(), 6);
        held.pop().unwrap().send(()).unwrap();
        for _ in 6..clients.len() {
            server.next_response().await.send(()).unwrap();
        }
        for response in held {
            response.send(()).unwrap();
        }
        for client in &mut clients {
            finish(client, 1).await;
        }
        assert_eq!(server.accepted.get(), 6);
    });
}

#[test]
fn site_process_shares_the_connection_limit() {
    check_connection_limit(true);
}

#[test]
fn any_site_process_shares_the_connection_limit() {
    check_connection_limit(false);
}

#[test]
fn navigation_and_frame_reuse_a_connection_until_the_last_client_disconnects() {
    run_test(default_options(), async |mut service| {
        let server = KeepAliveServer::start().await;
        let mut navigation = bind(&mut service, SITE, Private::No).await;
        let mut frame = service.connect_client(Binding::Bound).await;
        service
            .bind_client_to_site(frame.id, SITE, Some(OTHER), false, false)
            .await;
        navigation.post(request(1, &server.url(), Some(SITE)));
        finish(&mut navigation, 1).await;
        disconnect(&mut service, navigation).await;
        let mut subresource = request(1, &server.url(), Some(SITE));
        subresource.network_isolation_key = Some(network_isolation_key(SITE, Some(OTHER)));
        frame.post(subresource);
        finish(&mut frame, 1).await;
        assert_eq!(server.accepted.get(), 1);
        frame.post(request(2, &server.url(), None));
        finish(&mut frame, 2).await;
        assert_eq!(server.accepted.get(), 1);
        disconnect(&mut service, frame).await;
        let mut replacement = bind(&mut service, SITE, Private::No).await;
        replacement.post(request(1, &server.url(), Some(SITE)));
        finish(&mut replacement, 1).await;
        assert_eq!(server.accepted.get(), 2);
    });
}

#[test]
fn only_bound_clients_of_the_same_site_and_privacy_share_connections() {
    run_test(default_options(), async |mut service| {
        let server = KeepAliveServer::start().await;
        let mut first = bind(&mut service, SITE, Private::No).await;
        let mut other = bind(&mut service, OTHER, Private::No).await;
        let mut private = bind(&mut service, SITE, Private::Yes).await;
        let mut unrestricted = service.connect_client(Binding::Unrestricted).await;
        let mut unbound = service.connect_client(Binding::Bound).await;
        for (client, site) in [
            (&mut first, Some(SITE)),
            (&mut other, Some(OTHER)),
            (&mut private, Some(SITE)),
            (&mut unrestricted, Some(SITE)),
            (&mut unbound, None),
        ] {
            client.post(request(1, &server.url(), site));
            finish(client, 1).await;
        }
        assert_eq!(server.accepted.get(), 5);
        service
            .bind_client_to_site(first.id, OTHER, Some(SITE), true, true)
            .await;
        first.post(request(2, &server.url(), Some(OTHER)));
        finish(&mut first, 2).await;
        assert_eq!(server.accepted.get(), 5);
        first.post(request(3, &server.url(), None));
        finish(&mut first, 3).await;
        assert_eq!(server.accepted.get(), 6);
    });
}

#[test]
fn credentials_select_separate_connections_even_for_one_client() {
    run_test(default_options(), async |mut service| {
        let server = KeepAliveServer::start().await;
        let mut client = bind(&mut service, SITE, Private::No).await;
        client.post(request(1, &server.url(), Some(SITE)));
        finish(&mut client, 1).await;
        let mut credentialed = request(2, &server.url(), Some(SITE));
        credentialed.include_credentials = Credentials::Yes;
        client.post(credentialed);
        let lookup = take_cookie_request(&mut service).await;
        answer_cookie_request(lookup.1);
        finish(&mut client, 2).await;
        assert_eq!(server.accepted.get(), 2);
    });
}

#[test]
fn adopted_response_survives_the_navigation_client() {
    run_test(default_options(), async |mut service| {
        let mut server = KeepAliveServer::start().await;
        let mut source = bind(&mut service, SITE, Private::No).await;
        let mut target = bind(&mut service, SITE, Private::No).await;
        source.read_no_bodies();
        source.post(request_server::messages::StartRequest {
            create_transfer_lease: true,
            ..request(1, &format!("{}hold", server.url()), Some(SITE))
        });
        let release = server.next_response().await;
        source.wait_for_headers(1).await;
        designate_request_adopter(&mut service, &source, 1, target.id).await;
        adopt(&target, &source, 1, 2, false, None);
        source.wait_for_request_to_be_transferred(1).await;
        drop(source);
        release.send(()).unwrap();
        finish(&mut target, 2).await;
        assert_eq!(target.read_whole_body(2).await, b"hi");
        target.post(request(3, &server.url(), Some(SITE)));
        finish(&mut target, 3).await;
        assert_eq!(server.accepted.get(), 1);
    });
}

#[test]
fn canceling_a_queued_and_an_active_request_allows_the_next_client_to_proceed() {
    run_test(default_options(), async |mut service| {
        let mut server = KeepAliveServer::start().await;
        let mut clients = Vec::new();
        let mut held = Vec::new();
        for _ in 0..6 {
            let client = bind(&mut service, SITE, Private::No).await;
            client.post(request(1, &format!("{}hold", server.url()), Some(SITE)));
            held.push(server.next_response().await);
            clients.push(client);
        }
        let mut next = bind(&mut service, SITE, Private::No).await;
        next.post(request(1, &format!("{}hold", server.url()), Some(SITE)));
        next.stop_request(1).await;
        next.post(request(2, &server.url(), None));
        clients[0].stop_request(1).await;
        finish(&mut next, 2).await;
        assert_eq!(server.accepted.get(), 7);
        assert!(server.held.is_empty());
    });
}

#[test]
fn preconnect_waits_for_a_credentialed_connection_and_disconnect_frees_it() {
    run_test(default_options(), async |mut service| {
        let server = ScriptedHttpServer::start(|_| None);
        let holder = bind(&mut service, SITE, Private::No).await;
        for id in 1..=6 {
            holder.post(request_server::messages::StartRequest {
                include_credentials: Credentials::Yes,
                ..request(id, &server.url(&format!("/{id}")), Some(SITE))
            });
            let lookup = take_cookie_request(&mut service).await;
            answer_cookie_request(lookup.1);
        }
        server.wait_for_requests(6).await;
        let mut next = bind(&mut service, SITE, Private::No).await;
        next.post(preconnect(1, &server.url("/"), Credentials::Yes));
        let other = KeepAliveServer::start().await;
        next.post(request(2, &other.url(), None));
        finish(&mut next, 2).await;
        assert_eq!(server.connection_count(), 6);
        disconnect(&mut service, holder).await;
        server.wait_for_connections(7).await;
        assert_eq!(server.received_request_count(), 6);
    });
}

/// Long enough for the service to notice what has already happened on a loopback connection.
const SETTLE_TIME: Duration = Duration::from_millis(100);

#[test]
fn request_uses_the_connection_of_a_preconnect_with_the_same_credentials() {
    run_test(default_options(), async |mut service| {
        if !curl_reuses_preconnected_connections() {
            return;
        }
        let server = KeepAliveServer::start().await;
        let mut client = bind(&mut service, SITE, Private::No).await;
        client.post(preconnect(1, &server.url(), Credentials::No));
        while server.accepted.get() < 1 {
            tokio::time::sleep(POLL_INTERVAL).await;
        }
        tokio::time::sleep(SETTLE_TIME).await;

        // A preconnect to where a connection is open already does not make another.
        client.post(preconnect(2, &server.url(), Credentials::No));
        client.post(request(3, &server.url(), Some(SITE)));
        finish(&mut client, 3).await;
        assert_eq!(server.accepted.get(), 1);

        let mut credentialed = request(4, &server.url(), Some(SITE));
        credentialed.include_credentials = Credentials::Yes;
        client.post(credentialed);
        let lookup = take_cookie_request(&mut service).await;
        answer_cookie_request(lookup.1);
        finish(&mut client, 4).await;
        assert_eq!(server.accepted.get(), 2);
    });
}

fn serve_http1_requests(stream: &mut TlsStream) {
    while stream.read_request_head().is_some() {
        if !stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nhi") {
            return;
        }
    }
}

/// Preconnects to a TLS server and makes two requests to it, at once or when the connection is ready, and checks that
/// it all happens over one connection.
fn check_preconnect_over_tls(
    application_protocol: ApplicationProtocol,
    serve: fn(&mut TlsStream),
    waits_for_connection: bool,
) {
    let directory = TemporaryDirectory::new("shared-connections");
    let mut options = options_trusting(Some(CA_CERTIFICATE), &directory);
    options.curl_wakes_all_pending_transfers = true;
    run_test(options, async move |mut service| {
        if !curl_reuses_preconnected_connections() {
            return;
        }
        let connections = Arc::new(AtomicUsize::new(0));
        let server = TlsServer::start(DEVICE_NAME_CERTIFICATE, DEVICE_NAME_KEY, application_protocol, {
            let connections = connections.clone();
            move |stream| {
                connections.fetch_add(1, Ordering::Relaxed);
                serve(stream);
            }
        });
        let url = format!("https://device.test:{}/", server.port());

        let mut client = service.connect_client(Binding::Unrestricted).await;
        client.post(preconnect(1, &url, Credentials::No));
        if waits_for_connection {
            while connections.load(Ordering::Relaxed) < 1 {
                tokio::time::sleep(POLL_INTERVAL).await;
            }
            tokio::time::sleep(SETTLE_TIME).await;
        }
        for id in 2..=3 {
            client.post(request(id, &url, None));
            finish(&mut client, id).await;
        }
        assert_eq!(connections.load(Ordering::Relaxed), 1);
    });
}

#[test]
fn request_uses_the_http2_connection_of_a_preconnect() {
    check_preconnect_over_tls(
        ApplicationProtocol::Http2,
        |stream| serve_every_request(stream, &[]),
        true,
    );
}

#[test]
fn request_waits_for_the_http2_connection_of_a_preconnect() {
    check_preconnect_over_tls(
        ApplicationProtocol::Http2,
        |stream| serve_every_request(stream, &[]),
        false,
    );
}

#[test]
fn request_uses_the_http1_connection_of_a_preconnect_over_tls() {
    check_preconnect_over_tls(ApplicationProtocol::Unnegotiated, serve_http1_requests, true);
}

#[test]
fn request_waits_for_the_http1_connection_of_a_preconnect_over_tls() {
    check_preconnect_over_tls(ApplicationProtocol::Unnegotiated, serve_http1_requests, false);
}
