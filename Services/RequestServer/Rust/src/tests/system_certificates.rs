/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::time::Duration;

use libhttp_rust::cache::CacheMode;
use libipc_rust::wire::ByteString;

use super::harness::{default_options, run_test, start_request, websocket_connect};
use super::scripted_http_server::ScriptedHttpServer;
use crate::ipc_types::{
    HTTP_CacheMode, HTTP_Cookie_IncludeCredentials, HTTP_Proxy, HTTP_ProxyConfiguration, HTTP_ProxyType,
    RequestServer_SiteBinding, request_server, request_server_control, request_server_control_client,
};
use crate::server::Options;

#[test]
fn connections_over_tls_wait_for_system_certificates() {
    let options = Options {
        waits_for_system_certificates: true,
        ..default_options()
    };
    run_test(options, async |mut service| {
        let mut client = service.connect_client(RequestServer_SiteBinding::Unrestricted).await;
        let tls_server = ScriptedHttpServer::start(|_| None);
        let plain_server = ScriptedHttpServer::start(|_| None);

        let connect = |id, server: &ScriptedHttpServer, scheme: &str, websocket_scheme: &str| {
            client.post(request_server::messages::StartRequest {
                cache_mode: HTTP_CacheMode(CacheMode::NoStore),
                include_credentials: HTTP_Cookie_IncludeCredentials::No,
                ..start_request(id, &server.url("/").replace("http:", scheme))
            });
            client.post(request_server::messages::WebsocketConnect {
                include_credentials: HTTP_Cookie_IncludeCredentials::No,
                ..websocket_connect(id, &server.url("/").replace("http:", websocket_scheme))
            });
        };
        connect(1, &tls_server, "https:", "wss:");
        connect(2, &plain_server, "http:", "ws:");
        plain_server.wait_for_connections(2).await;
        client.wait_until_messages_are_handled().await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(tls_server.connection_count(), 0);

        service.post(request_server_control::messages::SetSystemCertificates {
            roots: Vec::new(),
            intermediates: Vec::new(),
            disallowed: Vec::new(),
            knows_all_restrictions: true,
        });
        tls_server.wait_for_connections(2).await;
    });
}

#[test]
fn unavailable_system_certificates_are_asked_for_again() {
    let options = Options {
        waits_for_system_certificates: true,
        ..default_options()
    };
    let certificates = |knows_all_restrictions| request_server_control::messages::SetSystemCertificates {
        roots: Vec::new(),
        intermediates: Vec::new(),
        disallowed: Vec::new(),
        knows_all_restrictions,
    };
    run_test(options, async |mut service| {
        let mut client = service.connect_client(RequestServer_SiteBinding::Unrestricted).await;
        let server = ScriptedHttpServer::start(|_| None);
        let request = |request_id| request_server::messages::StartRequest {
            cache_mode: HTTP_CacheMode(CacheMode::NoStore),
            include_credentials: HTTP_Cookie_IncludeCredentials::No,
            ..start_request(request_id, &server.url("/").replace("http:", "https:"))
        };

        client.post(request(1));
        client.wait_until_messages_are_handled().await;
        service.post(certificates(false));
        server.wait_for_connections(1).await;

        client.post(request(2));
        service
            .wait_for(|message| {
                matches!(
                    message,
                    request_server_control_client::Message::NeedsSystemCertificates(_)
                )
                .then_some(())
            })
            .await;
        assert_eq!(server.connection_count(), 1);

        // An answer without certificates doesn't keep the request from connecting.
        service.post(certificates(false));
        server.wait_for_connections(2).await;

        let resolve_host = |cache_only| request_server::messages::ResolveHost {
            host: ByteString(b"localhost".to_vec()),
            cache_only,
            bypass_cache: false,
        };
        // A lookup only needs them to ask a DNS server over TLS.
        let lookup = client.call(resolve_host(false));
        client.answer(lookup).await;
        service.post(request_server_control::messages::SetDnsServer {
            host_or_address: ByteString(b"127.0.0.1".to_vec()),
            port: 853,
            use_tls: true,
            validate_dnssec_locally: false,
        });
        service.wait_until_messages_are_handled().await;
        // A request asks for them before the DNS server is asked for its host, even if the request itself needs none.
        client.post(request_server::messages::StartRequest {
            cache_mode: HTTP_CacheMode(CacheMode::NoStore),
            include_credentials: HTTP_Cookie_IncludeCredentials::No,
            ..start_request(3, &server.url("/"))
        });
        service
            .wait_for(|message| {
                matches!(
                    message,
                    request_server_control_client::Message::NeedsSystemCertificates(_)
                )
                .then_some(())
            })
            .await;
        service.post(certificates(false));
        server.wait_for_connections(3).await;
        // A lookup in the cache connects to nothing.
        let lookup = client.call(resolve_host(true));
        client.answer(lookup).await;
        let lookup = client.call(resolve_host(false));
        service
            .wait_for(|message| {
                matches!(
                    message,
                    request_server_control_client::Message::NeedsSystemCertificates(_)
                )
                .then_some(())
            })
            .await;
        let cached_lookup = client.call(resolve_host(true));
        assert!(!client.answer(cached_lookup).await.addresses.is_empty());

        // Nothing is looked up once a proxy is configured, even if that happens during the wait.
        service.post(request_server_control::messages::SetProxyConfiguration {
            proxy_configuration: HTTP_ProxyConfiguration {
                http_proxy: Some(HTTP_Proxy {
                    kind: HTTP_ProxyType::HTTP,
                    host: ByteString(b"127.0.0.1".to_vec()),
                    port: 8080,
                    userinfo: ByteString(Vec::new()),
                }),
                https_proxy: None,
                no_proxy: Vec::new(),
            },
        });
        service.post(certificates(true));
        assert!(client.answer(lookup).await.addresses.is_empty());
    });
}

#[test]
fn connections_stop_waiting_for_system_certificates_without_a_ui_process() {
    let options = Options {
        waits_for_system_certificates: true,
        ..default_options()
    };
    run_test(options, async |mut service| {
        let mut client = service.connect_client(RequestServer_SiteBinding::Unrestricted).await;
        let server = ScriptedHttpServer::start(|_| None);
        let request = |request_id| request_server::messages::StartRequest {
            cache_mode: HTTP_CacheMode(CacheMode::NoStore),
            include_credentials: HTTP_Cookie_IncludeCredentials::No,
            ..start_request(request_id, &server.url("/").replace("http:", "https:"))
        };

        client.post(request(1));
        client.wait_until_messages_are_handled().await;
        assert_eq!(server.connection_count(), 0);

        drop(service);
        server.wait_for_connections(1).await;

        client.post(request(2));
        server.wait_for_connections(2).await;
    });
}
