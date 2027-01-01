/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! A request of a client, from the message that starts it to the message that says it has finished.

use core::ffi::{c_char, c_int, c_long, c_void};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::net::IpAddr;
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use ak::time::UnixDateTime;
use libhttp_rust::authentication::find_a_challenge_for_credentials;
use libhttp_rust::cache::{
    CacheMode, RevalidationAttributes, TEST_CACHE_REVALIDATION_STATUS_HEADER, TEST_CACHE_STATUS_HEADER,
    can_freshen_stored_response, compute_current_time_offset_for_testing,
};
use libhttp_rust::cookie::{ParsedCookie, parse_cookie};
use libhttp_rust::disk_cache::{
    CacheEntryBodyFile, CacheEntryReader, CacheEntryWriter, CacheHasOpenEntry, CacheRequest, CacheStatus, DiskCache,
    Mode as DiskCacheMode, OpenMode, RevalidationType, SendProgress,
};
use libhttp_rust::header::{Header, isomorphic_decode};
use libhttp_rust::header_list::{HeaderList, HeaderListView};
use libhttp_rust::hsts;
use libhttp_rust::http::normalize_header_value;
use libhttp_rust::proxy::{Proxy, is_loopback};
use libhttp_rust::status::reason_phrase_for_code;
use libipc_rust::Reply;
use libipc_rust::wire::{ByteString, Decoder, Encoder, Utf8String};
use liburl_rust::Url;
use liburl_rust::url::{ExcludeFragment, HostKind};
use libwebcommon_rust::fetch::request_body::RequestBody;
use tokio::io::Interest;

use crate::aia::{AiaCollector, explain_system_verifier_refusal};
use crate::alternative_services::AlternativeService;
use crate::byte_queue::ByteQueue;
use crate::certificate_exceptions::has_any_certificate_exception;
use crate::client::Client;
use crate::curl::{self, Easy, Multi, StringList};
use crate::curl_sys::*;
use crate::debug::{CURL_DEBUG, REQUESTSERVER_DEBUG, REQUESTSERVER_WIRE_DEBUG};
use crate::dns::Resolver;
use crate::ipc_types::{
    HTTP_Cookie_IncludeCredentials, HTTP_Cookie_ParsedCookie, HTTP_Cookie_PartitionContext, HTTP_Cookie_SameSite,
    HTTP_Cookie_SameSiteContext, HTTP_Cookie_SameSiteStatus, HTTP_HSTS_ParsedHSTSPolicy, HTTP_Header,
    HTTP_NetworkIsolationKey, RequestServer_CacheLevel, Requests_ALPNHttpVersion, Requests_CacheState,
    Requests_ExportedRequest, Requests_ExportedRequestBody, Requests_NetworkError, Requests_RequestTimingInfo, URL_URL,
    file_to_send, request_client, request_server_control::messages::ReadResponseBodyPrefixResponse,
    request_server_control_client,
};
use crate::pipe::{self, PipeEnd, Received, UnwatchedPipeEnd};
use crate::response_body_filter::{self, FilterFailure, ResponseBodyFilter};
use crate::server::{Server, Transfer, to_proxy};
use crate::tls;
use crate::wire_log::{self, LifecycleEvent, WireStats};

const CONNECT_TIMEOUT_IN_SECONDS: c_long = 90;
const ALTERNATIVE_SERVICE_CONNECT_TIMEOUT_IN_SECONDS: c_long = 2;
const MAX_AIA_FETCHES_PER_REQUEST: usize = 5;

/// How long a request waits for a cache entry while the request that has it open makes no progress.
pub const WAIT_FOR_CACHE_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a request waits for a cache entry in total, even if the request that has it open keeps making progress.
pub const MAXIMUM_WAIT_FOR_CACHE: Duration = Duration::from_secs(30);
/// How long a background revalidation may go without receiving anything.
pub const REVALIDATION_STALL_TIMEOUT: Duration = Duration::from_secs(30);
const MAXIMUM_RESPONSE_HEADER_COUNT: usize = 1000;
/// How much of a response body is kept for a client that reads slower than the server sends, before the transfer is
/// paused until the client has caught up with half of it.
pub const MAXIMUM_BUFFERED_RESPONSE_BODY_SIZE: usize = 16 * 1024 * 1024;

#[cfg(test)]
thread_local! {
    /// How much of a response body was waiting for its client when this thread last paused a transfer for that reason.
    pub static BUFFERED_SIZE_AT_LAST_PAUSE: Cell<Option<usize>> = const { Cell::new(None) };
}

/// The number of bytes that MIME sniffing reads as the resource header.
pub const MAXIMUM_RESPONSE_BODY_PREFIX_SIZE: usize = 1445;

/// The shortest time between two upload progress reports to a client. XHR fires its upload progress events this often.
const UPLOAD_PROGRESS_INTERVAL: Duration = Duration::from_millis(50);

pub type RequestRef = Rc<RefCell<Request>>;

/// A transfer lease is named by the client ID and request ID that its request started with.
pub type TransferLeaseKey = (i32, u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    /// Decide whether to service this request from cache or the network.
    Init,
    /// Read the cached response from disk.
    ReadCache,
    /// Wait for an existing cache entry to complete before proceeding.
    WaitForCache,
    /// Fail a request that only wants a cached response, of which there is none.
    FailedCacheOnly,
    /// Read a response that another RequestServer is streaming to this one.
    ReadImported,
    /// Serve content from a local file substitution.
    ServeSubstitution,
    /// Wait for the UI process to tell what the webRequest listeners of extensions decided for the request.
    WaitForWebRequest,
    /// Answer with a redirect that a webRequest listener asked for.
    ServeWebRequestRedirect,
    /// Wait for an intermediate certificate that the server left out of its chain to be fetched.
    WaitForAia,
    /// Resolve the URL's host.
    DnsLookup,
    /// Retrieve cookies from the UI process.
    RetrieveCookie,
    /// Issue a network request to connect to the URL.
    Connect,
    /// Issue a network request to fetch the URL.
    Fetch,
    /// Finalize the request with the client.
    Complete,
    /// Any error occurred during the request's lifetime.
    Error,
}

impl State {
    fn name(self) -> &'static str {
        match self {
            Self::Init => "Init",
            Self::ReadCache => "ReadCache",
            Self::WaitForCache => "WaitForCache",
            Self::FailedCacheOnly => "FailedCacheOnly",
            Self::ReadImported => "ReadImported",
            Self::ServeSubstitution => "ServeSubstitution",
            Self::WaitForWebRequest => "WaitForWebRequest",
            Self::ServeWebRequestRedirect => "ServeWebRequestRedirect",
            Self::WaitForAia => "WaitForAIA",
            Self::DnsLookup => "DNSLookup",
            Self::RetrieveCookie => "RetrieveCookie",
            Self::Connect => "Connect",
            Self::Fetch => "Fetch",
            Self::Complete => "Complete",
            Self::Error => "Error",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ResponseStorageState {
    NotStarted,
    Pending,
    Done,
}

/// How a request continues once the UI process has stored the cookies and the HSTS policy of its response.
#[derive(Clone, Copy)]
enum ResponseStorageContinuation {
    FetchComplete(c_int),
    UnpauseTransfer,
    /// The response comes from the cache, which only the webRequest listeners of extensions wait for.
    ReadCache,
    /// The request is sent again with the credentials that the UI process supplied for its 401 response.
    RetryWithSuppliedCredentials,
}

struct PendingResponseStorage {
    cookies: Vec<HTTP_Cookie_ParsedCookie>,
    hsts_policy: Option<HTTP_HSTS_ParsedHSTSPolicy>,
    rejected_authentication_entry: Option<RejectedAuthenticationEntry>,
}

/// The stored HTTP authentication credentials that the Hub process gave for a request.
struct StoredAuthorization {
    value: Vec<u8>,
    entry_id: u64,
}

/// An authentication entry whose credentials a request sent, and the server rejected.
#[derive(Clone)]
struct RejectedAuthenticationEntry {
    entry_id: u64,
    realm: Vec<u8>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ResponseBodyState {
    Arriving,
    Ended,
    Failed,
}

/// Whether the response that a cache entry was to store arrived in full.
#[derive(Clone, Copy, PartialEq, Eq)]
enum DiskCacheEntryOutcome {
    Complete,
    Incomplete,
}

/// The disk cache's view of a request.
// NB: The disk cache queries the requests that hold an entry open while another request asks for that entry. A queried
//     request may be mutably borrowed at that point, so the answers live here, outside of its RefCell.
struct CacheHandle {
    request: Weak<RefCell<Request>>,
    is_revalidation_request: Cell<bool>,
    last_activity_time: Cell<Option<Instant>>,
}

impl CacheRequest for CacheHandle {
    fn is_revalidation_request(&self) -> bool {
        self.is_revalidation_request.get()
    }

    fn notify_request_unblocked(&self) {
        if let Some(request) = self.request.upgrade() {
            request.borrow_mut().notify_request_unblocked();
        }
    }

    fn last_activity_time(&self) -> Option<Instant> {
        self.last_activity_time.get()
    }
}

#[cfg(unix)]
fn page_size() -> u64 {
    // SAFETY: This only asks the system for a number.
    u64::try_from(unsafe { libc::sysconf(libc::_SC_PAGESIZE) }).unwrap_or(4096)
}

#[cfg(windows)]
fn page_size() -> u64 {
    use windows_sys::Win32::System::SystemInformation::{GetSystemInfo, SYSTEM_INFO};

    // SAFETY: GetSystemInfo fills in the zeroed struct that it is given.
    let system_info = unsafe {
        let mut system_info: SYSTEM_INFO = std::mem::zeroed();
        GetSystemInfo(&raw mut system_info);
        system_info
    };
    u64::from(system_info.dwPageSize)
}

/// The disk cache partition for requests with the given network isolation key.
fn disk_cache_partition(key: &HTTP_NetworkIsolationKey) -> Option<Vec<u16>> {
    let frame_site = key.frame_site.as_ref()?;

    // NB: A serialized site never contains a space, so the parts cannot run into each other.
    let mut partition = key.top_level_site.0.clone();
    partition.push(u16::from(b' '));
    partition.extend_from_slice(&frame_site.0);
    partition.push(u16::from(b' '));
    let flags = [
        (key.is_subframe_document, "s"),
        (key.is_cross_site_main_frame_navigation, "cn"),
        (key.has_cross_site_ancestor, "x"),
    ];
    for (is_set, flag) in flags {
        if is_set {
            partition.extend(flag.encode_utf16());
        }
    }
    Some(partition)
}

/// The outcome of an exported transfer, sent over its status pipe to the RequestServer that imported it.
struct ExportedRequestResult {
    timing_info: Requests_RequestTimingInfo,
    network_error: Option<Requests_NetworkError>,
}

impl ExportedRequestResult {
    fn to_bytes(&self) -> Vec<u8> {
        let mut encoder = Encoder::new();
        // NB: Encoding plain numbers and enums cannot fail.
        let _ = encoder.encode(&self.timing_info);
        let _ = encoder.encode(&self.network_error);
        encoder.finish().0
    }

    fn from_bytes(bytes: &[u8]) -> Option<Self> {
        let mut decoder = Decoder::new(bytes, std::iter::empty());
        Some(Self {
            timing_info: decoder.decode().ok()?,
            network_error: decoder.decode().ok()?,
        })
    }
}

/// The exporting side of a response, in the RequestServer that fetches it.
struct Export {
    /// Receives the outcome of the transfer. None once that has been written.
    status: Option<Rc<PipeEnd>>,
    /// Notices when the RequestServer that imported the response goes away.
    watcher: Option<tokio::task::JoinHandle<()>>,
}

impl Export {
    fn close(&mut self) {
        // NB: The watcher shares the status pipe, which closes once both have let go of it.
        if let Some(watcher) = self.watcher.take() {
            watcher.abort();
        }
        self.status = None;
    }
}

impl Drop for Export {
    fn drop(&mut self) {
        self.close();
    }
}

/// The importing side of a response, in the RequestServer of the site that navigates to it.
struct Import {
    body_reader: Option<tokio::task::JoinHandle<()>>,
    status_reader: Option<tokio::task::JoinHandle<()>>,
    body_ended: bool,
    may_rely_on_certificate_exception: bool,
    /// A webRequest listener of an extension changed the request or the response, which is then not to be stored.
    is_changed_by_extension: bool,
    sent_stored_authorization: bool,
    status_bytes: Vec<u8>,
    timing_info: Option<Requests_RequestTimingInfo>,
    network_error: Option<Requests_NetworkError>,
}

impl Drop for Import {
    fn drop(&mut self) {
        for reader in [self.body_reader.take(), self.status_reader.take()]
            .into_iter()
            .flatten()
        {
            reader.abort();
        }
    }
}

/// Calls `on_readable` with the request each time the pipe becomes readable, until it returns false.
async fn watch_pipe_for_request(
    request: Weak<RefCell<Request>>,
    pipe: Rc<PipeEnd>,
    on_readable: fn(&mut Request, &PipeEnd) -> bool,
) {
    loop {
        if pipe.wait_until_readable().await.is_err() {
            return;
        }
        let Some(request) = request.upgrade() else {
            return;
        };
        if !on_readable(&mut request.borrow_mut(), &pipe) {
            return;
        }
    }
}

/// Reads the start of a response body from the file that holds it.
fn read_body_file_prefix(body_file: &CacheEntryBodyFile) -> std::io::Result<Vec<u8>> {
    read_body_file_range(body_file, 0, MAXIMUM_RESPONSE_BODY_PREFIX_SIZE)
}

/// Reads up to `byte_count` bytes of a response body, from `start` on, from the file that holds it.
fn read_body_file_range(body_file: &CacheEntryBodyFile, start: u64, byte_count: usize) -> std::io::Result<Vec<u8>> {
    let byte_count = body_file.size.saturating_sub(start).min(byte_count as u64) as usize;
    let mut bytes = vec![0; byte_count];
    let offset = body_file.offset + start;
    #[cfg(unix)]
    std::os::unix::fs::FileExt::read_exact_at(&body_file.file, &mut bytes, offset)?;
    #[cfg(windows)]
    {
        let mut byte_count = 0;
        while byte_count < bytes.len() {
            match std::os::windows::fs::FileExt::seek_read(
                &body_file.file,
                &mut bytes[byte_count..],
                offset + byte_count as u64,
            )? {
                0 => return Err(std::io::ErrorKind::UnexpectedEof.into()),
                bytes_read => byte_count += bytes_read,
            }
        }
    }
    Ok(bytes)
}

/// The pipe that a response body goes to its client through.
struct RequestPipe {
    reader: UnwatchedPipeEnd,
    // NB: The write end is registered with the runtime up front, so that waiting for the client to read cannot fail
    //     later.
    writer: Rc<PipeEnd>,
}

impl RequestPipe {
    fn create() -> std::io::Result<Self> {
        let (reader, writer) = pipe::body()?;
        Ok(Self {
            reader,
            writer: Rc::new(writer.watch(Interest::WRITABLE)?),
        })
    }
}

pub struct Request {
    this: Weak<RefCell<Request>>,
    server: Rc<Server>,
    client: Rc<Client>,
    multi: Rc<Multi>,
    resolver: Rc<Resolver>,

    request_id: u64,
    kind: RequestType,
    state: State,

    web_request: Option<WebRequestHints>,
    web_request_state: WebRequestState,
    /// What the UI process names the request with for the webRequest listeners of extensions, or 0.
    web_request_extension_id: u64,
    /// Whether the UI process learned how the request finished, or reports it itself, as for a request that a listener
    /// canceled.
    web_request_finish_reported: bool,
    web_request_ip: ByteString,
    web_request_send_headers_state: WebRequestState,
    /// Whether the UI process decided which proxies the proxy.onRequest listeners of extensions choose.
    proxy_choice_state: WebRequestState,
    /// The ways to connect that are left to try, the current one first, if a listener chose them.
    proxy_candidates: Option<VecDeque<ProxyCandidate>>,
    web_request_headers_state: WebRequestHeadersState,
    // NB: A webRequest listener changes what goes out on the wire and what the client sees, never what RequestServer
    //     decides from: the request keeps the client's headers and RequestServer's own Cookie header, and the response
    //     keeps the headers that the server sent, for retries and for the cache, so that no stored response carries the
    //     changes of an extension into a later load. The cookies and the HSTS policy of a response are stored from what
    //     the client sees, as a listener may remove a Set-Cookie header.
    //     The disk cache only ever stores and freshens what the origin and RequestServer made; a listener's changes never
    //     enter it and never decide what it serves. A request whose headers a listener changed neither revalidates nor
    //     stores a response, and a response that a listener changed goes to another RequestServer as one not to store.
    /// The headers that the request goes out with in place of its own, as a webRequest listener gave them.
    web_request_sent_headers: Option<HeaderList>,
    /// The headers of the response that the client sees in place of those that arrived, as a webRequest listener gave
    /// them.
    web_request_client_headers: Option<HeaderList>,
    /// Where a webRequest listener redirects the request to.
    web_request_redirect: Option<WebRequestRedirect>,
    /// The If-None-Match and If-Modified-Since headers that the disk cache added to the request to revalidate the
    /// stored response. They belong to the cache, and leave the request when it stops revalidating.
    cache_validator_headers: Vec<Header>,
    cookie_generation: u64,
    appended_cookie_header: bool,
    /// The Set-Cookie and Strict-Transport-Security headers of a 304 that freshened the stored response, which the
    /// stored response that the client sees carries, as the cache keeps no such headers.
    not_modified_storage_headers: Vec<Header>,
    /// The authentication entry whose stored credentials the request sends, in place of those that cover its URL.
    authentication_entry_id: Option<u64>,
    /// The stored credentials that the request sends. They are no header of the request, so the disk cache does not
    /// keep them, and webRequest listeners do not see them.
    stored_authorization: Option<StoredAuthorization>,
    /// Whether the request went out with the stored credentials.
    sent_stored_authorization: bool,
    cached_response_is_to_credentials: bool,

    response_storage_state: ResponseStorageState,
    response_storage_continuation: Option<ResponseStorageContinuation>,
    pending_response_storage: Option<PendingResponseStorage>,

    network_isolation_key: Option<HTTP_NetworkIsolationKey>,

    disk_cache: Option<DiskCache>,
    disk_cache_partition: Option<Vec<u16>>,
    cache_handle: Rc<CacheHandle>,
    cache_entry_reader: Option<CacheEntryReader>,
    cache_entry_writer: Option<CacheEntryWriter>,
    cache_mode: CacheMode,
    cache_status: CacheStatus,
    cache_entry_was_revalidated: bool,
    wait_for_cache_timer: Option<tokio::task::JoinHandle<()>>,
    started_waiting_for_cache_at: Option<Instant>,
    /// The file holding the body of a cached response, which the client reads directly.
    transferred_body_file: Option<CacheEntryBodyFile>,
    request_start_time: UnixDateTime,
    /// What the timing information of the request is measured from.
    received_at: Instant,
    /// When the last lookup of the host started, and ended.
    host_lookup_started_at: Option<Instant>,
    host_lookup_ended_at: Option<Instant>,
    /// When curl was given the last transfer of the request.
    transfer_started_at: Option<Instant>,

    export: Option<Export>,
    import: Option<Import>,

    /// The client and page that the performance monitor attributes the request's bytes to.
    performance_origin: Option<(i32, u64)>,
    proxy_choice_context: Option<(Option<u64>, Option<WebRequestHints>)>,
    performance_generation: u64,
    sampled_download_bytes: u64,
    sampled_upload_bytes: u64,

    easy: Option<Rc<Easy>>,
    easy_is_in_multi: bool,

    notify_on_cache_miss: bool,
    informed_client_requires_network: bool,
    informed_client_request_started: bool,

    curl_result_code: Option<c_int>,

    /// The addresses of the host to connect to. None if a proxy resolves the host.
    resolved_addresses: Option<Vec<String>>,
    proxy: Option<Proxy>,
    /// The proxy whose host was last resolved for the request. `Some(None)` means it was resolved to use no proxy.
    resolved_proxy: Option<Option<Proxy>>,
    alternative_service: Option<AlternativeService>,
    alternative_services_disabled: bool,
    aia_collector: Option<Rc<AiaCollector>>,
    aia_fetch_count: usize,
    connect_cache_level: RequestServer_CacheLevel,

    url: Url,
    /// The URL exactly as the client sent it, echoed back in messages to the client.
    wire_url: URL_URL,
    method: Vec<u8>,
    request_headers: HeaderList,
    request_body: Rc<Vec<u8>>,
    reported_request_body_bytes: u64,
    last_request_body_report_time: Option<Instant>,

    include_credentials: HTTP_Cookie_IncludeCredentials,
    same_site_context: HTTP_Cookie_SameSiteContext,

    status_code: Option<u32>,
    reason_phrase: Option<String>,
    http_version: Vec<u8>,
    response_headers: HeaderList,
    redirected_by_extension: bool,
    sent_response_headers_to_client: bool,

    response_buffer: ByteQueue,
    client_request_pipe: Option<RequestPipe>,
    is_waiting_for_client_to_read: bool,
    is_transfer_paused_for_client: bool,
    bytes_transferred_to_client: u64,
    network_error: Option<Requests_NetworkError>,
    timing_info: Option<Requests_RequestTimingInfo>,

    address_selection_hint: Option<u32>,
    /// The credentials that the UI process supplied for a 401 response, which the request is sent with once more. A
    /// request is sent with supplied credentials at most once.
    supplied_credentials: Option<SuppliedCredentials>,
    /// Whether the UI process answered a 401 response with credentials. It stays set when the credentials are dropped,
    /// so that no other answer is taken and no response is stored in the cache.
    was_answered_with_supplied_credentials: bool,

    transfer_lease: Option<TransferLeaseKey>,
    network_connection_keep_alive: Option<Rc<Client>>,

    /// The start of the response body, kept only while the request holds a transfer lease.
    response_body_prefix: Vec<u8>,
    /// The timing of a completed request whose body is empty, which goes out with its (empty) body prefix.
    empty_response_body_timing: Option<Requests_RequestTimingInfo>,
    response_body_state: ResponseBodyState,
    /// Body prefix reads waiting for more bytes to arrive, with the byte count each wants.
    response_body_prefix_reads: Vec<(usize, Reply<ReadResponseBodyPrefixResponse>)>,

    /// Statistics for wire-activity logging, if that is enabled.
    wire_stats: Option<Box<WireStats>>,

    /// The filter that the UI process asked for, until the response body starts.
    requested_response_body_filter_id: Option<u64>,
    /// The filter that the response body goes through. The client gets what it writes.
    response_body_filter: Option<ResponseBodyFilter>,
    response_body_was_filtered: bool,
    is_transfer_paused_for_filter: bool,
    /// The stored body of a filtered response from the cache, and how much of it was read.
    filtered_cache_body: Option<(CacheEntryBodyFile, u64)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RequestType {
    Fetch,
    Connect,
    BackgroundRevalidation,
    /// A response another RequestServer is streaming to this one.
    Imported,
}

/// The parameters of a request, as given by the client that starts it.
pub struct FetchParameters {
    pub request_id: u64,
    pub url: Url,
    pub wire_url: URL_URL,
    pub method: Vec<u8>,
    pub request_headers: HeaderList,
    pub request_body: Vec<u8>,
    pub cache_mode: CacheMode,
    pub network_isolation_key: Option<HTTP_NetworkIsolationKey>,
    pub include_credentials: HTTP_Cookie_IncludeCredentials,
    pub same_site_context: HTTP_Cookie_SameSiteContext,
    pub transfer_lease: Option<TransferLeaseKey>,
    pub address_selection_hint: Option<u32>,
    pub notify_on_cache_miss: bool,
    /// The page that the performance monitor attributes the request's bytes to, if any.
    pub originating_page_id: Option<u64>,
    /// The page and the hints of the request that a background revalidation is for. Only proxy.onRequest listeners learn of
    /// them, so that both requests go through the same proxy.
    pub proxy_choice_context: Option<(Option<u64>, Option<WebRequestHints>)>,
    /// What the webRequest listeners of extensions see of the request, if they may see it.
    pub web_request: Option<WebRequestHints>,
    pub authentication_entry_id: Option<u64>,
}

/// Where a webRequest listener redirects a request to: a URL, or a data: URL, whose MIME type and body answer the
/// request in place of the network.
enum WebRequestRedirect {
    Url(Vec<u8>),
    Data { content_type: Vec<u8>, body: Vec<u8> },
}

use crate::ipc_types::Requests_ProxyChoice;
pub use crate::ipc_types::Requests_WebRequestDecision as WebRequestDecision;

/// The longest user name and password that the UI process may supply.
const MAXIMUM_SUPPLIED_CREDENTIAL_LENGTH: usize = 4 * 1024;

/// A user name and a password that the UI process supplied for a request. They are secrets: never logged, never sent to
/// a client, and this copy is zeroed as it goes. NB: Zeroing is best effort: the IPC buffers and the copies of libcurl
/// are not.
pub struct SuppliedCredentials {
    username: Vec<u8>,
    password: Vec<u8>,
}

impl SuppliedCredentials {
    /// The credentials, if they are short enough and libcurl can take them.
    pub fn new(username: Vec<u8>, password: Vec<u8>) -> Option<Self> {
        let credentials = Self { username, password };
        let is_valid = |bytes: &[u8]| bytes.len() <= MAXIMUM_SUPPLIED_CREDENTIAL_LENGTH && !bytes.contains(&0);
        (is_valid(&credentials.username) && is_valid(&credentials.password)).then_some(credentials)
    }
}

impl Drop for SuppliedCredentials {
    fn drop(&mut self) {
        for byte in self.username.iter_mut().chain(self.password.iter_mut()) {
            // SAFETY: The byte is valid to write.
            unsafe { std::ptr::write_volatile(byte, 0) };
        }
    }
}

impl WebRequestDecision {
    fn redirect(&mut self) -> Option<WebRequestRedirect> {
        if let Some(body) = self.response_body.take() {
            return Some(WebRequestRedirect::Data {
                content_type: std::mem::take(&mut self.response_content_type.0),
                body,
            });
        }
        self.redirect_url
            .take()
            .map(|redirect_url| WebRequestRedirect::Url(redirect_url.serialized.0))
    }
}

/// The events of requests that the UI process wants to be asked about, as their webRequest listeners exist.
#[derive(Clone, Copy, Debug, Default)]
pub struct WebRequestInterception {
    pub before_request: bool,
    pub before_send_headers: bool,
    pub headers_received: bool,
    pub finished: bool,
}

/// The value of the one Cookie header that goes out for all Cookie headers of the list.
fn cookie_header_value(headers: &HeaderList) -> Vec<u8> {
    let mut value = Vec::new();
    for header in headers
        .headers()
        .iter()
        .filter(|header| header.name.eq_ignore_ascii_case(b"Cookie"))
    {
        if header.value.is_empty() {
            continue;
        }
        if !value.is_empty() {
            value.extend_from_slice(b"; ");
        }
        value.extend_from_slice(&header.value);
    }
    value
}

/// What a client tells of a request that the webRequest listeners of extensions may see.
#[derive(Clone)]
pub struct WebRequestHints {
    /// The type of the request, as the webRequest API names it.
    pub resource_type: Vec<u8>,
    pub document_url: Option<URL_URL>,
    /// The ID of the document that asks, which the UI process looks up in the page that the client is for.
    pub document_id: Option<(u64, u64)>,
    /// The random ID that the request keeps across its redirects, or 0.
    pub chain_id: u64,
    /// Whether a 401 response may be answered with credentials, by the rules of Fetch, as the client says.
    pub allows_http_authentication: bool,
}

/// A way to connect that a proxy.onRequest listener of an extension chose: through a proxy, or directly.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct ProxyCandidate {
    pub proxy: Option<Proxy>,
    /// The Proxy-Authorization header. It is a secret: never logged.
    pub authorization_header: Option<Vec<u8>>,
    /// Whether the connection serves this request alone.
    // FIXME: Share the connections of the requests with the same header and connectionIsolationKey. libcurl compares
    //        neither as it picks a connection.
    pub is_isolated: bool,
}

impl ProxyCandidate {
    /// Sets the options that go with the proxy.
    pub fn apply_to(&self, easy: &Easy) {
        if !self.is_isolated {
            return;
        }
        for option in [CURLOPT_FRESH_CONNECT, CURLOPT_FORBID_REUSE] {
            let result = easy.set_long(option, 1);
            assert_eq!(result, CURLE_OK, "libcurl knows the option");
        }
        self.apply_authorization_to(easy);
    }

    /// Sets the header that the proxy gets. A WebSocket needs no more, as libcurl never shares its connection, and closes
    /// one that it may not reuse once the opening handshake ends.
    pub fn apply_authorization_to(&self, easy: &Easy) {
        if let Some(header) = &self.authorization_header {
            let mut headers = StringList::new();
            headers.append([b"Proxy-Authorization: ", header.as_slice()].concat());
            easy.set_list(CURLOPT_PROXYHEADER, headers);
        }
    }
}

/// The ways to connect to the URL that the listeners chose, in order, or nothing if the proxy configuration decides.
pub fn proxy_candidates(
    server: &Server,
    url: &Url,
    choice: Option<Requests_ProxyChoice>,
) -> Option<VecDeque<ProxyCandidate>> {
    // INTEROP: As in other browsers, an extension cannot send requests for the user's own computer to a proxy, which
    //          would take the host to mean itself.
    let choice = choice?;
    if url.serialized_host().is_none_or(is_loopback) {
        return None;
    }
    let mut candidates: VecDeque<_> = choice
        .proxies
        .into_iter()
        .map(|chosen| ProxyCandidate {
            proxy: Some(to_proxy(chosen.proxy)),
            is_isolated: chosen.authorization_header.is_some() || chosen.connection_isolation_key.is_some(),
            authorization_header: chosen.authorization_header.map(|header| header.0),
        })
        .collect();
    if choice.ends_with_direct_connection {
        candidates.push_back(ProxyCandidate::default());
        return Some(candidates);
    }
    let default_proxy = server
        .proxy_configuration
        .borrow()
        .proxy_for(url.scheme(), url.serialized_host())
        .cloned();
    // NB: A request whose proxies cannot be reached fails, rather than connect directly, unless the listener said so.
    if candidates.is_empty() || default_proxy.is_some() || choice.falls_back_to_direct_connection {
        candidates.push_back(ProxyCandidate {
            proxy: default_proxy,
            ..ProxyCandidate::default()
        });
    }
    Some(candidates)
}

/// Whether the UI process decided what the webRequest listeners of extensions make of a request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WebRequestState {
    NotAsked,
    Waiting(u64),
    Decided,
}

/// Whether the UI process decided what the webRequest listeners of extensions make of the headers of a response, and
/// how the response continues once it did.
#[derive(Clone, Copy)]
enum WebRequestHeadersState {
    NotAsked,
    Waiting(u64, ResponseStorageContinuation),
    Decided,
}

pub fn port_or_default(url: &Url) -> u16 {
    url.port().unwrap_or(match url.scheme() {
        "http" | "ws" => 80,
        "https" | "wss" => 443,
        "ftp" => 21,
        _ => 0,
    })
}

/// Let Fetch authorize credentials; otherwise curl sends URL credentials itself.
pub fn url_without_credentials(url: &Url) -> String {
    let mut url = url.clone();
    url.set_username("");
    url.set_password("");
    url.serialize(ExcludeFragment::No).to_owned()
}

/// Whether the host can go in a `CURLOPT_RESOLVE` entry. libcurl gives a leading `-` or `+` a meaning of its own.
pub fn can_pin_host_in_curl_resolve_list(host: &str) -> bool {
    !host.is_empty() && !host.starts_with('-') && !host.starts_with('+')
}

/// The addresses that a request connects to for a host that resolved to the given addresses.
///
/// NB: A connection to an unspecified address (0.0.0.0, ::, or ::ffff:0.0.0.0) reaches a service on this machine.
///     Resolvers that block names answer with these addresses, which would then make the request reach whatever
///     listens on this machine instead of failing. So a name never connects to them, but an IP address given as the
///     host still does.
pub fn addresses_to_connect_to(host: &str, addresses: Vec<IpAddr>) -> Vec<String> {
    let host_is_ip_address = host
        .strip_prefix('[')
        .and_then(|host| host.strip_suffix(']'))
        .unwrap_or(host)
        .parse::<IpAddr>()
        .is_ok();
    let is_unspecified = |address: &IpAddr| match address {
        IpAddr::V4(address) => address.is_unspecified(),
        IpAddr::V6(address) => {
            address.is_unspecified() || address.to_ipv4_mapped().is_some_and(|address| address.is_unspecified())
        }
    };
    addresses
        .into_iter()
        .filter(|address| host_is_ip_address || !is_unspecified(address))
        .map(|address| address.to_string())
        .collect()
}

pub fn build_curl_resolve_list(addresses: &[String], host: &str, port: u16) -> String {
    let resolve_list = format!("{host}:{port}:{}", addresses.join(","));
    if REQUESTSERVER_DEBUG {
        ak::dbgln!("RequestServer: Resolve list: {resolve_list}");
    }
    resolve_list
}

pub fn build_curl_connect_to_entry(addresses: &[String], host: &str, port: u16, address_index: u32) -> Option<String> {
    if addresses.len() < 2 {
        return None;
    }

    let address = bracket_ipv6_address(&addresses[address_index as usize % addresses.len()]);
    let entry = format!("{host}:{port}:{address}:{port}");
    if REQUESTSERVER_DEBUG {
        ak::dbgln!("RequestServer: Connect-to entry: {entry}");
    }
    Some(entry)
}

pub fn curl_code_to_network_error(code: c_int) -> Requests_NetworkError {
    match code {
        CURLE_COULDNT_RESOLVE_PROXY => Requests_NetworkError::UnableToResolveProxy,
        CURLE_COULDNT_RESOLVE_HOST => Requests_NetworkError::UnableToResolveHost,
        CURLE_COULDNT_CONNECT => Requests_NetworkError::UnableToConnect,
        CURLE_OPERATION_TIMEDOUT => Requests_NetworkError::TimeoutReached,
        CURLE_TOO_MANY_REDIRECTS => Requests_NetworkError::TooManyRedirects,
        CURLE_SSL_CONNECT_ERROR => Requests_NetworkError::SSLHandshakeFailed,
        CURLE_PEER_FAILED_VERIFICATION => Requests_NetworkError::SSLVerificationFailed,
        CURLE_SSL_CACERT_BADFILE => Requests_NetworkError::SSLRootCertificatesUnavailable,
        CURLE_URL_MALFORMAT => Requests_NetworkError::MalformedUrl,
        CURLE_PARTIAL_FILE => Requests_NetworkError::IncompleteContent,
        CURLE_BAD_CONTENT_ENCODING => Requests_NetworkError::InvalidContentEncoding,
        _ => Requests_NetworkError::Unknown,
    }
}

fn to_wire_headers(headers: &HeaderList) -> Vec<HTTP_Header> {
    headers
        .headers()
        .iter()
        .map(|header| HTTP_Header {
            name: ByteString(header.name.clone()),
            value: ByteString(header.value.clone()),
        })
        .collect()
}

fn from_wire_headers(headers: Vec<HTTP_Header>) -> HeaderList {
    headers
        .into_iter()
        .map(|header| Header::new(header.name.0, header.value.0))
        .collect::<Vec<_>>()
        .into()
}

/// Removes, for each of these headers, the first header that has its name and its value.
fn remove_headers(headers: &mut HeaderList, to_remove: &[Header]) {
    for removed in to_remove {
        let mut is_removed = false;
        headers.delete_all_matching(|header| {
            let matches =
                !is_removed && header.name.eq_ignore_ascii_case(&removed.name) && header.value == removed.value;
            is_removed |= matches;
            matches
        });
    }
}

/// The same-site context of a request that carries no page's cookies.
const CROSS_SITE_CONTEXT: HTTP_Cookie_SameSiteContext = HTTP_Cookie_SameSiteContext {
    status: HTTP_Cookie_SameSiteStatus::CrossSite,
    is_top_level_navigation: false,
    is_safe_method: false,
};

/// Whether a request with this method can be sent again without repeating a side effect on the server.
fn is_safe_method(method: &[u8]) -> bool {
    [b"GET".as_slice(), b"HEAD", b"OPTIONS"].contains(&method)
}

/// Brackets an IPv6 address for a `CURLOPT_CONNECT_TO` entry, so that its colons don't read as port separators.
fn bracket_ipv6_address(host: &str) -> String {
    if host.contains(':') {
        format!("[{host}]")
    } else {
        host.to_owned()
    }
}

pub fn to_wire_cookie(cookie: ParsedCookie) -> HTTP_Cookie_ParsedCookie {
    HTTP_Cookie_ParsedCookie {
        name: Utf8String::from(cookie.name),
        value: Utf8String::from(cookie.value),
        expiry_time_from_expires_attribute: cookie.expiry_time_from_expires_attribute,
        expiry_time_from_max_age_attribute: cookie.expiry_time_from_max_age_attribute,
        domain: cookie.domain.map(Utf8String::from),
        path: cookie.path.map(Utf8String::from),
        secure_attribute_present: cookie.secure_attribute_present,
        http_only_attribute_present: cookie.http_only_attribute_present,
        same_site_attribute: HTTP_Cookie_SameSite(cookie.same_site_attribute),
    }
}

unsafe extern "C" fn on_header_received(
    buffer: *mut c_char,
    size: usize,
    count: usize,
    user_data: *mut c_void,
) -> usize {
    let total_size = size * count;
    // SAFETY: libcurl passes the request that the easy handle was given, which is alive while the handle is, and
    //         `total_size` bytes of a header line.
    let (request, header_line) = unsafe {
        (
            &*user_data.cast::<RefCell<Request>>(),
            ak::slice_from_raw_parts(buffer.cast::<u8>().cast_const(), total_size),
        )
    };
    let mut request = request.borrow_mut();
    request.mark_activity();

    // libcurl reports interim responses too; retain only the final header block.
    if header_line.starts_with(b"HTTP/") {
        request.response_headers.clear();
        request.reason_phrase = None;
        if request.web_request.is_some() {
            request.web_request_ip = request.acquire_peer_ip();
        }

        let mut parts = header_line.splitn(3, |&byte| byte == b' ');
        if let (Some(http_version), Some(_status_code)) = (parts.next(), parts.next()) {
            // NB: Observers need the HTTP version before the response body finishes.
            request.http_version = http_version.to_ascii_lowercase();
            if request.http_version == b"http/2" {
                request.note_http2_connection();
            }

            // We need to extract the HTTP reason phrase since it can be a custom value. Fetching infrastructure needs
            // this value for setting the status message.
            let reason_phrase = parts.next().map(normalize_header_value).unwrap_or_default();
            if !reason_phrase.is_empty() {
                request.reason_phrase = Some(isomorphic_decode(reason_phrase));
            }
        }

        return total_size;
    }

    if let Some(colon_index) = header_line.iter().position(|&byte| byte == b':') {
        if request.response_headers.headers().len() >= MAXIMUM_RESPONSE_HEADER_COUNT {
            ak::warnln!(
                "Request::on_header_received: Aborting request with more than {MAXIMUM_RESPONSE_HEADER_COUNT} response headers"
            );
            return CURL_WRITEFUNC_ERROR;
        }

        let name = normalize_header_value(&header_line[..colon_index]);
        let value = normalize_header_value(&header_line[colon_index + 1..]);

        // https://fetch.spec.whatwg.org/#concept-header-list-append
        // NB: Appending sets the name to that of the first header of the list with the same name.
        request.response_headers.append(Header::new(name, value));
    }

    total_size
}

unsafe extern "C" fn on_data_received(buffer: *mut c_char, size: usize, count: usize, user_data: *mut c_void) -> usize {
    let total_size = size * count;
    // SAFETY: libcurl passes the request that the easy handle was given, which is alive while the handle is, and
    //         `total_size` bytes of the response body.
    let (request, bytes) = unsafe {
        (
            &*user_data.cast::<RefCell<Request>>(),
            ak::slice_from_raw_parts(buffer.cast::<u8>().cast_const(), total_size),
        )
    };
    let mut request = request.borrow_mut();
    request.mark_activity();

    if request.is_revalidation_request() {
        // If we arrive here, we did not receive an HTTP 304 response code. We must remove the cache entry and inform
        // the client of the new response headers and data.
        // NB: This comes before the cookies of the response are stored, as the response is one like any other from here
        //     on, which the webRequest listeners of extensions see first.
        let still_cached = request
            .cache_entry_reader
            .as_ref()
            .is_some_and(CacheEntryReader::has_response);
        if request.revalidation_failed().is_err() {
            return CURL_WRITEFUNC_ERROR;
        }

        // Don't put the response back in the cache if it was cleared during revalidation.
        if still_cached {
            request.cache_entry_writer = request.create_disk_cache_entry().ok().flatten();
        }
    }

    // libcurl delivers the same data again once the transfer is unpaused.
    if request.defer_until_response_cookies_and_hsts_policy_are_stored(ResponseStorageContinuation::UnpauseTransfer) {
        return CURL_WRITEFUNC_PAUSE;
    }

    // The client has yet to read what was received before, so leave the rest with the server for now. This only
    // happens while something waits for the client to read, which is what unpauses the transfer.
    //
    // A response that is being stored is received regardless, as other requests may be waiting for its cache entry,
    // and those are not to be held up by a client that does not read.
    if request.is_waiting_for_client_to_read
        && request.cache_entry_writer.is_none()
        && request.response_buffer.len() >= MAXIMUM_BUFFERED_RESPONSE_BODY_SIZE
    {
        request.is_transfer_paused_for_client = true;
        #[cfg(test)]
        BUFFERED_SIZE_AT_LAST_PAUSE.set(Some(request.response_buffer.len()));
        return CURL_WRITEFUNC_PAUSE;
    }

    // NB: This pauses a response that is being stored too, as what arrives has to wait for the filter, or what the
    //     filter writes for the client, somewhere.
    if request
        .response_body_filter
        .as_ref()
        .is_some_and(|filter| !filter.wants_input())
        || (request.response_body_filter.is_some() && !request.response_body_filter_output_has_room())
    {
        request.is_transfer_paused_for_filter = true;
        return CURL_WRITEFUNC_PAUSE;
    }

    if matches!(request.kind, RequestType::Fetch | RequestType::BackgroundRevalidation)
        && let Some(wire_stats) = &mut request.wire_stats
    {
        wire_stats.record_chunk(total_size);
    }

    request.transfer_headers_to_client_if_needed();
    request.write_to_disk_cache(bytes);

    if request.kind == RequestType::BackgroundRevalidation {
        return total_size;
    }

    if let Some(filter) = &mut request.response_body_filter {
        if filter.take_input(bytes) {
            request.pump_response_body_filter();
            return total_size;
        }
        request.give_up_response_body_filter();
    }

    request.write_response_body(bytes);

    if let Err(error) = request.write_queued_bytes_without_blocking() {
        ak::warnln!(
            "Request::on_data_received: Aborting request because error occurred whilst writing data to the client: {error}"
        );
        return CURL_WRITEFUNC_ERROR;
    }

    total_size
}

unsafe extern "C" fn on_transfer_progress(
    user_data: *mut c_void,
    _download_total: curl_off_t,
    download_now: curl_off_t,
    _upload_total: curl_off_t,
    upload_now: curl_off_t,
) -> c_int {
    let bytes_sent = u64::try_from(upload_now).unwrap_or(0);
    if bytes_sent == 0 && !(REQUESTSERVER_WIRE_DEBUG && download_now > 0) {
        return 0;
    }

    // SAFETY: libcurl passes the request that the easy handle was given, which is alive while the handle is.
    let request = unsafe { &*user_data.cast::<RefCell<Request>>() };
    // NB: libcurl also reports progress as it hands a response over, which is when the request is in use already.
    if let Ok(mut request) = request.try_borrow_mut() {
        if bytes_sent > 0 {
            request.did_send_request_body_bytes(bytes_sent);
        }
        if let Some(wire_stats) = &mut request.wire_stats {
            wire_stats.record_wire_progress(download_now);
        }
    }
    0
}

impl Request {
    fn new(server: &Rc<Server>, client: &Rc<Client>, kind: RequestType, parameters: FetchParameters) -> RequestRef {
        // A response for another site only passes through this RequestServer on its way to that site's own, which is
        // the one to cache it.
        let disk_cache = parameters
            .network_isolation_key
            .as_ref()
            .filter(|key| {
                key.frame_site.is_some()
                    && !client.is_private
                    && server.process_keeps_responses_under(&key.top_level_site)
            })
            .and_then(|_| server.options.disk_cache.clone());
        let disk_cache_partition = parameters.network_isolation_key.as_ref().and_then(disk_cache_partition);

        Rc::new_cyclic(|this| {
            RefCell::new(Self {
                this: this.clone(),
                server: server.clone(),
                client: client.clone(),
                multi: client.http_multi(
                    parameters.network_isolation_key.as_ref(),
                    parameters.include_credentials,
                ),
                resolver: client.resolver.clone(),
                request_id: parameters.request_id,
                kind,
                state: State::Init,
                web_request: parameters.web_request,
                web_request_state: WebRequestState::NotAsked,
                web_request_extension_id: 0,
                web_request_finish_reported: false,
                web_request_ip: ByteString::default(),
                web_request_send_headers_state: WebRequestState::NotAsked,
                proxy_choice_state: WebRequestState::NotAsked,
                proxy_candidates: None,
                web_request_headers_state: WebRequestHeadersState::NotAsked,
                web_request_sent_headers: None,
                web_request_client_headers: None,
                web_request_redirect: None,
                cookie_generation: 0,
                appended_cookie_header: false,
                not_modified_storage_headers: Vec::new(),
                cache_validator_headers: Vec::new(),
                authentication_entry_id: parameters.authentication_entry_id,
                stored_authorization: None,
                sent_stored_authorization: false,
                cached_response_is_to_credentials: false,
                response_storage_state: ResponseStorageState::NotStarted,
                response_storage_continuation: None,
                pending_response_storage: None,
                network_isolation_key: parameters.network_isolation_key,
                disk_cache,
                disk_cache_partition,
                cache_handle: Rc::new(CacheHandle {
                    request: this.clone(),
                    is_revalidation_request: Cell::new(false),
                    last_activity_time: Cell::new(Some(Instant::now())),
                }),
                cache_entry_reader: None,
                cache_entry_writer: None,
                cache_mode: parameters.cache_mode,
                cache_status: CacheStatus::Unknown,
                cache_entry_was_revalidated: false,
                wait_for_cache_timer: None,
                started_waiting_for_cache_at: None,
                transferred_body_file: None,
                request_start_time: UnixDateTime::now(),
                received_at: Instant::now(),
                host_lookup_started_at: None,
                host_lookup_ended_at: None,
                transfer_started_at: None,
                export: None,
                import: None,
                performance_origin: parameters.originating_page_id.map(|page_id| (client.id, page_id)),
                proxy_choice_context: parameters.proxy_choice_context,
                performance_generation: server.network_usage.generation(),
                sampled_download_bytes: 0,
                sampled_upload_bytes: 0,
                easy: None,
                easy_is_in_multi: false,
                notify_on_cache_miss: parameters.notify_on_cache_miss,
                informed_client_requires_network: false,
                informed_client_request_started: false,
                curl_result_code: None,
                resolved_addresses: None,
                proxy: None,
                resolved_proxy: None,
                alternative_service: None,
                alternative_services_disabled: false,
                aia_collector: None,
                aia_fetch_count: 0,
                connect_cache_level: RequestServer_CacheLevel::ResolveOnly,
                url: parameters.url,
                wire_url: parameters.wire_url,
                method: parameters.method,
                request_headers: parameters.request_headers,
                request_body: Rc::new(parameters.request_body),
                reported_request_body_bytes: 0,
                last_request_body_report_time: None,
                include_credentials: parameters.include_credentials,
                same_site_context: parameters.same_site_context,
                status_code: None,
                reason_phrase: None,
                http_version: Vec::new(),
                response_headers: HeaderList::new(),
                redirected_by_extension: false,
                sent_response_headers_to_client: false,
                response_buffer: ByteQueue::default(),
                client_request_pipe: None,
                is_waiting_for_client_to_read: false,
                is_transfer_paused_for_client: false,
                bytes_transferred_to_client: 0,
                network_error: None,
                timing_info: None,
                address_selection_hint: parameters.address_selection_hint,
                supplied_credentials: None,
                was_answered_with_supplied_credentials: false,
                transfer_lease: parameters.transfer_lease,
                network_connection_keep_alive: None,
                response_body_prefix: Vec::new(),
                empty_response_body_timing: None,
                response_body_state: ResponseBodyState::Arriving,
                response_body_prefix_reads: Vec::new(),
                wire_stats: WireStats::create_if_enabled(),
                requested_response_body_filter_id: None,
                response_body_filter: None,
                response_body_was_filtered: false,
                is_transfer_paused_for_filter: false,
                filtered_cache_body: None,
            })
        })
    }

    /// Starts a request that fetches a URL for a client.
    pub fn fetch(server: &Rc<Server>, client: &Rc<Client>, parameters: FetchParameters) -> RequestRef {
        let request = Self::new(server, client, RequestType::Fetch, parameters);
        request.borrow_mut().process();
        request
    }

    /// Starts a request that refreshes a stored response in the background. No client is told about it.
    pub fn revalidate(server: &Rc<Server>, client: &Rc<Client>, parameters: FetchParameters) -> RequestRef {
        let request = Self::new(server, client, RequestType::BackgroundRevalidation, parameters);
        request.borrow_mut().process();
        request
    }

    /// Starts a request that delivers a response that another RequestServer is fetching.
    pub fn import(
        server: &Rc<Server>,
        client: &Rc<Client>,
        request_id: u64,
        url: Url,
        exported: Requests_ExportedRequest,
        transfer_lease: Option<TransferLeaseKey>,
    ) -> RequestRef {
        let parameters = FetchParameters {
            request_id,
            url,
            wire_url: exported.url,
            method: exported.method.0,
            request_headers: from_wire_headers(exported.request_headers),
            request_body: Vec::new(),
            cache_mode: CacheMode::Default,
            network_isolation_key: exported.network_isolation_key,
            include_credentials: HTTP_Cookie_IncludeCredentials::No,
            same_site_context: CROSS_SITE_CONTEXT,
            transfer_lease,
            address_selection_hint: None,
            notify_on_cache_miss: false,
            originating_page_id: None,
            proxy_choice_context: None,
            web_request: None,
            authentication_entry_id: None,
        };
        let request = Self::new(server, client, RequestType::Imported, parameters);
        {
            let mut request = request.borrow_mut();
            request.request_start_time = exported.request_start_time;
            request.status_code = exported.status_code;
            request.reason_phrase = exported
                .reason_phrase
                .and_then(|reason_phrase| reason_phrase.into_string().ok());
            request.response_headers = from_wire_headers(exported.response_headers);
            request.import = Some(Import {
                body_reader: None,
                status_reader: None,
                body_ended: false,
                may_rely_on_certificate_exception: exported.may_rely_on_certificate_exception,
                is_changed_by_extension: exported.is_changed_by_extension,
                sent_stored_authorization: exported.sent_stored_authorization,
                status_bytes: Vec::new(),
                timing_info: None,
                network_error: None,
            });
            match exported.body {
                Requests_ExportedRequestBody::Streamed { body, status } => {
                    request.state = State::ReadImported;
                    request.handle_read_imported_state(
                        UnwatchedPipeEnd::from_file(body),
                        UnwatchedPipeEnd::from_file(status),
                    );
                }
                Requests_ExportedRequestBody::File {
                    file,
                    offset,
                    size,
                    timing_info,
                } => {
                    let body_file = CacheEntryBodyFile {
                        file: std::fs::File::from(file.0),
                        offset,
                        size,
                    };
                    request.deliver_imported_body_file(body_file, timing_info);
                }
            }
        }
        request
    }

    /// Hands the response over to the RequestServer of the site that navigates to it. A complete response from the
    /// disk cache goes as the file that holds its body. Otherwise, this RequestServer keeps fetching the response, and
    /// streams it to the other one.
    pub fn export_response(&mut self) -> Result<Requests_ExportedRequest, &'static str> {
        if self.kind != RequestType::Fetch || self.export.is_some() {
            return Err("Only a fetched response can be exported");
        }
        let body = if self.state == State::Complete
            && let Some(body_file) = self.transferred_body_file.take()
        {
            Requests_ExportedRequestBody::File {
                file: file_to_send(body_file.file),
                offset: body_file.offset,
                size: body_file.size,
                timing_info: self.timing_info.unwrap_or_default(),
            }
        } else {
            self.export_streamed_body()?
        };

        let exported = Requests_ExportedRequest {
            network_isolation_key: self.network_isolation_key.clone(),
            url: self.wire_url.clone(),
            method: ByteString(self.method.clone()),
            request_headers: to_wire_headers(&self.request_headers),
            request_start_time: self.request_start_time,
            status_code: self.status_code,
            reason_phrase: self.reason_phrase.clone().map(Utf8String::from),
            response_headers: to_wire_headers(self.client_response_headers()),
            may_rely_on_certificate_exception: self.may_rely_on_certificate_exception(),
            is_changed_by_extension: self.web_request_sent_headers.is_some()
                || self.web_request_client_headers.is_some()
                || self.was_answered_with_supplied_credentials,
            sent_stored_authorization: self.response_is_to_credentials(),
            body,
        };

        self.release_transfer_lease();
        self.client.post(request_client::messages::RequestTransferred {
            request_id: self.request_id,
        });

        // If the transfer is already over, the whole body is in the pipe, and only the outcome is left to send.
        if self.is_complete() {
            self.write_export_result();
        }

        Ok(exported)
    }

    /// Sets up the pipes that the body of the response and then the outcome of its transfer go through.
    fn export_streamed_body(&mut self) -> Result<Requests_ExportedRequestBody, &'static str> {
        let Some(pipe) = self
            .client_request_pipe
            .as_ref()
            .filter(|_| self.sent_response_headers_to_client)
        else {
            return Err("The response head has not arrived yet");
        };

        let (status, status_of_importer) = pipe::status().map_err(|_| "Failed to create the status pipe")?;
        let status = Rc::new(
            status
                .watch(Interest::READABLE)
                .map_err(|_| "Failed to watch the status pipe")?,
        );
        let body = pipe
            .reader
            .duplicate()
            .map_err(|_| "Failed to duplicate the request pipe")?;

        let watcher = tokio::task::spawn_local(watch_pipe_for_request(
            self.this.clone(),
            status.clone(),
            Request::importer_went_away,
        ));
        self.export = Some(Export {
            status: Some(status),
            watcher: Some(watcher),
        });

        Ok(Requests_ExportedRequestBody::Streamed {
            body: body.into_file(),
            status: status_of_importer.into_file(),
        })
    }

    fn write_export_result(&mut self) {
        let Some(status) = self.export.as_mut().and_then(|export| export.status.take()) else {
            return;
        };

        let result = ExportedRequestResult {
            timing_info: self.acquire_timing_info(),
            network_error: self.network_error,
        }
        .to_bytes();
        let _ = status.write(&result);

        if let Some(export) = &mut self.export {
            export.close();
        }
    }

    /// Stops the transfer once the importing RequestServer has closed its end of the status pipe, which it does when
    /// it has no more use for the response. Returns whether to keep watching the pipe.
    fn importer_went_away(&mut self, status: &PipeEnd) -> bool {
        let mut byte = [0];
        if !matches!(status.read(&mut byte), Received::Closed) {
            return true;
        }

        if let Some(export) = &mut self.export {
            export.close();
        }
        if self.is_complete() {
            return false;
        }

        self.free_curl_structs();
        self.fail_with(Requests_NetworkError::Unknown);
        false
    }

    /// Delivers a complete response that the exporting RequestServer read from its disk cache, as the file that holds
    /// its body.
    fn deliver_imported_body_file(&mut self, body_file: CacheEntryBodyFile, timing_info: Requests_RequestTimingInfo) {
        if let Some(import) = &mut self.import {
            import.timing_info = Some(timing_info);
        }
        let Ok(file) = body_file.file.try_clone() else {
            return self.fail_with(Requests_NetworkError::Unknown);
        };
        let prefix = if self.transfer_lease.is_some() {
            let Ok(prefix) = read_body_file_prefix(&body_file) else {
                return self.fail_with(Requests_NetworkError::CacheReadFailed);
            };
            prefix
        } else {
            Vec::new()
        };

        self.cache_status = CacheStatus::NotCached;
        self.transfer_headers_to_client_if_needed();
        self.keep_response_body_prefix(&prefix);

        self.bytes_transferred_to_client = body_file.size;
        self.transferred_body_file = Some(body_file);
        self.curl_result_code = Some(CURLE_OK);
        self.send_transferred_body_file_to_client(file);
        self.transition_to_state(State::Complete);
    }

    fn handle_read_imported_state(&mut self, body: UnwatchedPipeEnd, status: UnwatchedPipeEnd) {
        if self.inform_client_request_started().is_err() {
            return;
        }

        self.cache_status = CacheStatus::NotCached;
        if let Ok(Some(cache_entry_writer)) = self.create_disk_cache_entry() {
            self.cache_entry_writer = Some(cache_entry_writer);
            self.cache_status = CacheStatus::Unknown;
        }

        self.transfer_headers_to_client_if_needed();

        let (Ok(body), Ok(status)) = (body.watch(Interest::READABLE), status.watch(Interest::READABLE)) else {
            return self.fail_with(Requests_NetworkError::Unknown);
        };

        let body_reader = tokio::task::spawn_local(watch_pipe_for_request(
            self.this.clone(),
            Rc::new(body),
            Request::read_imported_body,
        ));
        let status_reader = tokio::task::spawn_local(watch_pipe_for_request(
            self.this.clone(),
            Rc::new(status),
            Request::read_imported_status,
        ));
        if let Some(import) = &mut self.import {
            import.body_reader = Some(body_reader);
            import.status_reader = Some(status_reader);
        }
    }

    fn read_imported_body(&mut self, body: &PipeEnd) -> bool {
        let mut buffer = vec![0; 64 * 1024];
        loop {
            let byte_count = match body.read(&mut buffer) {
                Received::Bytes(byte_count) => byte_count,
                Received::WouldBlock => return true,
                Received::Closed => {
                    if let Some(import) = &mut self.import {
                        import.body_ended = true;
                        // NB: The reader task is the caller. It ends by returning, so its handle is only dropped.
                        drop(import.body_reader.take());
                    }
                    self.complete_import_if_finished();
                    return false;
                }
            };

            self.mark_activity();
            let bytes = &buffer[..byte_count];
            self.write_to_disk_cache(bytes);
            self.keep_response_body_prefix(bytes);
            self.response_buffer.write(bytes);

            if let Err(error) = self.write_queued_bytes_without_blocking() {
                ak::warnln!(
                    "Request::read_imported_body: Aborting request because error occurred whilst writing data to the client: {error}"
                );
                self.fail_with(Requests_NetworkError::Unknown);
                return false;
            }
        }
    }

    fn read_imported_status(&mut self, status: &PipeEnd) -> bool {
        let Some(import) = &mut self.import else {
            return false;
        };

        // NB: The exporting RequestServer closes the pipe once it has written the outcome of the transfer.
        let mut buffer = [0; 256];
        loop {
            match status.read(&mut buffer) {
                Received::Bytes(byte_count) => import.status_bytes.extend_from_slice(&buffer[..byte_count]),
                Received::WouldBlock => return true,
                Received::Closed => break,
            }
        }

        // NB: As with the body reader, this task is the caller, and ends by returning.
        drop(import.status_reader.take());

        if let Some(result) = ExportedRequestResult::from_bytes(&import.status_bytes) {
            import.timing_info = Some(result.timing_info);
            import.network_error = result.network_error;
        } else {
            // The exporting RequestServer went away before the transfer was over.
            import.timing_info = Some(Requests_RequestTimingInfo::default());
            import.network_error = Some(Requests_NetworkError::Unknown);
        }

        self.complete_import_if_finished();
        false
    }

    fn complete_import_if_finished(&mut self) {
        let Some(import) = &self.import else {
            return;
        };
        if !import.body_ended || import.timing_info.is_none() || self.curl_result_code.is_some() {
            return;
        }
        let outcome = if import.network_error.is_some() {
            DiskCacheEntryOutcome::Incomplete
        } else {
            DiskCacheEntryOutcome::Complete
        };

        self.curl_result_code = Some(CURLE_OK);
        self.close_disk_cache_entry(outcome);
        if self.write_queued_bytes_without_blocking().is_err() {
            self.fail_with(Requests_NetworkError::Unknown);
        }
    }

    /// Starts a request that resolves the host of a URL and, depending on the cache level, connects to it.
    pub fn connect(
        server: &Rc<Server>,
        client: &Rc<Client>,
        request_id: u64,
        url: Url,
        wire_url: URL_URL,
        cache_level: RequestServer_CacheLevel,
        include_credentials: HTTP_Cookie_IncludeCredentials,
    ) -> RequestRef {
        let parameters = FetchParameters {
            request_id,
            url,
            wire_url,
            method: Vec::new(),
            request_headers: HeaderList::new(),
            request_body: Vec::new(),
            cache_mode: CacheMode::Default,
            network_isolation_key: None,
            include_credentials,
            same_site_context: CROSS_SITE_CONTEXT,
            transfer_lease: None,
            address_selection_hint: None,
            notify_on_cache_miss: false,
            originating_page_id: None,
            proxy_choice_context: None,
            web_request: None,
            authentication_entry_id: None,
        };
        let request = Self::new(server, client, RequestType::Connect, parameters);
        {
            let mut request = request.borrow_mut();
            request.connect_cache_level = cache_level;
            request.transition_to_state(State::DnsLookup);
        }
        request
    }

    /// Reports the bytes that the transfer has sent and received since the last sample to the performance monitor.
    pub fn sample_network_usage(&mut self) {
        let server = self.server.clone();
        let monitor = &server.network_usage;
        let Some((client_id, page_id)) = self.performance_origin.filter(|_| monitor.is_enabled()) else {
            return;
        };
        let Some(easy) = &self.easy else {
            self.sampled_download_bytes = 0;
            self.sampled_upload_bytes = 0;
            self.performance_generation = monitor.generation();
            return;
        };

        let (Some(downloaded), Some(uploaded)) = (
            easy.offset_info(CURLINFO_SIZE_DOWNLOAD_T),
            easy.offset_info(CURLINFO_SIZE_UPLOAD_T),
        ) else {
            return;
        };
        let (Ok(download_bytes), Ok(upload_bytes)) = (u64::try_from(downloaded), u64::try_from(uploaded)) else {
            return;
        };

        if self.performance_generation == monitor.generation() {
            // NB: libcurl counts from zero again when a transfer restarts, so a count below the last sample is all new.
            let since_last_sample = |bytes: u64, sampled_bytes: u64| bytes.checked_sub(sampled_bytes).unwrap_or(bytes);
            monitor.add(
                client_id,
                page_id,
                since_last_sample(download_bytes, self.sampled_download_bytes),
                since_last_sample(upload_bytes, self.sampled_upload_bytes),
            );
        }
        self.sampled_download_bytes = download_bytes;
        self.sampled_upload_bytes = upload_bytes;
        self.performance_generation = monitor.generation();
    }

    pub fn kind(&self) -> RequestType {
        self.kind
    }

    fn mark_activity(&self) {
        self.cache_handle.last_activity_time.set(Some(Instant::now()));
    }

    /// The URL as the disk cache keys it, without its credentials and its fragment.
    fn cache_url(&self) -> String {
        if !self.url.includes_credentials() {
            return self.url.serialize(ExcludeFragment::Yes).to_owned();
        }
        let mut url = self.url.clone();
        url.set_username("");
        url.set_password("");
        url.serialize(ExcludeFragment::Yes).to_owned()
    }

    fn is_revalidation_request(&self) -> bool {
        match self.kind {
            RequestType::Fetch => self
                .cache_entry_reader
                .as_ref()
                .is_some_and(|reader| reader.revalidation_type() == RevalidationType::MustRevalidate),
            RequestType::Connect | RequestType::Imported => false,
            RequestType::BackgroundRevalidation => self.cache_entry_reader.is_some(),
        }
    }

    /// Sets the cache entry reader, and updates what the disk cache sees of the request to match.
    fn set_cache_entry_reader(&mut self, cache_entry_reader: Option<CacheEntryReader>) {
        self.cache_entry_reader = cache_entry_reader;
        self.cache_handle
            .is_revalidation_request
            .set(self.is_revalidation_request());
    }

    fn is_testing_disk_cache(&self) -> bool {
        self.disk_cache
            .as_ref()
            .is_some_and(|disk_cache| disk_cache.mode() == DiskCacheMode::Testing)
    }

    fn is_cache_only_request(&self) -> bool {
        if self.cache_mode == CacheMode::OnlyIfCached {
            return true;
        }
        self.request_headers.get(b"Cache-Control").is_some_and(|cache_control| {
            cache_control
                .to_ascii_lowercase()
                .windows(b"only-if-cached".len())
                .any(|window| window == b"only-if-cached")
        })
    }

    /// Called by the disk cache when the entry that the request waited for has closed. The request then asks for an
    /// entry again.
    fn notify_request_unblocked(&mut self) {
        // The wait may already have timed out, in which case this request went on without the disk cache.
        if self.state != State::WaitForCache {
            return;
        }
        if let Some(timer) = self.wait_for_cache_timer.take() {
            timer.abort();
        }
        self.transition_to_state(State::Init);
    }

    fn revalidation_failed(&mut self) -> Result<(), ()> {
        if self.kind == RequestType::BackgroundRevalidation && self.is_testing_disk_cache() {
            self.response_headers
                .set(Header::new(TEST_CACHE_REVALIDATION_STATUS_HEADER, b"expired"));
        }

        if let Some(mut cache_entry_reader) = self.cache_entry_reader.take() {
            cache_entry_reader.revalidation_failed();
        }
        self.set_cache_entry_reader(None);

        self.inform_client_request_started()
    }

    /// Asks the disk cache for an entry to store the response in. Gives nothing if the response is not to be stored.
    fn create_disk_cache_entry(&self) -> Result<Option<CacheEntryWriter>, CacheHasOpenEntry> {
        let (Some(disk_cache), Some(partition)) = (&self.disk_cache, &self.disk_cache_partition) else {
            return Ok(None);
        };
        // NB: A response to supplied credentials is for those who have them only.
        if self.web_request_sent_headers.is_some()
            || self.was_answered_with_supplied_credentials
            || self
                .import
                .as_ref()
                .is_some_and(|import| import.is_changed_by_extension)
        {
            return Ok(None);
        }
        let cache_handle: Rc<dyn CacheRequest> = self.cache_handle.clone();
        disk_cache.create_entry(
            &cache_handle,
            partition,
            &self.cache_url(),
            &self.method,
            &self.request_headers,
            self.request_start_time,
        )
    }

    fn response_is_to_credentials(&self) -> bool {
        self.sent_stored_authorization
            || self.cached_response_is_to_credentials
            || self
                .import
                .as_ref()
                .is_some_and(|import| import.sent_stored_authorization)
    }

    fn write_to_disk_cache(&mut self, bytes: &[u8]) {
        if let Some(cache_entry_writer) = &mut self.cache_entry_writer
            && cache_entry_writer.write_data(bytes).is_err()
        {
            self.cache_entry_writer = None;
        }
    }

    fn close_disk_cache_entry(&mut self, outcome: DiskCacheEntryOutcome) {
        let Some(mut cache_entry_writer) = self.cache_entry_writer.take() else {
            return;
        };
        if self.response_is_to_credentials() {
            cache_entry_writer.set_request_sent_stored_authorization();
        }

        if outcome == DiskCacheEntryOutcome::Incomplete {
            cache_entry_writer.remove_incomplete_entry();
        } else if self.delivers_response_to_client()
            && self.export.is_none()
            && !self.response_body_was_filtered
            && cache_entry_writer.body_size() >= page_size()
        {
            // The client may still be reading the response through its pipe, which this file doesn't replace.
            if let Ok(body_file) = cache_entry_writer.flush_and_take_body_file(&self.request_headers) {
                self.client
                    .post(request_client::messages::RequestCachedBodyFileAvailable {
                        request_id: self.request_id,
                        fd: file_to_send(body_file.file),
                        offset: body_file.offset,
                        size: body_file.size,
                    });
            }
        } else {
            let _ = cache_entry_writer.flush(&self.request_headers);
        }
    }

    /// Duplicates the descriptor of the body file, for sending to the client.
    fn duplicate_transferred_body_file(&self) -> std::io::Result<std::fs::File> {
        self.transferred_body_file
            .as_ref()
            .expect("the request has a body file to send")
            .file
            .try_clone()
    }

    /// Sends `file`, a duplicate of the body file's descriptor, to the client.
    fn send_transferred_body_file_to_client(&self, file: std::fs::File) {
        let body_file = self
            .transferred_body_file
            .as_ref()
            .expect("the request has a body file to send");
        self.client.post(request_client::messages::RequestBodyFileAvailable {
            request_id: self.request_id,
            fd: file_to_send(file),
            offset: body_file.offset,
            size: body_file.size,
        });
    }

    pub fn request_id(&self) -> u64 {
        self.request_id
    }

    pub fn is_complete(&self) -> bool {
        match self.state {
            State::Error => true,
            // A filter can close with some of its output still waiting for room in the client's pipe.
            State::Complete => {
                !self.delivers_response_to_client() || self.response_body_state == ResponseBodyState::Ended
            }
            _ => false,
        }
    }

    pub fn transfer_lease(&self) -> Option<TransferLeaseKey> {
        self.transfer_lease
    }

    fn cookie_partition_context(&self) -> Option<HTTP_Cookie_PartitionContext> {
        self.network_isolation_key
            .as_ref()
            .map(|key| HTTP_Cookie_PartitionContext {
                top_level_site: key.top_level_site.clone(),
                has_cross_site_ancestor: key.has_cross_site_ancestor,
            })
    }

    fn delivers_response_to_client(&self) -> bool {
        matches!(self.kind, RequestType::Fetch | RequestType::Imported)
    }

    /// Whether the request sends the HTTP authentication credentials that the Hub process stores. A request with
    /// credentials of its own, in a header or in its URL, sends them only for an authentication entry. A request that
    /// was answered with supplied credentials sends only those, as libcurl sends no credentials of its own along with
    /// an `Authorization` header.
    fn sends_stored_credentials(&self) -> bool {
        !self.was_answered_with_supplied_credentials
            && !self.request_headers.contains(b"Authorization")
            && (self.authentication_entry_id.is_some() || !self.url.includes_credentials())
    }

    fn retrieved_http_cookie(&mut self, response: request_server_control_client::messages::RetrieveHttpCookieResponse) {
        self.server.event_loop_watch.note_event_tick("ipc-retrieved-cookie");
        let cookie = response.cookie.as_bytes();
        let authorization = response
            .authorization
            .as_ref()
            .map(|value| value.0.as_slice())
            .zip(response.authentication_entry_id);
        self.mark_lifecycle_event(LifecycleEvent::CookieCompleted);

        // The cookie string goes out as UTF-8. Isomorphic encoding would narrow non-Latin-1 characters to unrelated
        // bytes, CR and LF among them.
        if !cookie.is_empty() {
            self.request_headers.append(Header::new(b"Cookie", cookie));
            self.appended_cookie_header = true;
        }
        if let Some((value, entry_id)) = authorization
            && self.sends_stored_credentials()
        {
            self.stored_authorization = Some(StoredAuthorization {
                value: value.to_vec(),
                entry_id,
            });
        }

        self.transition_to_state(State::Fetch);
    }

    /// The cookies and HSTS policy of a network response are stored by the UI process before the client learns about
    /// the response, so that the client can never observe the response without its cookies. Returns true if the
    /// response has to wait for that, in which case the continuation runs once the UI process has stored them.
    fn defer_until_response_cookies_and_hsts_policy_are_stored(
        &mut self,
        continuation: ResponseStorageContinuation,
    ) -> bool {
        // NB: A webRequest listener may change the headers of the response, which say what to store.
        if self.defer_until_web_request_headers_decided(continuation) {
            return true;
        }

        // Background responses still affect cookies and HSTS.
        if !matches!(self.kind, RequestType::Fetch | RequestType::BackgroundRevalidation) {
            return false;
        }
        // NB: What a 304 that freshens the stored response asks to store is stored with that response, once the
        //     listeners saw it. What any other 304 asks to store is stored now, as the request starts over.
        if self.kind == RequestType::Fetch
            && self.state != State::ReadCache
            && self.is_revalidation_request()
            && self.acquire_status_code() == 304
            && self.not_modified_can_freshen_stored_response()
        {
            return false;
        }

        match self.response_storage_state {
            ResponseStorageState::NotStarted => {}
            ResponseStorageState::Pending => return true,
            ResponseStorageState::Done => return false,
        }
        self.response_storage_state = ResponseStorageState::Done;

        // https://fetch.spec.whatwg.org/#concept-http-network-fetch
        // 15. If includeCredentials is true, then the user agent should parse and store response `Set-Cookie` headers
        //     given request and response.
        let mut cookies = Vec::new();
        if self.include_credentials == HTTP_Cookie_IncludeCredentials::Yes {
            for header in self.client_response_headers().headers() {
                if !header.name.eq_ignore_ascii_case(b"Set-Cookie") {
                    continue;
                }
                let Ok(cookie_string) = std::str::from_utf8(&header.value) else {
                    continue;
                };
                if let Some(cookie) = parse_cookie(self.url.serialize_path(), cookie_string) {
                    cookies.push(to_wire_cookie(cookie));
                }
            }
        }

        // https://www.rfc-editor.org/rfc/rfc6797#section-8.1
        // If an HTTP response, received over a secure transport, includes an STS header field, conforming to the
        // grammar specified in Section 6.1, and there are no underlying secure transport errors or warnings, the UA
        // MUST either note the host as a Known HSTS Host or update the UA's cached information for the Known HSTS Host.
        let mut hsts_policy = None;
        if self.url.scheme() == "https" && self.url.host_kind() == HostKind::Domain {
            // If a UA receives more than one STS header field in an HTTP response message over secure transport, then
            // the UA MUST process only the first such header field.
            hsts_policy = self
                .client_response_headers()
                .headers()
                .iter()
                .find(|header| header.name.eq_ignore_ascii_case(b"Strict-Transport-Security"))
                .and_then(|header| hsts::parse_header(&header.value))
                .map(|policy| HTTP_HSTS_ParsedHSTSPolicy {
                    max_age: policy.max_age,
                    include_sub_domains: policy.include_sub_domains,
                });
        }

        // The Hub process removes an authentication entry that the server rejected before the client learns about the
        // response.
        let rejected_authentication_entry = self.rejected_authentication_entry();

        if cookies.is_empty() && hsts_policy.is_none() && rejected_authentication_entry.is_none() {
            return false;
        }
        if !self.server.has_control_connection() {
            return false;
        }

        self.response_storage_state = ResponseStorageState::Pending;
        self.response_storage_continuation = Some(continuation);
        self.pending_response_storage = Some(PendingResponseStorage {
            cookies,
            hsts_policy,
            rejected_authentication_entry,
        });
        if self.request_response_storage() {
            return true;
        }
        self.response_storage_state = ResponseStorageState::Done;
        self.pending_response_storage = None;
        self.response_storage_continuation = None;
        false
    }

    fn request_response_storage(&mut self) -> bool {
        assert!(self.response_storage_state == ResponseStorageState::Pending);
        let storage = self
            .pending_response_storage
            .as_ref()
            .expect("a pending response storage has what to store");

        self.cookie_generation += 1;
        let generation = self.cookie_generation;
        let this = self.this.clone();
        self.server
            .control
            .call_local(
                request_server_control_client::messages::StoreResponseCookiesAndHstsPolicy {
                    client_id: self.client.id,
                    url: self.wire_url.clone(),
                    partition_context: self.cookie_partition_context(),
                    same_site_context: self.same_site_context,
                    cookies: storage.cookies.clone(),
                    hsts_policy: storage.hsts_policy,
                    rejected_authentication_entry_id: storage
                        .rejected_authentication_entry
                        .as_ref()
                        .map(|entry| entry.entry_id),
                    rejected_authentication_realm: storage
                        .rejected_authentication_entry
                        .as_ref()
                        .map(|entry| ByteString(entry.realm.clone())),
                },
                move |_| {
                    if let Some(request) = this.upgrade() {
                        let mut request = request.borrow_mut();
                        if request.cookie_generation == generation
                            && request.response_storage_state == ResponseStorageState::Pending
                        {
                            request.resume_after_response_storage();
                        }
                    }
                },
            )
            .is_ok()
    }

    fn rejected_authentication_entry(&self) -> Option<RejectedAuthenticationEntry> {
        // The status code of a response from the network is not set until its headers go to the client.
        let status_code = self.status_code.unwrap_or_else(|| self.acquire_status_code());
        if !self.sent_stored_authorization || status_code != 401 {
            return None;
        }
        let entry_id = self.stored_authorization.as_ref()?.entry_id;
        // The realm is that of the challenge that the client gets, which the client stores credentials for, or that of
        // the challenge of the server if the client gets none.
        let challenge = find_a_challenge_for_credentials(self.client_response_headers().values_of(b"WWW-Authenticate"))
            .or_else(|| find_a_challenge_for_credentials(self.response_headers.values_of(b"WWW-Authenticate")))?;
        Some(RejectedAuthenticationEntry {
            entry_id,
            realm: challenge.realm().unwrap_or_default().to_vec(),
        })
    }

    /// Tells the Hub process of the stored credentials that the server rejected, for a response that a webRequest
    /// listener dropped, so that nothing of it is stored.
    fn reject_authentication_entry_of_dropped_response(&self) {
        let Some(rejected) = self.rejected_authentication_entry() else {
            return;
        };
        self.server
            .post_to_control(request_server_control_client::messages::RejectAuthenticationEntry {
                client_id: self.client.id,
                url: self.wire_url.clone(),
                partition_context: self.cookie_partition_context(),
                realm: ByteString(rejected.realm),
                entry_id: rejected.entry_id,
            });
    }

    fn resume_after_response_storage(&mut self) {
        self.response_storage_state = ResponseStorageState::Done;
        self.pending_response_storage = None;

        match self.response_storage_continuation.take() {
            Some(ResponseStorageContinuation::FetchComplete(result_code)) => self.handle_fetch_complete(result_code),
            Some(ResponseStorageContinuation::UnpauseTransfer) => self.unpause_transfer_later(),
            Some(ResponseStorageContinuation::ReadCache) => self.handle_read_cache_state(),
            Some(ResponseStorageContinuation::RetryWithSuppliedCredentials) => self.retry_with_supplied_credentials(),
            None => {}
        }
    }

    /// Unpauses the transfer from a task of its own, so that libcurl delivers the response body again.
    fn unpause_transfer_later(&self) {
        let Some(easy) = self.easy.as_ref().map(Rc::downgrade) else {
            return;
        };
        let (this, multi) = (self.this.clone(), self.multi.clone());
        // NB: libcurl delivers the body from inside the call that unpauses the transfer, so the request must not be
        //     borrowed when that call is made.
        tokio::task::spawn_local(async move {
            let Some(this) = this.upgrade() else {
                return;
            };
            // NB: The task only holds on to the handle while it unpauses it, so that the handle, whose callbacks take
            //     the request, never outlives the request.
            let Some(easy) = easy.upgrade() else {
                return;
            };
            let has_same_handle = this
                .borrow()
                .easy
                .as_ref()
                .is_some_and(|current| Rc::ptr_eq(current, &easy));
            if !has_same_handle {
                return;
            }
            easy.unpause();
            drop(easy);
            drop(this);
            multi.after_libcurl_ran();
        });
    }

    /// Takes the result of the transfer, once libcurl is done with it.
    pub fn notify_fetch_complete(&mut self, mut result_code: c_int) {
        // NB: A request that failed inside one of libcurl's callbacks has already told its client so. libcurl still
        //     reports the transfer that the callback aborted, which there is nothing left to do with.
        if self.is_complete() {
            return;
        }
        self.mark_lifecycle_event(LifecycleEvent::CompleteObserved);

        // NB: Through an HTTPS proxy, the alert that tells the site of the refusal is itself sent over TLS. This clears
        //     OpenSSL's errors, from which libcurl would tell a refused certificate from other failures.
        if result_code == CURLE_SSL_CONNECT_ERROR
            && self
                .aia_collector
                .as_ref()
                .is_some_and(|aia_collector| aia_collector.has_failed_handshake.get())
        {
            result_code = CURLE_PEER_FAILED_VERIFICATION;
        }
        self.handle_fetch_complete(result_code);
    }

    fn mark_lifecycle_event(&mut self, event: LifecycleEvent) {
        if let Some(wire_stats) = &mut self.wire_stats {
            wire_stats.mark_lifecycle_event(event);
        }
    }

    fn handle_fetch_complete(&mut self, result_code: c_int) {
        // NB: A response to a revalidation that is not a 304 replaces the stored one, so it is one like any other from
        //     here on, which the webRequest listeners of extensions see before its cookies are stored. That includes a
        //     response whose content coding failed before any of its body arrived.
        if (result_code == CURLE_OK || result_code == CURLE_BAD_CONTENT_ENCODING)
            && self.kind == RequestType::Fetch
            && self.is_revalidation_request()
            && self.acquire_status_code() != 304
            && self.revalidation_failed().is_err()
        {
            return;
        }

        let continuation = ResponseStorageContinuation::FetchComplete(result_code);
        if result_code == CURLE_OK && self.defer_until_response_cookies_and_hsts_policy_are_stored(continuation) {
            return;
        }

        if matches!(self.kind, RequestType::Fetch | RequestType::BackgroundRevalidation) {
            wire_log::log_network_activity(
                self.url.as_str(),
                &self.method,
                self.easy.as_deref(),
                result_code,
                self.is_revalidation_request(),
                self.kind,
            );
            if let Some(wire_stats) = &self.wire_stats {
                wire_stats.log();
            }
        }

        if result_code == CURLE_OK {
            self.update_alternative_services();

            // NB: A preconnect gets no response that would tell the HTTP version.
            if self.kind == RequestType::Connect
                && self
                    .easy
                    .as_ref()
                    .is_some_and(|easy| easy.long_info(CURLINFO_HTTP_VERSION) == Some(CURL_HTTP_VERSION_2_0))
            {
                self.note_http2_connection();
            }
        }

        // https://www.rfc-editor.org/rfc/rfc7838#section-2.4
        // Furthermore, if the connection to the alternative service fails or is unresponsive, the client MAY fall back
        // to using the origin or another alternative service.
        if self.should_retry_without_alternative_service(result_code) {
            self.give_up_on_alternative_service();
            self.resolved_addresses = None;
            // The origin may present another certificate than the alternative service did.
            if let Some(aia_collector) = &self.aia_collector {
                aia_collector.clear_rejection();
            }
            self.free_curl_structs();
            self.reset_for_retry();
            self.transition_to_state(State::DnsLookup);
            return;
        }

        // NB: A proxy that took the connection works, and only what it says of the site is left to fail, which the site
        //     itself can bring about. So the next proxy, which may be none, is only for one that cannot be reached. A
        //     reused connection has no connect time, but its transfer gets as far as the request. One that timed out as
        //     it waited for its turn has no connection at all.
        let is_proxy_failure = matches!(result_code, CURLE_COULDNT_CONNECT | CURLE_OPERATION_TIMEDOUT)
            && self.easy.as_ref().is_some_and(|easy| {
                easy.offset_info(CURLINFO_CONNECT_TIME_T) == Some(0)
                    && easy.offset_info(CURLINFO_PRETRANSFER_TIME_T) == Some(0)
                    && easy.offset_info(CURLINFO_CONN_ID).is_some_and(|id| id >= 0)
            });
        if is_proxy_failure && self.try_next_proxy() {
            if let Some(aia_collector) = &self.aia_collector {
                aia_collector.clear_rejection();
            }
            self.free_curl_structs();
            self.reset_for_retry();
            self.transition_to_state(State::DnsLookup);
            return;
        }

        if self.should_retry_after_fetching_aia_intermediate(result_code) {
            self.curl_result_code = Some(result_code);
            self.transition_to_state(State::Complete);
            return;
        }

        if self.is_revalidation_request() && self.handle_revalidation_complete(result_code) {
            return;
        }

        // https://fetch.spec.whatwg.org/#concept-http-network-fetch
        // 11. If bytes is failure, then terminate fetchParams's controller.
        // NB: A decoding failure is a body error after the response headers arrived. Expose that response even if
        //     libcurl could not produce a single decoded byte, after storing its cookies and HSTS policy.
        if result_code == CURLE_BAD_CONTENT_ENCODING {
            if self.defer_until_response_cookies_and_hsts_policy_are_stored(continuation) {
                return;
            }
            self.transfer_headers_to_client_if_needed();
        }

        self.curl_result_code = Some(result_code);

        if self.response_buffer.is_empty() {
            self.transition_to_state(State::Complete);
            return;
        }

        // The client hasn't taken the whole response yet, and it may never do so. Requests waiting on the cache entry
        // shouldn't have to wait for it.
        self.close_disk_cache_entry(if result_code == CURLE_OK {
            DiskCacheEntryOutcome::Complete
        } else {
            DiskCacheEntryOutcome::Incomplete
        });
    }

    /// Whether the 304 that the request got may freshen the stored response that it revalidated.
    fn not_modified_can_freshen_stored_response(&self) -> bool {
        // As with storing a response, a 304 that may rely on a certificate exception must not extend a stored one.
        !self.may_rely_on_certificate_exception()
            && self
                .cache_entry_reader
                .as_ref()
                .is_some_and(|reader| can_freshen_stored_response(reader.response_headers(), &self.response_headers))
    }

    /// Takes the result of a transfer that revalidated a stored response. Returns true if that settled what the request
    /// does next, and false if the request goes on to complete with the response that arrived instead.
    fn handle_revalidation_complete(&mut self, result_code: c_int) -> bool {
        let is_not_modified = result_code == CURLE_OK && self.acquire_status_code() == 304;

        if is_not_modified && self.not_modified_can_freshen_stored_response() {
            let is_testing_disk_cache = self.is_testing_disk_cache();
            if self.kind == RequestType::BackgroundRevalidation && is_testing_disk_cache {
                self.response_headers
                    .set(Header::new(TEST_CACHE_REVALIDATION_STATUS_HEADER, b"fresh"));
            }

            let current_time_offset_for_testing =
                compute_current_time_offset_for_testing(is_testing_disk_cache, &self.request_headers);
            if let Some(cache_entry_reader) = &mut self.cache_entry_reader {
                cache_entry_reader.revalidation_succeeded(
                    &self.response_headers,
                    self.request_start_time + current_time_offset_for_testing,
                    UnixDateTime::now() + current_time_offset_for_testing,
                    self.sent_stored_authorization || self.request_headers.contains(b"Authorization"),
                );
            }
            self.cache_entry_was_revalidated = true;
            if self.kind == RequestType::Fetch {
                self.not_modified_storage_headers = self
                    .response_headers
                    .headers()
                    .iter()
                    .filter(|header| {
                        header.name.eq_ignore_ascii_case(b"Set-Cookie")
                            || header.name.eq_ignore_ascii_case(b"Strict-Transport-Security")
                    })
                    .cloned()
                    .collect();
            }

            self.transition_to_state(if self.kind == RequestType::Fetch {
                State::ReadCache
            } else {
                State::Complete
            });
            return true;
        }

        if self.revalidation_failed().is_err() {
            return true;
        }

        // The client did not request this unmatched 304. Retry without the cache's validators and replace the entry.
        if is_not_modified && self.kind == RequestType::Fetch {
            self.free_curl_structs();
            self.remove_cache_validator_headers();
            self.reset_for_retry();
            self.transition_to_state(State::Init);
            return true;
        }

        // Only forward the response to the client if the network request actually produced one. If the request failed
        // at the transport level (e.g. connection refused), there's no response, and the request completes with a
        // network error like any other request whose connection failed. Otherwise, the client would receive an empty
        // response with HTTP status 0, and then wait forever for a body that will never arrive.
        if result_code == CURLE_OK {
            self.transfer_headers_to_client_if_needed();
        }
        false
    }

    /// Notes the connection of the request, which is an HTTP/2 connection, as one to the origin of the request, unless
    /// it is to an alternative service or to a proxy.
    fn note_http2_connection(&self) {
        if self.alternative_service.is_some() || self.proxy.is_some() {
            return;
        }
        let (Some(easy), Some(host)) = (&self.easy, self.url.serialized_host()) else {
            return;
        };
        self.multi.note_http2_connection(easy, host, port_or_default(&self.url));
    }

    fn update_alternative_services(&mut self) {
        if self.proxy.is_some() || self.url.scheme() != "https" {
            return;
        }
        let Some(host) = self.url.serialized_host() else {
            return;
        };
        let Some(alt_svc) = self.response_headers.get(b"Alt-Svc") else {
            return;
        };

        let age = self
            .response_headers
            .get(b"Age")
            .and_then(|value| std::str::from_utf8(&value).ok()?.parse::<u32>().ok())
            .map_or(ak::time::Duration::zero(), |seconds| {
                ak::time::Duration::from_seconds(i64::from(seconds))
            });

        self.server.alternative_services.borrow_mut().update(
            self.client.is_private,
            host,
            port_or_default(&self.url),
            &alt_svc,
            UnixDateTime::now(),
            age,
        );
    }

    fn should_retry_without_alternative_service(&self, curl_result_code: c_int) -> bool {
        if self.alternative_service.is_none() || curl_result_code == CURLE_OK {
            return false;
        }
        if self.sent_response_headers_to_client
            || self.bytes_transferred_to_client > 0
            || !self.response_headers.is_empty()
        {
            return false;
        }

        // Retrying before the handshake completes cannot repeat server-side effects.
        if !is_safe_method(&self.method) {
            let handshake_time = self
                .easy
                .as_ref()
                .and_then(|easy| easy.offset_info(CURLINFO_APPCONNECT_TIME_T));
            if handshake_time != Some(0) {
                return false;
            }
        }

        true
    }

    fn should_retry_after_fetching_aia_intermediate(&self, curl_result_code: c_int) -> bool {
        self.kind == RequestType::Fetch
            && curl_result_code == CURLE_PEER_FAILED_VERIFICATION
            && self
                .aia_collector
                .as_ref()
                .is_some_and(|aia_collector| !aia_collector.pending_urls.borrow().is_empty())
            && self.aia_fetch_count < MAX_AIA_FETCHES_PER_REQUEST
            // NB: The fetch would not go through the proxy that an extension chose for this request.
            && self.proxy_candidate().is_none_or(|candidate| candidate.proxy.is_none())
    }

    fn start_aia_fetch_and_retry(&mut self) {
        let aia_collector = self
            .aia_collector
            .clone()
            .expect("a request that fetches an intermediate certificate verifies certificates");
        self.aia_fetch_count += 1;
        let url = aia_collector.pending_urls.borrow_mut().remove(0);
        aia_collector.attempted_urls.borrow_mut().insert(url.clone());
        if REQUESTSERVER_DEBUG {
            ak::dbgln!(
                "AIA: fetching missing intermediate from {url} (attempt {})",
                self.aia_fetch_count
            );
        }

        // NB: The client answers from a task of its own, so the request is in WaitForAia by the time it does.
        self.transition_to_state(State::WaitForAia);
        self.client.fetch_aia_intermediate(&self.server, url, self.request_id);
    }

    pub fn aia_collector(&self) -> Option<&Rc<AiaCollector>> {
        self.aia_collector.as_ref()
    }

    pub fn retry_after_aia(&mut self) {
        if self.state != State::WaitForAia {
            return;
        }

        // NB: handle_fetch_state() builds everything anew, string lists included.
        self.free_curl_structs();

        self.curl_result_code = None;
        if let Some(aia_collector) = &self.aia_collector {
            aia_collector.pending_urls.borrow_mut().clear();
            aia_collector.clear_rejection();
        }
        self.transition_to_state(State::Fetch);
    }

    fn may_rely_on_certificate_exception(&self) -> bool {
        // Imported responses rely on the exporter to report certificate exceptions this RequestServer cannot see.
        if let Some(import) = &self.import {
            return import.may_rely_on_certificate_exception;
        }
        self.aia_collector
            .as_ref()
            .is_some_and(|aia_collector| has_any_certificate_exception(&aia_collector.host, aia_collector.port))
    }

    /// Makes the easy handle verify the certificate of the server. Returns false if the request failed over it.
    fn configure_certificate_verification(&mut self) -> bool {
        let aia_collector = self
            .aia_collector
            .get_or_insert_with(|| {
                AiaCollector::new(
                    self.client.is_private,
                    self.url.serialized_host().unwrap_or_default().to_owned(),
                    port_or_default(&self.url),
                )
            })
            .clone();
        let result = self.easy.as_ref().map_or(CURLE_OK, |easy| {
            tls::configure_certificate_verification(easy, &aia_collector)
        });
        if result != CURLE_OK {
            self.curl_result_code = Some(result);
            self.transition_to_state(State::Error);
            return false;
        }
        true
    }

    fn reset_for_retry(&mut self) {
        // NB: A requested filter has not started, as no body went to the client, so it filters the response that is
        //     fetched again. The UI process refuses another filter for the request.
        // NB: The listeners see the retried request and its response again, as its cookies and its response may change.
        self.web_request_send_headers_state = WebRequestState::NotAsked;
        self.web_request_sent_headers = None;
        self.web_request_headers_state = WebRequestHeadersState::NotAsked;
        self.web_request_client_headers = None;
        // NB: The retried request adds the validators of the cache again if it still revalidates a stored response.
        if !self.is_revalidation_request() {
            self.remove_cache_validator_headers();
        }
        self.response_headers.clear();
        self.reason_phrase = None;
        self.http_version.clear();
        self.web_request_ip = ByteString::default();
        self.status_code = None;
        self.response_storage_state = ResponseStorageState::NotStarted;
        self.not_modified_storage_headers.clear();
        self.wire_stats = WireStats::create_if_enabled();

        // Refresh cookies on retry, replacing only our own Cookie field. Client fields precede it; validators may
        // follow.
        if std::mem::take(&mut self.appended_cookie_header) {
            let cookie_index = self
                .request_headers
                .headers()
                .iter()
                .rposition(|header| header.name.eq_ignore_ascii_case(b"Cookie"))
                .expect("the request has the Cookie header that was appended to it");

            let mut index = 0;
            self.request_headers.delete_all_matching(|_| {
                let is_appended_cookie_header = index == cookie_index;
                index += 1;
                is_appended_cookie_header
            });
        }
        self.stored_authorization = None;
        self.sent_stored_authorization = false;
        self.cached_response_is_to_credentials = false;
    }

    fn transition_to_state(&mut self, state: State) {
        // Let clients stop waiting for a cache-only result before DNS or a stalled cache writer can delay the response.
        if self.notify_on_cache_miss
            && !self.informed_client_requires_network
            && matches!(state, State::DnsLookup | State::WaitForCache)
        {
            self.informed_client_requires_network = true;
            self.client.post(request_client::messages::RequestRequiresNetwork {
                request_id: self.request_id,
            });
        }

        if REQUESTSERVER_DEBUG {
            ak::dbgln!(
                "Request::Transition[{}]: {} -> {} ({} {})",
                self.request_id,
                self.state.name(),
                state.name(),
                String::from_utf8_lossy(&self.method),
                self.url.as_str()
            );
        }
        self.state = state;
        self.mark_activity();
        self.process();
    }

    fn process(&mut self) {
        match self.state {
            State::Init => self.handle_initial_state(),
            State::ReadCache => self.handle_read_cache_state(),
            State::WaitForCache => self.handle_wait_for_cache_state(),
            State::FailedCacheOnly => self.handle_failed_cache_only_state(),
            // Whatever arrives from the RequestServer that exported the response wakes the request.
            State::ReadImported => {}
            State::ServeSubstitution => self.handle_serve_substitution_state(),
            State::WaitForWebRequest => {}
            State::ServeWebRequestRedirect => self.handle_serve_web_request_redirect_state(),
            // Whoever fetches the intermediate certificate wakes the request.
            State::WaitForAia => {}
            State::DnsLookup => self.handle_dns_lookup_state(),
            State::RetrieveCookie => self.handle_retrieve_cookie_state(),
            State::Connect => self.handle_connect_state(),
            State::Fetch => self.handle_fetch_state(),
            State::Complete => self.handle_complete_state(),
            State::Error => self.handle_error_state(),
        }
    }

    fn handle_initial_state(&mut self) {
        if self.waits_for_web_request_decision() {
            return;
        }

        // Check for resource substitution before anything else.
        if let Some(substitutions) = &self.server.options.resource_substitutions
            && substitutions.lookup(&self.url).is_some()
        {
            self.transition_to_state(State::ServeSubstitution);
            return;
        }

        if self.cache_mode == CacheMode::NoStore {
            self.cache_status = CacheStatus::NotCached;
        } else if let Some(disk_cache) = self.disk_cache.clone() {
            let partition = self
                .disk_cache_partition
                .clone()
                .expect("a request that uses the disk cache has a partition of it");
            let url = self.cache_url();
            let cache_handle: Rc<dyn CacheRequest> = self.cache_handle.clone();

            let open_mode = if self.kind == RequestType::BackgroundRevalidation {
                OpenMode::Revalidate
            } else {
                OpenMode::Read
            };
            let cache_entry_reader = disk_cache.open_entry(
                &cache_handle,
                &partition,
                &url,
                &self.method,
                &self.request_headers,
                self.cache_mode,
                open_mode,
            );
            match cache_entry_reader {
                Ok(cache_entry_reader) => {
                    let revalidation_type = cache_entry_reader.as_ref().map(CacheEntryReader::revalidation_type);
                    self.set_cache_entry_reader(cache_entry_reader);

                    if revalidation_type == Some(RevalidationType::StaleWhileRevalidate) {
                        self.start_revalidation_request();
                    }

                    if revalidation_type.is_some() {
                        self.transition_to_state(if self.is_revalidation_request() {
                            State::DnsLookup
                        } else {
                            State::ReadCache
                        });
                    } else if self.kind == RequestType::BackgroundRevalidation {
                        // If we were not able to open a cache entry reader for revalidation requests, there's no point
                        // in issuing a request over the network.
                        self.transition_to_state(State::Complete);
                    }
                }
                // If an existing entry is open for writing, we must wait for it to complete.
                Err(_) => self.transition_to_state(State::WaitForCache),
            }

            if self.state != State::Init {
                return;
            }

            if self.is_cache_only_request() {
                self.transition_to_state(State::FailedCacheOnly);
                return;
            }

            match self.create_disk_cache_entry() {
                Ok(cache_entry_writer) => {
                    if cache_entry_writer.is_none() {
                        self.cache_status = CacheStatus::NotCached;
                    }
                    self.cache_entry_writer = cache_entry_writer;
                }
                // If an existing entry is open for reading or writing, we must wait for it to complete. An entry being
                // open for reading is a rare case, but may occur if a cached response expired between the existing
                // entry's cache validation and the attempted reader validation when this request was created.
                Err(_) => self.transition_to_state(State::WaitForCache),
            }

            if self.state != State::Init {
                return;
            }
        }

        self.transition_to_state(State::DnsLookup);
    }

    /// Starts a background request that refreshes the stale stored response that this request is answered with.
    fn start_revalidation_request(&self) {
        let Some(network_isolation_key) = self.network_isolation_key.clone() else {
            return;
        };
        self.client.start_revalidation_request(
            &self.server,
            FetchParameters {
                // NB: The client assigns the request ID.
                request_id: 0,
                url: self.url.clone(),
                wire_url: self.wire_url.clone(),
                method: self.method.clone(),
                // Revalidation headers must not leak into the initiating request.
                request_headers: self.request_headers.clone(),
                request_body: self.request_body.as_ref().clone(),
                cache_mode: CacheMode::Default,
                network_isolation_key: Some(network_isolation_key),
                include_credentials: self.include_credentials,
                same_site_context: self.same_site_context,
                transfer_lease: None,
                address_selection_hint: None,
                notify_on_cache_miss: false,
                originating_page_id: None,
                proxy_choice_context: Some((
                    self.performance_origin.map(|(_, page_id)| page_id),
                    self.web_request
                        .clone()
                        .map(|hints| WebRequestHints { chain_id: 0, ..hints }),
                )),
                web_request: None,
                authentication_entry_id: self.authentication_entry_id,
            },
        );
    }

    fn handle_wait_for_cache_state(&mut self) {
        // The disk cache notifies us once the request holding our cache entry open completes. If that request has
        // stalled, it never will: a connection that silently died keeps a transfer alive indefinitely, and the entry
        // it holds would otherwise block every later request for the same URL for the lifetime of this process. So,
        // check on it once a wait limit has passed.
        if self.wait_for_cache_timer.is_some() {
            return;
        }
        if self.started_waiting_for_cache_at.is_none() {
            self.started_waiting_for_cache_at = Some(Instant::now());
        }
        self.start_wait_for_cache_timer(self.server.options.wait_for_cache_timeout);
    }

    fn start_wait_for_cache_timer(&mut self, timeout: Duration) {
        let this = self.this.clone();
        self.wait_for_cache_timer = Some(tokio::task::spawn_local(async move {
            tokio::time::sleep(timeout).await;
            if let Some(this) = this.upgrade() {
                let mut request = this.borrow_mut();
                // NB: This task is the timer. Drop its handle so that nothing the request does next aborts it.
                drop(request.wait_for_cache_timer.take());
                request.wait_for_cache_timed_out();
            }
        }));
    }

    fn wait_for_cache_timed_out(&mut self) {
        if self.state != State::WaitForCache {
            return;
        }

        // Progress resets the stall timeout, but must not extend the total wait indefinitely.
        let now = Instant::now();
        let time_waited = now - self.started_waiting_for_cache_at.unwrap_or(now);
        let last_activity_time = match (&self.disk_cache, &self.disk_cache_partition) {
            (Some(disk_cache), Some(partition)) => {
                disk_cache.last_activity_time_of_open_entries(partition, &self.cache_url(), &self.method)
            }
            _ => None,
        };
        let wait_for_cache_timeout = self.server.options.wait_for_cache_timeout;
        let maximum_wait_for_cache = self.server.options.maximum_wait_for_cache;
        if let Some(last_activity_time) = last_activity_time
            && time_waited < maximum_wait_for_cache
        {
            let idle_time = now.saturating_duration_since(last_activity_time);
            if idle_time < wait_for_cache_timeout {
                let time_until_stalled = (wait_for_cache_timeout - idle_time).min(maximum_wait_for_cache - time_waited);
                self.start_wait_for_cache_timer(time_until_stalled);
                return;
            }
        }

        if REQUESTSERVER_DEBUG {
            ak::dbgln!(
                "RequestServer: Request {} gave up waiting for the cache entry of {} after {}ms; continuing without the disk cache",
                self.request_id,
                self.url.as_str(),
                time_waited.as_millis()
            );
        }

        // A background revalidation exists only to refresh the entry it could not open, so there's nothing left for it
        // to do.
        if self.kind == RequestType::BackgroundRevalidation {
            self.transition_to_state(State::Complete);
            return;
        }

        if self.is_cache_only_request() {
            self.transition_to_state(State::FailedCacheOnly);
            return;
        }

        // Fetch over the network without reading from or writing to the disk cache. We remain in the cache's list of
        // waiting requests, and notify_request_unblocked() ignores the notification when it eventually arrives.
        self.cache_status = CacheStatus::NotCached;
        self.transition_to_state(State::DnsLookup);
    }

    fn handle_read_cache_state(&mut self) {
        let Some(cache_entry_reader) = &mut self.cache_entry_reader else {
            return self.fail_with(Requests_NetworkError::CacheReadFailed);
        };

        self.status_code = Some(cache_entry_reader.status_code());
        self.reason_phrase = cache_entry_reader.reason_phrase().map(str::to_owned);
        self.response_headers = cache_entry_reader.response_headers().clone();
        for header in &self.not_modified_storage_headers {
            self.response_headers.append(header.clone());
        }
        self.cache_status = CacheStatus::ReadFromCache;
        self.cached_response_is_to_credentials = cache_entry_reader.request_sent_authorization();

        // NB: The listeners see the stored response before what it asks to store is stored, also what they add to it.
        if self.defer_until_response_cookies_and_hsts_policy_are_stored(ResponseStorageContinuation::ReadCache) {
            return;
        }
        let Some(cache_entry_reader) = &mut self.cache_entry_reader else {
            return self.fail_with(Requests_NetworkError::CacheReadFailed);
        };
        // NB: The stored response may have gone while the listeners decided on it, as when an unsafe request to its
        //     URL invalidated it. The request then starts over, and the listeners see the response that it gets.
        if !cache_entry_reader.has_response() {
            self.set_cache_entry_reader(None);
            self.reset_for_retry();
            self.cache_status = CacheStatus::Unknown;
            self.transition_to_state(State::Init);
            return;
        }

        let prefix = self
            .transfer_lease
            .is_some()
            .then(|| cache_entry_reader.read_body_prefix(MAXIMUM_RESPONSE_BODY_PREFIX_SIZE));
        let body_size = cache_entry_reader.body_size();

        self.transfer_headers_to_client_if_needed();

        if self.response_body_filter.is_some() {
            if self.inform_client_request_started().is_err() {
                return;
            }
            let body_file = self.cache_entry_reader.as_mut().map(CacheEntryReader::take_body_file);
            let Some(Ok(body_file)) = body_file else {
                return self.fail_with(Requests_NetworkError::CacheReadFailed);
            };
            self.set_cache_entry_reader(None);
            self.filtered_cache_body = Some((body_file, 0));
            self.pump_response_body_filter();
            return;
        }

        match prefix {
            Some(Ok(prefix)) => self.keep_response_body_prefix(&prefix),
            Some(Err(_)) => return self.fail_with(Requests_NetworkError::CacheReadFailed),
            None => {}
        }

        if body_size < page_size() {
            if self.inform_client_request_started().is_err() {
                return;
            }
            self.send_cache_entry_to_client();
            return;
        }

        let body_file = self.cache_entry_reader.as_mut().map(CacheEntryReader::take_body_file);
        let Some(Ok(body_file)) = body_file else {
            return self.fail_with(Requests_NetworkError::CacheReadFailed);
        };
        self.bytes_transferred_to_client = body_file.size;
        self.transferred_body_file = Some(body_file);
        self.curl_result_code = Some(CURLE_OK);

        let Ok(file) = self.duplicate_transferred_body_file() else {
            return self.fail_with(Requests_NetworkError::CacheReadFailed);
        };
        self.send_transferred_body_file_to_client(file);

        self.set_cache_entry_reader(None);
        self.transition_to_state(State::Complete);
    }

    /// Sends as much of the stored response body as the client's pipe has room for, and the rest once the client has
    /// read some of it.
    fn send_cache_entry_to_client(&mut self) {
        let (Some(cache_entry_reader), Some(pipe)) = (&mut self.cache_entry_reader, &self.client_request_pipe) else {
            return self.fail_with(Requests_NetworkError::CacheReadFailed);
        };

        let writer = &pipe.writer;
        match cache_entry_reader
            .send_without_blocking(|file, offset, length| writer.transfer_file(file, offset, length))
        {
            SendProgress::Complete { bytes_sent } => {
                self.bytes_transferred_to_client = bytes_sent;
                self.curl_result_code = Some(CURLE_OK);
                self.transition_to_state(State::Complete);
            }
            SendProgress::Failed { bytes_sent } => {
                self.bytes_transferred_to_client = bytes_sent;
                self.fail_with(Requests_NetworkError::CacheReadFailed);
            }
            SendProgress::WouldBlock => {
                let (this, writer) = (self.this.clone(), pipe.writer.clone());
                tokio::task::spawn_local(async move {
                    if writer.wait_until_writable().await.is_err() {
                        return;
                    }
                    drop(writer);

                    if let Some(this) = this.upgrade() {
                        let mut request = this.borrow_mut();
                        if request.state == State::ReadCache {
                            request.send_cache_entry_to_client();
                        }
                    }
                });
            }
        }
    }

    fn handle_failed_cache_only_state(&mut self) {
        if self.cache_mode == CacheMode::OnlyIfCached {
            // NB: Contrary to the HTTP Caching RFC, the Fetch API expects a network error. See:
            // https://github.com/web-platform-tests/wpt/issues/8032
            self.transition_to_state(State::Error);
            return;
        }

        // https://httpwg.org/specs/rfc9111.html#cache-request-directive.only-if-cached
        // The only-if-cached request directive indicates that the client only wishes to obtain a stored response.
        // Caches that honor this request directive SHOULD, upon receiving it, respond with either a stored response
        // consistent with the other constraints of the request or a 504 (Gateway Timeout) status code.
        self.status_code = Some(504);
        self.reason_phrase = Some(reason_phrase_for_code(504).to_owned());

        // NB: There is a privacy concern around allowing any origin to determine the cache state of other origins
        //     using this Cache-Control directive. The Fetch API will prevent { cache: "only-if-cached" } requests that
        //     do not pass a same-origin test. We mimic this here with the Access-Control-Allow-Origin response header.
        self.response_headers.set(Header::new(
            b"Access-Control-Allow-Origin",
            self.url.origin().serialize().into_bytes(),
        ));

        if self.inform_client_request_started().is_err() {
            return;
        }
        self.transfer_headers_to_client_if_needed();

        self.curl_result_code = Some(CURLE_OK);
        self.transition_to_state(State::Complete);
    }

    fn fail_with(&mut self, network_error: Requests_NetworkError) {
        self.network_error = Some(network_error);
        self.transition_to_state(State::Error);
    }

    /// Asks the UI process what the webRequest listeners of extensions make of the request, once, before anything else
    /// happens to it. Returns whether the request waits for the answer.
    fn waits_for_web_request_decision(&mut self) -> bool {
        if self.web_request_state != WebRequestState::NotAsked
            || !self.server.web_request_interception(&self.url).before_request
        {
            return false;
        }
        let Some(hints) = &self.web_request else {
            return false;
        };
        // NB: The body is read only for the URLs that a listener asked to read the body of, and only from what is
        //     sent: a request has its whole body at its start. Each request that follows a redirect reads it again,
        //     which the bounded number of redirects bounds.
        let mut request_body_form_data = None;
        let mut request_body_bytes = None;
        let mut request_body_error = None;
        if !self.request_body.is_empty() && self.server.wants_request_body_of(&self.url) {
            match RequestBody::of(self.request_headers.get(b"Content-Type").as_deref(), &self.request_body) {
                RequestBody::FormData(pairs) => {
                    request_body_form_data = Some(
                        pairs
                            .into_iter()
                            .flat_map(|(name, value)| [ByteString(name.into_bytes()), ByteString(value.into_bytes())])
                            .collect(),
                    );
                }
                RequestBody::Raw { bytes, .. } => request_body_bytes = Some(bytes),
                RequestBody::Error(error) => request_body_error = Some(ByteString(error.as_bytes().to_vec())),
            }
        }
        let web_request_id = self.server.allocate_web_request_id();
        let on_decision = self.on_web_request_decision(web_request_id);
        if self
            .server
            .control
            .call_local(
                request_server_control_client::messages::WebRequestWillStart {
                    client_id: self.client.id,
                    page_id: self.performance_origin.map(|(_, page_id)| page_id),
                    web_request_id,
                    web_request_chain_id: hints.chain_id,
                    url: self.wire_url.clone(),
                    method: ByteString(self.method.clone()),
                    resource_type: ByteString(hints.resource_type.clone()),
                    document_url: hints.document_url.clone(),
                    document_namespace_id: hints.document_id.map(|(namespace_id, _)| namespace_id),
                    document_local_id: hints.document_id.map(|(_, local_id)| local_id),
                    request_body_form_data,
                    request_body_bytes,
                    request_body_size: self.request_body.len() as u64,
                    request_body_error,
                },
                move |response| on_decision(response.map(|reply| reply.decision).unwrap_or_default()),
            )
            .is_err()
        {
            self.web_request_state = WebRequestState::Decided;
            return false;
        }
        self.web_request_state = WebRequestState::Waiting(web_request_id);
        self.transition_to_state(State::WaitForWebRequest);
        true
    }

    /// Asks the UI process what the webRequest listeners of extensions make of the headers of the request, once, when
    /// they are those that it goes out with, its Cookie header included. Returns whether the request waits for the
    /// answer.
    fn waits_for_web_request_send_headers_decision(&mut self) -> bool {
        if self.web_request_send_headers_state != WebRequestState::NotAsked
            || self.kind != RequestType::Fetch
            || !self.server.web_request_interception(&self.url).before_send_headers
        {
            return false;
        }
        let Some(hints) = &self.web_request else {
            return false;
        };
        let web_request_id = self.server.allocate_web_request_id();
        let on_decision = self.on_web_request_decision(web_request_id);
        if self
            .server
            .control
            .call_local(
                request_server_control_client::messages::WebRequestWillSendHeaders {
                    client_id: self.client.id,
                    page_id: self.performance_origin.map(|(_, page_id)| page_id),
                    web_request_id,
                    extension_request_id: self.web_request_extension_id,
                    url: self.wire_url.clone(),
                    method: ByteString(self.method.clone()),
                    resource_type: ByteString(hints.resource_type.clone()),
                    document_url: hints.document_url.clone(),
                    document_namespace_id: hints.document_id.map(|(namespace_id, _)| namespace_id),
                    document_local_id: hints.document_id.map(|(_, local_id)| local_id),
                    request_headers: to_wire_headers(&self.request_headers),
                },
                move |response| on_decision(response.map(|reply| reply.decision).unwrap_or_default()),
            )
            .is_err()
        {
            self.web_request_send_headers_state = WebRequestState::Decided;
            return false;
        }
        self.web_request_send_headers_state = WebRequestState::Waiting(web_request_id);
        self.transition_to_state(State::WaitForWebRequest);
        true
    }

    /// Asks the UI process which proxies the proxy.onRequest listeners of extensions choose for the request, once, before
    /// anything about it leaves the computer. Returns whether the request waits for the answer, or is over.
    fn waits_for_proxy_choice(&mut self) -> bool {
        // NB: The listeners choose for each request, so there is nothing to connect to ahead of one to the host.
        if self.kind == RequestType::Connect {
            let may_be_proxied = self
                .url
                .serialized_host()
                .is_some_and(|host| self.server.extensions_may_choose_proxy_for_host(host));
            if may_be_proxied {
                self.transition_to_state(State::Complete);
            }
            return may_be_proxied;
        }
        if self.proxy_choice_state != WebRequestState::NotAsked
            || !self.server.extensions_may_choose_proxy_for(&self.url)
        {
            return false;
        }
        let web_request_id = self.server.allocate_web_request_id();
        let this = self.this.clone();
        let (page_id, hints) = match &self.proxy_choice_context {
            Some((page_id, hints)) => (*page_id, hints.as_ref()),
            None => (
                self.performance_origin.map(|(_, page_id)| page_id),
                self.web_request.as_ref(),
            ),
        };
        let is_sent = self
            .server
            .control
            .call_local(
                request_server_control_client::messages::WebRequestChooseProxy {
                    client_id: self.client.id,
                    page_id,
                    web_request_id,
                    web_request_chain_id: hints.map_or(0, |hints| hints.chain_id),
                    extension_request_id: self.web_request_extension_id,
                    url: self.wire_url.clone(),
                    method: ByteString(self.method.clone()),
                    // NB: Requests of the browser itself go through the proxies too, as in other browsers.
                    resource_type: ByteString(
                        hints.map_or_else(|| b"other".to_vec(), |hints| hints.resource_type.clone()),
                    ),
                    document_url: hints.and_then(|hints| hints.document_url.clone()),
                    document_namespace_id: hints
                        .and_then(|hints| hints.document_id)
                        .map(|(namespace_id, _)| namespace_id),
                    document_local_id: hints.and_then(|hints| hints.document_id).map(|(_, local_id)| local_id),
                    request_headers: to_wire_headers(&self.request_headers),
                },
                move |response| {
                    let Some(request) = this.upgrade() else { return };
                    request
                        .borrow_mut()
                        .notify_proxy_chosen(web_request_id, response.ok().map(|reply| reply.decision));
                },
            )
            .is_ok();
        if !is_sent {
            self.fail_with(Requests_NetworkError::UnableToResolveProxy);
            return true;
        }
        self.proxy_choice_state = WebRequestState::Waiting(web_request_id);
        self.transition_to_state(State::WaitForWebRequest);
        true
    }

    fn notify_proxy_chosen(&mut self, web_request_id: u64, decision: Option<WebRequestDecision>) {
        if self.proxy_choice_state != WebRequestState::Waiting(web_request_id) || self.state != State::WaitForWebRequest
        {
            return;
        }
        self.proxy_choice_state = WebRequestState::Decided;
        // NB: Without an answer, nobody knows whether the request may go out directly.
        let Some(decision) = decision else {
            return self.fail_with(Requests_NetworkError::UnableToResolveProxy);
        };
        self.note_extension_request_id(decision.extension_request_id);
        if decision.cancel {
            // NB: The extension that chooses the proxy went away. The UI process reports the request itself.
            self.web_request_finish_reported = true;
            return self.fail_with(Requests_NetworkError::UnableToResolveProxy);
        }
        self.proxy_candidates = proxy_candidates(&self.server, &self.url, decision.proxy_choice);
        self.transition_to_state(State::DnsLookup);
    }

    fn proxy_candidate(&self) -> Option<&ProxyCandidate> {
        self.proxy_candidates.as_ref()?.front()
    }

    /// Moves on to the next way to connect that a listener chose. Returns false if there is none.
    fn try_next_proxy(&mut self) -> bool {
        let Some(candidates) = self.proxy_candidates.as_mut().filter(|candidates| candidates.len() > 1) else {
            return false;
        };
        candidates.pop_front();
        self.resolved_proxy = None;
        self.resolved_addresses = None;
        true
    }

    /// The UI process names the request when it first sees it, which it does once a listener of any event can.
    fn note_extension_request_id(&mut self, extension_request_id: u64) {
        if self.web_request_extension_id == 0 {
            self.web_request_extension_id = extension_request_id;
        }
    }

    /// The headers of the response that the client sees.
    fn client_response_headers(&self) -> &HeaderList {
        self.web_request_client_headers
            .as_ref()
            .unwrap_or(&self.response_headers)
    }

    fn on_web_request_decision(&self, web_request_id: u64) -> impl FnOnce(WebRequestDecision) + use<> {
        let this = self.this.clone();
        let server = Rc::downgrade(&self.server);
        move |decision| {
            let Some(server) = server.upgrade() else { return };
            let decision = server.check_web_request_decision(decision);
            if let Some(request) = this.upgrade() {
                request
                    .borrow_mut()
                    .notify_web_request_decided(web_request_id, decision);
            } else if let Some(filter_id) = decision.response_body_filter_id {
                server.post_response_body_filter_failed(filter_id, FilterFailure::Failed);
            }
        }
    }

    fn notify_web_request_decided(&mut self, web_request_id: u64, mut decision: WebRequestDecision) {
        let supplied_credentials = decision.supplied_username.take().and_then(|username| {
            SuppliedCredentials::new(username.0, std::mem::take(&mut decision.supplied_password.0))
        });
        if let Some(filter_id) = decision.response_body_filter_id.take() {
            // NB: A response has at most one filter.
            if self.awaited_web_request_id() == web_request_id
                && self.requested_response_body_filter_id.is_none()
                && !self.response_body_was_filtered
            {
                self.requested_response_body_filter_id = Some(filter_id);
                self.server.register_response_body_filter(filter_id, self.this.clone());
            } else {
                self.server
                    .post_response_body_filter_failed(filter_id, FilterFailure::Failed);
            }
        }
        if self.web_request_state == WebRequestState::Waiting(web_request_id) && self.state == State::WaitForWebRequest
        {
            self.web_request_state = WebRequestState::Decided;
            self.note_extension_request_id(decision.extension_request_id);
            if decision.cancel {
                // NB: The UI process reports a request that a listener canceled itself.
                self.web_request_finish_reported = true;
                self.fail_with(Requests_NetworkError::CanceledByEmbedder);
            } else if let Some(redirect) = decision.redirect() {
                self.web_request_redirect = Some(redirect);
                self.transition_to_state(State::ServeWebRequestRedirect);
            } else {
                self.transition_to_state(State::Init);
            }
            return;
        }

        if self.web_request_send_headers_state == WebRequestState::Waiting(web_request_id)
            && self.state == State::WaitForWebRequest
        {
            self.web_request_send_headers_state = WebRequestState::Decided;
            self.note_extension_request_id(decision.extension_request_id);
            if decision.cancel {
                // NB: The UI process reports a request that a listener canceled itself.
                self.web_request_finish_reported = true;
                self.fail_with(Requests_NetworkError::CanceledByEmbedder);
            } else {
                self.web_request_sent_headers = decision
                    .headers
                    .map(from_wire_headers)
                    .filter(|headers| *headers != self.request_headers);
                if self.web_request_sent_headers.is_some() {
                    // NB: The response is to headers that the cache keys and validators know nothing of. The request
                    //     no longer revalidates, so the validators that the cache added go, unless the listener
                    //     changed them, which makes them its own.
                    self.remove_cache_validator_headers();
                    self.close_disk_cache_entry(DiskCacheEntryOutcome::Incomplete);
                    self.set_cache_entry_reader(None);
                    self.cache_status = CacheStatus::NotCached;
                }
                self.transition_to_state(State::Fetch);
            }
            return;
        }

        let WebRequestHeadersState::Waiting(waiting_id, continuation) = self.web_request_headers_state else {
            return;
        };
        if waiting_id != web_request_id {
            return;
        }
        self.web_request_headers_state = WebRequestHeadersState::Decided;
        self.note_extension_request_id(decision.extension_request_id);
        if decision.cancel || decision.redirect_url.is_some() || decision.response_body.is_some() {
            // NB: The cache learns of the response as it arrived, whatever the listener makes of it.
            self.invalidate_disk_cache_after_unsafe_request();
        }
        self.web_request_client_headers = decision.headers.take().map(from_wire_headers);
        if decision.cancel {
            self.reject_authentication_entry_of_dropped_response();
            self.web_request_finish_reported = true;
            self.free_curl_structs();
            self.fail_with(Requests_NetworkError::CanceledByEmbedder);
            return;
        }
        if let Some(redirect) = decision.redirect() {
            // NB: The response that arrived is dropped for the redirect, which the client learns of in its place.
            self.reject_authentication_entry_of_dropped_response();
            self.free_curl_structs();
            self.close_disk_cache_entry(DiskCacheEntryOutcome::Incomplete);
            self.set_cache_entry_reader(None);
            self.cache_status = CacheStatus::NotCached;
            let buffered = self.response_buffer.len();
            self.response_buffer.consume(buffered);
            self.web_request_redirect = Some(redirect);
            self.transition_to_state(State::ServeWebRequestRedirect);
            return;
        }
        if let Some(credentials) = supplied_credentials
            && self.may_retry_with_supplied_credentials(continuation)
        {
            self.supplied_credentials = Some(credentials);
            self.was_answered_with_supplied_credentials = true;
            // NB: The cookies and the HSTS policy of the 401 are stored first, as other browsers do, as a server may
            //     expect a cookie that it set with the 401 on the request with the credentials.
            if !self.defer_until_response_cookies_and_hsts_policy_are_stored(
                ResponseStorageContinuation::RetryWithSuppliedCredentials,
            ) {
                self.retry_with_supplied_credentials();
            }
            return;
        }
        match continuation {
            ResponseStorageContinuation::FetchComplete(result_code) => self.handle_fetch_complete(result_code),
            ResponseStorageContinuation::UnpauseTransfer => self.unpause_transfer_later(),
            ResponseStorageContinuation::ReadCache => self.handle_read_cache_state(),
            ResponseStorageContinuation::RetryWithSuppliedCredentials => self.retry_with_supplied_credentials(),
        }
    }

    /// Whether the response that waits for the decision of the UI process is one to send the request again for, with
    /// credentials that it supplies: a 401 from the network with a Basic challenge, to a request that the client allows
    /// HTTP authentication for, has no Authorization header of its own, and was not sent with supplied credentials yet.
    /// Each request that follows a redirect is one of its own.
    // https://fetch.spec.whatwg.org/#http-network-or-cache-fetch
    // 15. If response’s status is 401, httpRequest’s response tainting is not "cors", includeCredentials is true,
    //     and request’s traversable for user prompts is a traversable navigable:
    // NB: Only the client knows what the request is for and whether it has a traversable for user prompts, so it
    //     decides whether the request allows HTTP authentication. That is no new trust in the client, which decided
    //     whether the request includes credentials before, and the value can only narrow what the UI process may
    //     answer.
    // FIXME: Answer a 407 of a proxy too.
    fn may_retry_with_supplied_credentials(&self, continuation: ResponseStorageContinuation) -> bool {
        !self.was_answered_with_supplied_credentials
            && self
                .web_request
                .as_ref()
                .is_some_and(|hints| hints.allows_http_authentication)
            && self.kind == RequestType::Fetch
            && matches!(
                continuation,
                ResponseStorageContinuation::UnpauseTransfer
                    | ResponseStorageContinuation::FetchComplete(CURLE_OK | CURLE_BAD_CONTENT_ENCODING)
            )
            && !self.sent_response_headers_to_client
            && self.status_code.unwrap_or_else(|| self.acquire_status_code()) == 401
            && !self
                .web_request_sent_headers
                .as_ref()
                .unwrap_or(&self.request_headers)
                .contains(b"Authorization")
            && find_a_challenge_for_credentials(self.response_headers.values_of(b"WWW-Authenticate")).is_some()
    }

    /// Drops the 401 response, of which the client learns nothing, and sends the request again as it was, with its
    /// body, which the request keeps whole, and with the supplied credentials. libcurl sends them to the host of the
    /// URL only, and follows no redirect.
    fn retry_with_supplied_credentials(&mut self) {
        self.free_curl_structs();
        // NB: Neither the 401 nor the response to the credentials is stored in the cache.
        self.close_disk_cache_entry(DiskCacheEntryOutcome::Incomplete);
        self.set_cache_entry_reader(None);
        self.cache_status = CacheStatus::NotCached;
        let buffered = self.response_buffer.len();
        self.response_buffer.consume(buffered);
        self.reset_for_retry();
        self.transition_to_state(State::RetrieveCookie);
    }

    /// Asks the UI process what the webRequest listeners of extensions make of the headers of the response, once,
    /// before the client or the cookie jar learns of them. Returns whether the response waits for the answer, after
    /// which it continues as the continuation says.
    fn defer_until_web_request_headers_decided(&mut self, continuation: ResponseStorageContinuation) -> bool {
        match self.web_request_headers_state {
            WebRequestHeadersState::NotAsked => {}
            WebRequestHeadersState::Waiting(..) => return true,
            WebRequestHeadersState::Decided => return false,
        }
        // NB: The response to a revalidation is not the one that the client sees. That is the stored response that a 304
        //     freshens, which comes here from the cache, or the response that replaces the stored one, which comes here
        //     once it is no longer a revalidation.
        if self.is_revalidation_request() && self.state != State::ReadCache {
            return false;
        }
        self.web_request_headers_state = WebRequestHeadersState::Decided;
        if self.kind != RequestType::Fetch || !self.server.web_request_interception(&self.url).headers_received {
            return false;
        }
        let Some(hints) = &self.web_request else {
            return false;
        };
        let web_request_id = self.server.allocate_web_request_id();
        let status_code = self.status_code.unwrap_or_else(|| self.acquire_status_code());
        let on_decision = self.on_web_request_decision(web_request_id);
        if self
            .server
            .control
            .call_local(
                request_server_control_client::messages::WebRequestHeadersReceived {
                    client_id: self.client.id,
                    page_id: self.performance_origin.map(|(_, page_id)| page_id),
                    web_request_id,
                    extension_request_id: self.web_request_extension_id,
                    url: self.wire_url.clone(),
                    method: ByteString(self.method.clone()),
                    resource_type: ByteString(hints.resource_type.clone()),
                    document_url: hints.document_url.clone(),
                    document_namespace_id: hints.document_id.map(|(namespace_id, _)| namespace_id),
                    document_local_id: hints.document_id.map(|(_, local_id)| local_id),
                    status_code,
                    response_headers: to_wire_headers(&self.response_headers),
                    status_line: self.web_request_status_line(status_code),
                    ip: self.web_request_ip.clone(),
                    from_cache: self.cache_status == CacheStatus::ReadFromCache,
                    takes_supplied_credentials: self.may_retry_with_supplied_credentials(continuation),
                },
                move |response| on_decision(response.map(|reply| reply.decision).unwrap_or_default()),
            )
            .is_err()
        {
            return false;
        }
        self.web_request_headers_state = WebRequestHeadersState::Waiting(web_request_id, continuation);
        true
    }

    /// Tells the UI process that the client stopped the request before it finished, if the webRequest listeners of
    /// extensions saw it, so that they see its last event. A redirect that the client stops as it follows it ends as a
    /// redirect, not as a stop.
    pub fn report_web_request_stopped(&mut self, follows_redirect: bool) {
        let was_seen = self.web_request_state != WebRequestState::NotAsked
            || self.web_request_send_headers_state != WebRequestState::NotAsked
            || !matches!(self.web_request_headers_state, WebRequestHeadersState::NotAsked)
            || matches!(self.proxy_choice_state, WebRequestState::Waiting(_));
        if was_seen && !self.is_complete() {
            let is_redirect = matches!(self.status_code, Some(301 | 302 | 303 | 307 | 308));
            self.report_web_request_finish(None, !(follows_redirect && is_redirect));
        }
    }

    /// Tells the UI process, once, that a request that the webRequest listeners of extensions may see finished.
    fn report_web_request_finished(&mut self, network_error: Option<Requests_NetworkError>) {
        self.report_web_request_finish(network_error, false);
    }

    /// The ID of the decision of the webRequest listeners of extensions that the request waits for, or 0.
    fn awaited_web_request_id(&self) -> u64 {
        if let WebRequestState::Waiting(id) = self.proxy_choice_state {
            return id;
        }
        match (
            self.web_request_state,
            self.web_request_send_headers_state,
            self.web_request_headers_state,
        ) {
            (WebRequestState::Waiting(id), _, _)
            | (_, WebRequestState::Waiting(id), _)
            | (_, _, WebRequestHeadersState::Waiting(id, _)) => id,
            _ => 0,
        }
    }

    fn report_web_request_finish(&mut self, network_error: Option<Requests_NetworkError>, was_stopped: bool) {
        // NB: The UI process hears of the end of a request whose decision it awaits even with no listener of its end,
        //     so that it tells no listener of a later step.
        let awaited_web_request_id = self.awaited_web_request_id();
        if std::mem::replace(&mut self.web_request_finish_reported, true)
            || self.kind != RequestType::Fetch
            || (!self.server.web_request_interception(&self.url).finished && awaited_web_request_id == 0)
        {
            return;
        }
        let Some(hints) = &self.web_request else {
            return;
        };
        let status_code = match (self.status_code, network_error) {
            (Some(status_code), _) => status_code,
            (None, None) => self.acquire_status_code(),
            (None, Some(_)) => 0,
        };
        if (was_stopped || network_error.is_some()) && self.web_request_ip.0.is_empty() {
            self.web_request_ip = self.acquire_peer_ip();
        }
        self.server
            .post_to_control(request_server_control_client::messages::WebRequestFinished {
                // A renderer can adopt a navigation's response while its body is still arriving.
                // The Hub looks up the initiating frame and document by the original client,
                // which we keep alive for the transfer.
                client_id: self.network_connection_keep_alive.as_ref().unwrap_or(&self.client).id,
                page_id: self.performance_origin.map(|(_, page_id)| page_id),
                extension_request_id: self.web_request_extension_id,
                url: self.wire_url.clone(),
                method: ByteString(self.method.clone()),
                resource_type: ByteString(hints.resource_type.clone()),
                document_url: hints.document_url.clone(),
                document_namespace_id: hints.document_id.map(|(namespace_id, _)| namespace_id),
                document_local_id: hints.document_id.map(|(_, local_id)| local_id),
                status_code,
                response_headers: to_wire_headers(self.client_response_headers()),
                network_error,
                was_stopped,
                awaited_web_request_id,
                status_line: self.web_request_status_line(status_code),
                ip: self.web_request_ip.clone(),
                from_cache: self.cache_status == CacheStatus::ReadFromCache,
            });
    }

    // NB: A listener redirects a request as if the server answered with a redirect, which the client follows as it
    //     follows any other. A redirect to a data: URL is answered with its body instead, as the client follows no
    //     redirect to one.
    fn handle_serve_web_request_redirect_state(&mut self) {
        let redirect = self
            .web_request_redirect
            .take()
            .expect("a request that serves a redirect of a webRequest listener has its URL");
        self.web_request_client_headers = None;
        self.response_headers.clear();
        self.http_version.clear();
        self.web_request_ip = ByteString::default();
        let mut body = match redirect {
            WebRequestRedirect::Url(location) => {
                self.status_code = Some(307);
                self.redirected_by_extension = true;
                self.response_headers.append(Header::new(b"Location", location));
                Vec::new()
            }
            WebRequestRedirect::Data { content_type, body } => {
                self.status_code = Some(200);
                self.response_headers.append(Header::new(b"Content-Type", content_type));
                // NB: The answer of a listener is for any page that the request is for to embed, also one that asks
                //     for the resource policy of what it embeds.
                self.response_headers
                    .append(Header::new(b"Cross-Origin-Resource-Policy", b"cross-origin"));
                body
            }
        };
        self.reason_phrase = self.status_code.map(|code| reason_phrase_for_code(code).to_owned());
        self.response_headers
            .append(Header::new(b"Content-Length", body.len().to_string().as_bytes()));
        // NB: The answer to a HEAD request has the headers that a GET would get, and no body.
        if self.method == b"HEAD" {
            body.clear();
        }
        // NB: The client checks a redirect of a CORS request as it checks any response to one, also for a request with
        //     credentials, for which only the origin of the request passes. As other browsers do, the answer of a
        //     listener is for the request's origin to read.
        match self.request_headers.get(b"Origin") {
            Some(origin) => {
                self.response_headers
                    .append(Header::new(b"Access-Control-Allow-Origin", origin));
                self.response_headers
                    .append(Header::new(b"Access-Control-Allow-Credentials", b"true"));
            }
            None => self
                .response_headers
                .append(Header::new(b"Access-Control-Allow-Origin", b"*")),
        }

        if self.inform_client_request_started().is_err() {
            return;
        }
        self.transfer_headers_to_client_if_needed();
        self.keep_response_body_prefix(&body);
        self.response_buffer.write(&body);
        self.curl_result_code = Some(CURLE_OK);
        if self.write_queued_bytes_without_blocking().is_err() {
            self.transition_to_state(State::Error);
        }
    }

    fn handle_serve_substitution_state(&mut self) {
        let server = self.server.clone();
        let substitution = server
            .options
            .resource_substitutions
            .as_ref()
            .and_then(|substitutions| substitutions.lookup(&self.url))
            .expect("a request that serves a substitution has one");

        ak::warnln!(
            "Request: Substituting '{}' with local file '{}'",
            self.url.as_str(),
            substitution.file_path
        );

        let content = match std::fs::read(&substitution.file_path) {
            Ok(content) => content,
            Err(error) => {
                ak::warnln!(
                    "Request::handle_serve_substitution_state: Failed to read file '{}': {error}",
                    substitution.file_path
                );
                return self.fail_with(Requests_NetworkError::Unknown);
            }
        };

        self.status_code = Some(substitution.status_code);
        self.reason_phrase = Some(reason_phrase_for_code(substitution.status_code).to_owned());

        // Determine content type: use override if provided, otherwise guess from filename.
        let content_type = match &substitution.content_type {
            Some(content_type) => content_type.clone(),
            None => server
                .options
                .guess_mime_type_based_on_filename(&substitution.file_path),
        };

        self.response_headers
            .append(Header::new(b"Content-Type", content_type.as_bytes()));
        self.response_headers
            .append(Header::new(b"Content-Length", content.len().to_string().as_bytes()));
        self.response_headers
            .append(Header::new(b"Access-Control-Allow-Origin", b"*"));

        if self.inform_client_request_started().is_err() {
            return;
        }
        self.transfer_headers_to_client_if_needed();
        self.keep_response_body_prefix(&content);
        self.response_buffer.write(&content);

        self.curl_result_code = Some(CURLE_OK);

        if self.write_queued_bytes_without_blocking().is_err() {
            self.transition_to_state(State::Error);
        }
    }

    /// The host that the request connects to: that of its alternative service if it uses one, or else that of its URL.
    fn connect_host(&self) -> &str {
        match &self.alternative_service {
            Some(alternative_service) if !alternative_service.host.is_empty() => &alternative_service.host,
            _ => self.url.serialized_host().unwrap_or_default(),
        }
    }

    fn connect_port(&self) -> u16 {
        match &self.alternative_service {
            Some(alternative_service) => alternative_service.port,
            None => port_or_default(&self.url),
        }
    }

    fn handle_dns_lookup_state(&mut self) {
        if !self
            .url
            .serialized_host()
            .is_some_and(can_pin_host_in_curl_resolve_list)
        {
            return self.fail_with(Requests_NetworkError::UnableToResolveHost);
        }

        if self.waits_for_proxy_choice() {
            return;
        }

        self.proxy = match self.proxy_candidate() {
            Some(candidate) => candidate.proxy.clone(),
            None => self
                .server
                .proxy_configuration
                .borrow()
                .proxy_for(self.url.scheme(), self.url.serialized_host())
                .cloned(),
        };

        // The proxy configuration can change while a lookup is pending, so resolve again for a different proxy.
        if self.resolved_proxy.as_ref() != Some(&self.proxy) {
            let (this, server, proxy) = (self.this.clone(), self.server.clone(), self.proxy.clone());
            tokio::task::spawn_local(async move {
                server.wait_for_newest_system_certificates().await;
                let result = server.resolve_proxy_host(proxy.as_ref()).await;
                let Some(this) = this.upgrade() else {
                    return;
                };
                let mut request = this.borrow_mut();
                if request.state != State::DnsLookup {
                    return;
                }
                if let Err(error) = result {
                    ak::warnln!("Request::handle_dns_lookup_state: Proxy lookup failed: {error}");
                    if request.try_next_proxy() {
                        return request.transition_to_state(State::DnsLookup);
                    }
                    return request.fail_with(Requests_NetworkError::UnableToResolveProxy);
                }
                request.resolved_proxy = Some(proxy);
                request.handle_dns_lookup_state();
            });
            return;
        }

        // Avoid leaking hostnames resolved by the proxy.
        if self.proxy.as_ref().is_some_and(Proxy::resolves_hostnames) {
            self.resolved_addresses = None;
            self.continue_after_dns_lookup();
            return;
        }

        // https://www.rfc-editor.org/rfc/rfc7838#section-2.4
        // A client configured to use a proxy for a given request SHOULD NOT directly connect to an alternative service
        // for this request, but instead route it through that proxy.
        self.alternative_service = None;
        if self.proxy.is_none()
            && !self.alternative_services_disabled
            && self.kind != RequestType::Connect
            && self.url.scheme() == "https"
        {
            self.alternative_service = self.server.alternative_services.borrow_mut().find(
                self.client.is_private,
                self.url.serialized_host().unwrap_or_default(),
                port_or_default(&self.url),
                UnixDateTime::now(),
            );
            if self.alternative_service.is_some() && !can_pin_host_in_curl_resolve_list(self.connect_host()) {
                self.alternative_service = None;
            }
            // NB: A request that must reach an alternative service cannot reuse an open HTTP/2 connection to the
            //     origin. It would wait for a new connection instead, or for the timeout of an alternative that is
            //     unreachable, so it only goes to the alternative while there is no such connection.
            if self.alternative_service.is_some()
                && self.multi.has_http2_connection(
                    self.url.serialized_host().unwrap_or_default(),
                    port_or_default(&self.url),
                )
            {
                self.alternative_service = None;
            }
        }

        // Use our resolver so alternatives receive the same DNSSEC validation as the origin.
        let host = self.connect_host().to_owned();
        let (this, resolver, options) = (self.this.clone(), self.resolver.clone(), self.server.lookup_options());
        self.mark_lifecycle_event(LifecycleEvent::DnsStarted);
        self.host_lookup_started_at = Some(Instant::now());
        self.host_lookup_ended_at = None;
        tokio::task::spawn_local(async move {
            let result = resolver.lookup(&host, options).await;
            let Some(this) = this.upgrade() else {
                return;
            };
            let mut request = this.borrow_mut();
            request.mark_lifecycle_event(LifecycleEvent::DnsCompleted);
            request.host_lookup_ended_at = Some(Instant::now());
            if request.state != State::DnsLookup {
                return;
            }
            match result {
                Ok(result) if result.has_addresses() => {
                    let addresses = addresses_to_connect_to(&host, result.addresses());
                    if addresses.is_empty() {
                        ak::warnln!(
                            "Request::handle_dns_lookup_state: '{host}' resolves only to unspecified addresses"
                        );
                        // https://www.rfc-editor.org/rfc/rfc7838#section-2.4
                        // Furthermore, if the connection to the alternative service fails or is unresponsive, the
                        // client MAY fall back to using the origin or another alternative service.
                        if request.alternative_service.is_some() {
                            request.give_up_on_alternative_service();
                            return request.transition_to_state(State::DnsLookup);
                        }
                        return request.fail_with(Requests_NetworkError::UnableToConnect);
                    }
                    request.resolved_addresses = Some(addresses);
                    request.continue_after_dns_lookup();
                }
                Ok(_) => {
                    ak::warnln!("Request::handle_dns_lookup_state: DNS lookup failed for '{host}'");
                    request.fail_with(Requests_NetworkError::UnableToResolveHost);
                }
                Err(error) => {
                    ak::warnln!("Request::handle_dns_lookup_state: DNS lookup failed for '{host}': {error}");
                    request.fail_with(Requests_NetworkError::UnableToResolveHost);
                }
            }
        });
    }

    /// Marks the alternative service of the request as broken, so later requests to the origin skip it, and makes the
    /// request go to the origin.
    fn give_up_on_alternative_service(&mut self) {
        if let (Some(alternative_service), Some(host)) = (self.alternative_service.take(), self.url.serialized_host()) {
            self.server.alternative_services.borrow_mut().mark_broken(
                self.client.is_private,
                host,
                port_or_default(&self.url),
                &alternative_service,
                UnixDateTime::now(),
            );
        }
        self.alternative_services_disabled = true;
    }

    fn continue_after_dns_lookup(&mut self) {
        if matches!(self.kind, RequestType::Fetch | RequestType::BackgroundRevalidation) {
            self.transition_to_state(State::RetrieveCookie);
        } else if self.kind == RequestType::Connect
            && self.connect_cache_level == RequestServer_CacheLevel::CreateConnection
        {
            self.transition_to_state(State::Connect);
        } else {
            self.transition_to_state(State::Complete);
        }
    }

    fn handle_retrieve_cookie_state(&mut self) {
        if self.include_credentials == HTTP_Cookie_IncludeCredentials::No {
            self.transition_to_state(State::Fetch);
            return;
        }

        self.cookie_generation += 1;
        let generation = self.cookie_generation;
        let this = self.this.clone();
        self.mark_lifecycle_event(LifecycleEvent::CookieStarted);
        if self
            .server
            .control
            .call_local(
                request_server_control_client::messages::RetrieveHttpCookie {
                    client_id: self.client.id,
                    url: self.wire_url.clone(),
                    partition_context: self.cookie_partition_context(),
                    same_site_context: self.same_site_context,
                    wants_authorization: self.sends_stored_credentials(),
                    authentication_entry_id: self.authentication_entry_id,
                },
                move |response| {
                    let Some(request) = this.upgrade() else { return };
                    let mut request = request.borrow_mut();
                    if request.cookie_generation != generation || request.state != State::RetrieveCookie {
                        return;
                    }
                    match response {
                        Ok(response) => request.retrieved_http_cookie(response),
                        Err(_) => request.fail_with(Requests_NetworkError::RequestServerDied),
                    }
                },
            )
            .is_err()
        {
            self.fail_with(Requests_NetworkError::RequestServerDied);
        }
    }

    /// Sets an option of the easy handle that takes a string.
    fn set_string_option(&self, option: StringOption, string: &[u8]) {
        if let Some(easy) = &self.easy
            && easy.set_string(option, string) != CURLE_OK
        {
            ak::warnln!("Request: Failed to set curl option {}", option.number());
        }
    }

    fn set_long_option(&self, option: LongOption, value: c_long) {
        if let Some(easy) = &self.easy {
            easy.set_long(option, value);
        }
    }

    fn set_string_list_option(&self, option: ListOption, list: StringList) {
        if let Some(easy) = &self.easy {
            easy.set_list(option, list);
        }
    }

    /// Pins the addresses of the request's host (if it was resolved) and of its proxy's host (if that is given by
    /// name), so that curl resolves neither itself.
    fn set_curl_resolve_list(&mut self, host_entry: Option<String>) {
        let mut resolve_list = StringList::new();
        if let Some(host_entry) = host_entry {
            resolve_list.append(host_entry);
        }
        if let Some(proxy_entry) = self.server.curl_resolve_entry_for_proxy(self.proxy.as_ref()) {
            resolve_list.append(proxy_entry);
        }
        self.set_string_list_option(CURLOPT_RESOLVE, resolve_list);
    }

    fn resolve_list_entry(&self, host: &str, port: u16) -> Option<String> {
        Some(build_curl_resolve_list(self.resolved_addresses.as_ref()?, host, port))
    }

    fn proxy_url(&self) -> Vec<u8> {
        self.proxy.as_ref().map(Proxy::to_curl_url).unwrap_or_default()
    }

    fn add_easy_handle_to_multi(&mut self) {
        let Some(easy) = self.easy.clone() else {
            return;
        };
        self.server
            .register_transfer(easy.as_ptr(), Transfer::Request(self.this.clone()));
        self.mark_lifecycle_event(LifecycleEvent::CurlAdded);
        self.transfer_started_at = Some(Instant::now());
        self.multi.add(&easy);
        self.easy_is_in_multi = true;
    }

    /// Creates the easy handle of the request. Returns false if the request failed over it.
    fn create_easy_handle(&mut self) -> bool {
        self.easy = Easy::new().map(Rc::new);
        if self.easy.is_none() {
            ak::warnln!("Request: Failed to initialize curl easy handle");
            self.transition_to_state(State::Error);
            return false;
        }

        self.set_long_option(CURLOPT_NOSIGNAL, 1);
        true
    }

    /// Sets the options that say where the easy handle connects to, short of how the host resolves.
    fn set_url_options(&self) {
        self.set_string_option(CURLOPT_URL, url_without_credentials(&self.url).as_bytes());
        self.set_long_option(CURLOPT_DISALLOW_USERNAME_IN_URL, 1);
        self.set_long_option(CURLOPT_PORT, c_long::from(port_or_default(&self.url)));
        self.set_string_option(CURLOPT_PROTOCOLS_STR, b"http,https");
        self.set_string_option(CURLOPT_REDIR_PROTOCOLS_STR, b"http,https");
        self.set_long_option(CURLOPT_CONNECTTIMEOUT, CONNECT_TIMEOUT_IN_SECONDS);
        self.set_string_option(CURLOPT_PROXY, &self.proxy_url());
        if let (Some(candidate), Some(easy)) = (self.proxy_candidate(), &self.easy) {
            candidate.apply_to(easy);
        }
    }

    /// Sets the options that decide which connections the easy handle can use. Returns false if the request failed over
    /// it.
    ///
    /// NB: curl only lets a request use the connection of a preconnect if these are the same for both.
    fn set_connection_options(&mut self) -> bool {
        if let Some(certificate_path) = &self.server.options.certificate_path
            && let Some(easy) = &self.easy
            && tls::trust_root_certificates_in(easy, certificate_path) != CURLE_OK
        {
            ak::warnln!("Request: Failed to set the trusted root certificates");
        }

        if !self.configure_certificate_verification() {
            return false;
        }

        self.set_url_options();

        // A burst of requests to a new origin would otherwise each open a connection, even if they could all multiplex
        // over one. The TLS handshake tells curl if a connection can multiplex. A plain HTTP connection only tells curl
        // through the response, and that response may be waiting for this very request. An unpatched curl leaves the
        // requests waiting in the same way over TLS, so builds with a system curl go without this.
        if self.server.options.curl_wakes_all_pending_transfers && self.url.scheme() == "https" {
            self.set_long_option(CURLOPT_PIPEWAIT, 1);
        }
        true
    }

    fn handle_connect_state(&mut self) {
        if !self.create_easy_handle() || !self.set_connection_options() {
            return;
        }
        self.set_long_option(CURLOPT_HTTP_VERSION, CURL_HTTP_VERSION_2TLS);

        // NB: A curl without our patch never gives the connection to another request, but connecting still resolves
        //     the host ahead of time.
        if let Some(easy) = &self.easy
            && easy.set_long(CURLOPT_CONNECT_ONLY, CURL_CONNECT_ONLY_REUSABLE) != CURLE_OK
        {
            self.set_long_option(CURLOPT_CONNECT_ONLY, 1);
        }

        self.set_connection_target();
        self.add_easy_handle_to_multi();
    }

    fn handle_fetch_state(&mut self) {
        // NB: The webRequest listeners of extensions see the request with the validators that the cache adds.
        self.add_cache_validator_headers();
        if self.waits_for_web_request_send_headers_decision() {
            return;
        }

        if REQUESTSERVER_DEBUG {
            ak::dbgln!("RequestServer: DNS lookup successful");
        }

        if !self.create_easy_handle() {
            return;
        }

        let is_revalidation_request = self.is_revalidation_request();
        if !is_revalidation_request
            && !self.informed_client_request_started
            && self.inform_client_request_started().is_err()
        {
            return;
        }

        if !self.set_connection_options() {
            return;
        }

        self.set_string_option(CURLOPT_ACCEPT_ENCODING, curl::accept_encoding().as_bytes());

        // Nobody waits on a background revalidation, so nothing else would ever notice one whose connection silently
        // died. While it lives, it holds its cache entry open and every request for the same URL waits on it, so give
        // up on it once it has stopped receiving data.
        if self.kind == RequestType::BackgroundRevalidation {
            self.set_long_option(CURLOPT_LOW_SPEED_LIMIT, 1);
            let stall_timeout_in_seconds = self.server.options.revalidation_stall_timeout.as_secs();
            self.set_long_option(
                CURLOPT_LOW_SPEED_TIME,
                c_long::try_from(stall_timeout_in_seconds).unwrap_or(c_long::MAX),
            );
        }

        self.set_string_option(CURLOPT_CUSTOMREQUEST, &self.method);
        self.set_long_option(CURLOPT_FOLLOWLOCATION, 0);
        if let (Some(easy), Some(credentials)) = (&self.easy, &self.supplied_credentials) {
            // NB: Basic alone makes libcurl send the credentials with the request itself, not after a 401 of its own.
            let results = [
                easy.set_secret_string(CURLOPT_USERNAME, &credentials.username),
                easy.set_secret_string(CURLOPT_PASSWORD, &credentials.password),
                easy.set_long(CURLOPT_HTTPAUTH, CURLAUTH_BASIC),
            ];
            if results.iter().any(|result| *result != CURLE_OK) {
                ak::warnln!("Request: Failed to set the supplied credentials");
            }
        }
        if CURL_DEBUG {
            self.set_long_option(CURLOPT_VERBOSE, 1);
        }

        self.set_request_body_and_headers();

        if self.alternative_service.is_some() {
            // https://www.rfc-editor.org/rfc/rfc7838#section-2.4
            // If the connection to the alternative service does not negotiate the expected protocol (for example, ALPN
            // fails to negotiate h2, or an Upgrade request to h2c is not accepted), the connection to the alternative
            // service MUST be considered to have failed.
            self.set_long_option(CURLOPT_HTTP_VERSION, CURL_HTTP_VERSION_3ONLY);

            // NB: Advertised HTTP/3 is often unreachable (e.g. UDP blocked along the path). Give up on the alternative
            //     quickly so the request falls back to the origin instead of waiting out the full connect timeout.
            self.set_long_option(CURLOPT_CONNECTTIMEOUT, ALTERNATIVE_SERVICE_CONNECT_TIMEOUT_IN_SECONDS);
        } else {
            // NB: By default, libcurl lets a request reuse any multiplexing connection to its host, including an
            //     HTTP/3 connection to an alternative service. A request that is retrying because such a connection
            //     failed must not pick the next one up.
            // NB: libcurl lets other requests join an HTTP/2 connection while it is in use, also an isolated one.
            let is_isolated = self.proxy_candidate().is_some_and(|candidate| candidate.is_isolated);
            self.set_long_option(
                CURLOPT_HTTP_VERSION,
                if is_isolated {
                    CURL_HTTP_VERSION_1_1
                } else {
                    CURL_HTTP_VERSION_2TLS
                },
            );
        }

        // Exclude proxy CONNECT responses from origin headers.
        self.set_long_option(CURLOPT_SUPPRESS_CONNECT_HEADERS, 1);

        self.set_transfer_callbacks();
        self.set_connection_target();
        self.add_easy_handle_to_multi();
    }

    /// Adds the validators of the stored response that the request revalidates to its headers. They stay in the
    /// request headers, so that Vary can match them once the response is stored.
    fn add_cache_validator_headers(&mut self) {
        if !self.is_revalidation_request() {
            return;
        }
        let Some(cache_entry_reader) = &self.cache_entry_reader else {
            return;
        };
        let revalidation_attributes = RevalidationAttributes::create(cache_entry_reader.response_headers());
        let mut validators = Vec::new();
        if let Some(etag) = revalidation_attributes.etag {
            validators.push(Header::new(b"If-None-Match", etag));
        }
        if let Some(last_modified) = revalidation_attributes.last_modified {
            validators.push(Header::new(b"If-Modified-Since", last_modified));
        }
        for validator in &validators {
            self.request_headers.set(validator.clone());
        }
        self.cache_validator_headers = validators;
    }

    /// Takes the validators that the cache added out of the request, which no longer revalidates a stored response.
    fn remove_cache_validator_headers(&mut self) {
        let validators = std::mem::take(&mut self.cache_validator_headers);
        remove_headers(&mut self.request_headers, &validators);
        if let Some(sent_headers) = &mut self.web_request_sent_headers {
            remove_headers(sent_headers, &validators);
        }
    }

    fn set_request_body_and_headers(&mut self) {
        let mut curl_headers = StringList::new();
        let request_headers = self.web_request_sent_headers.as_ref().unwrap_or(&self.request_headers);

        // Any method can carry a body (WebDAV's PROPFIND and REPORT, e.g.), and the request's headers already announce
        // its length, so hand curl the body whatever the method.
        let has_body_method = [b"POST".as_slice(), b"PUT", b"PATCH", b"DELETE"].contains(&self.method.as_slice());
        if has_body_method || (!self.request_body.is_empty() && self.method != b"HEAD") {
            if let Some(easy) = &self.easy {
                easy.set_request_body(self.request_body.clone());
            }

            // CURLOPT_POSTFIELDS automatically sets the Content-Type header. Tell curl to remove it by setting a blank
            // value if the headers passed in don't contain a content type.
            if !request_headers.contains(b"Content-Type") {
                curl_headers.append("Content-Type:");
            }
        } else if self.method == b"HEAD" {
            self.set_long_option(CURLOPT_NOBODY, 1);
        }

        // INTEROP: libcurl adds "Expect: 100-continue" to an HTTP/1.1 request with a large body, then waits for the
        //          server to answer before it sends the body. It also takes the interim response as the start of the
        //          response, which makes the timing of the upload wrong. Tell curl to leave the header out by setting
        //          a blank value, as other browsers never send it.
        if !request_headers.contains(b"Expect") {
            curl_headers.append("Expect:");
        }

        // INTEROP: Ask HTTP/1.x servers to keep the connection alive. curl leaves this header out of HTTP/2 and HTTP/3
        //          requests, which have no Connection header.
        if !request_headers.contains(b"Connection") {
            curl_headers.append("Connection: keep-alive");
        }

        // NB: Send each header name once, with the combined value of all headers of that name. The values of Cookie
        //     headers, which a webRequest listener may give separately, are cookie pairs that "; " separates.
        // https://httpwg.org/specs/rfc6265.html#rfc.section.5.4
        for name in request_headers.unique_names() {
            let value = if name.eq_ignore_ascii_case(b"Cookie") {
                cookie_header_value(request_headers)
            } else {
                request_headers.get(&name).unwrap_or_default()
            };
            let mut header = name;
            if value.is_empty() {
                // curl will discard the header unless we pass the header name followed by a semicolon (i.e. we need to
                // pass "Content-Type;" instead of "Content-Type: ").
                //
                // See: https://curl.se/libcurl/c/httpcustomheader.html
                header.push(b';');
            } else {
                header.extend_from_slice(b": ");
                header.extend_from_slice(&value);
            }
            curl_headers.append(header);
        }

        let sends_stored_authorization = !request_headers.contains(b"Authorization");
        self.sent_stored_authorization = false;
        if sends_stored_authorization && let Some(stored_authorization) = &self.stored_authorization {
            let mut header = b"Authorization: ".to_vec();
            header.extend_from_slice(&stored_authorization.value);
            curl_headers.append(header);
            self.sent_stored_authorization = true;
        }

        self.set_string_list_option(CURLOPT_HTTPHEADER, curl_headers);
    }

    fn set_transfer_callbacks(&self) {
        let Some(easy) = &self.easy else {
            return;
        };
        let this_pointer = self.this.as_ptr().cast::<c_void>();

        // SAFETY: The callbacks take the request, which owns the handle, and so outlives it.
        unsafe {
            easy.set_header_callback(on_header_received, this_pointer);
            easy.set_body_callback(on_data_received, this_pointer);
        }

        // Progress callbacks report how much of a request body curl has sent.
        if REQUESTSERVER_WIRE_DEBUG || (self.kind == RequestType::Fetch && !self.request_body.is_empty()) {
            easy.set_long(CURLOPT_NOPROGRESS, 0);
            // SAFETY: As above.
            unsafe { easy.set_progress_callback(on_transfer_progress, this_pointer) };
        }
    }

    /// Tells the easy handle which addresses to connect to, so that libcurl resolves nothing itself.
    fn set_connection_target(&mut self) {
        let (connect_host, connect_port) = (self.connect_host().to_owned(), self.connect_port());
        self.set_curl_resolve_list(self.resolve_list_entry(&connect_host, connect_port));

        let url_host = self.url.serialized_host().unwrap_or_default().to_owned();
        let url_port = port_or_default(&self.url);

        // libcurl authenticates the alternative as the origin.
        if self.alternative_service.is_some() && (connect_host != url_host || connect_port != url_port) {
            let connect_to = format!(
                "{url_host}:{url_port}:{}:{connect_port}",
                bracket_ipv6_address(&connect_host)
            );
            let mut connect_to_list = StringList::new();
            connect_to_list.append(connect_to);
            self.set_string_list_option(CURLOPT_CONNECT_TO, connect_to_list);
        }

        // CURLOPT_CONNECT_TO pins this handle without poisoning the shared CURLOPT_RESOLVE host cache.
        if self.proxy.is_none()
            && self.alternative_service.is_none()
            && self.server.uses_configured_dns_server()
            && let Some(address_selection_hint) = self.address_selection_hint
            && let Some(addresses) = &self.resolved_addresses
            && let Some(connect_to) =
                build_curl_connect_to_entry(addresses, &url_host, url_port, address_selection_hint)
        {
            let mut connect_to_list = StringList::new();
            connect_to_list.append(connect_to);
            self.set_string_list_option(CURLOPT_CONNECT_TO, connect_to_list);
        }
    }

    fn handle_complete_state(&mut self) {
        if self.delivers_response_to_client() {
            let curl_result_code = self.curl_result_code.expect("a request that completes has a result");

            if self.should_retry_after_fetching_aia_intermediate(curl_result_code) {
                self.start_aia_fetch_and_retry();
                return;
            }

            if let Some(network_error) = self.import.as_ref().and_then(|import| import.network_error) {
                self.fail_with(network_error);
                return;
            }

            if curl_result_code != CURLE_OK {
                self.network_error = Some(self.network_error_for_failed_transfer(curl_result_code));
                self.transition_to_state(State::Error);
                return;
            }
            self.report_web_request_finished(None);

            self.transfer_headers_to_client_if_needed();
            // NB: The response ends once its filter does, which comes back here.
            if let Some(filter) = &mut self.response_body_filter {
                filter.end_input();
                self.close_disk_cache_entry(DiskCacheEntryOutcome::Complete);
                self.pump_response_body_filter();
                return;
            }
            let timing_info = self.acquire_timing_info();
            self.timing_info = Some(timing_info);
            self.response_body_state = ResponseBodyState::Ended;
            if self.transfer_lease.is_some() && self.response_body_prefix.is_empty() {
                self.empty_response_body_timing = Some(timing_info);
            }
            self.finish_response_body_prefix_reads();

            // Finalize the disk cache entry before notifying the client that the request is complete, so that a large
            // body can be handed over as a file from the cache.
            self.close_disk_cache_entry(DiskCacheEntryOutcome::Complete);

            if self.export.is_some() {
                self.write_export_result();
            } else {
                self.client.post(request_client::messages::RequestFinished {
                    request_id: self.request_id,
                    total_size: self.bytes_transferred_to_client,
                    timing_info,
                    network_error: self.network_error,
                });
            }
        }

        self.close_disk_cache_entry(if self.curl_result_code == Some(CURLE_OK) {
            DiskCacheEntryOutcome::Complete
        } else {
            DiskCacheEntryOutcome::Incomplete
        });
        self.client.request_complete(self);
    }

    /// The error to report for a transfer that libcurl failed. Tells the UI process about a certificate that was
    /// rejected, so that it can offer an exception for it.
    fn network_error_for_failed_transfer(&self, curl_result_code: c_int) -> Requests_NetworkError {
        let mut network_error = curl_code_to_network_error(curl_result_code);

        if network_error == Requests_NetworkError::SSLVerificationFailed && tls::has_no_roots() {
            network_error = Requests_NetworkError::SSLRootCertificatesUnavailable;
        } else if network_error == Requests_NetworkError::SSLVerificationFailed
            && let Some(aia_collector) = &self.aia_collector
            && aia_collector.is_connecting_to_proxy.get()
        {
            network_error = Requests_NetworkError::ProxyCertificateInvalid;
        } else if network_error == Requests_NetworkError::SSLVerificationFailed
            && let Some(aia_collector) = &self.aia_collector
        {
            explain_system_verifier_refusal(aia_collector);

            let rejected_certificate = aia_collector.rejected_certificate.borrow().clone();
            if let Some(rejected) = rejected_certificate {
                network_error = rejected.errors.network_error();
                self.server
                    .post_to_control(request_server_control_client::messages::RejectedCertificate {
                        host: ByteString(aia_collector.host.clone().into_bytes()),
                        port: aia_collector.port,
                        fingerprint: ByteString(rejected.fingerprint.into_bytes()),
                        errors: rejected.errors,
                        details: ByteString(rejected.details.into_bytes()),
                    });
            }
        }

        if network_error == Requests_NetworkError::Unknown {
            ak::warnln!(
                "Request: Unable to map error ({curl_result_code}): {:?}",
                curl::error_string(curl_result_code)
            );
        }

        network_error
    }

    fn handle_error_state(&mut self) {
        // NB: A decision on the headers of the response that arrives after the request failed finds nothing waiting.
        if matches!(self.web_request_headers_state, WebRequestHeadersState::Waiting(..)) {
            self.web_request_headers_state = WebRequestHeadersState::Decided;
        }
        self.report_web_request_finished(Some(self.network_error.unwrap_or(Requests_NetworkError::Unknown)));
        // NB: A transfer lease may keep the request long after it failed, and its filter is to end now.
        self.fail_response_body_filter();
        self.filtered_cache_body = None;
        // A transfer lease can keep this request alive long after it has failed, so it lets go of its cache entries.
        self.close_disk_cache_entry(DiskCacheEntryOutcome::Incomplete);
        self.set_cache_entry_reader(None);
        self.response_body_state = ResponseBodyState::Failed;
        self.finish_response_body_prefix_reads();

        if self.export.is_some() {
            self.write_export_result();
        } else if self.delivers_response_to_client() {
            // FIXME: Implement timing info for failed requests.
            self.client.post(request_client::messages::RequestFinished {
                request_id: self.request_id,
                total_size: self.bytes_transferred_to_client,
                timing_info: Requests_RequestTimingInfo::default(),
                network_error: Some(self.network_error.unwrap_or(Requests_NetworkError::Unknown)),
            });
        }

        self.client.request_complete(self);
    }

    pub fn release_transfer_lease(&mut self) {
        self.transfer_lease = None;
        self.response_body_prefix.clear();
        self.empty_response_body_timing = None;
        for (_, reply) in std::mem::take(&mut self.response_body_prefix_reads) {
            reply.send(ReadResponseBodyPrefixResponse {
                prefix: None,
                timing_info: None,
            });
        }
    }

    /// Reads the start of the response body for the UI process, answering once enough of it has arrived. The UI
    /// process gets nothing if the request fails first, or holds no transfer lease.
    pub fn read_response_body_prefix(&mut self, byte_count: usize, reply: Reply<ReadResponseBodyPrefixResponse>) {
        if self.transfer_lease.is_none() {
            return reply.send(ReadResponseBodyPrefixResponse {
                prefix: None,
                timing_info: None,
            });
        }
        self.response_body_prefix_reads
            .push((byte_count.min(MAXIMUM_RESPONSE_BODY_PREFIX_SIZE), reply));
        self.finish_response_body_prefix_reads();
    }

    /// Queues bytes of the response body that the client gets.
    fn write_response_body(&mut self, bytes: &[u8]) {
        self.keep_response_body_prefix(bytes);
        self.response_buffer.write(bytes);
    }

    /// Starts the filter that the UI process asked for, as the body of the response starts. A redirect, a body that a
    /// webRequest listener or a substitution gives, and a body that another RequestServer streams are not filtered.
    fn start_response_body_filter_if_requested(&mut self) {
        let Some(filter_id) = self.requested_response_body_filter_id.take() else {
            return;
        };
        let redirected = matches!(self.status_code, Some(301 | 302 | 303 | 307 | 308));
        let filter = (!redirected
            && self.import.is_none()
            && matches!(self.state, State::Fetch | State::ReadCache | State::Complete))
        .then(|| ResponseBodyFilter::new(filter_id, self.server.options.response_body_filter_budget.clone()))
        .flatten();
        let Some(filter) = filter else {
            self.server.unregister_response_body_filter(filter_id);
            self.server.post_response_body_filter_failed(
                filter_id,
                if redirected {
                    FilterFailure::Redirected
                } else {
                    FilterFailure::Failed
                },
            );
            return;
        };
        self.response_body_filter = Some(filter);
        self.response_body_was_filtered = true;
        // NB: The filter decides how long the body is. The headers that the client sees no longer being those that
        //     arrived also keeps another RequestServer that adopts the response from storing it.
        let mut headers = self.client_response_headers().clone();
        headers.delete_all_matching(|header| header.name.eq_ignore_ascii_case(b"Content-Length"));
        self.web_request_client_headers = Some(headers);
    }

    /// Whether the client has room for what the filter writes, so that the filter may be given more of the body.
    fn response_body_filter_output_has_room(&self) -> bool {
        self.response_buffer.len() < MAXIMUM_BUFFERED_RESPONSE_BODY_SIZE
    }

    /// Sends the filter what arrived for it, as far as it has room, and reads more of a stored body for it.
    fn pump_response_body_filter(&mut self) {
        let output_has_room = self.response_body_filter_output_has_room();
        let Some(filter) = &mut self.response_body_filter else {
            return;
        };
        loop {
            if output_has_room
                && filter.wants_input()
                && let Some((body_file, read_byte_count)) = &mut self.filtered_cache_body
            {
                match read_body_file_range(body_file, *read_byte_count, response_body_filter::CHUNK_SIZE) {
                    Ok(bytes) if bytes.is_empty() => {
                        self.filtered_cache_body = None;
                        self.curl_result_code = Some(CURLE_OK);
                        filter.end_input();
                    }
                    Ok(bytes) => {
                        // NB: Refused bytes are read again once the client got the original body that comes before
                        //     them.
                        if !filter.take_input(&bytes) {
                            return self.give_up_response_body_filter();
                        }
                        *read_byte_count += bytes.len() as u64;
                    }
                    Err(_) => {
                        self.filtered_cache_body = None;
                        return self.fail_with(Requests_NetworkError::CacheReadFailed);
                    }
                }
                continue;
            }
            let Some(data) = filter.next_chunk() else {
                break;
            };
            let filter_id = filter.id();
            self.server
                .post_to_control(request_server_control_client::messages::ResponseBodyFilterData { filter_id, data });
        }
        if filter.should_report_end() {
            let filter_id = filter.id();
            self.server
                .post_to_control(request_server_control_client::messages::ResponseBodyFilterFinished { filter_id });
        }
        if self.is_transfer_paused_for_filter
            && filter.wants_input()
            && self.response_buffer.len() <= MAXIMUM_BUFFERED_RESPONSE_BODY_SIZE / 2
        {
            self.is_transfer_paused_for_filter = false;
            self.unpause_transfer_later();
        }
    }

    /// Feeds the filter again once the client read enough of what it wrote.
    fn resume_response_body_filter_if_client_read(&mut self) {
        if self.response_body_filter.is_some()
            && (self.is_transfer_paused_for_filter || self.filtered_cache_body.is_some())
            && self.response_buffer.len() <= MAXIMUM_BUFFERED_RESPONSE_BODY_SIZE / 2
        {
            self.pump_response_body_filter();
        }
    }

    pub fn write_filtered_response_body(&mut self, data: &[u8]) {
        let Some(filter) = &mut self.response_body_filter else {
            return;
        };
        if self.response_buffer.len() + data.len() > response_body_filter::MAXIMUM_BUFFERED_OUTPUT_SIZE {
            if let Some(filter_id) = self.take_response_body_filter() {
                self.server
                    .post_response_body_filter_failed(filter_id, FilterFailure::OutputTooLarge);
            }
            self.free_curl_structs();
            return self.fail_with(Requests_NetworkError::Unknown);
        }
        filter.did_write();
        self.write_response_body(data);
        // NB: A failed write means the client has gone away, and the request is torn down along with it.
        let _ = self.write_queued_bytes_without_blocking();
    }

    /// Returns false if the UI process was not sent that many bytes.
    pub fn acknowledge_response_body_filter_data(&mut self, byte_count: usize) -> bool {
        let Some(filter) = &mut self.response_body_filter else {
            return byte_count == 0;
        };
        if !filter.acknowledge(byte_count) {
            return false;
        }
        self.pump_response_body_filter();
        true
    }

    pub fn close_response_body_filter(&mut self) {
        if self.take_response_body_filter().is_none() || !self.response_body_was_filtered {
            return;
        }
        // NB: The response that the client gets ends here, so the rest is not fetched, and the cache, which never keeps
        //     part of a response, does not keep this one.
        if self.curl_result_code.is_none() {
            self.status_code = Some(self.status_code.unwrap_or_else(|| self.acquire_status_code()));
            self.close_disk_cache_entry(DiskCacheEntryOutcome::Incomplete);
            self.free_curl_structs();
            self.filtered_cache_body = None;
            self.curl_result_code = Some(CURLE_OK);
        }
        let _ = self.write_queued_bytes_without_blocking();
    }

    pub fn disconnect_response_body_filter(&mut self) {
        if let Some(filter_id) = self.requested_response_body_filter_id.take() {
            self.server.unregister_response_body_filter(filter_id);
            return;
        }
        let Some(filter) = self.response_body_filter.take() else {
            return;
        };
        self.server.unregister_response_body_filter(filter.id());
        let rest = filter.disconnect();
        self.write_response_body(&rest);
        if self.is_transfer_paused_for_filter {
            self.is_transfer_paused_for_filter = false;
            self.unpause_transfer_later();
        }
        let _ = self.write_queued_bytes_without_blocking();
    }

    /// Ends a filter that has not written yet and whose original body would grow past what may be kept: the client gets
    /// the original body and the rest unchanged, never a body whose start is missing, and the UI process learns that
    /// the filter failed.
    fn give_up_response_body_filter(&mut self) {
        let Some(filter_id) = self.response_body_filter.as_ref().map(ResponseBodyFilter::id) else {
            return;
        };
        self.disconnect_response_body_filter();
        self.server
            .post_response_body_filter_failed(filter_id, FilterFailure::BodyTooLarge);
    }

    /// Ends the filter of a response that failed or went away without the whole body.
    fn fail_response_body_filter(&mut self) {
        if let Some(filter_id) = self.take_response_body_filter() {
            self.server
                .post_response_body_filter_failed(filter_id, FilterFailure::Failed);
        }
    }

    /// Forgets the filter that was asked for, or the one that runs, and gives its ID.
    fn take_response_body_filter(&mut self) -> Option<u64> {
        let filter_id = self
            .requested_response_body_filter_id
            .take()
            .or_else(|| self.response_body_filter.take().map(|filter| filter.id()))?;
        self.server.unregister_response_body_filter(filter_id);
        Some(filter_id)
    }

    /// Queues more of the stored body of a response whose filter went away, which the client gets unchanged.
    fn read_unfiltered_cache_body(&mut self) -> std::io::Result<()> {
        let Some((body_file, read_byte_count)) = &mut self.filtered_cache_body else {
            return Ok(());
        };
        let bytes = read_body_file_range(body_file, *read_byte_count, response_body_filter::CHUNK_SIZE)?;
        if bytes.is_empty() {
            self.filtered_cache_body = None;
            self.curl_result_code = Some(CURLE_OK);
            return Ok(());
        }
        *read_byte_count += bytes.len() as u64;
        self.write_response_body(&bytes);
        Ok(())
    }

    fn keep_response_body_prefix(&mut self, bytes: &[u8]) {
        if self.transfer_lease.is_none() || self.response_body_prefix.len() >= MAXIMUM_RESPONSE_BODY_PREFIX_SIZE {
            return;
        }
        let byte_count = bytes
            .len()
            .min(MAXIMUM_RESPONSE_BODY_PREFIX_SIZE - self.response_body_prefix.len());
        self.response_body_prefix.extend_from_slice(&bytes[..byte_count]);
        self.finish_response_body_prefix_reads();
    }

    fn finish_response_body_prefix_reads(&mut self) {
        let (state, prefix) = (self.response_body_state, &self.response_body_prefix);
        let empty_response_body_timing = self.empty_response_body_timing;
        let finished = self.response_body_prefix_reads.extract_if(.., |(byte_count, _)| {
            prefix.len() >= *byte_count || state != ResponseBodyState::Arriving
        });
        for (byte_count, reply) in finished {
            let has_bytes_to_read = prefix.len() >= byte_count;
            let prefix = (has_bytes_to_read || state != ResponseBodyState::Failed)
                .then(|| prefix[..byte_count.min(prefix.len())].to_vec());
            let timing_info = prefix.as_ref().and(empty_response_body_timing);
            reply.send(ReadResponseBodyPrefixResponse { prefix, timing_info });
        }
    }

    fn detach_curl_handle_from_multi(&mut self) {
        if !self.easy_is_in_multi {
            return;
        }
        if let Some(easy) = &self.easy {
            self.multi.remove(easy);
        }
        self.easy_is_in_multi = false;
    }

    fn free_curl_structs(&mut self) {
        self.detach_curl_handle_from_multi();

        if self.easy.is_some() {
            self.sample_network_usage();
            self.sampled_download_bytes = 0;
            self.sampled_upload_bytes = 0;
        }
        if let Some(easy) = self.easy.take() {
            self.server.unregister_transfer(easy.as_ptr());
        }
    }

    /// Hands the request to another client, which knows it by a request ID of its own.
    pub fn transfer_to_client(
        &mut self,
        client: &Rc<Client>,
        request_id: u64,
        transfer_lease: Option<TransferLeaseKey>,
        body_only: bool,
    ) -> Result<(), &'static str> {
        if body_only && !self.sent_response_headers_to_client {
            return Err("Cannot transfer a body before its response headers");
        }
        if self.kind == RequestType::BackgroundRevalidation {
            return Err("Cannot transfer background revalidation requests");
        }

        let was_complete = self.is_complete();
        let previous_client = self.client.clone();
        let previous_request_id = self.request_id;

        // NB: Everything that can fail happens before the request changes hands.
        let body_reader = match &self.client_request_pipe {
            Some(pipe) => Some(
                pipe.reader
                    .duplicate()
                    .map_err(|_| "Failed to duplicate the request pipe")?,
            ),
            None => None,
        };
        let body_file = if self.transferred_body_file.is_some() {
            Some(
                self.duplicate_transferred_body_file()
                    .map_err(|_| "Failed to duplicate the body file")?,
            )
        } else {
            None
        };

        if was_complete {
            self.detach_curl_handle_from_multi();
            self.network_connection_keep_alive = None;
        } else if self
            .network_connection_keep_alive
            .as_ref()
            .is_some_and(|kept_alive| Rc::ptr_eq(kept_alive, client))
        {
            self.network_connection_keep_alive = None;
        } else if self.network_connection_keep_alive.is_none() && !Rc::ptr_eq(&previous_client, client) {
            self.network_connection_keep_alive = Some(previous_client.clone());
        }

        self.client = client.clone();
        self.request_id = request_id;
        if transfer_lease.is_some() {
            self.transfer_lease = transfer_lease;
        } else {
            self.release_transfer_lease();
        }

        if let Some(body_reader) = body_reader {
            self.client.post(request_client::messages::RequestStarted {
                request_id: self.request_id,
                fd: body_reader.into_file(),
            });
        }

        if self.sent_response_headers_to_client && !body_only {
            self.send_headers_to_client();
        }

        if let Some(body_file) = body_file {
            self.send_transferred_body_file_to_client(body_file);
        }

        if was_complete {
            let (timing_info, network_error) = if self.state == State::Complete {
                (self.timing_info.unwrap_or_default(), self.network_error)
            } else {
                (
                    Requests_RequestTimingInfo::default(),
                    Some(self.network_error.unwrap_or(Requests_NetworkError::Unknown)),
                )
            };
            self.client.post(request_client::messages::RequestFinished {
                request_id: self.request_id,
                total_size: self.bytes_transferred_to_client,
                timing_info,
                network_error,
            });
        }
        previous_client.post(request_client::messages::RequestTransferred {
            request_id: previous_request_id,
        });

        // Ask again under the new owner's cookie policy. Ignore the previous owner's answers.
        if self.state == State::RetrieveCookie {
            self.handle_retrieve_cookie_state();
        }

        if self.response_storage_state == ResponseStorageState::Pending && !self.request_response_storage() {
            self.resume_after_response_storage();
        }

        // An in-flight fetch of an intermediate certificate is registered with the client that started it, by that
        // client's ID for the request, so it can no longer find the request when it completes, and nothing would ever
        // end the wait for it. Drop the retry and let the verification failure surface to the new client. Clearing
        // the pending URLs is what keeps handle_complete_state() from starting the same fetch again.
        if self.state == State::WaitForAia {
            if let Some(aia_collector) = &self.aia_collector {
                aia_collector.pending_urls.borrow_mut().clear();
            }
            self.transition_to_state(State::Complete);
        }

        Ok(())
    }

    fn inform_client_request_started(&mut self) -> Result<(), ()> {
        if self.kind == RequestType::BackgroundRevalidation || self.client_request_pipe.is_some() {
            return Ok(());
        }

        let pipe = RequestPipe::create().and_then(|pipe| Ok((pipe.reader.duplicate()?, pipe)));
        let (reader, pipe) = match pipe {
            Ok(pipe) => pipe,
            Err(error) => {
                ak::warnln!("Request::inform_client_request_started: Failed to create pipe: {error}");
                self.transition_to_state(State::Error);
                return Err(());
            }
        };

        self.client_request_pipe = Some(pipe);
        self.client.post(request_client::messages::RequestStarted {
            request_id: self.request_id,
            fd: reader.into_file(),
        });

        self.informed_client_request_started = true;
        Ok(())
    }

    fn invalidate_disk_cache_after_unsafe_request(&mut self) {
        // The status code may already be set (e.g. from a resource substitution).
        if self.status_code.is_none() {
            self.status_code = Some(self.acquire_status_code());
        }
        let status_code = self.status_code.unwrap_or(0);

        // https://httpwg.org/specs/rfc9111.html#invalidation
        // A cache MUST invalidate the target URI (Section 7.1 of [HTTP]) when it receives a non-error status code in
        // response to an unsafe request method (including methods whose safety is unknown).
        if let (Some(disk_cache), Some(partition)) = (&self.disk_cache, &self.disk_cache_partition)
            && ![b"GET".as_slice(), b"HEAD", b"OPTIONS", b"TRACE"].contains(&self.method.as_slice())
            && (200..400).contains(&status_code)
        {
            disk_cache.invalidate(partition, &self.cache_url());
        }
    }

    fn transfer_headers_to_client_if_needed(&mut self) {
        if std::mem::replace(&mut self.sent_response_headers_to_client, true) {
            return;
        }

        // NB: The redirect that a webRequest listener asks for is no response of the server.
        if self.state != State::ServeWebRequestRedirect {
            self.invalidate_disk_cache_after_unsafe_request();
        }
        let status_code = self.status_code.unwrap_or(0);

        // Cached responses could outlive a certificate exception and be served without the server presenting a
        // certificate.
        if self.cache_entry_writer.is_some() && self.may_rely_on_certificate_exception() {
            self.close_disk_cache_entry(DiskCacheEntryOutcome::Incomplete);
            self.cache_status = CacheStatus::NotCached;
        }

        if let Some(cache_entry_writer) = &mut self.cache_entry_writer {
            let result = cache_entry_writer.write_status_and_reason(
                status_code,
                self.reason_phrase.as_deref(),
                &self.request_headers,
                &self.response_headers,
            );
            if result.is_err() {
                self.cache_status = CacheStatus::NotCached;
                self.cache_entry_writer = None;
            } else {
                self.cache_status = CacheStatus::WrittenToCache;
            }
        }

        if self.kind == RequestType::BackgroundRevalidation {
            return;
        }

        if self.is_testing_disk_cache() {
            let status: Option<&[u8]> = match self.cache_status {
                CacheStatus::Unknown => None,
                CacheStatus::NotCached => Some(b"not-cached"),
                CacheStatus::WrittenToCache => Some(b"written-to-cache"),
                CacheStatus::ReadFromCache => Some(b"read-from-cache"),
            };
            if let Some(status) = status {
                self.web_request_client_headers
                    .as_mut()
                    .unwrap_or(&mut self.response_headers)
                    .set(Header::new(TEST_CACHE_STATUS_HEADER, status));
            }
        }

        self.start_response_body_filter_if_requested();
        self.send_headers_to_client();
    }

    /// Tells the client how much of the request body has been sent so far.
    fn did_send_request_body_bytes(&mut self, bytes_sent: u64) {
        if self.kind != RequestType::Fetch {
            return;
        }

        let request_body_size = self.request_body.len() as u64;
        let bytes_sent = bytes_sent.min(request_body_size);
        if bytes_sent <= self.reported_request_body_bytes {
            return;
        }

        // Curl calls back far more often than a client could use, so rate-limit the reports, but always report the
        // whole body once it's sent.
        let now = Instant::now();
        if bytes_sent < request_body_size
            && self
                .last_request_body_report_time
                .is_some_and(|last_report_time| now - last_report_time < UPLOAD_PROGRESS_INTERVAL)
        {
            return;
        }

        self.last_request_body_report_time = Some(now);
        self.reported_request_body_bytes = bytes_sent;
        self.client.post(request_client::messages::RequestUploadProgress {
            request_id: self.request_id,
            bytes_sent,
        });
    }

    fn send_headers_to_client(&mut self) {
        // A response means the request body counts as sent. That includes a request answered by the cache or by a
        // substitution, whose body never went out at all.
        self.did_send_request_body_bytes(self.request_body.len() as u64);

        self.client.post(request_client::messages::HeadersBecameAvailable {
            request_id: self.request_id,
            url: self.wire_url.clone(),
            response_headers: to_wire_headers(self.client_response_headers()),
            status_code: self.status_code,
            reason_phrase: self.reason_phrase.clone().map(Utf8String::from),
            cache_state: match (self.cache_status, self.cache_entry_was_revalidated) {
                (CacheStatus::ReadFromCache, true) => Requests_CacheState::Validated,
                (CacheStatus::ReadFromCache, false) => Requests_CacheState::Local,
                _ => Requests_CacheState::NotCached,
            },
            http_version: ByteString(self.http_version.clone()),
            redirected_by_extension: self.redirected_by_extension,
        });
    }

    /// Writes as much of the response as the client has room for, and the rest once the client has read some of it.
    fn write_queued_bytes_without_blocking(&mut self) -> std::io::Result<()> {
        // NB: A failed request that a transfer lease keeps has told its client that it ended.
        if self.client_request_pipe.is_none() || self.state == State::Error {
            return Ok(());
        }

        if let Some(wire_stats) = &mut self.wire_stats {
            wire_stats.pipe_takes_bytes(&self.method, self.url.as_str());
        }

        loop {
            if self.response_buffer.is_empty()
                && self.response_body_filter.is_none()
                && self.read_unfiltered_cache_body().is_err()
            {
                self.filtered_cache_body = None;
                self.fail_with(Requests_NetworkError::CacheReadFailed);
                return Ok(());
            }
            if self.response_buffer.is_empty() {
                break;
            }
            let Some(pipe) = &self.client_request_pipe else {
                return Ok(());
            };
            let bytes = self.response_buffer.front();
            let byte_count = bytes.len();

            let written = match pipe.writer.write(bytes) {
                Ok(written) => written,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => 0,
                Err(error) => return Err(error),
            };

            self.response_buffer.consume(written);
            self.bytes_transferred_to_client += written as u64;

            if self.is_transfer_paused_for_client
                && self.response_buffer.len() <= MAXIMUM_BUFFERED_RESPONSE_BODY_SIZE / 2
            {
                self.is_transfer_paused_for_client = false;
                self.unpause_transfer_later();
            }

            // NB: A short write means the pipe is full.
            if written < byte_count {
                if let Some(wire_stats) = &mut self.wire_stats {
                    wire_stats.pipe_is_full(&self.method, self.url.as_str(), self.response_buffer.len());
                }
                self.wait_for_client_to_read();
                self.resume_response_body_filter_if_client_read();
                return Ok(());
            }
        }
        self.resume_response_body_filter_if_client_read();

        if self.curl_result_code.is_some() {
            self.transition_to_state(State::Complete);
        }
        Ok(())
    }

    /// Writes the rest of the response once the client has made room for some of it.
    fn wait_for_client_to_read(&mut self) {
        if std::mem::replace(&mut self.is_waiting_for_client_to_read, true) {
            return;
        }
        let Some(pipe) = &self.client_request_pipe else {
            return;
        };

        let (this, writer) = (self.this.clone(), pipe.writer.clone());
        tokio::task::spawn_local(async move {
            // NB: If the wait failed, the write below fails too, and reports why.
            let _ = writer.wait_until_writable().await;
            drop(writer);

            let Some(this) = this.upgrade() else {
                return;
            };
            let mut request = this.borrow_mut();
            request.is_waiting_for_client_to_read = false;
            // NB: A failed write here means the client has gone away, and the request is torn down along with it.
            if let Err(error) = request.write_queued_bytes_without_blocking()
                && REQUESTSERVER_DEBUG
            {
                ak::dbgln!(
                    "Warning: Failed to write buffered request data (it's likely the client disappeared): {error}"
                );
            }
        });
    }

    fn web_request_status_line(&self, status_code: u32) -> ByteString {
        let response_version: &[u8] = if self.cache_status == CacheStatus::ReadFromCache {
            &[]
        } else {
            &self.http_version
        };
        let version = match response_version {
            b"http/1.0" => "HTTP/1.0",
            b"http/2" => "HTTP/2.0",
            b"http/3" => "HTTP/3.0",
            _ => "HTTP/1.1",
        };
        let reason = self.reason_phrase.as_deref().unwrap_or_default();
        ByteString(format!("{version} {status_code} {reason}").into_bytes())
    }

    fn acquire_peer_ip(&self) -> ByteString {
        ByteString(
            self.easy
                .as_ref()
                .and_then(|easy| easy.string_info(CURLINFO_PRIMARY_IP))
                .unwrap_or_default(),
        )
    }

    fn acquire_status_code(&self) -> u32 {
        let http_status_code = self
            .easy
            .as_ref()
            .and_then(|easy| easy.long_info(CURLINFO_RESPONSE_CODE))
            .unwrap_or(0);
        u32::try_from(http_status_code).unwrap_or(0)
    }

    fn acquire_timing_info(&self) -> Requests_RequestTimingInfo {
        // curl_easy_perform()
        // |
        // |--QUEUE
        // |--|--NAMELOOKUP
        // |--|--|--CONNECT
        // |--|--|--|--APPCONNECT
        // |--|--|--|--|--PRETRANSFER
        // |--|--|--|--|--|--POSTTRANSFER
        // |--|--|--|--|--|--|--STARTTRANSFER
        // |--|--|--|--|--|--|--|--TOTAL
        // |--|--|--|--|--|--|--|--REDIRECT

        if let Some(import) = &self.import {
            return import.timing_info.unwrap_or_default();
        }

        // No timing info available for resource substitutions (no curl handle).
        let Some(easy) = &self.easy else {
            return Requests_RequestTimingInfo::default();
        };

        let microseconds_until = |time: Option<Instant>| {
            time.map_or(0, |time| {
                i64::try_from(time.saturating_duration_since(self.received_at).as_micros()).unwrap_or(i64::MAX)
            })
        };

        // Curl measures from the start of the transfer, but the client from that of its request. In between, we look up
        // the host, which curl does not do itself, and ask for the cookies.
        let transfer_start_time = microseconds_until(self.transfer_started_at);
        let get_timing_info = |info| match easy.offset_info(info).unwrap_or(0) {
            0 => 0,
            offset => transfer_start_time + offset,
        };

        // Every value is measured from the start of this request, so they are offsets along one timeline rather than
        // durations to add up.
        // NB: A phase that the transfer skipped is 0, like the connect on a reused connection, and the queue is
        //     measured from a moment earlier than the rest. So no phase ends before the one that it follows.
        // NB: Without a lookup of ours, a proxy resolves the host.
        let queue_end_time = get_timing_info(CURLINFO_QUEUE_TIME_T).max(transfer_start_time);
        let (domain_lookup_start_time, domain_lookup_end_time) = match self.host_lookup_ended_at {
            Some(_) => (
                microseconds_until(self.host_lookup_started_at),
                microseconds_until(self.host_lookup_ended_at),
            ),
            None => (queue_end_time, queue_end_time),
        };
        let connect_start_time = get_timing_info(CURLINFO_NAMELOOKUP_TIME_T).max(queue_end_time);
        let connect_end_time = get_timing_info(CURLINFO_CONNECT_TIME_T).max(connect_start_time);
        let secure_connect_end_time = get_timing_info(CURLINFO_APPCONNECT_TIME_T);
        // APPCONNECT is 0 without a TLS handshake, in which case the connection is established once TCP connects.
        let connection_end_time = secure_connect_end_time.max(connect_end_time);
        let request_start_time = get_timing_info(CURLINFO_PRETRANSFER_TIME_T).max(connection_end_time);
        let request_end_time = get_timing_info(CURLINFO_POSTTRANSFER_TIME_T).max(request_start_time);
        let response_start_time = get_timing_info(CURLINFO_STARTTRANSFER_TIME_T).max(request_end_time);
        let response_end_time = get_timing_info(CURLINFO_TOTAL_TIME_T).max(response_start_time);
        let encoded_body_size = easy.offset_info(CURLINFO_SIZE_DOWNLOAD_T).unwrap_or(0);

        let http_version = easy.long_info(CURLINFO_HTTP_VERSION).unwrap_or(0);

        let http_version_alpn_identifier = match http_version {
            CURL_HTTP_VERSION_1_0 => Requests_ALPNHttpVersion::Http1_0,
            CURL_HTTP_VERSION_1_1 => Requests_ALPNHttpVersion::Http1_1,
            CURL_HTTP_VERSION_2_0 => Requests_ALPNHttpVersion::Http2_TLS,
            CURL_HTTP_VERSION_3 => Requests_ALPNHttpVersion::Http3,
            _ => Requests_ALPNHttpVersion::None,
        };

        Requests_RequestTimingInfo {
            domain_lookup_start_microseconds: domain_lookup_start_time,
            domain_lookup_end_microseconds: domain_lookup_end_time,
            connect_start_microseconds: connect_start_time,
            connect_end_microseconds: connection_end_time,
            secure_connect_start_microseconds: if secure_connect_end_time != 0 {
                connect_end_time
            } else {
                0
            },
            request_start_microseconds: request_start_time,
            request_end_microseconds: request_end_time,
            response_start_microseconds: response_start_time,
            response_end_microseconds: response_end_time,
            encoded_body_size,
            http_version_alpn_identifier,
        }
    }
}

impl Drop for Request {
    fn drop(&mut self) {
        if REQUESTSERVER_DEBUG && !self.response_buffer.is_empty() {
            ak::dbgln!(
                "Warning: Request destroyed with buffered data (it's likely that the client disappeared or the request was cancelled)"
            );
        }

        self.fail_response_body_filter();

        self.free_curl_structs();
        if let Some(timer) = self.wait_for_cache_timer.take() {
            timer.abort();
        }

        // NB: Pending reads of the body prefix would otherwise never be answered.
        self.response_body_state = ResponseBodyState::Failed;
        self.finish_response_body_prefix_reads();

        // Held readers would block subsequent requests for the same URL.
        if let Some(disk_cache) = &self.disk_cache {
            disk_cache.close_entries_read_by(&*self.cache_handle);
        }

        // A finished response has closed its entry by now.
        self.close_disk_cache_entry(DiskCacheEntryOutcome::Incomplete);
    }
}
