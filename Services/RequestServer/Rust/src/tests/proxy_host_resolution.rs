/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libhttp_rust::cache::CacheMode;
use libipc_rust::wire::ByteString;

use super::harness::{TestClient, TestHttpServer, TestService, default_options, run_test, start_request};
use crate::ipc_types::{
    HTTP_CacheMode, HTTP_Cookie_IncludeCredentials, HTTP_Proxy, HTTP_Proxy_Type, HTTP_ProxyConfiguration,
    RequestServer_SiteBinding, request_server, request_server_control, request_server_control_client,
};

/// Sets the proxy of the service, and waits until the service uses it. The service reads what the UI process sends and
/// what a client sends on a thread apiece, so a request that a client starts next could otherwise get there first.
async fn set_http_proxy(service: &mut TestService, proxy: Option<(&str, u16)>) {
    service.post(request_server_control::messages::SetProxyConfiguration {
        proxy_configuration: HTTP_ProxyConfiguration {
            http_proxy: proxy.map(|(host, port)| HTTP_Proxy {
                r#type: HTTP_Proxy_Type::HTTP,
                host: ByteString(host.as_bytes().to_vec()),
                port,
                userinfo: ByteString(Vec::new()),
            }),
            https_proxy: None,
            no_proxy: Vec::new(),
        },
    });
    service.wait_until_messages_are_handled().await;
}

/// Starts a request, and returns whether the service has the UI process look a name up before it asks for the
/// cookies of the request, which it does once it knows where to connect to.
async fn looks_a_name_up_to_connect(
    service: &mut TestService,
    client: &TestClient,
    request_id: u64,
    url: &str,
) -> bool {
    client.post(request_server::messages::StartRequest {
        cache_mode: HTTP_CacheMode(CacheMode::NoStore),
        ..start_request(request_id, url)
    });
    service
        .wait_for(|message| match message {
            request_server_control_client::Message::ResolveHostWithSystemResolver(_) => Some(true),
            request_server_control_client::Message::RetrieveHttpCookie(retrieve)
                if retrieve.client_id == client.id && retrieve.url == super::harness::wire_url(url) =>
            {
                Some(false)
            }
            _ => None,
        })
        .await
}

#[test]
fn no_proxy_needs_no_lookup_or_pin() {
    run_test(default_options(), async |mut service| {
        let client = service.connect_client(RequestServer_SiteBinding::Unrestricted).await;
        set_http_proxy(&mut service, None).await;
        assert!(!looks_a_name_up_to_connect(&mut service, &client, 1, "http://127.0.0.1:2/").await);
    });
}

#[test]
fn loopback_hosts_use_no_proxy() {
    run_test(default_options(), async |mut service| {
        let client = service.connect_client(RequestServer_SiteBinding::Unrestricted).await;
        set_http_proxy(&mut service, Some(("proxy.example", 3128))).await;
        let urls = [
            "http://127.0.0.1:2/",
            "http://[::1]:2/",
            "http://localhost:2/",
            "http://a.localhost:2/",
        ];
        for (request_id, url) in (1..).zip(urls) {
            assert!(
                !looks_a_name_up_to_connect(&mut service, &client, request_id, url).await,
                "{url}"
            );
        }
    });
}

#[test]
fn proxy_given_as_an_address_needs_no_lookup_or_pin() {
    run_test(default_options(), async |mut service| {
        let client = service.connect_client(RequestServer_SiteBinding::Unrestricted).await;
        let mut request_id = 0;
        for host in ["192.0.2.1", "::1", "fe80::1%eth0", "fe80::1%25eth0"] {
            set_http_proxy(&mut service, Some((host, 3128))).await;
            request_id += 1;
            assert!(
                !looks_a_name_up_to_connect(&mut service, &client, request_id, "http://origin.example/").await,
                "{host}"
            );
        }
    });
}

#[test]
fn proxy_given_by_name_is_pinned_to_the_addresses_found() {
    const RESPONSE: &str = "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nhi";

    run_test(default_options(), async |mut service| {
        let mut client = service.connect_client(RequestServer_SiteBinding::Unrestricted).await;
        let proxy = TestHttpServer::start(RESPONSE).await;
        let other_proxy = TestHttpServer::start(RESPONSE).await;

        // NB: Only the answers of the UI process say where the proxy is, so a request that reaches the proxy was pinned
        //     to them.
        let mut fetch_through_proxy = async |request_id: u64, port: u16| {
            set_http_proxy(&mut service, Some(("proxy.example", port))).await;
            client.post(request_server::messages::StartRequest {
                cache_mode: HTTP_CacheMode(CacheMode::NoStore),
                include_credentials: HTTP_Cookie_IncludeCredentials::No,
                ..start_request(request_id, "http://origin.example/resource")
            });

            let mut looked_up_names = Vec::new();
            let finished = service
                .handle_messages_until(client.wait_for_request_finished(request_id), |_, message, reply_to| {
                    let request_server_control_client::Message::ResolveHostWithSystemResolver(resolve) = message else {
                        return;
                    };
                    let addresses = if resolve.ipv6 {
                        Vec::new()
                    } else {
                        vec![ByteString(b"127.0.0.1".to_vec())]
                    };
                    libipc_rust::Reply::new(reply_to).send(
                        request_server_control_client::messages::ResolveHostWithSystemResolverResponse {
                            addresses: Some(addresses),
                            canonical_name: None,
                        },
                    );
                    looked_up_names.push(String::from_utf8_lossy(&resolve.host.0).into_owned());
                })
                .await;
            assert_eq!(finished.network_error, None);
            looked_up_names
        };

        let looked_up_names = fetch_through_proxy(1, proxy.port()).await;
        assert!(!looked_up_names.is_empty());
        assert!(looked_up_names.iter().all(|name| name == "proxy.example"));
        assert_eq!(proxy.request_heads().len(), 1);
        assert!(proxy.request_heads()[0].starts_with("GET http://origin.example/resource HTTP/1.1\r\n"));

        // A pin is for the host and port the proxy was looked up with, and no other.
        fetch_through_proxy(2, other_proxy.port()).await;
        assert_eq!(proxy.request_heads().len(), 1);
        assert_eq!(other_proxy.request_heads().len(), 1);
    });
}
