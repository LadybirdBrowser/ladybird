/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::cell::Cell;
use std::rc::Rc;

use libhttp_rust::cache::CacheMode;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use super::harness::{TestClient, TestService, default_options, network_isolation_key, run_test, start_request};
use crate::ipc_types::{
    HTTP_CacheMode, HTTP_Cookie_IncludeCredentials, RequestServer_IsPrivate, RequestServer_SiteBinding, request_server,
    request_server_control,
};

const SITE: &str = "http://127.0.0.1";

/// A local HTTP/1.1 server that answers every request on a connection and keeps the connection open, and counts the
/// connections that it accepts.
struct KeepAliveServer {
    port: u16,
    connection_count: Rc<Cell<usize>>,
    accept_task: tokio::task::JoinHandle<()>,
}

impl KeepAliveServer {
    async fn start() -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0))
            .await
            .expect("a local port to listen on");
        let port = listener.local_addr().expect("the address of the listener").port();
        let connection_count = Rc::new(Cell::new(0));

        let count = connection_count.clone();
        let accept_task = tokio::task::spawn_local(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                count.set(count.get() + 1);
                tokio::task::spawn_local(async move {
                    let mut received = Vec::new();
                    let mut buffer = [0; 4096];
                    loop {
                        while let Some(head_end) = received.windows(4).position(|window| window == b"\r\n\r\n") {
                            received.drain(..head_end + 4);
                            let response = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nhi";
                            if socket.write_all(response).await.is_err() {
                                return;
                            }
                        }
                        match socket.read(&mut buffer).await {
                            Ok(0) | Err(_) => return,
                            Ok(byte_count) => received.extend_from_slice(&buffer[..byte_count]),
                        }
                    }
                });
            }
        });

        Self {
            port,
            connection_count,
            accept_task,
        }
    }

    fn url(&self) -> String {
        format!("{SITE}:{}/", self.port)
    }
}

impl Drop for KeepAliveServer {
    fn drop(&mut self) {
        self.accept_task.abort();
    }
}

async fn connect_client_to_site(service: &mut TestService, is_private: RequestServer_IsPrivate) -> TestClient {
    let client = service
        .connect_client_with_privacy(RequestServer_SiteBinding::Bound, is_private)
        .await;
    service
        .bind_client_to_site(client.id, SITE, Some(SITE), true, true)
        .await;
    client
}

async fn fetch(client: &mut TestClient, request_id: u64, url: &str) {
    client.post(request_server::messages::StartRequest {
        cache_mode: HTTP_CacheMode(CacheMode::NoStore),
        include_credentials: HTTP_Cookie_IncludeCredentials::No,
        network_isolation_key: Some(network_isolation_key(SITE, Some(SITE))),
        ..start_request(request_id, url)
    });
    let finished = client.wait_for_request_finished(request_id).await;
    assert_eq!(finished.network_error, None);
}

/// Has two clients that connect as `is_private` says fetch from one server, one after the other, and returns how many
/// connections the server accepted.
async fn connections_for_two_clients(service: &mut TestService, is_private: [RequestServer_IsPrivate; 2]) -> usize {
    let server = KeepAliveServer::start().await;
    let mut first = connect_client_to_site(service, is_private[0]).await;
    let mut second = connect_client_to_site(service, is_private[1]).await;
    fetch(&mut first, 1, &server.url()).await;
    fetch(&mut second, 1, &server.url()).await;
    server.connection_count.get()
}

// The clients of a process for one top-level site share their connections, as a document that a navigation client
// fetched does with the requests of the client that renders it.
#[test]
fn clients_of_a_site_process_share_connections() {
    run_test(default_options(), async |mut service| {
        service.post(request_server_control::messages::SetTopLevelSite {
            top_level_site: SITE.into(),
        });
        let connections = connections_for_two_clients(&mut service, [RequestServer_IsPrivate::No; 2]).await;
        assert_eq!(connections, 1);
    });
}

// A process that serves any site keeps the connections of its clients apart, as they may be under different top-level
// sites.
#[test]
fn clients_of_a_process_for_any_site_keep_connections_apart() {
    run_test(default_options(), async |mut service| {
        let connections = connections_for_two_clients(&mut service, [RequestServer_IsPrivate::No; 2]).await;
        assert_eq!(connections, 2);
    });
}

#[test]
fn private_clients_of_a_site_process_share_no_connections_with_others() {
    run_test(default_options(), async |mut service| {
        service.post(request_server_control::messages::SetTopLevelSite {
            top_level_site: SITE.into(),
        });
        let connections = connections_for_two_clients(
            &mut service,
            [RequestServer_IsPrivate::No, RequestServer_IsPrivate::Yes],
        )
        .await;
        assert_eq!(connections, 2);
    });
}
