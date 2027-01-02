/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the page loads.

use ak::time::UnixDateTime;
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{HostTopic, InspectedTab, Subscription, time};

/// Each code point is one byte of what went over the network.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Header {
    pub name: String,
    pub value: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RequestPriority {
    High,
    Low,
    #[default]
    Auto,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CacheState {
    #[default]
    NotCached,
    Local,
    Validated,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NetworkRequestData {
    pub request_id: u64,
    pub url: String,
    pub method: String,
    /// In nanoseconds since the epoch.
    #[serde(with = "time")]
    pub start_time: UnixDateTime,
    pub request_headers: Vec<Header>,
    /// The bytes that come beside the JSON.
    #[serde(skip)]
    pub request_body: Vec<u8>,
    pub initiator_type: Option<String>,
    pub referrer_policy: String,
    pub is_navigation_request: bool,
    pub priority: RequestPriority,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NetworkResponseData {
    pub request_id: u64,
    pub status_code: u32,
    pub reason_phrase: Option<String>,
    pub response_headers: Vec<Header>,
    pub cache_state: CacheState,
}

/// A part of the body of a response, which continues the parts before it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NetworkResponseBody {
    pub request_id: u64,
    /// The bytes that come beside the JSON.
    #[serde(skip)]
    pub data: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NetworkRequestCompleteData {
    pub request_id: u64,
    pub body_size: u64,
    pub timing_info: RequestTimingInfo,
    /// Why the request failed, for the user. Missing if it did not.
    pub failure_reason: Option<String>,
    /// What the client of Firefox names the reason by, if the request was blocked, and 0 otherwise.
    #[serde(default)]
    pub blocked_reason: u32,
}

/// Times are since the start of the request, and 0 for what did not happen.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestTimingInfo {
    pub domain_lookup_start_microseconds: i64,
    pub domain_lookup_end_microseconds: i64,
    pub connect_start_microseconds: i64,
    pub connect_end_microseconds: i64,
    pub secure_connect_start_microseconds: i64,
    pub request_start_microseconds: i64,
    pub request_end_microseconds: i64,
    pub response_start_microseconds: i64,
    pub response_end_microseconds: i64,
    pub encoded_body_size: i64,
    /// The ALPN identifier, such as "h2", or an empty string if it is not known.
    pub http_version_alpn_identifier: String,
}

/// As `{ "type": "requestStarted", "requestId": .., .. }`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum NetworkEvent {
    RequestStarted(NetworkRequestData),
    ResponseHeadersReceived(NetworkResponseData),
    ResponseBodyReceived(NetworkResponseBody),
    RequestFinished(NetworkRequestCompleteData),
}

impl InspectedTab {
    pub fn listen_for_network_events(&self, on_event: impl Fn(NetworkEvent) + 'static) -> Subscription {
        self.subscribe_with_bytes(HostTopic::NetworkEvents, &json!({}), move |mut event, bytes| {
            match &mut event {
                NetworkEvent::RequestStarted(request) => request.request_body = bytes.to_vec(),
                NetworkEvent::ResponseBodyReceived(body) => body.data = bytes.to_vec(),
                NetworkEvent::ResponseHeadersReceived(_) | NetworkEvent::RequestFinished(_) => {}
            }
            on_event(event);
        })
    }
}
