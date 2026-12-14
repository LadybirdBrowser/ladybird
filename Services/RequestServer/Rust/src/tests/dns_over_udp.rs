/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Lookups through a DNS server that is asked over UDP.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use libipc_rust::wire::ByteString;

use super::harness::{default_options, run_test};
use crate::ipc_types::{RequestServer_SiteBinding, request_client, request_server, request_server_control};

/// Answers every A query with 127.0.0.1 and every other query with no records, through an alias of target.test for a
/// name whose first label is "alias". Counts the queries it gets.
fn start_udp_dns_server() -> (u16, Arc<AtomicUsize>) {
    let socket = std::net::UdpSocket::bind("127.0.0.1:0").expect("a UDP port");
    let port = socket.local_addr().unwrap().port();
    let received = Arc::new(AtomicUsize::new(0));
    let counter = received.clone();
    std::thread::spawn(move || {
        let mut buffer = [0u8; 512];
        while let Ok((length, peer)) = socket.recv_from(&mut buffer) {
            counter.fetch_add(1, Ordering::Relaxed);
            let query = &buffer[..length];
            if length < 12 {
                continue;
            }
            // The question ends after the name's terminating zero label, then type and class.
            let mut end = 12;
            while end < length && query[end] != 0 {
                end += usize::from(query[end]) + 1;
            }
            let question_end = end + 5;
            if question_end > length {
                continue;
            }
            let is_a = query[end + 1] == 0 && query[end + 2] == 1;
            let is_alias = query.get(12..18) == Some(b"\x05alias".as_slice());
            let mut response = query[..question_end].to_vec();
            response[2] = 0x81;
            response[3] = 0x80;
            response[6] = 0;
            response[7] = u8::from(is_a) + u8::from(is_alias);
            response[8..12].fill(0);
            // NB: The address record of an alias is owned by its target, which a pointer names in the alias record.
            let mut owner = [0xC0, 0x0C];
            if is_alias {
                let target_offset = u16::try_from(response.len() + 12).unwrap() | 0xC000;
                owner = target_offset.to_be_bytes();
                response.extend_from_slice(&[0xC0, 0x0C, 0, 5, 0, 1, 0, 0, 0, 60, 0, 13]);
                response.extend_from_slice(b"\x06target\x04test\x00");
            }
            if is_a {
                response.extend_from_slice(&owner);
                response.extend_from_slice(&[0, 1, 0, 1, 0, 0, 0, 60, 0, 4, 127, 0, 0, 1]);
            }
            let _ = socket.send_to(&response, peer);
        }
    });
    (port, received)
}

#[test]
fn lookup_through_a_configured_udp_dns_server() {
    let (port, received) = start_udp_dns_server();
    run_test(default_options(), async move |mut service| {
        service.post(request_server_control::messages::SetDnsServer {
            host_or_address: ByteString(b"127.0.0.1".to_vec()),
            port,
            use_tls: false,
            validate_dnssec_locally: false,
        });
        let mut client = service.connect_client(RequestServer_SiteBinding::Unrestricted).await;
        client.post(request_server::messages::ResolveHost {
            lookup_id: 1,
            host: ByteString(b"example.test".to_vec()),
            cache_only: false,
            bypass_cache: false,
        });
        let addresses = client
            .wait_for(|message| match message {
                request_client::Message::HostResolved(resolved) if resolved.lookup_id == 1 => Some(resolved.addresses),
                _ => None,
            })
            .await;
        assert!(
            received.load(Ordering::Relaxed) > 0,
            "the DNS server never received a query"
        );
        assert_eq!(addresses.len(), 1);
        assert_eq!(addresses[0].0, b"127.0.0.1");
    });
}

#[test]
fn lookups_give_the_name_that_aliases_lead_to() {
    let (port, _) = start_udp_dns_server();
    run_test(default_options(), async move |mut service| {
        service.post(request_server_control::messages::SetDnsServer {
            host_or_address: ByteString(b"127.0.0.1".to_vec()),
            port,
            use_tls: false,
            validate_dnssec_locally: false,
        });
        let mut client = service.connect_client(RequestServer_SiteBinding::Unrestricted).await;
        for (lookup_id, host, canonical_name) in [
            (1, "alias.example.test", "target.test"),
            (2, "plain.example.test", "plain.example.test"),
        ] {
            client.post(request_server::messages::ResolveHost {
                lookup_id,
                host: ByteString(host.as_bytes().to_vec()),
                cache_only: false,
                bypass_cache: false,
            });
            let resolved = client
                .wait_for(|message| match message {
                    request_client::Message::HostResolved(resolved) if resolved.lookup_id == lookup_id => {
                        Some(resolved)
                    }
                    _ => None,
                })
                .await;
            assert_eq!(resolved.addresses.len(), 1, "{host}");
            assert_eq!(resolved.canonical_name.0, canonical_name.as_bytes(), "{host}");
        }
    });
}
