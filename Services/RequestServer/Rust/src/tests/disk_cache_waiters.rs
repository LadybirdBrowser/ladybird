/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::rc::Rc;
use std::time::{Duration, Instant};

use libhttp_rust::cache::TEST_CACHE_ENABLED_HEADER;
use libipc_rust::wire::ByteString;
use tokio::sync::Notify;

use super::harness::{
    TIMEOUT, TemporaryDirectory, TestClient, TestService, create_test_disk_cache, default_options, header,
    network_isolation_key, run_test, start_request,
};
use super::scripted_http_server::{AfterLastPiece, ScriptedHttpServer, ServerResponse};
use crate::ipc_types::{
    HTTP_CacheMode, HTTP_Cookie_IncludeCredentials, RequestServer_SiteBinding, Requests_CertificateError,
    request_server, request_server_control, request_server_control_client,
};
use crate::request::{BUFFERED_SIZE_AT_LAST_PAUSE, MAXIMUM_BUFFERED_RESPONSE_BODY_SIZE};
use crate::server::Options;

/// How long the service waits for a cache entry and for a background revalidation in a test, in place of what it waits
/// for otherwise.
struct Timeouts {
    wait_for_cache: Duration,
    revalidation_stall: Duration,
}

/// Timeouts for a test that waits none of them out.
const UNHURRIED: Timeouts = Timeouts {
    wait_for_cache: Duration::from_secs(10),
    revalidation_stall: Duration::from_secs(60),
};

/// Runs a service that has a disk cache of its own, and a client of it.
fn run_cache_test<Test: Future<Output = ()>>(
    options_for_timeouts: impl FnOnce(Options) -> Options,
    test: impl FnOnce(TestService, TestClient) -> Test,
) {
    let cache_directory = TemporaryDirectory::new("disk-cache-waiters");
    let options = options_for_timeouts(Options {
        disk_cache: Some(create_test_disk_cache(&cache_directory)),
        ..default_options()
    });
    run_test(options, async |mut service| {
        let client = service.connect_client(RequestServer_SiteBinding::Unrestricted).await;
        test(service, client).await;
    });
}

fn with_timeouts(timeouts: Timeouts) -> impl FnOnce(Options) -> Options {
    move |options| Options {
        wait_for_cache_timeout: timeouts.wait_for_cache,
        revalidation_stall_timeout: timeouts.revalidation_stall,
        ..options
    }
}

fn start_request_with_method(client: &TestClient, request_id: u64, url: &str, method: &str) {
    client.post(request_server::messages::StartRequest {
        method: ByteString(method.as_bytes().to_vec()),
        // The disk cache only stores responses to requests that opt in while it runs in test mode.
        request_headers: vec![header(TEST_CACHE_ENABLED_HEADER, "1")],
        network_isolation_key: Some(network_isolation_key("http://localhost", Some("http://localhost"))),
        include_credentials: HTTP_Cookie_IncludeCredentials::No,
        ..start_request(request_id, url)
    });
}

fn start(client: &TestClient, request_id: u64, url: &str) {
    start_request_with_method(client, request_id, url, "GET");
}

/// Waits for a request to finish, which it must do without an error and with the disk cache having treated the
/// response as expected: not-cached, written-to-cache or read-from-cache.
async fn expect_finished_without_error(client: &mut TestClient, request_id: u64, expected_cache_status: &str) {
    let finished = client.wait_for_request_to_finish(request_id).await;
    assert_eq!(finished.network_error, None, "request {request_id}");
    assert_eq!(
        finished.cache_status.as_deref(),
        Some(expected_cache_status),
        "request {request_id}"
    );
}

fn http_response_head(cache_control: &str, body_length: usize) -> String {
    format!(
        "HTTP/1.1 200 OK\r\n\
         Content-Type: text/plain\r\n\
         Content-Length: {body_length}\r\n\
         Cache-Control: {cache_control}\r\n\
         ETag: \"v1\"\r\n\
         Connection: close\r\n\
         \r\n"
    )
}

fn http_response(cache_control: &str, body: &str) -> String {
    format!("{}{body}", http_response_head(cache_control, body.len()))
}

/// A response whose body goes out one byte per interval, so the request receiving it keeps making progress for as long
/// as the bytes keep coming. Delivering fewer bytes than the head has promised leaves the connection open and silent
/// after the last one: A transfer that has stalled for good.
fn trickled_http_response(
    cache_control: &str,
    body: &str,
    bytes_to_deliver: usize,
    interval: Duration,
) -> ServerResponse {
    assert!(bytes_to_deliver <= body.len());

    let mut response = ServerResponse::in_pieces(
        http_response_head(cache_control, body.len()),
        &body.as_bytes()[..bytes_to_deliver],
        1,
        interval,
    );
    if bytes_to_deliver < body.len() {
        response.after_last_piece = AfterLastPiece::StayOpen;
    }
    response
}

/// A response whose body goes out a piece at a time, so the whole of it reaches curl quickly, without the server ever
/// holding up the thread on one write.
fn chunked_http_response(cache_control: &str, body: &[u8], piece_size: usize, interval: Duration) -> ServerResponse {
    ServerResponse::in_pieces(
        http_response_head(cache_control, body.len()),
        body,
        piece_size,
        interval,
    )
}

// A request whose cache entry is held open by a request that never completes must not wait forever: it goes to
// the network without the cache once the wait times out.
#[test]
fn request_waiting_on_a_stalled_cache_entry_writer_eventually_bypasses_the_cache() {
    let timeouts = Timeouts {
        wait_for_cache: Duration::from_millis(250),
        revalidation_stall: Duration::from_secs(60),
    };
    run_cache_test(with_timeouts(timeouts), async |_service, mut client| {
        // The first connection is never answered, so the first request keeps its cache entry writer open forever.
        let http_server = ScriptedHttpServer::start(|connection_index| {
            (connection_index != 0).then(|| ServerResponse::at_once(http_response("max-age=60", "hello")))
        });

        let url = http_server.url("/resource");
        start(&client, 1, &url);
        start(&client, 2, &url);

        expect_finished_without_error(&mut client, 2, "not-cached").await;
        assert_eq!(http_server.connection_count(), 2);
    });
}

// A background revalidation that stops receiving data is abandoned, which closes the cache entry it holds open and
// lets requests waiting on that entry proceed.
#[test]
fn stalled_background_revalidation_is_abandoned_and_releases_waiting_requests() {
    let timeouts = Timeouts {
        wait_for_cache: Duration::from_secs(60),
        revalidation_stall: Duration::from_secs(1),
    };
    run_cache_test(with_timeouts(timeouts), async |_service, mut client| {
        // The first connection stores a response that is stale immediately but may be served while it is revalidated
        // in the background. The second connection, the revalidation, is never answered.
        let http_server = ScriptedHttpServer::start(|connection_index| {
            (connection_index != 1)
                .then(|| ServerResponse::at_once(http_response("max-age=0, stale-while-revalidate=600", "hello")))
        });

        let url = http_server.url("/resource");
        start(&client, 1, &url);
        expect_finished_without_error(&mut client, 1, "written-to-cache").await;

        // Served from the cache, and kicks off the background revalidation that will stall.
        start(&client, 2, &url);
        expect_finished_without_error(&mut client, 2, "read-from-cache").await;
        http_server.wait_for_connections(2).await;

        // Waits on the entry held by the stalled revalidation. Abandoning a revalidation discards the entry, so once
        // that happens this request fetches the resource anew, long before the 60 second wait limit could have let it
        // go.
        start(&client, 3, &url);
        expect_finished_without_error(&mut client, 3, "written-to-cache").await;
        assert_eq!(http_server.connection_count(), 3);
    });
}

// A request whose cache entry is held open by a request still receiving data (however slowly) keeps waiting, rather
// than fetching a second copy over the network. And it reads the entry after that request has finished filling it.
#[test]
fn request_waiting_on_a_slow_cache_entry_writer_keeps_waiting_and_reads_the_finished_entry() {
    let timeouts = Timeouts {
        wait_for_cache: Duration::from_secs(1),
        revalidation_stall: Duration::from_secs(60),
    };
    run_cache_test(with_timeouts(timeouts), async |_service, mut client| {
        // The body arrives one byte every 100ms. So, the transfer takes a whole wait limit, without ever going quiet
        // for more than a tenth of one.
        let http_server = ScriptedHttpServer::start(|_| {
            Some(trickled_http_response(
                "max-age=60",
                "0123456789",
                10,
                Duration::from_millis(100),
            ))
        });

        let url = http_server.url("/resource");
        start(&client, 1, &url);
        start(&client, 2, &url);

        expect_finished_without_error(&mut client, 1, "written-to-cache").await;
        expect_finished_without_error(&mut client, 2, "read-from-cache").await;
        assert_eq!(http_server.connection_count(), 1);
    });
}

// A request whose cache entry is held open by a request that received data for a while, and then stopped for good,
// bypasses the cache once that request has been quiet for a whole wait limit, and not before.
#[test]
fn request_waiting_on_a_cache_entry_writer_that_stopped_receiving_data_bypasses_the_cache_once_it_stalls() {
    let timeouts = Timeouts {
        wait_for_cache: Duration::from_secs(1),
        revalidation_stall: Duration::from_secs(60),
    };
    run_cache_test(with_timeouts(timeouts), async |_service, mut client| {
        // The first connection delivers half of its body, one byte every 100ms, and then falls silent, with the
        // connection left open. Any later connection is answered at once.
        let http_server = ScriptedHttpServer::start(|connection_index| {
            if connection_index == 0 {
                return Some(trickled_http_response(
                    "max-age=60",
                    "0123456789abcdefghij",
                    10,
                    Duration::from_millis(100),
                ));
            }
            Some(ServerResponse::at_once(http_response("max-age=60", "hello")))
        });

        let url = http_server.url("/resource");
        start(&client, 1, &url);
        start(&client, 2, &url);

        expect_finished_without_error(&mut client, 2, "not-cached").await;
        assert_eq!(http_server.connection_count(), 2);

        // The second connection arrived only after the first had stopped sending: The waiting request held off for as
        // long as the transfer holding its entry kept receiving data.
        assert_eq!(http_server.connection_count_when_finished(0), Some(1));
    });
}

// A request waiting on a cache entry depends only on the transfer filling it. Once that's over on the wire the entry is
// complete, however far behind the client of that transfer is. A client may never read its response at all: Fetching a
// resource and dropping the unread response is a common way to warm a cache.
#[test]
fn request_waiting_on_a_cache_entry_is_not_held_up_by_a_client_that_never_reads_its_response() {
    // NB: Long enough that waiting it out can't be what finishes the second request.
    let timeouts = Timeouts {
        wait_for_cache: Duration::from_secs(60),
        revalidation_stall: Duration::from_secs(60),
    };
    run_cache_test(with_timeouts(timeouts), async |_service, mut client| {
        // 8 MiB goes out in 32 KiB pieces, so the transfer is over on the wire in well under a second. The client pipe
        // holds only a small part of that: The rest waits in RequestServer until the client reads what it has.
        let body = vec![b'x'; 8 * 1024 * 1024];
        let http_server = ScriptedHttpServer::start(move |_| {
            Some(chunked_http_response(
                "max-age=60",
                &body,
                32 * 1024,
                Duration::from_millis(2),
            ))
        });

        let url = http_server.url("/resource");
        client.never_read_response_of(1);
        start(&client, 1, &url);
        start(&client, 2, &url);

        expect_finished_without_error(&mut client, 2, "read-from-cache").await;
        assert_eq!(http_server.connection_count(), 1);
    });
}

// Nothing waits on a response that is not stored, so only so much of it is received ahead of its client. The rest
// follows once the client reads.
#[test]
fn response_that_is_not_stored_stays_with_the_server_while_its_client_does_not_read() {
    run_cache_test(with_timeouts(UNHURRIED), async |_service, mut client| {
        // NB: Each piece is told apart from the next, so that a piece delivered twice or not at all shows.
        let body: Vec<u8> = (0..64 * 1024 * 1024).map(|index| (index / 4099) as u8).collect();
        let expected_body = body.clone();
        let http_server = ScriptedHttpServer::start(move |_| {
            Some(chunked_http_response("no-store", &body, 1024 * 1024, Duration::ZERO))
        });

        BUFFERED_SIZE_AT_LAST_PAUSE.set(None);
        client.never_read_response_of(1);
        start(&client, 1, &http_server.url("/resource"));
        client.wait_for_headers(1).await;

        // NB: How much the server has sent wouldn't tell, as the kernel can buffer any amount between the two.
        client
            .read_messages_until(|_| BUFFERED_SIZE_AT_LAST_PAUSE.get().is_some())
            .await;
        let buffered_size = BUFFERED_SIZE_AT_LAST_PAUSE.get().expect("the transfer is paused");
        assert!(buffered_size < MAXIMUM_BUFFERED_RESPONSE_BODY_SIZE + 1024 * 1024);

        client.start_reading_response_of(1);
        assert!(client.read_whole_body(1).await == expected_body);
    });
}

#[test]
fn request_waiting_on_a_cache_entry_is_not_held_up_by_a_failed_transfer_nobody_read() {
    // NB: Long enough that waiting it out can't be what finishes the second request.
    let timeouts = Timeouts {
        wait_for_cache: Duration::from_secs(60),
        revalidation_stall: Duration::from_secs(60),
    };
    run_cache_test(with_timeouts(timeouts), async |_service, mut client| {
        // The first connection closes halfway through a body too large for the client pipe to hold.
        let partial_body = vec![b'x'; 8 * 1024 * 1024];
        let http_server = ScriptedHttpServer::start(move |connection_index| {
            if connection_index == 0 {
                let mut response =
                    chunked_http_response("max-age=60", &partial_body, 32 * 1024, Duration::from_millis(2));
                response.pieces[0] = http_response_head("max-age=60", 16 * 1024 * 1024).into_bytes();
                return Some(response);
            }
            Some(ServerResponse::at_once(http_response("max-age=60", "hello")))
        });

        let url = http_server.url("/resource");
        client.never_read_response_of(1);
        start(&client, 1, &url);
        start(&client, 2, &url);

        expect_finished_without_error(&mut client, 2, "written-to-cache").await;
        assert_eq!(http_server.connection_count(), 2);
    });
}

#[test]
fn not_modified_response_that_changes_vary_fails_revalidation() {
    run_cache_test(with_timeouts(UNHURRIED), async |_service, mut client| {
        let http_server = ScriptedHttpServer::start(|connection_index| {
            if connection_index == 1 {
                return Some(ServerResponse::at_once(
                    "HTTP/1.1 304 Not Modified\r\nETag: \"v1\"\r\nVary: *\r\nConnection: close\r\n\r\n",
                ));
            }
            Some(ServerResponse::at_once(http_response("no-cache", "hello")))
        });

        let url = http_server.url("/resource");
        start(&client, 1, &url);
        expect_finished_without_error(&mut client, 1, "written-to-cache").await;

        // The 304 names another entity than the stored one, so the response is fetched again, unconditionally.
        start(&client, 2, &url);
        expect_finished_without_error(&mut client, 2, "written-to-cache").await;
        assert_eq!(http_server.connection_count(), 3);

        start(&client, 3, &url);
        expect_finished_without_error(&mut client, 3, "written-to-cache").await;
        assert_eq!(http_server.connection_count(), 4);
    });
}

#[test]
fn not_modified_response_with_another_validator_fails_revalidation() {
    run_cache_test(with_timeouts(UNHURRIED), async |_service, mut client| {
        let http_server = ScriptedHttpServer::start(|connection_index| {
            if connection_index == 1 {
                return Some(ServerResponse::at_once(
                    "HTTP/1.1 304 Not Modified\r\nETag: \"v2\"\r\nConnection: close\r\n\r\n",
                ));
            }
            Some(ServerResponse::at_once(http_response("no-cache", "hello")))
        });

        let url = http_server.url("/resource");
        start(&client, 1, &url);
        expect_finished_without_error(&mut client, 1, "written-to-cache").await;

        // The 304 names another entity than the stored one, so the response is fetched again, unconditionally.
        start(&client, 2, &url);
        expect_finished_without_error(&mut client, 2, "written-to-cache").await;
        assert_eq!(http_server.connection_count(), 3);

        start(&client, 3, &url);
        expect_finished_without_error(&mut client, 3, "written-to-cache").await;
        assert_eq!(http_server.connection_count(), 4);
    });
}

// Revalidation must not let a cached response outlive the certificate exception it relies on.
#[test]
fn not_modified_response_that_may_rely_on_a_certificate_exception_fails_revalidation() {
    run_cache_test(with_timeouts(UNHURRIED), async |mut service, mut client| {
        let http_server = ScriptedHttpServer::start(|connection_index| {
            if connection_index == 1 {
                return Some(ServerResponse::at_once(
                    "HTTP/1.1 304 Not Modified\r\nETag: \"v1\"\r\nConnection: close\r\n\r\n",
                ));
            }
            Some(ServerResponse::at_once(http_response("no-cache", "hello")))
        });

        let url = http_server.url("/resource");
        start(&client, 1, &url);
        expect_finished_without_error(&mut client, 1, "written-to-cache").await;

        service
            .trust_certificate(
                "127.0.0.1",
                http_server.port(),
                "00",
                Requests_CertificateError::SELF_SIGNED,
                "",
            )
            .await;

        // The 304 matches the stored response, but is refused; the response fetched again is not stored either.
        start(&client, 2, &url);
        expect_finished_without_error(&mut client, 2, "not-cached").await;
        assert_eq!(http_server.connection_count(), 3);
    });
}

#[test]
fn truncated_background_revalidation_response_is_not_stored() {
    run_cache_test(with_timeouts(UNHURRIED), async |_service, mut client| {
        const CACHE_CONTROL: &str = "max-age=0, stale-while-revalidate=600";
        let http_server = ScriptedHttpServer::start(|connection_index| {
            if connection_index == 1 {
                let truncated_response = format!("{}short", http_response_head(CACHE_CONTROL, 10));
                return Some(ServerResponse::at_once(truncated_response));
            }
            Some(ServerResponse::at_once(http_response(CACHE_CONTROL, "hello")))
        });

        let url = http_server.url("/resource");
        start(&client, 1, &url);
        expect_finished_without_error(&mut client, 1, "written-to-cache").await;

        start(&client, 2, &url);
        expect_finished_without_error(&mut client, 2, "read-from-cache").await;

        // NB: The next request waits on the entry that the background revalidation holds open, so it is the
        //     revalidation that the server sees first.
        http_server.wait_for_connections(2).await;

        start(&client, 3, &url);
        expect_finished_without_error(&mut client, 3, "written-to-cache").await;
        assert_eq!(http_server.connection_count(), 3);
    });
}

#[test]
fn trailer_fields_are_not_stored() {
    run_cache_test(with_timeouts(UNHURRIED), async |_service, mut client| {
        let http_server = ScriptedHttpServer::start(|_| {
            Some(ServerResponse::at_once(
                "HTTP/1.1 200 OK\r\n\
                 Content-Type: text/plain\r\n\
                 Cache-Control: max-age=60\r\n\
                 Transfer-Encoding: chunked\r\n\
                 Trailer: Vary\r\n\
                 Connection: close\r\n\
                 \r\n\
                 5\r\nhello\r\n\
                 0\r\nVary: *\r\n\r\n",
            ))
        });

        let url = http_server.url("/resource");
        start(&client, 1, &url);
        expect_finished_without_error(&mut client, 1, "written-to-cache").await;

        start(&client, 2, &url);
        expect_finished_without_error(&mut client, 2, "read-from-cache").await;
        assert_eq!(http_server.connection_count(), 1);
    });
}

#[test]
fn credentials_of_a_url_are_not_stored() {
    run_cache_test(with_timeouts(UNHURRIED), async |_service, mut client| {
        let http_server =
            ScriptedHttpServer::start(|_| Some(ServerResponse::at_once(http_response("max-age=60", "hello"))));

        let url = http_server.url("/resource");
        start(&client, 1, &url.replacen("://", "://user:secret@", 1));
        expect_finished_without_error(&mut client, 1, "written-to-cache").await;

        start(&client, 2, &url);
        expect_finished_without_error(&mut client, 2, "read-from-cache").await;
        assert_eq!(http_server.connection_count(), 1);
    });
}

#[test]
fn unsafe_request_invalidates_stored_responses() {
    run_cache_test(with_timeouts(UNHURRIED), async |_service, mut client| {
        let http_server = ScriptedHttpServer::start(|connection_index| {
            if connection_index == 1 {
                return Some(ServerResponse::at_once(
                    "HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n",
                ));
            }
            Some(ServerResponse::at_once(http_response("max-age=60", "hello")))
        });

        let url = http_server.url("/resource");
        start(&client, 1, &url);
        expect_finished_without_error(&mut client, 1, "written-to-cache").await;

        start_request_with_method(&client, 2, &url, "POST");
        expect_finished_without_error(&mut client, 2, "not-cached").await;

        start(&client, 3, &url);
        expect_finished_without_error(&mut client, 3, "written-to-cache").await;
        assert_eq!(http_server.connection_count(), 3);
    });
}

// Vary on a revalidation validator must prevent unconditional reuse.
#[test]
fn response_varying_on_revalidation_validators_is_stored_with_them() {
    run_cache_test(with_timeouts(UNHURRIED), async |_service, mut client| {
        let http_server = ScriptedHttpServer::start(|connection_index| {
            if connection_index == 1 {
                return Some(ServerResponse::at_once(
                    "HTTP/1.1 200 OK\r\n\
                     Content-Length: 11\r\n\
                     Cache-Control: max-age=60\r\n\
                     Vary: If-None-Match\r\n\
                     Connection: close\r\n\
                     \r\n\
                     conditional",
                ));
            }
            Some(ServerResponse::at_once(http_response("no-cache", "hello")))
        });

        let url = http_server.url("/resource");
        start(&client, 1, &url);
        expect_finished_without_error(&mut client, 1, "written-to-cache").await;

        start(&client, 2, &url);
        expect_finished_without_error(&mut client, 2, "written-to-cache").await;

        start(&client, 3, &url);
        expect_finished_without_error(&mut client, 3, "written-to-cache").await;
        assert_eq!(http_server.connection_count(), 3);
    });
}

#[test]
fn clearing_the_cache_during_revalidation_keeps_the_replacement_out_of_it() {
    run_cache_test(with_timeouts(UNHURRIED), async |mut service, mut client| {
        let send_replacement = Rc::new(Notify::new());
        let release = send_replacement.clone();
        let http_server = ScriptedHttpServer::start(move |connection_index| {
            let response = match connection_index {
                0 => ServerResponse::at_once(http_response("no-cache", "original")),
                1 => ServerResponse {
                    send_after: Some(release.clone()),
                    ..ServerResponse::at_once(http_response("max-age=3600", "replacement"))
                },
                _ => ServerResponse::at_once(http_response("max-age=3600", "new")),
            };
            Some(response)
        });

        let url = http_server.url("/resource");
        start(&client, 1, &url);
        expect_finished_without_error(&mut client, 1, "written-to-cache").await;

        start(&client, 2, &url);
        http_server.wait_for_requests(2).await;
        let clear = request_server_control::messages::RemoveCacheEntriesAccessedSince {
            since: ak::time::UnixDateTime::epoch(),
        };
        assert!(service.call(TIMEOUT, clear).await.success);
        send_replacement.notify_one();

        assert_eq!(client.wait_for_request_to_finish(2).await.network_error, None);
        assert_eq!(client.read_whole_body(2).await, b"replacement");
        start(&client, 3, &url);
        expect_finished_without_error(&mut client, 3, "written-to-cache").await;
        assert_eq!(http_server.connection_count(), 3);
    });
}

#[test]
fn stopped_revalidation_releases_its_cache_entry() {
    run_cache_test(with_timeouts(UNHURRIED), async |_service, mut client| {
        let http_server = ScriptedHttpServer::start(|connection_index| {
            (connection_index != 1).then(|| ServerResponse::at_once(http_response("no-cache", "hello")))
        });

        let url = http_server.url("/resource");
        start(&client, 1, &url);
        expect_finished_without_error(&mut client, 1, "written-to-cache").await;

        start(&client, 2, &url);
        http_server.wait_for_connections(2).await;
        // NB: Nothing tells the test that a request has not finished, so it gives the request a while to do so.
        let finished = tokio::time::timeout(Duration::from_millis(250), client.wait_for_request_to_finish(2)).await;
        assert!(finished.is_err(), "the revalidation is never answered");
        assert_eq!(http_server.connection_count(), 2);

        client.stop_request(2).await;

        start(&client, 3, &url);
        expect_finished_without_error(&mut client, 3, "written-to-cache").await;
        assert_eq!(http_server.connection_count(), 3);
    });
}

#[test]
fn request_waiting_on_a_trickling_cache_entry_writer_gives_up_after_the_maximum_wait() {
    let with_timeouts = |options| Options {
        wait_for_cache_timeout: Duration::from_secs(1),
        maximum_wait_for_cache: Duration::from_secs(2),
        revalidation_stall_timeout: Duration::from_secs(60),
        ..options
    };
    run_cache_test(with_timeouts, async |_service, mut client| {
        let http_server = ScriptedHttpServer::start(|connection_index| {
            if connection_index == 0 {
                return Some(trickled_http_response(
                    "max-age=60",
                    &"x".repeat(80),
                    80,
                    Duration::from_millis(100),
                ));
            }
            Some(ServerResponse::at_once(http_response("max-age=60", "hello")))
        });

        let url = http_server.url("/resource");
        let started_at = Instant::now();
        start(&client, 1, &url);
        start(&client, 2, &url);

        expect_finished_without_error(&mut client, 2, "not-cached").await;
        assert!(started_at.elapsed() < Duration::from_secs(5));
        assert_eq!(http_server.connection_count(), 2);
    });
}

#[test]
fn response_from_the_cache_that_a_listener_cancels_releases_its_entry() {
    // NB: Long enough that waiting it out can't be what finishes the last request.
    let timeouts = Timeouts {
        wait_for_cache: Duration::from_secs(60),
        revalidation_stall: Duration::from_secs(60),
    };
    run_cache_test(with_timeouts(timeouts), async |mut service, mut client| {
        let http_server =
            ScriptedHttpServer::start(|_| Some(ServerResponse::at_once(http_response("max-age=60", "hello"))));
        let url = http_server.url("/resource");
        start(&client, 1, &url);
        expect_finished_without_error(&mut client, 1, "written-to-cache").await;

        // A webRequest listener cancels the response that the cache serves to a request with a transfer lease, which
        // keeps the request alive after it failed.
        service.post(request_server_control::messages::SetWebRequestInterception {
            before_request: false,
            before_send_headers: false,
            headers_received: true,
            finished: false,
            request_body_url_patterns: Vec::new(),
            observed_url_patterns: vec!["*://*/resource".into()],
            proxy_url_patterns: Vec::new(),
        });
        service.wait_until_messages_are_handled().await;
        client.post(request_server::messages::StartRequest {
            web_request_type: ByteString(b"xmlhttprequest".to_vec()),
            include_credentials: HTTP_Cookie_IncludeCredentials::No,
            request_headers: vec![header(TEST_CACHE_ENABLED_HEADER, "1")],
            network_isolation_key: Some(network_isolation_key("http://localhost", Some("http://localhost"))),
            ..start_request(10, &http_server.url("/unobserved"))
        });
        expect_finished_without_error(&mut client, 10, "written-to-cache").await;
        client.post(request_server::messages::StartRequest {
            request_headers: vec![header(TEST_CACHE_ENABLED_HEADER, "1")],
            network_isolation_key: Some(network_isolation_key("http://localhost", Some("http://localhost"))),
            include_credentials: HTTP_Cookie_IncludeCredentials::No,
            create_transfer_lease: true,
            web_request_type: ByteString(b"xmlhttprequest".to_vec()),
            ..start_request(2, &url)
        });
        let to = service
            .wait_for_request(|message, to| match message {
                request_server_control_client::Message::WebRequestHeadersReceived(_) => Some(to),
                _ => None,
            })
            .await;
        libipc_rust::Reply::new(to).send(
            request_server_control_client::messages::WebRequestHeadersReceivedResponse {
                decision: crate::ipc_types::Requests_WebRequestDecision {
                    cancel: true,
                    ..Default::default()
                },
            },
        );
        assert!(client.wait_for_request_to_finish(2).await.network_error.is_some());

        // A request that writes the entry again does not wait for the failed request to let go of it.
        service.post(request_server_control::messages::SetWebRequestInterception {
            before_request: false,
            before_send_headers: false,
            headers_received: false,
            finished: false,
            request_body_url_patterns: Vec::new(),
            observed_url_patterns: Vec::new(),
            proxy_url_patterns: Vec::new(),
        });
        client.post(request_server::messages::StartRequest {
            request_headers: vec![header(TEST_CACHE_ENABLED_HEADER, "1")],
            network_isolation_key: Some(network_isolation_key("http://localhost", Some("http://localhost"))),
            include_credentials: HTTP_Cookie_IncludeCredentials::No,
            cache_mode: HTTP_CacheMode(libhttp_rust::cache::CacheMode::Reload),
            ..start_request(3, &url)
        });
        expect_finished_without_error(&mut client, 3, "written-to-cache").await;
    });
}

#[test]
fn response_from_the_cache_that_an_unsafe_request_invalidates_while_a_listener_decides_comes_from_the_network() {
    run_cache_test(with_timeouts(UNHURRIED), async |mut service, mut client| {
        let http_server = ScriptedHttpServer::start(|connection_index| {
            Some(ServerResponse::at_once(match connection_index {
                0 => http_response("max-age=60", "stored"),
                1 => "HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n".to_owned(),
                _ => http_response("max-age=60", "fresh"),
            }))
        });
        let url = http_server.url("/resource");
        start(&client, 1, &url);
        expect_finished_without_error(&mut client, 1, "written-to-cache").await;

        service.post(request_server_control::messages::SetWebRequestInterception {
            before_request: false,
            before_send_headers: false,
            headers_received: true,
            finished: false,
            request_body_url_patterns: Vec::new(),
            observed_url_patterns: Vec::new(),
            proxy_url_patterns: Vec::new(),
        });
        client.post(request_server::messages::StartRequest {
            request_headers: vec![header(TEST_CACHE_ENABLED_HEADER, "1")],
            network_isolation_key: Some(network_isolation_key("http://localhost", Some("http://localhost"))),
            include_credentials: HTTP_Cookie_IncludeCredentials::No,
            web_request_type: ByteString(b"xmlhttprequest".to_vec()),
            ..start_request(2, &url)
        });
        let to = service
            .wait_for_request(|message, to| match message {
                request_server_control_client::Message::WebRequestHeadersReceived(_) => Some(to),
                _ => None,
            })
            .await;

        // While the listener decides on the stored response, a PUT invalidates it.
        start_request_with_method(&client, 3, &url, "PUT");
        assert_eq!(client.wait_for_request_to_finish(3).await.network_error, None);

        libipc_rust::Reply::new(to).send(
            request_server_control_client::messages::WebRequestHeadersReceivedResponse {
                decision: Default::default(),
            },
        );
        // NB: The listener sees the response from the network too.
        let to = service
            .wait_for_request(|message, to| match message {
                request_server_control_client::Message::WebRequestHeadersReceived(_) => Some(to),
                _ => None,
            })
            .await;
        libipc_rust::Reply::new(to).send(
            request_server_control_client::messages::WebRequestHeadersReceivedResponse {
                decision: Default::default(),
            },
        );
        assert_eq!(client.read_whole_body(2).await, b"fresh");
        expect_finished_without_error(&mut client, 2, "written-to-cache").await;
    });
}
