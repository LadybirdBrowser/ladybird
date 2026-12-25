/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::sync::{Arc, Mutex};

use libhttp_rust::cache::CacheMode;
use libipc_rust::wire::ByteString;

use super::certificate_exceptions::{HOST, SELF_SIGNED_A_CERTIFICATE, SELF_SIGNED_A_KEY, run_test_trusting};
use super::harness::{TestService, start_request};
use super::tls_server::{ApplicationProtocol, TlsServer};
use crate::ipc_types::{
    HTTP_CacheMode, HTTP_Cookie_IncludeCredentials, HTTP_Proxy, HTTP_ProxyConfiguration, HTTP_ProxyType,
    RequestServer_SiteBinding, Requests_NetworkError, request_server, request_server_control,
};

/// An HTTPS proxy on 127.0.0.1, which SELF_SIGNED_A names.
struct TlsProxy {
    server: TlsServer,
    /// The first line of each request that a client made of the proxy.
    request_lines: Arc<Mutex<Vec<String>>>,
}

impl TlsProxy {
    fn start() -> Self {
        let request_lines = Arc::new(Mutex::new(Vec::new()));
        let server = TlsServer::start(
            SELF_SIGNED_A_CERTIFICATE,
            SELF_SIGNED_A_KEY,
            ApplicationProtocol::Unnegotiated,
            {
                let request_lines = request_lines.clone();
                move |stream| {
                    let Some(head) = stream.read_request_head() else {
                        return;
                    };
                    let request_line = head.lines().next().unwrap_or_default().to_owned();
                    request_lines.lock().unwrap().push(request_line);
                    stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                }
            },
        );
        Self { server, request_lines }
    }

    /// Has the service use the proxy, and waits until it does.
    async fn use_in(&self, service: &mut TestService) {
        let proxy = || {
            Some(HTTP_Proxy {
                kind: HTTP_ProxyType::HTTPS,
                host: ByteString(b"127.0.0.1".to_vec()),
                port: self.server.port(),
                userinfo: ByteString(Vec::new()),
            })
        };
        service.post(request_server_control::messages::SetProxyConfiguration {
            proxy_configuration: HTTP_ProxyConfiguration {
                http_proxy: proxy(),
                https_proxy: proxy(),
                no_proxy: Vec::new(),
            },
        });
        service.wait_until_messages_are_handled().await;
    }

    fn request_lines(&self) -> Vec<String> {
        self.request_lines.lock().unwrap().clone()
    }
}

/// Fetches a URL, and returns the error of the request.
async fn fetch(service: &mut TestService, url: &str) -> Option<Requests_NetworkError> {
    let mut client = service.connect_client(RequestServer_SiteBinding::Unrestricted).await;
    client.post(request_server::messages::StartRequest {
        cache_mode: HTTP_CacheMode(CacheMode::NoStore),
        include_credentials: HTTP_Cookie_IncludeCredentials::No,
        ..start_request(1, url)
    });
    client.wait_for_request_finished(1).await.network_error
}

#[test]
fn trusted_root_certificates_apply_to_a_proxy() {
    run_test_trusting(SELF_SIGNED_A_CERTIFICATE, async |mut service| {
        let proxy = TlsProxy::start();
        proxy.use_in(&mut service).await;

        let network_error = fetch(&mut service, &format!("http://{HOST}/")).await;
        assert_eq!(network_error, None);
        assert_eq!(proxy.request_lines(), [format!("GET http://{HOST}/ HTTP/1.1")]);
    });
}
