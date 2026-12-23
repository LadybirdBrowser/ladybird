/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Connections to servers without secure renegotiation (RFC 5746).

use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpStream};
use std::time::Duration;

use libipc_rust::wire::ByteString;

use super::certificate_exceptions::{
    CA_CERTIFICATE, HOST, SELF_SIGNED_A_CERTIFICATE, SELF_SIGNED_A_KEY, run_test_trusting, start_server,
};
use super::harness::TestService;
use super::proxy_certificates::{fetch, use_https_proxy};
use super::tls_server::{client_options_after_handshake, listen_on_unused_port};
use crate::ipc_types::{RequestServer_SiteBinding, request_server, request_server_control};
use crate::openssl_sys::{SSL_OP_LEGACY_SERVER_CONNECT, SSL_OP_NO_RENEGOTIATION};

// https://www.rfc-editor.org/rfc/rfc5246#section-7.2
const FATAL: u8 = 2;
const UNEXPECTED_MESSAGE: u8 = 10;
const HANDSHAKE_FAILURE: u8 = 40;

/// Has the service connect to a server without secure renegotiation, and returns the alert that it sends there.
fn alert_to_a_server_without_secure_renegotiation(connect: impl AsyncFnOnce(TestService, u16)) -> u8 {
    let listener = listen_on_unused_port();
    let port = listener.local_addr().expect("the address of the listener").port();
    let server = std::thread::spawn(move || {
        let (mut connection, _) = listener.accept().expect("the service connects");
        connection
            .set_read_timeout(Some(Duration::from_secs(10)))
            .expect("the connection takes a timeout");

        let mut record_header = [0; 5];
        connection
            .read_exact(&mut record_header)
            .expect("the client sends a record");
        let mut client_hello = vec![0; usize::from(u16::from_be_bytes([record_header[3], record_header[4]]))];
        connection
            .read_exact(&mut client_hello)
            .expect("the client sends a ClientHello");
        let (length, cipher_suites) = client_hello[39 + usize::from(client_hello[38])..]
            .split_first_chunk()
            .expect("the ClientHello has cipher suites");
        let cipher_suite = cipher_suites[..usize::from(u16::from_be_bytes(*length))]
            .as_chunks::<2>()
            .0
            .iter()
            .find(|cipher_suite| cipher_suite[0] != 0x13)
            .expect("the client offers a cipher suite for TLS 1.2");

        // A ServerHello without the renegotiation_info extension, and a ServerHelloDone that comes too early.
        let mut messages = vec![0x02, 0, 0, 38, 0x03, 0x03];
        messages.extend([0x5a; 32]);
        messages.extend([0, cipher_suite[0], cipher_suite[1], 0]);
        messages.extend([0x0e, 0, 0, 0]);
        let mut record = vec![0x16, 0x03, 0x03, 0, messages.len() as u8];
        record.extend(messages);
        connection.write_all(&record).expect("the client is connected");

        let mut alert = [0; 7];
        connection.read_exact(&mut alert).expect("the client sends an alert");
        alert
    });

    run_test_trusting(CA_CERTIFICATE, |service| connect(service, port));

    // Wake up accept() if the service never connected.
    let _ = TcpStream::connect((Ipv4Addr::LOCALHOST, port));
    let alert = server.join().expect("the server finishes");
    assert_eq!(alert[..6], [0x15, 0x03, 0x03, 0, 2, FATAL]);
    alert[6]
}

#[test]
fn connects_to_a_site_without_secure_renegotiation() {
    let alert = alert_to_a_server_without_secure_renegotiation(async |mut service, port| {
        fetch(&mut service, &format!("https://{HOST}:{port}/")).await;
    });
    assert_eq!(alert, UNEXPECTED_MESSAGE);
}

#[test]
fn refuses_a_proxy_without_secure_renegotiation() {
    let alert = alert_to_a_server_without_secure_renegotiation(async |mut service, port| {
        use_https_proxy(&mut service, port).await;
        fetch(&mut service, &format!("https://{HOST}/")).await;
    });
    assert_eq!(alert, HANDSHAKE_FAILURE);
}

#[test]
fn refuses_a_dns_server_without_secure_renegotiation() {
    let alert = alert_to_a_server_without_secure_renegotiation(async |mut service, port| {
        service.post(request_server_control::messages::SetDnsOverHttpsServer {
            host_or_address: ByteString(HOST.as_bytes().to_vec()),
            port,
            path: ByteString(b"/dns-query".to_vec()),
            validate_dnssec_locally: false,
        });
        let mut client = service.connect_client(RequestServer_SiteBinding::Unrestricted).await;
        let lookup = client.call(request_server::messages::ResolveHost {
            host: ByteString(b"example.com".to_vec()),
            cache_only: false,
            bypass_cache: false,
        });
        client.answer(lookup).await;
    });
    assert_eq!(alert, HANDSHAKE_FAILURE);
}

#[test]
fn allows_only_secure_renegotiation_after_the_handshake() {
    let server = start_server(SELF_SIGNED_A_CERTIFICATE, SELF_SIGNED_A_KEY);
    let with_secure_renegotiation = client_options_after_handshake(Some(&server));
    let without_secure_renegotiation = client_options_after_handshake(None);

    let restrictions = SSL_OP_LEGACY_SERVER_CONNECT | SSL_OP_NO_RENEGOTIATION;
    assert_eq!(with_secure_renegotiation & restrictions, 0);
    assert_eq!(without_secure_renegotiation & restrictions, SSL_OP_NO_RENEGOTIATION);
}
