/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::cell::RefCell;

use libhttp_rust::cache::CacheMode;
use libipc_rust::wire::ByteString;

use super::harness::{TestHttpServer, TestService, default_options, header, run_test, start_request};
use crate::ipc_types::{
    HTTP_CacheMode, HTTP_Header, RequestServer_SiteBinding, request_server, request_server_control,
    request_server_control_client,
};

const AUTHORIZATION: &str = "Authorization: Basic dXNlcjpzZWNyZXQ=";

fn unauthorized(challenge: &str) -> String {
    format!(
        "HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: {challenge}\r\nSet-Cookie: session=1\r\n\
         Content-Type: text/plain\r\nContent-Length: 6\r\nConnection: close\r\n\r\ndenied"
    )
}

/// How the client asks for the response.
struct Fetch<'a> {
    method: &'a str,
    body: &'a [u8],
    allows_http_authentication: bool,
    headers: Vec<HTTP_Header>,
}

fn get() -> Fetch<'static> {
    Fetch {
        method: "GET",
        body: &[],
        allows_http_authentication: true,
        headers: Vec::new(),
    }
}

/// Fetches the URL, and answers each response with the credentials "user" and "secret". Gives the status and the
/// body that the client got, and what the service asked of the UI process in turn: "headers" with whether it takes
/// credentials, "store" with the number of cookies to store, and "cookie" for the cookies of a request.
async fn fetch_with_credentials(service: &mut TestService, url: &str, fetch: Fetch<'_>) -> (u32, Vec<u8>, Vec<String>) {
    service.post(request_server_control::messages::SetWebRequestInterception {
        before_request: false,
        before_send_headers: false,
        headers_received: true,
        finished: false,
        request_body_url_patterns: Vec::new(),
    });
    let mut client = service.connect_client(RequestServer_SiteBinding::Unrestricted).await;
    client.post(request_server::messages::StartRequest {
        method: ByteString(fetch.method.as_bytes().to_vec()),
        request_body: fetch.body.to_vec(),
        request_headers: fetch.headers,
        cache_mode: HTTP_CacheMode(CacheMode::NoStore),
        allows_http_authentication: fetch.allows_http_authentication,
        web_request_type: ByteString(b"xmlhttprequest".to_vec()),
        ..start_request(1, url)
    });
    let log = RefCell::new(Vec::new());
    let answer = |service: &TestService, message: request_server_control_client::Message| {
        use request_server_control_client::Message;
        match message {
            Message::WebRequestHeadersReceived(received) => {
                log.borrow_mut()
                    .push(format!("headers {}", received.takes_supplied_credentials));
                service.post(request_server_control::messages::DecidedWebRequest {
                    web_request_id: received.web_request_id,
                    cancel: false,
                    redirect_url: None,
                    response_body: None,
                    response_content_type: Default::default(),
                    replaces_headers: false,
                    headers: Vec::new(),
                    extension_request_id: 0,
                    supplied_username: Some(ByteString(b"user".to_vec())),
                    supplied_password: ByteString(b"secret".to_vec()),
                });
            }
            Message::RetrieveHttpCookie(request) => {
                log.borrow_mut().push("cookie".to_owned());
                service.post(request_server_control::messages::RetrievedHttpCookie {
                    client_id: request.client_id,
                    request_id: request.request_id,
                    request_type: request.request_type,
                    cookie_request_id: request.cookie_request_id,
                    cookie: "".into(),
                });
            }
            Message::StoreResponseCookiesAndHstsPolicy(request) => {
                log.borrow_mut().push(format!("store {}", request.cookies.len()));
                service.post(request_server_control::messages::StoredResponseCookiesAndHstsPolicy {
                    client_id: request.client_id,
                    request_id: request.request_id,
                    store_request_id: request.store_request_id,
                });
            }
            _ => {}
        }
    };
    let headers = service.handle_messages_until(client.wait_for_headers(1), answer).await;
    let body = service.handle_messages_until(client.read_whole_body(1), answer).await;
    (headers.status_code.unwrap_or(0), body, log.take())
}

// A 401 that asks for Basic authentication is fetched once more with the supplied credentials, once only: the 401 to
// them goes to the client, and nothing of the first. The cookies of the first 401 are stored before the request goes
// out again.
#[test]
fn a_request_is_sent_with_supplied_credentials_once() {
    run_test(default_options(), async |mut service| {
        let server = TestHttpServer::start(unauthorized("Basic realm=\"test\"")).await;
        let (status, body, log) = fetch_with_credentials(&mut service, &server.url("/basic"), get()).await;
        assert_eq!((status, body.as_slice()), (401, b"denied".as_slice()));
        assert_eq!(
            log,
            [
                "cookie",
                "headers true",
                "store 1",
                "cookie",
                "headers false",
                "store 1"
            ]
        );
        let heads = server.request_heads();
        assert_eq!(heads.len(), 2);
        assert!(!heads[0].contains("Authorization:"), "{}", heads[0]);
        assert!(heads[1].contains(AUTHORIZATION), "{}", heads[1]);
    });
}

// The request is sent again as it was, with its body.
#[test]
fn a_request_with_a_body_is_sent_again_with_it() {
    run_test(default_options(), async |mut service| {
        let server = TestHttpServer::start(unauthorized("Basic realm=\"test\"")).await;
        let post = Fetch {
            method: "POST",
            body: b"the body",
            ..get()
        };
        fetch_with_credentials(&mut service, &server.url("/post"), post).await;
        let heads = server.request_heads();
        assert_eq!(heads.len(), 2);
        for head in &heads {
            assert!(head.starts_with("POST /post"), "{head}");
            assert!(head.contains("Content-Length: 8"), "{head}");
        }
        assert!(heads[1].contains(AUTHORIZATION), "{}", heads[1]);
    });
}

// No credentials answer a request that the client does not allow HTTP authentication for, such as a CORS request or
// one without credentials, or one that has an Authorization header of its own, which libcurl would not replace.
#[test]
fn credentials_answer_requests_that_allow_http_authentication_and_have_no_authorization() {
    run_test(default_options(), async |mut service| {
        let server = TestHttpServer::start(unauthorized("Basic realm=\"test\"")).await;
        let disallowed = Fetch {
            allows_http_authentication: false,
            ..get()
        };
        let (status, _, log) = fetch_with_credentials(&mut service, &server.url("/disallowed"), disallowed).await;
        assert_eq!((status, log[1].as_str()), (401, "headers false"));

        let own = Fetch {
            headers: vec![header("Authorization", "Basic b3duOm93bg==")],
            ..get()
        };
        let (status, _, log) = fetch_with_credentials(&mut service, &server.url("/own"), own).await;
        assert_eq!((status, log[1].as_str()), (401, "headers false"));
        assert_eq!(server.request_heads().len(), 2);
    });
}

// Credentials are supplied for a Basic challenge only, and never for a response that is not a 401.
#[test]
fn credentials_answer_basic_challenges_of_401_responses_only() {
    run_test(default_options(), async |mut service| {
        let digest = TestHttpServer::start(unauthorized("Digest realm=\"test\", nonce=\"1\"")).await;
        let (status, _, log) = fetch_with_credentials(&mut service, &digest.url("/digest"), get()).await;
        assert_eq!((status, log[1].as_str()), (401, "headers false"));
        assert_eq!(digest.request_heads().len(), 1);

        let proxy = TestHttpServer::start(
            "HTTP/1.1 407 Proxy Authentication Required\r\nProxy-Authenticate: Basic realm=\"test\"\r\n\
             Content-Length: 0\r\nConnection: close\r\n\r\n",
        )
        .await;
        let (status, _, log) = fetch_with_credentials(&mut service, &proxy.url("/proxy"), get()).await;
        assert_eq!((status, log[1].as_str()), (407, "headers false"));
        assert_eq!(proxy.request_heads().len(), 1);
    });
}

// A 401 to the supplied credentials whose content coding libcurl cannot decode is fetched again without decoding, but
// also without the credentials, which a request is sent with once only.
#[test]
fn a_restart_for_an_unknown_content_coding_does_not_send_credentials_again() {
    run_test(default_options(), async |mut service| {
        let server = TestHttpServer::start(
            "HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"test\"\r\nContent-Encoding: base64\r\n\
             Content-Length: 4\r\nConnection: close\r\n\r\naGk=",
        )
        .await;
        let (status, body, _) = fetch_with_credentials(&mut service, &server.url("/coding"), get()).await;
        assert_eq!((status, body.as_slice()), (401, b"aGk=".as_slice()));
        let heads = server.request_heads();
        assert_eq!(heads.len(), 3);
        assert!(!heads[0].contains(AUTHORIZATION), "{}", heads[0]);
        assert!(heads[1].contains(AUTHORIZATION), "{}", heads[1]);
        assert!(!heads[2].contains(AUTHORIZATION), "{}", heads[2]);
    });
}
