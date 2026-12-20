/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::cell::RefCell;
use std::rc::Rc;

use libhttp_rust::cache::{CacheMode, TEST_CACHE_ENABLED_HEADER};
use libipc_rust::wire::ByteString;

use super::harness::{
    TemporaryDirectory, TestHttpServer, TestService, create_test_disk_cache, default_options, header,
    network_isolation_key, run_test, start_request,
};
use crate::ipc_types::{
    HTTP_CacheMode, HTTP_Cookie_IncludeCredentials, RequestServer_SiteBinding, request_server, request_server_control,
    request_server_control_client,
};
use crate::response_body_filter::{
    CHUNK_SIZE, FilterFailure, MAXIMUM_BUFFERED_OUTPUT_SIZE, MAXIMUM_TOTAL_ORIGINAL_BODY_COPY_SIZE,
};
use crate::server::Options;

const FILTER_ID: u64 = 42;
const BODY: &str = "hello filter";

#[derive(Clone, Copy, PartialEq)]
enum FilterAction {
    /// Writes the body in upper case once all of it arrived, then closes.
    UpperCaseAndClose,
    /// Disconnects as soon as the first bytes arrive, without writing.
    DisconnectAtOnce,
    /// Takes each chunk and never writes.
    TakeOnly,
    /// Takes the first chunk, writes it and disconnects, as the UI process does once it got more chunks than the filter
    /// took.
    WriteFirstThenDisconnect,
    /// Takes each chunk and writes it unchanged.
    PassThrough,
}

#[derive(Default)]
struct FilterLog {
    received: Vec<u8>,
    finished: bool,
    failed: Option<u8>,
    /// Whether the filter was asked for, which the UI process does once for a request.
    requested: bool,
}

fn response(status: &str) -> String {
    format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nCache-Control: max-age=3600\r\n\
         Connection: close\r\n\r\n{BODY}",
        BODY.len()
    )
}

fn response_with_body(body: &[u8]) -> Vec<u8> {
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nCache-Control: max-age=3600\r\n\
         Connection: close\r\n\r\n",
        body.len()
    );
    [head.as_bytes(), body].concat()
}

fn large_body(byte_count: usize) -> Vec<u8> {
    (0..byte_count).map(|index| (index % 251) as u8).collect()
}

fn filtered_request(request_id: u64, url: &str) -> request_server::messages::StartRequest {
    request_server::messages::StartRequest {
        request_headers: vec![header(TEST_CACHE_ENABLED_HEADER, "1")],
        network_isolation_key: Some(network_isolation_key("http://localhost", Some("http://localhost"))),
        include_credentials: HTTP_Cookie_IncludeCredentials::No,
        web_request_type: ByteString(b"xmlhttprequest".to_vec()),
        ..start_request(request_id, url)
    }
}

/// Answers what the service asks of the UI process, and filters each response body as `action` says.
fn act_as_filter(
    service: &TestService,
    message: request_server_control_client::Message,
    action: FilterAction,
    log: &RefCell<FilterLog>,
) {
    use request_server_control_client::Message;
    match message {
        Message::WebRequestHeadersReceived(received) => {
            if !std::mem::replace(&mut log.borrow_mut().requested, true) {
                service.post(request_server_control::messages::FilterResponseBody {
                    web_request_id: received.web_request_id,
                    filter_id: FILTER_ID,
                });
            }
            service.post(request_server_control::messages::DecidedWebRequest {
                web_request_id: received.web_request_id,
                cancel: false,
                redirect_url: None,
                response_body: None,
                response_content_type: Default::default(),
                replaces_headers: false,
                headers: Vec::new(),
                extension_request_id: 0,
                supplied_username: None,
                supplied_password: Default::default(),
            });
        }
        Message::ResponseBodyFilterData(data) => {
            assert_eq!(data.filter_id, FILTER_ID);
            let is_first = log.borrow().received.is_empty();
            log.borrow_mut().received.extend_from_slice(&data.data);
            match action {
                FilterAction::DisconnectAtOnce => {
                    service
                        .post(request_server_control::messages::DisconnectResponseBodyFilter { filter_id: FILTER_ID });
                    return;
                }
                FilterAction::WriteFirstThenDisconnect if !is_first => return,
                FilterAction::WriteFirstThenDisconnect | FilterAction::PassThrough => {
                    service.post(request_server_control::messages::WriteFilteredResponseBody {
                        filter_id: FILTER_ID,
                        data: data.data.clone(),
                    });
                }
                _ => {}
            }
            service.post(request_server_control::messages::AcknowledgeResponseBodyFilterData {
                filter_id: FILTER_ID,
                byte_count: data.data.len() as u32,
            });
            if action == FilterAction::WriteFirstThenDisconnect {
                service.post(request_server_control::messages::DisconnectResponseBodyFilter { filter_id: FILTER_ID });
            }
        }
        Message::ResponseBodyFilterFinished(finished) => {
            assert_eq!(finished.filter_id, FILTER_ID);
            log.borrow_mut().finished = true;
            if action == FilterAction::UpperCaseAndClose {
                let data = log.borrow().received.to_ascii_uppercase();
                service.post(request_server_control::messages::WriteFilteredResponseBody {
                    filter_id: FILTER_ID,
                    data,
                });
                service.post(request_server_control::messages::CloseResponseBodyFilter { filter_id: FILTER_ID });
            } else if action == FilterAction::PassThrough {
                service.post(request_server_control::messages::CloseResponseBodyFilter { filter_id: FILTER_ID });
            }
        }
        Message::ResponseBodyFilterFailed(failed) => {
            assert_eq!(failed.filter_id, FILTER_ID);
            log.borrow_mut().failed = Some(failed.reason);
        }
        _ => {}
    }
}

/// Fetches a response through a filter, and gives the body and the headers that the client got.
async fn fetch_filtered(
    service: &mut TestService,
    url: &str,
    action: FilterAction,
    log: &Rc<RefCell<FilterLog>>,
) -> (Vec<u8>, Vec<String>) {
    service.post(request_server_control::messages::SetWebRequestInterception {
        before_request: false,
        before_send_headers: false,
        headers_received: true,
        finished: false,
        request_body_url_patterns: Vec::new(),
        observed_url_patterns: Vec::new(),
    });
    let mut client = service.connect_client(RequestServer_SiteBinding::Unrestricted).await;
    client.post(filtered_request(1, url));
    let headers = service
        .handle_messages_until(client.wait_for_headers(1), |service, message| {
            act_as_filter(service, message, action, log);
        })
        .await;
    let body = service
        .handle_messages_until(client.read_whole_body(1), |service, message| {
            act_as_filter(service, message, action, log);
        })
        .await;
    let header_names = headers
        .response_headers
        .iter()
        .map(|header| String::from_utf8_lossy(&header.name.0).to_ascii_lowercase())
        .collect();
    (body, header_names)
}

#[test]
fn the_client_gets_what_the_filter_writes() {
    run_test(default_options(), async |mut service| {
        let server = TestHttpServer::start(response("200 OK")).await;
        let log = Rc::new(RefCell::new(FilterLog::default()));
        let (body, header_names) =
            fetch_filtered(&mut service, &server.url("/"), FilterAction::UpperCaseAndClose, &log).await;
        assert_eq!(body, BODY.to_ascii_uppercase().as_bytes());
        assert_eq!(log.borrow().received, BODY.as_bytes());
        assert!(log.borrow().finished);
        assert!(!header_names.iter().any(|name| name == "content-length"));
    });
}

#[test]
fn a_filter_that_disconnects_before_writing_lets_the_whole_body_through() {
    run_test(default_options(), async |mut service| {
        let server = TestHttpServer::start(response("200 OK")).await;
        let log = Rc::new(RefCell::new(FilterLog::default()));
        let (body, _) = fetch_filtered(&mut service, &server.url("/"), FilterAction::DisconnectAtOnce, &log).await;
        assert_eq!(body, BODY.as_bytes());
        assert_eq!(log.borrow().failed, None);
    });
}

#[test]
fn a_redirect_is_not_filtered() {
    run_test(default_options(), async |mut service| {
        let server = TestHttpServer::start(response("302 Found")).await;
        let log = Rc::new(RefCell::new(FilterLog::default()));
        let (body, _) = fetch_filtered(&mut service, &server.url("/"), FilterAction::UpperCaseAndClose, &log).await;
        assert_eq!(body, BODY.as_bytes());
        assert_eq!(wait_for_failure(&mut service, &log).await, 1);
        assert!(log.borrow().received.is_empty());
    });
}

#[test]
fn a_response_from_the_cache_is_filtered_and_the_cache_keeps_the_original() {
    let cache_directory = TemporaryDirectory::new("response-body-filter");
    let options = Options {
        disk_cache: Some(create_test_disk_cache(&cache_directory)),
        ..default_options()
    };
    run_test(options, async |mut service| {
        let server = TestHttpServer::start(response("200 OK")).await;
        let url = server.url("/");
        let log = Rc::new(RefCell::new(FilterLog::default()));
        let (body, _) = fetch_filtered(&mut service, &url, FilterAction::UpperCaseAndClose, &log).await;
        assert_eq!(body, BODY.to_ascii_uppercase().as_bytes());

        let log = Rc::new(RefCell::new(FilterLog::default()));
        let (body, _) = fetch_filtered(&mut service, &url, FilterAction::UpperCaseAndClose, &log).await;
        assert_eq!(body, BODY.to_ascii_uppercase().as_bytes());
        assert_eq!(log.borrow().received, BODY.as_bytes());
        server.wait_for_requests(1).await;
        assert_eq!(server.request_heads().len(), 1);

        let mut client = service.connect_client(RequestServer_SiteBinding::Unrestricted).await;
        client.post(request_server::messages::StartRequest {
            cache_mode: HTTP_CacheMode(CacheMode::OnlyIfCached),
            web_request_type: ByteString(Vec::new()),
            ..filtered_request(2, &url)
        });
        assert_eq!(client.read_whole_body(2).await, BODY.as_bytes());
    });
}

/// Stores the response of the server in the cache, unfiltered.
async fn store_in_cache(service: &mut TestService, url: &str) -> Vec<u8> {
    let mut client = service.connect_client(RequestServer_SiteBinding::Unrestricted).await;
    client.post(filtered_request(1, url));
    client.read_whole_body(1).await
}

fn options_with_cache(directory: &TemporaryDirectory) -> Options {
    Options {
        disk_cache: Some(create_test_disk_cache(directory)),
        ..default_options()
    }
}

fn adopt_after_filter_close(from_cache: bool) {
    let cache_directory = TemporaryDirectory::new("response-body-filter-adoption");
    run_test(options_with_cache(&cache_directory), async |mut service| {
        let server = TestHttpServer::start(response("200 OK")).await;
        let url = server.url("/");
        if from_cache {
            assert_eq!(store_in_cache(&mut service, &url).await, BODY.as_bytes());
        }
        service.post(request_server_control::messages::SetWebRequestInterception {
            before_request: false,
            before_send_headers: false,
            headers_received: true,
            finished: false,
            request_body_url_patterns: Vec::new(),
            observed_url_patterns: Vec::new(),
        });
        let mut source = service.connect_client(RequestServer_SiteBinding::Unrestricted).await;
        let mut adopter = service.connect_client(RequestServer_SiteBinding::Unrestricted).await;
        source.read_no_bodies();
        source.post(request_server::messages::StartRequest {
            create_transfer_lease: true,
            web_request_type: ByteString(b"sub_frame".to_vec()),
            ..filtered_request(1, &url)
        });
        let log = RefCell::new(FilterLog::default());
        while !log.borrow().finished {
            let message = service.wait_for(Some).await;
            act_as_filter(&service, message, FilterAction::TakeOnly, &log);
        }
        assert_eq!(log.borrow().received, BODY.as_bytes());
        let padding = large_body(2 * 1024 * 1024);
        for bytes in [BODY.as_bytes(), &padding, b"+"] {
            service.post(request_server_control::messages::WriteFilteredResponseBody {
                filter_id: FILTER_ID,
                data: bytes.to_vec(),
            });
        }
        service.post(request_server_control::messages::CloseResponseBodyFilter { filter_id: FILTER_ID });
        service.wait_until_messages_are_handled().await;

        adopter.post(request_server::messages::AdoptRequest {
            source_client_id: source.id,
            source_request_id: 1,
            target_request_id: 2,
            preserve_transfer_lease: false,
            owner_client_id: Some(source.id),
        });
        let finished = adopter.wait_for_request_finished(2).await;
        assert_eq!(finished.network_error, None);
        assert_eq!(finished.total_size, (BODY.len() + padding.len() + 1) as u64);
        let body = adopter.read_whole_body(2).await;
        assert!(body == [BODY.as_bytes(), &padding, b"+"].concat());
        assert_eq!(server.request_heads().len(), 1);
    });
}

#[test]
fn adopting_a_filtered_network_response_waits_for_queued_output() {
    adopt_after_filter_close(false);
}

#[test]
fn adopting_a_filtered_cached_response_waits_for_queued_output() {
    adopt_after_filter_close(true);
}

#[test]
fn a_filter_that_disconnects_after_writing_loses_no_byte_that_it_did_not_take() {
    let cache_directory = TemporaryDirectory::new("response-body-filter-disconnect");
    run_test(options_with_cache(&cache_directory), async |mut service| {
        let body = large_body(3 * 1024 * 1024 + 7);
        let server = TestHttpServer::start(response_with_body(&body)).await;
        let url = server.url("/");
        for _ in 0..2 {
            // NB: The first response comes from the network, the second from the cache.
            let log = Rc::new(RefCell::new(FilterLog::default()));
            let (received, _) = fetch_filtered(&mut service, &url, FilterAction::WriteFirstThenDisconnect, &log).await;
            assert_eq!(received.len(), body.len());
            assert!(received == body);
        }
    });
}

#[test]
fn a_stored_body_too_large_to_keep_goes_to_the_client_in_order_and_the_filter_learns_why() {
    let cache_directory = TemporaryDirectory::new("response-body-filter-too-large");
    let options = options_with_cache(&cache_directory);
    // NB: The other filters of the process keep nearly all that they may, so that this one keeps two chunks only.
    options
        .response_body_filter_budget
        .set(MAXIMUM_TOTAL_ORIGINAL_BODY_COPY_SIZE - 2 * CHUNK_SIZE);
    run_test(options, async |mut service| {
        let body = large_body(5 * CHUNK_SIZE + 11);
        let server = TestHttpServer::start(response_with_body(&body)).await;
        let url = server.url("/");
        assert!(store_in_cache(&mut service, &url).await == body);
        let log = Rc::new(RefCell::new(FilterLog::default()));
        let (received, _) = fetch_filtered(&mut service, &url, FilterAction::TakeOnly, &log).await;
        assert_eq!(received.len(), body.len());
        assert!(received == body);
        assert_eq!(
            wait_for_failure(&mut service, &log).await,
            FilterFailure::BodyTooLarge as u8
        );
        assert!(!log.borrow().finished);
    });
}

#[test]
fn a_filter_is_fed_no_faster_than_the_client_reads_what_it_writes() {
    let cache_directory = TemporaryDirectory::new("response-body-filter-backpressure");
    run_test(options_with_cache(&cache_directory), async |mut service| {
        let body = large_body(40 * 1024 * 1024);
        let server = TestHttpServer::start(response_with_body(&body)).await;
        let url = server.url("/");
        assert!(store_in_cache(&mut service, &url).await == body);

        service.post(request_server_control::messages::SetWebRequestInterception {
            before_request: false,
            before_send_headers: false,
            headers_received: true,
            finished: false,
            request_body_url_patterns: Vec::new(),
            observed_url_patterns: Vec::new(),
        });
        let mut client = service.connect_client(RequestServer_SiteBinding::Unrestricted).await;
        client.never_read_response_of(2);
        client.post(filtered_request(2, &url));
        let log = Rc::new(RefCell::new(FilterLog::default()));
        service
            .handle_messages_until(client.wait_for_headers(2), |service, message| {
                act_as_filter(service, message, FilterAction::PassThrough, &log);
            })
            .await;
        // NB: Each round lets the service handle what the filter posted, and all that it sends for it comes before the
        //     answer. A round in which the filter gets nothing shows that the service stopped feeding it.
        loop {
            let received_before = log.borrow().received.len();
            service.post(request_server_control::messages::EstimateCacheSizeAccessedSince {
                cache_size_estimation_id: 1,
                since: ak::time::UnixDateTime::epoch(),
            });
            loop {
                let message = service.wait_for(Some).await;
                if matches!(message, request_server_control_client::Message::EstimatedCacheSize(_)) {
                    break;
                }
                act_as_filter(&service, message, FilterAction::PassThrough, &log);
            }
            if log.borrow().received.len() == received_before {
                break;
            }
        }
        assert!(log.borrow().received.len() < 24 * 1024 * 1024);
        assert_eq!(log.borrow().failed, None);

        service
            .handle_messages_until(client.wait_until_messages_are_handled(), |service, message| {
                act_as_filter(service, message, FilterAction::PassThrough, &log);
            })
            .await;
        client.start_reading_response_of(2);
        let received = service
            .handle_messages_until(client.read_whole_body(2), |service, message| {
                act_as_filter(service, message, FilterAction::PassThrough, &log);
            })
            .await;
        assert_eq!(received.len(), body.len());
        assert!(received == body);
        assert!(log.borrow().finished);
    });
}

#[test]
fn the_filter_of_a_response_that_fails_ends_while_a_transfer_lease_keeps_the_request() {
    run_test(default_options(), async |mut service| {
        // NB: The connection closes before the body that the response promises is whole.
        let server = TestHttpServer::start(
            "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 100\r\nConnection: close\r\n\r\nshort",
        )
        .await;
        service.post(request_server_control::messages::SetWebRequestInterception {
            before_request: false,
            before_send_headers: false,
            headers_received: true,
            finished: false,
            request_body_url_patterns: Vec::new(),
            observed_url_patterns: Vec::new(),
        });
        let mut client = service.connect_client(RequestServer_SiteBinding::Unrestricted).await;
        client.post(request_server::messages::StartRequest {
            create_transfer_lease: true,
            ..filtered_request(1, &server.url("/"))
        });
        let log = Rc::new(RefCell::new(FilterLog::default()));
        let finished = service
            .handle_messages_until(client.wait_for_request_finished(1), |service, message| {
                act_as_filter(service, message, FilterAction::TakeOnly, &log);
            })
            .await;
        assert!(finished.network_error.is_some());
        assert_eq!(wait_for_failure(&mut service, &log).await, FilterFailure::Failed as u8);
    });
}

/// Waits for the notice that the filter failed, which comes on another connection than the body.
async fn wait_for_failure(service: &mut TestService, log: &RefCell<FilterLog>) -> u8 {
    if let Some(reason) = log.borrow().failed {
        return reason;
    }
    service
        .wait_for(|message| match message {
            request_server_control_client::Message::ResponseBodyFilterFailed(failed)
                if failed.filter_id == FILTER_ID =>
            {
                Some(failed.reason)
            }
            _ => None,
        })
        .await
}

#[test]
fn a_filter_that_writes_far_more_than_the_client_reads_fails_with_the_request() {
    run_test(default_options(), async |mut service| {
        let server = TestHttpServer::start(response("200 OK")).await;
        service.post(request_server_control::messages::SetWebRequestInterception {
            before_request: false,
            before_send_headers: false,
            headers_received: true,
            finished: false,
            request_body_url_patterns: Vec::new(),
            observed_url_patterns: Vec::new(),
        });
        let mut client = service.connect_client(RequestServer_SiteBinding::Unrestricted).await;
        client.never_read_response_of(1);
        client.post(request_server::messages::StartRequest {
            create_transfer_lease: true,
            ..filtered_request(1, &server.url("/"))
        });
        let log = Rc::new(RefCell::new(FilterLog::default()));
        let finished = service
            .handle_messages_until(client.wait_for_request_finished(1), |service, message| {
                if let request_server_control_client::Message::ResponseBodyFilterData(_) = &message {
                    // NB: The client reads nothing, so the output passes its cap.
                    for _ in 0..=MAXIMUM_BUFFERED_OUTPUT_SIZE / (4 * 1024 * 1024) {
                        service.post(request_server_control::messages::WriteFilteredResponseBody {
                            filter_id: FILTER_ID,
                            data: vec![b'x'; 4 * 1024 * 1024],
                        });
                    }
                }
                act_as_filter(service, message, FilterAction::TakeOnly, &log);
            })
            .await;
        assert!(finished.network_error.is_some());
        assert_eq!(
            wait_for_failure(&mut service, &log).await,
            FilterFailure::OutputTooLarge as u8
        );
    });
}
