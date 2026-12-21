/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The service itself: the connection to the UI process that controls it, and the connections to the processes that
//! make requests through it.

use core::ffi::{c_int, c_long};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::CString;
use std::net::IpAddr;
use std::rc::{Rc, Weak};
use std::sync::Arc;

use libdns_rust::resolver::{LookupOptions, ServerTransport};
use libhttp_rust::disk_cache::DiskCache;
use libhttp_rust::header::Header;
use libhttp_rust::http::{is_forbidden_method, is_header_name, is_header_value, is_method};
use libhttp_rust::port::is_bad_port;
use libhttp_rust::proxy::{Proxy, ProxyConfiguration, ProxyType};
use libipc_rust::transport::{ReceivedMessage, Transport};
use libipc_rust::wire::{ByteString, DecodeError, EndpointMessage, Utf16String};
use libipc_rust::{Attachment, MAX_MESSAGE_ATTACHMENT_COUNT};
use liburl_rust::{BasicParseOptions, Url};
use libwebcommon_rust::web_extensions::match_pattern::MatchPatternSet;
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};
use tokio::sync::oneshot;

use crate::aia::clear_aia_state;
use crate::alternative_services::AlternativeServiceCache;
use crate::certificate_exceptions::add_certificate_exception;
use crate::client::{Client, PendingWebSocket, post};
use crate::curl::Multi;
use crate::curl_sys::CURL;
use crate::debug::{REQUESTSERVER_DEBUG, REQUESTSERVER_WIRE_DEBUG};
use crate::dns::{self, DnsSettings, Resolver};
use crate::ipc_types::{
    HTTP_Cookie_IncludeCredentials, HTTP_Cookie_PartitionContext, HTTP_Cookie_SameSiteContext,
    HTTP_Cookie_SameSiteStatus, HTTP_Header, HTTP_NetworkIsolationKey, HTTP_Proxy, HTTP_ProxyType, IPC_TransportHandle,
    RequestServer_IsPrivate, RequestServer_RequestType, RequestServer_SiteBinding, Requests_CacheAccessBucket,
    Requests_CacheSizes, Requests_ExportedRequest, Requests_NetworkError, Requests_RequestTimingInfo, URL_URL,
    request_client, request_server, request_server_control, request_server_control_client,
};
use crate::network_usage::NetworkUsageMonitor;
use crate::request::{
    FetchParameters, Request, RequestRef, SuppliedCredentials, TransferLeaseKey, WebRequestDecision, WebRequestHints,
    WebRequestInterception, build_curl_resolve_list,
};
use crate::resource_substitution::ResourceSubstitutionMap;
use crate::response_body_filter::{FilterFailure, OriginalBodyCopyBudget};
use crate::stats_log::{self, StatsLog};
use crate::websocket::{CookieContext, WebSocket};
use crate::websocket_web_request::{WebSocketWebRequest, WebSocketWebRequestStep};
use crate::wire_log::EventLoopWatch;
use libwebsocket_rust::{CloseStatusCode, Error as WebSocketError, Message as WebSocketMessage, ReadyState};

/// How long after the size of the disk cache changes the UI process is told of it.
const DISK_CACHE_SIZE_REPORT_DELAY: std::time::Duration = std::time::Duration::from_secs(2);

/// How often the UI process is told how many bytes went over the network, while it monitors performance.
const NETWORK_USAGE_REPORT_INTERVAL: std::time::Duration = std::time::Duration::from_millis(500);

const IDLE_MEMORY_COLLECTION_DELAY: std::time::Duration = std::time::Duration::from_secs(1);

const MAX_WEBSOCKETS_PER_CLIENT: usize = 256;
const MAX_WEBSOCKETS: usize = 1024;
const MAXIMUM_CONNECTIONS_PER_HOST: c_long = 6;

pub struct Options {
    /// Where statistics about the process are logged, if anywhere.
    pub stats_log: Option<StatsLog>,
    /// Where responses are stored for later, if anywhere.
    pub disk_cache: Option<DiskCache>,
    /// A file of certificates to trust in place of the system's.
    pub certificate_path: Option<CString>,
    /// Whether names under the "test" top-level domain are this machine.
    pub is_test_mode: bool,
    /// The local files that stand in for the responses of some URLs.
    pub resource_substitutions: Option<ResourceSubstitutionMap>,
    /// Whether libcurl wakes every transfer that waits for a connection once one can take more of them.
    pub curl_wakes_all_pending_transfers: bool,
    /// How long a request waits for a cache entry that another request has open and makes no progress with.
    pub wait_for_cache_timeout: std::time::Duration,
    /// How long a request waits for a cache entry that another request has open, however much progress that one makes.
    pub maximum_wait_for_cache: std::time::Duration,
    /// How long a background revalidation may go without receiving anything, in whole seconds.
    pub revalidation_stall_timeout: std::time::Duration,
    /// Guesses the MIME type of a file from its name.
    pub guess_mime_type: Box<dyn Fn(&str) -> String>,
    /// How much of the original bodies the response body filters of the process keep, shared by them.
    pub response_body_filter_budget: OriginalBodyCopyBudget,
}

impl Options {
    pub fn guess_mime_type_based_on_filename(&self, path: &str) -> String {
        (self.guess_mime_type)(path)
    }
}

/// A batch of messages that arrived on one transport. Batches are queued in arrival order across all transports.
struct Arrival {
    /// The client whose transport it is, or none for that of the UI process.
    client_id: Option<i32>,
    message_count: usize,
    /// Whether nothing comes after these messages.
    is_over: bool,
}

/// Queues an `Arrival` for the service thread whenever messages arrive on a transport.
// NB: Handing a request from one client to another takes messages on three transports, and they have to be handled in
//     the order they were sent: the request must be adopted before its previous owner releases it.
fn listen_for_arrivals(transport: &Transport, arrivals: UnboundedSender<Arrival>, client_id: Option<i32>) {
    transport.set_arrival_listener(Box::new(move |message_count, is_over| {
        let _ = arrivals.send(Arrival {
            client_id,
            message_count,
            is_over,
        });
    }));
}

/// Messages that were taken off a transport ahead of the arrivals that announce them.
#[derive(Default)]
struct TakenMessages(VecDeque<ReceivedMessage>);

impl TakenMessages {
    /// Returns the next message of the transport.
    fn next(&mut self, transport: &Transport) -> Option<ReceivedMessage> {
        if self.0.is_empty() {
            self.0.extend(transport.take_incoming().0);
        }
        self.0.pop_front()
    }
}

/// Decodes a message on the service thread. Closes the transport if the message is malformed.
// NB: Decoding here keeps the decoded message's allocations on the thread that frees them. The allocator only returns
//     a thread's memory to the system when that thread asks it to, and the thread that receives messages never does.
fn decode_message<Message>(
    transport: &Transport,
    message: ReceivedMessage,
    decode: fn(&[u8], Vec<Attachment>) -> Result<Message, DecodeError>,
) -> Option<Message> {
    let (bytes, attachments) = message.into_parts();
    match decode(bytes.as_ref(), attachments) {
        Ok(message) => Some(message),
        Err(error) => {
            ak::warnln!("RequestServer: Closing a connection that sent a malformed message: {error:?}");
            transport.close();
            None
        }
    }
}

/// Keeps a request around after it finishes, so that another client can adopt it.
struct TransferLease {
    /// The client that has the request now, and what it calls the request.
    owner: Rc<Client>,
    request_id: u64,
    /// The client that the UI process lets adopt the request, if it has named one.
    adopter_client_id: Option<i32>,
}

/// The owner of an easy handle that libcurl is working on.
pub enum Transfer {
    Request(Weak<RefCell<Request>>),
    /// A fetch of an intermediate certificate that the client makes for its requests.
    AiaFetch(Weak<Client>),
    WebSocket(Weak<WebSocket>),
}

/// What waits for a decision of the webRequest listeners of extensions.
enum WebRequestAwaitingDecision {
    Request { client_id: i32, request_id: u64 },
    WebSocket { client_id: i32, websocket_id: u64 },
}

pub struct HttpConnections {
    pub with_credentials: Rc<Multi>,
    pub without_credentials: Rc<Multi>,
}

pub struct Server {
    control: Arc<Transport>,
    is_control_open: Cell<bool>,
    arrivals: UnboundedSender<Arrival>,
    pub options: Options,
    this: Weak<Server>,

    /// The top-level site that the process serves, if it serves only one.
    process_top_level_site: RefCell<Option<Utf16String>>,
    site_connections: RefCell<HashMap<(Utf16String, bool), Weak<HttpConnections>>>,
    disk_cache_size_report_timer: RefCell<Option<tokio::task::JoinHandle<()>>>,
    pub network_usage: NetworkUsageMonitor,
    performance_timer: RefCell<Option<tokio::task::JoinHandle<()>>>,
    idle_memory_collection_timer: RefCell<Option<tokio::task::JoinHandle<()>>>,

    clients: RefCell<HashMap<i32, Rc<Client>>>,
    transfer_leases: RefCell<HashMap<TransferLeaseKey, TransferLease>>,

    /// What libcurl is working on, by easy handle.
    transfers: RefCell<HashMap<*mut CURL, Transfer>>,
    /// Logs stalls between the events that the service handles.
    pub event_loop_watch: Rc<EventLoopWatch>,

    next_cookie_request_id: Cell<u64>,
    web_request_interception: Cell<WebRequestInterception>,
    /// The URLs of the requests whose body goes along with the start of the request, if any.
    request_body_urls: RefCell<Option<MatchPatternSet>>,
    next_web_request_id: Cell<u64>,
    /// The requests and WebSockets that wait for what the webRequest listeners of extensions decide, by the ID that the
    /// UI process answers with.
    web_requests_awaiting_decision: RefCell<HashMap<u64, WebRequestAwaitingDecision>>,
    /// The filters that the UI process asked for, by the ID of the decision that they come with.
    pending_response_body_filters: RefCell<HashMap<u64, u64>>,
    /// The requests whose response bodies the UI process filters, by filter ID.
    response_body_filters: RefCell<HashMap<u64, Weak<RefCell<Request>>>>,
    next_response_storage_request_id: Cell<u64>,

    pub proxy_configuration: RefCell<ProxyConfiguration>,
    /// The CURLOPT_RESOLVE entry of each proxy that is given by name, keyed by host and port.
    proxy_resolve_entries: RefCell<HashMap<String, String>>,
    /// Resolves the names of proxies with the system resolver.
    system_resolver: RefCell<Option<Rc<Resolver>>>,

    pub alternative_services: RefCell<AlternativeServiceCache>,
    private_client_count: Cell<usize>,

    dns_settings: RefCell<DnsSettings>,
    /// The resolvers that clients share. Private clients have their own, so that what they looked up is forgotten once
    /// the last of them is gone.
    default_resolver: RefCell<Weak<Resolver>>,
    private_resolver: RefCell<Weak<Resolver>>,

    /// The names that the UI process is resolving for the service.
    system_resolutions: RefCell<HashMap<u64, oneshot::Sender<Option<SystemResolution>>>>,
    /// Lookups that were canceled, whose answers will still arrive.
    cancelled_system_resolutions: RefCell<HashSet<u64>>,
    next_system_resolution_id: Cell<u64>,
}

fn proxy_is_given_by_name(proxy: &Proxy) -> bool {
    // A name never contains a colon, so a host with one is an IPv6 address, even with a zone, e.g. fe80::1%eth0.
    !proxy.host.contains(&b':')
        && std::str::from_utf8(&proxy.host)
            .ok()
            .and_then(|host| host.parse::<std::net::Ipv4Addr>().ok())
            .is_none()
}

fn proxy_key(proxy: &Proxy) -> String {
    format!("{}:{}", String::from_utf8_lossy(&proxy.host), proxy.port)
}

fn parse_url(url: &URL_URL) -> Option<Url> {
    liburl_rust::basic_parse(std::str::from_utf8(&url.serialized.0).ok()?, BasicParseOptions::new())
}

// The Hub process disconnects a peer that sends it a URL that does not parse.
fn is_http_url(url: &URL_URL) -> bool {
    parse_url(url).is_some_and(|url| matches!(url.scheme(), "http" | "https"))
}

fn is_fetchable_url(url: &Url) -> bool {
    if !matches!(url.scheme(), "http" | "https") {
        return false;
    }

    // https://fetch.spec.whatwg.org/#block-bad-port
    // 2. If url’s scheme is an HTTP(S) scheme and url’s port is a bad port, then return blocked.
    !url.port().is_some_and(is_bad_port)
}

// Headers go verbatim on the wire; newlines would allow request injection.
fn are_valid_headers(headers: &[HTTP_Header]) -> bool {
    headers
        .iter()
        .all(|header| is_header_name(&header.name.0) && is_header_value(&header.value.0))
}

fn cookie_partition_context(key: Option<&HTTP_NetworkIsolationKey>) -> Option<HTTP_Cookie_PartitionContext> {
    key.map(|key| HTTP_Cookie_PartitionContext {
        top_level_site: key.top_level_site.clone(),
        has_cross_site_ancestor: key.has_cross_site_ancestor,
    })
}

fn failed_request(request_id: u64, network_error: Requests_NetworkError) -> request_client::messages::RequestFinished {
    request_client::messages::RequestFinished {
        request_id,
        total_size: 0,
        timing_info: Requests_RequestTimingInfo::default(),
        network_error: Some(network_error),
    }
}

impl Server {
    pub fn has_control_connection(&self) -> bool {
        self.is_control_open.get()
    }

    /// Sends a message to the UI process. Returns false if the UI process is gone.
    pub fn post_to_control(&self, message: impl EndpointMessage) -> bool {
        if !self.is_control_open.get() {
            return false;
        }
        post(&self.control, message);
        true
    }

    /// Whether this process stores what it learns from responses to requests of a top-level site. A response for
    /// another site is only passing through on its way to the RequestServer of that site.
    pub fn process_keeps_responses_under(&self, top_level_site: &Utf16String) -> bool {
        self.process_top_level_site
            .borrow()
            .as_ref()
            .is_none_or(|site| site == top_level_site)
    }

    /// Returns freed memory to the system once no client has run out of requests for a while.
    // NB: All clients share one heap and requests tend to complete in bursts, so this is debounced instead of running
    //     every time a client runs out of requests.
    pub fn schedule_idle_memory_collection(&self) {
        let timer = tokio::task::spawn_local(async {
            tokio::time::sleep(IDLE_MEMORY_COLLECTION_DELAY).await;
            ak::release_unused_allocator_memory();
        });
        if let Some(previous_timer) = self.idle_memory_collection_timer.borrow_mut().replace(timer) {
            previous_timer.abort();
        }
    }

    fn sample_network_usage_of_active_requests(&self) {
        let clients: Vec<_> = self.clients.borrow().values().cloned().collect();
        for client in clients {
            let requests: Vec<_> = client.requests.borrow().values().cloned().collect();
            for request in requests {
                request.borrow_mut().sample_network_usage();
            }
        }
    }

    fn set_performance_monitor_enabled(&self, is_enabled: bool) {
        self.network_usage.set_enabled(is_enabled);

        if !is_enabled {
            if let Some(timer) = self.performance_timer.borrow_mut().take() {
                timer.abort();
            }
            return;
        }
        if self.performance_timer.borrow().is_some() {
            return;
        }

        // NB: Establish baselines for requests already in flight before enabling the monitor.
        self.sample_network_usage_of_active_requests();

        let this = self.this.clone();
        let timer = tokio::task::spawn_local(async move {
            let mut last_push = tokio::time::Instant::now();
            let mut interval =
                tokio::time::interval_at(last_push + NETWORK_USAGE_REPORT_INTERVAL, NETWORK_USAGE_REPORT_INTERVAL);
            // NB: A late report delays the ones after it, instead of having them fire back to back to catch up.
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                // NB: A tick returns the time it was due, which can be well before it runs. The UI process computes
                //     rates from the reported interval, so that is measured here.
                interval.tick().await;
                let now = tokio::time::Instant::now();
                let Some(this) = this.upgrade() else {
                    return;
                };
                this.sample_network_usage_of_active_requests();
                this.post_to_control(request_server_control_client::messages::NetworkUsage {
                    usage: this.network_usage.take(),
                    interval_microseconds: u64::try_from((now - last_push).as_micros()).unwrap_or(u64::MAX),
                });
                last_push = now;
            }
        });
        *self.performance_timer.borrow_mut() = Some(timer);
    }

    /// Tells the UI process how large the disk cache is, a while after its size changes.
    fn report_disk_cache_size_later(&self) {
        if self.disk_cache_size_report_timer.borrow().is_some() {
            return;
        }
        let this = self.this.clone();
        let timer = tokio::task::spawn_local(async move {
            tokio::time::sleep(DISK_CACHE_SIZE_REPORT_DELAY).await;
            let Some(this) = this.upgrade() else {
                return;
            };
            drop(this.disk_cache_size_report_timer.borrow_mut().take());
            if let Some(disk_cache) = &this.options.disk_cache {
                this.post_to_control(request_server_control_client::messages::DiskCacheSizeChanged {
                    size: disk_cache.estimated_size(),
                });
            }
        });
        *self.disk_cache_size_report_timer.borrow_mut() = Some(timer);
    }

    pub fn web_request_interception(&self) -> WebRequestInterception {
        self.web_request_interception.get()
    }

    /// Whether the body of a request for the URL goes along with the start of the request.
    pub fn wants_request_body_of(&self, url: &Url) -> bool {
        self.request_body_urls
            .borrow()
            .as_ref()
            .is_some_and(|patterns| patterns.matches(url))
    }

    /// The IDs start at 1, as 0 names no decision.
    pub fn allocate_web_request_id(&self) -> u64 {
        let id = self.next_web_request_id.get() + 1;
        self.next_web_request_id.set(id);
        id
    }

    pub fn wait_for_web_request_decision(&self, web_request_id: u64, client_id: i32, request_id: u64) {
        self.web_requests_awaiting_decision.borrow_mut().insert(
            web_request_id,
            WebRequestAwaitingDecision::Request { client_id, request_id },
        );
    }

    pub fn wait_for_websocket_web_request_decision(&self, web_request_id: u64, client_id: i32, websocket_id: u64) {
        self.web_requests_awaiting_decision.borrow_mut().insert(
            web_request_id,
            WebRequestAwaitingDecision::WebSocket {
                client_id,
                websocket_id,
            },
        );
    }

    pub fn allocate_cookie_request_id(&self) -> u64 {
        self.next_cookie_request_id
            .replace(self.next_cookie_request_id.get() + 1)
    }

    pub fn allocate_response_storage_request_id(&self) -> u64 {
        self.next_response_storage_request_id
            .replace(self.next_response_storage_request_id.get() + 1)
    }

    pub fn register_transfer(&self, easy: *mut CURL, transfer: Transfer) {
        self.transfers.borrow_mut().insert(easy, transfer);
    }

    pub fn unregister_transfer(&self, easy: *mut CURL) {
        self.transfers.borrow_mut().remove(&easy);
    }

    /// Tells whatever the easy handles belong to that libcurl is done with them.
    fn transfers_done(&self, done: &[(*mut CURL, c_int)]) {
        let mut completions_drained = 0_u64;
        for &(easy, result) in done {
            if self.transfer_done(easy, result) {
                completions_drained += 1;
            }
        }

        if REQUESTSERVER_WIRE_DEBUG && completions_drained > 1 {
            ak::dbgln!("RequestServer wire-batch: drained {completions_drained} completions in one curl multi tick");
        }
    }

    /// Tells whatever an easy handle belongs to that libcurl is done with it. Returns whether that is a request.
    fn transfer_done(&self, easy: *mut CURL, result: c_int) -> bool {
        enum Owner {
            Request(RequestRef),
            AiaFetch(Rc<Client>),
            WebSocket(Rc<WebSocket>),
        }

        let owner = match self.transfers.borrow().get(&easy) {
            Some(Transfer::Request(request)) => request.upgrade().map(Owner::Request),
            Some(Transfer::AiaFetch(client)) => client.upgrade().map(Owner::AiaFetch),
            Some(Transfer::WebSocket(websocket)) => websocket.upgrade().map(Owner::WebSocket),
            None => None,
        };
        match owner {
            Some(Owner::Request(request)) => {
                request.borrow_mut().notify_fetch_complete(result);
                return true;
            }
            Some(Owner::AiaFetch(client)) => client.complete_aia_fetch(self, easy, result),
            Some(Owner::WebSocket(websocket)) => websocket.connect_finished(result),
            None => {}
        }
        false
    }

    pub fn register_response_body_filter(&self, filter_id: u64, request: Weak<RefCell<Request>>) {
        self.response_body_filters.borrow_mut().insert(filter_id, request);
    }

    pub fn unregister_response_body_filter(&self, filter_id: u64) {
        self.response_body_filters.borrow_mut().remove(&filter_id);
    }

    pub fn post_response_body_filter_failed(&self, filter_id: u64, reason: FilterFailure) {
        self.post_to_control(request_server_control_client::messages::ResponseBodyFilterFailed {
            filter_id,
            reason: reason as u8,
        });
    }

    fn response_body_filter_request(&self, filter_id: u64) -> Option<RequestRef> {
        self.response_body_filters
            .borrow()
            .get(&filter_id)
            .and_then(Weak::upgrade)
    }

    /// The UI process is gone, so the rest of each filtered body goes to its client unchanged.
    fn disconnect_response_body_filters(&self) {
        self.pending_response_body_filters.borrow_mut().clear();
        let requests: Vec<_> = self.response_body_filters.borrow().values().cloned().collect();
        for request in requests.iter().filter_map(Weak::upgrade) {
            request.borrow_mut().disconnect_response_body_filter();
        }
    }

    fn control_did_misbehave(&self, message: &str) {
        ak::warnln!("RequestServer: The UI process misbehaved ({message}), disconnecting.");
        self.control.close();
    }

    fn make_multi(&self, maximum_connections_per_host: c_long) -> Option<Rc<Multi>> {
        let multi = Multi::new(maximum_connections_per_host, Some(self.event_loop_watch.clone()))?;
        let weak_server = self.this.clone();
        multi.set_on_done(move |done| {
            if let Some(server) = weak_server.upgrade() {
                server.transfers_done(done);
            }
        });
        Some(multi)
    }

    fn make_http_connections(&self) -> Option<HttpConnections> {
        Some(HttpConnections {
            with_credentials: self.make_multi(MAXIMUM_CONNECTIONS_PER_HOST)?,
            without_credentials: self.make_multi(MAXIMUM_CONNECTIONS_PER_HOST)?,
        })
    }

    fn connections_for_site(&self, site: &Utf16String, is_private: bool) -> Option<Rc<HttpConnections>> {
        let mut pools = self.site_connections.borrow_mut();
        let key = (site.clone(), is_private);
        if let Some(connections) = pools.get(&key).and_then(Weak::upgrade) {
            return Some(connections);
        }
        let connections = Rc::new(self.make_http_connections()?);
        pools.insert(key, Rc::downgrade(&connections));
        Some(connections)
    }

    pub fn forget_site_connections(&self, site: Utf16String, is_private: bool) {
        self.site_connections.borrow_mut().remove(&(site, is_private));
    }

    fn handle_control_message(self: &Rc<Self>, message: request_server_control::Message) {
        use request_server_control::Message;
        use request_server_control::messages::{
            BindClientToSiteResponse, ConnectNewClientResponse, TrustCertificateResponse,
        };

        match message {
            Message::SetTopLevelSite(message) => {
                // The site decides which requests and cache entries the process's clients may use, so it can't change
                // once set, or arrive after a client that would have run without it.
                if self.process_top_level_site.borrow().is_some() || !self.clients.borrow().is_empty() {
                    self.control_did_misbehave(
                        "set_top_level_site: the site must be set once, before any client connects",
                    );
                    return;
                }
                *self.process_top_level_site.borrow_mut() = Some(message.top_level_site);
            }
            Message::ConnectNewClient(new_client) => {
                let (transport, handle) = match Transport::create_paired() {
                    Ok(pair) => pair,
                    Err(error) => {
                        ak::warnln!("RequestServer: Failed to create client socket: {error}");
                        // NB: The UI process is blocked on the response and there is no handle to send, so close the
                        //     connection to unblock it.
                        self.control.close();
                        return;
                    }
                };
                // NB: Every WebSocket needs a connection of its own, so their multi handle has no per-host limit.
                let (Some(connections), Some(websocket_multi)) = (self.make_http_connections(), self.make_multi(0))
                else {
                    ak::warnln!("RequestServer: Failed to create the multi handles of a client");
                    // NB: As above, close the connection to unblock the UI process.
                    self.control.close();
                    return;
                };
                let client_id = self.allocate_client_id();

                let is_private = new_client.is_private == RequestServer_IsPrivate::Yes;
                if is_private {
                    self.private_client_count.set(self.private_client_count.get() + 1);
                }
                let client = Client::new(
                    client_id,
                    transport,
                    new_client.site_binding,
                    is_private,
                    connections,
                    websocket_multi,
                    self.resolver_for(is_private),
                    self.this.clone(),
                );
                listen_for_arrivals(&client.transport, self.arrivals.clone(), Some(client_id));
                self.clients.borrow_mut().insert(client_id, client);

                self.post_to_control(ConnectNewClientResponse {
                    handle: IPC_TransportHandle(handle),
                    client_id,
                });
            }
<<<<<<< HEAD
            Message::BindClientToSite(binding) => {
                // A client that has disconnected meanwhile needs no binding.
                if let Some(client) = self.clients.borrow().get(&binding.client_id)
                    && client.site_binding == RequestServer_SiteBinding::Bound
                    && self.process_keeps_responses_under(&binding.top_level_site)
=======
        }
        Ok(())
    }

    fn retrieved_http_cookie(&mut self, retrieved: control::RetrievedHttpCookie) -> Result<(), Misbehavior> {
        self.event_loop_watch.note_event_tick("ipc-retrieved-cookie");
        let Some(client) = self.clients.borrow().get(&retrieved.client_id).cloned() else {
            return Ok(());
        };
        let requests = match retrieved.request_type {
            RequestServer_RequestType::Fetch | RequestServer_RequestType::Imported => &client.requests,
            RequestServer_RequestType::BackgroundRevalidation => &client.revalidation_requests,
            RequestServer_RequestType::WebSocket => {
                if !client.websocket_retrieved_http_cookie(
                    self,
                    retrieved.request_id,
                    retrieved.cookie_request_id,
                    retrieved.cookie.as_bytes(),
                ) {
                    return Err(Misbehavior("Duplicate or unexpected HTTP cookie response"));
                }
                return Ok(());
            }
            RequestServer_RequestType::Connect => {
                return Err(Misbehavior("HTTP cookie response has an invalid request type"));
            }
        };
        let request = requests.borrow().get(&retrieved.request_id).cloned();
        if let Some(request) = request
            && !request.borrow_mut().notify_retrieved_http_cookie(
                retrieved.cookie_request_id,
                retrieved.cookie.as_bytes(),
                retrieved
                    .authorization
                    .as_ref()
                    .map(|authorization| authorization.0.as_slice())
                    .zip(retrieved.authentication_entry_id),
            )
        {
            return Err(Misbehavior("Duplicate or unexpected HTTP cookie response"));
        }
        Ok(())
    }

    fn stored_response_cookies_and_hsts_policy(
        &mut self,
        stored: control::StoredResponseCookiesAndHstsPolicy,
    ) -> Result<(), Misbehavior> {
        let Some(client) = self.clients.borrow().get(&stored.client_id).cloned() else {
            return Ok(());
        };
        // Request IDs can collide with background revalidations; the storage request ID disambiguates
        // acknowledgements.
        for requests in [&client.requests, &client.revalidation_requests] {
            let request = requests.borrow().get(&stored.request_id).cloned();
            if let Some(request) = request
                && !request
                    .borrow_mut()
                    .notify_stored_response_cookies_and_hsts_policy(stored.store_request_id)
            {
                return Err(Misbehavior(
                    "Duplicate or unexpected response cookie storage acknowledgement",
                ));
            }
        }
        let websocket = client.websockets.borrow().get(&stored.request_id).cloned();
        if let Some(websocket) = websocket {
            websocket.notify_stored_cookies(stored.store_request_id);
        }
        Ok(())
    }

    fn set_proxy_configuration(&mut self, message: control::SetProxyConfiguration) -> Result<(), Misbehavior> {
        let to_proxy = |proxy: HTTP_Proxy| Proxy {
            kind: match proxy.kind {
                HTTP_ProxyType::HTTP => ProxyType::Http,
                HTTP_ProxyType::HTTPS => ProxyType::Https,
                HTTP_ProxyType::SOCKS4 => ProxyType::Socks4,
                HTTP_ProxyType::SOCKS4A => ProxyType::Socks4a,
                HTTP_ProxyType::SOCKS5 => ProxyType::Socks5,
                HTTP_ProxyType::SOCKS5Hostname => ProxyType::Socks5Hostname,
            },
            host: proxy.host.0,
            port: proxy.port,
            userinfo: proxy.userinfo.0,
        };
        let configuration = message.proxy_configuration;
        *self.proxy_configuration.borrow_mut() = ProxyConfiguration {
            http_proxy: configuration.http_proxy.map(to_proxy),
            https_proxy: configuration.https_proxy.map(to_proxy),
            no_proxy: configuration.no_proxy.into_iter().map(|entry| entry.0).collect(),
        };
        Ok(())
    }

    fn set_dns_server(&mut self, server: control::SetDnsServer) -> Result<(), Misbehavior> {
        let mut settings = self.dns_settings.borrow().clone();
        settings.server_hostname = Some(String::from_utf8_lossy(&server.host_or_address.0).into_owned());
        settings.port = server.port;
        settings.transport = if server.use_tls {
            ServerTransport::Tls
        } else {
            ServerTransport::Udp
        };
        settings.https_path = String::new();
        settings.validate_dnssec_locally = server.validate_dnssec_locally;
        if settings == *self.dns_settings.borrow() {
            return Ok(());
        }
        *self.dns_settings.borrow_mut() = settings;
        self.reset_resolvers();
        Ok(())
    }

    fn set_dns_over_https_server(&mut self, server: control::SetDnsOverHttpsServer) -> Result<(), Misbehavior> {
        let mut settings = self.dns_settings.borrow().clone();
        settings.server_hostname = Some(String::from_utf8_lossy(&server.host_or_address.0).into_owned());
        settings.port = server.port;
        settings.transport = ServerTransport::Https;
        settings.https_path = String::from_utf8_lossy(&server.path.0).into_owned();
        settings.validate_dnssec_locally = server.validate_dnssec_locally;
        if settings == *self.dns_settings.borrow() {
            return Ok(());
        }
        *self.dns_settings.borrow_mut() = settings;
        self.reset_resolvers();
        Ok(())
    }

    fn set_dns_exceptions(&mut self, message: control::SetDnsExceptions) -> Result<(), Misbehavior> {
        let domains: Vec<String> = message
            .domains
            .iter()
            .map(|domain| String::from_utf8_lossy(&domain.0).into_owned())
            .collect();
        if domains == self.dns_settings.borrow().system_resolver_domains {
            return Ok(());
        }
        self.dns_settings.borrow_mut().system_resolver_domains = domains;
        self.reset_resolvers();
        Ok(())
    }

    fn detect_dns_server(&mut self, message: control::DetectDnsServer) -> Result<(), Misbehavior> {
        let detection_id = message.detection_id;
        let host = String::from_utf8_lossy(&message.host.0).into_owned();
        let port = message.port;
        // Preserve local name overrides during detection.
        let loopback_domains = self.dns_settings.borrow().loopback_domains.clone();
        let this = self.this.clone();
        tokio::task::spawn_local(async move {
            let Some(this) = this.upgrade() else {
                return;
            };
            let server = dns::detect_server(&this, &host, port, &loopback_domains).await;
            this.post_to_control(request_server_control_client::messages::DetectedDnsServer {
                detection_id,
                server: ByteString(server.unwrap_or_default().into_bytes()),
            });
        });
        Ok(())
    }

    fn set_use_system_dns(&mut self, _: control::SetUseSystemDns) -> Result<(), Misbehavior> {
        self.dns_settings.borrow_mut().server_hostname = None;
        self.reset_resolvers();
        Ok(())
    }

    fn resolved_host_with_system_resolver(
        &mut self,
        resolved: control::ResolvedHostWithSystemResolver,
    ) -> Result<(), Misbehavior> {
        let Some(resolution) = self.system_resolutions.borrow_mut().remove(&resolved.resolution_id) else {
            // The answer to a canceled lookup still arrives, and is dropped.
            if !self
                .cancelled_system_resolutions
                .borrow_mut()
                .remove(&resolved.resolution_id)
            {
                return Err(Misbehavior("Unexpected system resolver answer"));
            }
            return Ok(());
        };
        let addresses = resolved.addresses.map(|addresses| {
            addresses
                .into_iter()
                .filter_map(|address| {
                    let address = String::from_utf8_lossy(&address.0).into_owned();
                    let parsed_address = address.parse::<IpAddr>().ok();
                    if parsed_address.is_none() {
                        ak::warnln!(
                            "RequestServer: Ignoring an address the system resolver returned that does not parse: {address}"
                        );
                    }
                    parsed_address
                })
                .collect()
        });
        // NB: A host name is at most 253 characters long.
        let canonical_name = resolved
            .canonical_name
            .and_then(|name| String::from_utf8(name.0).ok())
            .filter(|name| !name.is_empty() && name.len() <= 253);
        // NB: The receiver is gone if the resolver was dropped in the meantime.
        let _ = resolution.send(addresses.map(|addresses| (addresses, canonical_name)));
        Ok(())
    }

    fn prompted_for_credentials(&mut self, prompted: control::PromptedForCredentials) -> Result<(), Misbehavior> {
        let Some(client) = self.clients.borrow().get(&prompted.client_id).cloned() else {
            return Ok(());
        };
        // The client may have closed the prompt before the Hub process heard so.
        if client
            .pending_prompts_for_credentials
            .borrow_mut()
            .remove(&prompted.prompt_id)
        {
            client.post(request_client::messages::PromptedForCredentials {
                prompt_id: prompted.prompt_id,
                entry_id: prompted.entry_id,
            });
        }
        Ok(())
    }

    fn looked_up_authentication_entry(
        &mut self,
        looked_up: control::LookedUpAuthenticationEntry,
    ) -> Result<(), Misbehavior> {
        let Some(client) = self.clients.borrow().get(&looked_up.client_id).cloned() else {
            return Ok(());
        };
        if !client
            .pending_authentication_entry_lookups
            .borrow_mut()
            .remove(&looked_up.lookup_id)
        {
            return Err(Misbehavior(
                "Duplicate or unexpected authentication entry lookup response",
            ));
        }
        client.post(request_client::messages::LookedUpAuthenticationEntry {
            lookup_id: looked_up.lookup_id,
            entry_id: looked_up.entry_id,
        });
        Ok(())
    }

    fn looked_up_known_hsts_host(&mut self, looked_up: control::LookedUpKnownHstsHost) -> Result<(), Misbehavior> {
        let Some(client) = self.clients.borrow().get(&looked_up.client_id).cloned() else {
            return Ok(());
        };
        if !client
            .pending_known_hsts_host_lookups
            .borrow_mut()
            .remove(&looked_up.lookup_id)
        {
            return Err(Misbehavior("Duplicate or unexpected HSTS lookup response"));
        }
        client.post(request_client::messages::LookedUpKnownHstsHost {
            lookup_id: looked_up.lookup_id,
            is_known: looked_up.is_known,
        });
        Ok(())
    }

    fn remove_cache_entries_accessed_since(
        &mut self,
        message: control::RemoveCacheEntriesAccessedSince,
    ) -> Result<(), Misbehavior> {
        if let Some(disk_cache) = &self.options.disk_cache {
            disk_cache.remove_entries_accessed_since(message.since);
        }
        self.alternative_services
            .borrow_mut()
            .remove_entries_received_since(message.since);
        self.post_to_control(request_server_control_client::messages::RemovedCacheEntries {
            clear_cache_request_id: message.clear_cache_request_id,
        });
        Ok(())
    }

    fn set_web_request_interception(&mut self, message: control::SetWebRequestInterception) -> Result<(), Misbehavior> {
        self.web_request_interception.set(WebRequestInterception {
            before_request: message.before_request,
            before_send_headers: message.before_send_headers,
            headers_received: message.headers_received,
            finished: message.finished,
        });
        // NB: A list that does not parse matches nothing, so that no body is copied that nothing asked for.
        let patterns: Vec<&str> = message
            .request_body_url_patterns
            .iter()
            .filter_map(|pattern| pattern.as_str().ok())
            .collect();
        *self.request_body_urls.borrow_mut() = (!patterns.is_empty())
            .then(|| MatchPatternSet::parse(patterns).ok())
            .flatten();
        Ok(())
    }

    fn filter_response_body(&mut self, message: control::FilterResponseBody) -> Result<(), Misbehavior> {
        let is_in_use = self.response_body_filters.borrow().contains_key(&message.filter_id)
            || self
                .pending_response_body_filters
                .borrow()
                .values()
                .any(|filter_id| *filter_id == message.filter_id);
        if is_in_use
            || !self
                .web_requests_awaiting_decision
                .borrow()
                .contains_key(&message.web_request_id)
            || self
                .pending_response_body_filters
                .borrow()
                .contains_key(&message.web_request_id)
        {
            return Err(Misbehavior("Unexpected response body filter"));
        }
        self.pending_response_body_filters
            .borrow_mut()
            .insert(message.web_request_id, message.filter_id);
        Ok(())
    }

    // Messages for a filter that already ended are dropped, as the UI process may not have learned of its end yet.
    fn write_filtered_response_body(&mut self, message: control::WriteFilteredResponseBody) -> Result<(), Misbehavior> {
        if let Some(request) = self.response_body_filter_request(message.filter_id) {
            request.borrow_mut().write_filtered_response_body(&message.data);
        }
        Ok(())
    }

    fn acknowledge_response_body_filter_data(
        &mut self,
        message: control::AcknowledgeResponseBodyFilterData,
    ) -> Result<(), Misbehavior> {
        if let Some(request) = self.response_body_filter_request(message.filter_id)
            && !request
                .borrow_mut()
                .acknowledge_response_body_filter_data(message.byte_count as usize)
        {
            return Err(Misbehavior("Unexpected response body filter acknowledgement"));
        }
        Ok(())
    }

    fn close_response_body_filter(&mut self, message: control::CloseResponseBodyFilter) -> Result<(), Misbehavior> {
        if let Some(request) = self.response_body_filter_request(message.filter_id) {
            request.borrow_mut().close_response_body_filter();
        }
        Ok(())
    }

    fn disconnect_response_body_filter(
        &mut self,
        message: control::DisconnectResponseBodyFilter,
    ) -> Result<(), Misbehavior> {
        if let Some(request) = self.response_body_filter_request(message.filter_id) {
            request.borrow_mut().disconnect_response_body_filter();
        }
        Ok(())
    }

    fn decided_web_request(&mut self, decided: control::DecidedWebRequest) -> Result<(), Misbehavior> {
        let Some(awaiting) = self
            .web_requests_awaiting_decision
            .borrow_mut()
            .remove(&decided.web_request_id)
        else {
            return Err(Misbehavior("Unexpected webRequest decision"));
        };
        let response_body_filter_id = self
            .pending_response_body_filters
            .borrow_mut()
            .remove(&decided.web_request_id);
        let decision = WebRequestDecision {
            web_request_id: decided.web_request_id,
            cancel: decided.cancel,
            redirect_url: decided.redirect_url,
            response_body: decided.response_body,
            response_content_type: decided.response_content_type.0,
            headers: decided.replaces_headers.then_some(decided.headers),
            extension_request_id: decided.extension_request_id,
            response_body_filter_id,
            supplied_credentials: decided
                .supplied_username
                .and_then(|username| SuppliedCredentials::new(username.0, decided.supplied_password.0)),
        };
        // NB: The request or WebSocket may have stopped while it waited.
        match awaiting {
            WebRequestAwaitingDecision::Request { client_id, request_id } => {
                let request = self
                    .clients
                    .borrow()
                    .get(&client_id)
                    .and_then(|client| client.requests.borrow().get(&request_id).cloned());
                if let Some(request) = request {
                    request.borrow_mut().notify_web_request_decided(decision);
                } else if let Some(filter_id) = response_body_filter_id {
                    self.post_response_body_filter_failed(filter_id, FilterFailure::Failed);
                }
            }
            WebRequestAwaitingDecision::WebSocket {
                client_id,
                websocket_id,
            } => {
                if let Some(filter_id) = response_body_filter_id {
                    self.post_response_body_filter_failed(filter_id, FilterFailure::Failed);
                }
                let client = self.clients.borrow().get(&client_id).cloned();
                if let Some(client) = client {
                    client.websocket_web_request_decided(self, websocket_id, decision);
                }
            }
        }
        Ok(())
    }

    fn set_disk_cache_settings(&mut self, message: control::SetDiskCacheSettings) -> Result<(), Misbehavior> {
        if let Some(disk_cache) = &self.options.disk_cache {
            disk_cache.set_maximum_disk_cache_size(message.disk_cache_settings.maximum_size);
        }
        Ok(())
    }

    fn estimate_cache_size_accessed_since(
        &mut self,
        message: control::EstimateCacheSizeAccessedSince,
    ) -> Result<(), Misbehavior> {
        let sizes = self
            .options
            .disk_cache
            .as_ref()
            .map(|disk_cache| disk_cache.estimate_cache_size_accessed_since(message.since))
            .unwrap_or_default();
        self.post_to_control(request_server_control_client::messages::EstimatedCacheSize {
            cache_size_estimation_id: message.cache_size_estimation_id,
            sizes: Requests_CacheSizes {
                since_requested_time: sizes.since_requested_time,
                total: sizes.total,
            },
        });
        Ok(())
    }

    fn retrieve_cache_access_profile(
        &mut self,
        message: control::RetrieveCacheAccessProfile,
    ) -> Result<(), Misbehavior> {
        let buckets = self
            .options
            .disk_cache
            .as_ref()
            .map(|disk_cache| disk_cache.access_profile(message.granularity))
            .unwrap_or_default();
        self.post_to_control(request_server_control_client::messages::RetrievedCacheAccessProfile {
            access_profile_request_id: message.access_profile_request_id,
            buckets: buckets
                .into_iter()
                .map(|bucket| Requests_CacheAccessBucket {
                    last_access_time: bucket.last_access_time,
                    size: bucket.size,
                })
                .collect(),
        });
        Ok(())
    }

    fn remove_cache_entries_accessed_before(
        &mut self,
        message: control::RemoveCacheEntriesAccessedBefore,
    ) -> Result<(), Misbehavior> {
        if let Some(disk_cache) = &self.options.disk_cache {
            disk_cache.remove_entries_accessed_before(message.before);
        }
        Ok(())
    }

    fn set_performance_monitor_enabled(
        &mut self,
        message: control::SetPerformanceMonitorEnabled,
    ) -> Result<(), Misbehavior> {
        self.set_performance_monitoring(message.enabled);
        Ok(())
    }

    fn peer_disconnected(&mut self) {
        self.is_control_open.set(false);
        // Ending a private session closes its control connection. Stop its clients before
        // disconnecting the filters, which would otherwise let unfiltered data through.
        let private_clients: Vec<_> = self
            .clients
            .borrow()
            .values()
            .filter(|client| client.is_private)
            .map(|client| client.id)
            .collect();
        for client_id in private_clients {
            self.client_disconnected(client_id);
        }
        self.disconnect_response_body_filters();
        self.set_performance_monitoring(false);
        // Lookups that are still waiting on the UI process will never be answered.
        self.system_resolutions.borrow_mut().clear();
    }
}

struct ClientHandler {
    server: Rc<Server>,
    client: Rc<Client>,
}

impl request_server::Handler for ClientHandler {
    fn get_client_id(&mut self, _: messages::GetClientId) -> Result<messages::GetClientIdResponse, Misbehavior> {
        Ok(messages::GetClientIdResponse {
            client_id: self.client.id,
        })
    }

    fn start_request(&mut self, request: messages::StartRequest) -> Result<(), Misbehavior> {
        let Self { server, client } = self;
        let request_id = request.request_id;
        server.event_loop_watch.note_event_tick("ipc-start-request");
        if REQUESTSERVER_DEBUG {
            ak::dbgln!(
                "RequestServer: start_request({request_id}, {})",
                String::from_utf8_lossy(&request.url.serialized.0)
            );
        }

        if server.is_live_request_id(client, request_id) {
            return Err(Misbehavior("reused live request ID"));
        }

        // https://fetch.spec.whatwg.org/#dom-request
        // 25.2. If method is not a method or method is a forbidden method, then throw a TypeError.
        if !is_method(&request.method.0) || is_forbidden_method(&request.method.0) {
            return Err(Misbehavior("invalid or forbidden request method"));
        }

        if !are_valid_headers(&request.request_headers) {
            return Err(Misbehavior("invalid request header"));
        }

        // Validate again at the boundary that grants network access.
        let Some(url) = parse_url(&request.url).filter(is_fetchable_url) else {
            client.post(failed_request(request_id, Requests_NetworkError::MalformedUrl));
            return Ok(());
        };

        let mut network_isolation_key = request.network_isolation_key;
        let mut same_site_context = request.same_site_context;
        if let Some(key) = &mut network_isolation_key {
            if !client.may_use_network_isolation_key(key, server.process_top_level_site.borrow().as_ref()) {
                ak::warnln!(
                    "RequestServer: Client {} is not bound to the network isolation key of its request for {}",
                    client.id,
                    url.as_str()
                );
                client.post(failed_request(request_id, Requests_NetworkError::Unknown));
                return Ok(());
            }
            client.restrict_to_the_grants_of_its_bindings(key, &mut same_site_context);
        }

        client.request_bursts.note_request_started(client.id);

        let transfer_lease = request
            .create_transfer_lease
            .then(|| server.create_transfer_lease(client, request_id));

        let fetch = Request::fetch(
            server,
            client,
            FetchParameters {
                request_id,
                url,
                wire_url: request.url,
                method: request.method.0,
                request_headers: request
                    .request_headers
                    .into_iter()
                    .map(|header| Header::new(header.name.0, header.value.0))
                    .collect::<Vec<_>>()
                    .into(),
                request_body: request.request_body,
                cache_mode: request.cache_mode.0,
                network_isolation_key,
                include_credentials: request.include_credentials,
                same_site_context,
                transfer_lease,
                address_selection_hint: request.address_selection_hint,
                notify_on_cache_miss: request.notify_on_cache_miss,
                originating_page_id: Some(request.originating_page_id),
                web_request: (!request.web_request_type.0.is_empty()).then_some(WebRequestHints {
                    resource_type: request.web_request_type.0,
                    document_url: request.web_request_document_url,
                    document_id: request
                        .web_request_document_namespace_id
                        .zip(request.web_request_document_local_id),
                    chain_id: request.web_request_chain_id,
                    allows_http_authentication: request.allows_http_authentication,
                }),
                authentication_entry_id: request.authentication_entry_id,
            },
        );
        server.keep_request(client, request_id, fetch);
        Ok(())
    }

    /// Hands a request that has a transfer lease to the client that asks for it, if that client may have it.
    fn adopt_request(&mut self, request: messages::AdoptRequest) -> Result<(), Misbehavior> {
        let Self { server, client } = self;
        let target_request_id = request.target_request_id;
        if server.is_live_request_id(client, target_request_id) {
            return Err(Misbehavior("reused live request ID"));
        }

        let key = (request.source_client_id, request.source_request_id);

        let adopt = || {
            let (owner, current_request_id, adopter_client_id) = {
                let leases = server.transfer_leases.borrow();
                let lease = leases.get(&key)?;
                (lease.owner.clone(), lease.request_id, lease.adopter_client_id)
            };

            // The UI process adopts from the owner it names, or from the lease's owner when it names the client it
            // designated, which has not adopted it. A bound client adopts only what it was designated for.
            let may_adopt = if client.site_binding == RequestServer_SiteBinding::Unrestricted {
                request.owner_client_id.is_some_and(|owner_client_id| {
                    owner_client_id == owner.id || adopter_client_id == Some(owner_client_id)
                })
            } else {
                adopter_client_id == Some(client.id)
            };
            if !may_adopt {
                return None;
            }

            let adopted_request = owner.requests.borrow().get(&current_request_id).cloned()?;
            let is_complete = {
                let mut adopted_request = adopted_request.borrow_mut();
                if adopted_request.transfer_lease() != Some(key) {
                    return None;
                }

                let transfer_lease_to_preserve = request.preserve_transfer_lease.then_some(key);
                if let Err(error) =
                    adopted_request.transfer_to_client(client, target_request_id, transfer_lease_to_preserve)
>>>>>>> 5139168b (LibWebView+RequestServer: Stop private requests on session teardown)
                {
                    let connections = self.connections_for_site(&binding.top_level_site, client.is_private);
                    if connections.is_none() {
                        ak::warnln!("RequestServer: Failed to create the site's multi handles, using the client's own");
                    }
                    client.bind_to_site(
                        binding.top_level_site,
                        connections,
                        binding.frame_site,
                        binding.may_be_without_cross_site_ancestor,
                        binding.may_be_same_site,
                    );
                }
                self.post_to_control(BindClientToSiteResponse);
            }
            Message::TrustCertificate(message) => {
                add_certificate_exception(
                    &String::from_utf8_lossy(&message.host.0),
                    message.port,
                    String::from_utf8_lossy(&message.fingerprint.0).into_owned(),
                    message.errors,
                    String::from_utf8_lossy(&message.error_details.0).into_owned(),
                );
                self.post_to_control(TrustCertificateResponse);
            }
            Message::DesignateRequestAdopter(designation) => {
                let key = (designation.source_client_id, designation.source_request_id);
                if let Some(lease) = self.transfer_leases.borrow_mut().get_mut(&key)
                    && self.clients.borrow().contains_key(&designation.adopter_client_id)
                {
                    lease.adopter_client_id = Some(designation.adopter_client_id);
                }
                self.post_to_control(request_server_control_client::messages::RequestAdopterDesignated {
                    designation_id: designation.designation_id,
                });
            }
            Message::ReadResponseBodyPrefix(read) => {
                let request = self
                    .transfer_leases
                    .borrow()
                    .get(&(read.source_client_id, read.source_request_id))
                    .and_then(|lease| lease.owner.requests.borrow().get(&lease.request_id).cloned());
                match request {
                    Some(request) => request
                        .borrow_mut()
                        .read_response_body_prefix(read.byte_count as usize, read.read_id),
                    None => {
                        self.post_to_control(request_server_control_client::messages::ResponseBodyPrefixRead {
                            read_id: read.read_id,
                            prefix: None,
                            timing_info: None,
                        });
                    }
                }
            }
            Message::RetrievedHttpCookie(retrieved) => {
                self.event_loop_watch.note_event_tick("ipc-retrieved-cookie");
                let Some(client) = self.clients.borrow().get(&retrieved.client_id).cloned() else {
                    return;
                };
                let requests = match retrieved.request_type {
                    RequestServer_RequestType::Fetch | RequestServer_RequestType::Imported => &client.requests,
                    RequestServer_RequestType::BackgroundRevalidation => &client.revalidation_requests,
                    RequestServer_RequestType::WebSocket => {
                        if !client.websocket_retrieved_http_cookie(
                            self,
                            retrieved.request_id,
                            retrieved.cookie_request_id,
                            retrieved.cookie.as_bytes(),
                        ) {
                            self.control_did_misbehave("Duplicate or unexpected HTTP cookie response");
                        }
                        return;
                    }
                    RequestServer_RequestType::Connect => {
                        self.control_did_misbehave("HTTP cookie response has an invalid request type");
                        return;
                    }
                };
                let request = requests.borrow().get(&retrieved.request_id).cloned();
                if let Some(request) = request
                    && !request.borrow_mut().notify_retrieved_http_cookie(
                        retrieved.cookie_request_id,
                        retrieved.cookie.as_bytes(),
                        retrieved
                            .authorization
                            .as_ref()
                            .map(|authorization| authorization.0.as_slice())
                            .zip(retrieved.authentication_entry_id),
                    )
                {
                    self.control_did_misbehave("Duplicate or unexpected HTTP cookie response");
                }
            }
            Message::StoredResponseCookiesAndHstsPolicy(stored) => {
                let Some(client) = self.clients.borrow().get(&stored.client_id).cloned() else {
                    return;
                };
                // Request IDs can collide with background revalidations; the storage request ID disambiguates
                // acknowledgements.
                for requests in [&client.requests, &client.revalidation_requests] {
                    let request = requests.borrow().get(&stored.request_id).cloned();
                    if let Some(request) = request
                        && !request
                            .borrow_mut()
                            .notify_stored_response_cookies_and_hsts_policy(stored.store_request_id)
                    {
                        self.control_did_misbehave("Duplicate or unexpected response cookie storage acknowledgement");
                        return;
                    }
                }
                let websocket = client.websockets.borrow().get(&stored.request_id).cloned();
                if let Some(websocket) = websocket {
                    websocket.notify_stored_cookies(stored.store_request_id);
                }
            }
            Message::SetProxyConfiguration(message) => {
                let to_proxy = |proxy: HTTP_Proxy| Proxy {
                    kind: match proxy.kind {
                        HTTP_ProxyType::HTTP => ProxyType::Http,
                        HTTP_ProxyType::HTTPS => ProxyType::Https,
                        HTTP_ProxyType::SOCKS4 => ProxyType::Socks4,
                        HTTP_ProxyType::SOCKS4A => ProxyType::Socks4a,
                        HTTP_ProxyType::SOCKS5 => ProxyType::Socks5,
                        HTTP_ProxyType::SOCKS5Hostname => ProxyType::Socks5Hostname,
                    },
                    host: proxy.host.0,
                    port: proxy.port,
                    userinfo: proxy.userinfo.0,
                };
                let configuration = message.proxy_configuration;
                *self.proxy_configuration.borrow_mut() = ProxyConfiguration {
                    http_proxy: configuration.http_proxy.map(to_proxy),
                    https_proxy: configuration.https_proxy.map(to_proxy),
                    no_proxy: configuration.no_proxy.into_iter().map(|entry| entry.0).collect(),
                };
            }
            Message::SetDnsServer(server) => {
                let mut settings = self.dns_settings.borrow().clone();
                settings.server_hostname = Some(String::from_utf8_lossy(&server.host_or_address.0).into_owned());
                settings.port = server.port;
                settings.transport = if server.use_tls {
                    ServerTransport::Tls
                } else {
                    ServerTransport::Udp
                };
                settings.https_path = String::new();
                settings.validate_dnssec_locally = server.validate_dnssec_locally;
                if settings == *self.dns_settings.borrow() {
                    return;
                }
                *self.dns_settings.borrow_mut() = settings;
                self.reset_resolvers();
            }
            Message::SetDnsOverHttpsServer(server) => {
                let mut settings = self.dns_settings.borrow().clone();
                settings.server_hostname = Some(String::from_utf8_lossy(&server.host_or_address.0).into_owned());
                settings.port = server.port;
                settings.transport = ServerTransport::Https;
                settings.https_path = String::from_utf8_lossy(&server.path.0).into_owned();
                settings.validate_dnssec_locally = server.validate_dnssec_locally;
                if settings == *self.dns_settings.borrow() {
                    return;
                }
                *self.dns_settings.borrow_mut() = settings;
                self.reset_resolvers();
            }
            Message::SetDnsExceptions(message) => {
                let domains: Vec<String> = message
                    .domains
                    .iter()
                    .map(|domain| String::from_utf8_lossy(&domain.0).into_owned())
                    .collect();
                if domains == self.dns_settings.borrow().system_resolver_domains {
                    return;
                }
                self.dns_settings.borrow_mut().system_resolver_domains = domains;
                self.reset_resolvers();
            }
            Message::DetectDnsServer(message) => {
                let detection_id = message.detection_id;
                let host = String::from_utf8_lossy(&message.host.0).into_owned();
                let port = message.port;
                // Preserve local name overrides during detection.
                let loopback_domains = self.dns_settings.borrow().loopback_domains.clone();
                let this = Rc::downgrade(self);
                tokio::task::spawn_local(async move {
                    let Some(this) = this.upgrade() else {
                        return;
                    };
                    let server = dns::detect_server(&this, &host, port, &loopback_domains).await;
                    this.post_to_control(request_server_control_client::messages::DetectedDnsServer {
                        detection_id,
                        server: ByteString(server.unwrap_or_default().into_bytes()),
                    });
                });
            }
            Message::SetUseSystemDns(_) => {
                self.dns_settings.borrow_mut().server_hostname = None;
                self.reset_resolvers();
            }
            Message::ResolvedHostWithSystemResolver(resolved) => {
                let Some(resolution) = self.system_resolutions.borrow_mut().remove(&resolved.resolution_id) else {
                    // The answer to a canceled lookup still arrives, and is dropped.
                    if !self
                        .cancelled_system_resolutions
                        .borrow_mut()
                        .remove(&resolved.resolution_id)
                    {
                        self.control_did_misbehave("Unexpected system resolver answer");
                    }
                    return;
                };
                let addresses = resolved.addresses.map(|addresses| {
                    addresses
                        .into_iter()
                        .filter_map(|address| {
                            let address = String::from_utf8_lossy(&address.0).into_owned();
                            let parsed_address = address.parse::<IpAddr>().ok();
                            if parsed_address.is_none() {
                                ak::warnln!(
                                    "RequestServer: Ignoring an address the system resolver returned that does not parse: {address}"
                                );
                            }
                            parsed_address
                        })
                        .collect()
                });
                // NB: A host name is at most 253 characters long.
                let canonical_name = resolved
                    .canonical_name
                    .and_then(|name| String::from_utf8(name.0).ok())
                    .filter(|name| !name.is_empty() && name.len() <= 253);
                // NB: The receiver is gone if the resolver was dropped in the meantime.
                let _ = resolution.send(addresses.map(|addresses| (addresses, canonical_name)));
            }
            Message::PromptedForCredentials(prompted) => {
                let Some(client) = self.clients.borrow().get(&prompted.client_id).cloned() else {
                    return;
                };
                // The client may have closed the prompt before the Hub process heard so.
                if client
                    .pending_prompts_for_credentials
                    .borrow_mut()
                    .remove(&prompted.prompt_id)
                {
                    client.post(request_client::messages::PromptedForCredentials {
                        prompt_id: prompted.prompt_id,
                        entry_id: prompted.entry_id,
                    });
                }
            }
            Message::LookedUpAuthenticationEntry(looked_up) => {
                let Some(client) = self.clients.borrow().get(&looked_up.client_id).cloned() else {
                    return;
                };
                if !client
                    .pending_authentication_entry_lookups
                    .borrow_mut()
                    .remove(&looked_up.lookup_id)
                {
                    self.control_did_misbehave("Duplicate or unexpected authentication entry lookup response");
                    return;
                }
                client.post(request_client::messages::LookedUpAuthenticationEntry {
                    lookup_id: looked_up.lookup_id,
                    entry_id: looked_up.entry_id,
                });
            }
            Message::LookedUpKnownHstsHost(looked_up) => {
                let Some(client) = self.clients.borrow().get(&looked_up.client_id).cloned() else {
                    return;
                };
                if !client
                    .pending_known_hsts_host_lookups
                    .borrow_mut()
                    .remove(&looked_up.lookup_id)
                {
                    self.control_did_misbehave("Duplicate or unexpected HSTS lookup response");
                    return;
                }
                client.post(request_client::messages::LookedUpKnownHstsHost {
                    lookup_id: looked_up.lookup_id,
                    is_known: looked_up.is_known,
                });
            }
            Message::RemoveCacheEntriesAccessedSince(message) => {
                if let Some(disk_cache) = &self.options.disk_cache {
                    disk_cache.remove_entries_accessed_since(message.since);
                }
                self.alternative_services
                    .borrow_mut()
                    .remove_entries_received_since(message.since);
                self.post_to_control(request_server_control_client::messages::RemovedCacheEntries {
                    clear_cache_request_id: message.clear_cache_request_id,
                });
            }
            Message::SetWebRequestInterception(message) => {
                self.web_request_interception.set(WebRequestInterception {
                    before_request: message.before_request,
                    before_send_headers: message.before_send_headers,
                    headers_received: message.headers_received,
                    finished: message.finished,
                });
                // NB: A list that does not parse matches nothing, so that no body is copied that nothing asked for.
                let patterns: Vec<&str> = message
                    .request_body_url_patterns
                    .iter()
                    .filter_map(|pattern| pattern.as_str().ok())
                    .collect();
                *self.request_body_urls.borrow_mut() = (!patterns.is_empty())
                    .then(|| MatchPatternSet::parse(patterns).ok())
                    .flatten();
            }
            Message::FilterResponseBody(message) => {
                let is_in_use = self.response_body_filters.borrow().contains_key(&message.filter_id)
                    || self
                        .pending_response_body_filters
                        .borrow()
                        .values()
                        .any(|filter_id| *filter_id == message.filter_id);
                if is_in_use
                    || !self
                        .web_requests_awaiting_decision
                        .borrow()
                        .contains_key(&message.web_request_id)
                    || self
                        .pending_response_body_filters
                        .borrow()
                        .contains_key(&message.web_request_id)
                {
                    self.control_did_misbehave("Unexpected response body filter");
                    return;
                }
                self.pending_response_body_filters
                    .borrow_mut()
                    .insert(message.web_request_id, message.filter_id);
            }
            // NB: Messages for a filter that already ended are dropped, as the UI process may not have learned of its
            //     end yet.
            Message::WriteFilteredResponseBody(message) => {
                if let Some(request) = self.response_body_filter_request(message.filter_id) {
                    request.borrow_mut().write_filtered_response_body(&message.data);
                }
            }
            Message::AcknowledgeResponseBodyFilterData(message) => {
                if let Some(request) = self.response_body_filter_request(message.filter_id)
                    && !request
                        .borrow_mut()
                        .acknowledge_response_body_filter_data(message.byte_count as usize)
                {
                    self.control_did_misbehave("Unexpected response body filter acknowledgement");
                }
            }
            Message::CloseResponseBodyFilter(message) => {
                if let Some(request) = self.response_body_filter_request(message.filter_id) {
                    request.borrow_mut().close_response_body_filter();
                }
            }
            Message::DisconnectResponseBodyFilter(message) => {
                if let Some(request) = self.response_body_filter_request(message.filter_id) {
                    request.borrow_mut().disconnect_response_body_filter();
                }
            }
            Message::DecidedWebRequest(decided) => {
                let Some(awaiting) = self
                    .web_requests_awaiting_decision
                    .borrow_mut()
                    .remove(&decided.web_request_id)
                else {
                    self.control_did_misbehave("Unexpected webRequest decision");
                    return;
                };
                let response_body_filter_id = self
                    .pending_response_body_filters
                    .borrow_mut()
                    .remove(&decided.web_request_id);
                let decision = WebRequestDecision {
                    web_request_id: decided.web_request_id,
                    cancel: decided.cancel,
                    redirect_url: decided.redirect_url,
                    response_body: decided.response_body,
                    response_content_type: decided.response_content_type.0,
                    headers: decided.replaces_headers.then_some(decided.headers),
                    extension_request_id: decided.extension_request_id,
                    response_body_filter_id,
                    supplied_credentials: decided
                        .supplied_username
                        .and_then(|username| SuppliedCredentials::new(username.0, decided.supplied_password.0)),
                };
                // NB: The request or WebSocket may have stopped while it waited.
                match awaiting {
                    WebRequestAwaitingDecision::Request { client_id, request_id } => {
                        let request = self
                            .clients
                            .borrow()
                            .get(&client_id)
                            .and_then(|client| client.requests.borrow().get(&request_id).cloned());
                        if let Some(request) = request {
                            request.borrow_mut().notify_web_request_decided(decision);
                        } else if let Some(filter_id) = response_body_filter_id {
                            self.post_response_body_filter_failed(filter_id, FilterFailure::Failed);
                        }
                    }
                    WebRequestAwaitingDecision::WebSocket {
                        client_id,
                        websocket_id,
                    } => {
                        if let Some(filter_id) = response_body_filter_id {
                            self.post_response_body_filter_failed(filter_id, FilterFailure::Failed);
                        }
                        let client = self.clients.borrow().get(&client_id).cloned();
                        if let Some(client) = client {
                            client.websocket_web_request_decided(self, websocket_id, decision);
                        }
                    }
                }
            }
            Message::SetDiskCacheSettings(message) => {
                if let Some(disk_cache) = &self.options.disk_cache {
                    disk_cache.set_maximum_disk_cache_size(message.disk_cache_settings.maximum_size);
                }
            }
            Message::EstimateCacheSizeAccessedSince(message) => {
                let sizes = self
                    .options
                    .disk_cache
                    .as_ref()
                    .map(|disk_cache| disk_cache.estimate_cache_size_accessed_since(message.since))
                    .unwrap_or_default();
                self.post_to_control(request_server_control_client::messages::EstimatedCacheSize {
                    cache_size_estimation_id: message.cache_size_estimation_id,
                    sizes: Requests_CacheSizes {
                        since_requested_time: sizes.since_requested_time,
                        total: sizes.total,
                    },
                });
            }
            Message::RetrieveCacheAccessProfile(message) => {
                let buckets = self
                    .options
                    .disk_cache
                    .as_ref()
                    .map(|disk_cache| disk_cache.access_profile(message.granularity))
                    .unwrap_or_default();
                self.post_to_control(request_server_control_client::messages::RetrievedCacheAccessProfile {
                    access_profile_request_id: message.access_profile_request_id,
                    buckets: buckets
                        .into_iter()
                        .map(|bucket| Requests_CacheAccessBucket {
                            last_access_time: bucket.last_access_time,
                            size: bucket.size,
                        })
                        .collect(),
                });
            }
            Message::RemoveCacheEntriesAccessedBefore(message) => {
                if let Some(disk_cache) = &self.options.disk_cache {
                    disk_cache.remove_entries_accessed_before(message.before);
                }
            }
            Message::SetPerformanceMonitorEnabled(message) => self.set_performance_monitor_enabled(message.enabled),
            // Only this side answers.
            Message::ConnectNewClientResponse(_)
            | Message::BindClientToSiteResponse(_)
            | Message::TrustCertificateResponse(_) => self.control_did_misbehave("Unexpected response"),
        }
    }

    fn create_transfer_lease(&self, client: &Rc<Client>, request_id: u64) -> TransferLeaseKey {
        let key = (client.id, request_id);
        self.transfer_leases.borrow_mut().insert(
            key,
            TransferLease {
                owner: client.clone(),
                request_id,
                adopter_client_id: None,
            },
        );
        key
    }

    // Transfer leases outlive request-map entries during handoff.
    fn is_live_request_id(&self, client: &Client, request_id: u64) -> bool {
        client.requests.borrow().contains_key(&request_id)
            || self.transfer_leases.borrow().contains_key(&(client.id, request_id))
    }

    fn handle_client_message(self: &Rc<Self>, client: Rc<Client>, message: request_server::Message) {
        use request_server::Message;
        use request_server::messages::{ExportRequestResponse, GetClientIdResponse, StopRequestResponse};

        match message {
            Message::GetClientId(_) => client.post(GetClientIdResponse { client_id: client.id }),
            Message::StartRequest(request) => self.start_request(&client, request),
            Message::AdoptRequest(request) => self.adopt_request(&client, &request),
            Message::ReleaseRequestTransferLease(request) => {
                let key = (request.source_client_id, request.source_request_id);
                let request_id = match self.transfer_leases.borrow().get(&key) {
                    Some(lease) if Rc::ptr_eq(&lease.owner, &client) => lease.request_id,
                    _ => return,
                };
                self.transfer_leases.borrow_mut().remove(&key);

                let request = client.requests.borrow().get(&request_id).cloned();
                if let Some(request) = request {
                    let mut request = request.borrow_mut();
                    request.release_transfer_lease();
                    if request.is_complete() {
                        client.remove_completed_request_later(request_id, RequestServer_RequestType::Fetch);
                    }
                }
            }
            Message::StopRequest(message) => {
                let request = client.requests.borrow_mut().remove(&message.request_id);
                // NB: A request that another client adopted goes on.
                if let Some(request) = request.as_ref().filter(|request| Rc::strong_count(request) == 1) {
                    request
                        .borrow_mut()
                        .report_web_request_stopped(message.follows_redirect);
                }
                if let Some(transfer_lease) = request.as_ref().and_then(|request| request.borrow().transfer_lease()) {
                    self.transfer_leases.borrow_mut().remove(&transfer_lease);
                }
                client.post(StopRequestResponse {
                    success: request.is_some(),
                });
            }
            Message::ExportRequest(message) => {
                let exported_request = self.export_request(&client, message.request_id);
                client.post(ExportRequestResponse { exported_request });
            }
            Message::ImportRequest(message) => {
                if client.site_binding != RequestServer_SiteBinding::Unrestricted {
                    client.did_misbehave("import of a request by a bound client");
                    return;
                }
                let request_id = message.request_id;
                if self.is_live_request_id(&client, request_id) {
                    client.did_misbehave("reused live request ID");
                    return;
                }
                let Some(url) = parse_url(&message.exported_request.url) else {
                    client.did_misbehave("import of a request with an invalid URL");
                    return;
                };

                let transfer_lease = message
                    .create_transfer_lease
                    .then(|| self.create_transfer_lease(&client, request_id));

                let request = Request::import(self, &client, request_id, url, message.exported_request, transfer_lease);
                client.requests.borrow_mut().insert(request_id, request);
            }
            Message::EnsureConnection(request) => {
                if self.is_live_request_id(&client, request.request_id) {
                    client.did_misbehave("reused live request ID");
                    return;
                }
                let Some(url) = parse_url(&request.url).filter(is_fetchable_url) else {
                    return;
                };
                let connect_request =
                    Request::connect(self, &client, request.request_id, url, request.url, request.cache_level);
                self.keep_request(&client, request.request_id, connect_request);
            }
            Message::ProbeHost(request) => self.probe_host(&client, request),
            Message::ResolveHost(request) => {
                let options = LookupOptions {
                    cache_only: request.cache_only,
                    bypass_cache: request.bypass_cache,
                    ..self.lookup_options()
                };
                // Whatever connects to the host would bypass a proxy, and a proxy that resolves names would never see
                // this lookup, so nothing is looked up while one is configured. A lookup in the cache only sends
                // nothing, so it is answered then too.
                let is_proxied = !self.proxy_configuration.borrow().is_empty() && !options.cache_only;
                // NB: The task holds the client weakly, so that a slow lookup does not keep a disconnected client and
                //     its multi handles alive.
                let (client, resolver) = (Rc::downgrade(&client), client.resolver.clone());
                tokio::task::spawn_local(async move {
                    let host = String::from_utf8(request.host.0)
                        .ok()
                        .filter(|host| !is_proxied && !host.is_empty() && host.len() <= 253);
                    // NB: The canonical name is the one that the aliases of the host lead to, or the host itself.
                    let (addresses, canonical_name) = match host {
                        Some(host) => match resolver.lookup(&host, options).await {
                            Ok(result) => {
                                let name = result.canonical_name().to_string();
                                let name = name.strip_suffix('.').unwrap_or(&name).to_owned();
                                (result.addresses(), name)
                            }
                            Err(_) => (Vec::new(), host),
                        },
                        None => (Vec::new(), String::new()),
                    };
                    let Some(client) = client.upgrade() else {
                        return;
                    };
                    client.post(request_client::messages::HostResolved {
                        lookup_id: request.lookup_id,
                        addresses: addresses
                            .into_iter()
                            .map(|address| ByteString(address.to_string().into_bytes()))
                            .collect(),
                        canonical_name: ByteString(canonical_name.into_bytes()),
                    });
                });
            }
            Message::LookUpKnownHstsHost(request) => {
                if client
                    .pending_known_hsts_host_lookups
                    .borrow()
                    .contains(&request.lookup_id)
                {
                    client.did_misbehave("reused live HSTS lookup ID");
                    return;
                }
                if !self.has_control_connection() {
                    client.post(request_client::messages::LookedUpKnownHstsHost {
                        lookup_id: request.lookup_id,
                        is_known: true,
                    });
                    return;
                }
                client
                    .pending_known_hsts_host_lookups
                    .borrow_mut()
                    .insert(request.lookup_id);
                self.post_to_control(request_server_control_client::messages::LookUpKnownHstsHost {
                    client_id: client.id,
                    lookup_id: request.lookup_id,
                    host: request.host,
                });
            }
            Message::LookUpAuthenticationEntry(mut request) => {
                if !is_http_url(&request.url) {
                    client.did_misbehave("looked up an authentication entry for a URL that is not an HTTP(S) URL");
                    return;
                }
                if client
                    .pending_authentication_entry_lookups
                    .borrow()
                    .contains(&request.lookup_id)
                {
                    client.did_misbehave("reused live authentication entry lookup ID");
                    return;
                }
                let no_entry = request_client::messages::LookedUpAuthenticationEntry {
                    lookup_id: request.lookup_id,
                    entry_id: None,
                };
                if !self.has_control_connection()
                    || !self.may_use_credentials_under(&client, request.network_isolation_key.as_mut())
                {
                    client.post(no_entry);
                    return;
                }
                client
                    .pending_authentication_entry_lookups
                    .borrow_mut()
                    .insert(request.lookup_id);
                self.post_to_control(request_server_control_client::messages::LookUpAuthenticationEntry {
                    client_id: client.id,
                    lookup_id: request.lookup_id,
                    url: request.url,
                    partition_context: cookie_partition_context(request.network_isolation_key.as_ref()),
                    realm: request.realm,
                });
            }
            Message::PromptForCredentials(mut request) => {
                if !is_http_url(&request.url) {
                    client.did_misbehave("prompted for the credentials of a URL that is not an HTTP(S) URL");
                    return;
                }
                if client
                    .pending_prompts_for_credentials
                    .borrow()
                    .contains(&request.prompt_id)
                {
                    client.did_misbehave("reused live prompt for credentials ID");
                    return;
                }
                if !self.has_control_connection()
                    || !self.may_use_credentials_under(&client, request.network_isolation_key.as_mut())
                {
                    client.post(request_client::messages::PromptedForCredentials {
                        prompt_id: request.prompt_id,
                        entry_id: None,
                    });
                    return;
                }
                client
                    .pending_prompts_for_credentials
                    .borrow_mut()
                    .insert(request.prompt_id);
                self.post_to_control(request_server_control_client::messages::PromptForCredentials {
                    client_id: client.id,
                    prompt_id: request.prompt_id,
                    page_id: request.page_id,
                    url: request.url,
                    partition_context: cookie_partition_context(request.network_isolation_key.as_ref()),
                    realm: request.realm,
                });
            }
            Message::ClosePromptForCredentials(request) => {
                if client
                    .pending_prompts_for_credentials
                    .borrow_mut()
                    .remove(&request.prompt_id)
                {
                    self.post_to_control(request_server_control_client::messages::ClosePromptForCredentials {
                        client_id: client.id,
                        prompt_id: request.prompt_id,
                    });
                }
            }
            Message::StoreUrlCredentials(mut request) => {
                if !is_http_url(&request.url) {
                    client.did_misbehave("stored the credentials of a URL that is not an HTTP(S) URL");
                    return;
                }
                if !self.may_use_credentials_under(&client, request.network_isolation_key.as_mut()) {
                    return;
                }
                self.post_to_control(request_server_control_client::messages::StoreUrlCredentials {
                    client_id: client.id,
                    url: request.url,
                    partition_context: cookie_partition_context(request.network_isolation_key.as_ref()),
                    realm: request.realm,
                });
            }
            Message::WebsocketConnect(connect) => self.websocket_connect(&client, connect),
            Message::WebsocketSend(send) => {
                let websocket = client.websockets.borrow().get(&send.websocket_id).cloned();
                if let Some(websocket) = websocket
                    && websocket.ready_state() == ReadyState::Open
                {
                    websocket.send(&WebSocketMessage::new(send.data, send.is_text));
                }
            }
            Message::WebsocketSendShared(send) => {
                let websocket = client.websockets.borrow().get(&send.websocket_id).cloned();
                let Some(websocket) = websocket.filter(|websocket| websocket.ready_state() == ReadyState::Open) else {
                    return;
                };
                let Some((size, file)) = send.data.shared_memory else {
                    websocket.send(&WebSocketMessage::new(Vec::new(), send.is_text));
                    return;
                };

                // Bound client-controlled allocations for copying and framing the message.
                let size = usize::try_from(size)
                    .ok()
                    .filter(|&size| size <= libipc_rust::MAX_MESSAGE_PAYLOAD_SIZE);
                let Some(size) = size else {
                    ak::warnln!("websocket_send_shared: refusing to send a message that is too big");
                    websocket.close(CloseStatusCode::MessageTooBig as u16, b"Message too big");
                    return;
                };
                let data = match crate::websocket::copy_from_shared_memory(file, size) {
                    Ok(data) => data,
                    Err(error) => {
                        ak::warnln!("websocket_send_shared: failed to copy {size} bytes from shared memory: {error}");
                        return;
                    }
                };
                websocket.send(&WebSocketMessage::new(data, send.is_text));
            }
            Message::WebsocketClose(close) => {
                client.forget_websocket_before_connecting(self, close.websocket_id);
                if client.pending_websockets.borrow_mut().remove(&close.websocket_id) {
                    client.fail_websocket(close.websocket_id, WebSocketError::CouldNotEstablishConnection);
                    return;
                }
                let websocket = client.websockets.borrow().get(&close.websocket_id).cloned();
                if let Some(websocket) = websocket
                    && websocket.ready_state() != ReadyState::Closed
                {
                    websocket.close(close.code, &close.reason.0);
                }
            }
            // Only this side answers.
            Message::GetClientIdResponse(_) | Message::StopRequestResponse(_) | Message::ExportRequestResponse(_) => {
                client.did_misbehave("unexpected response");
            }
        }
    }

    fn probe_host(self: &Rc<Self>, client: &Rc<Client>, request: request_server::messages::ProbeHost) {
        let host = &request.host.0;
        if client.site_binding != RequestServer_SiteBinding::Unrestricted
            || self.process_top_level_site.borrow().is_some()
            || !self.proxy_configuration.borrow().is_empty()
            || host.is_empty()
            || host.len() > 63
            || host.starts_with(b"-")
            || host.ends_with(b"-")
            || !host.iter().all(|c| c.is_ascii_alphanumeric() || *c == b'-')
        {
            client.post(request_client::messages::HostResolved {
                lookup_id: request.lookup_id,
                addresses: Vec::new(),
                canonical_name: ByteString(Vec::new()),
            });
            return;
        }
        if client.host_probe_in_flight.replace(true) {
            if let Some(superseded) = client.queued_host_probe.replace(Some(request)) {
                client.post(request_client::messages::HostResolved {
                    lookup_id: superseded.lookup_id,
                    addresses: Vec::new(),
                    canonical_name: ByteString(Vec::new()),
                });
            }
            return;
        }
        let host = String::from_utf8(request.host.0).expect("ASCII hostname");
        let settings = self.dns_settings.borrow().clone();
        let options = self.lookup_options();
        let client = Rc::downgrade(client);
        let server = self.clone();
        tokio::task::spawn_local(async move {
            let can_probe =
                || server.proxy_configuration.borrow().is_empty() && settings == *server.dns_settings.borrow();
            let answer = if can_probe() {
                Resolver::probe_host(&server, &settings, &host, options).await
            } else {
                None
            };
            let Some(client) = client.upgrade() else {
                return;
            };
            client.host_probe_in_flight.set(false);
            let addresses = answer.filter(|_| can_probe()).unwrap_or_default();
            client.post(request_client::messages::HostResolved {
                lookup_id: request.lookup_id,
                addresses: addresses
                    .into_iter()
                    .map(|address| ByteString(address.to_string().into_bytes()))
                    .collect(),
                canonical_name: ByteString(host.into_bytes()),
            });
            if let Some(next) = client.queued_host_probe.take() {
                server.probe_host(&client, next);
            }
        });
    }

    fn websocket_connect(self: &Rc<Self>, client: &Rc<Client>, connect: request_server::messages::WebsocketConnect) {
        let websocket_id = connect.websocket_id;

        // NB: A WebSocket that was closed while its hosts were looked up keeps its ID until the lookup ends.
        if client.pending_websockets.borrow().contains(&websocket_id)
            || client.websockets.borrow().contains_key(&websocket_id)
            || client
                .websocket_lookup_web_requests
                .borrow()
                .contains_key(&websocket_id)
        {
            client.did_misbehave("reused live WebSocket ID");
            return;
        }

        // The origin, protocols and extensions all become header values in the handshake.
        if !are_valid_headers(&connect.additional_request_headers)
            || !is_header_value(&connect.origin.0)
            || !connect.protocols.iter().all(|protocol| is_header_value(&protocol.0))
            || !connect.extensions.iter().all(|extension| is_header_value(&extension.0))
        {
            client.did_misbehave("invalid WebSocket handshake header");
            return;
        }

        let fail = || client.fail_websocket(websocket_id, WebSocketError::CouldNotEstablishConnection);

        if !connect.web_request_type.0.is_empty() && connect.web_request_type.0 != b"websocket" {
            client.did_misbehave("invalid webRequest type of a WebSocket");
            return;
        }

        // https://websockets.spec.whatwg.org/#concept-websocket-establish
        // 1. Let requestURL be a copy of url, with its scheme set to "http", if url’s scheme is "ws"; otherwise to
        //    "https".
        // The fetch of requestURL then blocks bad ports like any other.
        let url = parse_url(&connect.url).filter(|url| {
            matches!(url.scheme(), "ws" | "wss")
                && url.serialized_host().is_some()
                && !url.port().is_some_and(is_bad_port)
        });
        let Some(url) = url else {
            return fail();
        };

        // Bound shared descriptor usage, including pending WebSockets.
        let total_websocket_count: usize = self
            .clients
            .borrow()
            .values()
            .map(|client| client.websocket_count())
            .sum();
        if client.websocket_count() >= MAX_WEBSOCKETS_PER_CLIENT || total_websocket_count >= MAX_WEBSOCKETS {
            ak::warnln!(
                "WebSocketConnect: Refusing WebSocket beyond the limit of {MAX_WEBSOCKETS_PER_CLIENT} per client and {MAX_WEBSOCKETS} overall"
            );
            return fail();
        }

        let mut network_isolation_key = connect.network_isolation_key;
        let mut same_site_context = connect.same_site_context;
        if let Some(key) = &mut network_isolation_key {
            if !client.may_use_network_isolation_key(key, self.process_top_level_site.borrow().as_ref()) {
                ak::warnln!(
                    "RequestServer: Client {} is not bound to the network isolation key of its WebSocket for {}",
                    client.id,
                    url.as_str()
                );
                return fail();
            }
            client.restrict_to_the_grants_of_its_bindings(key, &mut same_site_context);
        }

        // The handshake carries the user's cookies for the URL, which we retrieve from the UI process ourselves. The
        // client does not get to choose them.
        let headers = connect
            .additional_request_headers
            .into_iter()
            .filter(|header| !header.name.0.eq_ignore_ascii_case(b"Cookie"))
            .map(|header| Header::new(header.name.0, header.value.0))
            .collect();

        let partition_context = network_isolation_key.map(|key| HTTP_Cookie_PartitionContext {
            top_level_site: key.top_level_site,
            has_cross_site_ancestor: key.has_cross_site_ancestor,
        });
        let cookie_context =
            (connect.include_credentials == HTTP_Cookie_IncludeCredentials::Yes).then(|| CookieContext {
                url: connect.url.clone(),
                path: url.serialize_path().to_owned(),
                partition_context,
                same_site_context,
            });

        // NB: The webRequest listeners of extensions see the opening handshake as a request of the document that
        //     opens the WebSocket, unless the browser itself opens it.
        let web_request = (!connect.web_request_type.0.is_empty()).then(|| {
            WebSocketWebRequest::new(
                WebRequestHints {
                    resource_type: connect.web_request_type.0,
                    document_url: connect.web_request_document_url,
                    document_id: connect
                        .web_request_document_namespace_id
                        .zip(connect.web_request_document_local_id),
                    chain_id: 0,
                    allows_http_authentication: false,
                },
                connect.url,
                connect.originating_page_id,
            )
        });

        let pending = PendingWebSocket {
            url,
            origin: connect.origin.0,
            protocols: connect.protocols.into_iter().map(|protocol| protocol.0).collect(),
            extensions: connect.extensions.into_iter().map(|extension| extension.0).collect(),
            headers,
            originating_page_id: connect.originating_page_id,
            cookie_context,
            web_request,
        };

        client.pending_websockets.borrow_mut().insert(websocket_id);
        client.open_pending_websocket(self, websocket_id, pending, WebSocketWebRequestStep::BeforeRequest);
    }

    /// Stores a request that a client started, unless it has completed already.
    // NB: A request that fails as it starts is complete before it gets here, and nothing would remove it later.
    fn keep_request(&self, client: &Client, request_id: u64, request: RequestRef) {
        let is_kept = {
            let request = request.borrow();
            !request.is_complete() || request.transfer_lease().is_some()
        };
        if is_kept {
            client.requests.borrow_mut().insert(request_id, request);
        }
    }

    fn export_request(&self, client: &Rc<Client>, request_id: u64) -> Option<Requests_ExportedRequest> {
        if client.site_binding != RequestServer_SiteBinding::Unrestricted {
            client.did_misbehave("export of a request by a bound client");
            return None;
        }

        let request = client.requests.borrow().get(&request_id).cloned()?;
        let mut request = request.borrow_mut();

        let transfer_lease = request.transfer_lease();
        let exported = request
            .export_response()
            .inspect_err(|error| ak::warnln!("RequestServer: Failed to export request {request_id}: {error}"))
            .ok()?;

        if let Some(transfer_lease) = transfer_lease {
            self.transfer_leases.borrow_mut().remove(&transfer_lease);
        }

        // A finished request has nothing left to do here once it has been exported.
        if request.is_complete() {
            client.remove_completed_request_later(request_id, request.kind());
        }

        Some(exported)
    }

    /// Narrows the key to what the bindings of the client grant, like that of a request.
    fn may_use_credentials_under(&self, client: &Client, key: Option<&mut HTTP_NetworkIsolationKey>) -> bool {
        let Some(key) = key else {
            return true;
        };
        if !client.may_use_network_isolation_key(key, self.process_top_level_site.borrow().as_ref()) {
            return false;
        }
        let mut same_site_context = HTTP_Cookie_SameSiteContext {
            status: HTTP_Cookie_SameSiteStatus::CrossSite,
            is_top_level_navigation: false,
            is_safe_method: false,
        };
        client.restrict_to_the_grants_of_its_bindings(key, &mut same_site_context);
        true
    }

    fn start_request(self: &Rc<Self>, client: &Rc<Client>, request: request_server::messages::StartRequest) {
        let request_id = request.request_id;
        self.event_loop_watch.note_event_tick("ipc-start-request");
        if REQUESTSERVER_DEBUG {
            ak::dbgln!(
                "RequestServer: start_request({request_id}, {})",
                String::from_utf8_lossy(&request.url.serialized.0)
            );
        }

        if self.is_live_request_id(client, request_id) {
            client.did_misbehave("reused live request ID");
            return;
        }

        // https://fetch.spec.whatwg.org/#dom-request
        // 25.2. If method is not a method or method is a forbidden method, then throw a TypeError.
        if !is_method(&request.method.0) || is_forbidden_method(&request.method.0) {
            client.did_misbehave("invalid or forbidden request method");
            return;
        }

        if !are_valid_headers(&request.request_headers) {
            client.did_misbehave("invalid request header");
            return;
        }

        // Validate again at the boundary that grants network access.
        let Some(url) = parse_url(&request.url).filter(is_fetchable_url) else {
            client.post(failed_request(request_id, Requests_NetworkError::MalformedUrl));
            return;
        };

        let mut network_isolation_key = request.network_isolation_key;
        let mut same_site_context = request.same_site_context;
        if let Some(key) = &mut network_isolation_key {
            if !client.may_use_network_isolation_key(key, self.process_top_level_site.borrow().as_ref()) {
                ak::warnln!(
                    "RequestServer: Client {} is not bound to the network isolation key of its request for {}",
                    client.id,
                    url.as_str()
                );
                client.post(failed_request(request_id, Requests_NetworkError::Unknown));
                return;
            }
            client.restrict_to_the_grants_of_its_bindings(key, &mut same_site_context);
        }

        client.request_bursts.note_request_started(client.id);

        let transfer_lease = request
            .create_transfer_lease
            .then(|| self.create_transfer_lease(client, request_id));

        let fetch = Request::fetch(
            self,
            client,
            FetchParameters {
                request_id,
                url,
                wire_url: request.url,
                method: request.method.0,
                request_headers: request
                    .request_headers
                    .into_iter()
                    .map(|header| Header::new(header.name.0, header.value.0))
                    .collect::<Vec<_>>()
                    .into(),
                request_body: request.request_body,
                cache_mode: request.cache_mode.0,
                network_isolation_key,
                include_credentials: request.include_credentials,
                same_site_context,
                transfer_lease,
                address_selection_hint: request.address_selection_hint,
                notify_on_cache_miss: request.notify_on_cache_miss,
                originating_page_id: Some(request.originating_page_id),
                web_request: (!request.web_request_type.0.is_empty()).then_some(WebRequestHints {
                    resource_type: request.web_request_type.0,
                    document_url: request.web_request_document_url,
                    document_id: request
                        .web_request_document_namespace_id
                        .zip(request.web_request_document_local_id),
                    chain_id: request.web_request_chain_id,
                    allows_http_authentication: request.allows_http_authentication,
                }),
                authentication_entry_id: request.authentication_entry_id,
            },
        );
        self.keep_request(client, request_id, fetch);
    }

    /// Hands a request that has a transfer lease to the client that asks for it, if that client may have it.
    fn adopt_request(&self, client: &Rc<Client>, request: &request_server::messages::AdoptRequest) {
        let target_request_id = request.target_request_id;
        if self.is_live_request_id(client, target_request_id) {
            client.did_misbehave("reused live request ID");
            return;
        }

        let key = (request.source_client_id, request.source_request_id);

        let adopt = || {
            let (owner, current_request_id, adopter_client_id) = {
                let leases = self.transfer_leases.borrow();
                let lease = leases.get(&key)?;
                (lease.owner.clone(), lease.request_id, lease.adopter_client_id)
            };

            // The UI process adopts from the owner it names, or from the lease's owner when it names the client it
            // designated, which has not adopted it. A bound client adopts only what it was designated for.
            let may_adopt = if client.site_binding == RequestServer_SiteBinding::Unrestricted {
                request.owner_client_id.is_some_and(|owner_client_id| {
                    owner_client_id == owner.id || adopter_client_id == Some(owner_client_id)
                })
            } else {
                adopter_client_id == Some(client.id)
            };
            if !may_adopt {
                return None;
            }

            let adopted_request = owner.requests.borrow().get(&current_request_id).cloned()?;
            let is_complete = {
                let mut adopted_request = adopted_request.borrow_mut();
                if adopted_request.transfer_lease() != Some(key) {
                    return None;
                }

                let transfer_lease_to_preserve = request.preserve_transfer_lease.then_some(key);
                if let Err(error) =
                    adopted_request.transfer_to_client(client, target_request_id, transfer_lease_to_preserve)
                {
                    ak::warnln!(
                        "RequestServer: Failed to transfer request {} from client {} to client {}: {error}",
                        request.source_request_id,
                        request.source_client_id,
                        client.id
                    );
                    return None;
                }
                adopted_request.is_complete()
            };

            owner.requests.borrow_mut().remove(&current_request_id);
            client.requests.borrow_mut().insert(target_request_id, adopted_request);

            {
                let mut leases = self.transfer_leases.borrow_mut();
                if request.preserve_transfer_lease {
                    if let Some(lease) = leases.get_mut(&key) {
                        lease.owner = client.clone();
                        lease.request_id = target_request_id;
                        lease.adopter_client_id = None;
                    }
                } else {
                    leases.remove(&key);
                }
            }

            if is_complete && !request.preserve_transfer_lease {
                client.remove_completed_request_later(target_request_id, RequestServer_RequestType::Fetch);
            }
            Some(())
        };

        if adopt().is_none() {
            client.post(failed_request(target_request_id, Requests_NetworkError::Unknown));
        }
    }

    /// Picks a random ID for a new client. The UI process tells the clients of all of its RequestServers apart by ID,
    /// so the IDs have to be unlikely to collide across processes.
    fn allocate_client_id(&self) -> i32 {
        loop {
            let mut bytes = [0; 4];
            getrandom::fill(&mut bytes).expect("the system has random bytes to give");
            let client_id = i32::from_ne_bytes(bytes) & i32::MAX;
            if client_id != 0 && !self.clients.borrow().contains_key(&client_id) {
                return client_id;
            }
        }
    }

    /// Drops a client whose connection is over. The UI process is told once the `Client` itself is dropped, which is
    /// right away unless a request that another client adopted keeps it alive.
    fn client_disconnected(&self, client_id: i32) {
        let Some(client) = self.clients.borrow_mut().remove(&client_id) else {
            return;
        };

        self.transfer_leases.borrow_mut().retain(|_, lease| {
            // A designation ends with the client it names.
            if lease.adopter_client_id == Some(client_id) {
                lease.adopter_client_id = None;
            }
            !Rc::ptr_eq(&lease.owner, &client)
        });

        let requests = std::mem::take(&mut *client.requests.borrow_mut());
        for request in requests.values() {
            // NB: A request that another client adopted goes on.
            if Rc::strong_count(request) == 1 {
                request.borrow_mut().report_web_request_stopped(false);
            }
        }
        drop(requests);
        let revalidation_requests = std::mem::take(&mut *client.revalidation_requests.borrow_mut());
        drop(revalidation_requests);
        // NB: The extensions that saw the request of a WebSocket that did not connect yet learn that it stopped.
        client.pending_websockets.borrow_mut().clear();
        client.stop_lookup_web_requests(self);
        let waiting_websockets: Vec<u64> = client
            .websocket_cookie_requests
            .borrow()
            .keys()
            .chain(client.websocket_web_requests.borrow().keys())
            .copied()
            .collect();
        for websocket_id in waiting_websockets {
            client.forget_websocket_before_connecting(self, websocket_id);
        }
        let websockets = std::mem::take(&mut *client.websockets.borrow_mut());
        for websocket in websockets.values() {
            websocket.stop_web_request();
        }
        drop(websockets);
        client.cancel_aia_fetches(self);
        client.pending_known_hsts_host_lookups.borrow_mut().clear();
        client.pending_authentication_entry_lookups.borrow_mut().clear();
        // The Hub process only hears that the client is gone once the requests that other clients adopted are over.
        for prompt_id in client.pending_prompts_for_credentials.borrow_mut().drain() {
            self.post_to_control(request_server_control_client::messages::ClosePromptForCredentials {
                client_id,
                prompt_id,
            });
        }
        client.transport.close();

        if client.is_private {
            self.private_client_count.set(self.private_client_count.get() - 1);
            if self.private_client_count.get() == 0 {
                clear_aia_state(true);
                self.alternative_services.borrow_mut().clear(true);
            }
        }
    }

    pub fn uses_configured_dns_server(&self) -> bool {
        self.dns_settings.borrow().server_hostname.is_some()
    }

    /// Resolves the host of a proxy that is given by name, so that curl does not have to.
    pub async fn resolve_proxy_host(self: &Rc<Self>, proxy: Option<&Proxy>) -> Result<(), String> {
        let Some(proxy) = proxy.filter(|proxy| proxy_is_given_by_name(proxy)) else {
            return Ok(());
        };
        let host = String::from_utf8_lossy(&proxy.host).into_owned();

        // A proxy is always looked up with the system resolver, as curl would do, and never with a configured DNS
        // server. A proxy is often a local host that only the system resolver knows.
        let resolver = self
            .system_resolver
            .borrow_mut()
            .get_or_insert_with(|| Resolver::new(self, &DnsSettings::default()))
            .clone();
        let options = LookupOptions {
            query_aaaa_without_global_ipv6: true,
            ..LookupOptions::default()
        };
        let result = resolver.lookup(&host, options).await?;
        if !result.has_addresses() {
            return Err("The proxy's host has no addresses".to_owned());
        }

        let addresses: Vec<String> = result.addresses().iter().map(ToString::to_string).collect();
        self.proxy_resolve_entries
            .borrow_mut()
            .insert(proxy_key(proxy), build_curl_resolve_list(&addresses, &host, proxy.port));
        Ok(())
    }

    pub fn curl_resolve_entry_for_proxy(&self, proxy: Option<&Proxy>) -> Option<String> {
        let proxy = proxy.filter(|proxy| proxy_is_given_by_name(proxy))?;
        self.proxy_resolve_entries.borrow().get(&proxy_key(proxy)).cloned()
    }

    pub fn lookup_options(&self) -> LookupOptions {
        LookupOptions {
            validate_dnssec_locally: self.dns_settings.borrow().validate_dnssec_locally,
            ..LookupOptions::default()
        }
    }

    fn resolver_for(self: &Rc<Self>, is_private: bool) -> Rc<Resolver> {
        let shared_resolver = if is_private {
            &self.private_resolver
        } else {
            &self.default_resolver
        };
        if let Some(resolver) = shared_resolver.borrow().upgrade() {
            return resolver;
        }
        let resolver = Resolver::new(self, &self.dns_settings.borrow());
        *shared_resolver.borrow_mut() = Rc::downgrade(&resolver);
        resolver
    }

    fn reset_resolvers(&self) {
        for resolver in [&self.default_resolver, &self.private_resolver] {
            if let Some(resolver) = resolver.borrow().upgrade() {
                resolver.reset(&self.dns_settings.borrow());
            }
        }
    }

    /// Asks the UI process to look a name up with the system resolver. Returns the ID of the lookup and a receiver for
    /// its addresses and canonical name (`None` if the lookup failed), or `None` if the UI process is gone.
    pub fn resolve_with_system_resolver(
        &self,
        host: &str,
        ipv6: bool,
    ) -> Option<(u64, oneshot::Receiver<Option<SystemResolution>>)> {
        let resolution_id = self
            .next_system_resolution_id
            .replace(self.next_system_resolution_id.get() + 1);

        let is_sent = self.post_to_control(request_server_control_client::messages::ResolveHostWithSystemResolver {
            resolution_id,
            host: ByteString(host.as_bytes().to_vec()),
            ipv6,
        });
        if !is_sent {
            return None;
        }

        let (sender, receiver) = oneshot::channel();
        self.system_resolutions.borrow_mut().insert(resolution_id, sender);
        Some((resolution_id, receiver))
    }

    pub fn cancel_system_resolution(&self, resolution_id: u64) {
        if self.system_resolutions.borrow_mut().remove(&resolution_id).is_some() {
            self.cancelled_system_resolutions.borrow_mut().insert(resolution_id);
        }
    }
}

/// The addresses that the system resolver found for a name, and the canonical name that the aliases of the name lead
/// to, if it told it.
pub type SystemResolution = (Vec<IpAddr>, Option<String>);

/// Waits until the system asks the process to quit.
#[cfg(unix)]
async fn wait_until_asked_to_quit() {
    use tokio::signal::unix::{Signal, SignalKind, signal};

    let mut interrupted = signal(SignalKind::interrupt()).ok();
    let mut terminated = signal(SignalKind::terminate()).ok();
    let wait_for = async |signal: &mut Option<Signal>| match signal {
        Some(signal) => signal.recv().await,
        None => std::future::pending().await,
    };
    tokio::select! {
        _ = wait_for(&mut interrupted) => {}
        _ = wait_for(&mut terminated) => {}
    }
}

/// Waits until the system asks the process to quit.
#[cfg(windows)]
async fn wait_until_asked_to_quit() {
    if tokio::signal::ctrl_c().await.is_err() {
        std::future::pending::<()>().await;
    }
}

/// Serves the UI process at the other end of `control`, and the clients it connects, until all of them are gone.
pub async fn run(control: Transport, options: Options) {
    // NB: A transport handle travels as attachments, all of which have to fit in one message.
    const _: () = assert!(MAX_MESSAGE_ATTACHMENT_COUNT > 2);

    let (arrivals, mut received_arrivals) = unbounded_channel();
    let control = Arc::new(control);
    listen_for_arrivals(&control, arrivals.clone(), None);

    let mut dns_settings = DnsSettings::default();
    if options.is_test_mode {
        dns_settings.loopback_domains.push("test".to_owned());
    }

    let server = Rc::new_cyclic(|this| Server {
        control,
        is_control_open: Cell::new(true),
        arrivals,
        options,
        this: this.clone(),
        process_top_level_site: RefCell::default(),
        site_connections: RefCell::default(),
        disk_cache_size_report_timer: RefCell::default(),
        network_usage: NetworkUsageMonitor::default(),
        performance_timer: RefCell::default(),
        idle_memory_collection_timer: RefCell::default(),
        clients: RefCell::default(),
        transfer_leases: RefCell::default(),
        transfers: RefCell::default(),
        event_loop_watch: Rc::default(),
        next_cookie_request_id: Cell::new(0),
        web_request_interception: Cell::new(WebRequestInterception::default()),
        request_body_urls: RefCell::new(None),
        next_web_request_id: Cell::new(0),
        web_requests_awaiting_decision: RefCell::new(HashMap::new()),
        pending_response_body_filters: RefCell::default(),
        response_body_filters: RefCell::default(),
        next_response_storage_request_id: Cell::new(0),
        proxy_configuration: RefCell::default(),
        proxy_resolve_entries: RefCell::default(),
        system_resolver: RefCell::default(),
        alternative_services: RefCell::default(),
        private_client_count: Cell::new(0),
        dns_settings: RefCell::new(dns_settings),
        default_resolver: RefCell::default(),
        private_resolver: RefCell::default(),
        system_resolutions: RefCell::default(),
        cancelled_system_resolutions: RefCell::default(),
        next_system_resolution_id: Cell::new(0),
    });

    if let Some(disk_cache) = &server.options.disk_cache {
        let weak_server = Rc::downgrade(&server);
        disk_cache.set_on_estimated_size_change(Some(Box::new(move || {
            if let Some(server) = weak_server.upgrade() {
                server.report_disk_cache_size_later();
            }
        })));
        server.report_disk_cache_size_later();
    }

    if server.options.stats_log.is_some() {
        let weak_server = Rc::downgrade(&server);
        tokio::task::spawn_local(async move {
            let mut interval = tokio::time::interval(stats_log::SAMPLING_INTERVAL);
            loop {
                interval.tick().await;
                let Some(server) = weak_server.upgrade() else {
                    return;
                };
                if let Some(stats_log) = &server.options.stats_log {
                    stats_log.sample(|values| {
                        values.insert("requests.clients".to_owned(), server.clients.borrow().len().into());
                        values.insert(
                            "requests.transfer_leases".to_owned(),
                            server.transfer_leases.borrow().len().into(),
                        );
                    });
                }
            }
        });
    }

    let mut asked_to_quit = std::pin::pin!(wait_until_asked_to_quit());

    let mut taken_messages: HashMap<Option<i32>, TakenMessages> = HashMap::new();

    // NB: The service outlives the UI process's connection to it for as long as it has clients.
    while server.is_control_open.get() || !server.clients.borrow().is_empty() {
        let arrival = tokio::select! {
            arrival = received_arrivals.recv() => arrival,
            () = &mut asked_to_quit => None,
        };
        let Some(arrival) = arrival else {
            break;
        };

        let Some(client_id) = arrival.client_id else {
            for _ in 0..arrival.message_count {
                let Some(message) = taken_messages.entry(None).or_default().next(&server.control) else {
                    break;
                };
                let Some(message) = decode_message(&server.control, message, request_server_control::Message::decode)
                else {
                    // NB: The connection is closed over a message that cannot be read, so the ones after it are not
                    //     acted on either.
                    taken_messages.remove(&None);
                    break;
                };
                server.handle_control_message(message);
            }
            if arrival.is_over {
                taken_messages.remove(&None);
                server.is_control_open.set(false);
                server.disconnect_response_body_filters();
                server.set_performance_monitor_enabled(false);
                // Lookups that are still waiting on the UI process will never be answered.
                server.system_resolutions.borrow_mut().clear();
            }
            continue;
        };

        for _ in 0..arrival.message_count {
            // NB: Handling a message may disconnect its client, in which case the rest of its messages are dropped.
            let client = server.clients.borrow().get(&client_id).cloned();
            let Some(client) = client else {
                break;
            };
            let Some(message) = taken_messages
                .entry(Some(client_id))
                .or_default()
                .next(&client.transport)
            else {
                break;
            };
            match decode_message(&client.transport, message, request_server::Message::decode) {
                Some(message) => server.handle_client_message(client.clone(), message),
                None => client.has_misbehaved.set(true),
            }
            if client.has_misbehaved.get() {
                taken_messages.remove(&Some(client_id));
                server.client_disconnected(client_id);
                break;
            }
        }
        if arrival.is_over {
            taken_messages.remove(&Some(client_id));
            server.client_disconnected(client_id);
        }
    }

    // NB: Requests hold the server, which holds the clients that hold the requests, so nothing still in flight is
    //     dropped unless its client is disconnected. Dropping is what removes the temporary file of a cache entry that
    //     was still being written.
    let client_ids: Vec<i32> = server.clients.borrow().keys().copied().collect();
    for client_id in client_ids {
        server.client_disconnected(client_id);
    }
}
