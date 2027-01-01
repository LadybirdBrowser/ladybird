/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! A process that makes requests through the service, and what the UI process lets it make them for.

use core::ffi::{c_char, c_int, c_long, c_void};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::{Rc, Weak};
use std::sync::Arc;

use libipc_rust::transport::Transport;
use libipc_rust::wire::{ByteString, Utf16String};
use libipc_rust::{Arrival, Connection, Dispatcher, Endpoint, EndpointMessage, PostError};

use crate::aia::{add_fetched_aia_intermediates, mark_aia_url_failed};
use crate::curl::{Easy, Multi, StringList};
use crate::curl_sys::*;
use crate::debug::REQUESTSERVER_DEBUG;
use crate::dns::Resolver;
use crate::ipc_types::{
    HTTP_Cookie_IncludeCredentials, HTTP_Cookie_SameSiteContext, HTTP_Cookie_SameSiteStatus, HTTP_Header,
    HTTP_NetworkIsolationKey, RequestServer_SiteBinding, Requests_NetworkError, request_client, request_server,
    request_server_control_client,
};
use crate::request::{
    FetchParameters, ProxyCandidate, Request, RequestRef, RequestType, WebRequestDecision, addresses_to_connect_to,
    build_curl_resolve_list, can_pin_host_in_curl_resolve_list, port_or_default, proxy_candidates,
};
use crate::server::{HttpConnections, Server, Transfer, WebSocketSite};
use crate::tls;
use crate::websocket::{CookieContext, OpenParameters, WebSocket};
use crate::websocket_web_request::{WebSocketWebRequest, WebSocketWebRequestStep};
use crate::wire_log::BurstCounter;
use libhttp_rust::header::Header;
use libhttp_rust::http::{is_header_name, is_header_value};
use libhttp_rust::proxy::Proxy;
use liburl_rust::url::ExcludeFragment;
use liburl_rust::{BasicParseOptions, Url};
use libwebsocket_rust::{CloseStatusCode, Error as WebSocketError, ReadyState};

pub fn post<Local: Endpoint, Peer: Endpoint>(
    connection: &Connection<Local, Peer>,
    message: impl EndpointMessage<Endpoint = Peer>,
) {
    // NB: Posting to a peer that is gone fails, which is noticed where its messages are read.
    if let Err(PostError::Encode(error)) = connection.post(message) {
        ak::warnln!("RequestServer: Could not encode a message: {error:?}");
    }
}

/// A WebSocket that a client asked for, while what it takes to open it is still being gathered.
pub struct PendingWebSocket {
    pub url: Url,
    pub site: Option<WebSocketSite>,
    pub origin: Vec<u8>,
    pub protocols: Vec<Vec<u8>>,
    pub extensions: Vec<Vec<u8>>,
    pub headers: Vec<Header>,
    pub originating_page_id: u64,
    pub cookie_context: Option<CookieContext>,
    /// What the webRequest listeners of extensions see of the WebSocket, unless the browser itself opens it.
    pub web_request: Option<WebSocketWebRequest>,
    pub proxy_choice: WebSocketProxyChoice,
}

/// Which proxy the proxy.onRequest listeners of extensions choose for a WebSocket.
#[derive(Default)]
pub enum WebSocketProxyChoice {
    #[default]
    NotAsked,
    Decided(Option<ProxyCandidate>),
}

impl PendingWebSocket {
    /// The headers of the opening handshake that the webRequest listeners of extensions see and may change: all but
    /// those that libcurl and the protocol add, and the user's cookies.
    fn web_request_headers(&self) -> Vec<Header> {
        let mut headers = vec![Header::new(b"Origin", self.origin.as_slice())];
        headers.extend(self.headers.iter().cloned());
        if !self.protocols.is_empty() {
            headers.push(Header::new(b"Sec-WebSocket-Protocol", self.protocols.join(&b", "[..])));
        }
        if !self.extensions.is_empty() {
            headers.push(Header::new(
                b"Sec-WebSocket-Extensions",
                self.extensions.join(&b", "[..]),
            ));
        }
        headers
    }

    /// Takes the headers that a webRequest listener of an extension replaced those of `web_request_headers()` with.
    fn replace_web_request_headers(&mut self, headers: Vec<HTTP_Header>) {
        let split = |value: &[u8]| -> Vec<Vec<u8>> {
            value
                .split(|&byte| byte == b',')
                .map(|item| item.trim_ascii().to_vec())
                .filter(|item| !item.is_empty())
                .collect()
        };
        self.origin.clear();
        self.protocols.clear();
        self.extensions.clear();
        self.headers.clear();
        for header in headers {
            let (name, value) = (header.name.0, header.value.0);
            // NB: The listener only names headers, and the handshake carries the user's cookies, not its own.
            if !is_header_name(&name) || !is_header_value(&value) || name.eq_ignore_ascii_case(b"Cookie") {
                continue;
            }
            if name.eq_ignore_ascii_case(b"Origin") {
                self.origin = value;
            } else if name.eq_ignore_ascii_case(b"Sec-WebSocket-Protocol") {
                self.protocols.extend(split(&value));
            } else if name.eq_ignore_ascii_case(b"Sec-WebSocket-Extensions") {
                self.extensions.extend(split(&value));
            } else {
                self.headers.push(Header::new(name, value));
            }
        }
    }
}

type OpeningWebSocket = Rc<Cell<Option<(u64, PendingWebSocket)>>>;

const MAX_AIA_RESPONSE_SIZE: usize = 64 * 1024;
const AIA_FETCH_TIMEOUT_IN_SECONDS: c_long = 10;

/// A fetch of an intermediate certificate that a server left out of its chain.
struct AiaFetch {
    easy: Easy,
    url: String,
    /// What has arrived of the response, which libcurl appends to through a pointer.
    body: Box<RefCell<Vec<u8>>>,
    /// The requests that wait for the certificate.
    request_ids: Vec<u64>,
}

unsafe extern "C" fn on_aia_body_received(
    data: *mut c_char,
    size: usize,
    count: usize,
    user_data: *mut c_void,
) -> usize {
    let length = size * count;
    // SAFETY: libcurl passes the body that the easy handle was given, which the fetch keeps alive while the handle
    //         is, and `length` bytes of the response.
    let (body, bytes) = unsafe {
        (
            &*user_data.cast::<RefCell<Vec<u8>>>(),
            ak::slice_from_raw_parts(data.cast::<u8>().cast_const(), length),
        )
    };
    let mut body = body.borrow_mut();
    if body.len() + length > MAX_AIA_RESPONSE_SIZE {
        return 0;
    }
    body.extend_from_slice(bytes);
    length
}

pub struct Client {
    pub id: i32,
    pub connection: Arc<Connection<request_server::Endpoint, request_client::Endpoint>>,
    pub dispatcher: RefCell<Dispatcher<request_server::Endpoint, request_client::Endpoint>>,
    pub site_binding: RequestServer_SiteBinding,
    pub host_probe_in_flight: Cell<bool>,
    pub queued_host_probe: Cell<
        Option<(
            request_server::messages::ProbeHost,
            libipc_rust::Reply<request_server::messages::ProbeHostResponse>,
        )>,
    >,
    pub is_private: bool,
    local_connections: HttpConnections,
    /// The multi handle that the WebSockets of the client connect in.
    pub websocket_multi: Rc<Multi>,
    pub resolver: Rc<Resolver>,
    server: Weak<Server>,
    this: Weak<Client>,

    pub requests: RefCell<HashMap<u64, RequestRef>>,
    /// Background revalidations of stored responses, which the client does not know about.
    pub revalidation_requests: RefCell<HashMap<u64, RequestRef>>,
    next_revalidation_request_id: Cell<u64>,
    /// Counts the requests that the client starts in one go, for the wire-activity logging.
    pub request_bursts: BurstCounter,

    pub websockets: RefCell<HashMap<u64, Rc<WebSocket>>>,
    /// The WebSockets that are not open yet: they wait for their cookies, or for a host to be looked up.
    pub pending_websockets: RefCell<HashMap<u64, OpeningWebSocket>>,
    /// What the webRequest listeners of extensions saw of each WebSocket whose hosts are being looked up. The client
    /// keeps it, so that the UI process learns that the WebSocket stopped before it learns that the client is gone.
    pub websocket_lookup_web_requests: RefCell<HashMap<u64, WebSocketWebRequest>>,

    aia_fetches: RefCell<HashMap<*mut CURL, AiaFetch>>,
    /// The requests waiting on each fetch, by URL, whose host is still being looked up.
    pending_aia_lookups: RefCell<HashMap<String, Vec<u64>>>,

    bound_top_level_sites: RefCell<HashMap<Utf16String, Option<Rc<HttpConnections>>>>,
    /// The top-level site and the frame site of each binding that has a frame site.
    bound_sites: RefCell<HashSet<(Utf16String, Utf16String)>>,
    top_level_sites_without_cross_site_ancestor: RefCell<HashSet<Utf16String>>,
    top_level_sites_with_same_site_requests: RefCell<HashSet<Utf16String>>,
}

impl Drop for Client {
    fn drop(&mut self) {
        // NB: A request that another client adopted keeps the client that started it alive while its transfer runs,
        //     so the UI process is only told that a client is gone once none of its transfers are left. The UI process
        //     keeps the RequestServer of a site for as long as it has clients.
        if let Some(server) = self.server.upgrade() {
            for (site, connections) in self.bound_top_level_sites.get_mut().drain() {
                if let Some(connections) = connections
                    && Rc::strong_count(&connections) == 1
                {
                    server.forget_site_connections(site, self.is_private);
                }
            }
            server.post_to_control(request_server_control_client::messages::ClientDisconnected { client_id: self.id });
        }
    }
}

/// Tells the UI process that the client stopped the WebSocket before it connected, if the webRequest listeners of
/// extensions saw its request.
fn report_stopped_websocket(server: &Server, client_id: i32, pending: &mut PendingWebSocket) {
    if let Some(web_request) = pending.web_request.as_mut() {
        web_request.report_finish(server, client_id, Vec::new(), None, true, 0);
    }
}
impl Client {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        id: i32,
        transport: Transport,
        on_arrival: impl Fn(Arrival) + Send + 'static,
        site_binding: RequestServer_SiteBinding,
        is_private: bool,
        local_connections: HttpConnections,
        websocket_multi: Rc<Multi>,
        resolver: Rc<Resolver>,
        server: Weak<Server>,
    ) -> Rc<Self> {
        let (connection, dispatcher) = Connection::new(transport, on_arrival);
        Rc::new_cyclic(|this| Self {
            id,
            connection,
            dispatcher: RefCell::new(dispatcher),
            site_binding,
            host_probe_in_flight: Cell::new(false),
            queued_host_probe: Cell::new(None),
            is_private,
            local_connections,
            websocket_multi,
            resolver,
            server,
            this: this.clone(),
            requests: RefCell::default(),
            revalidation_requests: RefCell::default(),
            next_revalidation_request_id: Cell::new(0),
            request_bursts: BurstCounter::default(),
            websockets: RefCell::default(),
            pending_websockets: RefCell::default(),
            websocket_lookup_web_requests: RefCell::default(),
            aia_fetches: RefCell::default(),
            pending_aia_lookups: RefCell::default(),
            bound_top_level_sites: RefCell::default(),
            bound_sites: RefCell::default(),
            top_level_sites_without_cross_site_ancestor: RefCell::default(),
            top_level_sites_with_same_site_requests: RefCell::default(),
        })
    }

    pub fn post(&self, message: impl EndpointMessage<Endpoint = request_client::Endpoint>) {
        post(&self.connection, message);
    }

    /// Forgets a request that is done, unless it stays around for another client to adopt.
    pub fn request_complete(&self, request: &Request) {
        if request.transfer_lease().is_some() {
            return;
        }
        self.remove_completed_request_later(request.request_id(), request.kind());
    }

    /// Starts a request that refreshes a stored response.
    pub fn start_revalidation_request(&self, server: &Rc<Server>, mut parameters: FetchParameters) {
        let Some(this) = self.this.upgrade() else {
            return;
        };
        server.event_loop_watch.note_event_tick("ipc-start-revalidation");
        let request_id = self.next_revalidation_request_id.get();
        self.next_revalidation_request_id.set(request_id + 1);
        parameters.request_id = request_id;

        if REQUESTSERVER_DEBUG {
            ak::dbgln!(
                "RequestServer: start_revalidation_request({request_id}, {})",
                parameters.url.as_str()
            );
        }

        let request = Request::revalidate(server, &this, parameters);
        // NB: A request that completes right away removes itself from a deferred task, which runs after this insert.
        self.revalidation_requests.borrow_mut().insert(request_id, request);
    }

    // NB: The caller is usually in the middle of using the request, so it is removed from a deferred task.
    pub fn remove_completed_request_later(&self, request_id: u64, kind: RequestType) {
        let this = self.this.clone();
        tokio::task::spawn_local(async move {
            let Some(this) = this.upgrade() else {
                return;
            };
            let request = {
                let mut requests = if kind == RequestType::BackgroundRevalidation {
                    this.revalidation_requests.borrow_mut()
                } else {
                    this.requests.borrow_mut()
                };
                let is_complete = requests
                    .get(&request_id)
                    .is_some_and(|request| request.borrow().is_complete());
                is_complete.then(|| requests.remove(&request_id)).flatten()
            };
            drop(request);

            if this.requests.borrow().is_empty()
                && this.revalidation_requests.borrow().is_empty()
                && let Some(server) = this.server.upgrade()
            {
                server.schedule_idle_memory_collection();
            }
        });
    }

    pub fn websocket_count(&self) -> usize {
        self.pending_websockets.borrow().len() + self.websockets.borrow().len()
    }

    /// Tells the client that one of its WebSockets failed before it could be opened.
    pub fn fail_websocket(&self, websocket_id: u64, error: WebSocketError) {
        self.post(request_client::messages::WebsocketReadyStateChanged {
            websocket_id,
            ready_state: ReadyState::Closed as u32,
        });
        self.post(request_client::messages::WebsocketErrored {
            websocket_id,
            message: error as i32,
        });
        self.post(request_client::messages::WebsocketClosed {
            websocket_id,
            code: CloseStatusCode::AbnormalClosure as u16,
            reason: ByteString(Vec::new()),
            clean: false,
        });
    }

    /// Keeps what the webRequest listeners of extensions saw of a WebSocket while its hosts are looked up.
    fn keep_lookup_web_request(&self, websocket_id: u64, web_request: Option<WebSocketWebRequest>) {
        if let Some(web_request) = web_request {
            self.websocket_lookup_web_requests
                .borrow_mut()
                .insert(websocket_id, web_request);
        }
    }

    fn take_lookup_web_request(&self, websocket_id: u64) -> Option<WebSocketWebRequest> {
        self.websocket_lookup_web_requests.borrow_mut().remove(&websocket_id)
    }

    /// Tells the UI process that each WebSocket whose hosts are being looked up stopped, as the client goes away.
    pub fn stop_lookup_web_requests(&self, server: &Server) {
        let web_requests = std::mem::take(&mut *self.websocket_lookup_web_requests.borrow_mut());
        for mut web_request in web_requests.into_values() {
            web_request.report_finish(server, self.id, Vec::new(), None, true, 0);
        }
    }

    /// Takes a WebSocket out of those that are not open yet. Returns false if the client has closed it meanwhile.
    fn take_pending_websocket(&self, websocket_id: u64) -> bool {
        self.pending_websockets.borrow_mut().remove(&websocket_id).is_some()
    }

    /// Fails a WebSocket that is not open yet, and tells the UI process why, if the webRequest listeners of extensions
    /// see it. A WebSocket that the client closed meanwhile was stopped instead.
    fn fail_pending_websocket(
        &self,
        server: &Server,
        websocket_id: u64,
        web_request: Option<&mut WebSocketWebRequest>,
        network_error: Requests_NetworkError,
    ) {
        let is_pending = self.take_pending_websocket(websocket_id);
        if let Some(web_request) = web_request {
            web_request.report_finish(
                server,
                self.id,
                Vec::new(),
                is_pending.then_some(network_error),
                !is_pending,
                0,
            );
        }
        if is_pending {
            self.fail_websocket(websocket_id, WebSocketError::CouldNotEstablishConnection);
        }
    }

    /// Goes on opening a WebSocket from a step of its request on. The UI process is first asked what the webRequest
    /// listeners of extensions make of each step that it wants to be asked about, and then the WebSocket gets the
    /// user's cookies, if it carries them, and connects.
    pub fn open_pending_websocket(
        &self,
        server: &Rc<Server>,
        websocket_id: u64,
        mut pending: PendingWebSocket,
        from_step: WebSocketWebRequestStep,
    ) {
        for step in [
            WebSocketWebRequestStep::BeforeRequest,
            WebSocketWebRequestStep::BeforeSendHeaders,
        ] {
            if step < from_step {
                continue;
            }
            let headers = match step {
                WebSocketWebRequestStep::BeforeSendHeaders => pending.web_request_headers(),
                _ => Vec::new(),
            };
            let Some(web_request) = pending.web_request.as_mut() else {
                break;
            };
            let socket = self.pending_websockets.borrow()[&websocket_id].clone();
            let weak_socket = Rc::downgrade(&socket);
            let this = self.this.clone();
            if let Some(web_request_id) = web_request.ask(server, self.id, step, &headers, move |decision| {
                let Some(client) = this.upgrade() else { return };
                let Some(server) = client.server.upgrade() else { return };
                if let Some((_, pending)) = weak_socket.upgrade().and_then(|socket| socket.take()) {
                    client.websocket_web_request_decided(&server, websocket_id, pending, step, decision);
                }
            }) {
                socket.set(Some((web_request_id, pending)));
                return;
            }
        }
        self.retrieve_cookies_and_connect_websocket(server, websocket_id, pending);
    }

    fn websocket_web_request_decided(
        &self,
        server: &Rc<Server>,
        websocket_id: u64,
        mut pending: PendingWebSocket,
        step: WebSocketWebRequestStep,
        decision: WebRequestDecision,
    ) {
        if let Some(web_request) = pending.web_request.as_mut() {
            web_request.note_extension_request_id(decision.extension_request_id);
        }
        if decision.cancel {
            // NB: The UI process reports a request that a listener canceled itself.
            if let Some(web_request) = pending.web_request.as_mut() {
                web_request.did_cancel();
            }
            if self.take_pending_websocket(websocket_id) {
                self.fail_websocket(websocket_id, WebSocketError::CouldNotEstablishConnection);
            }
            return;
        }
        // INTEROP: A listener cannot redirect the opening handshake of a WebSocket, as in other browsers.
        if step == WebSocketWebRequestStep::BeforeSendHeaders
            && let Some(headers) = decision.headers
        {
            pending.replace_web_request_headers(headers);
        }
        let next_step = match step {
            WebSocketWebRequestStep::BeforeRequest => WebSocketWebRequestStep::BeforeSendHeaders,
            _ => WebSocketWebRequestStep::HeadersReceived,
        };
        self.open_pending_websocket(server, websocket_id, pending, next_step);
    }

    /// Retrieves the user's cookies for a WebSocket that carries them, and then connects it.
    fn retrieve_cookies_and_connect_websocket(
        &self,
        server: &Rc<Server>,
        websocket_id: u64,
        mut pending: PendingWebSocket,
    ) {
        // NB: A WebSocket of the browser itself can be to a service that must not learn who the user is.
        let Some(cookie_context) = &pending.cookie_context else {
            return self.connect_websocket(server, websocket_id, pending);
        };
        let message = request_server_control_client::messages::RetrieveHttpCookie {
            client_id: self.id,
            url: cookie_context.url.clone(),
            partition_context: cookie_context.partition_context.clone(),
            same_site_context: cookie_context.same_site_context,
            wants_authorization: false,
            authentication_entry_id: None,
        };
        let socket = self.pending_websockets.borrow()[&websocket_id].clone();
        let weak_socket = Rc::downgrade(&socket);
        let this = self.this.clone();
        if server
            .control
            .call_local(message, move |response| {
                let Some(client) = this.upgrade() else { return };
                let Some(server) = client.server.upgrade() else { return };
                let Some((_, mut pending)) = weak_socket.upgrade().and_then(|socket| socket.take()) else {
                    return;
                };
                let Ok(response) = response else {
                    return client.fail_pending_websocket(
                        &server,
                        websocket_id,
                        pending.web_request.as_mut(),
                        Requests_NetworkError::Unknown,
                    );
                };
                let cookie = response.cookie.as_bytes();
                if !cookie.is_empty() {
                    pending.headers.push(Header::new(b"Cookie", cookie));
                }
                client.connect_websocket(&server, websocket_id, pending);
            })
            .is_err()
        {
            return self.fail_pending_websocket(
                server,
                websocket_id,
                pending.web_request.as_mut(),
                Requests_NetworkError::Unknown,
            );
        }
        socket.set(Some((0, pending)));
    }

    /// Forgets a WebSocket that the client closed before it connected, and tells the UI process that the client stopped
    /// it, if the webRequest listeners of extensions saw it.
    pub fn forget_websocket_before_connecting(&self, server: &Server, websocket_id: u64) {
        let Some((awaited_web_request_id, mut pending)) = self
            .pending_websockets
            .borrow()
            .get(&websocket_id)
            .and_then(|socket| socket.take())
        else {
            return;
        };
        if let Some(web_request) = pending.web_request.as_mut() {
            web_request.report_finish(server, self.id, Vec::new(), None, true, awaited_web_request_id);
        }
    }

    /// Asks the UI process which proxy the proxy.onRequest listeners of extensions choose for a WebSocket, before its
    /// host is looked up, and then connects it.
    fn choose_proxy_and_connect_websocket(
        &self,
        server: &Rc<Server>,
        websocket_id: u64,
        mut pending: PendingWebSocket,
    ) {
        let web_request_id = server.allocate_web_request_id();
        let message = WebSocketWebRequest::choose_proxy_message(
            pending.web_request.as_ref(),
            self.id,
            pending.originating_page_id,
            web_request_id,
            &pending.url,
            &pending.web_request_headers(),
        );
        let socket = self.pending_websockets.borrow()[&websocket_id].clone();
        let weak_socket = Rc::downgrade(&socket);
        let this = self.this.clone();
        let is_sent = server
            .control
            .call_local(message, move |response| {
                let Some(client) = this.upgrade() else { return };
                let Some(server) = client.server.upgrade() else { return };
                let Some((_, mut pending)) = weak_socket.upgrade().and_then(|socket| socket.take()) else {
                    return;
                };
                // NB: Without an answer, nobody knows whether the WebSocket may connect directly.
                let Ok(response) = response else {
                    return client.fail_pending_websocket(
                        &server,
                        websocket_id,
                        pending.web_request.as_mut(),
                        Requests_NetworkError::UnableToResolveProxy,
                    );
                };
                if let Some(web_request) = pending.web_request.as_mut() {
                    web_request.note_extension_request_id(response.decision.extension_request_id);
                }
                if response.decision.cancel {
                    // NB: The UI process reports a request that a listener canceled itself.
                    if let Some(web_request) = pending.web_request.as_mut() {
                        web_request.did_cancel();
                    }
                    if client.take_pending_websocket(websocket_id) {
                        client.fail_websocket(websocket_id, WebSocketError::CouldNotEstablishConnection);
                    }
                    return;
                }
                // FIXME: Try the other proxies if the first cannot be reached.
                let chosen = proxy_candidates(&server, &pending.url, response.decision.proxy_choice)
                    .and_then(|mut candidates| candidates.pop_front());
                pending.proxy_choice = WebSocketProxyChoice::Decided(chosen);
                client.connect_websocket(&server, websocket_id, pending);
            })
            .is_ok();
        if !is_sent {
            return self.fail_pending_websocket(
                server,
                websocket_id,
                pending.web_request.as_mut(),
                Requests_NetworkError::UnableToResolveProxy,
            );
        }
        socket.set(Some((web_request_id, pending)));
    }

    /// Opens a WebSocket, once the hosts that it connects to are resolved.
    pub fn connect_websocket(&self, server: &Rc<Server>, websocket_id: u64, mut pending: PendingWebSocket) {
        let host = pending.url.serialized_host().unwrap_or_default().to_owned();
        if !can_pin_host_in_curl_resolve_list(&host) {
            return self.fail_pending_websocket(
                server,
                websocket_id,
                pending.web_request.as_mut(),
                Requests_NetworkError::UnableToResolveHost,
            );
        }

        let chosen = match std::mem::take(&mut pending.proxy_choice) {
            WebSocketProxyChoice::NotAsked if server.extensions_may_choose_proxy_for(&pending.url) => {
                return self.choose_proxy_and_connect_websocket(server, websocket_id, pending);
            }
            WebSocketProxyChoice::NotAsked => None,
            WebSocketProxyChoice::Decided(chosen) => chosen,
        };
        let proxy = match &chosen {
            Some(candidate) => candidate.proxy.clone(),
            None => server
                .proxy_configuration
                .borrow()
                .proxy_for(pending.url.scheme(), Some(&host))
                .cloned(),
        };

        self.keep_lookup_web_request(websocket_id, pending.web_request.take());
        let (this, server) = (self.this.clone(), server.clone());
        tokio::task::spawn_local(async move {
            server.wait_for_newest_system_certificates().await;
            let proxy_result = server.resolve_proxy_host(proxy.as_ref()).await;
            // NB: A client that went away told the UI process that the WebSocket stopped.
            let Some(client) = this.upgrade() else {
                return;
            };
            pending.web_request = client.take_lookup_web_request(websocket_id);
            if let Err(error) = proxy_result {
                ak::warnln!("WebSocketConnect: Proxy lookup failed: {error}");
                return client.fail_pending_websocket(
                    &server,
                    websocket_id,
                    pending.web_request.as_mut(),
                    Requests_NetworkError::UnableToResolveProxy,
                );
            }

            // Avoid leaking hostnames resolved by the proxy.
            let mut resolve_entry = None;
            if !proxy.as_ref().is_some_and(Proxy::resolves_hostnames) {
                let resolver = client.resolver.clone();
                client.keep_lookup_web_request(websocket_id, pending.web_request.take());
                drop(client);
                let result = resolver.lookup(&host, server.lookup_options()).await;
                let Some(client) = this.upgrade() else {
                    return;
                };
                pending.web_request = client.take_lookup_web_request(websocket_id);
                match result {
                    Ok(result) if result.has_addresses() => {
                        let addresses = addresses_to_connect_to(&host, result.addresses());
                        if addresses.is_empty() {
                            ak::warnln!("WebSocketConnect: '{host}' resolves only to unspecified addresses");
                            return client.fail_pending_websocket(
                                &server,
                                websocket_id,
                                pending.web_request.as_mut(),
                                Requests_NetworkError::UnableToResolveHost,
                            );
                        }
                        let port = port_or_default(&pending.url);
                        resolve_entry = Some(build_curl_resolve_list(&addresses, &host, port));
                    }
                    Ok(_) => {
                        ak::warnln!("WebSocketConnect: DNS lookup failed for '{host}'");
                        return client.fail_pending_websocket(
                            &server,
                            websocket_id,
                            pending.web_request.as_mut(),
                            Requests_NetworkError::UnableToResolveHost,
                        );
                    }
                    Err(error) => {
                        ak::warnln!("WebSocketConnect: DNS lookup failed: {error}");
                        return client.fail_pending_websocket(
                            &server,
                            websocket_id,
                            pending.web_request.as_mut(),
                            Requests_NetworkError::UnableToResolveHost,
                        );
                    }
                }
            }

            let Some(client) = this.upgrade() else {
                return;
            };
            // Don't connect the WebSocket if the client closed it before the lookups completed.
            if !client.take_pending_websocket(websocket_id) {
                return report_stopped_websocket(&server, client.id, &mut pending);
            }
            let websocket = WebSocket::open(
                &server,
                &client,
                websocket_id,
                OpenParameters {
                    url: pending.url,
                    origin: pending.origin,
                    protocols: pending.protocols,
                    extensions: pending.extensions,
                    headers: pending.headers,
                    originating_page_id: pending.originating_page_id,
                    proxy,
                    chosen_proxy: chosen,
                    resolve_entry,
                    cookie_context: pending.cookie_context,
                    web_request: pending.web_request,
                    site: pending.site,
                },
            );
            client.websockets.borrow_mut().insert(websocket_id, websocket);
        });
    }

    // NB: The caller is in the middle of using the WebSocket, so it is removed from a deferred task.
    pub fn remove_websocket_later(&self, websocket_id: u64) {
        let this = self.this.clone();
        tokio::task::spawn_local(async move {
            if let Some(this) = this.upgrade() {
                let websocket = this.websockets.borrow_mut().remove(&websocket_id);
                drop(websocket);
            }
        });
    }

    /// Fetches the intermediate certificate at a URL, and retries the request once the fetch is over, however it ends.
    pub fn fetch_aia_intermediate(&self, server: &Rc<Server>, url: String, for_request_id: u64) {
        if let Some(in_flight) = self
            .aia_fetches
            .borrow_mut()
            .values_mut()
            .find(|in_flight| in_flight.url == url)
        {
            in_flight.request_ids.push(for_request_id);
            return;
        }

        // The lookup below takes a while, during which there is no fetch yet. This is what stops a second request for
        // the same URL from starting a duplicate lookup in the meantime.
        {
            let mut pending_aia_lookups = self.pending_aia_lookups.borrow_mut();
            if let Some(pending) = pending_aia_lookups.get_mut(&url) {
                pending.push(for_request_id);
                return;
            }
            pending_aia_lookups.insert(url.clone(), vec![for_request_id]);
        }

        let (this, server) = (self.this.clone(), server.clone());
        tokio::task::spawn_local(async move {
            let prepared = Self::prepare_aia_fetch(&this, &server, &url).await;
            let Some(this) = this.upgrade() else {
                return;
            };
            match prepared {
                Some((fetch_url, proxy, resolve_entry)) => {
                    this.start_aia_fetch(&server, url, &fetch_url, proxy.as_ref(), resolve_entry);
                }
                None => this.abandon_aia_lookup(&url),
            }
        });
    }

    /// Resolves the hosts that a fetch of an intermediate certificate connects to. Returns the URL to fetch, the proxy
    /// to fetch it through and the CURLOPT_RESOLVE entry for the URL's host, or `None` if it cannot be fetched.
    async fn prepare_aia_fetch(
        this: &Weak<Self>,
        server: &Rc<Server>,
        url: &str,
    ) -> Option<(String, Option<Proxy>, Option<String>)> {
        let parsed = liburl_rust::basic_parse(url, BasicParseOptions::new())?;
        let host = parsed
            .serialized_host()
            .filter(|host| can_pin_host_in_curl_resolve_list(host))?
            .to_owned();
        // NB: A certificate is not fetched around the proxies that an extension may choose.
        if parsed.includes_credentials() || server.extensions_may_choose_proxy_for(&parsed) {
            return None;
        }
        let port = port_or_default(&parsed);
        // Curl gets the same serialization the host and port above came from, so it cannot parse the authority
        // differently.
        let fetch_url = parsed.serialize(ExcludeFragment::No).to_owned();

        let proxy = server
            .proxy_configuration
            .borrow()
            .proxy_for(parsed.scheme(), Some(&host))
            .cloned();
        if let Err(error) = server.resolve_proxy_host(proxy.as_ref()).await {
            if REQUESTSERVER_DEBUG {
                ak::dbgln!("AIA: Proxy lookup failed for {url}: {error}");
            }
            return None;
        }

        // Avoid leaking hostnames resolved by the proxy.
        if proxy.as_ref().is_some_and(Proxy::resolves_hostnames) {
            return Some((fetch_url, proxy, None));
        }

        // Resolve through our own resolver rather than letting curl do it, so the fetch honors the same DNS
        // configuration as every other request this process makes.
        let resolver = this.upgrade()?.resolver.clone();
        let result = match resolver.lookup(&host, server.lookup_options()).await {
            Ok(result) => result,
            Err(error) => {
                if REQUESTSERVER_DEBUG {
                    ak::dbgln!("AIA: DNS lookup failed for {url}: {error}");
                }
                return None;
            }
        };
        if !result.has_addresses() {
            if REQUESTSERVER_DEBUG {
                ak::dbgln!("AIA: DNS lookup returned no addresses for {url}");
            }
            return None;
        }
        let addresses = addresses_to_connect_to(&host, result.addresses());
        if addresses.is_empty() {
            if REQUESTSERVER_DEBUG {
                ak::dbgln!("AIA: {url} resolves only to unspecified addresses");
            }
            return None;
        }
        Some((fetch_url, proxy, Some(build_curl_resolve_list(&addresses, &host, port))))
    }

    fn retry_requests_after_aia(&self, request_ids: &[u64]) {
        for request_id in request_ids {
            let request = self.requests.borrow().get(request_id).cloned();
            if let Some(request) = request {
                request.borrow_mut().retry_after_aia();
            }
        }
    }

    /// Nothing will arrive to wake the waiting requests, so release them to retry without the intermediate.
    fn abandon_aia_lookup(&self, url: &str) {
        let waiting = self.pending_aia_lookups.borrow_mut().remove(url);
        if let Some(waiting) = waiting {
            self.retry_requests_after_aia(&waiting);
        }
    }

    fn start_aia_fetch(
        &self,
        server: &Rc<Server>,
        url: String,
        fetch_url: &str,
        proxy: Option<&Proxy>,
        resolve_entry: Option<String>,
    ) {
        let Some(waiting) = self
            .pending_aia_lookups
            .borrow_mut()
            .remove(&url)
            .filter(|waiting| !waiting.is_empty())
        else {
            return;
        };

        let Some(easy) = Easy::new() else {
            return self.retry_requests_after_aia(&waiting);
        };
        let body: Box<RefCell<Vec<u8>>> = Box::default();

        let mut resolve_list = StringList::new();
        for entry in [resolve_entry, server.curl_resolve_entry_for_proxy(proxy)]
            .into_iter()
            .flatten()
        {
            resolve_list.append(entry);
        }

        if easy.set_string(CURLOPT_URL, fetch_url.as_bytes()) != CURLE_OK {
            return self.retry_requests_after_aia(&waiting);
        }
        easy.set_string(CURLOPT_PROTOCOLS_STR, b"http");
        // curl would resolve a redirect's host itself, bypassing our resolver.
        easy.set_long(CURLOPT_FOLLOWLOCATION, 0);
        easy.set_long(CURLOPT_TIMEOUT, AIA_FETCH_TIMEOUT_IN_SECONDS);
        easy.set_offset(CURLOPT_MAXFILESIZE_LARGE, MAX_AIA_RESPONSE_SIZE as curl_off_t);
        easy.set_long(CURLOPT_NOSIGNAL, 1);
        easy.set_string(CURLOPT_PROXY, &proxy.map(Proxy::to_curl_url).unwrap_or_default());
        easy.set_list(CURLOPT_RESOLVE, resolve_list);
        // SAFETY: The callback takes the body, which the fetch keeps where it is for as long as it has the handle.
        unsafe { easy.set_body_callback(on_aia_body_received, (&raw const *body).cast()) };
        if let Some(certificate_path) = &server.options.certificate_path {
            tls::trust_root_certificates_in(&easy, certificate_path);
        }
        // The fetch itself is over plain HTTP, but it can go through an HTTPS proxy.
        let result = tls::configure_tls_without_certificate_verification(&easy);
        if result != CURLE_OK {
            ak::warnln!("RequestServer: AIA fetch failed to configure its TLS handshake: {result}");
        }

        server.register_transfer(easy.as_ptr(), Transfer::AiaFetch(self.this.clone()));
        self.local_connections.without_credentials.add(&easy);
        self.aia_fetches.borrow_mut().insert(
            easy.as_ptr(),
            AiaFetch {
                easy,
                url,
                body,
                request_ids: waiting,
            },
        );
    }

    /// Takes a fetch of an intermediate certificate away from libcurl.
    fn free_aia_fetch(&self, server: &Server, fetch: &AiaFetch) {
        server.unregister_transfer(fetch.easy.as_ptr());
        self.local_connections.without_credentials.remove(&fetch.easy);
    }

    pub fn complete_aia_fetch(&self, server: &Server, easy: *mut CURL, result_code: c_int) {
        let Some(fetch) = self.aia_fetches.borrow_mut().remove(&easy) else {
            return;
        };
        let response_code = fetch.easy.long_info(CURLINFO_RESPONSE_CODE).unwrap_or(0);
        self.free_aia_fetch(server, &fetch);

        let mut added = false;
        if result_code == CURLE_OK && response_code == 200 {
            let collectors: Vec<_> = fetch
                .request_ids
                .iter()
                .filter_map(|request_id| {
                    let request = self.requests.borrow().get(request_id).cloned()?;
                    request.borrow().aia_collector().cloned()
                })
                .collect();
            added = add_fetched_aia_intermediates(&fetch.body.borrow(), &collectors);
        }
        if !added {
            if REQUESTSERVER_DEBUG {
                ak::dbgln!(
                    "AIA: intermediate fetch from {} failed (curl={result_code}, status={response_code})",
                    fetch.url
                );
            }
            mark_aia_url_failed(self.is_private, fetch.url.clone());
        }

        self.retry_requests_after_aia(&fetch.request_ids);
    }

    /// Gives up on the fetches of intermediate certificates, which nothing waits for once the client is gone.
    pub fn cancel_aia_fetches(&self, server: &Server) {
        let fetches = std::mem::take(&mut *self.aia_fetches.borrow_mut());
        for fetch in fetches.values() {
            self.free_aia_fetch(server, fetch);
        }
        self.pending_aia_lookups.borrow_mut().clear();
    }

    pub fn http_multi(
        &self,
        key: Option<&HTTP_NetworkIsolationKey>,
        credentials: HTTP_Cookie_IncludeCredentials,
    ) -> Rc<Multi> {
        let sites = self.bound_top_level_sites.borrow();
        let connections = match key {
            Some(key) => sites.get(&key.top_level_site),
            None if sites.len() == 1 => sites.values().next(),
            None => None,
        };
        let connections = connections
            .and_then(Option::as_deref)
            .unwrap_or(&self.local_connections);
        match credentials {
            HTTP_Cookie_IncludeCredentials::Yes => connections.with_credentials.clone(),
            HTTP_Cookie_IncludeCredentials::No => connections.without_credentials.clone(),
        }
    }

    pub fn only_top_level_site(&self) -> Option<Utf16String> {
        let sites = self.bound_top_level_sites.borrow();
        let mut sites = sites.keys();
        sites.next().filter(|_| sites.next().is_none()).cloned()
    }

    pub fn bind_to_site(
        &self,
        top_level_site: Utf16String,
        connections: Option<Rc<HttpConnections>>,
        frame_site: Option<Utf16String>,
        may_be_without_cross_site_ancestor: bool,
        may_be_same_site: bool,
    ) {
        if let Some(frame_site) = frame_site {
            self.bound_sites
                .borrow_mut()
                .insert((top_level_site.clone(), frame_site));
        }
        if may_be_without_cross_site_ancestor {
            self.top_level_sites_without_cross_site_ancestor
                .borrow_mut()
                .insert(top_level_site.clone());
        }
        if may_be_same_site {
            self.top_level_sites_with_same_site_requests
                .borrow_mut()
                .insert(top_level_site.clone());
        }
        self.bound_top_level_sites
            .borrow_mut()
            .insert(top_level_site, connections);
    }

    // A request without a cross-site ancestor uses the unpartitioned cookies of its top-level site, and a same-site
    // request gets its SameSite=Strict and SameSite=Lax cookies. So a client may not claim either on its own word. The
    // UI process grants them with the binding of a process that hosts, or is about to host, a document under the
    // top-level site that has no cross-site ancestor, or whose site for cookies is the top-level site:
    // - A top-level document, and a subframe whose ancestors are all of the top-level site, have both.
    // - A document of another site, or with an opaque origin, always has a cross-site ancestor, and so has every
    //   document below it. So has its process, unless it hosts another document that has none.
    // - A document of another site has a null site for cookies, and so has every document below it. A document
    //   sandboxed into an opaque origin keeps the site of its URL for this, so a sandboxed frame of the top-level site
    //   can make same-site requests with a cross-site ancestor.
    // - A top-level document with an opaque origin, such as one sandboxed by a CSP header, has no top-level site. Its
    //   requests carry no network isolation key, so they get no cookies at all.
    // - A worker is bound to the sites of its owner's process, grants included.
    // - Navigation requests come from the UI process, which grants its own navigation clients both.
    // A request that its client's bindings do not grant is made as one with a cross-site ancestor, or as a cross-site
    // one that navigates no top-level traversable.
    pub fn restrict_to_the_grants_of_its_bindings(
        &self,
        key: &mut HTTP_NetworkIsolationKey,
        same_site_context: &mut HTTP_Cookie_SameSiteContext,
    ) {
        if self.site_binding == RequestServer_SiteBinding::Unrestricted {
            return;
        }
        if !self
            .top_level_sites_without_cross_site_ancestor
            .borrow()
            .contains(&key.top_level_site)
        {
            key.has_cross_site_ancestor = true;
        }
        if !self
            .top_level_sites_with_same_site_requests
            .borrow()
            .contains(&key.top_level_site)
        {
            same_site_context.status = HTTP_Cookie_SameSiteStatus::CrossSite;
            same_site_context.is_top_level_navigation = false;
        }
    }

    // A bound client may use only the network isolation keys of the documents that the UI process has its process host,
    // so a compromised process cannot reach the cache entries of another site.
    pub fn may_use_network_isolation_key(
        &self,
        key: &HTTP_NetworkIsolationKey,
        process_top_level_site: Option<&Utf16String>,
    ) -> bool {
        if self.site_binding == RequestServer_SiteBinding::Unrestricted {
            return true;
        }

        // A site's RequestServer makes no requests under any other top-level site.
        if process_top_level_site.is_some_and(|site| key.top_level_site != *site) {
            return false;
        }

        match &key.frame_site {
            None => self.bound_top_level_sites.borrow().contains_key(&key.top_level_site),
            Some(frame_site) => self
                .bound_sites
                .borrow()
                .contains(&(key.top_level_site.clone(), frame_site.clone())),
        }
    }
}
