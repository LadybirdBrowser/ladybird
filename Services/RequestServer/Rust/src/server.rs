/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The service itself: the connection to the UI process that controls it, and the connections to the processes that
//! make requests through it.

use core::ffi::{c_int, c_long};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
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
use libipc_rust::transport::Transport;
use libipc_rust::wire::{ByteString, Utf16String};
use libipc_rust::{Arrival, Connection, EndpointMessage, MAX_MESSAGE_ATTACHMENT_COUNT, Misbehavior, Reply};
use liburl_rust::{BasicParseOptions, Url};
use libwebcommon_rust::web_extensions::match_pattern::MatchPatternSet;
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};
use tokio::sync::{oneshot, watch};

use crate::aia::clear_aia_state;
use crate::alternative_services::AlternativeServiceCache;
use crate::certificate_exceptions::add_certificate_exception;
use crate::client::{Client, PendingWebSocket, WebSocketProxyChoice, post};
use crate::curl::Multi;
use crate::curl_sys::CURL;
use crate::debug::{REQUESTSERVER_DEBUG, REQUESTSERVER_WIRE_DEBUG};
use crate::dns::{self, DnsSettings, Resolver};
use crate::ipc_types::{
    HTTP_Cookie_IncludeCredentials, HTTP_Cookie_PartitionContext, HTTP_Cookie_SameSiteContext,
    HTTP_Cookie_SameSiteStatus, HTTP_Header, HTTP_NetworkIsolationKey, HTTP_Proxy, HTTP_Proxy_Type,
    RequestServer_IsPrivate, RequestServer_SiteBinding, RequestServer_SiteGrant, Requests_CacheAccessBucket,
    Requests_CacheSizes, Requests_ExportedRequest, Requests_NetworkError, Requests_RequestTimingInfo, URL_URL,
    request_client,
    request_server::{self, messages},
    request_server_control::{self, messages as control},
    request_server_control_client,
};
use crate::network_usage::NetworkUsageMonitor;
use crate::request::{
    FetchParameters, Request, RequestRef, RequestType, TransferLeaseKey, WebRequestDecision, WebRequestHints,
    WebRequestInterception, build_curl_resolve_list,
};
use crate::resource_substitution::ResourceSubstitutionMap;
use crate::response_body_filter::{FilterFailure, OriginalBodyCopyBudget};
use crate::stats_log::{self, StatsLog};
use crate::websocket::{CookieContext, WebSocket};
use crate::websocket_web_request::{WebSocketWebRequest, WebSocketWebRequestStep};
use crate::wire_log::EventLoopWatch;
use libwebsocket_rust::{Error as WebSocketError, ReadyState};

/// How long after the size of the disk cache changes the UI process is told of it.
const DISK_CACHE_SIZE_REPORT_DELAY: std::time::Duration = std::time::Duration::from_secs(2);

/// How often the UI process is told how many bytes went over the network, while it monitors performance.
const NETWORK_USAGE_REPORT_INTERVAL: std::time::Duration = std::time::Duration::from_millis(500);

const IDLE_MEMORY_COLLECTION_DELAY: std::time::Duration = std::time::Duration::from_secs(1);

const MAX_WEBSOCKETS_PER_CLIENT: usize = 256;
const MAX_WEBSOCKETS: usize = 1024;

/// A control frame's payload has at most 125 bytes, and a Close frame's starts with the 2 bytes of the status code.
// https://datatracker.ietf.org/doc/html/rfc6455#section-5.5
pub const MAXIMUM_CLOSE_REASON_SIZE: usize = 123;

/// How much RequestServer holds of what WebSockets still have to send when their clients can't wait for that.
const MAXIMUM_FINISHING_WEBSOCKET_SIZE: u64 = 256 * 1024 * 1024;
/// One page must not keep others from sending the rest of theirs, nor one frame the page that it is in.
const MAXIMUM_FINISHING_WEBSOCKET_SIZE_PER_TOP_LEVEL_SITE: u64 = 64 * 1024 * 1024;
pub const MAXIMUM_FINISHING_WEBSOCKET_SIZE_PER_SITE: u64 = 32 * 1024 * 1024;
/// Each WebSocket counts as at least this much, which limits how many there are.
const MINIMUM_FINISHING_WEBSOCKET_SIZE: u64 = 128 * 1024;
const MAXIMUM_CONNECTIONS_PER_HOST: c_long = 6;

/// The certificates of the system, which the UI process sends.
#[derive(Clone, Copy, PartialEq, Eq)]
enum SystemCertificates {
    Awaited,
    Arrived,
    /// The UI process couldn't read the store of the roots.
    Unavailable,
}

pub struct Options {
    /// Where statistics about the process are logged, if anywhere.
    pub stats_log: Option<StatsLog>,
    /// Where responses are stored for later, if anywhere.
    pub disk_cache: Option<DiskCache>,
    /// A configured cache that could not be opened can still have responses on disk.
    pub disk_cache_initialization_failed: bool,
    /// A file of certificates to trust in place of the system's.
    pub certificate_path: Option<CString>,
    /// Whether names under the "test" top-level domain are this machine.
    pub is_test_mode: bool,
    /// Whether the UI process sends the certificates of the system, which connections then wait for.
    pub waits_for_system_certificates: bool,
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

// Handing a request from one client to another takes messages on three connections. Dispatch their arrivals in
// order so the request is adopted before its previous owner releases it.
enum Incoming {
    Control(Arrival),
    Client(i32, Arrival),
}

/// Keeps a request around after it finishes, so that another client can adopt it.
struct TransferLease {
    /// The client that has the request now, and what it calls the request.
    owner: Rc<Client>,
    request_id: u64,
    adopter: Option<RequestAdopter>,
}

#[derive(Clone, Copy)]
struct RequestAdopter {
    client_id: i32,
    body_only: bool,
}

/// The owner of an easy handle that libcurl is working on.
pub enum Transfer {
    Request(Weak<RefCell<Request>>),
    /// A fetch of an intermediate certificate that the client makes for its requests.
    AiaFetch(Weak<Client>),
    WebSocket(Weak<WebSocket>),
}

pub struct HttpConnections {
    pub with_credentials: Rc<Multi>,
    pub without_credentials: Rc<Multi>,
}

pub struct Server {
    pub control: Arc<Connection<request_server_control::Endpoint, request_server_control_client::Endpoint>>,
    // The control connection stays live until its disconnect reaches the front of the arrival queue.
    is_control_open: Cell<bool>,
    arrivals: UnboundedSender<Incoming>,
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
    /// The WebSockets of clients that are gone, which still write what they took from them and close.
    websockets_without_client: RefCell<Vec<Rc<WebSocket>>>,
    finishing_websocket_sizes: RefCell<HashMap<Option<WebSocketSite>, u64>>,

    /// What libcurl is working on, by easy handle.
    transfers: RefCell<HashMap<*mut CURL, Transfer>>,
    /// Logs stalls between the events that the service handles.
    pub event_loop_watch: Rc<EventLoopWatch>,

    web_request_interception: Cell<WebRequestInterception>,
    observed_urls: RefCell<Option<MatchPatternSet>>,
    /// The URLs of the requests whose body goes along with the start of the request, if any.
    request_body_urls: RefCell<Option<MatchPatternSet>>,
    /// The URLs that proxy.onRequest listeners of extensions may choose the proxies for, if any.
    proxied_urls: RefCell<Option<ProxiedUrls>>,
    next_web_request_id: Cell<u64>,
    /// The requests whose response bodies the UI process filters, by filter ID.
    response_body_filters: RefCell<HashMap<u64, Weak<RefCell<Request>>>>,

    pub proxy_configuration: RefCell<ProxyConfiguration>,
    /// The CURLOPT_RESOLVE entry of each proxy that is given by name, keyed by host and port.
    proxy_resolve_entries: RefCell<HashMap<String, String>>,
    system_certificates: watch::Sender<SystemCertificates>,
    system_certificates_message_count: Cell<u64>,
    /// Resolves the names of proxies with the system resolver.
    system_resolver: RefCell<Option<Rc<Resolver>>>,

    pub alternative_services: RefCell<AlternativeServiceCache>,
    private_client_count: Cell<usize>,

    dns_settings: RefCell<DnsSettings>,
    /// The resolvers that clients share. Private clients have their own, so that what they looked up is forgotten once
    /// the last of them is gone.
    default_resolver: RefCell<Weak<Resolver>>,
    private_resolver: RefCell<Weak<Resolver>>,
}

/// The URLs that proxy.onRequest listeners of extensions may choose the proxies for.
enum ProxiedUrls {
    Matching(MatchPatternSet),
    /// What the UI process sent cannot be told apart, so each request asks, as none may go around its proxy.
    All,
}

pub fn to_proxy(proxy: HTTP_Proxy) -> Proxy {
    Proxy {
        kind: match proxy.r#type {
            HTTP_Proxy_Type::HTTP => ProxyType::Http,
            HTTP_Proxy_Type::HTTPS => ProxyType::Https,
            HTTP_Proxy_Type::SOCKS4 => ProxyType::Socks4,
            HTTP_Proxy_Type::SOCKS4A => ProxyType::Socks4a,
            HTTP_Proxy_Type::SOCKS5 => ProxyType::Socks5,
            HTTP_Proxy_Type::SOCKS5Hostname => ProxyType::Socks5Hostname,
        },
        host: proxy.host.0,
        port: proxy.port,
        userinfo: proxy.userinfo.0,
    }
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

#[derive(Clone, PartialEq, Eq, Hash)]
pub struct WebSocketSite {
    top_level_site: Utf16String,
    frame_site: Option<Utf16String>,
}

/// Lasts until the WebSocket is done, however it ends.
pub struct FinishingWebSocketReservation {
    server: Rc<Server>,
    site: Option<WebSocketSite>,
    size: u64,
}

impl Drop for FinishingWebSocketReservation {
    fn drop(&mut self) {
        let mut sizes = self.server.finishing_websocket_sizes.borrow_mut();
        if let Some(size_of_site) = sizes.get_mut(&self.site) {
            *size_of_site -= self.size;
            if *size_of_site == 0 {
                sizes.remove(&self.site);
            }
        }
    }
}

impl Server {
    pub fn has_control_connection(&self) -> bool {
        self.is_control_open.get()
    }

    /// Sends a message to the UI process. Returns false if the UI process is gone.
    pub fn post_to_control(
        &self,
        message: impl EndpointMessage<Endpoint = request_server_control_client::Endpoint>,
    ) -> bool {
        if !self.has_control_connection() {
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

    fn set_performance_monitoring(&self, is_enabled: bool) {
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

    pub fn web_request_interception(&self, url: &Url) -> WebRequestInterception {
        let events = self.web_request_interception.get();
        if (events.before_request || events.before_send_headers || events.headers_received || events.finished)
            && self
                .observed_urls
                .borrow()
                .as_ref()
                .is_some_and(|patterns| !patterns.matches(url))
        {
            return WebRequestInterception::default();
        }
        events
    }

    pub fn websocket_interception(&self, url: &URL_URL) -> WebRequestInterception {
        if self.observed_urls.borrow().is_none() {
            return self.web_request_interception.get();
        }
        parse_url(url).map_or_else(WebRequestInterception::default, |url| {
            self.web_request_interception(&url)
        })
    }

    /// Whether the body of a request for the URL goes along with the start of the request.
    pub fn wants_request_body_of(&self, url: &Url) -> bool {
        self.request_body_urls
            .borrow()
            .as_ref()
            .is_some_and(|patterns| patterns.matches(url))
    }

    /// Whether an extension may choose the proxies of a request for the URL.
    pub fn extensions_may_choose_proxy_for(&self, url: &Url) -> bool {
        match &*self.proxied_urls.borrow() {
            None => false,
            Some(ProxiedUrls::All) => true,
            Some(ProxiedUrls::Matching(patterns)) => patterns.matches(url),
        }
    }

    /// Whether an extension may choose the proxies of a request to the host, which then nothing else may look up.
    pub fn extensions_may_choose_proxy_for_host(&self, host: &str) -> bool {
        match &*self.proxied_urls.borrow() {
            None => false,
            Some(ProxiedUrls::All) => true,
            Some(ProxiedUrls::Matching(patterns)) => ["http", "https", "ws", "wss"].iter().any(|scheme| {
                liburl_rust::basic_parse(&format!("{scheme}://{host}/"), BasicParseOptions::new())
                    .is_none_or(|url| patterns.grants_host_on_any_port(&url))
            }),
        }
    }

    /// The IDs start at 1, as 0 names no decision.
    pub fn allocate_web_request_id(&self) -> u64 {
        let id = self.next_web_request_id.get() + 1;
        self.next_web_request_id.set(id);
        id
    }

    pub fn check_web_request_decision(&self, decision: WebRequestDecision) -> WebRequestDecision {
        if let Some(id) = decision.response_body_filter_id
            && self.response_body_filters.borrow().contains_key(&id)
        {
            self.control.close();
            return WebRequestDecision::default();
        }
        decision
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
        let requests: Vec<_> = self.response_body_filters.borrow().values().cloned().collect();
        for request in requests.iter().filter_map(Weak::upgrade) {
            request.borrow_mut().disconnect_response_body_filter();
        }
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
}

impl request_server_control::Handler for Rc<Server> {
    fn set_top_level_site(&mut self, message: control::SetTopLevelSite) -> Result<(), Misbehavior> {
        // The site decides which requests and cache entries the process's clients may use, so it can't change
        // once set, or arrive after a client that would have run without it.
        if self.process_top_level_site.borrow().is_some() || !self.clients.borrow().is_empty() {
            return Err(Misbehavior(
                "set_top_level_site: the site must be set once, before any client connects",
            ));
        }
        *self.process_top_level_site.borrow_mut() = Some(message.top_level_site);
        Ok(())
    }

    fn set_system_certificates(&mut self, message: control::SetSystemCertificates) -> Result<(), Misbehavior> {
        let message_count = self.system_certificates_message_count.get() + 1;
        self.system_certificates_message_count.set(message_count);
        let knows_all_restrictions = message.knows_all_restrictions;
        let this = self.this.clone();
        #[cfg(windows)]
        let ders_and_uses = |certificates: Vec<crate::ipc_types::RequestServer_SystemCertificate>| {
            let certificates = certificates.into_iter();
            certificates
                .map(|certificate| (certificate.der, certificate.is_trusted_for_servers))
                .collect()
        };
        tokio::task::spawn_local(async move {
            #[cfg(windows)]
            let certificates = crate::tls::parse_certificates_of_system(crate::tls::WindowsCertificates {
                roots: ders_and_uses(message.roots),
                intermediates: ders_and_uses(message.intermediates),
                disallowed: message.disallowed.into_iter().collect(),
                knows_all_restrictions,
            })
            .await;
            #[cfg(not(windows))]
            let has_no_roots = message.roots.is_empty();

            // Newer certificates may have arrived, and been parsed first.
            if let Some(server) = this.upgrade()
                && server.system_certificates_message_count.get() == message_count
            {
                #[cfg(windows)]
                if let Some(certificates) = certificates {
                    crate::tls::set_certificates_of_system(certificates);
                }
                #[cfg(windows)]
                let has_no_roots = crate::tls::has_no_roots();
                server
                    .system_certificates
                    .send_replace(if has_no_roots && !knows_all_restrictions {
                        SystemCertificates::Unavailable
                    } else {
                        SystemCertificates::Arrived
                    });
            }
        });
        Ok(())
    }

    fn connect_new_client(
        &mut self,
        new_client: control::ConnectNewClient,
        reply: Reply<control::ConnectNewClientResponse>,
    ) -> Result<(), Misbehavior> {
        let client_id = new_client.client_id;
        if self.clients.borrow().contains_key(&client_id) {
            return Err(Misbehavior("The ID of the new client is in use"));
        }
        let transport = new_client.client.into_transport().map_err(|error| {
            ak::warnln!("RequestServer: Failed to take up the channel of a client: {error}");
            Misbehavior("Could not connect a new client")
        })?;
        // NB: Every WebSocket needs a connection of its own, so their multi handle has no per-host limit.
        let connections = self
            .make_http_connections()
            .ok_or(Misbehavior("Could not create HTTP connections"))?;
        let websocket_multi = self
            .make_multi(0)
            .ok_or(Misbehavior("Could not create the WebSocket multi handle"))?;
        let arrivals = self.arrivals.clone();
        let is_private = new_client.is_private == RequestServer_IsPrivate::Yes;
        if is_private {
            self.private_client_count.set(self.private_client_count.get() + 1);
        }
        let client = Client::new(
            client_id,
            transport,
            move |arrival| {
                let _ = arrivals.send(Incoming::Client(client_id, arrival));
            },
            new_client.site_binding,
            is_private,
            connections,
            websocket_multi,
            self.resolver_for(is_private),
            self.this.clone(),
        );
        for site in new_client.sites {
            self.grant_site(&client, site);
        }
        self.clients.borrow_mut().insert(client_id, client);
        reply.send(control::ConnectNewClientResponse);
        Ok(())
    }

    fn bind_client_to_site(
        &mut self,
        binding: control::BindClientToSite,
    ) -> Result<control::BindClientToSiteResponse, Misbehavior> {
        // A client that has disconnected meanwhile needs no binding.
        if let Some(client) = self.clients.borrow().get(&binding.client_id) {
            self.grant_site(client, binding.site);
        }
        Ok(control::BindClientToSiteResponse)
    }

    fn trust_certificate(
        &mut self,
        message: control::TrustCertificate,
    ) -> Result<control::TrustCertificateResponse, Misbehavior> {
        add_certificate_exception(
            &String::from_utf8_lossy(&message.host.0),
            message.port,
            String::from_utf8_lossy(&message.fingerprint.0).into_owned(),
            message.errors,
            String::from_utf8_lossy(&message.error_details.0).into_owned(),
        );
        Ok(control::TrustCertificateResponse)
    }

    fn designate_request_adopter(
        &mut self,
        designation: control::DesignateRequestAdopter,
        reply: Reply<control::DesignateRequestAdopterResponse>,
    ) -> Result<(), Misbehavior> {
        let key = (designation.source_client_id, designation.source_request_id);
        if let Some(lease) = self.transfer_leases.borrow_mut().get_mut(&key)
            && self.clients.borrow().contains_key(&designation.adopter_client_id)
        {
            lease.adopter = Some(RequestAdopter {
                client_id: designation.adopter_client_id,
                body_only: designation.body_only,
            });
        }
        reply.send(control::DesignateRequestAdopterResponse);
        Ok(())
    }

    fn read_response_body_prefix(
        &mut self,
        read: control::ReadResponseBodyPrefix,
        reply: Reply<control::ReadResponseBodyPrefixResponse>,
    ) -> Result<(), Misbehavior> {
        let request = self
            .transfer_leases
            .borrow()
            .get(&(read.source_client_id, read.source_request_id))
            .and_then(|lease| lease.owner.requests.borrow().get(&lease.request_id).cloned());
        match request {
            Some(request) => request
                .borrow_mut()
                .read_response_body_prefix(read.byte_count as usize, reply),
            None => reply.send(control::ReadResponseBodyPrefixResponse {
                prefix: None,
                timing_info: None,
            }),
        }
        Ok(())
    }

    fn set_proxy_configuration(&mut self, message: control::SetProxyConfiguration) -> Result<(), Misbehavior> {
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

    fn detect_dns_server(
        &mut self,
        message: control::DetectDnsServer,
        reply: Reply<control::DetectDnsServerResponse>,
    ) -> Result<(), Misbehavior> {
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
            reply.send(control::DetectDnsServerResponse {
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

    fn remove_cache_entries_accessed_since(
        &mut self,
        message: control::RemoveCacheEntriesAccessedSince,
        reply: Reply<control::RemoveCacheEntriesAccessedSinceResponse>,
    ) -> Result<(), Misbehavior> {
        let success = match &self.options.disk_cache {
            Some(cache) => cache.remove_entries_accessed_since(message.since).is_ok(),
            None => !self.options.disk_cache_initialization_failed,
        };
        self.alternative_services
            .borrow_mut()
            .remove_entries_received_since(message.since);
        reply.send(control::RemoveCacheEntriesAccessedSinceResponse { success });
        Ok(())
    }

    fn set_web_request_interception(
        &mut self,
        message: control::SetWebRequestInterception,
    ) -> Result<control::SetWebRequestInterceptionResponse, Misbehavior> {
        self.web_request_interception.set(WebRequestInterception {
            before_request: message.before_request,
            before_send_headers: message.before_send_headers,
            headers_received: message.headers_received,
            finished: message.finished,
        });
        // A filter that can't represent the whole list must still send every possible match to the Hub.
        let observed = &message.observed_url_patterns;
        *self.observed_urls.borrow_mut() = if observed.is_empty() {
            None
        } else {
            MatchPatternSet::parse(observed.iter().map(|pattern| pattern.as_str().unwrap_or("<all_urls>"))).ok()
        };
        // NB: A list that does not parse matches nothing, so that no body is copied that nothing asked for.
        let patterns: Vec<&str> = message
            .request_body_url_patterns
            .iter()
            .filter_map(|pattern| pattern.as_str().ok())
            .collect();
        *self.request_body_urls.borrow_mut() = (!patterns.is_empty())
            .then(|| MatchPatternSet::parse(patterns).ok())
            .flatten();
        let proxied = &message.proxy_url_patterns;
        *self.proxied_urls.borrow_mut() = (!proxied.is_empty()).then(|| {
            let patterns: Result<Vec<&str>, _> = proxied.iter().map(|pattern| pattern.as_str()).collect();
            patterns
                .ok()
                .and_then(|patterns| MatchPatternSet::parse(patterns).ok())
                .map_or(ProxiedUrls::All, ProxiedUrls::Matching)
        });
        Ok(control::SetWebRequestInterceptionResponse)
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

    fn set_disk_cache_settings(&mut self, message: control::SetDiskCacheSettings) -> Result<(), Misbehavior> {
        if let Some(disk_cache) = &self.options.disk_cache {
            disk_cache.set_maximum_disk_cache_size(message.disk_cache_settings.maximum_size);
        }
        Ok(())
    }

    fn estimate_cache_size_accessed_since(
        &mut self,
        message: control::EstimateCacheSizeAccessedSince,
        reply: Reply<control::EstimateCacheSizeAccessedSinceResponse>,
    ) -> Result<(), Misbehavior> {
        let sizes = self
            .options
            .disk_cache
            .as_ref()
            .map(|disk_cache| disk_cache.estimate_cache_size_accessed_since(message.since))
            .unwrap_or_default();
        reply.send(control::EstimateCacheSizeAccessedSinceResponse {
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
        reply: Reply<control::RetrieveCacheAccessProfileResponse>,
    ) -> Result<(), Misbehavior> {
        let buckets = self
            .options
            .disk_cache
            .as_ref()
            .map(|disk_cache| disk_cache.access_profile(message.granularity))
            .unwrap_or_default();
        reply.send(control::RetrieveCacheAccessProfileResponse {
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
        // No certificates will arrive anymore, but clients can outlive this connection.
        self.system_certificates.send_if_modified(|state| {
            let is_awaited = *state == SystemCertificates::Awaited;
            if is_awaited {
                *state = SystemCertificates::Unavailable;
            }
            is_awaited
        });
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
                proxy_choice_context: None,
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
            let (owner, current_request_id, adopter) = {
                let leases = server.transfer_leases.borrow();
                let lease = leases.get(&key)?;
                (lease.owner.clone(), lease.request_id, lease.adopter)
            };

            // The UI process adopts from the owner it names, or from the lease's owner when it names the client it
            // designated, which has not adopted it. A bound client adopts only what it was designated for.
            let may_adopt = if client.site_binding == RequestServer_SiteBinding::Unrestricted {
                request.owner_client_id.is_some_and(|owner_client_id| {
                    owner_client_id == owner.id || adopter.is_some_and(|a| a.client_id == owner_client_id)
                })
            } else {
                adopter.is_some_and(|a| a.client_id == client.id)
            };
            let body_only = adopter.is_some_and(|a| a.client_id == client.id && a.body_only);
            if !may_adopt || (body_only && request.preserve_transfer_lease) {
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
                    adopted_request.transfer_to_client(client, target_request_id, transfer_lease_to_preserve, body_only)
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
                let mut leases = server.transfer_leases.borrow_mut();
                if request.preserve_transfer_lease {
                    if let Some(lease) = leases.get_mut(&key) {
                        lease.owner = client.clone();
                        lease.request_id = target_request_id;
                        lease.adopter = None;
                    }
                } else {
                    leases.remove(&key);
                }
            }

            if is_complete && !request.preserve_transfer_lease {
                client.remove_completed_request_later(target_request_id, RequestType::Fetch);
            }
            Some(())
        };

        if adopt().is_none() {
            ak::warnln!(
                "RequestServer: Client {} can't adopt request {} of client {}",
                client.id,
                request.source_request_id,
                request.source_client_id
            );
            client.post(failed_request(target_request_id, Requests_NetworkError::Unknown));
        }
        Ok(())
    }

    fn release_request_transfer_lease(
        &mut self,
        request: messages::ReleaseRequestTransferLease,
    ) -> Result<(), Misbehavior> {
        let Self { server, client } = self;
        let key = (request.source_client_id, request.source_request_id);
        let request_id = match server.transfer_leases.borrow().get(&key) {
            Some(lease) if Rc::ptr_eq(&lease.owner, client) => lease.request_id,
            _ => return Ok(()),
        };
        server.transfer_leases.borrow_mut().remove(&key);

        let request = client.requests.borrow().get(&request_id).cloned();
        if let Some(request) = request {
            let mut request = request.borrow_mut();
            request.release_transfer_lease();
            if request.is_complete() {
                client.remove_completed_request_later(request_id, RequestType::Fetch);
            }
        }
        Ok(())
    }

    fn stop_request(&mut self, message: messages::StopRequest) -> Result<(), Misbehavior> {
        let Self { server, client } = self;
        let request = client.requests.borrow_mut().remove(&message.request_id);
        // NB: A request that another client adopted goes on.
        if let Some(request) = request.as_ref().filter(|request| Rc::strong_count(request) == 1) {
            request
                .borrow_mut()
                .report_web_request_stopped(message.follows_redirect);
        }
        if let Some(transfer_lease) = request.as_ref().and_then(|request| request.borrow().transfer_lease()) {
            server.transfer_leases.borrow_mut().remove(&transfer_lease);
        }
        Ok(())
    }

    fn export_request(
        &mut self,
        message: messages::ExportRequest,
    ) -> Result<messages::ExportRequestResponse, Misbehavior> {
        let Self { server, client } = self;
        if client.site_binding != RequestServer_SiteBinding::Unrestricted {
            return Err(Misbehavior("export of a request by a bound client"));
        }
        let exported_request = server.export_request(client, message.request_id);
        Ok(messages::ExportRequestResponse { exported_request })
    }

    fn import_request(&mut self, message: messages::ImportRequest) -> Result<(), Misbehavior> {
        let Self { server, client } = self;
        if client.site_binding != RequestServer_SiteBinding::Unrestricted {
            return Err(Misbehavior("import of a request by a bound client"));
        }
        let request_id = message.request_id;
        if server.is_live_request_id(client, request_id) {
            return Err(Misbehavior("reused live request ID"));
        }
        let Some(url) = parse_url(&message.exported_request.url) else {
            return Err(Misbehavior("import of a request with an invalid URL"));
        };

        let transfer_lease = message
            .create_transfer_lease
            .then(|| server.create_transfer_lease(client, request_id));

        let request = Request::import(
            server,
            client,
            request_id,
            url,
            message.exported_request,
            transfer_lease,
        );
        client.requests.borrow_mut().insert(request_id, request);
        Ok(())
    }

    fn ensure_connection(&mut self, request: messages::EnsureConnection) -> Result<(), Misbehavior> {
        let Self { server, client } = self;
        if server.is_live_request_id(client, request.request_id) {
            return Err(Misbehavior("reused live request ID"));
        }
        let Some(url) = parse_url(&request.url).filter(is_fetchable_url) else {
            return Ok(());
        };
        let connect_request = Request::connect(
            server,
            client,
            request.request_id,
            url,
            request.url,
            request.cache_level,
            request.include_credentials,
        );
        server.keep_request(client, request.request_id, connect_request);
        Ok(())
    }

    fn probe_host(
        &mut self,
        request: messages::ProbeHost,
        reply: Reply<messages::ProbeHostResponse>,
    ) -> Result<(), Misbehavior> {
        self.server.probe_host(&self.client, request, reply);
        Ok(())
    }

    fn resolve_host(
        &mut self,
        request: messages::ResolveHost,
        reply: Reply<messages::ResolveHostResponse>,
    ) -> Result<(), Misbehavior> {
        let Self { server, client } = self;
        let resolver = client.resolver.clone();
        let server = server.clone();
        tokio::task::spawn_local(async move {
            if !request.cache_only {
                server.wait_for_newest_system_certificates().await;
            }
            let options = LookupOptions {
                cache_only: request.cache_only,
                bypass_cache: request.bypass_cache,
                ..server.lookup_options()
            };
            // Whatever connects to the host would bypass a proxy, and a proxy that resolves names would never see
            // this lookup, so nothing is looked up while one is configured. A lookup in the cache only sends
            // nothing, so it is answered then too.
            let is_proxied = !server.proxy_configuration.borrow().is_empty() && !options.cache_only;
            let host = String::from_utf8(request.host.0)
                .ok()
                .filter(|host| !is_proxied && !host.is_empty() && host.len() <= 253)
                .filter(|host| options.cache_only || !server.extensions_may_choose_proxy_for_host(host));
            // NB: The canonical name is the one that the aliases of the host lead to, or the host itself.
            let (addresses, canonical_name) = match host {
                Some(host) => match resolver.lookup(&host, options).await {
                    Ok(result) => {
                        let name = result.canonical_name().to_string();
                        (result.addresses(), name.strip_suffix('.').unwrap_or(&name).to_owned())
                    }
                    Err(_) => (Vec::new(), host),
                },
                None => (Vec::new(), String::new()),
            };
            reply.send(messages::ResolveHostResponse {
                addresses: addresses
                    .into_iter()
                    .map(|address| ByteString(address.to_string().into_bytes()))
                    .collect(),
                canonical_name: ByteString(canonical_name.into_bytes()),
            });
        });
        Ok(())
    }

    fn look_up_known_hsts_host(
        &mut self,
        request: messages::LookUpKnownHstsHost,
        reply: Reply<messages::LookUpKnownHstsHostResponse>,
    ) -> Result<(), Misbehavior> {
        let Self { server, client } = self;
        if !server.has_control_connection() {
            reply.send(messages::LookUpKnownHstsHostResponse { is_known: true });
            return Ok(());
        }
        let _ = server.control.call(
            request_server_control_client::messages::LookUpKnownHstsHost {
                client_id: client.id,
                host: request.host,
            },
            move |response| {
                reply.send(messages::LookUpKnownHstsHostResponse {
                    is_known: response.map_or(true, |answer| answer.is_known),
                });
            },
        );
        Ok(())
    }

    fn look_up_authentication_entry(
        &mut self,
        mut request: messages::LookUpAuthenticationEntry,
        reply: Reply<messages::LookUpAuthenticationEntryResponse>,
    ) -> Result<(), Misbehavior> {
        let Self { server, client } = self;
        if !is_http_url(&request.url) {
            return Err(Misbehavior(
                "looked up an authentication entry for a URL that is not an HTTP(S) URL",
            ));
        }
        if !server.has_control_connection()
            || !server.may_use_credentials_under(client, request.network_isolation_key.as_mut())
        {
            reply.send(messages::LookUpAuthenticationEntryResponse { entry_id: None });
            return Ok(());
        }
        let _ = server.control.call(
            request_server_control_client::messages::LookUpAuthenticationEntry {
                client_id: client.id,
                url: request.url,
                partition_context: cookie_partition_context(request.network_isolation_key.as_ref()),
                realm: request.realm,
            },
            move |response| {
                reply.send(messages::LookUpAuthenticationEntryResponse {
                    entry_id: response.ok().and_then(|answer| answer.entry_id),
                });
            },
        );
        Ok(())
    }

    fn prompt_for_credentials(
        &mut self,
        mut request: messages::PromptForCredentials,
        reply: Reply<messages::PromptForCredentialsResponse>,
    ) -> Result<(), Misbehavior> {
        let Self { server, client } = self;
        if !is_http_url(&request.url) {
            return Err(Misbehavior(
                "prompted for the credentials of a URL that is not an HTTP(S) URL",
            ));
        }
        if !server.has_control_connection()
            || !server.may_use_credentials_under(client, request.network_isolation_key.as_mut())
        {
            reply.send(messages::PromptForCredentialsResponse { entry_id: None });
            return Ok(());
        }
        // A client that cancels its request, or goes, has the UI process close the prompt.
        let call = Rc::new(Cell::new(None));
        reply.on_cancelled_local({
            let call = Rc::clone(&call);
            let control = Arc::clone(&server.control);
            move || {
                if let Some(call) = call.get() {
                    control.cancel_call(call);
                }
            }
        });
        let request = request_server_control_client::messages::PromptForCredentials {
            client_id: client.id,
            page_id: request.page_id,
            url: request.url,
            partition_context: cookie_partition_context(request.network_isolation_key.as_ref()),
            realm: request.realm,
        };
        let sent = server.control.call_local(request, move |response| {
            reply.send(messages::PromptForCredentialsResponse {
                entry_id: response.ok().and_then(|answer| answer.entry_id),
            });
        });
        call.set(sent.ok());
        Ok(())
    }

    fn store_url_credentials(&mut self, mut request: messages::StoreUrlCredentials) -> Result<(), Misbehavior> {
        let Self { server, client } = self;
        if !is_http_url(&request.url) {
            return Err(Misbehavior(
                "stored the credentials of a URL that is not an HTTP(S) URL",
            ));
        }
        if !server.may_use_credentials_under(client, request.network_isolation_key.as_mut()) {
            return Ok(());
        }
        server.post_to_control(request_server_control_client::messages::StoreUrlCredentials {
            client_id: client.id,
            url: request.url,
            partition_context: cookie_partition_context(request.network_isolation_key.as_ref()),
            realm: request.realm,
        });
        Ok(())
    }

    fn websocket_connect(&mut self, connect: messages::WebsocketConnect) -> Result<(), Misbehavior> {
        let Self { server, client } = self;
        let websocket_id = connect.websocket_id;

        // NB: A WebSocket that was closed while its hosts were looked up keeps its ID until the lookup ends.
        if client.pending_websockets.borrow().contains_key(&websocket_id)
            || client.websockets.borrow().contains_key(&websocket_id)
            || client
                .websocket_lookup_web_requests
                .borrow()
                .contains_key(&websocket_id)
        {
            return Err(Misbehavior("reused live WebSocket ID"));
        }

        // The origin, protocols and extensions all become header values in the handshake.
        if !are_valid_headers(&connect.additional_request_headers)
            || !is_header_value(&connect.origin.0)
            || !connect.protocols.iter().all(|protocol| is_header_value(&protocol.0))
            || !connect.extensions.iter().all(|extension| is_header_value(&extension.0))
        {
            return Err(Misbehavior("invalid WebSocket handshake header"));
        }

        let fail = || {
            client.fail_websocket(websocket_id, WebSocketError::CouldNotEstablishConnection);
            Ok(())
        };

        if !connect.web_request_type.0.is_empty() && connect.web_request_type.0 != b"websocket" {
            return Err(Misbehavior("invalid webRequest type of a WebSocket"));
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
        let total_websocket_count: usize = server
            .clients
            .borrow()
            .values()
            .map(|client| client.websocket_count())
            .sum::<usize>()
            + server.websockets_without_client.borrow().len();
        if client.websocket_count() >= MAX_WEBSOCKETS_PER_CLIENT || total_websocket_count >= MAX_WEBSOCKETS {
            ak::warnln!(
                "WebSocketConnect: Refusing WebSocket beyond the limit of {MAX_WEBSOCKETS_PER_CLIENT} per client and {MAX_WEBSOCKETS} overall"
            );
            return fail();
        }

        let mut network_isolation_key = connect.network_isolation_key;
        let mut same_site_context = connect.same_site_context;
        if let Some(key) = &mut network_isolation_key {
            if !client.may_use_network_isolation_key(key, server.process_top_level_site.borrow().as_ref()) {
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

        let site = match &network_isolation_key {
            Some(key) => Some(WebSocketSite {
                top_level_site: key.top_level_site.clone(),
                frame_site: key.frame_site.clone(),
            }),
            None => server
                .process_top_level_site
                .borrow()
                .clone()
                .or_else(|| client.only_top_level_site())
                .map(|top_level_site| WebSocketSite {
                    top_level_site,
                    frame_site: None,
                }),
        };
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
            site,
            origin: connect.origin.0,
            protocols: connect.protocols.into_iter().map(|protocol| protocol.0).collect(),
            extensions: connect.extensions.into_iter().map(|extension| extension.0).collect(),
            headers,
            originating_page_id: connect.originating_page_id,
            cookie_context,
            web_request,
            proxy_choice: WebSocketProxyChoice::default(),
        };

        client
            .pending_websockets
            .borrow_mut()
            .insert(websocket_id, Rc::default());
        client.open_pending_websocket(server, websocket_id, pending, WebSocketWebRequestStep::BeforeRequest);
        Ok(())
    }

    fn websocket_send(&mut self, send: messages::WebsocketSend) -> Result<(), Misbehavior> {
        let websocket = self.client.websockets.borrow().get(&send.websocket_id).cloned();
        if let Some(websocket) = websocket
            && websocket.ready_state() == ReadyState::Open
        {
            if !websocket.has_room_for_fragment(send.data.len()) {
                return Err(Misbehavior("The WebSocket already has too much to write"));
            }
            websocket.send(&send.data, send.is_text, send.is_final_fragment);
        }
        Ok(())
    }

    fn websocket_took_message_data(&mut self, took: messages::WebsocketTookMessageData) -> Result<(), Misbehavior> {
        let websocket = self.client.websockets.borrow().get(&took.websocket_id).cloned();
        // NB: The connection may have ended in the meantime.
        websocket.map_or(Ok(()), |websocket| {
            websocket.client_took_message_data(took.byte_count, took.part_count)
        })
    }

    fn websocket_close(&mut self, close: messages::WebsocketClose) -> Result<(), Misbehavior> {
        let Self { server, client } = self;
        check_close_reason(&close.reason.0)?;
        client.forget_websocket_before_connecting(server, close.websocket_id);
        if client
            .pending_websockets
            .borrow_mut()
            .remove(&close.websocket_id)
            .is_some()
        {
            client.fail_websocket(close.websocket_id, WebSocketError::CouldNotEstablishConnection);
            return Ok(());
        }
        let websocket = client.websockets.borrow().get(&close.websocket_id).cloned();
        if let Some(websocket) = websocket
            && websocket.ready_state() != ReadyState::Closed
        {
            websocket.close(close.code, &close.reason.0);
        }
        Ok(())
    }

    fn websocket_finish(&mut self, finish: messages::WebsocketFinish) -> Result<(), Misbehavior> {
        check_close_reason(&finish.reason.0)?;
        let websocket = self.client.websockets.borrow().get(&finish.websocket_id).cloned();
        if let Some(websocket) = websocket
            && websocket.ready_state() == ReadyState::Open
        {
            websocket.send_rest_and_close(finish.fragments, finish.code, &finish.reason.0);
        }
        Ok(())
    }

    fn websocket_give_up(&mut self, give_up: messages::WebsocketGiveUp) -> Result<(), Misbehavior> {
        let websocket = self.client.websockets.borrow().get(&give_up.websocket_id).cloned();
        if let Some(websocket) = websocket {
            websocket.give_up();
        }
        Ok(())
    }

    fn peer_disconnected(&mut self) {
        self.server.client_disconnected(self.client.id);
    }
}

fn check_close_reason(reason: &[u8]) -> Result<(), Misbehavior> {
    if reason.len() > MAXIMUM_CLOSE_REASON_SIZE {
        return Err(Misbehavior("The reason for closing the WebSocket is too long"));
    }
    Ok(())
}

impl Server {
    fn create_transfer_lease(&self, client: &Rc<Client>, request_id: u64) -> TransferLeaseKey {
        let key = (client.id, request_id);
        self.transfer_leases.borrow_mut().insert(
            key,
            TransferLease {
                owner: client.clone(),
                request_id,
                adopter: None,
            },
        );
        key
    }

    // Transfer leases outlive request-map entries during handoff.
    fn is_live_request_id(&self, client: &Client, request_id: u64) -> bool {
        client.requests.borrow().contains_key(&request_id)
            || self.transfer_leases.borrow().contains_key(&(client.id, request_id))
    }

    fn probe_host(
        self: &Rc<Self>,
        client: &Rc<Client>,
        request: messages::ProbeHost,
        reply: Reply<messages::ProbeHostResponse>,
    ) {
        let host = &request.host.0;
        if client.site_binding != RequestServer_SiteBinding::Unrestricted
            || self.process_top_level_site.borrow().is_some()
            || !self.proxy_configuration.borrow().is_empty()
            || self.proxied_urls.borrow().is_some()
            || host.is_empty()
            || host.len() > 63
            || host.starts_with(b"-")
            || host.ends_with(b"-")
            || !host.iter().all(|c| c.is_ascii_alphanumeric() || *c == b'-')
        {
            reply.send(messages::ProbeHostResponse {
                addresses: Vec::new(),
                canonical_name: ByteString(Vec::new()),
            });
            return;
        }
        if client.host_probe_in_flight.replace(true) {
            if let Some((_, superseded)) = client.queued_host_probe.replace(Some((request, reply))) {
                superseded.send(messages::ProbeHostResponse {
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
            server.wait_for_newest_system_certificates().await;
            let can_probe = || {
                server.proxy_configuration.borrow().is_empty()
                    && server.proxied_urls.borrow().is_none()
                    && settings == *server.dns_settings.borrow()
            };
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
            reply.send(messages::ProbeHostResponse {
                addresses: addresses
                    .into_iter()
                    .map(|address| ByteString(address.to_string().into_bytes()))
                    .collect(),
                canonical_name: ByteString(host.into_bytes()),
            });
            if let Some((next, reply)) = client.queued_host_probe.take() {
                server.probe_host(&client, next, reply);
            }
        });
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

    fn export_request(&self, client: &Client, request_id: u64) -> Option<Requests_ExportedRequest> {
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

    fn grant_site(&self, client: &Client, site: RequestServer_SiteGrant) {
        if client.site_binding != RequestServer_SiteBinding::Bound
            || !self.process_keeps_responses_under(&site.top_level_site)
        {
            return;
        }
        let connections = self.connections_for_site(&site.top_level_site, client.is_private);
        if connections.is_none() {
            ak::warnln!("RequestServer: Failed to create the site's multi handles, using the client's own");
        }
        client.bind_to_site(
            site.top_level_site,
            connections,
            site.frame_site,
            site.may_be_without_cross_site_ancestor,
            site.may_be_same_site,
        );
    }

    /// Drops a client whose connection is over. The UI process is told once the `Client` itself is dropped, which is
    /// right away unless a request that another client adopted keeps it alive.
    fn client_disconnected(&self, client_id: i32) {
        let Some(client) = self.clients.borrow_mut().remove(&client_id) else {
            return;
        };

        self.transfer_leases.borrow_mut().retain(|_, lease| {
            // A designation ends with the client it names.
            if lease.adopter.is_some_and(|a| a.client_id == client_id) {
                lease.adopter = None;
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
        client.stop_lookup_web_requests(self);
        let waiting_websockets: Vec<_> = client.pending_websockets.borrow().keys().copied().collect();
        for websocket_id in waiting_websockets {
            client.forget_websocket_before_connecting(self, websocket_id);
        }
        client.pending_websockets.borrow_mut().clear();
        let websockets = std::mem::take(&mut *client.websockets.borrow_mut());
        for websocket in websockets.into_values() {
            self.close_websocket_without_client(websocket);
        }
        client.cancel_aia_fetches(self);
        client.connection.close();

        if client.is_private {
            self.private_client_count.set(self.private_client_count.get() - 1);
            if self.private_client_count.get() == 0 {
                clear_aia_state(true);
                self.alternative_services.borrow_mut().clear(true);
            }
        }
    }

    fn close_websocket_without_client(&self, websocket: Rc<WebSocket>) {
        if !matches!(websocket.ready_state(), ReadyState::Open | ReadyState::Closing) {
            websocket.stop_web_request();
            return;
        }
        if websocket.finish(0) {
            let mut websockets = self.websockets_without_client.borrow_mut();
            websockets.push(websocket.clone());
            if websockets.len() == 1 {
                // This must reach the UI process before Client::drop reports the disconnection.
                self.post_to_control(request_server_control_client::messages::DetachedWebsocketsChanged {
                    has_detached_websockets: true,
                });
            }
        }
        websocket.did_lose_client();
    }

    /// Takes a share of the memory for WebSockets that finish without their clients, unless too much of it is in use.
    pub fn reserve_for_finishing_websocket(
        self: &Rc<Self>,
        site: Option<WebSocketSite>,
        size: u64,
    ) -> Option<FinishingWebSocketReservation> {
        let size = size.max(MINIMUM_FINISHING_WEBSOCKET_SIZE);
        let mut sizes = self.finishing_websocket_sizes.borrow_mut();
        let size_of_site = sizes.get(&site).copied().unwrap_or(0);
        let top_level_site = site.as_ref().map(|site| &site.top_level_site);
        let size_of_top_level_site: u64 = sizes
            .iter()
            .filter(|(other, _)| other.as_ref().map(|other| &other.top_level_site) == top_level_site)
            .map(|(_, size)| size)
            .sum();
        let total_size: u64 = sizes.values().sum();
        if size > MAXIMUM_FINISHING_WEBSOCKET_SIZE_PER_SITE.saturating_sub(size_of_site)
            || size > MAXIMUM_FINISHING_WEBSOCKET_SIZE_PER_TOP_LEVEL_SITE.saturating_sub(size_of_top_level_site)
            || size > MAXIMUM_FINISHING_WEBSOCKET_SIZE.saturating_sub(total_size)
        {
            return None;
        }
        sizes.insert(site.clone(), size_of_site + size);
        Some(FinishingWebSocketReservation {
            server: self.clone(),
            site,
            size,
        })
    }

    // NB: The caller is in the middle of using the WebSocket, so it is removed from a deferred task.
    pub fn remove_websocket_without_client_later(&self, websocket: Weak<WebSocket>) {
        let this = self.this.clone();
        tokio::task::spawn_local(async move {
            if let Some(this) = this.upgrade() {
                let websocket = {
                    let mut websockets = this.websockets_without_client.borrow_mut();
                    let Some(index) = websockets
                        .iter()
                        .position(|other| std::ptr::eq(Rc::as_ptr(other), websocket.as_ptr()))
                    else {
                        return;
                    };
                    websockets.swap_remove(index)
                };
                drop(websocket);
                if this.websockets_without_client.borrow().is_empty() {
                    this.post_to_control(request_server_control_client::messages::DetachedWebsocketsChanged {
                        has_detached_websockets: false,
                    });
                }
            }
        });
    }

    pub fn uses_configured_dns_server(&self) -> bool {
        self.dns_settings.borrow().server_hostname.is_some()
    }

    /// Whatever connects to a server that it verifies waits for this first. Without any roots, this asks for them again,
    /// since their store may be readable by now.
    pub async fn wait_for_newest_system_certificates(&self) {
        let are_unavailable = *self.system_certificates.borrow() == SystemCertificates::Unavailable;
        if are_unavailable && self.has_control_connection() {
            self.system_certificates.send_replace(SystemCertificates::Awaited);
            self.post_to_control(request_server_control_client::messages::NeedsSystemCertificates {});
        }
        self.wait_for_system_certificates().await;
    }

    pub async fn wait_for_system_certificates(&self) {
        // NB: This fails only once the sender is gone, which this borrows.
        let _ = self
            .system_certificates
            .subscribe()
            .wait_for(|state| *state != SystemCertificates::Awaited)
            .await;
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

    pub fn resolve_with_system_resolver(
        &self,
        host: &str,
        ipv6: bool,
    ) -> Option<oneshot::Receiver<Option<SystemResolution>>> {
        let (sender, receiver) = oneshot::channel();
        let request = request_server_control_client::messages::ResolveHostWithSystemResolver {
            host: ByteString(host.as_bytes().to_vec()),
            ipv6,
        };
        self.control
            .call(request, move |response| {
                let Ok(resolved) = response else { return };
                if sender.is_closed() {
                    return;
                }
                let addresses = resolved.addresses.map(|addresses| {
                    addresses
                        .into_iter()
                        .filter_map(|address| {
                            let address = String::from_utf8_lossy(&address.0);
                            let parsed = address.parse().ok();
                            if parsed.is_none() {
                                ak::warnln!("RequestServer: Ignoring invalid system resolver address: {address}");
                            }
                            parsed
                        })
                        .collect()
                });
                // NB: A host name is at most 253 characters long.
                let canonical_name = resolved
                    .canonical_name
                    .and_then(|name| String::from_utf8(name.0).ok())
                    .filter(|name| !name.is_empty() && name.len() <= 253);
                let _ = sender.send(addresses.map(|addresses| (addresses, canonical_name)));
            })
            .ok()?;
        Some(receiver)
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

#[cfg(test)]
thread_local! {
    /// The servers that ran on this thread, so that a test can tell whether something still holds them.
    pub static STARTED_SERVERS: RefCell<Vec<Weak<Server>>> = const { RefCell::new(Vec::new()) };
}

/// Serves the UI process at the other end of `control`, and the clients it connects, until all of them are gone.
pub async fn run(control: Transport, options: Options) {
    // NB: A transport handle travels as attachments, all of which have to fit in one message.
    const _: () = assert!(MAX_MESSAGE_ATTACHMENT_COUNT > 2);

    let (arrivals, mut received_arrivals) = unbounded_channel();
    let (control, mut control_dispatcher) = Connection::new(control, {
        let arrivals = arrivals.clone();
        move |arrival| {
            let _ = arrivals.send(Incoming::Control(arrival));
        }
    });

    let mut dns_settings = DnsSettings::default();
    if options.is_test_mode {
        dns_settings.loopback_domains.push("test".to_owned());
    }

    let mut server = Rc::new_cyclic(|this| Server {
        control,
        is_control_open: Cell::new(true),
        system_certificates: watch::Sender::new(if options.waits_for_system_certificates {
            SystemCertificates::Awaited
        } else {
            SystemCertificates::Arrived
        }),
        system_certificates_message_count: Cell::new(0),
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
        websockets_without_client: RefCell::default(),
        finishing_websocket_sizes: RefCell::default(),
        transfers: RefCell::default(),
        event_loop_watch: Rc::default(),
        web_request_interception: Cell::new(WebRequestInterception::default()),
        observed_urls: RefCell::new(None),
        request_body_urls: RefCell::new(None),
        next_web_request_id: Cell::new(0),
        response_body_filters: RefCell::default(),
        proxied_urls: RefCell::default(),
        proxy_configuration: RefCell::default(),
        proxy_resolve_entries: RefCell::default(),
        system_resolver: RefCell::default(),
        alternative_services: RefCell::default(),
        private_client_count: Cell::new(0),
        dns_settings: RefCell::new(dns_settings),
        default_resolver: RefCell::default(),
        private_resolver: RefCell::default(),
    });

    #[cfg(test)]
    STARTED_SERVERS.with_borrow_mut(|servers| servers.push(Rc::downgrade(&server)));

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

    // NB: The service outlives the UI process's connection to it for as long as it has clients.
    while server.has_control_connection() || !server.clients.borrow().is_empty() {
        let arrival = tokio::select! {
            arrival = received_arrivals.recv() => arrival,
            () = &mut asked_to_quit => None,
        };
        match arrival {
            Some(Incoming::Control(arrival)) => {
                control_dispatcher.dispatch(arrival, &mut server);
            }
            Some(Incoming::Client(client_id, arrival)) => {
                let client = server.clients.borrow().get(&client_id).cloned();
                if let Some(client) = client {
                    let mut handler = ClientHandler {
                        server: server.clone(),
                        client: client.clone(),
                    };
                    client.dispatcher.borrow_mut().dispatch(arrival, &mut handler);
                }
            }
            None => break,
        }
    }

    // NB: Requests hold the server, which holds the clients that hold the requests, so nothing still in flight is
    //     dropped unless its client is disconnected. Dropping is what removes the temporary file of a cache entry that
    //     was still being written.
    let client_ids: Vec<i32> = server.clients.borrow().keys().copied().collect();
    for client_id in client_ids {
        server.client_disconnected(client_id);
    }
    // NB: WebSockets that finish without their clients hold the server as well.
    drop(server.websockets_without_client.take());
}
