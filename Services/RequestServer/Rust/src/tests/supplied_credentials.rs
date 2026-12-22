/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::cell::RefCell;

use libhttp_rust::cache::CacheMode;
use libipc_rust::wire::ByteString;

use super::harness::{TestHttpServer, TestService, default_options, header, run_test, start_request, wire_url};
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
        observed_url_patterns: Vec::new(),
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
    let answer = |service: &TestService, message: request_server_control_client::Message, _| {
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
                    authorization: None,
                    authentication_entry_id: None,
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

// Credentials answer a Basic challenge that follows another challenge, in the same field or in a field of its own.
#[test]
fn credentials_answer_a_basic_challenge_among_others() {
    run_test(default_options(), async |mut service| {
        for challenges in [
            "Negotiate, Basic realm=\"test\"",
            "Negotiate\r\nWWW-Authenticate: Basic realm=\"test\"",
        ] {
            let server = TestHttpServer::start(unauthorized(challenges)).await;
            let (status, _, log) = fetch_with_credentials(&mut service, &server.url("/among"), get()).await;
            assert_eq!((status, log[1].as_str()), (401, "headers true"), "{challenges}");
            assert_eq!(server.request_heads().len(), 2, "{challenges}");
        }
    });
}

/// Fetches the URL and answers its 401 with the credentials "user" and "secret". The Hub process has stored
/// credentials for each lookup, wanted or not. Those of the first lookup are sent and rejected, and those of the second
/// would replace the supplied ones. The listeners of onHeadersReceived give the client the replaced challenge, if there
/// is one. Gives the status and the body that the client got, and what the service asked of the UI process in turn.
/// That is "cookie" with whether it wants stored credentials, "headers" with whether the response takes supplied
/// credentials, and "store" with the stored credentials that it reports as rejected.
async fn fetch_with_stored_and_supplied_credentials(
    service: &mut TestService,
    url: &str,
    authentication_entry_id: Option<u64>,
    replaced_challenge: Option<&str>,
) -> (u32, Vec<u8>, Vec<String>) {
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
        cache_mode: HTTP_CacheMode(CacheMode::NoStore),
        allows_http_authentication: true,
        authentication_entry_id,
        web_request_type: ByteString(b"xmlhttprequest".to_vec()),
        ..start_request(1, url)
    });
    let stored_credentials = RefCell::new(vec![
        (SECOND_STORED_AUTHORIZATION, 42),
        (FIRST_STORED_AUTHORIZATION, 41),
    ]);
    let log = RefCell::new(Vec::new());
    let answer = |service: &TestService, message: request_server_control_client::Message, _| {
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
                    replaces_headers: replaced_challenge.is_some(),
                    headers: replaced_challenge
                        .map(|challenge| vec![header("WWW-Authenticate", challenge)])
                        .unwrap_or_default(),
                    extension_request_id: 0,
                    supplied_username: Some(ByteString(b"user".to_vec())),
                    supplied_password: ByteString(b"secret".to_vec()),
                });
            }
            Message::RetrieveHttpCookie(request) => {
                log.borrow_mut().push(format!("cookie {}", request.wants_authorization));
                let (authorization, entry_id) = stored_credentials.borrow_mut().pop().expect("a stored credential");
                service.post(request_server_control::messages::RetrievedHttpCookie {
                    client_id: request.client_id,
                    request_id: request.request_id,
                    request_type: request.request_type,
                    cookie_request_id: request.cookie_request_id,
                    cookie: "".into(),
                    authorization: Some(ByteString(authorization.as_bytes().to_vec())),
                    authentication_entry_id: Some(entry_id),
                });
            }
            Message::StoreResponseCookiesAndHstsPolicy(request) => {
                let rejected = request
                    .rejected_authentication_entry_id
                    .map_or("none".to_owned(), |entry_id| {
                        let realm = request
                            .rejected_authentication_realm
                            .as_ref()
                            .map_or(&[][..], |realm| &realm.0);
                        format!("{entry_id} {}", String::from_utf8_lossy(realm))
                    });
                log.borrow_mut().push(format!("store {rejected}"));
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

const FIRST_STORED_AUTHORIZATION: &str = "Basic Zmlyc3Q6c3RvcmVk";
const SECOND_STORED_AUTHORIZATION: &str = "Basic c2Vjb25kOnN0b3JlZA==";

// A request that is sent again with supplied credentials sends only those, and none that the Hub process stores, as
// libcurl would not send the supplied ones along with an Authorization header. The stored credentials that the first
// request sent are reported as rejected, and nothing is reported for the request with the supplied credentials.
#[test]
fn supplied_credentials_are_sent_in_place_of_stored_credentials() {
    for authentication_entry_id in [None, Some(41)] {
        run_test(default_options(), async |mut service| {
            let server = TestHttpServer::start(unauthorized("Basic realm=\"test\"")).await;
            let (status, body, log) = fetch_with_stored_and_supplied_credentials(
                &mut service,
                &server.url("/stored"),
                authentication_entry_id,
                None,
            )
            .await;
            assert_eq!((status, body.as_slice()), (401, b"denied".as_slice()));
            assert_eq!(
                log,
                [
                    "cookie true",
                    "headers true",
                    "store 41 test",
                    "cookie false",
                    "headers false",
                    "store none"
                ]
            );
            let heads = server.request_heads();
            assert_eq!(heads.len(), 2);
            assert!(
                heads[0].contains(&format!("Authorization: {FIRST_STORED_AUTHORIZATION}")),
                "{}",
                heads[0]
            );
            assert!(heads[1].contains(AUTHORIZATION), "{}", heads[1]);
            assert_eq!(heads[1].matches("Authorization:").count(), 1, "{}", heads[1]);
        });
    }
}

// Stored credentials that the server rejects are reported for the realm of the challenge that the client gets, which
// is the realm that the client stored them for, also if the listeners of onHeadersReceived replaced the challenge.
#[test]
fn rejected_stored_credentials_are_reported_for_the_challenge_that_the_client_gets() {
    run_test(default_options(), async |mut service| {
        let server = TestHttpServer::start(unauthorized("Basic realm=\"test\"")).await;
        let (_, _, log) = fetch_with_stored_and_supplied_credentials(
            &mut service,
            &server.url("/replaced"),
            None,
            Some("Basic realm=\"replaced\""),
        )
        .await;
        assert_eq!(log[2], "store 41 replaced");
    });
}

#[test]
fn rejected_stored_credentials_are_reported_when_a_listener_removes_the_challenge() {
    run_test(default_options(), async |mut service| {
        let server = TestHttpServer::start(unauthorized("Basic realm=\"test\"")).await;
        let (_, _, log) =
            fetch_with_stored_and_supplied_credentials(&mut service, &server.url("/removed"), None, Some("Negotiate"))
                .await;
        assert_eq!(log[2], "store 41 test");
    });
}

/// The rejection of stored credentials, as the tests log it.
fn describe_rejection(rejected: &request_server_control_client::messages::RejectAuthenticationEntry) -> String {
    format!(
        "reject {} {}",
        rejected.entry_id,
        String::from_utf8_lossy(&rejected.realm.0)
    )
}

// Stored credentials that the server rejects are reported also when a listener cancels the request or redirects it,
// which drops the response without storing what it asks to store.
#[test]
fn rejected_stored_credentials_are_reported_when_a_listener_drops_the_response() {
    for (redirects, replaced_realm) in [
        (false, None),
        (true, None),
        (false, Some("replaced")),
        (true, Some("replaced")),
    ] {
        run_test(default_options(), async |mut service| {
            let server = TestHttpServer::start(unauthorized("Basic realm=\"test\"")).await;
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
                cache_mode: HTTP_CacheMode(CacheMode::NoStore),
                allows_http_authentication: true,
                web_request_type: ByteString(b"xmlhttprequest".to_vec()),
                ..start_request(1, &server.url("/dropped"))
            });
            let log = RefCell::new(Vec::new());
            let answer = |service: &TestService, message: request_server_control_client::Message, _| {
                use request_server_control_client::Message;
                match message {
                    Message::WebRequestHeadersReceived(received) => {
                        service.post(request_server_control::messages::DecidedWebRequest {
                            web_request_id: received.web_request_id,
                            cancel: !redirects,
                            redirect_url: redirects.then(|| wire_url(&server.url("/elsewhere"))),
                            response_body: None,
                            response_content_type: Default::default(),
                            replaces_headers: replaced_realm.is_some(),
                            headers: replaced_realm
                                .map(|realm| vec![header("WWW-Authenticate", &format!("Basic realm=\"{realm}\""))])
                                .unwrap_or_default(),
                            extension_request_id: 0,
                            supplied_username: None,
                            supplied_password: Default::default(),
                        });
                    }
                    Message::RetrieveHttpCookie(request) => {
                        service.post(request_server_control::messages::RetrievedHttpCookie {
                            client_id: request.client_id,
                            request_id: request.request_id,
                            request_type: request.request_type,
                            cookie_request_id: request.cookie_request_id,
                            cookie: "".into(),
                            authorization: Some(ByteString(FIRST_STORED_AUTHORIZATION.as_bytes().to_vec())),
                            authentication_entry_id: Some(41),
                        });
                    }
                    Message::RejectAuthenticationEntry(rejected) => {
                        log.borrow_mut().push(describe_rejection(&rejected))
                    }
                    Message::StoreResponseCookiesAndHstsPolicy(request) => {
                        log.borrow_mut().push("store".to_owned());
                        service.post(request_server_control::messages::StoredResponseCookiesAndHstsPolicy {
                            client_id: request.client_id,
                            request_id: request.request_id,
                            store_request_id: request.store_request_id,
                        });
                    }
                    _ => {}
                }
            };
            let dropped = async {
                if redirects {
                    assert_ne!(client.wait_for_headers(1).await.status_code, Some(401));
                } else {
                    client.wait_for_request_finished(1).await;
                }
            };
            service.handle_messages_until(dropped, answer).await;
            if log.borrow().is_empty() {
                let rejected = service
                    .wait_for(|message| match message {
                        request_server_control_client::Message::RejectAuthenticationEntry(rejected) => Some(rejected),
                        _ => None,
                    })
                    .await;
                log.borrow_mut().push(describe_rejection(&rejected));
            }
            assert_eq!(
                log.take(),
                [format!("reject 41 {}", replaced_realm.unwrap_or("test"))],
                "redirects: {redirects}"
            );
        });
    }
}
