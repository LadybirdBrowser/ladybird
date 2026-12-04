/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! A request of a client, from the message that starts it to the message that says it has finished.

use core::ffi::{c_char, c_int, c_long, c_void};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::ffi::CString;
use std::io::Read;
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use libhttp_rust::cache::{
    CacheMode, RevalidationAttributes, TEST_CACHE_REVALIDATION_STATUS_HEADER, TEST_CACHE_STATUS_HEADER,
    can_freshen_stored_response, compute_current_time_offset_for_testing,
};
use libhttp_rust::cookie::{ParsedCookie, parse_cookie};
use libhttp_rust::disk_cache::{
    CacheEntryBodyFile, CacheEntryReader, CacheEntryWriter, CacheRequest, CacheStatus, DiskCache,
    Mode as DiskCacheMode, OpenMode, RevalidationType, SendProgress,
};
use libhttp_rust::header::{Header, isomorphic_decode};
use libhttp_rust::header_list::{HeaderList, HeaderListView};
use libhttp_rust::hsts;
use libhttp_rust::http::normalize_header_value;
use libhttp_rust::proxy::Proxy;
use libhttp_rust::status::reason_phrase_for_code;
use libhttp_rust::time::{Duration as HttpDuration, UnixDateTime as HttpTime};
use libipc_rust::wire::{ByteString, Decoder, Encoder, Utf8String};
use liburl_rust::Url;
use liburl_rust::url::{ExcludeFragment, HostKind};
use tokio::io::Interest;

use crate::aia::{AiaCollector, explain_system_verifier_refusal};
use crate::alternative_services::AlternativeService;
use crate::certificate_exceptions::has_any_certificate_exception;
use crate::client::Client;
use crate::curl::Multi;
use crate::curl_sys::*;
use crate::debug::{CURL_DEBUG, REQUESTSERVER_DEBUG, REQUESTSERVER_WIRE_DEBUG};
use crate::dns::Resolver;
use crate::ipc_types::{
    AK_Duration, HTTP_Cookie_IncludeCredentials, HTTP_Cookie_ParsedCookie, HTTP_Cookie_PartitionContext,
    HTTP_Cookie_SameSite, HTTP_Cookie_SameSiteContext, HTTP_HSTS_ParsedHSTSPolicy, HTTP_Header,
    HTTP_NetworkIsolationKey, RequestServer_CacheLevel, Requests_ALPNHttpVersion, Requests_CacheState,
    Requests_ExportedRequest, Requests_NetworkError, Requests_RequestTimingInfo, URL_URL, UnixDateTime, file_to_send,
    request_client, request_server_control_client,
};
use crate::server::{Server, Transfer};
use crate::socket::{self, Socket, WatchedSocket};
use crate::tls;
use crate::wire_log::{self, LifecycleEvent, WireStats};

const CONNECT_TIMEOUT_IN_SECONDS: c_long = 90;
const ALTERNATIVE_SERVICE_CONNECT_TIMEOUT_IN_SECONDS: c_long = 2;
const MAX_AIA_FETCHES_PER_REQUEST: usize = 5;

/// How long a request waits for a cache entry that another request has open and makes no progress with.
pub const WAIT_FOR_CACHE_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a request waits for a cache entry that another request has open, however much progress that one makes.
pub const MAXIMUM_WAIT_FOR_CACHE: Duration = Duration::from_secs(30);
/// How long a background revalidation may go without receiving anything.
pub const REVALIDATION_STALL_TIMEOUT: Duration = Duration::from_secs(30);
const MAXIMUM_RESPONSE_HEADER_COUNT: usize = 1000;

/// As many bytes as MIME sniffing reads as the resource header.
pub const MAXIMUM_RESPONSE_BODY_PREFIX_SIZE: usize = 1445;

/// The size of the socket buffers that a response body goes to its client through.
const BODY_SOCKET_BUFFER_SIZE: usize = 512 * 1024;

/// How often a client is told how much of a request body has been sent, which is how often XHR fires its upload
/// progress events.
const UPLOAD_PROGRESS_INTERVAL: Duration = Duration::from_millis(50);

pub type RequestRef = Rc<RefCell<Request>>;

/// The client and request ID that a request with a transfer lease started with, which name the lease from then on.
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

/// What goes on once the UI process has stored the cookies and the HSTS policy of a response.
#[derive(Clone, Copy)]
enum ResponseStorageContinuation {
    FetchComplete(c_int),
    UnpauseTransfer,
}

struct PendingResponseStorage {
    cookies: Vec<HTTP_Cookie_ParsedCookie>,
    hsts_policy: Option<HTTP_HSTS_ParsedHSTSPolicy>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ResponseBodyState {
    Arriving,
    Ended,
    Failed,
}

/// The socket pair that a response body goes to its client through.
/// Whether the response that a cache entry was to store arrived in full.
#[derive(Clone, Copy, PartialEq, Eq)]
enum DiskCacheEntryOutcome {
    Complete,
    Incomplete,
}

/// What the disk cache knows a request by, and asks about it.
// NB: The disk cache asks about the requests that have a cache entry open while another request asks it for an entry,
//     which may be while the request that it asks about is in use. So the request keeps what the cache asks for here.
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

    // SAFETY: A zeroed description of the system is one to fill in, which is what the call does.
    let system_info = unsafe {
        let mut system_info: SYSTEM_INFO = std::mem::zeroed();
        GetSystemInfo(&raw mut system_info);
        system_info
    };
    u64::from(system_info.dwPageSize)
}

/// The partition of the disk cache that holds the responses to requests with a network isolation key.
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

/// How a transfer that was exported ended, as its status socket tells the RequestServer that imported it.
struct ExportedRequestResult {
    timing_info: Requests_RequestTimingInfo,
    network_error: Option<Requests_NetworkError>,
}

impl ExportedRequestResult {
    fn to_bytes(&self) -> Vec<u8> {
        let mut encoder = Encoder::new();
        // NB: Nothing of what is encoded here can fail to encode.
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

/// The side of an exported response that stays behind, in the RequestServer that fetches it.
struct Export {
    /// Where the outcome of the transfer goes, until it has been written.
    status: Option<Socket>,
    /// Waits for the RequestServer that imported the response to go away.
    watcher: Option<tokio::task::JoinHandle<()>>,
}

impl Export {
    fn close(&mut self) {
        // NB: The watcher has a descriptor of its own for the socket, which closes with it.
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

/// The side of an exported response that arrives in the RequestServer of the site that navigates to it.
struct Import {
    body_reader: Option<tokio::task::JoinHandle<()>>,
    status_reader: Option<tokio::task::JoinHandle<()>>,
    body_ended: bool,
    may_rely_on_certificate_exception: bool,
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

/// What reading from a socket without blocking came to.
enum Received {
    Bytes(usize),
    WouldBlock,
    Closed,
}

fn receive_without_blocking(mut socket: &Socket, buffer: &mut [u8]) -> Received {
    match socket.read(buffer) {
        Ok(0) => Received::Closed,
        Ok(byte_count) => Received::Bytes(byte_count),
        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => Received::WouldBlock,
        Err(_) => Received::Closed,
    }
}

/// Calls `on_readable` with the request each time the socket has something to read, for as long as it returns true.
async fn watch_socket_for_request(
    request: Weak<RefCell<Request>>,
    socket: Socket,
    on_readable: fn(&mut Request, &Socket) -> bool,
) {
    let Ok(socket) = WatchedSocket::new(socket, Interest::READABLE) else {
        return;
    };
    loop {
        let Ok(readiness) = socket.ready(Interest::READABLE).await else {
            return;
        };
        let Some(request) = request.upgrade() else {
            return;
        };
        if !on_readable(&mut request.borrow_mut(), &socket.socket()) {
            return;
        }
        readiness.clear();
    }
}

struct RequestPipe {
    reader: Socket,
    writer: Socket,
}

impl RequestPipe {
    fn create() -> std::io::Result<Self> {
        let (reader, writer) = socket::pair()?;

        // Increase socket buffer sizes from the OS default to allow larger writes/reads per syscall, significantly
        // improving throughput for large response bodies.
        let _ = reader.set_recv_buffer_size(BODY_SOCKET_BUFFER_SIZE);
        let _ = writer.set_send_buffer_size(BODY_SOCKET_BUFFER_SIZE);

        Ok(Self { reader, writer })
    }

    fn write(&self, bytes: &[u8]) -> std::io::Result<usize> {
        self.writer.send(bytes)
    }
}

pub struct Request {
    this: Weak<RefCell<Request>>,
    server: Rc<Server>,
    client: Rc<Client>,
    /// The multi handle that the transfer of the request runs in, which is that of the client that started it.
    multi: Rc<Multi>,
    resolver: Rc<Resolver>,

    request_id: u64,
    kind: RequestType,
    state: State,

    cookie_request_id: Option<u64>,
    appended_cookie_header: bool,

    response_storage_state: ResponseStorageState,
    response_storage_request_id: Option<u64>,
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
    /// The file that holds the body of a response that was read from the cache, which the client reads it from.
    transferred_body_file: Option<CacheEntryBodyFile>,
    request_start_time: HttpTime,

    export: Option<Export>,
    import: Option<Import>,

    /// The client and the page that the performance monitor counts the bytes of the request for.
    performance_origin: Option<(i32, u64)>,
    performance_generation: u64,
    sampled_download_bytes: u64,
    sampled_upload_bytes: u64,

    easy: *mut CURL,
    easy_is_in_multi: bool,
    string_lists: Vec<*mut curl_slist>,

    notify_on_cache_miss: bool,
    informed_client_requires_network: bool,
    informed_client_request_started: bool,

    curl_result_code: Option<c_int>,

    /// The addresses that the host to connect to resolved to, unless a proxy resolves it.
    resolved_addresses: Option<Vec<String>>,
    proxy: Option<Proxy>,
    /// The proxy whose host was last resolved for the request, which may be none at all.
    resolved_proxy: Option<Option<Proxy>>,
    alternative_service: Option<AlternativeService>,
    alternative_services_disabled: bool,
    aia_collector: Option<Rc<AiaCollector>>,
    aia_fetch_count: usize,
    connect_cache_level: RequestServer_CacheLevel,

    url: Url,
    /// The URL as the client sent it, which is how the client is told of it.
    wire_url: URL_URL,
    method: Vec<u8>,
    request_headers: HeaderList,
    request_body: Vec<u8>,
    reported_request_body_bytes: u64,
    last_request_body_report_time: Option<Instant>,

    include_credentials: HTTP_Cookie_IncludeCredentials,
    same_site_context: HTTP_Cookie_SameSiteContext,

    status_code: Option<u32>,
    reason_phrase: Option<String>,
    http_version: Vec<u8>,
    response_headers: HeaderList,
    sent_response_headers_to_client: bool,

    response_buffer: VecDeque<u8>,
    client_request_pipe: Option<RequestPipe>,
    is_waiting_for_client_to_read: bool,
    bytes_transferred_to_client: u64,
    network_error: Option<Requests_NetworkError>,
    timing_info: Option<Requests_RequestTimingInfo>,

    content_decoding_disabled: bool,
    address_selection_hint: Option<u32>,

    transfer_lease: Option<TransferLeaseKey>,
    /// The client whose multi handle the transfer runs in, kept alive for it once the request is another client's.
    network_connection_keep_alive: Option<Rc<Client>>,

    /// Kept while the request holds a transfer lease.
    response_body_prefix: Vec<u8>,
    response_body_state: ResponseBodyState,
    /// The reads of the body prefix that wait for more of it to arrive: how many bytes each wants, and its ID.
    response_body_prefix_reads: Vec<(usize, u64)>,

    /// What the wire-activity logging says about the transfer, if it is on.
    wire_stats: Option<Box<WireStats>>,
}

pub use crate::ipc_types::RequestServer_RequestType as RequestType;

/// Everything that a client says about a request it starts.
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
    /// The page that the performance monitor counts the bytes of the request for, if any.
    pub originating_page_id: Option<u64>,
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

/// Whether libcurl takes the host as a host in a `CURLOPT_RESOLVE` entry, and not as something else.
pub fn can_pin_host_in_curl_resolve_list(host: &str) -> bool {
    !host.is_empty() && !host.starts_with('-') && !host.starts_with('+')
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

    let address = &addresses[address_index as usize % addresses.len()];
    // CURLOPT_CONNECT_TO, unlike CURLOPT_RESOLVE, parses its host field, so an IPv6 address has to be bracketed for
    // its colons not to read as a port separator.
    let formatted_address = if address.contains(':') {
        format!("[{address}]")
    } else {
        address.clone()
    };

    let entry = format!("{host}:{port}:{formatted_address}:{port}");
    if REQUESTSERVER_DEBUG {
        ak::dbgln!("RequestServer: Connect-to entry: {entry}");
    }
    Some(entry)
}

pub fn curl_code_to_network_error(code: c_int) -> Requests_NetworkError {
    match code {
        CURLE_COULDNT_RESOLVE_HOST => Requests_NetworkError::UnableToResolveHost,
        CURLE_COULDNT_RESOLVE_PROXY => Requests_NetworkError::UnableToResolveProxy,
        CURLE_COULDNT_CONNECT => Requests_NetworkError::UnableToConnect,
        CURLE_OPERATION_TIMEDOUT => Requests_NetworkError::TimeoutReached,
        CURLE_TOO_MANY_REDIRECTS => Requests_NetworkError::TooManyRedirects,
        CURLE_SSL_CONNECT_ERROR => Requests_NetworkError::SSLHandshakeFailed,
        CURLE_PEER_FAILED_VERIFICATION => Requests_NetworkError::SSLVerificationFailed,
        CURLE_URL_MALFORMAT => Requests_NetworkError::MalformedUrl,
        CURLE_PARTIAL_FILE => Requests_NetworkError::IncompleteContent,
        CURLE_BAD_CONTENT_ENCODING => Requests_NetworkError::InvalidContentEncoding,
        _ => Requests_NetworkError::Unknown,
    }
}

/// <https://everything.curl.dev/internals/content-encoding.html#supported-content-encodings>
fn curl_supports_content_encoding(encoding: &[u8]) -> bool {
    let is_one_of = |names: &[&[u8]]| names.iter().any(|name| encoding.eq_ignore_ascii_case(name));

    if is_one_of(&[b"identity", b"none"]) {
        return true;
    }

    // SAFETY: libcurl returns a description of itself that lives as long as the process.
    let features = unsafe { (*curl_version_info(CURLVERSION_NOW)).features };
    if features & CURL_VERSION_LIBZ != 0 && is_one_of(&[b"deflate", b"gzip", b"x-gzip"]) {
        return true;
    }
    if features & CURL_VERSION_BROTLI != 0 && is_one_of(&[b"br"]) {
        return true;
    }
    features & CURL_VERSION_ZSTD != 0 && is_one_of(&[b"zstd"])
}

fn response_has_unsupported_content_encoding(headers: &HeaderList) -> bool {
    let Some(content_encoding) = headers.get(b"Content-Encoding") else {
        return false;
    };
    content_encoding
        .split(|&byte| byte == b',')
        .map(normalize_header_value)
        .any(|encoding| !encoding.is_empty() && !curl_supports_content_encoding(encoding))
}

fn to_wire_cookie(cookie: ParsedCookie) -> HTTP_Cookie_ParsedCookie {
    HTTP_Cookie_ParsedCookie {
        name: Utf8String::from(cookie.name),
        value: Utf8String::from(cookie.value),
        expiry_time_from_expires_attribute: cookie.expiry_time_from_expires_attribute.map(UnixDateTime),
        expiry_time_from_max_age_attribute: cookie.expiry_time_from_max_age_attribute.map(UnixDateTime),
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

        // We need to extract the HTTP reason phrase since it can be a custom value. Fetching infrastructure needs this
        // value for setting the status message.
        let mut space_index = header_line.iter().position(|&byte| byte == b' ');
        if let Some(index) = space_index {
            // NB: Observers need the HTTP version before the response body finishes.
            request.http_version = header_line[..index].to_ascii_lowercase();
            space_index = header_line[index + 1..]
                .iter()
                .position(|&byte| byte == b' ')
                .map(|next_index| index + 1 + next_index);
        }
        if let Some(index) = space_index {
            let reason_phrase = normalize_header_value(&header_line[index + 1..]);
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

    // libcurl delivers the same data again once the transfer is unpaused.
    if request.defer_until_response_cookies_and_hsts_policy_are_stored(ResponseStorageContinuation::UnpauseTransfer) {
        return CURL_WRITEFUNC_PAUSE;
    }

    if matches!(request.kind, RequestType::Fetch | RequestType::BackgroundRevalidation)
        && let Some(wire_stats) = &mut request.wire_stats
    {
        wire_stats.record_chunk(total_size);
    }

    if request.is_revalidation_request() {
        // If we arrive here, we did not receive an HTTP 304 response code. We must remove the cache entry and inform
        // the client of the new response headers and data.
        if request.revalidation_failed().is_err() {
            return CURL_WRITEFUNC_ERROR;
        }

        if let (Some(disk_cache), Some(partition)) = (request.disk_cache.clone(), request.disk_cache_partition.clone())
        {
            let cache_handle: Rc<dyn CacheRequest> = request.cache_handle.clone();
            // NB: The request had the entry to itself while it revalidated it, so nothing else has it open.
            request.cache_entry_writer = disk_cache
                .create_entry(
                    &cache_handle,
                    &partition,
                    &request.cache_url(),
                    &request.method,
                    &request.request_headers,
                    request.request_start_time,
                )
                .ok()
                .flatten();
        }
    }

    request.transfer_headers_to_client_if_needed();
    request.write_to_disk_cache(bytes);

    if request.kind == RequestType::BackgroundRevalidation {
        return total_size;
    }

    request.keep_response_body_prefix(bytes);
    request.response_buffer.extend(bytes);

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
        // A response for another site is only passing through this RequestServer on its way to that site's.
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
                multi: client.multi.clone(),
                resolver: client.resolver.clone(),
                request_id: parameters.request_id,
                kind,
                state: State::Init,
                cookie_request_id: None,
                appended_cookie_header: false,
                response_storage_state: ResponseStorageState::NotStarted,
                response_storage_request_id: None,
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
                request_start_time: HttpTime::now(),
                export: None,
                import: None,
                performance_origin: parameters.originating_page_id.map(|page_id| (client.id, page_id)),
                performance_generation: server.network_usage.generation(),
                sampled_download_bytes: 0,
                sampled_upload_bytes: 0,
                easy: std::ptr::null_mut(),
                easy_is_in_multi: false,
                string_lists: Vec::new(),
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
                request_body: parameters.request_body,
                reported_request_body_bytes: 0,
                last_request_body_report_time: None,
                include_credentials: parameters.include_credentials,
                same_site_context: parameters.same_site_context,
                status_code: None,
                reason_phrase: None,
                http_version: Vec::new(),
                response_headers: HeaderList::new(),
                sent_response_headers_to_client: false,
                response_buffer: VecDeque::new(),
                client_request_pipe: None,
                is_waiting_for_client_to_read: false,
                bytes_transferred_to_client: 0,
                network_error: None,
                timing_info: None,
                content_decoding_disabled: false,
                address_selection_hint: parameters.address_selection_hint,
                transfer_lease: parameters.transfer_lease,
                network_connection_keep_alive: None,
                response_body_prefix: Vec::new(),
                response_body_state: ResponseBodyState::Arriving,
                response_body_prefix_reads: Vec::new(),
                wire_stats: WireStats::create_if_enabled(),
            })
        })
    }

    /// Starts a request that fetches a URL for a client.
    pub fn fetch(server: &Rc<Server>, client: &Rc<Client>, parameters: FetchParameters) -> RequestRef {
        let request = Self::new(server, client, RequestType::Fetch, parameters);
        request.borrow_mut().process();
        request
    }

    /// Starts a request that refreshes a stored response, which no client hears of.
    pub fn revalidate(server: &Rc<Server>, client: &Rc<Client>, parameters: FetchParameters) -> RequestRef {
        let request = Self::new(server, client, RequestType::BackgroundRevalidation, parameters);
        request.borrow_mut().process();
        request
    }

    /// Starts a request that hands a client the response that another RequestServer is fetching.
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
            request_headers: exported
                .request_headers
                .into_iter()
                .map(|header| Header::new(header.name.0, header.value.0))
                .collect::<Vec<_>>()
                .into(),
            request_body: Vec::new(),
            cache_mode: CacheMode::Default,
            network_isolation_key: exported.network_isolation_key,
            include_credentials: HTTP_Cookie_IncludeCredentials::No,
            same_site_context: HTTP_Cookie_SameSiteContext {
                status: crate::ipc_types::HTTP_Cookie_SameSiteStatus::CrossSite,
                is_top_level_navigation: false,
                is_safe_method: false,
            },
            transfer_lease,
            address_selection_hint: None,
            notify_on_cache_miss: false,
            originating_page_id: None,
        };
        let request = Self::new(server, client, RequestType::Imported, parameters);
        {
            let mut request = request.borrow_mut();
            request.request_start_time = exported.request_start_time.0;
            request.status_code = exported.status_code;
            request.reason_phrase = exported
                .reason_phrase
                .and_then(|reason_phrase| reason_phrase.into_string().ok());
            request.response_headers = exported
                .response_headers
                .into_iter()
                .map(|header| Header::new(header.name.0, header.value.0))
                .collect::<Vec<_>>()
                .into();
            request.import = Some(Import {
                body_reader: None,
                status_reader: None,
                body_ended: false,
                may_rely_on_certificate_exception: exported.may_rely_on_certificate_exception,
                status_bytes: Vec::new(),
                timing_info: None,
                network_error: None,
            });
            request.state = State::ReadImported;
            request.handle_read_imported_state(socket::from_file(exported.body), socket::from_file(exported.status));
        }
        request
    }

    /// Hands the response over to the RequestServer of the site that navigates to it, which streams the rest of it
    /// from this one.
    pub fn export_response(&mut self) -> Result<Requests_ExportedRequest, &'static str> {
        if self.kind != RequestType::Fetch || self.export.is_some() {
            return Err("Only a fetched response can be exported");
        }
        let Some(pipe) = self
            .client_request_pipe
            .as_ref()
            .filter(|_| self.sent_response_headers_to_client)
        else {
            return Err("The response head has not arrived yet");
        };

        let status_sockets = RequestPipe::create().map_err(|_| "Failed to create the status sockets")?;
        let body = socket::duplicate(&pipe.reader).map_err(|_| "Failed to duplicate the request pipe")?;
        let watched_status =
            socket::duplicate(&status_sockets.reader).map_err(|_| "Failed to duplicate the status socket")?;

        let watcher = tokio::task::spawn_local(watch_socket_for_request(
            self.this.clone(),
            watched_status,
            Request::importer_went_away,
        ));
        self.export = Some(Export {
            status: Some(status_sockets.reader),
            watcher: Some(watcher),
        });

        let to_wire_headers = |headers: &HeaderList| {
            headers
                .headers()
                .iter()
                .map(|header| HTTP_Header {
                    name: ByteString(header.name.clone()),
                    value: ByteString(header.value.clone()),
                })
                .collect()
        };
        let exported = Requests_ExportedRequest {
            network_isolation_key: self.network_isolation_key.clone(),
            url: self.wire_url.clone(),
            method: ByteString(self.method.clone()),
            request_headers: to_wire_headers(&self.request_headers),
            request_start_time: UnixDateTime(self.request_start_time),
            status_code: self.status_code,
            reason_phrase: self.reason_phrase.clone().map(Utf8String::from),
            response_headers: to_wire_headers(&self.response_headers),
            may_rely_on_certificate_exception: self.may_rely_on_certificate_exception(),
            body: socket::into_file(body),
            status: socket::into_file(status_sockets.writer),
        };

        self.release_transfer_lease();
        self.client.post(request_client::messages::RequestTransferred {
            request_id: self.request_id,
        });

        // A transfer that is already over has its whole body in the pipe.
        if self.is_complete() {
            self.write_export_result();
        }

        Ok(exported)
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
        let _ = status.send(&result);

        if let Some(export) = &mut self.export {
            export.close();
        }
    }

    /// The importing RequestServer closes its end of the status socket when it has no more use for the response.
    fn importer_went_away(&mut self, status: &Socket) -> bool {
        let mut byte = [0];
        if !matches!(receive_without_blocking(status, &mut byte), Received::Closed) {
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

    fn handle_read_imported_state(&mut self, body: Socket, status: Socket) {
        if self.inform_client_request_started().is_err() {
            return;
        }

        self.cache_status = CacheStatus::NotCached;
        if let (Some(disk_cache), Some(partition)) = (self.disk_cache.clone(), self.disk_cache_partition.clone()) {
            let cache_handle: Rc<dyn CacheRequest> = self.cache_handle.clone();
            let cache_entry_writer = disk_cache.create_entry(
                &cache_handle,
                &partition,
                &self.cache_url(),
                &self.method,
                &self.request_headers,
                self.request_start_time,
            );
            if let Ok(Some(cache_entry_writer)) = cache_entry_writer {
                self.cache_entry_writer = Some(cache_entry_writer);
                self.cache_status = CacheStatus::Unknown;
            }
        }

        self.transfer_headers_to_client_if_needed();

        for socket in [&body, &status] {
            let _ = socket.set_nonblocking(true);
        }

        let body_reader = tokio::task::spawn_local(watch_socket_for_request(
            self.this.clone(),
            body,
            Request::read_imported_body,
        ));
        let status_reader = tokio::task::spawn_local(watch_socket_for_request(
            self.this.clone(),
            status,
            Request::read_imported_status,
        ));
        if let Some(import) = &mut self.import {
            import.body_reader = Some(body_reader);
            import.status_reader = Some(status_reader);
        }
    }

    fn read_imported_body(&mut self, body: &Socket) -> bool {
        let mut buffer = vec![0; 64 * 1024];
        loop {
            let byte_count = match receive_without_blocking(body, &mut buffer) {
                Received::Bytes(byte_count) => byte_count,
                Received::WouldBlock => return true,
                Received::Closed => {
                    if let Some(import) = &mut self.import {
                        import.body_ended = true;
                        // NB: The reader is whoever called, and ends on its own.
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
            self.response_buffer.extend(bytes);

            if let Err(error) = self.write_queued_bytes_without_blocking() {
                ak::warnln!(
                    "Request::read_imported_body: Aborting request because error occurred whilst writing data to the client: {error}"
                );
                self.fail_with(Requests_NetworkError::Unknown);
                return false;
            }
        }
    }

    fn read_imported_status(&mut self, status: &Socket) -> bool {
        let Some(import) = &mut self.import else {
            return false;
        };

        // NB: The exporting RequestServer closes the socket once it has written the outcome of the transfer.
        let mut buffer = [0; 256];
        loop {
            match receive_without_blocking(status, &mut buffer) {
                Received::Bytes(byte_count) => import.status_bytes.extend_from_slice(&buffer[..byte_count]),
                Received::WouldBlock => return true,
                Received::Closed => break,
            }
        }

        // NB: The reader is whoever called, and ends on its own.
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

    /// Starts a request that only resolves the host of a URL, or that also connects to it.
    pub fn connect(
        server: &Rc<Server>,
        client: &Rc<Client>,
        request_id: u64,
        url: Url,
        wire_url: URL_URL,
        cache_level: RequestServer_CacheLevel,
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
            include_credentials: HTTP_Cookie_IncludeCredentials::Yes,
            same_site_context: HTTP_Cookie_SameSiteContext {
                status: crate::ipc_types::HTTP_Cookie_SameSiteStatus::CrossSite,
                is_top_level_navigation: false,
                is_safe_method: false,
            },
            transfer_lease: None,
            address_selection_hint: None,
            notify_on_cache_miss: false,
            originating_page_id: None,
        };
        let request = Self::new(server, client, RequestType::Connect, parameters);
        {
            let mut request = request.borrow_mut();
            request.connect_cache_level = cache_level;
            request.transition_to_state(State::DnsLookup);
        }
        request
    }

    /// Counts the bytes that the transfer has sent and received since they were last counted.
    pub fn sample_network_usage(&mut self) {
        let server = self.server.clone();
        let monitor = &server.network_usage;
        let Some((client_id, page_id)) = self.performance_origin.filter(|_| monitor.is_enabled()) else {
            return;
        };
        if self.easy.is_null() {
            self.sampled_download_bytes = 0;
            self.sampled_upload_bytes = 0;
            self.performance_generation = monitor.generation();
            return;
        }

        let mut downloaded: curl_off_t = 0;
        let mut uploaded: curl_off_t = 0;
        // SAFETY: The easy handle is alive, and each info is written as a curl_off_t.
        let is_known = unsafe {
            curl_easy_getinfo(self.easy, CURLINFO_SIZE_DOWNLOAD_T, &raw mut downloaded) == CURLE_OK
                && curl_easy_getinfo(self.easy, CURLINFO_SIZE_UPLOAD_T, &raw mut uploaded) == CURLE_OK
        };
        let (Ok(download_bytes), Ok(upload_bytes)) = (u64::try_from(downloaded), u64::try_from(uploaded)) else {
            return;
        };
        if !is_known {
            return;
        }

        if self.performance_generation == monitor.generation() {
            // NB: A transfer that starts over counts from zero again.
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

    /// The URL as the disk cache takes it.
    fn cache_url(&self) -> String {
        self.url.serialize(ExcludeFragment::Yes).to_owned()
    }

    fn is_revalidation_request(&self) -> bool {
        match self.kind {
            RequestType::Fetch => self
                .cache_entry_reader
                .as_ref()
                .is_some_and(|reader| reader.revalidation_type() == RevalidationType::MustRevalidate),
            RequestType::Connect | RequestType::WebSocket | RequestType::Imported => false,
            RequestType::BackgroundRevalidation => self.cache_entry_reader.is_some(),
        }
    }

    /// Keeps the disk cache's view of the request up to date, after what it reads from the cache has changed.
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

    /// The cache entry that the request waited for is closed, so the request may ask for an entry again.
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

        if outcome == DiskCacheEntryOutcome::Incomplete {
            cache_entry_writer.remove_incomplete_entry();
        } else if self.delivers_response_to_client()
            && self.export.is_none()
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

    /// A descriptor of its own for the body file, for the client to have.
    fn duplicate_transferred_body_file(&self) -> std::io::Result<std::fs::File> {
        self.transferred_body_file
            .as_ref()
            .expect("the request has a body file to send")
            .file
            .try_clone()
    }

    /// Sends the client `file`, which is a duplicate of the body file.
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
        matches!(self.state, State::Complete | State::Error)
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

    /// Takes the cookie string that the UI process retrieved for the request. Returns false if the request did not
    /// wait for one.
    pub fn notify_retrieved_http_cookie(&mut self, cookie_request_id: u64, cookie: &[u8]) -> bool {
        if self.cookie_request_id != Some(cookie_request_id) {
            return true;
        }
        if self.state != State::RetrieveCookie {
            return false;
        }

        self.mark_lifecycle_event(LifecycleEvent::CookieCompleted);

        // The cookie string goes out as UTF-8. Isomorphic encoding would narrow non-Latin-1 characters to unrelated
        // bytes, CR and LF among them.
        if !cookie.is_empty() {
            self.request_headers.append(Header::new(b"Cookie", cookie));
            self.appended_cookie_header = true;
        }

        self.transition_to_state(State::Fetch);
        true
    }

    /// The cookies and HSTS policy of a network response are stored by the UI process before the client learns about
    /// the response, so that the client can never observe the response without its cookies. Returns true if the
    /// response has to wait for that, in which case the continuation runs once the UI process has stored them.
    fn defer_until_response_cookies_and_hsts_policy_are_stored(
        &mut self,
        continuation: ResponseStorageContinuation,
    ) -> bool {
        // Background responses still affect cookies and HSTS.
        if !matches!(self.kind, RequestType::Fetch | RequestType::BackgroundRevalidation) {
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
            for header in self.response_headers.headers() {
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
                .response_headers
                .headers()
                .iter()
                .find(|header| header.name.eq_ignore_ascii_case(b"Strict-Transport-Security"))
                .and_then(|header| hsts::parse_header(&header.value))
                .map(|policy| HTTP_HSTS_ParsedHSTSPolicy {
                    max_age: AK_Duration(policy.max_age),
                    include_sub_domains: policy.include_sub_domains,
                });
        }

        if cookies.is_empty() && hsts_policy.is_none() {
            return false;
        }
        if !self.server.has_control_connection() {
            return false;
        }

        self.response_storage_state = ResponseStorageState::Pending;
        self.response_storage_continuation = Some(continuation);
        self.pending_response_storage = Some(PendingResponseStorage { cookies, hsts_policy });
        self.request_response_storage();
        true
    }

    fn request_response_storage(&mut self) {
        assert!(self.response_storage_state == ResponseStorageState::Pending);
        let storage = self
            .pending_response_storage
            .as_ref()
            .expect("a pending response storage has what to store");

        let store_request_id = self.server.allocate_response_storage_request_id();
        self.response_storage_request_id = Some(store_request_id);
        self.server.post_to_control(
            request_server_control_client::messages::StoreResponseCookiesAndHstsPolicy {
                client_id: self.client.id,
                request_id: self.request_id,
                store_request_id,
                url: self.wire_url.clone(),
                partition_context: self.cookie_partition_context(),
                same_site_context: self.same_site_context,
                cookies: storage.cookies.clone(),
                hsts_policy: storage.hsts_policy,
            },
        );
    }

    /// Goes on with a response whose cookies and HSTS policy the UI process has stored. Returns false if the request
    /// did not wait for that.
    pub fn notify_stored_response_cookies_and_hsts_policy(&mut self, store_request_id: u64) -> bool {
        if self.response_storage_request_id != Some(store_request_id) {
            return true;
        }
        if self.response_storage_state != ResponseStorageState::Pending {
            return false;
        }

        self.response_storage_state = ResponseStorageState::Done;
        self.pending_response_storage = None;

        match self.response_storage_continuation.take() {
            Some(ResponseStorageContinuation::FetchComplete(result_code)) => self.handle_fetch_complete(result_code),
            Some(ResponseStorageContinuation::UnpauseTransfer) => self.unpause_transfer_later(),
            None => {}
        }
        true
    }

    /// Lets libcurl deliver the response body again.
    fn unpause_transfer_later(&self) {
        let (this, easy, multi) = (self.this.clone(), self.easy, self.multi.clone());
        // NB: libcurl delivers the body from inside the call that unpauses the transfer, so the request must not be in
        //     use when that call is made.
        tokio::task::spawn_local(async move {
            let Some(this) = this.upgrade() else {
                return;
            };
            if easy.is_null() || this.borrow().easy != easy {
                return;
            }
            // SAFETY: The easy handle is the one that the request has, so it is alive.
            unsafe { curl_easy_pause(easy, CURLPAUSE_CONT) };
            drop(this);
            multi.after_libcurl_ran();
        });
    }

    /// Takes the result of the transfer that libcurl is done with.
    pub fn notify_fetch_complete(&mut self, result_code: c_int) {
        // NB: A request that failed from inside one of libcurl's callbacks has told its client so already, and
        //     libcurl then reports the transfer that the callback stopped.
        if self.is_complete() {
            return;
        }
        self.mark_lifecycle_event(LifecycleEvent::CompleteObserved);
        self.handle_fetch_complete(result_code);
    }

    fn mark_lifecycle_event(&mut self, event: LifecycleEvent) {
        if let Some(wire_stats) = &mut self.wire_stats {
            wire_stats.mark_lifecycle_event(event);
        }
    }

    fn handle_fetch_complete(&mut self, result_code: c_int) {
        if result_code == CURLE_OK
            && self.defer_until_response_cookies_and_hsts_policy_are_stored(ResponseStorageContinuation::FetchComplete(
                result_code,
            ))
        {
            return;
        }

        if matches!(self.kind, RequestType::Fetch | RequestType::BackgroundRevalidation) {
            // SAFETY: The easy handle is null or the one that the request has, which is alive.
            unsafe {
                wire_log::log_network_activity(
                    self.url.as_str(),
                    &self.method,
                    self.easy,
                    result_code,
                    self.is_revalidation_request(),
                    self.kind,
                );
            }
            if let Some(wire_stats) = &self.wire_stats {
                wire_stats.log();
            }
        }

        if result_code == CURLE_OK {
            self.update_alternative_services();
        }

        // https://www.rfc-editor.org/rfc/rfc7838#section-2.4
        // Furthermore, if the connection to the alternative service fails or is unresponsive, the client MAY fall back
        // to using the origin or another alternative service.
        if self.should_retry_without_alternative_service(result_code) {
            if let (Some(alternative_service), Some(host)) =
                (self.alternative_service.take(), self.url.serialized_host())
            {
                self.server.alternative_services.borrow_mut().mark_broken(
                    self.client.is_private,
                    host,
                    port_or_default(&self.url),
                    &alternative_service,
                    HttpTime::now(),
                );
            }
            self.alternative_services_disabled = true;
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

        // Fetch requires unsupported content codings to be treated as identity:
        // https://fetch.spec.whatwg.org/#handle-content-codings
        //
        // libcurl instead reports CURLE_BAD_CONTENT_ENCODING whenever automatic content decoding encounters an unknown
        // coding. Retry safe requests with decoding disabled so that libcurl passes the response body through
        // unchanged. Restricting this to responses that actually contain an unsupported coding ensures malformed data
        // using a supported coding still produces a network error. Unsafe methods cannot be retried without
        // potentially repeating their side effects, so they continue to fail until content decoding moves out of
        // libcurl.
        // https://github.com/curl/curl/discussions/21293
        if result_code == CURLE_BAD_CONTENT_ENCODING
            && [b"GET".as_slice(), b"HEAD", b"OPTIONS"].contains(&self.method.as_slice())
            && !self.content_decoding_disabled
            && !self.sent_response_headers_to_client
            && self.bytes_transferred_to_client == 0
            && response_has_unsupported_content_encoding(&self.response_headers)
        {
            // The response itself arrived intact, so its cookies and HSTS policy take effect before it is fetched
            // again.
            if self.defer_until_response_cookies_and_hsts_policy_are_stored(ResponseStorageContinuation::FetchComplete(
                result_code,
            )) {
                return;
            }

            self.free_curl_structs();
            self.content_decoding_disabled = true;
            self.reset_for_retry();
            self.transition_to_state(State::RetrieveCookie);
            return;
        }

        if self.should_retry_after_fetching_aia_intermediate(result_code) {
            self.curl_result_code = Some(result_code);
            self.transition_to_state(State::Complete);
            return;
        }

        if self.is_revalidation_request() {
            let is_not_modified = result_code == CURLE_OK && self.acquire_status_code() == 304;

            // As with storing a response, a 304 that may rely on a certificate exception must not extend a stored one.
            let can_freshen = is_not_modified
                && !self.may_rely_on_certificate_exception()
                && self.cache_entry_reader.as_ref().is_some_and(|reader| {
                    can_freshen_stored_response(reader.response_headers(), &self.response_headers)
                });
            if can_freshen {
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
                        HttpTime::now() + current_time_offset_for_testing,
                    );
                }
                self.cache_entry_was_revalidated = true;

                self.transition_to_state(if self.kind == RequestType::Fetch {
                    State::ReadCache
                } else {
                    State::Complete
                });
                return;
            }

            if self.revalidation_failed().is_err() {
                return;
            }

            // The client did not request this unmatched 304. Retry without the cache's validators and replace the
            // entry.
            if is_not_modified && self.kind == RequestType::Fetch {
                self.free_curl_structs();
                self.request_headers.delete_all_matching(|header| {
                    header.name.eq_ignore_ascii_case(b"If-None-Match")
                        || header.name.eq_ignore_ascii_case(b"If-Modified-Since")
                });
                self.reset_for_retry();
                self.transition_to_state(State::Init);
                return;
            }

            // Only forward the response to the client if the network request actually produced one. If the request
            // failed at the transport level (e.g. connection refused), there's no response; fall through so the
            // request completes with a network error, exactly like a non-revalidation request whose connection
            // failed. Otherwise, the client would receive an empty response with HTTP status 0, and then wait forever
            // for a body that will never arrive.
            if result_code == CURLE_OK {
                self.transfer_headers_to_client_if_needed();
            }
        }

        // https://fetch.spec.whatwg.org/#concept-http-network-fetch
        // 11. If bytes is failure, then terminate fetchParams's controller.
        // NB: A decoding failure is a body error after the response headers arrived. Expose that response even if
        //     libcurl could not produce a single decoded byte, after storing its cookies and HSTS policy.
        if result_code == CURLE_BAD_CONTENT_ENCODING {
            if self.defer_until_response_cookies_and_hsts_policy_are_stored(ResponseStorageContinuation::FetchComplete(
                result_code,
            )) {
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
            .map_or(HttpDuration::ZERO, |seconds| {
                HttpDuration::from_seconds(i64::from(seconds))
            });

        self.server.alternative_services.borrow_mut().update(
            self.client.is_private,
            host,
            port_or_default(&self.url),
            &alt_svc,
            HttpTime::now(),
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
        if ![b"GET".as_slice(), b"HEAD", b"OPTIONS"].contains(&self.method.as_slice()) {
            let mut handshake_time: curl_off_t = 0;
            // SAFETY: The easy handle is alive, and the info is written as a curl_off_t.
            let result = unsafe { curl_easy_getinfo(self.easy, CURLINFO_APPCONNECT_TIME_T, &raw mut handshake_time) };
            if result != CURLE_OK || handshake_time != 0 {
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

        // NB: The client answers from a task of its own, so the request is waiting by the time that it does.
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

        // Frees the string lists of the previous attempt too: handle_fetch_state() builds a fresh header, resolve and
        // connect-to list every time, so keeping only the easy handle would strand them until the request is
        // destroyed.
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
        // SAFETY: The easy handle is alive, and the request keeps the collector for as long as it has the handle.
        let result = unsafe { tls::configure_certificate_verification(self.easy, &aia_collector) };
        if result != CURLE_OK {
            self.curl_result_code = Some(result);
            self.transition_to_state(State::Error);
            return false;
        }
        true
    }

    fn reset_for_retry(&mut self) {
        self.response_headers.clear();
        self.reason_phrase = None;
        self.status_code = None;
        self.response_storage_state = ResponseStorageState::NotStarted;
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

            let cache_entry_writer = disk_cache.create_entry(
                &cache_handle,
                &partition,
                &url,
                &self.method,
                &self.request_headers,
                self.request_start_time,
            );
            match cache_entry_writer {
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

    /// Refreshes the stored response that the request is answered with, behind the back of the client.
    fn start_revalidation_request(&self) {
        let Some(network_isolation_key) = self.network_isolation_key.clone() else {
            return;
        };
        self.client.start_revalidation_request(
            &self.server,
            FetchParameters {
                // NB: The client gives the request an ID of its own.
                request_id: 0,
                url: self.url.clone(),
                wire_url: self.wire_url.clone(),
                method: self.method.clone(),
                // Revalidation headers must not leak into the initiating request.
                request_headers: self.request_headers.clone(),
                request_body: self.request_body.clone(),
                cache_mode: CacheMode::Default,
                network_isolation_key: Some(network_isolation_key),
                include_credentials: self.include_credentials,
                same_site_context: self.same_site_context,
                transfer_lease: None,
                address_selection_hint: None,
                notify_on_cache_miss: false,
                originating_page_id: None,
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
                // NB: The timer is this very task, which is not to be stopped by what the request does next.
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
        self.cache_status = CacheStatus::ReadFromCache;

        let prefix = self
            .transfer_lease
            .is_some()
            .then(|| cache_entry_reader.read_body_prefix(MAXIMUM_RESPONSE_BODY_PREFIX_SIZE));
        let body_size = cache_entry_reader.body_size();

        self.transfer_headers_to_client_if_needed();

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

    /// Sends the body of the stored response through the pipe of the client, as far as the pipe takes it, and the rest
    /// once the client has read some of it.
    fn send_cache_entry_to_client(&mut self) {
        let (Some(cache_entry_reader), Some(pipe)) = (&mut self.cache_entry_reader, &self.client_request_pipe) else {
            return self.fail_with(Requests_NetworkError::CacheReadFailed);
        };

        match cache_entry_reader.send_without_blocking(socket::borrow(&pipe.writer)) {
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
                // NB: The task waits on a descriptor of its own for the socket, which it keeps open for as long as it
                //     waits.
                let Ok(writer) = socket::duplicate(&pipe.writer) else {
                    return self.fail_with(Requests_NetworkError::CacheReadFailed);
                };
                let this = self.this.clone();
                tokio::task::spawn_local(async move {
                    let Ok(writer) = WatchedSocket::new(writer, Interest::WRITABLE) else {
                        return;
                    };
                    if writer.ready(Interest::WRITABLE).await.is_err() {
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
        self.response_buffer.extend(content);

        self.curl_result_code = Some(CURLE_OK);

        if self.write_queued_bytes_without_blocking().is_err() {
            self.transition_to_state(State::Error);
        }
    }

    /// The host that the request connects to, which is that of its URL unless it uses an alternative service.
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

        self.proxy = self
            .server
            .proxy_configuration
            .borrow()
            .proxy_for(self.url.scheme(), self.url.serialized_host())
            .cloned();

        // The proxy configuration can change while a lookup is pending, so resolve again for a different proxy.
        if self.resolved_proxy.as_ref() != Some(&self.proxy) {
            let (this, server, proxy) = (self.this.clone(), self.server.clone(), self.proxy.clone());
            tokio::task::spawn_local(async move {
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
                HttpTime::now(),
            );
            if self.alternative_service.is_some() && !can_pin_host_in_curl_resolve_list(self.connect_host()) {
                self.alternative_service = None;
            }
        }

        // Use our resolver so alternatives receive the same DNSSEC validation as the origin.
        let host = self.connect_host().to_owned();
        let (this, resolver, options) = (self.this.clone(), self.resolver.clone(), self.server.lookup_options());
        self.mark_lifecycle_event(LifecycleEvent::DnsStarted);
        tokio::task::spawn_local(async move {
            let result = resolver.lookup(&host, options).await;
            let Some(this) = this.upgrade() else {
                return;
            };
            let mut request = this.borrow_mut();
            request.mark_lifecycle_event(LifecycleEvent::DnsCompleted);
            if request.state != State::DnsLookup {
                return;
            }
            match result {
                Ok(result) if result.has_addresses() => {
                    let addresses = result.addresses().iter().map(ToString::to_string).collect();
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

        let cookie_request_id = self.server.allocate_cookie_request_id();
        self.cookie_request_id = Some(cookie_request_id);
        self.mark_lifecycle_event(LifecycleEvent::CookieStarted);

        let is_sent = self
            .server
            .post_to_control(request_server_control_client::messages::RetrieveHttpCookie {
                client_id: self.client.id,
                request_id: self.request_id,
                request_type: self.kind,
                cookie_request_id,
                url: self.wire_url.clone(),
                partition_context: self.cookie_partition_context(),
                same_site_context: self.same_site_context,
            });
        if !is_sent {
            self.network_error = Some(Requests_NetworkError::RequestServerDied);
            self.transition_to_state(State::Error);
        }
    }

    /// Sets an option of the easy handle that takes a string, which libcurl copies.
    fn set_string_option(&self, option: c_int, string: &[u8]) {
        let Ok(string) = CString::new(string) else {
            ak::warnln!("Request: Failed to set curl option {option}: the string has a NUL byte");
            return;
        };
        // SAFETY: The easy handle is alive, and the option takes a string.
        unsafe { curl_easy_setopt(self.easy, option, string.as_ptr()) };
    }

    fn set_long_option(&self, option: c_int, value: c_long) {
        // SAFETY: The easy handle is alive, and the option takes a long.
        unsafe { curl_easy_setopt(self.easy, option, value) };
    }

    /// Appends a string to a list of them that the request makes for an option of its easy handle.
    fn append_to_string_list(list: *mut curl_slist, string: &str) -> *mut curl_slist {
        let Ok(string) = CString::new(string) else {
            return list;
        };
        // SAFETY: libcurl copies the string, and returns the list with it appended, or nothing if it has no memory.
        let appended_list = unsafe { curl_slist_append(list, string.as_ptr()) };
        if appended_list.is_null() { list } else { appended_list }
    }

    /// Gives the easy handle a list of strings for an option, and keeps the list alive for it.
    fn set_string_list_option(&mut self, option: c_int, list: *mut curl_slist) {
        if list.is_null() {
            return;
        }
        // SAFETY: The easy handle is alive, and the option takes a list, which the request keeps alive.
        unsafe { curl_easy_setopt(self.easy, option, list) };
        self.string_lists.push(list);
    }

    /// Pins the request's host, if it was resolved, and its proxy's host, if that's given by name, so that curl
    /// resolves neither itself.
    fn set_curl_resolve_list(&mut self, host_entry: Option<String>) {
        let mut resolve_list: *mut curl_slist = std::ptr::null_mut();
        if let Some(host_entry) = host_entry {
            resolve_list = Self::append_to_string_list(resolve_list, &host_entry);
        }
        if let Some(proxy_entry) = self.server.curl_resolve_entry_for_proxy(self.proxy.as_ref()) {
            resolve_list = Self::append_to_string_list(resolve_list, &proxy_entry);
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
        self.server
            .register_transfer(self.easy, Transfer::Request(self.this.clone()));
        self.mark_lifecycle_event(LifecycleEvent::CurlAdded);
        self.multi.add(self.easy);
        self.easy_is_in_multi = true;
    }

    fn handle_connect_state(&mut self) {
        // SAFETY: libcurl was initialized before the service started.
        self.easy = unsafe { curl_easy_init() };
        if self.easy.is_null() {
            ak::warnln!("Request::handle_connect_state: Failed to initialize curl easy handle");
            self.transition_to_state(State::Error);
            return;
        }

        self.set_long_option(CURLOPT_NOSIGNAL, 1);

        if !self.configure_certificate_verification() {
            return;
        }

        self.set_string_option(CURLOPT_URL, url_without_credentials(&self.url).as_bytes());
        self.set_long_option(CURLOPT_DISALLOW_USERNAME_IN_URL, 1);
        self.set_long_option(CURLOPT_PORT, c_long::from(port_or_default(&self.url)));
        self.set_string_option(CURLOPT_PROTOCOLS_STR, b"http,https");
        self.set_string_option(CURLOPT_REDIR_PROTOCOLS_STR, b"http,https");
        self.set_long_option(CURLOPT_CONNECTTIMEOUT, CONNECT_TIMEOUT_IN_SECONDS);
        self.set_long_option(CURLOPT_CONNECT_ONLY, 1);
        self.set_string_option(CURLOPT_PROXY, &self.proxy_url());

        // Pre-populate the multi's hostcache so libcurl skips its threaded resolver entirely.
        let url_host = self.url.serialized_host().unwrap_or_default().to_owned();
        self.set_curl_resolve_list(self.resolve_list_entry(&url_host, port_or_default(&self.url)));

        self.add_easy_handle_to_multi();
    }

    fn handle_fetch_state(&mut self) {
        if REQUESTSERVER_DEBUG {
            ak::dbgln!("RequestServer: DNS lookup successful");
        }

        // SAFETY: libcurl was initialized before the service started.
        self.easy = unsafe { curl_easy_init() };
        if self.easy.is_null() {
            ak::warnln!("Request::handle_fetch_state: Failed to initialize curl easy handle");
            self.transition_to_state(State::Error);
            return;
        }

        let is_revalidation_request = self.is_revalidation_request();
        if !is_revalidation_request
            && !self.informed_client_request_started
            && self.inform_client_request_started().is_err()
        {
            return;
        }

        let this_pointer = self.this.as_ptr().cast_mut().cast::<c_void>();

        self.set_long_option(CURLOPT_NOSIGNAL, 1);

        if let Some(certificate_path) = &self.server.options.certificate_path {
            // SAFETY: The easy handle is alive, and the option takes a string, which libcurl copies.
            unsafe { curl_easy_setopt(self.easy, CURLOPT_CAINFO, certificate_path.as_ptr()) };
        }

        // Without explicitly using the OS Native CA cert store on Windows, https requests timeout with
        // CURLE_PEER_FAILED_VERIFICATION
        #[cfg(windows)]
        self.set_long_option(CURLOPT_SSL_OPTIONS, CURLSSLOPT_NATIVE_CA);

        if !self.configure_certificate_verification() {
            return;
        }

        if self.content_decoding_disabled {
            self.set_string_option(CURLOPT_ACCEPT_ENCODING, b"identity");
            self.set_long_option(CURLOPT_HTTP_CONTENT_DECODING, 0);
        } else {
            // Empty string lets curl define the accepted encodings.
            self.set_string_option(CURLOPT_ACCEPT_ENCODING, b"");
        }

        self.set_string_option(CURLOPT_URL, url_without_credentials(&self.url).as_bytes());
        self.set_long_option(CURLOPT_DISALLOW_USERNAME_IN_URL, 1);
        self.set_long_option(CURLOPT_PORT, c_long::from(port_or_default(&self.url)));
        self.set_string_option(CURLOPT_PROTOCOLS_STR, b"http,https");
        self.set_string_option(CURLOPT_REDIR_PROTOCOLS_STR, b"http,https");
        self.set_long_option(CURLOPT_CONNECTTIMEOUT, CONNECT_TIMEOUT_IN_SECONDS);

        // A burst of requests to a new origin would otherwise each open a connection, even if they could all multiplex
        // over one. The TLS handshake tells curl if a connection can multiplex. A plain HTTP connection only tells curl
        // through the response, and that response may be waiting for this very request. An unpatched curl leaves the
        // requests waiting in the same way over TLS, so builds with a system curl go without this.
        if self.server.options.curl_wakes_all_pending_transfers && self.url.scheme() == "https" {
            self.set_long_option(CURLOPT_PIPEWAIT, 1);
        }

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
        if CURL_DEBUG {
            self.set_long_option(CURLOPT_VERBOSE, 1);
        }

        // Persist revalidation validators so Vary can match them.
        if is_revalidation_request && let Some(cache_entry_reader) = &self.cache_entry_reader {
            let revalidation_attributes = RevalidationAttributes::create(cache_entry_reader.response_headers());
            if let Some(etag) = revalidation_attributes.etag {
                self.request_headers.set(Header::new(b"If-None-Match", etag));
            }
            if let Some(last_modified) = revalidation_attributes.last_modified {
                self.request_headers
                    .set(Header::new(b"If-Modified-Since", last_modified));
            }
        }

        let mut curl_headers: *mut curl_slist = std::ptr::null_mut();
        let mut append_header = |header: Vec<u8>| {
            let Ok(header) = CString::new(header) else {
                return;
            };
            // SAFETY: libcurl copies the string, and returns the list with it appended.
            let list = unsafe { curl_slist_append(curl_headers, header.as_ptr()) };
            if !list.is_null() {
                curl_headers = list;
            }
        };

        // Any method can carry a body (WebDAV's PROPFIND and REPORT, e.g.), and the request's headers already announce
        // its length, so hand curl the body whatever the method.
        let has_body_method = [b"POST".as_slice(), b"PUT", b"PATCH", b"DELETE"].contains(&self.method.as_slice());
        if has_body_method || (!self.request_body.is_empty() && self.method != b"HEAD") {
            // SAFETY: The easy handle is alive. The options take a curl_off_t and a pointer to that many bytes, which
            //         the request keeps alive for as long as the handle.
            unsafe {
                curl_easy_setopt(
                    self.easy,
                    CURLOPT_POSTFIELDSIZE_LARGE,
                    self.request_body.len() as curl_off_t,
                );
                curl_easy_setopt(self.easy, CURLOPT_POSTFIELDS, self.request_body.as_ptr());
            }

            // CURLOPT_POSTFIELDS automatically sets the Content-Type header. Tell curl to remove it by setting a blank
            // value if the headers passed in don't contain a content type.
            if !self.request_headers.contains(b"Content-Type") {
                append_header(b"Content-Type:".to_vec());
            }
        } else if self.method == b"HEAD" {
            self.set_long_option(CURLOPT_NOBODY, 1);
        }

        // INTEROP: Ask HTTP/1.x servers to keep the connection alive. curl leaves this header out of HTTP/2 and HTTP/3
        //          requests, which have no Connection header.
        if !self.request_headers.contains(b"Connection") {
            append_header(b"Connection: keep-alive".to_vec());
        }

        // NB: Send each header name once, with the combined value of all headers of that name.
        for name in self.request_headers.unique_names() {
            let value = self.request_headers.get(&name).unwrap_or_default();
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
            append_header(header);
        }

        if !curl_headers.is_null() {
            // SAFETY: The easy handle is alive, and the option takes a list, which the request keeps alive.
            unsafe { curl_easy_setopt(self.easy, CURLOPT_HTTPHEADER, curl_headers) };
            self.string_lists.push(curl_headers);
        }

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
            // NB: Left to itself, libcurl has a request share any connection to the host that takes more than one
            //     request, and so a connection to an alternative service that speaks HTTP/3. A request that is tried
            //     again because such a connection failed would fail with the next one.
            self.set_long_option(CURLOPT_HTTP_VERSION, CURL_HTTP_VERSION_2TLS);
        }

        // Exclude proxy CONNECT responses from origin headers.
        self.set_long_option(CURLOPT_SUPPRESS_CONNECT_HEADERS, 1);

        // SAFETY: The easy handle is alive. The options take a callback and a pointer for it, which is the request
        //         that owns the handle.
        unsafe {
            curl_easy_setopt(
                self.easy,
                CURLOPT_HEADERFUNCTION,
                on_header_received as curl_write_callback,
            );
            curl_easy_setopt(self.easy, CURLOPT_HEADERDATA, this_pointer);
            curl_easy_setopt(
                self.easy,
                CURLOPT_WRITEFUNCTION,
                on_data_received as curl_write_callback,
            );
            curl_easy_setopt(self.easy, CURLOPT_WRITEDATA, this_pointer);
        }

        // Progress callbacks report how much of a request body curl has sent.
        if REQUESTSERVER_WIRE_DEBUG || (self.kind == RequestType::Fetch && !self.request_body.is_empty()) {
            self.set_long_option(CURLOPT_NOPROGRESS, 0);
            // SAFETY: As above.
            unsafe {
                curl_easy_setopt(
                    self.easy,
                    CURLOPT_XFERINFOFUNCTION,
                    on_transfer_progress as curl_xferinfo_callback,
                );
                curl_easy_setopt(self.easy, CURLOPT_XFERINFODATA, this_pointer);
            }
        }

        self.set_string_option(CURLOPT_PROXY, &self.proxy_url());

        let (connect_host, connect_port) = (self.connect_host().to_owned(), self.connect_port());
        self.set_curl_resolve_list(self.resolve_list_entry(&connect_host, connect_port));

        let url_host = self.url.serialized_host().unwrap_or_default().to_owned();
        let url_port = port_or_default(&self.url);

        // libcurl authenticates the alternative as the origin.
        if self.alternative_service.is_some() && (connect_host != url_host || connect_port != url_port) {
            let host = if connect_host.contains(':') {
                format!("[{connect_host}]")
            } else {
                connect_host
            };
            let connect_to = format!("{url_host}:{url_port}:{host}:{connect_port}");
            let connect_to_list = Self::append_to_string_list(std::ptr::null_mut(), &connect_to);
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
            let connect_to_list = Self::append_to_string_list(std::ptr::null_mut(), &connect_to);
            self.set_string_list_option(CURLOPT_CONNECT_TO, connect_to_list);
        }

        self.add_easy_handle_to_multi();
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
                let mut network_error = curl_code_to_network_error(curl_result_code);

                if network_error == Requests_NetworkError::SSLVerificationFailed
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
                self.network_error = Some(network_error);

                if network_error == Requests_NetworkError::Unknown {
                    // SAFETY: libcurl returns a string that lives as long as the process for any result.
                    let message = unsafe { std::ffi::CStr::from_ptr(curl_easy_strerror(curl_result_code)) };
                    ak::warnln!(
                        "Request::handle_complete_state: Unable to map error ({curl_result_code}): {message:?}"
                    );
                }

                self.transition_to_state(State::Error);
                return;
            }

            let timing_info = self.acquire_timing_info();
            self.timing_info = Some(timing_info);
            self.transfer_headers_to_client_if_needed();
            self.response_body_state = ResponseBodyState::Ended;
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

    fn handle_error_state(&mut self) {
        // A transfer lease can keep this request alive long after it has failed.
        self.close_disk_cache_entry(DiskCacheEntryOutcome::Incomplete);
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
        for (_, read_id) in std::mem::take(&mut self.response_body_prefix_reads) {
            self.server
                .post_to_control(request_server_control_client::messages::ResponseBodyPrefixRead {
                    read_id,
                    prefix: None,
                });
        }
    }

    /// Reads the start of the response body for the UI process. It gets nothing if the request fails first, or holds
    /// no transfer lease.
    pub fn read_response_body_prefix(&mut self, byte_count: usize, read_id: u64) {
        if self.transfer_lease.is_none() {
            self.server
                .post_to_control(request_server_control_client::messages::ResponseBodyPrefixRead {
                    read_id,
                    prefix: None,
                });
            return;
        }
        self.response_body_prefix_reads
            .push((byte_count.min(MAXIMUM_RESPONSE_BODY_PREFIX_SIZE), read_id));
        self.finish_response_body_prefix_reads();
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
        let (state, prefix, server) = (self.response_body_state, &self.response_body_prefix, &self.server);
        self.response_body_prefix_reads.retain(|&(byte_count, read_id)| {
            let has_bytes_to_read = prefix.len() >= byte_count;
            if !has_bytes_to_read && state == ResponseBodyState::Arriving {
                return true;
            }
            let prefix = (has_bytes_to_read || state != ResponseBodyState::Failed)
                .then(|| prefix[..byte_count.min(prefix.len())].to_vec());
            server.post_to_control(request_server_control_client::messages::ResponseBodyPrefixRead { read_id, prefix });
            false
        });
    }

    fn detach_curl_handle_from_multi(&mut self) {
        if self.easy.is_null() || !self.easy_is_in_multi {
            return;
        }
        self.multi.remove(self.easy);
        self.easy_is_in_multi = false;
    }

    fn free_curl_structs(&mut self) {
        self.detach_curl_handle_from_multi();

        if !self.easy.is_null() {
            self.sample_network_usage();
            self.sampled_download_bytes = 0;
            self.sampled_upload_bytes = 0;

            self.server.unregister_transfer(self.easy);
            // SAFETY: The handle is alive and in no multi handle, and nothing uses it after this.
            unsafe { curl_easy_cleanup(self.easy) };
            self.easy = std::ptr::null_mut();
        }

        for list in self.string_lists.drain(..) {
            // SAFETY: The request made the list, and the handle that used it is gone.
            unsafe { curl_slist_free_all(list) };
        }
    }

    /// Hands the request to another client, which knows it by another ID from then on.
    pub fn transfer_to_client(
        &mut self,
        client: &Rc<Client>,
        request_id: u64,
        transfer_lease: Option<TransferLeaseKey>,
    ) -> Result<(), &'static str> {
        if self.kind == RequestType::BackgroundRevalidation {
            return Err("Cannot transfer background revalidation requests");
        }

        let was_complete = self.is_complete();
        let previous_client = self.client.clone();
        let previous_request_id = self.request_id;

        // NB: Whatever could fail is done before the request changes hands.
        let body_reader = match &self.client_request_pipe {
            Some(pipe) => Some(socket::duplicate(&pipe.reader).map_err(|_| "Failed to duplicate the request pipe")?),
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
                fd: socket::into_file(body_reader),
            });
        }

        if self.sent_response_headers_to_client {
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

        // NB: A pending cookie lookup names the previous client and request IDs, so its response will be ignored after
        //     the transfer. Start a new lookup for the request's new owner instead of leaving it stuck in
        //     RetrieveCookie.
        if self.state == State::RetrieveCookie {
            self.handle_retrieve_cookie_state();
        }

        // NB: Likewise, a pending storage of the response's cookies and HSTS policy names the previous client and
        //     request IDs, so its acknowledgement would never reach the request, which stays paused until it does. Ask
        //     the UI process again on behalf of the new owner. Storing the same cookies twice changes nothing.
        if self.response_storage_state == ResponseStorageState::Pending && self.server.has_control_connection() {
            self.request_response_storage();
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

        let pipe = RequestPipe::create().and_then(|pipe| Ok((socket::duplicate(&pipe.reader)?, pipe)));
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
            fd: socket::into_file(reader),
        });

        self.informed_client_request_started = true;
        Ok(())
    }

    fn transfer_headers_to_client_if_needed(&mut self) {
        if std::mem::replace(&mut self.sent_response_headers_to_client, true) {
            return;
        }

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
                self.response_headers.set(Header::new(TEST_CACHE_STATUS_HEADER, status));
            }
        }

        self.send_headers_to_client();
    }

    /// Tells the client how much of the request body has been sent.
    fn did_send_request_body_bytes(&mut self, bytes_sent: u64) {
        if self.kind != RequestType::Fetch {
            return;
        }

        let request_body_size = self.request_body.len() as u64;
        let bytes_sent = bytes_sent.min(request_body_size);
        if bytes_sent <= self.reported_request_body_bytes {
            return;
        }

        // Curl calls back far more often than a client could use, so report at most every 50ms, which is how often
        // XHR fires its upload progress events, and always report the whole body once it's sent.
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
        // A response means the request body has been sent, including one that a cache or a substitution answered, and
        // which never went out at all.
        self.did_send_request_body_bytes(self.request_body.len() as u64);

        self.client.post(request_client::messages::HeadersBecameAvailable {
            request_id: self.request_id,
            url: self.wire_url.clone(),
            response_headers: self
                .response_headers
                .headers()
                .iter()
                .map(|header| HTTP_Header {
                    name: ByteString(header.name.clone()),
                    value: ByteString(header.value.clone()),
                })
                .collect(),
            status_code: self.status_code,
            reason_phrase: self.reason_phrase.clone().map(Utf8String::from),
            cache_state: match (self.cache_status, self.cache_entry_was_revalidated) {
                (CacheStatus::ReadFromCache, true) => Requests_CacheState::Validated,
                (CacheStatus::ReadFromCache, false) => Requests_CacheState::Local,
                _ => Requests_CacheState::NotCached,
            },
            http_version: ByteString(self.http_version.clone()),
        });
    }

    /// Writes as much of the response as the client has room for, and the rest once the client has read some of it.
    fn write_queued_bytes_without_blocking(&mut self) -> std::io::Result<()> {
        let Some(pipe) = &self.client_request_pipe else {
            return Ok(());
        };

        if let Some(wire_stats) = &mut self.wire_stats {
            wire_stats.pipe_takes_bytes(&self.method, self.url.as_str());
        }

        while !self.response_buffer.is_empty() {
            let (bytes, _) = self.response_buffer.as_slices();
            let byte_count = bytes.len();

            let written = match pipe.write(bytes) {
                Ok(written) => written,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => 0,
                Err(error) => return Err(error),
            };

            self.response_buffer.drain(..written);
            self.bytes_transferred_to_client += written as u64;

            // NB: A pipe that took only some of the bytes has no room for the rest of them.
            if written < byte_count {
                if let Some(wire_stats) = &mut self.wire_stats {
                    wire_stats.pipe_is_full(&self.method, self.url.as_str(), self.response_buffer.len());
                }
                self.wait_for_client_to_read();
                return Ok(());
            }
        }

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
        // NB: The task waits on a descriptor of its own for the socket, which it keeps open for as long as it waits.
        let Some(writer) = self
            .client_request_pipe
            .as_ref()
            .and_then(|pipe| socket::duplicate(&pipe.writer).ok())
        else {
            return;
        };

        let this = self.this.clone();
        tokio::task::spawn_local(async move {
            let Ok(writer) = WatchedSocket::new(writer, Interest::WRITABLE) else {
                return;
            };
            if writer.ready(Interest::WRITABLE).await.is_err() {
                return;
            }
            drop(writer);

            let Some(this) = this.upgrade() else {
                return;
            };
            let mut request = this.borrow_mut();
            request.is_waiting_for_client_to_read = false;
            // NB: A failure to write here means that the client has gone away, and the request goes with it.
            if let Err(error) = request.write_queued_bytes_without_blocking()
                && REQUESTSERVER_DEBUG
            {
                ak::dbgln!(
                    "Warning: Failed to write buffered request data (it's likely the client disappeared): {error}"
                );
            }
        });
    }

    fn acquire_status_code(&self) -> u32 {
        if self.easy.is_null() {
            return 0;
        }
        let mut http_status_code: c_long = 0;
        // SAFETY: The easy handle is alive, and the info is written as a long.
        unsafe { curl_easy_getinfo(self.easy, CURLINFO_RESPONSE_CODE, &raw mut http_status_code) };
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
        if self.easy.is_null() {
            return Requests_RequestTimingInfo::default();
        }

        let get_timing_info = |info| {
            let mut time_value: curl_off_t = 0;
            // SAFETY: The easy handle is alive, and the info is written as a curl_off_t.
            unsafe { curl_easy_getinfo(self.easy, info, &raw mut time_value) };
            time_value
        };

        // Every value is measured from the start of this transfer, so they are offsets along one timeline rather than
        // durations to add up.
        let queue_end_time = get_timing_info(CURLINFO_QUEUE_TIME_T);
        let domain_lookup_end_time = get_timing_info(CURLINFO_NAMELOOKUP_TIME_T);
        let connect_end_time = get_timing_info(CURLINFO_CONNECT_TIME_T);
        let secure_connect_end_time = get_timing_info(CURLINFO_APPCONNECT_TIME_T);
        let request_start_time = get_timing_info(CURLINFO_PRETRANSFER_TIME_T);
        let response_start_time = get_timing_info(CURLINFO_STARTTRANSFER_TIME_T);
        let response_end_time = get_timing_info(CURLINFO_TOTAL_TIME_T);
        let encoded_body_size = get_timing_info(CURLINFO_SIZE_DOWNLOAD_T);

        let mut http_version: c_long = 0;
        // SAFETY: The easy handle is alive, and the info is written as a long.
        unsafe { curl_easy_getinfo(self.easy, CURLINFO_HTTP_VERSION, &raw mut http_version) };

        let http_version_alpn_identifier = match http_version {
            CURL_HTTP_VERSION_1_0 => Requests_ALPNHttpVersion::Http1_0,
            CURL_HTTP_VERSION_1_1 => Requests_ALPNHttpVersion::Http1_1,
            CURL_HTTP_VERSION_2_0 => Requests_ALPNHttpVersion::Http2_TLS,
            CURL_HTTP_VERSION_3 => Requests_ALPNHttpVersion::Http3,
            _ => Requests_ALPNHttpVersion::None,
        };

        // APPCONNECT is 0 without a TLS handshake, in which case the connection is established once TCP connects.
        let used_tls = secure_connect_end_time != 0;

        Requests_RequestTimingInfo {
            domain_lookup_start_microseconds: queue_end_time,
            domain_lookup_end_microseconds: domain_lookup_end_time,
            connect_start_microseconds: domain_lookup_end_time,
            connect_end_microseconds: if used_tls {
                secure_connect_end_time
            } else {
                connect_end_time
            },
            secure_connect_start_microseconds: if used_tls { connect_end_time } else { 0 },
            request_start_microseconds: request_start_time,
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

        self.free_curl_structs();
        if let Some(timer) = self.wait_for_cache_timer.take() {
            timer.abort();
        }

        // NB: Nobody answers the reads of the body prefix of a request that is gone but the request itself.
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
