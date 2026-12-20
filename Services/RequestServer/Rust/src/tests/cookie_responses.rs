/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::sync::atomic::{AtomicU64, Ordering};

use libhttp_rust::cache::{CacheMode, TEST_CACHE_ENABLED_HEADER};
use libhttp_rust::disk_cache::{DiskCache, Mode};
use libipc_rust::wire::ByteString;

use super::harness::{
    TemporaryDirectory, TestClient, TestHttpServer, TestService, create_test_disk_cache, default_options, header,
    network_isolation_key, run_test, run_test_with_two_services, start_request, wire_url,
};
use super::scripted_http_server::{ScriptedHttpServer, ServerResponse};
use crate::ipc_types::{
    HTTP_CacheMode, HTTP_Cookie_IncludeCredentials, HTTP_Cookie_SameSiteContext, HTTP_Cookie_SameSiteStatus,
    HTTP_Header, RequestServer_CacheLevel, RequestServer_RequestType, RequestServer_SiteBinding, Requests_NetworkError,
    request_client, request_server, request_server_control, request_server_control_client,
};
use crate::server::Options;

/// Where a request goes unless a test sends it elsewhere. Nothing needs to listen there: Most tests are over before
/// the request reaches the network.
const DEFAULT_URL: &str = "http://localhost";

/// A WebSocket URL that the service accepts, which nothing needs to listen at either.
const WEBSOCKET_URL: &str = "ws://localhost:8080/";

const SET_COOKIE_RESPONSE: &str =
    "HTTP/1.1 200 OK\r\nSet-Cookie: session=fresh\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok";

type CookieRequest = request_server_control_client::messages::RetrieveHttpCookie;
type StorageRequest = request_server_control_client::messages::StoreResponseCookiesAndHstsPolicy;

/// Connects a data connection, as handed out by the control connection to each helper process.
async fn connect(service: &mut TestService) -> TestClient {
    service.connect_client(RequestServer_SiteBinding::Bound).await
}

/// Connects a client like the one that the UI process keeps for itself.
async fn connect_ui_client(service: &mut TestService) -> TestClient {
    service.connect_client(RequestServer_SiteBinding::Unrestricted).await
}

fn request(request_id: u64, url: &str) -> request_server::messages::StartRequest {
    request_server::messages::StartRequest {
        create_transfer_lease: true,
        ..start_request(request_id, url)
    }
}

fn start(client: &TestClient, request_id: u64) {
    client.post(request(request_id, DEFAULT_URL));
}

fn start_for_url(client: &TestClient, request_id: u64, url: &str) {
    client.post(request(request_id, url));
}

fn websocket(websocket_id: u64, url: &str) -> request_server::messages::WebsocketConnect {
    request_server::messages::WebsocketConnect {
        websocket_id,
        url: wire_url(url),
        network_isolation_key: None,
        origin: ByteString(b"http://localhost".to_vec()),
        protocols: Vec::new(),
        extensions: Vec::new(),
        additional_request_headers: Vec::new(),
        originating_page_id: 0,
        same_site_context: HTTP_Cookie_SameSiteContext {
            status: HTTP_Cookie_SameSiteStatus::CrossSite,
            is_top_level_navigation: false,
            is_safe_method: false,
        },
        include_credentials: HTTP_Cookie_IncludeCredentials::Yes,
        web_request_type: ByteString(Vec::new()),
        web_request_document_url: None,
        web_request_document_namespace_id: None,
        web_request_document_local_id: None,
    }
}

pub(super) fn adopt(
    adopter: &TestClient,
    source: &TestClient,
    source_request_id: u64,
    target_request_id: u64,
    preserve_transfer_lease: bool,
    owner_client_id: Option<i32>,
) {
    adopter.post(request_server::messages::AdoptRequest {
        source_client_id: source.id,
        source_request_id,
        target_request_id,
        preserve_transfer_lease,
        owner_client_id,
    });
}

async fn take_request_finished_error(client: &mut TestClient, request_id: u64) -> Option<Requests_NetworkError> {
    client.wait_for_request_finished(request_id).await.network_error
}

async fn take_websocket_closed(client: &mut TestClient) -> u64 {
    client
        .wait_for(|message| match message {
            request_client::Message::WebsocketClosed(closed) => Some(closed.websocket_id),
            _ => None,
        })
        .await
}

/// Waits for the service to ask the UI process for the cookies of a request, as only the UI process may answer cookie
/// lookups.
pub(super) async fn take_cookie_request(service: &mut TestService) -> CookieRequest {
    service
        .wait_for(|message| match message {
            request_server_control_client::Message::RetrieveHttpCookie(cookie_request) => Some(cookie_request),
            _ => None,
        })
        .await
}

fn retrieved_http_cookie(
    service: &TestService,
    client_id: i32,
    request_id: u64,
    request_type: RequestServer_RequestType,
    cookie_request_id: u64,
) {
    service.post(request_server_control::messages::RetrievedHttpCookie {
        client_id,
        request_id,
        request_type,
        cookie_request_id,
        cookie: "".into(),
        authorization: None,
        authentication_entry_id: None,
    });
}

/// Answers a cookie lookup as the UI process does, with no cookies.
pub(super) fn answer_cookie_request(service: &TestService, cookie_request: &CookieRequest) {
    retrieved_http_cookie(
        service,
        cookie_request.client_id,
        cookie_request.request_id,
        cookie_request.request_type,
        cookie_request.cookie_request_id,
    );
}

/// Waits for the service to ask the UI process to store the cookies and HSTS policy of a response.
async fn wait_for_storage_request(service: &mut TestService) -> StorageRequest {
    service
        .wait_for(|message| match message {
            request_server_control_client::Message::StoreResponseCookiesAndHstsPolicy(storage_request) => {
                Some(storage_request)
            }
            _ => None,
        })
        .await
}

fn stored_response_cookies_and_hsts_policy(
    service: &TestService,
    client_id: i32,
    request_id: u64,
    store_request_id: u64,
) {
    service.post(request_server_control::messages::StoredResponseCookiesAndHstsPolicy {
        client_id,
        request_id,
        store_request_id,
    });
}

/// Has the UI process designate the client that may adopt a leased request, and waits for the service to say that it
/// has heard.
pub(super) async fn designate_request_adopter(
    service: &mut TestService,
    source: &TestClient,
    source_request_id: u64,
    adopter_client_id: i32,
) {
    static NEXT_DESIGNATION_ID: AtomicU64 = AtomicU64::new(0);

    let designation_id = NEXT_DESIGNATION_ID.fetch_add(1, Ordering::Relaxed);
    service.post(request_server_control::messages::DesignateRequestAdopter {
        designation_id,
        source_client_id: source.id,
        source_request_id,
        adopter_client_id,
    });
    service
        .wait_for(|message| match message {
            request_server_control_client::Message::RequestAdopterDesignated(designated)
                if designated.designation_id == designation_id =>
            {
                Some(())
            }
            _ => None,
        })
        .await;
}

/// Waits for the service to tell the UI process that a client has gone.
async fn wait_until_reported_gone(service: &mut TestService, client_id: i32) {
    service
        .wait_for(|message| match message {
            request_server_control_client::Message::ClientDisconnected(disconnected)
                if disconnected.client_id == client_id =>
            {
                Some(())
            }
            _ => None,
        })
        .await;
}

/// Disconnects a client, and waits for the service to tell the UI process that it has gone.
pub(super) async fn disconnect(service: &mut TestService, client: TestClient) {
    let client_id = client.id;
    drop(client);
    wait_until_reported_gone(service, client_id).await;
}

fn look_up_known_hsts_host(client: &TestClient, lookup_id: u64) {
    client.post(request_server::messages::LookUpKnownHstsHost {
        lookup_id,
        host: "example.com".into(),
    });
}

async fn take_known_hsts_host_lookup(
    service: &mut TestService,
) -> request_server_control_client::messages::LookUpKnownHstsHost {
    service
        .wait_for(|message| match message {
            request_server_control_client::Message::LookUpKnownHstsHost(lookup) => Some(lookup),
            _ => None,
        })
        .await
}

fn looked_up_known_hsts_host(service: &TestService, client_id: i32, lookup_id: u64, is_known: bool) {
    service.post(request_server_control::messages::LookedUpKnownHstsHost {
        client_id,
        lookup_id,
        is_known,
    });
}

async fn take_known_hsts_host_answer(client: &mut TestClient) -> request_client::messages::LookedUpKnownHstsHost {
    client
        .wait_for(|message| match message {
            request_client::Message::LookedUpKnownHstsHost(answer) => Some(answer),
            _ => None,
        })
        .await
}

#[test]
fn requests_for_unsupported_urls_are_refused() {
    run_test(default_options(), async |mut service| {
        let mut client = connect(&mut service).await;

        for url in [
            "gopher://localhost/",
            "ftp://localhost/",
            "http://localhost:6667/",
            "https://localhost:25/",
        ] {
            start_for_url(&client, 0, url);
            assert_eq!(
                take_request_finished_error(&mut client, 0).await,
                Some(Requests_NetworkError::MalformedUrl),
                "{url}"
            );
            client.wait_until_messages_are_handled().await;
        }

        start_for_url(&client, 0, "http://localhost:8080/");
        let cookie_request = take_cookie_request(&mut service).await;
        assert_eq!(cookie_request.request_id, 0);
        client.wait_until_messages_are_handled().await;
    });
}

#[test]
fn invalid_and_forbidden_request_methods_are_rejected() {
    run_test(default_options(), async |mut service| {
        for method in ["CONNECT", "TRACE", "track", "Trace", "", "GET /", "GET\r\nX:"] {
            let mut client = connect(&mut service).await;
            client.post(request_server::messages::StartRequest {
                method: ByteString(method.as_bytes().to_vec()),
                ..request(0, DEFAULT_URL)
            });
            client.wait_until_closed().await;
        }

        let mut client = connect(&mut service).await;
        client.post(request_server::messages::StartRequest {
            method: ByteString(b"PATCH".to_vec()),
            ..request(0, DEFAULT_URL)
        });
        assert_eq!(take_cookie_request(&mut service).await.request_id, 0);
        client.wait_until_messages_are_handled().await;
    });
}

#[test]
fn invalid_request_headers_are_rejected() {
    fn invalid_headers() -> Vec<HTTP_Header> {
        vec![
            header("X-Injected", "a\r\nCookie: b"),
            header("X-Injected", "a\nb"),
            header("X-Injected", "a\0b"),
            header("X-Injected", " a"),
            header("X Injected", "a"),
            header("X-Injected\r\n", "a"),
            header("", "a"),
        ]
    }

    run_test(default_options(), async |mut service| {
        for invalid_header in invalid_headers() {
            let mut client = connect(&mut service).await;
            client.post(request_server::messages::StartRequest {
                request_headers: vec![invalid_header],
                ..request(0, DEFAULT_URL)
            });
            client.wait_until_closed().await;
        }

        for invalid_header in invalid_headers() {
            let mut client = connect(&mut service).await;
            client.post(request_server::messages::WebsocketConnect {
                additional_request_headers: vec![invalid_header],
                ..websocket(0, "ws://localhost")
            });
            client.wait_until_closed().await;
        }

        {
            let mut client = connect(&mut service).await;
            client.post(request_server::messages::WebsocketConnect {
                origin: ByteString(b"http://localhost\r\nX: y".to_vec()),
                ..websocket(0, "ws://localhost")
            });
            client.wait_until_closed().await;
        }

        {
            let mut client = connect(&mut service).await;
            client.post(request_server::messages::WebsocketConnect {
                protocols: vec![ByteString(b"chat\r\nX: y".to_vec())],
                ..websocket(0, "ws://localhost")
            });
            client.wait_until_closed().await;
        }

        let mut client = connect(&mut service).await;
        client.post(request_server::messages::StartRequest {
            request_headers: vec![header("X-Valid", "a b"), header("X-Empty", "")],
            ..request(0, DEFAULT_URL)
        });
        assert_eq!(take_cookie_request(&mut service).await.request_id, 0);
        client.wait_until_messages_are_handled().await;
    });
}

#[test]
fn websockets_to_unsupported_urls_are_refused() {
    run_test(default_options(), async |mut service| {
        let mut client = connect(&mut service).await;

        for url in [
            "http://localhost/",
            "gopher://localhost/",
            "ws://localhost:6667/",
            "wss://localhost:25/",
        ] {
            client.post(websocket(0, url));
            assert_eq!(take_websocket_closed(&mut client).await, 0, "{url}");
            client.wait_until_messages_are_handled().await;
        }

        client.post(websocket(0, WEBSOCKET_URL));
        assert_eq!(take_cookie_request(&mut service).await.request_id, 0);
        client.wait_until_messages_are_handled().await;
    });
}

#[test]
fn cookie_responses_cannot_target_connect_requests() {
    run_test(default_options(), async |mut service| {
        let client = connect(&mut service).await;

        retrieved_http_cookie(&service, client.id, 0, RequestServer_RequestType::Connect, 0);

        service.wait_until_closed().await;
    });
}

#[test]
fn stale_cookie_response_for_disconnected_client_is_ignored() {
    run_test(default_options(), async |mut service| {
        retrieved_http_cookie(&service, -1, 0, RequestServer_RequestType::Fetch, 0);

        service.wait_until_messages_are_handled().await;
    });
}

#[test]
fn stale_cookie_response_for_cancelled_request_is_ignored() {
    run_test(default_options(), async |mut service| {
        let mut client = connect(&mut service).await;
        start(&client, 0);
        let cookie_request = take_cookie_request(&mut service).await;
        client.stop_request(0).await;

        answer_cookie_request(&service, &cookie_request);

        service.wait_until_messages_are_handled().await;
    });
}

#[test]
fn stale_cookie_response_cannot_target_replacement_request() {
    run_test(default_options(), async |mut service| {
        let mut client = connect(&mut service).await;
        start(&client, 0);
        let stale_cookie_request = take_cookie_request(&mut service).await;
        client.stop_request(0).await;

        start(&client, 0);
        let current_cookie_request = take_cookie_request(&mut service).await;
        assert_ne!(
            stale_cookie_request.cookie_request_id,
            current_cookie_request.cookie_request_id
        );

        answer_cookie_request(&service, &stale_cookie_request);
        service.wait_until_messages_are_handled().await;

        answer_cookie_request(&service, &current_cookie_request);
        service.wait_until_messages_are_handled().await;
    });
}

async fn intercept_start(service: &mut TestService) {
    service
        .set_web_request_interception(request_server_control::messages::SetWebRequestInterception {
            before_request: true,
            before_send_headers: false,
            headers_received: false,
            finished: false,
            request_body_url_patterns: Vec::new(),
            observed_url_patterns: Vec::new(),
        })
        .await;
}

async fn redirect_start(service: &mut TestService, target: &str) {
    let web_request_id = service
        .wait_for(|message| match message {
            request_server_control_client::Message::WebRequestWillStart(start) => Some(start.web_request_id),
            _ => None,
        })
        .await;
    service.post(request_server_control::messages::DecidedWebRequest {
        web_request_id,
        cancel: false,
        redirect_url: Some(wire_url(target)),
        response_body: None,
        response_content_type: Default::default(),
        replaces_headers: false,
        headers: Vec::new(),
        extension_request_id: 1,
        supplied_username: None,
        supplied_password: Default::default(),
    });
}

#[test]
fn extension_redirect_survives_adoption_after_completion() {
    run_test(default_options(), async |mut service| {
        intercept_start(&mut service).await;
        let mut source = connect_ui_client(&mut service).await;
        let mut target = connect(&mut service).await;
        source.post(request_server::messages::StartRequest {
            web_request_type: ByteString(b"main_frame".to_vec()),
            include_credentials: HTTP_Cookie_IncludeCredentials::No,
            ..request(0, DEFAULT_URL)
        });
        redirect_start(&mut service, "https://localhost/").await;
        assert!(source.wait_for_headers(0).await.redirected_by_extension);
        assert_eq!(source.wait_for_request_finished(0).await.network_error, None);
        designate_request_adopter(&mut service, &source, 0, target.id).await;
        adopt(&target, &source, 0, 1, false, None);
        assert!(target.wait_for_headers(1).await.redirected_by_extension);
    });
}

#[test]
fn websocket_handshake_ignores_extension_redirects() {
    for target in [
        "wss://localhost:8080/",
        "wss://localhost:8080/other",
        "https://localhost:8080/",
    ] {
        run_test(default_options(), async |mut service| {
            intercept_start(&mut service).await;
            let client = connect_ui_client(&mut service).await;
            client.post(request_server::messages::WebsocketConnect {
                web_request_type: ByteString(b"websocket".to_vec()),
                ..websocket(1, WEBSOCKET_URL)
            });
            redirect_start(&mut service, target).await;
            assert_eq!(take_cookie_request(&mut service).await.url, wire_url(WEBSOCKET_URL));
        });
    }
}

#[test]
fn live_transfer_lease_request_id_cannot_be_reused() {
    run_test(default_options(), async |mut service| {
        let mut source = connect(&mut service).await;
        let target = connect(&mut service).await;

        start(&source, 0);
        let original_cookie_request = take_cookie_request(&mut service).await;
        assert_eq!(original_cookie_request.client_id, source.id);
        designate_request_adopter(&mut service, &source, 0, target.id).await;
        adopt(&target, &source, 0, 1, true, None);
        let transferred_cookie_request = take_cookie_request(&mut service).await;
        assert_eq!(transferred_cookie_request.client_id, target.id);

        start(&source, 0);
        source.wait_until_closed().await;
    });
}

// A helper process's client may adopt a leased request only as the UI process designated, once per designation. Any
// other adoption fails and leaves the request with its owner.
#[test]
fn only_designated_client_adopts_leased_request() {
    run_test(default_options(), async |mut service| {
        let source = connect(&mut service).await;
        let mut designated = connect(&mut service).await;
        let mut other = connect(&mut service).await;

        start(&source, 0);
        take_cookie_request(&mut service).await;

        adopt(&other, &source, 0, 1, true, None);
        assert_eq!(
            take_request_finished_error(&mut other, 1).await,
            Some(Requests_NetworkError::Unknown)
        );
        adopt(&other, &source, 0, 1, true, Some(source.id));
        assert_eq!(
            take_request_finished_error(&mut other, 1).await,
            Some(Requests_NetworkError::Unknown)
        );

        designate_request_adopter(&mut service, &source, 0, designated.id).await;
        adopt(&other, &source, 0, 2, true, None);
        assert_eq!(
            take_request_finished_error(&mut other, 2).await,
            Some(Requests_NetworkError::Unknown)
        );

        // NB: The request is still with its owner, or the designated client would have nothing to adopt.
        adopt(&designated, &source, 0, 1, true, None);
        let cookie_request = take_cookie_request(&mut service).await;
        assert_eq!(cookie_request.client_id, designated.id);
        assert_eq!(cookie_request.request_id, 1);

        // The designation is spent, so the request stays where it is, under the ID that it has.
        adopt(&designated, &source, 0, 2, true, None);
        assert_eq!(
            take_request_finished_error(&mut designated, 2).await,
            Some(Requests_NetworkError::Unknown)
        );

        // A refused adoption is not misbehavior.
        other.wait_until_messages_are_handled().await;
        designated.wait_until_messages_are_handled().await;

        // NB: The UI process's own client adopts from the owner that it names, which shows who holds the request.
        let ui_client = connect_ui_client(&mut service).await;
        adopt(&ui_client, &source, 0, 3, false, Some(designated.id));
        let cookie_request = take_cookie_request(&mut service).await;
        assert_eq!(cookie_request.client_id, ui_client.id);
        assert_eq!(cookie_request.request_id, 3);
    });
}

// A client's designations lapse when it disconnects, and other clients' designations stay. A designation naming a
// client that is not connected is dropped.
#[test]
fn designation_needs_a_connected_client() {
    run_test(default_options(), async |mut service| {
        let source = connect(&mut service).await;
        let designated = connect(&mut service).await;
        let other_designated = connect(&mut service).await;
        // NB: The UI process's own client adopts a request by naming the client that is designated to adopt it, which
        //     shows whether a designation stands.
        let mut ui_client = connect_ui_client(&mut service).await;

        start(&source, 0);
        take_cookie_request(&mut service).await;
        start(&source, 1);
        take_cookie_request(&mut service).await;

        designate_request_adopter(&mut service, &source, 0, designated.id).await;
        designate_request_adopter(&mut service, &source, 1, other_designated.id).await;

        let designated_client_id = designated.id;
        disconnect(&mut service, designated).await;
        adopt(&ui_client, &source, 0, 10, true, Some(designated_client_id));
        assert_eq!(
            take_request_finished_error(&mut ui_client, 10).await,
            Some(Requests_NetworkError::Unknown)
        );

        designate_request_adopter(&mut service, &source, 0, designated_client_id).await;
        adopt(&ui_client, &source, 0, 11, true, Some(designated_client_id));
        assert_eq!(
            take_request_finished_error(&mut ui_client, 11).await,
            Some(Requests_NetworkError::Unknown)
        );

        adopt(&other_designated, &source, 1, 0, true, None);
        let cookie_request = take_cookie_request(&mut service).await;
        assert_eq!(cookie_request.client_id, other_designated.id);
    });
}

// RequestServer answers a designation for a lease that does not exist, and records nothing.
#[test]
fn designation_of_missing_lease_is_answered() {
    run_test(default_options(), async |mut service| {
        let client = connect(&mut service).await;

        designate_request_adopter(&mut service, &client, 0, client.id).await;
        service.wait_until_messages_are_handled().await;
    });
}

// The UI process's own client adopts a leased request without a designation, but only from the owner it names.
#[test]
fn ui_process_client_adopts_only_from_named_owner() {
    run_test(default_options(), async |mut service| {
        let source = connect(&mut service).await;
        let host = connect(&mut service).await;
        let mut ui_client = connect_ui_client(&mut service).await;

        start(&source, 0);
        take_cookie_request(&mut service).await;

        adopt(&ui_client, &source, 0, 1, true, None);
        assert_eq!(
            take_request_finished_error(&mut ui_client, 1).await,
            Some(Requests_NetworkError::Unknown)
        );
        adopt(&ui_client, &source, 0, 2, true, Some(host.id));
        assert_eq!(
            take_request_finished_error(&mut ui_client, 2).await,
            Some(Requests_NetworkError::Unknown)
        );

        // Once the host holds the request, naming the client that created the lease does not take it from the host.
        // NB: The request is still with the client that created the lease, or the host would have nothing to adopt.
        designate_request_adopter(&mut service, &source, 0, host.id).await;
        adopt(&host, &source, 0, 1, true, None);
        assert_eq!(take_cookie_request(&mut service).await.client_id, host.id);
        adopt(&ui_client, &source, 0, 3, true, Some(source.id));
        assert_eq!(
            take_request_finished_error(&mut ui_client, 3).await,
            Some(Requests_NetworkError::Unknown)
        );

        adopt(&ui_client, &source, 0, 4, true, Some(host.id));
        assert_eq!(take_cookie_request(&mut service).await.client_id, ui_client.id);
        ui_client.wait_until_messages_are_handled().await;

        // NB: The lease is still there and names the UI process's client as its owner, or this would fail.
        adopt(&ui_client, &source, 0, 5, true, Some(ui_client.id));
        let cookie_request = take_cookie_request(&mut service).await;
        assert_eq!(cookie_request.client_id, ui_client.id);
        assert_eq!(cookie_request.request_id, 5);
    });
}

// An adoption that does not keep the lease ends it.
#[test]
fn ui_process_client_adoption_can_end_the_lease() {
    run_test(default_options(), async |mut service| {
        let source = connect(&mut service).await;
        let mut ui_client = connect_ui_client(&mut service).await;

        start(&source, 0);
        take_cookie_request(&mut service).await;

        adopt(&ui_client, &source, 0, 1, false, Some(source.id));
        assert_eq!(take_cookie_request(&mut service).await.client_id, ui_client.id);

        // NB: The request is with the UI process's client now, which could adopt it again if it were still leased.
        adopt(&ui_client, &source, 0, 2, false, Some(ui_client.id));
        assert_eq!(
            take_request_finished_error(&mut ui_client, 2).await,
            Some(Requests_NetworkError::Unknown)
        );
    });
}

// While the UI process holds a leased request, it may take it back by naming the client it designated to adopt it,
// whose adoption then fails.
#[test]
fn ui_process_client_takes_back_lease_by_naming_its_designated_adopter() {
    run_test(default_options(), async |mut service| {
        let source = connect(&mut service).await;
        let mut host = connect(&mut service).await;
        let mut ui_client = connect_ui_client(&mut service).await;

        start(&source, 0);
        take_cookie_request(&mut service).await;

        adopt(&ui_client, &source, 0, 1, true, Some(source.id));
        assert_eq!(take_cookie_request(&mut service).await.client_id, ui_client.id);

        // The host is not designated yet, so its name takes nothing. The lease stays, as the adoption below shows.
        adopt(&ui_client, &source, 0, 2, false, Some(host.id));
        assert_eq!(
            take_request_finished_error(&mut ui_client, 2).await,
            Some(Requests_NetworkError::Unknown)
        );

        designate_request_adopter(&mut service, &source, 0, host.id).await;
        adopt(&ui_client, &source, 0, 3, false, Some(host.id));
        let cookie_request = take_cookie_request(&mut service).await;
        assert_eq!(cookie_request.client_id, ui_client.id);
        assert_eq!(cookie_request.request_id, 3);

        adopt(&host, &source, 0, 1, true, None);
        assert_eq!(
            take_request_finished_error(&mut host, 1).await,
            Some(Requests_NetworkError::Unknown)
        );
        host.wait_until_messages_are_handled().await;
    });
}

// The client that adopted a leased request owns it while it stays open, whichever client its process has since been
// given, and only its name lets the UI process take the request.
#[test]
fn ui_process_client_adopts_from_the_client_that_adopted_a_lease() {
    run_test(default_options(), async |mut service| {
        let source = connect(&mut service).await;
        let host = connect(&mut service).await;
        let later_host = connect(&mut service).await;
        let mut ui_client = connect_ui_client(&mut service).await;

        start(&source, 0);
        take_cookie_request(&mut service).await;

        designate_request_adopter(&mut service, &source, 0, host.id).await;
        adopt(&host, &source, 0, 1, true, None);
        assert_eq!(take_cookie_request(&mut service).await.client_id, host.id);

        adopt(&ui_client, &source, 0, 1, false, Some(later_host.id));
        assert_eq!(
            take_request_finished_error(&mut ui_client, 1).await,
            Some(Requests_NetworkError::Unknown)
        );

        // NB: The request is still with the host, or its name would take nothing.
        adopt(&ui_client, &source, 0, 2, false, Some(host.id));
        assert_eq!(take_cookie_request(&mut service).await.client_id, ui_client.id);
        ui_client.wait_until_messages_are_handled().await;

        // The adoption did not keep the lease, so there is nothing left to adopt.
        adopt(&ui_client, &source, 0, 3, false, Some(ui_client.id));
        assert_eq!(
            take_request_finished_error(&mut ui_client, 3).await,
            Some(Requests_NetworkError::Unknown)
        );
    });
}

// A designated client that disconnects before it adopts takes its designation with it, and the UI process keeps the
// lease it holds.
#[test]
fn designated_client_disconnecting_before_adopting_ends_the_designation() {
    run_test(default_options(), async |mut service| {
        let source = connect(&mut service).await;
        let host = connect(&mut service).await;
        let mut ui_client = connect_ui_client(&mut service).await;

        start(&source, 0);
        take_cookie_request(&mut service).await;

        adopt(&ui_client, &source, 0, 1, true, Some(source.id));
        take_cookie_request(&mut service).await;

        designate_request_adopter(&mut service, &source, 0, host.id).await;
        let host_client_id = host.id;
        disconnect(&mut service, host).await;

        adopt(&ui_client, &source, 0, 2, false, Some(host_client_id));
        assert_eq!(
            take_request_finished_error(&mut ui_client, 2).await,
            Some(Requests_NetworkError::Unknown)
        );
        ui_client.wait_until_messages_are_handled().await;

        // NB: The lease still names the UI process's client as its owner, or this would fail.
        adopt(&ui_client, &source, 0, 3, false, Some(ui_client.id));
        let cookie_request = take_cookie_request(&mut service).await;
        assert_eq!(cookie_request.client_id, ui_client.id);
        assert_eq!(cookie_request.request_id, 3);
    });
}

// A client that disconnects after it adopted a leased request takes the lease with it, and naming it fails the
// adoption as any lease that is gone does.
#[test]
fn owning_client_disconnecting_after_adopting_ends_the_lease() {
    run_test(default_options(), async |mut service| {
        let source = connect(&mut service).await;
        let host = connect(&mut service).await;
        let mut ui_client = connect_ui_client(&mut service).await;

        start(&source, 0);
        take_cookie_request(&mut service).await;

        designate_request_adopter(&mut service, &source, 0, host.id).await;
        adopt(&host, &source, 0, 1, true, None);
        take_cookie_request(&mut service).await;

        let host_client_id = host.id;
        disconnect(&mut service, host).await;

        adopt(&ui_client, &source, 0, 1, false, Some(host_client_id));
        assert_eq!(
            take_request_finished_error(&mut ui_client, 1).await,
            Some(Requests_NetworkError::Unknown)
        );
        ui_client.wait_until_messages_are_handled().await;
    });
}

#[test]
fn live_request_id_cannot_be_reused_for_a_connection() {
    run_test(default_options(), async |mut service| {
        let mut client = connect(&mut service).await;

        start(&client, 0);
        take_cookie_request(&mut service).await;

        client.post(request_server::messages::EnsureConnection {
            request_id: 0,
            url: wire_url(DEFAULT_URL),
            cache_level: RequestServer_CacheLevel::CreateConnection,
        });
        client.wait_until_closed().await;
    });
}

#[test]
fn live_request_id_cannot_be_reused_for_an_adopted_request() {
    run_test(default_options(), async |mut service| {
        let source = connect(&mut service).await;
        let mut target = connect(&mut service).await;

        start(&source, 0);
        take_cookie_request(&mut service).await;
        start(&target, 1);
        take_cookie_request(&mut service).await;

        adopt(&target, &source, 0, 1, false, None);
        target.wait_until_closed().await;
    });
}

#[test]
fn live_websocket_id_cannot_be_reused() {
    run_test(default_options(), async |mut service| {
        let mut client = connect(&mut service).await;

        client.post(websocket(0, WEBSOCKET_URL));
        take_cookie_request(&mut service).await;
        client.wait_until_messages_are_handled().await;

        client.post(websocket(0, WEBSOCKET_URL));
        client.wait_until_closed().await;
    });
}

#[test]
fn websockets_per_client_are_limited() {
    run_test(default_options(), async |mut service| {
        let mut client = connect(&mut service).await;

        // Pending WebSockets count towards the limit too.
        for websocket_id in 0..256 {
            client.post(websocket(websocket_id, WEBSOCKET_URL));
        }

        client.post(websocket(256, WEBSOCKET_URL));
        assert_eq!(take_websocket_closed(&mut client).await, 256);
        client.wait_until_messages_are_handled().await;
    });
}

#[test]
fn duplicate_cookie_response_is_rejected() {
    run_test(default_options(), async |mut service| {
        let client = connect(&mut service).await;
        start(&client, 0);
        let cookie_request = take_cookie_request(&mut service).await;

        answer_cookie_request(&service, &cookie_request);
        service.wait_until_messages_are_handled().await;

        answer_cookie_request(&service, &cookie_request);
        service.wait_until_closed().await;
    });
}

#[test]
fn known_hsts_host_lookup_is_answered_by_the_ui_process() {
    run_test(default_options(), async |mut service| {
        let mut client = connect(&mut service).await;

        look_up_known_hsts_host(&client, 7);
        let lookup = take_known_hsts_host_lookup(&mut service).await;
        assert_eq!(lookup.client_id, client.id);
        assert_eq!(lookup.lookup_id, 7);
        assert_eq!(lookup.host.as_bytes(), b"example.com");

        looked_up_known_hsts_host(&service, client.id, 7, false);
        let answer = take_known_hsts_host_answer(&mut client).await;
        assert_eq!(answer.lookup_id, 7);
        assert!(!answer.is_known);
        service.wait_until_messages_are_handled().await;
    });
}

#[test]
fn known_hsts_host_lookup_without_a_ui_process_answers_that_the_host_is_known() {
    run_test(default_options(), async |mut service| {
        let mut client = connect(&mut service).await;

        // NB: Nothing tells the test when the service has noticed that the UI process went away. The service hangs up
        //     on a UI process that answers a cookie lookup for a connection, and that the test can wait for.
        retrieved_http_cookie(&service, client.id, 0, RequestServer_RequestType::Connect, 0);
        service.wait_until_closed().await;

        look_up_known_hsts_host(&client, 0);
        let answer = take_known_hsts_host_answer(&mut client).await;
        assert_eq!(answer.lookup_id, 0);
        assert!(answer.is_known);
    });
}

#[test]
fn an_unexpected_control_reply_discards_later_messages_but_keeps_clients_connected() {
    run_test(default_options(), async |mut service| {
        let mut client = connect(&mut service).await;
        look_up_known_hsts_host(&client, 1);
        take_known_hsts_host_lookup(&mut service).await;

        // Only RequestServer answers BindClientToSite. The lookup answer behind this reply must never reach the client.
        service.post(request_server_control::messages::BindClientToSiteResponse);
        looked_up_known_hsts_host(&service, client.id, 1, false);
        service.wait_until_closed().await;

        look_up_known_hsts_host(&client, 2);
        let answer = take_known_hsts_host_answer(&mut client).await;
        assert_eq!(answer.lookup_id, 2);
        assert!(answer.is_known);
    });
}

#[test]
fn live_known_hsts_host_lookup_id_cannot_be_reused() {
    run_test(default_options(), async |mut service| {
        let mut client = connect(&mut service).await;

        look_up_known_hsts_host(&client, 0);
        take_known_hsts_host_lookup(&mut service).await;
        client.wait_until_messages_are_handled().await;

        look_up_known_hsts_host(&client, 0);
        client.wait_until_closed().await;
    });
}

#[test]
fn duplicate_known_hsts_host_answer_is_rejected() {
    run_test(default_options(), async |mut service| {
        let client = connect(&mut service).await;
        look_up_known_hsts_host(&client, 0);
        take_known_hsts_host_lookup(&mut service).await;

        looked_up_known_hsts_host(&service, client.id, 0, true);
        service.wait_until_messages_are_handled().await;

        looked_up_known_hsts_host(&service, client.id, 0, true);
        service.wait_until_closed().await;
    });
}

#[test]
fn known_hsts_host_answer_for_disconnected_client_is_ignored() {
    run_test(default_options(), async |mut service| {
        looked_up_known_hsts_host(&service, -1, 0, true);

        service.wait_until_messages_are_handled().await;
    });
}

#[test]
fn transferring_request_reissues_cookie_lookup_for_new_owner() {
    run_test(default_options(), async |mut service| {
        let source = connect(&mut service).await;
        let target = connect(&mut service).await;

        start(&source, 0);
        let initial_cookie_request = take_cookie_request(&mut service).await;
        assert_eq!(initial_cookie_request.client_id, source.id);
        assert_eq!(initial_cookie_request.request_id, 0);

        designate_request_adopter(&mut service, &source, 0, target.id).await;
        adopt(&target, &source, 0, 1, false, None);
        let transferred_cookie_request = take_cookie_request(&mut service).await;
        assert_eq!(transferred_cookie_request.client_id, target.id);
        assert_eq!(transferred_cookie_request.request_id, 1);

        assert_ne!(
            initial_cookie_request.cookie_request_id,
            transferred_cookie_request.cookie_request_id
        );

        answer_cookie_request(&service, &initial_cookie_request);
        service.wait_until_messages_are_handled().await;
    });
}

// A request waits for the UI process to store its response's cookies before its client sees the response. If the
// request moves to another client meanwhile, the acknowledgement for its old IDs can no longer reach it, so
// RequestServer asks again on behalf of the new owner.
#[test]
fn transferring_request_reissues_response_storage_for_new_owner() {
    run_test(default_options(), async |mut service| {
        let source = connect(&mut service).await;
        let target = connect(&mut service).await;
        let http_server = TestHttpServer::start(SET_COOKIE_RESPONSE).await;

        start_for_url(&source, 0, &http_server.url("/"));
        let cookie_request = take_cookie_request(&mut service).await;
        answer_cookie_request(&service, &cookie_request);

        let initial_storage_request = wait_for_storage_request(&mut service).await;
        assert_eq!(initial_storage_request.client_id, source.id);
        assert_eq!(initial_storage_request.request_id, 0);
        assert_eq!(initial_storage_request.cookies.len(), 1);

        designate_request_adopter(&mut service, &source, 0, target.id).await;
        adopt(&target, &source, 0, 1, false, None);
        let transferred_storage_request = wait_for_storage_request(&mut service).await;
        assert_eq!(transferred_storage_request.client_id, target.id);
        assert_eq!(transferred_storage_request.request_id, 1);
        assert_eq!(transferred_storage_request.cookies.len(), 1);
        assert_ne!(
            initial_storage_request.store_request_id,
            transferred_storage_request.store_request_id
        );

        // The acknowledgement for the old IDs names a request that is gone, and is ignored. The one for the new owner
        // lets the response through.
        stored_response_cookies_and_hsts_policy(&service, source.id, 0, initial_storage_request.store_request_id);
        stored_response_cookies_and_hsts_policy(&service, target.id, 1, transferred_storage_request.store_request_id);
        service.wait_until_messages_are_handled().await;
    });
}

#[test]
fn url_credentials_are_not_sent() {
    run_test(default_options(), async |mut service| {
        let client = connect(&mut service).await;
        let http_server = TestHttpServer::start(SET_COOKIE_RESPONSE).await;

        let url = format!("http://user:secret@127.0.0.1:{}/", http_server.port());

        start_for_url(&client, 0, &url);
        let cookie_request = take_cookie_request(&mut service).await;
        answer_cookie_request(&service, &cookie_request);
        wait_for_storage_request(&mut service).await;

        let request_heads = http_server.request_heads();
        let received_request = &request_heads[0];
        assert!(received_request.starts_with("GET / HTTP/1.1\r\n"), "{received_request}");
        assert!(
            !received_request.to_ascii_lowercase().contains("authorization"),
            "{received_request}"
        );
        assert!(!received_request.contains("user"), "{received_request}");
    });
}

const STORED_AUTHORIZATION: &str = "Basic dXNlcjpwYXNzd29yZA==";
const STORED_AUTHENTICATION_ENTRY_ID: u64 = 7;

fn answer_cookie_request_with_stored_credentials(service: &TestService, cookie_request: &CookieRequest) {
    service.post(request_server_control::messages::RetrievedHttpCookie {
        client_id: cookie_request.client_id,
        request_id: cookie_request.request_id,
        request_type: cookie_request.request_type,
        cookie_request_id: cookie_request.cookie_request_id,
        cookie: "".into(),
        authorization: Some(ByteString(STORED_AUTHORIZATION.as_bytes().to_vec())),
        authentication_entry_id: Some(STORED_AUTHENTICATION_ENTRY_ID),
    });
}

#[test]
fn stored_credentials_are_sent() {
    run_test(default_options(), async |mut service| {
        let client = connect(&mut service).await;
        let http_server = TestHttpServer::start(SET_COOKIE_RESPONSE).await;

        start_for_url(&client, 0, &format!("http://127.0.0.1:{}/", http_server.port()));
        let cookie_request = take_cookie_request(&mut service).await;
        assert!(cookie_request.wants_authorization);
        assert!(cookie_request.authentication_entry_id.is_none());
        answer_cookie_request_with_stored_credentials(&service, &cookie_request);
        let storage_request = wait_for_storage_request(&mut service).await;
        assert!(storage_request.rejected_authentication_entry_id.is_none());

        let received_request = &http_server.request_heads()[0];
        assert!(
            received_request.contains(&format!("Authorization: {STORED_AUTHORIZATION}")),
            "{received_request}"
        );
    });
}

#[test]
fn stored_credentials_that_a_server_rejects_are_reported() {
    const CHALLENGE_RESPONSE: &str = "HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Negotiate\r\nWWW-Authenticate: Basic realm=\"the realm\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";

    run_test(default_options(), async |mut service| {
        let mut client = connect(&mut service).await;
        let http_server = TestHttpServer::start(CHALLENGE_RESPONSE).await;
        let url = format!("http://127.0.0.1:{}/", http_server.port());

        start_for_url(&client, 0, &url);
        let cookie_request = take_cookie_request(&mut service).await;
        answer_cookie_request_with_stored_credentials(&service, &cookie_request);
        let storage_request = wait_for_storage_request(&mut service).await;
        assert_eq!(
            storage_request.rejected_authentication_entry_id,
            Some(STORED_AUTHENTICATION_ENTRY_ID)
        );
        assert_eq!(
            storage_request
                .rejected_authentication_realm
                .as_ref()
                .map(|realm| realm.0.as_slice()),
            Some(b"the realm".as_slice())
        );

        client.post(request_server::messages::StartRequest {
            request_headers: vec![header("Authorization", "Bearer token")],
            ..request(1, &url)
        });
        let cookie_request = take_cookie_request(&mut service).await;
        answer_cookie_request_with_stored_credentials(&service, &cookie_request);
        // The response would wait for the Hub process if there were an entry to remove.
        assert_eq!(client.wait_for_headers(1).await.status_code, Some(401));
    });
}

#[test]
fn a_prompt_for_credentials_goes_to_the_ui_process_and_back() {
    run_test(default_options(), async |mut service| {
        let mut client = connect(&mut service).await;
        let prompt = |prompt_id| request_server::messages::PromptForCredentials {
            prompt_id,
            page_id: 3,
            url: wire_url("http://example.com/protected/page"),
            network_isolation_key: None,
            realm: ByteString(b"the realm".to_vec()),
        };
        let take_prompt = async |service: &mut TestService| {
            service
                .wait_for(|message| match message {
                    request_server_control_client::Message::PromptForCredentials(prompt) => Some(prompt),
                    _ => None,
                })
                .await
        };
        let prompted = |client_id, prompt_id, entry_id| request_server_control::messages::PromptedForCredentials {
            client_id,
            prompt_id,
            entry_id,
        };

        client.post(prompt(0));
        let forwarded = take_prompt(&mut service).await;
        assert_eq!(forwarded.page_id, 3);
        assert_eq!(forwarded.realm.0, b"the realm");
        service.post(prompted(forwarded.client_id, forwarded.prompt_id, Some(9)));
        let outcome = client
            .wait_for(|message| match message {
                request_client::Message::PromptedForCredentials(prompted) => Some(prompted),
                _ => None,
            })
            .await;
        assert_eq!((outcome.prompt_id, outcome.entry_id), (0, Some(9)));

        client.post(prompt(1));
        let forwarded = take_prompt(&mut service).await;
        client.post(request_server::messages::ClosePromptForCredentials { prompt_id: 1 });
        let closed = service
            .wait_for(|message| match message {
                request_server_control_client::Message::ClosePromptForCredentials(closed) => Some(closed),
                _ => None,
            })
            .await;
        assert_eq!((closed.client_id, closed.prompt_id), (forwarded.client_id, 1));
        service.post(prompted(forwarded.client_id, 1, Some(9)));

        client.post(prompt(2));
        let forwarded = take_prompt(&mut service).await;
        service.post(prompted(forwarded.client_id, forwarded.prompt_id, None));
        let outcome = client
            .wait_for(|message| match message {
                request_client::Message::PromptedForCredentials(prompted) => Some(prompted),
                _ => None,
            })
            .await;
        assert_eq!((outcome.prompt_id, outcome.entry_id), (2, None));
    });
}

#[test]
fn a_response_that_varies_on_authorization_is_not_stored_for_a_request_without_the_header() {
    let cache_directory = TemporaryDirectory::new("stored-credentials-vary");
    let options = Options {
        disk_cache: Some(create_test_disk_cache(&cache_directory)),
        ..default_options()
    };
    run_test(options, async |mut service| {
        let mut client = connect_ui_client(&mut service).await;
        let http_server = TestHttpServer::start(
            "HTTP/1.1 200 OK\r\nCache-Control: max-age=600\r\nVary: Authorization\r\nContent-Length: 2\r\n\
             Connection: close\r\n\r\nok",
        )
        .await;
        let cacheable_request = |request_id, path| request_server::messages::StartRequest {
            request_headers: vec![header(TEST_CACHE_ENABLED_HEADER, "1")],
            network_isolation_key: Some(network_isolation_key("http://localhost", Some("http://localhost"))),
            ..request(request_id, &http_server.url(path))
        };

        for request_id in [0, 1] {
            client.post(cacheable_request(request_id, "/stored"));
            let cookie_request = take_cookie_request(&mut service).await;
            answer_cookie_request_with_stored_credentials(&service, &cookie_request);
            assert_eq!(take_request_finished_error(&mut client, request_id).await, None);
        }

        // Credentials stored after an anonymous response are sent with the next request for it.
        client.post(cacheable_request(2, "/plain"));
        let cookie_request = take_cookie_request(&mut service).await;
        answer_cookie_request(&service, &cookie_request);
        assert_eq!(take_request_finished_error(&mut client, 2).await, None);
        client.post(cacheable_request(3, "/plain"));
        let cookie_request = take_cookie_request(&mut service).await;
        answer_cookie_request_with_stored_credentials(&service, &cookie_request);
        assert_eq!(take_request_finished_error(&mut client, 3).await, None);

        let request_heads = http_server.request_heads();
        let heads_for = |path: &str| {
            request_heads
                .iter()
                .filter(|head| head.starts_with(&format!("GET {path} ")))
                .collect::<Vec<_>>()
        };
        assert_eq!(heads_for("/stored").len(), 2, "{request_heads:?}");
        let plain_heads = heads_for("/plain");
        assert_eq!(plain_heads.len(), 2, "{request_heads:?}");
        assert!(
            plain_heads[1].contains(&format!("Authorization: {STORED_AUTHORIZATION}")),
            "{request_heads:?}"
        );
    });
}

/// Runs two services that open the same disk cache, as two sessions do. A disk cache in test mode starts out empty,
/// so the services open it as a browser does.
fn run_test_with_an_earlier_and_a_later_session<Test: Future<Output = ()>>(
    name: &str,
    test: impl FnOnce(TestService, TestService) -> Test,
) {
    let cache_directory = TemporaryDirectory::new(name);
    let options = || {
        let deferred_invoke = |function: Box<dyn FnOnce()>| {
            tokio::task::spawn_local(async move { function() });
        };
        Options {
            disk_cache: DiskCache::create(Mode::Normal, cache_directory.path(), deferred_invoke)
                .expect("the disk cache is made"),
            ..default_options()
        }
    };
    run_test_with_two_services(options(), options(), test);
}

#[test]
fn a_response_to_stored_credentials_of_an_earlier_session_is_validated() {
    run_test_with_an_earlier_and_a_later_session(
        "stored-credentials-earlier-session",
        async |mut earlier, mut later| {
            let mut earlier_client = connect_ui_client(&mut earlier).await;
            let mut later_client = connect_ui_client(&mut later).await;
            let http_server = TestHttpServer::start(
                "HTTP/1.1 200 OK\r\nCache-Control: max-age=86400\r\nETag: \"v1\"\r\nContent-Length: 2\r\n\
             Connection: close\r\n\r\nok",
            )
            .await;
            let cacheable_request = |request_id, path| request_server::messages::StartRequest {
                network_isolation_key: Some(network_isolation_key("http://localhost", Some("http://localhost"))),
                ..request(request_id, &http_server.url(path))
            };

            earlier_client.post(cacheable_request(0, "/stored"));
            let cookie_request = take_cookie_request(&mut earlier).await;
            answer_cookie_request_with_stored_credentials(&earlier, &cookie_request);
            assert_eq!(take_request_finished_error(&mut earlier_client, 0).await, None);
            earlier_client.post(cacheable_request(1, "/plain"));
            let cookie_request = take_cookie_request(&mut earlier).await;
            answer_cookie_request(&earlier, &cookie_request);
            assert_eq!(take_request_finished_error(&mut earlier_client, 1).await, None);

            later_client.post(cacheable_request(0, "/stored"));
            let cookie_request = take_cookie_request(&mut later).await;
            answer_cookie_request(&later, &cookie_request);
            assert_eq!(take_request_finished_error(&mut later_client, 0).await, None);
            later_client.post(cacheable_request(1, "/plain"));
            assert_eq!(take_request_finished_error(&mut later_client, 1).await, None);

            let request_heads = http_server.request_heads();
            let heads_for = |path: &str| {
                request_heads
                    .iter()
                    .filter(|head| head.starts_with(&format!("GET {path} ")))
                    .collect::<Vec<_>>()
            };
            let stored_heads = heads_for("/stored");
            assert_eq!(stored_heads.len(), 2, "{request_heads:?}");
            assert!(stored_heads[1].contains("If-None-Match: \"v1\""), "{request_heads:?}");
            assert_eq!(heads_for("/plain").len(), 1, "{request_heads:?}");
        },
    );
}

#[test]
fn a_response_that_stored_credentials_freshened_is_validated_in_a_later_session() {
    run_test_with_an_earlier_and_a_later_session("stored-credentials-freshened", async |mut earlier, mut later| {
        let mut earlier_client = connect_ui_client(&mut earlier).await;
        let mut later_client = connect_ui_client(&mut later).await;
        let http_server = ScriptedHttpServer::start(|connection_index| {
            Some(ServerResponse::at_once(if connection_index == 0 {
                "HTTP/1.1 200 OK\r\nCache-Control: max-age=86400\r\nETag: \"v1\"\r\nContent-Length: 2\r\n\
                 Connection: close\r\n\r\nok"
            } else {
                "HTTP/1.1 304 Not Modified\r\nETag: \"v1\"\r\nConnection: close\r\n\r\n"
            }))
        });
        let url = http_server.url("/");
        let cacheable_request = |request_id, cache_mode| request_server::messages::StartRequest {
            network_isolation_key: Some(network_isolation_key("http://localhost", Some("http://localhost"))),
            cache_mode: HTTP_CacheMode(cache_mode),
            ..request(request_id, &url)
        };

        earlier_client.post(cacheable_request(0, CacheMode::Default));
        let cookie_request = take_cookie_request(&mut earlier).await;
        answer_cookie_request(&earlier, &cookie_request);
        assert_eq!(take_request_finished_error(&mut earlier_client, 0).await, None);

        earlier_client.post(cacheable_request(1, CacheMode::NoCache));
        let cookie_request = take_cookie_request(&mut earlier).await;
        answer_cookie_request_with_stored_credentials(&earlier, &cookie_request);
        assert_eq!(take_request_finished_error(&mut earlier_client, 1).await, None);
        assert_eq!(http_server.connection_count(), 2);

        later_client.post(cacheable_request(0, CacheMode::Default));
        let cookie_request = take_cookie_request(&mut later).await;
        answer_cookie_request(&later, &cookie_request);
        assert_eq!(take_request_finished_error(&mut later_client, 0).await, None);
        assert_eq!(http_server.connection_count(), 3);
    });
}

#[test]
fn stored_credentials_do_not_replace_those_of_a_request() {
    run_test(default_options(), async |mut service| {
        let client = connect(&mut service).await;
        let http_server = TestHttpServer::start(SET_COOKIE_RESPONSE).await;

        client.post(request_server::messages::StartRequest {
            request_headers: vec![header("Authorization", "Bearer token")],
            ..request(0, &format!("http://127.0.0.1:{}/", http_server.port()))
        });
        let cookie_request = take_cookie_request(&mut service).await;
        assert!(!cookie_request.wants_authorization);
        answer_cookie_request_with_stored_credentials(&service, &cookie_request);
        wait_for_storage_request(&mut service).await;

        let received_request = &http_server.request_heads()[0];
        assert!(
            received_request.contains("Authorization: Bearer token"),
            "{received_request}"
        );
        assert!(!received_request.contains(STORED_AUTHORIZATION), "{received_request}");

        let url = format!("http://user:secret@127.0.0.1:{}/", http_server.port());
        start_for_url(&client, 1, &url);
        let cookie_request = take_cookie_request(&mut service).await;
        assert!(!cookie_request.wants_authorization);
        answer_cookie_request(&service, &cookie_request);
        wait_for_storage_request(&mut service).await;

        client.post(request_server::messages::StartRequest {
            authentication_entry_id: Some(STORED_AUTHENTICATION_ENTRY_ID),
            ..request(2, &url)
        });
        let cookie_request = take_cookie_request(&mut service).await;
        assert!(cookie_request.wants_authorization);
        assert_eq!(
            cookie_request.authentication_entry_id,
            Some(STORED_AUTHENTICATION_ENTRY_ID)
        );
        answer_cookie_request_with_stored_credentials(&service, &cookie_request);
        wait_for_storage_request(&mut service).await;

        let received_request = &http_server.request_heads()[2];
        assert!(
            received_request.contains(&format!("Authorization: {STORED_AUTHORIZATION}")),
            "{received_request}"
        );
    });
}

/// Starts a local HTTP server that reads requests and never answers them.
fn start_silent_server() -> ScriptedHttpServer {
    ScriptedHttpServer::start(|_| None)
}

// Transferred requests retain the original connection object, but must not retain its other work.
#[test]
fn disconnected_client_requests_stop_while_a_transferred_request_lives_on() {
    run_test(default_options(), async |mut service| {
        let source = connect(&mut service).await;
        let mut target = connect(&mut service).await;
        let transferred_server = start_silent_server();
        let websocket_server = start_silent_server();

        start_for_url(&source, 0, &transferred_server.url("/"));
        let cookie_request = take_cookie_request(&mut service).await;
        assert_eq!(cookie_request.request_type, RequestServer_RequestType::Fetch);
        answer_cookie_request(&service, &cookie_request);

        let websocket_url = format!("ws://127.0.0.1:{}/", websocket_server.port());
        source.post(websocket(0, &websocket_url));
        let cookie_request = take_cookie_request(&mut service).await;
        assert_eq!(cookie_request.request_type, RequestServer_RequestType::WebSocket);
        answer_cookie_request(&service, &cookie_request);

        transferred_server.wait_for_requests(1).await;
        websocket_server.wait_for_requests(1).await;

        designate_request_adopter(&mut service, &source, 0, target.id).await;
        adopt(&target, &source, 0, 0, false, None);
        // NB: The service hears of the adoption and of the disconnection on two sockets, so the test sees the one
        //     through before it causes the other.
        target.wait_until_messages_are_handled().await;
        let source_client_id = source.id;
        drop(source);

        websocket_server.wait_until_peer_closed(0).await;
        assert_eq!(transferred_server.closed_connection_count(), 0);

        // NB: The transfer still runs in the multi handle of the client that started it. The UI process keeps the
        //     RequestServer of a site for as long as it has clients, so it only hears that the client is gone once the
        //     transfer is.
        let mut is_source_reported_gone = false;
        service
            .handle_messages_until(target.wait_until_messages_are_handled(), |_, message| {
                if let request_server_control_client::Message::ClientDisconnected(disconnected) = message {
                    is_source_reported_gone |= disconnected.client_id == source_client_id;
                }
            })
            .await;
        assert!(!is_source_reported_gone);

        target.stop_request(0).await;
        wait_until_reported_gone(&mut service, source_client_id).await;
    });
}

#[test]
fn a_disconnected_client_closes_its_prompts_while_a_transferred_request_lives_on() {
    run_test(default_options(), async |mut service| {
        let source = connect(&mut service).await;
        let mut target = connect(&mut service).await;
        let transferred_server = start_silent_server();

        start_for_url(&source, 0, &transferred_server.url("/"));
        let cookie_request = take_cookie_request(&mut service).await;
        answer_cookie_request(&service, &cookie_request);
        transferred_server.wait_for_requests(1).await;

        source.post(request_server::messages::PromptForCredentials {
            prompt_id: 4,
            page_id: 3,
            url: wire_url("http://example.com/protected/page"),
            network_isolation_key: None,
            realm: ByteString(b"the realm".to_vec()),
        });
        service
            .wait_for(|message| match message {
                request_server_control_client::Message::PromptForCredentials(prompt) => Some(prompt),
                _ => None,
            })
            .await;

        designate_request_adopter(&mut service, &source, 0, target.id).await;
        adopt(&target, &source, 0, 0, false, None);
        target.wait_until_messages_are_handled().await;
        let source_client_id = source.id;
        drop(source);

        let mut is_source_reported_gone = false;
        let closed = service
            .wait_for(|message| match message {
                request_server_control_client::Message::ClientDisconnected(disconnected) => {
                    is_source_reported_gone |= disconnected.client_id == source_client_id;
                    None
                }
                request_server_control_client::Message::ClosePromptForCredentials(closed) => Some(closed),
                _ => None,
            })
            .await;
        assert_eq!((closed.client_id, closed.prompt_id), (source_client_id, 4));
        assert!(!is_source_reported_gone);

        target.stop_request(0).await;
        wait_until_reported_gone(&mut service, source_client_id).await;
    });
}

#[test]
fn interim_response_fields_are_not_part_of_the_response() {
    run_test(default_options(), async |mut service| {
        let client = connect(&mut service).await;
        let http_server = TestHttpServer::start(
            "HTTP/1.1 103 Early Hints\r\nSet-Cookie: interim=evil\r\nLink: </style.css>; rel=preload\r\n\r\n\
             HTTP/1.1 200 OK\r\nSet-Cookie: session=fresh\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
        )
        .await;

        start_for_url(&client, 0, &http_server.url("/"));
        let cookie_request = take_cookie_request(&mut service).await;
        answer_cookie_request(&service, &cookie_request);

        let storage_request = wait_for_storage_request(&mut service).await;
        assert_eq!(storage_request.cookies.len(), 1);
        assert_eq!(storage_request.cookies[0].name.as_bytes(), b"session");
    });
}

fn response_with_header_fields(count: usize) -> String {
    let mut response = "HTTP/1.1 200 OK\r\n".to_owned();
    for index in 0..count {
        response.push_str(&format!("X-Field-{index}: {index}\r\n"));
    }
    response.push_str("Content-Length: 2\r\nConnection: close\r\n\r\nok");
    response
}

#[test]
fn response_header_names_use_the_first_casing() {
    run_test(default_options(), async |mut service| {
        let mut client = connect(&mut service).await;
        let http_server = TestHttpServer::start(
            "HTTP/1.1 200 OK\r\nX-Field: a\r\nx-FIELD: b\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
        )
        .await;

        start_for_url(&client, 0, &http_server.url("/"));
        let cookie_request = take_cookie_request(&mut service).await;
        answer_cookie_request(&service, &cookie_request);

        let headers = client.wait_for_headers(0).await;
        let names: Vec<&[u8]> = headers
            .response_headers
            .iter()
            .filter(|header| header.name.0.eq_ignore_ascii_case(b"X-Field"))
            .map(|header| header.name.0.as_slice())
            .collect();
        assert_eq!(names, [b"X-Field", b"X-Field"]);
    });
}

#[test]
fn responses_with_too_many_header_fields_fail() {
    for (field_count, should_fail) in [(900, false), (1001, true)] {
        run_test(default_options(), async |mut service| {
            let mut client = connect(&mut service).await;
            let http_server = TestHttpServer::start(response_with_header_fields(field_count)).await;

            start_for_url(&client, 0, &http_server.url("/"));
            let cookie_request = take_cookie_request(&mut service).await;
            answer_cookie_request(&service, &cookie_request);

            let network_error = take_request_finished_error(&mut client, 0).await;
            assert_eq!(network_error.is_some(), should_fail, "{field_count} fields");
        });
    }
}

#[test]
fn background_revalidation_stores_response_cookies() {
    // Isolate the cache from tests running concurrently.
    let cache_directory = TemporaryDirectory::new("cookie-responses");
    let options = Options {
        disk_cache: Some(create_test_disk_cache(&cache_directory)),
        ..default_options()
    };
    run_test(options, async |mut service| {
        let mut client = connect_ui_client(&mut service).await;
        // Serves a stale response, then revalidates with a 304 that deletes a cookie.
        let http_server = ScriptedHttpServer::start(|connection_index| {
            Some(ServerResponse::at_once(if connection_index == 0 {
                "HTTP/1.1 200 OK\r\nCache-Control: max-age=0, stale-while-revalidate=600\r\nETag: \"v1\"\r\n\
                     Content-Length: 2\r\nConnection: close\r\n\r\nok"
            } else {
                "HTTP/1.1 304 Not Modified\r\nETag: \"v1\"\r\nSet-Cookie: session=; Max-Age=0\r\n\
                     Connection: close\r\n\r\n"
            }))
        });
        let url = http_server.url("/");

        let cacheable_request = |request_id| request_server::messages::StartRequest {
            request_headers: vec![header(TEST_CACHE_ENABLED_HEADER, "1")],
            // Only requests made for a site reach the cache.
            network_isolation_key: Some(network_isolation_key("http://localhost", Some("http://localhost"))),
            ..request(request_id, &url)
        };

        client.post(cacheable_request(0));
        let cookie_request = take_cookie_request(&mut service).await;
        answer_cookie_request(&service, &cookie_request);

        // The entry is released once the response has been delivered; a request for it then starts the background
        // revalidation.
        assert_eq!(take_request_finished_error(&mut client, 0).await, None);
        client.post(cacheable_request(1));

        let revalidation_cookie_request = take_cookie_request(&mut service).await;
        assert_eq!(
            revalidation_cookie_request.request_type,
            RequestServer_RequestType::BackgroundRevalidation
        );
        answer_cookie_request(&service, &revalidation_cookie_request);

        let storage_request = wait_for_storage_request(&mut service).await;
        assert_eq!(storage_request.client_id, client.id);
        assert_eq!(storage_request.request_id, revalidation_cookie_request.request_id);
        assert_eq!(storage_request.cookies.len(), 1);

        stored_response_cookies_and_hsts_policy(
            &service,
            client.id,
            storage_request.request_id,
            storage_request.store_request_id,
        );
        service.wait_until_messages_are_handled().await;
    });
}

/// Serves a response that the disk cache keeps, then requests it again with a webRequest listener of the response
/// headers that `listen` stands for, and returns the cookies that the service asks to store for the second request.
fn cookies_stored_after_listener(
    cache_name: &str,
    first_response: &'static str,
    second_response: Option<&'static str>,
    listen: impl Fn(&[HTTP_Header]) -> Vec<HTTP_Header>,
) -> Vec<String> {
    let cache_directory = TemporaryDirectory::new(cache_name);
    let options = Options {
        disk_cache: Some(create_test_disk_cache(&cache_directory)),
        ..default_options()
    };
    let stored = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let stored_in_test = stored.clone();
    run_test(options, async move |mut service| {
        let mut client = connect_ui_client(&mut service).await;
        let http_server = ScriptedHttpServer::start(move |connection_index| match connection_index {
            0 => Some(ServerResponse::at_once(first_response)),
            _ => second_response.map(ServerResponse::at_once),
        });
        let url = http_server.url("/");
        let cacheable_request = |request_id| request_server::messages::StartRequest {
            request_headers: vec![header(TEST_CACHE_ENABLED_HEADER, "1")],
            // Only requests made for a site reach the cache.
            network_isolation_key: Some(network_isolation_key("http://localhost", Some("http://localhost"))),
            web_request_type: ByteString(b"xmlhttprequest".to_vec()),
            ..request(request_id, &url)
        };

        client.post(cacheable_request(0));
        let cookie_request = take_cookie_request(&mut service).await;
        answer_cookie_request(&service, &cookie_request);
        assert_eq!(take_request_finished_error(&mut client, 0).await, None);

        service.post(request_server_control::messages::SetWebRequestInterception {
            before_request: false,
            before_send_headers: false,
            headers_received: true,
            finished: false,
            request_body_url_patterns: Vec::new(),
            observed_url_patterns: Vec::new(),
        });
        client.post(cacheable_request(1));
        let finished = client.wait_for_request_finished(1);
        let finished = service
            .handle_messages_until(finished, |service, message| match message {
                request_server_control_client::Message::RetrieveHttpCookie(cookie_request) => {
                    answer_cookie_request(service, &cookie_request);
                }
                request_server_control_client::Message::WebRequestHeadersReceived(received) => {
                    service.post(request_server_control::messages::DecidedWebRequest {
                        web_request_id: received.web_request_id,
                        cancel: false,
                        redirect_url: None,
                        response_body: None,
                        response_content_type: Default::default(),
                        replaces_headers: true,
                        headers: listen(&received.response_headers),
                        extension_request_id: 0,
                        supplied_username: None,
                        supplied_password: Default::default(),
                    });
                }
                request_server_control_client::Message::StoreResponseCookiesAndHstsPolicy(storage_request) => {
                    stored_in_test.borrow_mut().extend(
                        storage_request
                            .cookies
                            .iter()
                            .map(|cookie| cookie.name.as_str().unwrap_or_default().to_owned()),
                    );
                    stored_response_cookies_and_hsts_policy(
                        service,
                        storage_request.client_id,
                        storage_request.request_id,
                        storage_request.store_request_id,
                    );
                }
                _ => {}
            })
            .await;
        assert_eq!(finished.network_error, None);
    });
    stored.take()
}

fn without_set_cookie(headers: &[HTTP_Header]) -> Vec<HTTP_Header> {
    headers
        .iter()
        .filter(|header| !header.name.0.eq_ignore_ascii_case(b"Set-Cookie"))
        .cloned()
        .collect()
}

const REVALIDATED_RESPONSE: &str = "HTTP/1.1 200 OK\r\nCache-Control: no-cache\r\nETag: \"v1\"\r\nContent-Length: 2\r\n\
                                    Connection: close\r\n\r\nok";
const NOT_MODIFIED_WITH_COOKIE: &str =
    "HTTP/1.1 304 Not Modified\r\nETag: \"v1\"\r\nSet-Cookie: session=fresh\r\nConnection: close\r\n\r\n";

#[test]
fn cookies_of_a_304_are_stored_once_listeners_saw_them() {
    let stored = cookies_stored_after_listener(
        "cookie-responses-304-kept",
        REVALIDATED_RESPONSE,
        Some(NOT_MODIFIED_WITH_COOKIE),
        |headers| headers.to_vec(),
    );
    assert_eq!(stored, ["session"]);
}

#[test]
fn cookies_of_a_304_that_a_listener_removes_are_not_stored() {
    let stored = cookies_stored_after_listener(
        "cookie-responses-304-removed",
        REVALIDATED_RESPONSE,
        Some(NOT_MODIFIED_WITH_COOKIE),
        without_set_cookie,
    );
    assert!(stored.is_empty());
}

#[test]
fn cookies_that_a_listener_adds_to_a_cached_response_are_stored() {
    let stored = cookies_stored_after_listener(
        "cookie-responses-cached-added",
        "HTTP/1.1 200 OK\r\nCache-Control: max-age=600\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
        None,
        |headers| {
            let mut headers = headers.to_vec();
            headers.push(header("Set-Cookie", "added=1"));
            headers
        },
    );
    assert_eq!(stored, ["added"]);
}
