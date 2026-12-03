/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libhttp_rust::cache::CacheMode;

use super::harness::{TestHttpServer, default_options, header, run_test, start_request};
use crate::ipc_types::{HTTP_CacheMode, HTTP_Cookie_IncludeCredentials, RequestServer_SiteBinding, request_server};

// When RequestServer fetches a response again because libcurl cannot decode its content coding, it looks up the
// cookies for the retry again. A Cookie header that the client supplied itself is not part of that lookup, so the
// retried request must still carry it.
#[test]
fn content_coding_retry_keeps_client_supplied_cookie_header() {
    run_test(default_options(), async |mut service| {
        // A body whose content coding libcurl cannot decode, so that the service fetches it again with decoding
        // disabled.
        let server = TestHttpServer::start(
            "HTTP/1.1 200 OK\r\n\
             Content-Type: text/plain\r\n\
             Content-Encoding: base64\r\n\
             Content-Length: 4\r\n\
             Connection: close\r\n\
             \r\n\
             aGk=",
        )
        .await;

        let client = service.connect_client(RequestServer_SiteBinding::Unrestricted).await;
        client.post(request_server::messages::StartRequest {
            request_headers: vec![header("Cookie", "supplied=by-the-client")],
            cache_mode: HTTP_CacheMode(CacheMode::NoStore),
            include_credentials: HTTP_Cookie_IncludeCredentials::No,
            ..start_request(0, &server.url("/resource"))
        });

        server.wait_for_requests(2).await;

        for head in server.request_heads() {
            assert!(head.contains("Cookie: supplied=by-the-client"), "{head}");
        }
    });
}
