/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::time::Duration;

use libhttp_rust::cache::TEST_CACHE_ENABLED_HEADER;
use libipc_rust::wire::ByteString;

use super::harness::{
    TemporaryDirectory, TestClient, TestService, create_test_disk_cache, default_options, header,
    network_isolation_key, run_test, run_test_with_two_services, start_request,
};
use super::scripted_http_server::{ScriptedHttpServer, ServerResponse};
use crate::ipc_types::{
    HTTP_Cookie_IncludeCredentials, HTTP_NetworkIsolationKey, RequestServer_SiteBinding, Requests_CertificateError,
    Requests_ExportedRequest, request_client, request_server, request_server_control, request_server_control_client,
};
use crate::server::Options;

const KIB: usize = 1024;
const MIB: usize = 1024 * KIB;

/// The site of every server that the tests start.
const SERVER_SITE: &str = "http://127.0.0.1";

fn options_with_disk_cache(cache_directory: &TemporaryDirectory) -> Options {
    Options {
        disk_cache: Some(create_test_disk_cache(cache_directory)),
        ..default_options()
    }
}

/// Runs the RequestServer of the site that fetches a response and that of the site that the response is moved to, each
/// with a disk cache of its own.
fn run_test_with_source_and_target<Test: Future<Output = ()>>(test: impl FnOnce(TestService, TestService) -> Test) {
    let source_cache_directory = TemporaryDirectory::new("export-source");
    let target_cache_directory = TemporaryDirectory::new("export-target");
    run_test_with_two_services(
        options_with_disk_cache(&source_cache_directory),
        options_with_disk_cache(&target_cache_directory),
        test,
    );
}

fn run_test_with_disk_cache<Test: Future<Output = ()>>(test: impl FnOnce(TestService) -> Test) {
    let cache_directory = TemporaryDirectory::new("export-import");
    run_test(options_with_disk_cache(&cache_directory), test);
}

fn navigation_key() -> HTTP_NetworkIsolationKey {
    HTTP_NetworkIsolationKey {
        is_cross_site_main_frame_navigation: true,
        ..network_isolation_key(SERVER_SITE, Some(SERVER_SITE))
    }
}

async fn connect(service: &mut TestService) -> TestClient {
    service.connect_client(RequestServer_SiteBinding::Unrestricted).await
}

/// A connection passing a response on leaves the body for its recipient, like a renderer with delivery paused.
async fn connect_without_reading_bodies(service: &mut TestService) -> TestClient {
    let mut client = connect(service).await;
    client.read_no_bodies();
    client
}

fn start(client: &TestClient, request_id: u64, url: &str, create_transfer_lease: bool) {
    client.post(request_server::messages::StartRequest {
        request_headers: vec![header(TEST_CACHE_ENABLED_HEADER, "1")],
        network_isolation_key: Some(navigation_key()),
        include_credentials: HTTP_Cookie_IncludeCredentials::No,
        create_transfer_lease,
        ..start_request(request_id, url)
    });
}

/// Has `adopter` take over a request of `source`, which stays the client that the request is made for.
fn adopt(
    adopter: &TestClient,
    source: &TestClient,
    source_request_id: u64,
    target_request_id: u64,
    preserve_transfer_lease: bool,
) {
    adopter.post(request_server::messages::AdoptRequest {
        source_client_id: source.id,
        source_request_id,
        target_request_id,
        preserve_transfer_lease,
        owner_client_id: Some(source.id),
    });
}

async fn export(client: &mut TestClient, request_id: u64) -> Option<Requests_ExportedRequest> {
    client.post(request_server::messages::ExportRequest { request_id });
    client
        .wait_for_response(|response| match response {
            request_server::Message::ExportRequestResponse(response) => Some(response.exported_request),
            _ => None,
        })
        .await
}

fn import(client: &TestClient, request_id: u64, exported_request: Requests_ExportedRequest) {
    client.post(request_server::messages::ImportRequest {
        request_id,
        exported_request,
        create_transfer_lease: true,
    });
}

/// Has a client take a response in from another RequestServer and another client adopt it at once. The service hears
/// of the two on two sockets, so the adoption waits until the service has heard of the response.
async fn import_and_adopt(
    importer: &mut TestClient,
    imported_request_id: u64,
    exported_request: Requests_ExportedRequest,
    adopter: &TestClient,
    adopted_request_id: u64,
) {
    import(importer, imported_request_id, exported_request);
    importer.wait_until_messages_are_handled().await;
    adopt(adopter, importer, imported_request_id, adopted_request_id, false);
}

/// Mirrors navigation as far as the response leaving the RequestServer that fetched it: the document's process
/// fetches the response, then the UI process adopts and exports it. The clients come back with the response, as
/// closing them would end their requests.
async fn fetch_and_export(source: &mut TestService, url: &str) -> (TestClient, TestClient, Requests_ExportedRequest) {
    let mut navigator = connect_without_reading_bodies(source).await;
    let mut source_ui = connect_without_reading_bodies(source).await;
    start(&navigator, 1, url, true);
    navigator.wait_for_headers(1).await;
    adopt(&source_ui, &navigator, 1, 10, true);
    source_ui.wait_for_headers(10).await;

    let exported = export(&mut source_ui, 10).await.expect("the response is exported");
    (navigator, source_ui, exported)
}

/// The cacheable response that the server answers every request with, a piece at a time.
fn dripping_response(body: &[u8], piece_size: usize, interval: Duration) -> ServerResponse {
    let head = format!(
        "HTTP/1.1 200 OK\r\nCache-Control: max-age=600\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    ServerResponse::in_pieces(head, body, piece_size, interval)
}

/// A local HTTP server that answers every request with the same cacheable body, a piece at a time.
fn start_dripping_server(body_size: usize, piece_size: usize, interval: Duration) -> ScriptedHttpServer {
    let body = patterned_body(body_size);
    ScriptedHttpServer::start(move |_| Some(dripping_response(&body, piece_size, interval)))
}

/// A server like the dripping one, whose first transfer ends before the whole body has gone out.
fn start_dripping_server_ending_first_transfer_early(
    body_size: usize,
    first_transfer_size: usize,
    piece_size: usize,
    interval: Duration,
) -> ScriptedHttpServer {
    let body = patterned_body(body_size);
    ScriptedHttpServer::start(move |connection_index| {
        let mut response = dripping_response(&body, piece_size, interval);
        if connection_index == 0 {
            response.pieces.truncate(1 + first_transfer_size.div_ceil(piece_size));
        }
        Some(response)
    })
}

fn patterned_body(size: usize) -> Vec<u8> {
    (0..size).map(|index| b'a' + ((index * 7) % 26) as u8).collect()
}

#[test]
fn exported_response_is_delivered_and_cached_by_the_importing_request_server() {
    run_test_with_source_and_target(async |mut source, mut target_service| {
        let http_server = start_dripping_server(300 * KIB, 16 * KIB, Duration::from_millis(2));
        let url = http_server.url("/document");

        // Mirror navigation: the document's process fetches the response, then the UI process adopts it.
        // Transfer through the target site's UI client before another client adopts the response.
        let (_navigator, mut source_ui, exported) = fetch_and_export(&mut source, &url).await;
        source_ui.wait_for_request_to_be_transferred(10).await;

        let mut target_ui = connect_without_reading_bodies(&mut target_service).await;
        let mut target = connect(&mut target_service).await;
        import(&target_ui, 20, exported);
        target_ui.wait_for_headers(20).await;
        adopt(&target, &target_ui, 20, 30, false);

        let headers = target.wait_for_headers(30).await;
        assert_eq!(headers.status_code, Some(200));
        assert!(
            headers
                .response_headers
                .iter()
                .any(|header| header.name.0 == b"Cache-Control")
        );

        let finished = target.wait_for_request_to_finish(30).await;
        assert_eq!(finished.network_error, None);
        assert_eq!(finished.total_size, 300 * KIB as u64);

        let body = target.read_whole_body(30).await;
        assert_eq!(body.len(), 300 * KIB);
        assert!(body == patterned_body(300 * KIB));

        start(&target, 31, &url, false);
        let finished = target.wait_for_request_to_finish(31).await;
        assert_eq!(finished.cache_status.as_deref(), Some("read-from-cache"));
        assert_eq!(http_server.connection_count(), 1);
    });
}

#[test]
fn exported_response_read_from_the_disk_cache_is_delivered_by_the_importing_request_server() {
    run_test_with_source_and_target(async |mut source, mut target_service| {
        let http_server = start_dripping_server(2 * MIB, 64 * KIB, Duration::from_millis(1));
        let url = http_server.url("/document");

        let mut client = connect(&mut source).await;
        start(&client, 1, &url, false);
        let finished = client.wait_for_request_to_finish(1).await;
        assert_eq!(finished.cache_status.as_deref(), Some("written-to-cache"));

        let (_navigator, _source_ui, exported) = fetch_and_export(&mut source, &url).await;

        let mut target_ui = connect_without_reading_bodies(&mut target_service).await;
        let mut target = connect(&mut target_service).await;
        import_and_adopt(&mut target_ui, 20, exported, &target, 30).await;

        let body_file = target
            .wait_for(|message| match message {
                request_client::Message::RequestBodyFileAvailable(available) if available.request_id == 30 => {
                    Some(available)
                }
                _ => None,
            })
            .await;
        let mut body = vec![0; 2 * MIB];
        std::os::unix::fs::FileExt::read_exact_at(&std::fs::File::from(body_file.fd.0), &mut body, body_file.offset)
            .expect("the file holds the body");
        assert_eq!(body_file.size, 2 * MIB as u64);
        assert!(body == patterned_body(2 * MIB));

        let finished = target.wait_for_request_to_finish(30).await;
        assert_eq!(finished.network_error, None);
        assert_eq!(http_server.connection_count(), 1);
    });
}

#[test]
fn imported_response_whose_transfer_failed_is_not_cached() {
    run_test_with_source_and_target(async |mut source, mut target_service| {
        let http_server =
            start_dripping_server_ending_first_transfer_early(300 * KIB, 128 * KIB, 16 * KIB, Duration::from_millis(2));
        let url = http_server.url("/document");

        let (_navigator, _source_ui, exported) = fetch_and_export(&mut source, &url).await;

        let mut target_ui = connect_without_reading_bodies(&mut target_service).await;
        let mut target = connect(&mut target_service).await;
        import_and_adopt(&mut target_ui, 20, exported, &target, 30).await;

        let finished = target.wait_for_request_to_finish(30).await;
        assert!(finished.network_error.is_some());

        start(&target, 31, &url, false);
        let finished = target.wait_for_request_to_finish(31).await;
        assert!(finished.cache_status.is_some());
        assert_ne!(finished.cache_status.as_deref(), Some("read-from-cache"));
        assert_eq!(http_server.connection_count(), 2);
    });
}

#[test]
fn exporter_reports_a_response_from_a_server_with_a_certificate_exception() {
    run_test_with_disk_cache(async |mut service| {
        let http_server = start_dripping_server(16 * KIB, 16 * KIB, Duration::from_millis(2));
        let url = http_server.url("/document");

        service
            .trust_certificate(
                "127.0.0.1",
                http_server.port(),
                "00",
                Requests_CertificateError::SELF_SIGNED,
                "",
            )
            .await;

        let (_navigator, _ui, exported) = fetch_and_export(&mut service, &url).await;
        assert!(exported.may_rely_on_certificate_exception);
    });
}

#[test]
fn imported_response_that_may_rely_on_a_certificate_exception_is_not_cached() {
    run_test_with_source_and_target(async |mut source, mut target_service| {
        let http_server = start_dripping_server(64 * KIB, 16 * KIB, Duration::from_millis(2));
        let url = http_server.url("/document");

        let (_navigator, _source_ui, mut exported) = fetch_and_export(&mut source, &url).await;

        // NB: The target RequestServer has no exception for the server, so only the exporter's word keeps this
        //     uncached.
        exported.may_rely_on_certificate_exception = true;

        let mut target_ui = connect_without_reading_bodies(&mut target_service).await;
        let mut target = connect(&mut target_service).await;
        import(&target_ui, 20, exported);
        target_ui.wait_for_headers(20).await;
        adopt(&target, &target_ui, 20, 30, false);
        let finished = target.wait_for_request_to_finish(30).await;
        assert_eq!(finished.network_error, None);
        target.read_whole_body(30).await;

        start(&target, 31, &url, false);
        let finished = target.wait_for_request_to_finish(31).await;
        assert!(finished.cache_status.is_some());
        assert_ne!(finished.cache_status.as_deref(), Some("read-from-cache"));
        assert_eq!(http_server.connection_count(), 2);
    });
}

#[test]
fn exporter_reports_a_response_to_a_request_that_sent_stored_credentials() {
    run_test_with_disk_cache(async |mut service| {
        let http_server = start_dripping_server(16 * KIB, 16 * KIB, Duration::from_millis(2));
        let url = http_server.url("/document");

        let mut navigator = connect_without_reading_bodies(&mut service).await;
        let mut ui = connect_without_reading_bodies(&mut service).await;
        navigator.post(request_server::messages::StartRequest {
            request_headers: vec![header(TEST_CACHE_ENABLED_HEADER, "1")],
            network_isolation_key: Some(navigation_key()),
            create_transfer_lease: true,
            ..start_request(1, &url)
        });
        let cookie_request = service
            .wait_for(|message| match message {
                request_server_control_client::Message::RetrieveHttpCookie(cookie_request) => Some(cookie_request),
                _ => None,
            })
            .await;
        service.post(request_server_control::messages::RetrievedHttpCookie {
            client_id: cookie_request.client_id,
            request_id: cookie_request.request_id,
            request_type: cookie_request.request_type,
            cookie_request_id: cookie_request.cookie_request_id,
            cookie: "".into(),
            authorization: Some(ByteString(b"Basic dXNlcjpwYXNzd29yZA==".to_vec())),
            authentication_entry_id: Some(7),
        });
        navigator.wait_for_headers(1).await;
        adopt(&ui, &navigator, 1, 10, true);
        ui.wait_for_headers(10).await;

        let exported = export(&mut ui, 10).await.expect("the response is exported");
        assert!(exported.sent_stored_authorization);
    });
}

#[test]
fn imported_response_to_stored_credentials_that_varies_on_authorization_is_not_cached() {
    run_test_with_source_and_target(async |mut source, mut target_service| {
        let body = patterned_body(64 * KIB);
        let http_server = ScriptedHttpServer::start(move |_| {
            let head = format!(
                "HTTP/1.1 200 OK\r\nCache-Control: max-age=600\r\nVary: Authorization\r\nContent-Length: {}\r\n\
                 Connection: close\r\n\r\n",
                body.len()
            );
            Some(ServerResponse::in_pieces(
                head,
                &body,
                16 * KIB,
                Duration::from_millis(2),
            ))
        });
        let url = http_server.url("/document");

        let (_navigator, _source_ui, mut exported) = fetch_and_export(&mut source, &url).await;
        exported.sent_stored_authorization = true;

        let mut target_ui = connect_without_reading_bodies(&mut target_service).await;
        let mut target = connect(&mut target_service).await;
        import(&target_ui, 20, exported);
        target_ui.wait_for_headers(20).await;
        adopt(&target, &target_ui, 20, 30, false);
        let finished = target.wait_for_request_to_finish(30).await;
        assert_eq!(finished.network_error, None);
        target.read_whole_body(30).await;

        start(&target, 31, &url, false);
        let finished = target.wait_for_request_to_finish(31).await;
        assert!(finished.cache_status.is_some());
        assert_ne!(finished.cache_status.as_deref(), Some("read-from-cache"));
        assert_eq!(http_server.connection_count(), 2);
    });
}

#[test]
fn failed_request_with_a_transfer_lease_releases_its_cache_entry() {
    run_test_with_disk_cache(async |mut service| {
        let http_server =
            start_dripping_server_ending_first_transfer_early(300 * KIB, 128 * KIB, 16 * KIB, Duration::from_millis(2));
        let url = http_server.url("/document");

        let mut client = connect(&mut service).await;
        start(&client, 1, &url, true);
        let finished = client.wait_for_request_to_finish(1).await;
        assert!(finished.network_error.is_some());

        start(&client, 2, &url, false);
        let finished = client.wait_for_request_to_finish(2).await;
        assert_eq!(finished.cache_status.as_deref(), Some("written-to-cache"));
    });
}

#[test]
fn stopping_an_imported_request_aborts_the_transfer() {
    run_test_with_source_and_target(async |mut source, mut target_service| {
        // A body that takes far longer to arrive than the test runs for.
        let http_server = start_dripping_server(8 * MIB, 4 * KIB, Duration::from_millis(10));
        let url = http_server.url("/document");

        let (_navigator, _source_ui, exported) = fetch_and_export(&mut source, &url).await;

        let mut target_ui = connect_without_reading_bodies(&mut target_service).await;
        let mut target = connect(&mut target_service).await;
        import_and_adopt(&mut target_ui, 20, exported, &target, 30).await;
        target.wait_for_headers(30).await;

        target
            .read_messages_until(|target| target.body_size_so_far(30) >= 16 * KIB)
            .await;
        target.post(request_server::messages::StopRequest { request_id: 30 });
        let stopped = target
            .wait_for_response(|response| match response {
                request_server::Message::StopRequestResponse(response) => Some(response),
                _ => None,
            })
            .await;
        assert!(stopped.success);

        http_server.wait_until_peer_closed(0).await;
        assert_eq!(http_server.connection_count_when_finished(0), None);
    });
}

#[test]
fn only_unrestricted_clients_may_move_responses() {
    run_test_with_disk_cache(async |mut service| {
        let http_server = start_dripping_server(KIB, KIB, Duration::from_millis(1));
        let url = http_server.url("/document");

        let mut exporter = service.connect_client(RequestServer_SiteBinding::Bound).await;
        exporter.post(request_server::messages::ExportRequest { request_id: 1 });
        exporter.wait_until_closed().await;

        let mut navigator = connect_without_reading_bodies(&mut service).await;
        start(&navigator, 1, &url, true);
        navigator.wait_for_headers(1).await;
        let exported = export(&mut navigator, 1).await.expect("the response is exported");

        let mut importer = service.connect_client(RequestServer_SiteBinding::Bound).await;
        import(&importer, 2, exported);
        importer.wait_until_closed().await;
    });
}

#[test]
fn responses_for_other_sites_are_not_cached_by_a_site_request_server() {
    run_test_with_disk_cache(async |mut service| {
        let http_server = start_dripping_server(4 * KIB, 4 * KIB, Duration::from_millis(1));
        let url = http_server.url("/document");

        service.post(request_server_control::messages::SetTopLevelSite {
            top_level_site: "https://other.example".into(),
        });

        let mut client = connect(&mut service).await;
        for request_id in [1, 2] {
            start(&client, request_id, &url, false);
            let finished = client.wait_for_request_to_finish(request_id).await;
            // A request that never touches the disk cache reports no cache status at all.
            assert_eq!(finished.cache_status, None);
        }
        assert_eq!(http_server.connection_count(), 2);
    });
}
