/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the webRequest listeners of extensions see of a WebSocket: the request of its opening handshake, which they
//! may cancel before it starts, as it goes out, and as its response arrives.

use libhttp_rust::header::Header;
use libipc_rust::wire::ByteString;
use liburl_rust::Url;

use crate::ipc_types::{HTTP_Header, Requests_NetworkError, URL_URL, request_server_control_client::messages};
use crate::request::{WebRequestDecision, WebRequestHints};
use crate::response_body_filter::FilterFailure;
use crate::server::Server;
use std::rc::Rc;

/// The status of the response that accepts an opening handshake.
pub const SWITCHING_PROTOCOLS: u32 = 101;

/// The events of a WebSocket's request that the webRequest listeners of extensions may decide something in, in the
/// order that they happen.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum WebSocketWebRequestStep {
    BeforeRequest,
    BeforeSendHeaders,
    HeadersReceived,
}

pub struct WebSocketWebRequest {
    hints: WebRequestHints,
    url: URL_URL,
    page_id: u64,
    /// The name that the UI process gave the request when it first saw it, or 0.
    extension_request_id: u64,
    /// Whether the UI process was told of the request, and so must also learn that the client stopped it.
    was_seen: bool,
    is_finish_reported: bool,
}

pub fn to_wire_headers(headers: &[Header]) -> Vec<HTTP_Header> {
    headers
        .iter()
        .map(|header| HTTP_Header {
            name: ByteString(header.name.clone()),
            value: ByteString(header.value.clone()),
        })
        .collect()
}

/// The headers of the response to an opening handshake, which start after its status line.
pub fn response_headers_of(handshake_response: &[u8]) -> Vec<Header> {
    handshake_response
        .split(|&byte| byte == b'\n')
        .skip(1)
        .filter_map(|line| {
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            let colon = line.iter().position(|&byte| byte == b':')?;
            let value = line[colon + 1..].trim_ascii();
            Some(Header::new(&line[..colon], value))
        })
        .collect()
}

impl WebSocketWebRequest {
    pub fn new(hints: WebRequestHints, url: URL_URL, page_id: u64) -> Self {
        Self {
            hints,
            url,
            page_id,
            extension_request_id: 0,
            was_seen: false,
            is_finish_reported: false,
        }
    }

    /// The question which proxy the proxy.onRequest listeners of extensions choose for a WebSocket, which may be one that
    /// the browser itself opens, that no webRequest listener sees.
    pub fn choose_proxy_message(
        web_request: Option<&Self>,
        client_id: i32,
        page_id: u64,
        web_request_id: u64,
        url: &Url,
        headers: &[Header],
    ) -> messages::WebRequestChooseProxy {
        let hints = web_request.map(|web_request| &web_request.hints);
        messages::WebRequestChooseProxy {
            client_id,
            page_id: Some(page_id),
            web_request_id,
            web_request_chain_id: 0,
            extension_request_id: web_request.map_or(0, |web_request| web_request.extension_request_id),
            url: URL_URL {
                serialized: ByteString(url.as_str().as_bytes().to_vec()),
                blob_url_entry: None,
            },
            method: ByteString(b"GET".to_vec()),
            resource_type: ByteString(b"websocket".to_vec()),
            document_url: hints.and_then(|hints| hints.document_url.clone()),
            document_namespace_id: hints
                .and_then(|hints| hints.document_id)
                .map(|(namespace_id, _)| namespace_id),
            document_local_id: hints.and_then(|hints| hints.document_id).map(|(_, local_id)| local_id),
            request_headers: to_wire_headers(headers),
        }
    }

    /// Takes the name that the UI process gave the request with a decision.
    pub fn note_extension_request_id(&mut self, extension_request_id: u64) {
        if self.extension_request_id == 0 {
            self.extension_request_id = extension_request_id;
        }
    }

    /// Asks the UI process what the listeners of an event make of the request, if it wants to be asked. Returns the
    /// ID of the decision to wait for.
    pub fn ask(
        &mut self,
        server: &Rc<Server>,
        client_id: i32,
        step: WebSocketWebRequestStep,
        headers: &[Header],
        on_decision: impl FnOnce(WebRequestDecision) + 'static,
    ) -> Option<u64> {
        let interception = server.websocket_interception(&self.url);
        let is_intercepted = match step {
            WebSocketWebRequestStep::BeforeRequest => interception.before_request,
            WebSocketWebRequestStep::BeforeSendHeaders => interception.before_send_headers,
            WebSocketWebRequestStep::HeadersReceived => interception.headers_received,
        };
        if !is_intercepted {
            return None;
        }
        let web_request_id = server.allocate_web_request_id();
        let page_id = Some(self.page_id);
        let url = self.url.clone();
        let method = ByteString(b"GET".to_vec());
        let resource_type = ByteString(self.hints.resource_type.clone());
        let document_url = self.hints.document_url.clone();
        let document_namespace_id = self.hints.document_id.map(|(namespace_id, _)| namespace_id);
        let document_local_id = self.hints.document_id.map(|(_, local_id)| local_id);
        let weak_server = Rc::downgrade(server);
        let decide = move |decision: WebRequestDecision| {
            let Some(server) = weak_server.upgrade() else { return };
            let decision = server.check_web_request_decision(decision);
            if let Some(id) = decision.response_body_filter_id {
                server.post_response_body_filter_failed(id, FilterFailure::Failed);
            }
            on_decision(decision);
        };
        match step {
            WebSocketWebRequestStep::BeforeRequest => server.control.call_local(
                messages::WebRequestWillStart {
                    client_id,
                    page_id,
                    web_request_id,
                    web_request_chain_id: 0,
                    url,
                    method,
                    resource_type,
                    document_url,
                    document_namespace_id,
                    document_local_id,
                    request_body_form_data: None,
                    request_body_bytes: None,
                    request_body_size: 0,
                    request_body_error: None,
                },
                move |response| decide(response.map(|reply| reply.decision).unwrap_or_default()),
            ),
            WebSocketWebRequestStep::BeforeSendHeaders => server.control.call_local(
                messages::WebRequestWillSendHeaders {
                    client_id,
                    page_id,
                    web_request_id,
                    extension_request_id: self.extension_request_id,
                    url,
                    method,
                    resource_type,
                    document_url,
                    document_namespace_id,
                    document_local_id,
                    request_headers: to_wire_headers(headers),
                },
                move |response| decide(response.map(|reply| reply.decision).unwrap_or_default()),
            ),
            WebSocketWebRequestStep::HeadersReceived => server.control.call_local(
                messages::WebRequestHeadersReceived {
                    client_id,
                    page_id,
                    web_request_id,
                    extension_request_id: self.extension_request_id,
                    url,
                    method,
                    resource_type,
                    document_url,
                    document_namespace_id,
                    document_local_id,
                    status_code: SWITCHING_PROTOCOLS,
                    response_headers: to_wire_headers(headers),
                    status_line: ByteString::default(),
                    ip: ByteString::default(),
                    from_cache: false,
                    takes_supplied_credentials: false,
                },
                move |response| decide(response.map(|reply| reply.decision).unwrap_or_default()),
            ),
        }
        .ok()?;
        self.was_seen = true;
        Some(web_request_id)
    }

    /// Notes that a listener canceled the request, which the UI process reports itself.
    pub fn did_cancel(&mut self) {
        self.is_finish_reported = true;
    }

    /// Tells the UI process, once, that the request finished: with a response, a network error, or because the client
    /// stopped it, as given by `was_stopped`. A request that the UI process never saw has nothing to stop.
    pub fn report_finish(
        &mut self,
        server: &Server,
        client_id: i32,
        response_headers: Vec<HTTP_Header>,
        network_error: Option<Requests_NetworkError>,
        was_stopped: bool,
        awaited_web_request_id: u64,
    ) {
        // NB: Whether or not the UI process hears of it, the request finishes once, so that a connection that opened
        //     reports no failure later on. The UI process hears of the end of a request whose decision it awaits even
        //     with no listener of its end, so that it tells no listener of a later step.
        if std::mem::replace(&mut self.is_finish_reported, true)
            || (was_stopped && !self.was_seen && awaited_web_request_id == 0)
            || (!server.websocket_interception(&self.url).finished && awaited_web_request_id == 0)
        {
            return;
        }
        let status_code = if network_error.is_none() && !was_stopped {
            SWITCHING_PROTOCOLS
        } else {
            0
        };
        server.post_to_control(messages::WebRequestFinished {
            client_id,
            page_id: Some(self.page_id),
            extension_request_id: self.extension_request_id,
            url: self.url.clone(),
            method: ByteString(b"GET".to_vec()),
            resource_type: ByteString(self.hints.resource_type.clone()),
            document_url: self.hints.document_url.clone(),
            document_namespace_id: self.hints.document_id.map(|(namespace_id, _)| namespace_id),
            document_local_id: self.hints.document_id.map(|(_, local_id)| local_id),
            status_code,
            response_headers,
            network_error,
            was_stopped,
            awaited_web_request_id,
            status_line: ByteString::default(),
            ip: ByteString::default(),
            from_cache: false,
        });
    }
}
