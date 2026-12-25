/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::sync::{Arc, Mutex};

use ak::time::UnixDateTime;
use libhttp_rust::cache::CacheMode;
use libipc_rust::wire::ByteString;

use super::certificate_exceptions::{
    CA_CERTIFICATE, HOST, SELF_SIGNED_A_CERTIFICATE, SELF_SIGNED_A_KEY, SELF_SIGNED_AND_NAME_MISMATCH,
    SELF_SIGNED_B_CERTIFICATE, SELF_SIGNED_B_KEY, connect_websocket, fingerprint_of, run_test_trusting, start_server,
};
use super::harness::{TestService, start_request};
use super::tls_server::{ApplicationProtocol, TlsServer};
use crate::ipc_types::{
    HTTP_CacheMode, HTTP_Cookie_IncludeCredentials, HTTP_Proxy, HTTP_ProxyConfiguration, HTTP_ProxyType,
    RequestServer_SiteBinding, Requests_NetworkError, request_server, request_server_control,
    request_server_control_client,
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
                    let port = request_line
                        .strip_prefix("CONNECT ")
                        .and_then(|rest| rest.split(' ').next()?.rsplit(':').next()?.parse().ok());
                    request_lines.lock().unwrap().push(request_line);
                    if let Some(port) = port {
                        stream.write_all(b"HTTP/1.1 200 OK\r\n\r\n");
                        stream.tunnel_to(port);
                    } else {
                        stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                    }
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

/// Fetches a URL, and returns the error of the request and the certificate that the UI process hears was refused.
async fn fetch(
    service: &mut TestService,
    url: &str,
) -> (
    Option<Requests_NetworkError>,
    Option<request_server_control_client::messages::RejectedCertificate>,
) {
    let mut client = service.connect_client(RequestServer_SiteBinding::Unrestricted).await;
    client.post(request_server::messages::StartRequest {
        cache_mode: HTTP_CacheMode(CacheMode::NoStore),
        include_credentials: HTTP_Cookie_IncludeCredentials::No,
        ..start_request(1, url)
    });
    let finished = client.wait_for_request_finished(1).await;

    // NB: The service answers this after the messages that it sent before.
    const CACHE_SIZE_ESTIMATION_ID: u64 = 1;
    service.post(request_server_control::messages::EstimateCacheSizeAccessedSince {
        cache_size_estimation_id: CACHE_SIZE_ESTIMATION_ID,
        since: UnixDateTime::epoch(),
    });
    let mut rejected_certificate = None;
    service
        .wait_for(|message| match message {
            request_server_control_client::Message::RejectedCertificate(rejected) => {
                rejected_certificate = Some(rejected);
                None
            }
            request_server_control_client::Message::EstimatedCacheSize(estimated)
                if estimated.cache_size_estimation_id == CACHE_SIZE_ESTIMATION_ID =>
            {
                Some(())
            }
            _ => None,
        })
        .await;
    (finished.network_error, rejected_certificate)
}

#[test]
fn trusted_root_certificates_apply_to_a_proxy() {
    run_test_trusting(SELF_SIGNED_A_CERTIFICATE, async |mut service| {
        let proxy = TlsProxy::start();
        proxy.use_in(&mut service).await;

        let (network_error, _) = fetch(&mut service, &format!("http://{HOST}/")).await;
        assert_eq!(network_error, None);
        assert_eq!(proxy.request_lines(), [format!("GET http://{HOST}/ HTTP/1.1")]);
    });
}

#[test]
fn bad_certificate_of_a_proxy_is_not_reported_as_that_of_the_site() {
    run_test_trusting(CA_CERTIFICATE, async |mut service| {
        let proxy = TlsProxy::start();
        proxy.use_in(&mut service).await;

        for scheme in ["https", "http"] {
            let (network_error, rejected_certificate) = fetch(&mut service, &format!("{scheme}://{HOST}/")).await;
            assert_eq!(network_error, Some(Requests_NetworkError::ProxyCertificateInvalid));
            assert!(rejected_certificate.is_none());
        }
        assert!(proxy.request_lines().is_empty());
    });
}

#[test]
fn certificate_exception_for_a_site_does_not_cover_a_proxy() {
    run_test_trusting(CA_CERTIFICATE, async |mut service| {
        let proxy = TlsProxy::start();
        proxy.use_in(&mut service).await;

        let fingerprint = fingerprint_of(SELF_SIGNED_A_CERTIFICATE);
        for (scheme, port) in [("https", 443), ("http", 80)] {
            service
                .trust_certificate(HOST, port, &fingerprint, SELF_SIGNED_AND_NAME_MISMATCH, "")
                .await;
            let (network_error, _) = fetch(&mut service, &format!("{scheme}://{HOST}/")).await;
            assert_eq!(network_error, Some(Requests_NetworkError::ProxyCertificateInvalid));
        }
        assert!(proxy.request_lines().is_empty());
    });
}

#[test]
fn certificate_exception_for_a_site_works_through_a_proxy() {
    run_test_trusting(SELF_SIGNED_A_CERTIFICATE, async |mut service| {
        let proxy = TlsProxy::start();
        proxy.use_in(&mut service).await;
        let site = start_server(SELF_SIGNED_B_CERTIFICATE, SELF_SIGNED_B_KEY);
        let url = format!("https://{HOST}:{}/", site.port());

        let (network_error, rejected_certificate) = fetch(&mut service, &url).await;
        assert_eq!(network_error, Some(Requests_NetworkError::SSLSelfSignedCertificate));
        let rejected = rejected_certificate.expect("the service tells the UI process of the certificate of the site");
        assert_eq!(rejected.host.0, HOST.as_bytes());
        assert_eq!(rejected.port, site.port());
        assert_eq!(rejected.errors, SELF_SIGNED_AND_NAME_MISMATCH);
        let fingerprint = fingerprint_of(SELF_SIGNED_B_CERTIFICATE);
        assert_eq!(rejected.fingerprint.0, fingerprint.as_bytes());

        service
            .trust_certificate(HOST, site.port(), &fingerprint, SELF_SIGNED_AND_NAME_MISMATCH, "")
            .await;
        let (network_error, rejected_certificate) = fetch(&mut service, &url).await;
        assert_eq!(network_error, None);
        assert!(rejected_certificate.is_none());
        assert!(connect_websocket(&mut service, &site).await);

        let request_lines = proxy.request_lines();
        assert_eq!(request_lines.len(), 3);
        let connect = format!("CONNECT {HOST}:{} HTTP/1.1", site.port());
        assert!(request_lines.iter().all(|line| *line == connect), "{request_lines:?}");
    });
}
