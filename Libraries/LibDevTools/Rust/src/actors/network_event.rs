/*
 * Copyright (c) 2025-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::rc::{Rc, Weak};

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

/// How much of the body of a request or a response is kept.
const MAXIMUM_BODY_SIZE: usize = 10 * 1024 * 1024;

/// How much of the bodies of all requests is kept. The oldest go first.
const MAXIMUM_SIZE_OF_BODIES: usize = 100 * 1024 * 1024;

/// How many requests are kept. The frontend keeps no more.
const MAXIMUM_NETWORK_EVENT_COUNT: usize = 10_000;

/// A request that the page made, and the response to it.
pub struct NetworkEventActor {
    context: Rc<ActorContext>,
    request: NetworkRequestData,
    browsing_context_id: u64,
    inner_window_id: u64,
    request_body: RefCell<KeptBody>,
    /// The size of all of it.
    request_body_size: usize,
    response_headers: RefCell<Vec<Header>>,
    response_body: RefCell<KeptBody>,
    body_size: Cell<u64>,
    timing_info: RefCell<RequestTimingInfo>,
}

/// The start of a body.
#[derive(Default)]
struct KeptBody {
    data: Vec<u8>,
    is_truncated: bool,
}

impl KeptBody {
    fn new(data: Vec<u8>) -> Self {
        let mut body = Self::default();
        if data.len() <= MAXIMUM_BODY_SIZE {
            body.data = data;
        } else {
            body.append(&data);
        }
        body
    }

    /// Gives how much was kept.
    fn append(&mut self, data: &[u8]) -> usize {
        if self.is_truncated {
            return 0;
        }
        let remaining_size = MAXIMUM_BODY_SIZE.saturating_sub(self.data.len());
        self.is_truncated = data.len() > remaining_size;
        let kept = data.get(..remaining_size).unwrap_or(data);
        self.data.extend_from_slice(kept);
        kept.len()
    }

    /// Forgets the body, and all that is still to come of it. Gives how much was kept.
    fn discard(&mut self) -> usize {
        self.is_truncated = true;
        std::mem::take(&mut self.data).len()
    }
}

/// The requests of the page, which the client may ask for the details of.
#[derive(Default)]
pub struct NetworkLog {
    /// The requests since the navigation started, by their IDs.
    current: HashMap<u64, Weak<NetworkEventActor>>,
    /// All whose actors are registered, in the order they started in.
    events: VecDeque<Weak<NetworkEventActor>>,
    /// How many of the first events have lost their bodies.
    discarded_count: usize,
    size_of_bodies: usize,
}

impl NetworkLog {
    pub fn get(&self, request_id: u64) -> Option<Rc<NetworkEventActor>> {
        self.current.get(&request_id)?.upgrade()
    }

    /// Whether the event is the one that has its ID now. Each process of the tab counts its requests on its own.
    fn is_current(&self, event: &Rc<NetworkEventActor>) -> bool {
        let current = self.current.get(&event.request.request_id);
        current.is_some_and(|current| std::ptr::eq(current.as_ptr(), Rc::as_ptr(event)))
    }

    pub fn add(&mut self, event: &Rc<NetworkEventActor>) {
        self.current.insert(event.request.request_id, Rc::downgrade(event));
        self.events.push_back(Rc::downgrade(event));
        self.size_of_bodies += event.size_of_bodies();
        while self.events.len() > MAXIMUM_NETWORK_EVENT_COUNT {
            self.remove_first();
        }
        self.discard_bodies_if_needed();
    }

    pub fn response_body_received(&mut self, request_id: u64, data: &[u8]) {
        if let Some(event) = self.get(request_id) {
            self.size_of_bodies += event.response_body.borrow_mut().append(data);
            self.discard_bodies_if_needed();
        }
    }

    /// The page goes away. Its requests stay until another target takes over, for a client that still asks them.
    pub fn start_navigation(&mut self) {
        self.current.clear();
    }

    /// Takes the requests since the navigation started, which `parent` adopts.
    pub fn take_current(&mut self, parent: &Rc<ActorContext>) -> Self {
        let previous = std::mem::take(self);
        let mut log = Self::default();
        for event in previous.events.iter().filter_map(Weak::upgrade) {
            if previous.is_current(&event) {
                parent.adopt(event.context());
                log.add(&event);
            }
        }
        log
    }

    /// The client has no use for any of the requests any more.
    pub fn clear(&mut self) {
        while !self.events.is_empty() {
            self.remove_first();
        }
        self.current.clear();
    }

    fn remove_first(&mut self) {
        let event = self.events.pop_front().and_then(|event| event.upgrade());
        self.discarded_count = self.discarded_count.saturating_sub(1);
        if let Some(event) = event {
            self.size_of_bodies -= event.size_of_bodies();
            if self.is_current(&event) {
                self.current.remove(&event.request.request_id);
            }
            event.context().unregister();
        }
    }

    fn discard_bodies_if_needed(&mut self) {
        while self.size_of_bodies > MAXIMUM_SIZE_OF_BODIES
            && let Some(event) = self.events.get(self.discarded_count)
        {
            self.discarded_count += 1;
            if let Some(event) = event.upgrade() {
                self.size_of_bodies -= event.discard_bodies();
            }
        }
    }
}

impl NetworkEventActor {
    pub fn register(parent: &Rc<ActorContext>, tab: &InspectedTab, mut request: NetworkRequestData) -> Rc<Self> {
        let request_body = std::mem::take(&mut request.request_body);
        let request_body_size = request_body.len();
        parent.register_child("netEvent", |context| Self {
            context,
            request,
            browsing_context_id: tab.id(),
            inner_window_id: tab.inner_window_id(),
            request_body: RefCell::new(KeptBody::new(request_body)),
            request_body_size,
            response_headers: RefCell::default(),
            response_body: RefCell::default(),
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
            None if request.is_navigation_request => "document",
            None => "other",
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

    fn size_of_bodies(&self) -> usize {
        self.request_body.borrow().data.len() + self.response_body.borrow().data.len()
    }

    /// Gives the size that they had.
    fn discard_bodies(&self) -> usize {
        self.request_body.borrow_mut().discard() + self.response_body.borrow_mut().discard()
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
        if data.blocked_reason != 0 {
            updates["blockedReason"] = data.blocked_reason.into();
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
        let body = self.request_body.borrow();
        let text = decode_text(&body).map_or_else(|| isomorphic_decode(&body.data), str::to_owned);
        json!({
            "postData": { "text": text, "size": self.request_body_size },
            "postDataDiscarded": body.is_truncated,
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
        let text = if is_text { decode_text(&body) } else { None };
        let (text, encoding) = match text {
            Some(text) => (text.to_owned(), Value::Null),
            None => (
                base64::encode_to_string(&body.data, Alphabet::Standard, false),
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
            "contentDiscarded": body.is_truncated,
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
fn decode_text(body: &KeptBody) -> Option<&str> {
    match std::str::from_utf8(&body.data) {
        Ok(text) => Some(text),
        Err(error) if body.is_truncated && error.error_len().is_none() => {
            std::str::from_utf8(body.data.get(..error.valid_up_to())?).ok()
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
    use crate::reply::error;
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
            self.actor.response_body.borrow_mut().append(body);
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
            (None, "other", false),
            (Some("xmlhttprequest"), "xhr", true),
            (Some("css"), "stylesheet", false),
            (Some("img"), "image", false),
            (Some("script"), "script", false),
        ] {
            let mut request = request_data();
            request.initiator_type = initiator_type.map(str::to_owned);
            request.is_navigation_request = cause_type == "document";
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
        fixture.respond("text/plain", &vec![b'a'; MAXIMUM_BODY_SIZE - 1]);
        // The character does not fit any more, and only its first byte is kept.
        fixture.actor.response_body.borrow_mut().append("\u{fc}".as_bytes());
        fixture.actor.response_body.borrow_mut().append(b"more");
        let response = fixture.request("getResponseContent");
        assert_eq!(response["contentDiscarded"], true);
        assert_eq!(response["content"]["encoding"], Value::Null);
        assert_eq!(
            response["content"]["text"].as_str().unwrap().len(),
            MAXIMUM_BODY_SIZE - 1
        );

        let mut request = request_data();
        request.request_body = vec![b'a'; MAXIMUM_BODY_SIZE + 1];
        let post_data = Fixture::new(request).request("getRequestPostData");
        assert_eq!(post_data["postDataDiscarded"], true);
        assert_eq!(post_data["postData"]["size"], MAXIMUM_BODY_SIZE + 1);
        assert_eq!(post_data["postData"]["text"].as_str().unwrap().len(), MAXIMUM_BODY_SIZE);
    }

    #[test]
    fn the_oldest_requests_make_room_for_new_ones() {
        let bench = TestBench::new();
        let client = bench.open(Scope::AllTabs);
        let (context, tab) = (client.context(), client.inspected_tab(TAB));
        let mut log = NetworkLog::default();
        let add = |log: &mut NetworkLog, request_id, request_body| {
            let request = NetworkRequestData {
                request_id,
                request_body,
                ..request_data()
            };
            let event = NetworkEventActor::register(&context, &tab, request);
            log.add(&event);
            event.context.name().to_owned()
        };
        let request = |name: &str, kind: &str| client.request(json!({ "to": name, "type": kind }));

        let first = add(&mut log, 1, b"a".to_vec());
        let second = add(&mut log, 2, b"b".to_vec());
        let size = MAXIMUM_BODY_SIZE as u64;
        for request_id in 3..3 + MAXIMUM_SIZE_OF_BODIES as u64 / size {
            add(&mut log, request_id, vec![0; MAXIMUM_BODY_SIZE]);
            assert!(log.size_of_bodies <= MAXIMUM_SIZE_OF_BODIES);
        }
        // Nothing more is kept of a response whose start is gone.
        log.response_body_received(1, b"late");
        for name in [&first, &second] {
            let post_data = request(name, "getRequestPostData");
            assert_eq!(post_data["postData"], json!({ "text": "", "size": 1 }));
            assert_eq!(post_data["postDataDiscarded"], true);
        }
        let content = request(&first, "getResponseContent");
        assert_eq!(content["content"]["text"], "");
        assert_eq!(content["contentDiscarded"], true);

        for request_id in log.events.len()..=MAXIMUM_NETWORK_EVENT_COUNT {
            add(&mut log, request_id as u64 + 1, Vec::new());
        }
        assert_eq!(log.events.len(), MAXIMUM_NETWORK_EVENT_COUNT);
        bench.pump();
        assert!(log.get(1).is_none() && log.get(2).is_some());
        assert_eq!(request(&first, "getEventTimings")["error"], error::UNKNOWN_ACTOR);

        log.clear();
        bench.pump();
        assert!(log.get(2).is_none() && log.size_of_bodies == 0);
        assert_eq!(request(&second, "getEventTimings")["error"], error::UNKNOWN_ACTOR);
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
                blocked_reason: 0,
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
                blocked_reason: 0,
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
