/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::time::Duration;

use libipc_rust::wire::ByteString;
use tokio::net::UdpSocket;

use super::harness::{TIMEOUT, TestClient, TestService, default_options, run_test};
use crate::ipc_types::{RequestServer_SiteBinding, request_client, request_server, request_server_control};

fn probe(lookup_id: u64) -> request_server::messages::ProbeHost {
    request_server::messages::ProbeHost {
        lookup_id,
        host: ByteString(b"qa--server".to_vec()),
    }
}

async fn answer(client: &mut TestClient, lookup_id: u64) -> request_client::messages::HostResolved {
    client
        .wait_for(|message| match message {
            request_client::Message::HostResolved(resolved) => {
                assert_eq!(resolved.lookup_id, lookup_id);
                Some(resolved)
            }
            _ => None,
        })
        .await
}

#[test]
fn only_the_browser_client_can_probe() {
    for site_process in [false, true] {
        run_test(default_options(), async move |mut service| {
            if site_process {
                service.post(request_server_control::messages::SetTopLevelSite {
                    top_level_site: "https://example.test".into(),
                });
            }
            let binding = if site_process {
                RequestServer_SiteBinding::Unrestricted
            } else {
                RequestServer_SiteBinding::Bound
            };
            let mut client = service.connect_client(binding).await;
            client.post(probe(1));
            let resolved = answer(&mut client, 1).await;
            assert!(resolved.addresses.is_empty());
            assert!(resolved.canonical_name.0.is_empty());
        });
    }
}

async fn probe_client(service: &mut TestService) -> (TestClient, UdpSocket) {
    let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    service.post(request_server_control::messages::SetDnsServer {
        host_or_address: ByteString(b"127.0.0.1".to_vec()),
        port: socket.local_addr().unwrap().port(),
        use_tls: false,
        validate_dnssec_locally: false,
    });
    let client = service.connect_client(RequestServer_SiteBinding::Unrestricted).await;
    (client, socket)
}

async fn answer_dns(socket: &UdpSocket, host: &[u8], host_exists: bool, wildcard: bool) -> Vec<u8> {
    let mut random_name = None;
    answer_questions(socket, 4, |name| {
        if name == host {
            return host_exists;
        }
        assert_eq!(name.len(), 16);
        assert!(name.iter().all(u8::is_ascii_lowercase));
        assert_eq!(random_name.get_or_insert_with(|| name.to_vec()), name);
        wildcard
    })
    .await;
    random_name.unwrap()
}

async fn answer_questions(socket: &UdpSocket, count: usize, mut exists: impl FnMut(&[u8]) -> bool) {
    for _ in 0..count {
        let mut buffer = [0; 512];
        let (length, peer) = tokio::time::timeout(TIMEOUT, socket.recv_from(&mut buffer))
            .await
            .unwrap()
            .unwrap();
        let end = 13 + usize::from(buffer[12]);
        assert!(end + 5 <= length);
        let exists = exists(&buffer[13..end]);
        let mut response = buffer[..end + 5].to_vec();
        response[2] = 0x81;
        response[3] = if exists { 0x80 } else { 0x83 };
        response[6..12].fill(0);
        if exists && buffer[end + 2] == 1 {
            response[7] = 1;
            response.extend_from_slice(&[0xc0, 12, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4, 192, 0, 2, 1]);
        } else {
            response[9] = 1;
            response.extend_from_slice(&[0xc0, 12, 0, 6, 0, 1, 0, 0, 0, 60, 0, 22]);
            response.extend_from_slice(&[0; 18]);
            response.extend_from_slice(&60u32.to_be_bytes());
        }
        socket.send_to(&response, peer).await.unwrap();
    }
}

#[test]
fn a_configuration_change_before_the_probe_starts_prevents_dns_queries() {
    use super::harness::run_test_with_deferred_tasks;
    use crate::ipc_types::{HTTP_Proxy, HTTP_ProxyConfiguration, HTTP_ProxyType};

    for set_proxy in [true, false] {
        run_test_with_deferred_tasks(async move |mut service, tasks| {
            let (mut client, socket) = probe_client(&mut service).await;
            client.post(probe(1));
            if set_proxy {
                client.post(probe(2));
            }
            client.wait_until_messages_are_handled().await;

            if set_proxy {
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
            } else {
                service.post(request_server_control::messages::SetDnsExceptions {
                    domains: vec![ByteString(b"example.test".to_vec())],
                });
            }
            service.wait_until_messages_are_handled().await;

            let mut buffer = [0; 512];
            let replies = tasks.run_until(async {
                assert!(answer(&mut client, 1).await.addresses.is_empty());
                if set_proxy {
                    assert!(answer(&mut client, 2).await.addresses.is_empty());
                }
            });
            tokio::select! {
                packet = socket.recv_from(&mut buffer) => panic!("Unexpected DNS query: {:?}", packet.unwrap()),
                () = replies => {}
            }
            if let Ok(packet) = tokio::time::timeout(Duration::from_millis(100), socket.recv_from(&mut buffer)).await {
                panic!("Unexpected DNS query: {:?}", packet.unwrap());
            }
        });
    }
}

#[test]
fn overlapping_host_probes_keep_only_the_newest_waiting_search() {
    run_test(default_options(), async |mut service| {
        let (mut client, socket) = probe_client(&mut service).await;
        client.post(probe(1));
        client.post(request_server::messages::ProbeHost {
            lookup_id: 2,
            host: ByteString(b"db".to_vec()),
        });
        answer_dns(&socket, b"qa--server", true, false).await;
        assert!(!answer(&mut client, 1).await.addresses.is_empty());

        client.post(probe(3));
        client.post(probe(4));
        let superseded = answer(&mut client, 3).await;
        assert!(superseded.addresses.is_empty());
        assert!(superseded.canonical_name.0.is_empty());

        answer_dns(&socket, b"db", true, false).await;
        let second = answer(&mut client, 2).await;
        assert_eq!(second.canonical_name.0, b"db");
        assert!(!second.addresses.is_empty());

        answer_dns(&socket, b"qa--server", true, false).await;
        assert!(!answer(&mut client, 4).await.addresses.is_empty());
    });
}

#[test]
fn a_host_probe_checks_for_wildcards_each_time_and_leaves_the_page_cache_alone() {
    run_test(default_options(), async |mut service| {
        let (mut client, socket) = probe_client(&mut service).await;
        let mut names = std::collections::HashSet::new();
        for (id, wildcard) in [(1, true), (2, false)] {
            client.post(probe(id));
            let random_name = answer_dns(&socket, b"qa--server", true, wildcard).await;
            assert!(names.insert(random_name.clone()));
            let resolved = answer(&mut client, id).await;
            if wildcard {
                assert!(resolved.addresses.is_empty());
            } else {
                assert_eq!(resolved.addresses, [ByteString(b"192.0.2.1".to_vec())]);
            }

            for host in [probe(id).host, ByteString(random_name)] {
                client.post(request_server::messages::ResolveHost {
                    lookup_id: id + 2,
                    host,
                    cache_only: true,
                    bypass_cache: false,
                });
                assert!(answer(&mut client, id + 2).await.addresses.is_empty());
            }
        }
    });
}

#[test]
fn a_negative_probe_neither_offers_the_host_nor_caches_either_name_for_page_loads() {
    run_test(default_options(), async |mut service| {
        let (mut client, socket) = probe_client(&mut service).await;
        client.post(probe(1));
        let random_name = answer_dns(&socket, b"qa--server", false, false).await;
        assert!(answer(&mut client, 1).await.addresses.is_empty());

        for host in [probe(1).host, ByteString(random_name)] {
            client.post(request_server::messages::ResolveHost {
                lookup_id: 2,
                host: host.clone(),
                cache_only: false,
                bypass_cache: false,
            });
            answer_questions(&socket, 2, |name| {
                assert_eq!(name, host.0);
                true
            })
            .await;
            assert_eq!(
                answer(&mut client, 2).await.addresses,
                [ByteString(b"192.0.2.1".to_vec())]
            );
        }
    });
}

#[cfg(target_os = "linux")]
#[test]
fn the_host_exception_applies_to_the_random_name_and_page_failures_still_retry() {
    use super::harness::start_request;
    use crate::ipc_types::{Requests_NetworkError, request_server_control_client};

    run_test(default_options(), async |mut service| {
        service.post(request_server_control::messages::SetDnsServer {
            host_or_address: ByteString(b"127.0.0.1".to_vec()),
            port: 2,
            use_tls: false,
            validate_dnssec_locally: false,
        });
        service.post(request_server_control::messages::SetDnsExceptions {
            domains: vec![ByteString(b"QA--Server.".to_vec())],
        });
        let mut client = service.connect_client(RequestServer_SiteBinding::Unrestricted).await;
        for (id, negative) in [(1, Some(true)), (2, None), (3, Some(false))] {
            client.post(probe(id));
            let mut saw_probe = false;
            let resolved = service
                .handle_messages_until(answer(&mut client, id), |service, message| {
                    let request_server_control_client::Message::ResolveHostWithSystemResolver(resolve) = message else {
                        return;
                    };
                    let random_name = resolve.host.0 != b"qa--server";
                    saw_probe |= random_name;
                    let addresses = if random_name { negative } else { Some(false) }.map(|missing| {
                        if missing || resolve.ipv6 {
                            Vec::new()
                        } else {
                            vec![ByteString(b"192.0.2.1".to_vec())]
                        }
                    });
                    service.post(request_server_control::messages::ResolvedHostWithSystemResolver {
                        resolution_id: resolve.resolution_id,
                        addresses,
                        canonical_name: None,
                    });
                })
                .await;
            assert!(saw_probe);
            assert_eq!(!resolved.addresses.is_empty(), negative == Some(true));
        }
        for id in 4..=5 {
            let mut queried = false;
            client.post(start_request(id, "http://qa--server/"));
            let finished = service
                .handle_messages_until(client.wait_for_request_finished(id), |service, message| {
                    let request_server_control_client::Message::ResolveHostWithSystemResolver(resolve) = message else {
                        return;
                    };
                    assert_eq!(resolve.host.0, b"qa--server");
                    queried = true;
                    service.post(request_server_control::messages::ResolvedHostWithSystemResolver {
                        resolution_id: resolve.resolution_id,
                        addresses: None,
                        canonical_name: None,
                    });
                })
                .await;
            assert!(queried);
            assert_eq!(finished.network_error, Some(Requests_NetworkError::UnableToResolveHost));
        }
    });
}
