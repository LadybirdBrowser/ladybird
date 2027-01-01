/*
 * Copyright (c) 2025-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use ak::base64::{self, Alphabet};
use ak::time::{UnixDateTime, civil_from_days};
use libhttp_rust::header::isomorphic_decode;
use serde_json::{Value, json};

use crate::actor::{Actor, ActorContext};
use crate::host::InspectedTab;
use crate::host::network::{
    CacheState, Header, NetworkRequestCompleteData, NetworkRequestData, NetworkResponseData, RequestPriority,
    RequestTimingInfo,
};
use crate::json::Object;
use crate::reply::{IntoObject, Request};

/// How much of the body of a response is kept.
const MAXIMUM_RESPONSE_BODY_SIZE: usize = 10 * 1024 * 1024;

/// A request that the page made, and the response to it.
pub struct NetworkEventActor {
    context: Rc<ActorContext>,
    request: NetworkRequestData,
    browsing_context_id: u64,
    inner_window_id: u64,
    response_headers: RefCell<Vec<Header>>,
    response_body: RefCell<Vec<u8>>,
    is_response_body_truncated: Cell<bool>,
    body_size: Cell<u64>,
    timing_info: RefCell<RequestTimingInfo>,
}

impl NetworkEventActor {
    pub fn register(parent: &Rc<ActorContext>, tab: &InspectedTab, request: NetworkRequestData) -> Rc<Self> {
        parent.register_child("netEvent", |context| Self {
            context,
            request,
            browsing_context_id: tab.id(),
            inner_window_id: tab.inner_window_id(),
            response_headers: RefCell::default(),
            response_body: RefCell::default(),
            is_response_body_truncated: Cell::new(false),
            body_size: Cell::new(0),
            timing_info: RefCell::default(),
        })
    }

    /// The form of the "network-event" resource.
    pub fn serialize_initial_event(&self) -> Object {
        let request = &self.request;
        let initiator_type = request.initiator_type.as_deref();
        let cause_type = match initiator_type {
            Some("xmlhttprequest") => "xhr",
            Some("css") => "stylesheet",
            Some("img" | "image") => "image",
            Some(initiator_type) => initiator_type,
            None => "document",
        };
        let referrer_policy = match request.referrer_policy.as_str() {
            "" => "strict-origin-when-cross-origin",
            referrer_policy => referrer_policy,
        };
        let priority = match request.priority {
            RequestPriority::High => -10,
            RequestPriority::Low => 10,
            RequestPriority::Auto => 0,
        };
        json!({
            "resourceType": "network-event",
            "resourceId": request.request_id,
            "actor": self.context.name(),
            "startedDateTime": serialize_date_time(request.start_time),
            "timeStamp": request.start_time.milliseconds_since_epoch(),
            "url": request.url,
            "method": request.method,
            // NB: The client has one filter for both.
            "isXHR": matches!(initiator_type, Some("xmlhttprequest" | "fetch")),
            "cause": { "type": cause_type },
            "private": false,
            "fromCache": false,
            "fromServiceWorker": false,
            "isThirdPartyTrackingResource": false,
            "referrerPolicy": referrer_policy,
            "blockedReason": 0,
            "blockingExtension": Value::Null,
            "channelId": request.request_id,
            "browsingContextID": self.browsing_context_id,
            "innerWindowId": self.inner_window_id,
            "priority": priority,
            "isNavigationRequest": request.is_navigation_request,
            "chromeContext": false,
        })
        .into_object()
    }

    /// Takes the start of the response, and gives the update of the resource.
    pub fn response_headers_received(&self, response: NetworkResponseData) -> Object {
        let NetworkResponseData {
            status_code,
            reason_phrase,
            response_headers,
            cache_state,
            ..
        } = response;
        let update = self.serialize_update(json!({
            "status": status_code.to_string(),
            "statusText": reason_phrase.unwrap_or_default(),
            "headersSize": headers_size(&response_headers),
            "mimeType": content_type(&response_headers).unwrap_or_default(),
            "fromCache": cache_state != CacheState::NotCached,
            // FIXME: Get actual HTTP version from response
            "httpVersion": "HTTP/1.1",
            // FIXME: Get actual remote address and port from connection
            "remoteAddress": "",
            "remotePort": 0,
            // FIXME: Calculate actual waiting time (time between request sent and first byte received)
            "waitingTime": 0,
            "responseHeadersAvailable": true,
        }));
        self.response_headers.replace(response_headers);
        update
    }

    pub fn response_body_received(&self, data: &[u8]) {
        let mut body = self.response_body.borrow_mut();
        let remaining_size = MAXIMUM_RESPONSE_BODY_SIZE.saturating_sub(body.len());
        if data.len() > remaining_size {
            self.is_response_body_truncated.set(true);
        }
        body.extend(data.iter().take(remaining_size));
    }

    /// Takes the end of the request, and gives the update of the resource.
    pub fn request_finished(&self, data: NetworkRequestCompleteData) -> Object {
        let protocol = data.timing_info.http_version_alpn_identifier.clone();
        let encoded_size = data.timing_info.encoded_body_size.max(0);
        self.body_size.set(data.body_size);
        self.timing_info.replace(data.timing_info);
        let mut updates = json!({
            "contentSize": data.body_size,
            "transferredSize": data.body_size,
            "totalTime": self.total_time(),
            "responseContentAvailable": true,
            "eventTimingsAvailable": true,
        });
        // NB: The client of Firefox does not know these. They are missing for what nothing is known of.
        if !protocol.is_empty() {
            updates["protocol"] = protocol.into();
            updates["encodedSize"] = encoded_size.into();
        }
        if let Some(failure_reason) = data.failure_reason {
            updates["failureReason"] = failure_reason.into();
        }
        self.serialize_update(updates)
    }

    fn serialize_update(&self, resource_updates: Value) -> Object {
        json!({
            "resourceId": self.request.request_id,
            "resourceType": "network-event",
            "resourceUpdates": resource_updates,
            "browsingContextID": self.browsing_context_id,
            "innerWindowId": self.inner_window_id,
        })
        .into_object()
    }

    /// The milliseconds that the request took.
    // NB: Every timing is an offset from the start of the request, so the total time is when the response ended.
    //     Summing the phases would add up the time each of them loses to rounding.
    fn total_time(&self) -> i64 {
        self.timing_info.borrow().response_end_microseconds.max(0) / 1000
    }

    fn serialize_post_data(&self) -> Value {
        // The client shows the body as text. A body that isn't valid UTF-8 is sent byte for byte instead, each byte as
        // the code point of the same value.
        let body = &self.request.request_body;
        let text = std::str::from_utf8(body).map_or_else(|_| isomorphic_decode(body), str::to_owned);
        json!({
            "postData": { "text": text, "size": body.len() },
            "postDataDiscarded": false,
        })
    }

    fn serialize_response_content(&self) -> Value {
        let headers = self.response_headers.borrow();
        let mime_type = content_type(&headers).map_or("application/octet-stream", |content_type| {
            let mime_type = content_type.split(';').next().unwrap_or_default();
            mime_type.trim_matches(|character: char| character.is_ascii_whitespace())
        });
        let is_text = mime_type.starts_with("text/")
            || matches!(
                mime_type,
                "application/json" | "application/javascript" | "application/xml"
            )
            || mime_type.ends_with("+xml")
            || mime_type.ends_with("+json");

        let body = self.response_body.borrow();
        let is_truncated = self.is_response_body_truncated.get();
        let text = if is_text {
            decode_text(&body, is_truncated)
        } else {
            None
        };
        let (text, encoding) = match text {
            Some(text) => (text.to_owned(), Value::Null),
            None => (
                base64::encode_to_string(&body, Alphabet::Standard, false),
                json!("base64"),
            ),
        };
        json!({
            "content": {
                "text": text,
                "encoding": encoding,
                "mimeType": mime_type,
                "size": self.body_size.get(),
            },
            "contentDiscarded": is_truncated,
        })
    }

    fn serialize_event_timings(&self) -> Value {
        let timing_info = self.timing_info.borrow();

        // NB: Every timing is an offset from the start of the request, and a phase that did not happen, such as the
        //     name lookup and the connection for a request on a reused connection, has an end offset of 0.
        let milliseconds = |start_microseconds: i64, end_microseconds: i64| {
            if end_microseconds <= 0 || end_microseconds < start_microseconds {
                return 0;
            }
            end_microseconds.saturating_sub(start_microseconds) / 1000
        };

        // The HAR timings, in milliseconds: http://www.softwareishard.com/blog/har-12-spec/#timings
        // NB: The time spent waiting for a connection is the time before the name lookup starts.
        let blocked = milliseconds(0, timing_info.domain_lookup_start_microseconds);
        let dns = milliseconds(
            timing_info.domain_lookup_start_microseconds,
            timing_info.domain_lookup_end_microseconds,
        );
        // NB: The connect time includes the time of the TLS handshake, which ssl also gives on its own.
        let connect = milliseconds(
            timing_info.connect_start_microseconds,
            timing_info.connect_end_microseconds,
        );
        let ssl = if timing_info.secure_connect_start_microseconds > 0 {
            milliseconds(
                timing_info.secure_connect_start_microseconds,
                timing_info.connect_end_microseconds,
            )
        } else {
            0
        };
        // NB: The request has no end before it starts, such as when the response starts before the request is sent.
        let request_end_microseconds = timing_info
            .request_end_microseconds
            .max(timing_info.request_start_microseconds);
        // NB: An interim response, such as 100 Continue, can start the response before the request body is sent. The
        //     time until the request ends then counts as sending, not receiving.
        let response_start_microseconds = if timing_info.response_start_microseconds > 0 {
            timing_info.response_start_microseconds.max(request_end_microseconds)
        } else {
            timing_info.response_start_microseconds
        };
        let send = milliseconds(timing_info.request_start_microseconds, request_end_microseconds);
        let wait = milliseconds(request_end_microseconds, response_start_microseconds);
        let receive = milliseconds(response_start_microseconds, timing_info.response_end_microseconds);

        json!({
            "timings": {
                "blocked": blocked,
                "dns": dns,
                "connect": connect,
                "ssl": ssl,
                "send": send,
                "wait": wait,
                "receive": receive,
            },
            "totalTime": self.total_time(),
            "offsets": {},
        })
    }
}

impl Actor for NetworkEventActor {
    fn context(&self) -> &Rc<ActorContext> {
        &self.context
    }

    fn handle(self: Rc<Self>, request: Request) {
        let Request { kind, reply, .. } = request;
        match kind.as_str() {
            "getRequestHeaders" => reply.send(serialize_headers(&self.request.request_headers)),
            "getRequestCookies" | "getResponseCookies" => reply.send(json!({ "cookies": [] })),
            "getRequestPostData" => reply.send(self.serialize_post_data()),
            "getResponseHeaders" => reply.send(serialize_headers(&self.response_headers.borrow())),
            "getResponseContent" => reply.send(self.serialize_response_content()),
            "getEventTimings" => reply.send(self.serialize_event_timings()),
            // FIXME: Get actual TLS/SSL security information from the connection
            "getSecurityInfo" => reply.send(json!({ "securityInfo": {}, "state": "insecure" })),
            _ => reply.unrecognized(&kind),
        }
    }
}

/// The size of the headers as HTTP/1.1 has them, in bytes, each of which is one code point here.
fn headers_size(headers: &[Header]) -> usize {
    let separators = ": \r\n".len();
    headers
        .iter()
        .map(|header| header.name.chars().count() + header.value.chars().count() + separators)
        .sum()
}

fn content_type(headers: &[Header]) -> Option<&str> {
    headers
        .iter()
        .find(|header| header.name.eq_ignore_ascii_case("content-type"))
        .map(|header| header.value.as_str())
}

fn serialize_headers(headers: &[Header]) -> Value {
    json!({ "headers": headers, "headersSize": headers_size(headers), "rawHeaders": "" })
}

/// The body as text, if it is valid UTF-8. A truncated one may end within a character, which is left out.
fn decode_text(body: &[u8], is_truncated: bool) -> Option<&str> {
    match std::str::from_utf8(body) {
        Ok(text) => Some(text),
        Err(error) if is_truncated && error.error_len().is_none() => {
            std::str::from_utf8(body.get(..error.valid_up_to())?).ok()
        }
        Err(_) => None,
    }
}

/// The time in the form of ISO 8601, in UTC.
fn serialize_date_time(time: UnixDateTime) -> String {
    const SECONDS_PER_DAY: i64 = 24 * 60 * 60;
    let milliseconds = time.milliseconds_since_epoch();
    let seconds = milliseconds.div_euclid(1000);
    let (year, month, day) = civil_from_days(seconds.div_euclid(SECONDS_PER_DAY));
    let second_of_day = seconds.rem_euclid(SECONDS_PER_DAY);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        second_of_day / 3600,
        second_of_day / 60 % 60,
        second_of_day % 60,
        milliseconds.rem_euclid(1000),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake_host::{TAB, TestBench, TestClient};
    use crate::scope::Scope;

    fn header(name: &str, value: &str) -> Header {
        Header {
            name: name.to_owned(),
            value: value.to_owned(),
        }
    }

    fn request_data() -> NetworkRequestData {
        NetworkRequestData {
            request_id: 100,
            url: "https://example.com/upload".to_owned(),
            method: "POST".to_owned(),
            start_time: UnixDateTime::from_milliseconds_since_epoch(1_709_210_096_789),
            request_headers: vec![header("X-Bytes", "\u{ff}")],
            request_body: vec![0xff, 0xfe],
            initiator_type: Some("fetch".to_owned()),
            referrer_policy: String::new(),
            is_navigation_request: false,
            priority: RequestPriority::High,
        }
    }

    struct Fixture {
        _bench: TestBench,
        client: TestClient,
        actor: Rc<NetworkEventActor>,
    }

    impl Fixture {
        fn new(request: NetworkRequestData) -> Self {
            let bench = TestBench::new();
            let client = bench.open(Scope::AllTabs);
            let actor = NetworkEventActor::register(&client.context(), &client.inspected_tab(TAB), request);
            Self {
                _bench: bench,
                client,
                actor,
            }
        }

        #[track_caller]
        fn request(&self, kind: &str) -> Value {
            self.client
                .request(json!({ "to": self.actor.context.name(), "type": kind }))
        }

        fn respond(&self, content_type: &str, body: &[u8]) -> Object {
            self.actor.response_body_received(body);
            self.actor.response_headers_received(NetworkResponseData {
                request_id: 100,
                status_code: 200,
                reason_phrase: None,
                response_headers: vec![header("Content-TYPE", content_type)],
                cache_state: CacheState::Validated,
            })
        }
    }

    #[test]
    fn the_event_has_the_form_of_the_client() {
        let fixture = Fixture::new(request_data());
        assert_eq!(
            Value::Object(fixture.actor.serialize_initial_event()).to_string(),
            json!({
                "resourceType": "network-event",
                "resourceId": 100,
                "actor": fixture.actor.context.name(),
                "startedDateTime": "2024-02-29T12:34:56.789Z",
                "timeStamp": 1_709_210_096_789_i64,
                "url": "https://example.com/upload",
                "method": "POST",
                "isXHR": true,
                "cause": { "type": "fetch" },
                "private": false,
                "fromCache": false,
                "fromServiceWorker": false,
                "isThirdPartyTrackingResource": false,
                "referrerPolicy": "strict-origin-when-cross-origin",
                "blockedReason": 0,
                "blockingExtension": null,
                "channelId": 100,
                "browsingContextID": TAB,
                "innerWindowId": 1,
                "priority": -10,
                "isNavigationRequest": false,
                "chromeContext": false,
            })
            .to_string()
        );
    }

    #[test]
    fn causes_have_the_names_of_the_client() {
        for (initiator_type, cause_type, is_xhr) in [
            (None, "document", false),
            (Some("xmlhttprequest"), "xhr", true),
            (Some("css"), "stylesheet", false),
            (Some("img"), "image", false),
            (Some("script"), "script", false),
        ] {
            let mut request = request_data();
            request.initiator_type = initiator_type.map(str::to_owned);
            let event = Fixture::new(request).actor.serialize_initial_event();
            assert_eq!(event["cause"]["type"], cause_type);
            assert_eq!(event["isXHR"], is_xhr);
        }
    }

    #[test]
    fn bytes_that_are_no_text_come_as_code_points() {
        let fixture = Fixture::new(request_data());
        let from = fixture.actor.context.name();
        assert_eq!(
            fixture.request("getRequestHeaders"),
            json!({
                "headers": [{ "name": "X-Bytes", "value": "\u{ff}" }],
                "headersSize": 12,
                "rawHeaders": "",
                "from": from,
            })
        );
        assert_eq!(
            fixture.request("getRequestPostData"),
            json!({ "postData": { "text": "\u{ff}\u{fe}", "size": 2 }, "postDataDiscarded": false, "from": from })
        );

        let update = fixture.respond("text/\u{ff}; charset=\u{ff}", b"ok");
        assert_eq!(update["resourceUpdates"]["mimeType"], "text/\u{ff}; charset=\u{ff}");
        assert_eq!(update["resourceUpdates"]["headersSize"], 12 + 17 + 4);
        assert_eq!(update["resourceUpdates"]["status"], "200");
        assert_eq!(update["resourceUpdates"]["statusText"], "");
        assert_eq!(update["resourceUpdates"]["fromCache"], true);
        assert_eq!(
            fixture.request("getResponseContent")["content"]["mimeType"],
            "text/\u{ff}"
        );
    }

    #[test]
    fn content_is_text_if_it_can_be() {
        for (content_type, body, text, encoding) in [
            ("application/json", &b"{}"[..], "{}", Value::Null),
            (
                "image/svg+xml; charset=utf-8",
                "\u{fc}".as_bytes(),
                "\u{fc}",
                Value::Null,
            ),
            ("text/html", b"\xff\xfe", "//4=", json!("base64")),
            ("image/png", b"png", "cG5n", json!("base64")),
        ] {
            let fixture = Fixture::new(request_data());
            fixture.respond(content_type, body);
            let response = fixture.request("getResponseContent");
            assert_eq!(response["content"]["text"], text);
            assert_eq!(response["content"]["encoding"], encoding);
            assert_eq!(response["contentDiscarded"], false);
        }
        let content = Fixture::new(request_data()).request("getResponseContent")["content"].take();
        assert_eq!(content["mimeType"], "application/octet-stream");
    }

    #[test]
    fn a_large_body_is_cut_off() {
        let fixture = Fixture::new(request_data());
        fixture.respond("text/plain", &vec![b'a'; MAXIMUM_RESPONSE_BODY_SIZE - 1]);
        // The character does not fit any more, and only its first byte is kept.
        fixture.actor.response_body_received("\u{fc}".as_bytes());
        fixture.actor.response_body_received(b"more");
        let response = fixture.request("getResponseContent");
        assert_eq!(response["contentDiscarded"], true);
        assert_eq!(response["content"]["encoding"], Value::Null);
        assert_eq!(
            response["content"]["text"].as_str().unwrap().len(),
            MAXIMUM_RESPONSE_BODY_SIZE - 1
        );
    }

    #[test]
    fn the_end_of_a_request_tells_what_is_known() {
        let updates = |timing_info, failure_reason: Option<&str>| {
            let fixture = Fixture::new(request_data());
            let mut update = fixture.actor.request_finished(NetworkRequestCompleteData {
                request_id: 100,
                body_size: 3,
                timing_info,
                failure_reason: failure_reason.map(str::to_owned),
            });
            update["resourceUpdates"].take()
        };
        let timing_info = RequestTimingInfo {
            encoded_body_size: 2,
            http_version_alpn_identifier: "h2".to_owned(),
            ..RequestTimingInfo::default()
        };
        let finished = updates(timing_info, None);
        assert_eq!(finished["protocol"], "h2");
        assert_eq!(finished["encodedSize"], 2);
        assert!(finished.get("failureReason").is_none());
        let failed = updates(RequestTimingInfo::default(), Some("Unable to connect"));
        assert_eq!(failed["failureReason"], "Unable to connect");
        assert!(failed.get("protocol").is_none() && failed.get("encodedSize").is_none());
    }

    #[test]
    fn timings_are_split_into_phases() {
        let timings = |timing_info: RequestTimingInfo| {
            let fixture = Fixture::new(request_data());
            let update = fixture.actor.request_finished(NetworkRequestCompleteData {
                request_id: 100,
                body_size: 3,
                timing_info,
                failure_reason: None,
            });
            let reply = fixture.request("getEventTimings");
            assert_eq!(update["resourceUpdates"]["totalTime"], reply["totalTime"]);
            let phases = ["blocked", "dns", "connect", "ssl", "send", "wait", "receive"];
            let phases = phases.map(|phase| reply["timings"][phase].as_i64().unwrap());
            (phases, reply["totalTime"].as_i64().unwrap())
        };
        let full = RequestTimingInfo {
            domain_lookup_start_microseconds: 2_000,
            domain_lookup_end_microseconds: 10_000,
            connect_start_microseconds: 10_000,
            connect_end_microseconds: 40_000,
            secure_connect_start_microseconds: 25_000,
            request_start_microseconds: 40_000,
            request_end_microseconds: 41_000,
            response_start_microseconds: 141_000,
            response_end_microseconds: 150_000,
            ..RequestTimingInfo::default()
        };
        assert_eq!(timings(full.clone()), ([2, 8, 30, 15, 1, 100, 9], 150));
        let unsent = RequestTimingInfo {
            request_end_microseconds: 0,
            ..full
        };
        assert_eq!(timings(unsent), ([2, 8, 30, 15, 0, 101, 9], 150));
        let continued = RequestTimingInfo {
            request_start_microseconds: 10_000,
            response_start_microseconds: 20_000,
            request_end_microseconds: 210_000,
            response_end_microseconds: 250_000,
            ..RequestTimingInfo::default()
        };
        assert_eq!(timings(continued), ([0, 0, 0, 0, 200, 0, 40], 250));
        let extreme = RequestTimingInfo {
            request_start_microseconds: i64::MIN,
            request_end_microseconds: i64::MAX,
            response_end_microseconds: -1,
            ..RequestTimingInfo::default()
        };
        assert_eq!(timings(extreme), ([0, 0, 0, 0, i64::MAX / 1000, 0, 0], 0));
    }

    #[test]
    fn dates_are_in_utc() {
        let date = |milliseconds| serialize_date_time(UnixDateTime::from_milliseconds_since_epoch(milliseconds));
        assert_eq!(date(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(date(-1), "1969-12-31T23:59:59.999Z");
        let _ = date(i64::MIN);
        let _ = date(i64::MAX);
    }
}
