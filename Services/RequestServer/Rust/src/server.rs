/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The service itself: the connection to the UI process that controls it, the connections to the processes that make
//! requests through it, and the requests.

use core::ffi::{c_char, c_int, c_long, c_void};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::ffi::CString;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::rc::Rc;
use std::sync::Arc;

use libhttp_rust::header::Header;
use libhttp_rust::header_list::{HeaderList, HeaderListView};
use libhttp_rust::http::normalize_header_value;
use libipc_rust::transport::Transport;
use libipc_rust::wire::{ByteString, DecodeError, EndpointMessage, File, Utf8String};
use libipc_rust::{Attachment, MAX_MESSAGE_ATTACHMENT_COUNT};
use liburl_rust::{BasicParseOptions, Url};
use tokio::io::Interest;
use tokio::io::unix::AsyncFd;
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};
use tokio::sync::{Notify, oneshot};

use crate::curl::Multi;
use crate::curl_sys::*;
use crate::ipc_types::{
    HTTP_Header, IPC_TransportHandle, RequestServer_SiteBinding, Requests_ALPNHttpVersion, Requests_CacheState,
    Requests_NetworkError, Requests_RequestTimingInfo, URL_URL, request_client, request_server, request_server_control,
    request_server_control_client,
};

const CONNECT_TIMEOUT_IN_SECONDS: c_long = 90;
const MAXIMUM_CONNECTIONS_PER_HOST: c_long = 6;
const MAXIMUM_RESPONSE_HEADER_COUNT: usize = 1000;

/// How much of the start of a response body is kept for the UI process to read while the request has a transfer lease.
const MAXIMUM_RESPONSE_BODY_PREFIX_SIZE: usize = 1445;

/// How much of a response body may wait for its client to read it before the transfer is paused.
const BODY_BUFFER_HIGH_WATER_MARK: usize = 1024 * 1024;
const BODY_BUFFER_LOW_WATER_MARK: usize = 256 * 1024;

/// The size of the socket buffers that a response body goes to its client through.
const BODY_SOCKET_BUFFER_SIZE: c_int = 512 * 1024;

pub struct Options {
    /// A file of certificates to trust in place of the system's.
    pub certificate_path: Option<CString>,
    /// Whether names under the "test" top-level domain are this machine.
    pub is_test_mode: bool,
}

enum Event {
    Control(Box<request_server_control::Message>),
    ControlClosed,
    Client(i32, Box<request_server::Message>),
    ClientClosed(i32),
}

fn post(transport: &Transport, message: impl EndpointMessage) {
    match message.encode_message() {
        Ok((bytes, attachments)) => {
            // NB: A peer that is gone is found out about where its messages are read.
            let _ = transport.post_message(bytes, attachments);
        }
        Err(error) => ak::warnln!("RequestServer: Could not encode a message: {error:?}"),
    }
}

/// Reads the messages of a transport on a thread of its own, and hands them to the thread of the service.
fn read_messages<Message: Send + 'static>(
    transport: Arc<Transport>,
    events: UnboundedSender<Event>,
    decode: fn(&[u8], Vec<Attachment>) -> Result<Message, DecodeError>,
    received: impl Fn(Message) -> Event + Send + 'static,
    closed: impl FnOnce() -> Event + Send + 'static,
) {
    std::thread::spawn(move || {
        while let Some(message) = transport.receive() {
            let (bytes, attachments) = message.into_parts();

            match decode(bytes.as_ref(), attachments) {
                Ok(message) => {
                    if events.send(received(message)).is_err() {
                        return;
                    }
                }
                Err(error) => {
                    ak::warnln!("RequestServer: Closing a connection that sent a malformed message: {error:?}");
                    transport.close();
                    break;
                }
            }
        }
        let _ = events.send(closed());
    });
}

struct Client {
    id: i32,
    transport: Arc<Transport>,
    site_binding: RequestServer_SiteBinding,
    /// The requests of the client that are not finished or that have a transfer lease, each with its transfer once that
    /// has started.
    requests: RefCell<HashMap<u64, Option<Rc<RefCell<Transfer>>>>>,
}

/// The client and request ID that a request with a transfer lease started with, which name the lease from then on.
type TransferLeaseKey = (i32, u64);

/// A request that stays around once it has finished, for another client to adopt.
struct TransferLease {
    /// The client that has the request now, and what it calls the request.
    owner: Rc<Client>,
    request_id: u64,
    /// The client that the UI process lets adopt the request, if it has named one.
    adopter_client_id: Option<i32>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BodyState {
    Arriving,
    Complete,
    Failed,
}

/// What the client of a request was told as the request finished.
struct Completion {
    total_size: u64,
    timing_info: Requests_RequestTimingInfo,
    network_error: Option<Requests_NetworkError>,
}

/// A request that libcurl is making, and the response on its way to the client.
struct Transfer {
    easy: *mut CURL,
    string_lists: Vec<*mut curl_slist>,
    /// The request body, which libcurl reads from here.
    _request_body: Vec<u8>,

    control: Arc<Transport>,
    client: Rc<Client>,
    request_id: u64,
    url: URL_URL,
    transfer_lease: Option<TransferLeaseKey>,

    response_headers: HeaderList,
    http_version: Vec<u8>,
    reason_phrase: Option<String>,
    status_code: Option<u32>,
    has_sent_headers: bool,

    /// The socket pair that the response body goes through. The client reads from a duplicate of the reader, and so
    /// does a client that adopts the request.
    body_reader: OwnedFd,
    body_writer: OwnedFd,
    /// The part of the response body that the client has not made room for yet.
    unsent_body: VecDeque<u8>,
    body_bytes_sent: u64,
    is_paused: bool,
    /// Tells the task that writes the body that there is more to write, or that the transfer has ended.
    body_changed: Rc<Notify>,

    body_state: BodyState,
    /// The start of the response body, which is only kept while the request has a transfer lease.
    body_prefix: Vec<u8>,
    /// The reads of the body prefix that wait for more of it to arrive: how many bytes each wants, and its ID.
    body_prefix_reads: Vec<(usize, u64)>,

    outcome: Option<Outcome>,
    completion: Option<Completion>,
}

enum Outcome {
    Finished(Requests_RequestTimingInfo),
    Failed(Requests_NetworkError),
    /// The client stopped the request, or went away.
    Stopped,
}

impl Transfer {
    fn send_headers_if_needed(&mut self) {
        if self.has_sent_headers {
            return;
        }
        self.has_sent_headers = true;

        let mut status_code: c_long = 0;
        // SAFETY: The easy handle is alive, and the info is written as a long.
        unsafe { curl_easy_getinfo(self.easy, CURLINFO_RESPONSE_CODE, &raw mut status_code) };
        self.status_code = u32::try_from(status_code).ok().filter(|&status_code| status_code != 0);

        self.send_headers();
    }

    fn send_headers(&self) {
        post(
            &self.client.transport,
            request_client::messages::HeadersBecameAvailable {
                request_id: self.request_id,
                url: self.url.clone(),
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
                cache_state: Requests_CacheState::NotCached,
                http_version: ByteString(self.http_version.clone()),
            },
        );
    }

    fn send_completion(&self, completion: &Completion) {
        post(
            &self.client.transport,
            request_client::messages::RequestFinished {
                request_id: self.request_id,
                total_size: completion.total_size,
                timing_info: completion.timing_info,
                network_error: completion.network_error,
            },
        );
    }

    fn keep_body_prefix(&mut self, bytes: &[u8]) {
        if self.transfer_lease.is_none() || self.body_prefix.len() >= MAXIMUM_RESPONSE_BODY_PREFIX_SIZE {
            return;
        }
        let byte_count = bytes
            .len()
            .min(MAXIMUM_RESPONSE_BODY_PREFIX_SIZE - self.body_prefix.len());
        self.body_prefix.extend_from_slice(&bytes[..byte_count]);
        self.finish_body_prefix_reads();
    }

    /// Answers the reads of the body prefix that have what they want, or that will not get more than there is.
    fn finish_body_prefix_reads(&mut self) {
        let (body_state, body_prefix, control) = (self.body_state, &self.body_prefix, &self.control);
        self.body_prefix_reads.retain(|&(byte_count, read_id)| {
            let has_bytes_to_read = body_prefix.len() >= byte_count;
            if !has_bytes_to_read && body_state == BodyState::Arriving {
                return true;
            }
            let prefix = (has_bytes_to_read || body_state != BodyState::Failed)
                .then(|| body_prefix[..byte_count.min(body_prefix.len())].to_vec());
            post(
                control,
                request_server_control_client::messages::ResponseBodyPrefixRead { read_id, prefix },
            );
            false
        });
    }

    fn set_body_state(&mut self, body_state: BodyState) {
        self.body_state = body_state;
        self.finish_body_prefix_reads();
    }

    fn release_transfer_lease(&mut self) {
        self.transfer_lease = None;
        self.body_prefix.clear();
        for (_, read_id) in std::mem::take(&mut self.body_prefix_reads) {
            post(
                &self.control,
                request_server_control_client::messages::ResponseBodyPrefixRead { read_id, prefix: None },
            );
        }
    }

    /// Writes as much of the unsent body as the client has room for. Returns false if the client stopped reading.
    fn write_body(&mut self) -> bool {
        while !self.unsent_body.is_empty() {
            let (bytes, _) = self.unsent_body.as_slices();
            // SAFETY: This sends the bytes of the slice to a socket that the transfer owns.
            let sent = unsafe {
                libc::send(
                    self.body_writer.as_raw_fd(),
                    bytes.as_ptr().cast(),
                    bytes.len(),
                    libc::MSG_NOSIGNAL,
                )
            };
            match usize::try_from(sent) {
                Ok(sent) => {
                    self.unsent_body.drain(..sent);
                    self.body_bytes_sent += sent as u64;
                }
                Err(_) => {
                    let error = std::io::Error::last_os_error();
                    return matches!(
                        error.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted
                    );
                }
            }
        }
        true
    }

    fn timing_info(&self) -> Requests_RequestTimingInfo {
        let time = |info| {
            let mut value: curl_off_t = 0;
            // SAFETY: The easy handle is alive, and the info is written as a curl_off_t.
            unsafe { curl_easy_getinfo(self.easy, info, &raw mut value) };
            value
        };

        // Every value is measured from the start of this transfer, so they are offsets along one timeline rather than
        // durations to add up.
        let queue_end_time = time(CURLINFO_QUEUE_TIME_T);
        let domain_lookup_end_time = time(CURLINFO_NAMELOOKUP_TIME_T);
        let connect_end_time = time(CURLINFO_CONNECT_TIME_T);
        let secure_connect_end_time = time(CURLINFO_APPCONNECT_TIME_T);

        let mut http_version: c_long = 0;
        // SAFETY: The easy handle is alive, and the info is written as a long.
        unsafe { curl_easy_getinfo(self.easy, CURLINFO_HTTP_VERSION, &raw mut http_version) };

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
            request_start_microseconds: time(CURLINFO_PRETRANSFER_TIME_T),
            response_start_microseconds: time(CURLINFO_STARTTRANSFER_TIME_T),
            response_end_microseconds: time(CURLINFO_TOTAL_TIME_T),
            encoded_body_size: time(CURLINFO_SIZE_DOWNLOAD_T),
            http_version_alpn_identifier: match http_version {
                CURL_HTTP_VERSION_1_0 => Requests_ALPNHttpVersion::Http1_0,
                CURL_HTTP_VERSION_1_1 => Requests_ALPNHttpVersion::Http1_1,
                CURL_HTTP_VERSION_2_0 => Requests_ALPNHttpVersion::Http2_TLS,
                CURL_HTTP_VERSION_3 => Requests_ALPNHttpVersion::Http3,
                _ => Requests_ALPNHttpVersion::None,
            },
        }
    }

    /// Frees what libcurl holds for the transfer, which must no longer be in a multi handle.
    fn release_libcurl_resources(&mut self) {
        if self.easy.is_null() {
            return;
        }
        // SAFETY: The handle and the lists are alive, and nothing uses them after this.
        unsafe {
            curl_easy_cleanup(self.easy);
            for list in self.string_lists.drain(..) {
                curl_slist_free_all(list);
            }
        }
        self.easy = std::ptr::null_mut();
    }
}

impl Drop for Transfer {
    fn drop(&mut self) {
        self.release_libcurl_resources();
    }
}

fn network_error_for_curl_result(result: c_int) -> Requests_NetworkError {
    match result {
        CURLE_COULDNT_RESOLVE_PROXY => Requests_NetworkError::UnableToResolveProxy,
        CURLE_COULDNT_RESOLVE_HOST => Requests_NetworkError::UnableToResolveHost,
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

unsafe extern "C" fn on_header_received(
    buffer: *mut c_char,
    size: usize,
    count: usize,
    user_data: *mut c_void,
) -> usize {
    let total_size = size * count;
    // SAFETY: libcurl passes the transfer that the easy handle was given, which is alive while the handle is, and
    //         `total_size` bytes of a header line.
    let (transfer, header_line) = unsafe {
        (
            &*user_data.cast::<RefCell<Transfer>>(),
            ak::slice_from_raw_parts(buffer.cast::<u8>().cast_const(), total_size),
        )
    };
    let mut transfer = transfer.borrow_mut();

    // libcurl reports interim responses too; retain only the final header block.
    if header_line.starts_with(b"HTTP/") {
        transfer.response_headers.clear();
        transfer.reason_phrase = None;

        // We need to extract the HTTP reason phrase since it can be a custom value. Fetching infrastructure needs this
        // value for setting the status message.
        let mut parts = header_line.splitn(3, |&byte| byte == b' ');
        if let Some(http_version) = parts.next().filter(|_| header_line.contains(&b' ')) {
            // NB: Observers need the HTTP version before the response body finishes.
            transfer.http_version = http_version.to_ascii_lowercase();
        }
        if let Some(reason_phrase) = parts.nth(1).map(normalize_header_value)
            && !reason_phrase.is_empty()
        {
            transfer.reason_phrase = Some(libhttp_rust::header::isomorphic_decode(reason_phrase));
        }

        return total_size;
    }

    if let Some(colon_index) = header_line.iter().position(|&byte| byte == b':') {
        if transfer.response_headers.headers().len() >= MAXIMUM_RESPONSE_HEADER_COUNT {
            ak::warnln!(
                "RequestServer: Aborting request with more than {MAXIMUM_RESPONSE_HEADER_COUNT} response headers"
            );
            return CURL_WRITEFUNC_ERROR;
        }

        let name = normalize_header_value(&header_line[..colon_index]);
        let value = normalize_header_value(&header_line[colon_index + 1..]);
        transfer.response_headers.append(Header::new(name, value));
    }

    total_size
}

unsafe extern "C" fn on_data_received(buffer: *mut c_char, size: usize, count: usize, user_data: *mut c_void) -> usize {
    let total_size = size * count;
    // SAFETY: libcurl passes the transfer that the easy handle was given, which is alive while the handle is, and
    //         `total_size` bytes of the response body.
    let (transfer, data) = unsafe {
        (
            &*user_data.cast::<RefCell<Transfer>>(),
            ak::slice_from_raw_parts(buffer.cast::<u8>().cast_const(), total_size),
        )
    };
    let mut transfer = transfer.borrow_mut();

    // libcurl delivers the same data again once the transfer is unpaused.
    if transfer.unsent_body.len() >= BODY_BUFFER_HIGH_WATER_MARK {
        transfer.is_paused = true;
        return CURL_WRITEFUNC_PAUSE;
    }

    transfer.send_headers_if_needed();
    transfer.keep_body_prefix(data);
    transfer.unsent_body.extend(data);
    transfer.body_changed.notify_one();
    total_size
}

/// A pair of connected sockets that do not block, for a response body: the end to read and the end to write.
fn create_body_sockets() -> std::io::Result<(OwnedFd, OwnedFd)> {
    let mut sockets = [0; 2];
    // SAFETY: This writes two descriptors to `sockets`, which this function then owns.
    let (reader, writer) = unsafe {
        if libc::socketpair(
            libc::AF_LOCAL,
            libc::SOCK_STREAM | libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC,
            0,
            sockets.as_mut_ptr(),
        ) < 0
        {
            return Err(std::io::Error::last_os_error());
        }
        (OwnedFd::from_raw_fd(sockets[0]), OwnedFd::from_raw_fd(sockets[1]))
    };

    // Increase socket buffer sizes from the OS default to allow larger writes/reads per syscall, significantly
    // improving throughput for large response bodies.
    let buffer_size = BODY_SOCKET_BUFFER_SIZE;
    for (socket, option) in [(&reader, libc::SO_RCVBUF), (&writer, libc::SO_SNDBUF)] {
        // SAFETY: The option takes an int, which is what it is given.
        unsafe {
            libc::setsockopt(
                socket.as_raw_fd(),
                libc::SOL_SOCKET,
                option,
                (&raw const buffer_size).cast(),
                size_of::<c_int>() as libc::socklen_t,
            );
        }
    }

    Ok((reader, writer))
}

struct Server {
    control: Arc<Transport>,
    events: UnboundedSender<Event>,
    options: Options,
    multi: Rc<Multi>,

    clients: RefCell<HashMap<i32, Rc<Client>>>,

    transfer_leases: RefCell<HashMap<TransferLeaseKey, TransferLease>>,

    /// The transfers that libcurl is making, by their easy handles.
    transfers: RefCell<HashMap<*mut CURL, Rc<RefCell<Transfer>>>>,

    /// The names that the UI process is resolving for the service.
    system_resolutions: RefCell<HashMap<u64, oneshot::Sender<Option<Vec<String>>>>>,
    next_system_resolution_id: Cell<u64>,
}

impl Server {
    fn handle_control_message(self: &Rc<Self>, message: request_server_control::Message) {
        use request_server_control::Message;
        use request_server_control::messages::{
            BindClientToSiteResponse, ConnectNewClientResponse, TrustCertificateResponse,
        };

        match message {
            Message::ConnectNewClient(new_client) => {
                let (transport, handle) = match Transport::create_paired() {
                    Ok(pair) => pair,
                    Err(error) => {
                        ak::warnln!("RequestServer: Could not make a connection for a new client: {error}");
                        return;
                    }
                };
                let client_id = self.allocate_client_id();

                let client = Rc::new(Client {
                    id: client_id,
                    transport: Arc::new(transport),
                    site_binding: new_client.site_binding,
                    requests: RefCell::default(),
                });
                read_messages(
                    client.transport.clone(),
                    self.events.clone(),
                    request_server::Message::decode,
                    move |message| Event::Client(client_id, Box::new(message)),
                    move || Event::ClientClosed(client_id),
                );
                self.clients.borrow_mut().insert(client_id, client);

                post(
                    &self.control,
                    ConnectNewClientResponse {
                        handle: IPC_TransportHandle(handle),
                        client_id,
                    },
                );
            }
            Message::BindClientToSite(_) => post(&self.control, BindClientToSiteResponse),
            Message::TrustCertificate(_) => post(&self.control, TrustCertificateResponse),
            Message::DesignateRequestAdopter(designation) => {
                let key = (designation.source_client_id, designation.source_request_id);
                if let Some(lease) = self.transfer_leases.borrow_mut().get_mut(&key)
                    && self.clients.borrow().contains_key(&designation.adopter_client_id)
                {
                    lease.adopter_client_id = Some(designation.adopter_client_id);
                }
                post(
                    &self.control,
                    request_server_control_client::messages::RequestAdopterDesignated {
                        designation_id: designation.designation_id,
                    },
                );
            }
            Message::ReadResponseBodyPrefix(read) => {
                let transfer = self
                    .transfer_leases
                    .borrow()
                    .get(&(read.source_client_id, read.source_request_id))
                    .and_then(|lease| lease.owner.requests.borrow().get(&lease.request_id).cloned().flatten());
                let Some(transfer) = transfer else {
                    post(
                        &self.control,
                        request_server_control_client::messages::ResponseBodyPrefixRead {
                            read_id: read.read_id,
                            prefix: None,
                        },
                    );
                    return;
                };
                let mut transfer = transfer.borrow_mut();
                let byte_count = (read.byte_count as usize).min(MAXIMUM_RESPONSE_BODY_PREFIX_SIZE);
                transfer.body_prefix_reads.push((byte_count, read.read_id));
                transfer.finish_body_prefix_reads();
            }
            Message::ResolvedHostWithSystemResolver(resolved) => {
                if let Some(resolution) = self.system_resolutions.borrow_mut().remove(&resolved.resolution_id) {
                    let addresses = resolved.addresses.map(|addresses| {
                        addresses
                            .into_iter()
                            .filter_map(|address| String::from_utf8(address.0).ok())
                            .collect()
                    });
                    let _ = resolution.send(addresses);
                }
            }
            Message::LookedUpKnownHstsHost(looked_up) => {
                if let Some(client) = self.clients.borrow().get(&looked_up.client_id) {
                    post(
                        &client.transport,
                        request_client::messages::LookedUpKnownHstsHost {
                            lookup_id: looked_up.lookup_id,
                            is_known: looked_up.is_known,
                        },
                    );
                }
            }
            // FIXME: Implement the rest of the control endpoint.
            _ => {}
        }
    }

    fn handle_client_message(self: &Rc<Self>, client: Rc<Client>, message: request_server::Message) {
        use request_server::Message;
        use request_server::messages::{ExportRequestResponse, GetClientIdResponse, StopRequestResponse};

        match message {
            Message::GetClientId(_) => post(&client.transport, GetClientIdResponse { client_id: client.id }),
            Message::StartRequest(request) => {
                client.requests.borrow_mut().insert(request.request_id, None);
                if request.create_transfer_lease {
                    self.transfer_leases.borrow_mut().insert(
                        (client.id, request.request_id),
                        TransferLease {
                            owner: client.clone(),
                            request_id: request.request_id,
                            adopter_client_id: None,
                        },
                    );
                }
                tokio::task::spawn_local(self.clone().start_request(client, request));
            }
            Message::AdoptRequest(request) => self.adopt_request(&client, &request),
            Message::ReleaseRequestTransferLease(request) => {
                let key = (request.source_client_id, request.source_request_id);
                let request_id = match self.transfer_leases.borrow().get(&key) {
                    Some(lease) if Rc::ptr_eq(&lease.owner, &client) => lease.request_id,
                    _ => return,
                };
                self.transfer_leases.borrow_mut().remove(&key);

                let transfer = client.requests.borrow().get(&request_id).cloned().flatten();
                if let Some(transfer) = transfer {
                    let mut transfer = transfer.borrow_mut();
                    transfer.release_transfer_lease();
                    if transfer.completion.is_some() {
                        client.requests.borrow_mut().remove(&request_id);
                    }
                }
            }
            Message::StopRequest(request) => {
                let success = self.stop_request(&client, request.request_id);
                post(&client.transport, StopRequestResponse { success });
            }
            Message::ExportRequest(_) => post(&client.transport, ExportRequestResponse { exported_request: None }),
            Message::ResolveHost(request) => {
                let server = self.clone();
                tokio::task::spawn_local(async move {
                    let host = String::from_utf8_lossy(&request.host.0).into_owned();
                    let addresses = server.resolve_host(&host).await.unwrap_or_default();
                    post(
                        &client.transport,
                        request_client::messages::HostResolved {
                            lookup_id: request.lookup_id,
                            addresses: addresses
                                .into_iter()
                                .map(|address| ByteString(address.into_bytes()))
                                .collect(),
                        },
                    );
                });
            }
            Message::LookUpKnownHstsHost(request) => post(
                &self.control,
                request_server_control_client::messages::LookUpKnownHstsHost {
                    client_id: client.id,
                    lookup_id: request.lookup_id,
                    host: request.host,
                },
            ),
            // FIXME: Implement the rest of the endpoint.
            _ => {}
        }
    }

    /// Picks an ID for a new client at random. The UI process tells the clients of all of its RequestServers apart by
    /// their IDs, so the IDs of this one must not be those that another one is likely to pick.
    fn allocate_client_id(&self) -> i32 {
        loop {
            let mut bytes = [0; 4];
            // SAFETY: This writes as many random bytes as `bytes` holds.
            let byte_count = unsafe { libc::getrandom(bytes.as_mut_ptr().cast(), bytes.len(), 0) };
            assert_eq!(byte_count, 4, "the system has random bytes to give");
            let client_id = i32::from_ne_bytes(bytes) & i32::MAX;
            if client_id != 0 && !self.clients.borrow().contains_key(&client_id) {
                return client_id;
            }
        }
    }

    fn client_disconnected(&self, client_id: i32) {
        let Some(client) = self.clients.borrow_mut().remove(&client_id) else {
            return;
        };
        let request_ids: Vec<u64> = client.requests.borrow().keys().copied().collect();
        for request_id in request_ids {
            self.stop_request(&client, request_id);
        }
        // A designation ends with the client it names.
        for lease in self.transfer_leases.borrow_mut().values_mut() {
            if lease.adopter_client_id == Some(client_id) {
                lease.adopter_client_id = None;
            }
        }
        post(
            &self.control,
            request_server_control_client::messages::ClientDisconnected { client_id },
        );
    }

    /// Resolves a name to addresses. The service may not read the files that the system resolver reads, so the UI
    /// process resolves the name for it.
    async fn resolve_host(&self, host: &str) -> Option<Vec<String>> {
        let is_local = host == "localhost" || host.ends_with(".localhost");
        let is_test_host = self.options.is_test_mode && (host == "test" || host.ends_with(".test"));
        if is_local || is_test_host {
            return Some(vec!["127.0.0.1".to_owned(), "::1".to_owned()]);
        }

        let resolve = |ipv6| {
            let resolution_id = self.next_system_resolution_id.get();
            self.next_system_resolution_id.set(resolution_id + 1);

            let (sender, receiver) = oneshot::channel();
            self.system_resolutions.borrow_mut().insert(resolution_id, sender);
            post(
                &self.control,
                request_server_control_client::messages::ResolveHostWithSystemResolver {
                    resolution_id,
                    host: ByteString(host.as_bytes().to_vec()),
                    ipv6,
                },
            );
            receiver
        };

        let (ipv4_addresses, ipv6_addresses) = (resolve(false), resolve(true));
        let mut addresses = ipv4_addresses.await.ok().flatten().unwrap_or_default();
        addresses.extend(ipv6_addresses.await.ok().flatten().unwrap_or_default());
        (!addresses.is_empty()).then_some(addresses)
    }

    fn remove_transfer_lease_of_request(&self, client: &Client, request_id: u64) {
        self.transfer_leases
            .borrow_mut()
            .retain(|_, lease| !(std::ptr::eq(&raw const *lease.owner, client) && lease.request_id == request_id));
    }

    /// Hands a request that has a transfer lease to the client that asks for it, if that client may have it.
    fn adopt_request(&self, client: &Rc<Client>, request: &request_server::messages::AdoptRequest) {
        let key = (request.source_client_id, request.source_request_id);
        let target_request_id = request.target_request_id;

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

            // FIXME: A request that has not started its transfer yet cannot be adopted.
            let transfer = owner.requests.borrow().get(&current_request_id).cloned().flatten()?;
            let mut borrowed_transfer = transfer.borrow_mut();
            if borrowed_transfer.transfer_lease != Some(key) {
                return None;
            }
            let body_reader = borrowed_transfer.body_reader.try_clone().ok()?;

            owner.requests.borrow_mut().remove(&current_request_id);
            borrowed_transfer.client = client.clone();
            borrowed_transfer.request_id = target_request_id;
            if !request.preserve_transfer_lease {
                borrowed_transfer.release_transfer_lease();
            }

            post(
                &client.transport,
                request_client::messages::RequestStarted {
                    request_id: target_request_id,
                    fd: File(body_reader),
                },
            );
            if borrowed_transfer.has_sent_headers {
                borrowed_transfer.send_headers();
            }
            if let Some(completion) = &borrowed_transfer.completion {
                borrowed_transfer.send_completion(completion);
            }
            post(
                &owner.transport,
                request_client::messages::RequestTransferred {
                    request_id: current_request_id,
                },
            );

            // NB: A request that has finished only stays around for as long as it has a transfer lease.
            if borrowed_transfer.completion.is_none() || request.preserve_transfer_lease {
                drop(borrowed_transfer);
                client.requests.borrow_mut().insert(target_request_id, Some(transfer));
            }

            let mut leases = self.transfer_leases.borrow_mut();
            if request.preserve_transfer_lease {
                let lease = leases.get_mut(&key)?;
                lease.owner = client.clone();
                lease.request_id = target_request_id;
                lease.adopter_client_id = None;
            } else {
                leases.remove(&key);
            }
            Some(())
        };

        if adopt().is_none() {
            post(
                &client.transport,
                request_client::messages::RequestFinished {
                    request_id: target_request_id,
                    total_size: 0,
                    timing_info: Requests_RequestTimingInfo::default(),
                    network_error: Some(Requests_NetworkError::Unknown),
                },
            );
        }
    }

    fn fail_request(&self, client: &Client, request_id: u64, network_error: Requests_NetworkError) {
        if client.requests.borrow_mut().remove(&request_id).is_none() {
            return;
        }
        self.remove_transfer_lease_of_request(client, request_id);
        post(
            &client.transport,
            request_client::messages::RequestFinished {
                request_id,
                total_size: 0,
                timing_info: Requests_RequestTimingInfo::default(),
                network_error: Some(network_error),
            },
        );
    }

    async fn start_request(self: Rc<Self>, client: Rc<Client>, request: request_server::messages::StartRequest) {
        let request_id = request.request_id;
        let is_wanted = || client.requests.borrow().contains_key(&request_id);

        // FIXME: There is no cache yet, so every request needs the network.
        if request.notify_on_cache_miss {
            post(
                &client.transport,
                request_client::messages::RequestRequiresNetwork { request_id },
            );
        }

        let url = std::str::from_utf8(&request.url.serialized.0)
            .ok()
            .and_then(|url| liburl_rust::basic_parse(url, BasicParseOptions::new()));
        let Some((url, host)) = url.and_then(|url| {
            let host = url.serialized_host()?.to_owned();
            matches!(url.scheme(), "http" | "https").then_some((url, host))
        }) else {
            self.fail_request(&client, request_id, Requests_NetworkError::MalformedUrl);
            return;
        };
        let port = url.port().unwrap_or(if url.scheme() == "https" { 443 } else { 80 });

        let Ok((body_reader, body_writer)) = create_body_sockets() else {
            self.fail_request(&client, request_id, Requests_NetworkError::Unknown);
            return;
        };
        let Ok(body_reader_for_client) = body_reader.try_clone() else {
            self.fail_request(&client, request_id, Requests_NetworkError::Unknown);
            return;
        };
        post(
            &client.transport,
            request_client::messages::RequestStarted {
                request_id,
                fd: File(body_reader_for_client),
            },
        );

        // NB: libcurl takes an address as it is, so only names are resolved.
        let is_address = host.starts_with('[') || host.parse::<std::net::Ipv4Addr>().is_ok();
        let addresses = if is_address {
            None
        } else {
            let Some(addresses) = self.resolve_host(&host).await else {
                self.fail_request(&client, request_id, Requests_NetworkError::UnableToResolveHost);
                return;
            };
            Some(addresses)
        };
        if !is_wanted() {
            return;
        }

        // SAFETY: libcurl was initialized before the service started.
        let easy = unsafe { curl_easy_init() };
        if easy.is_null() {
            self.fail_request(&client, request_id, Requests_NetworkError::Unknown);
            return;
        }

        let transfer = Rc::new(RefCell::new(Transfer {
            easy,
            string_lists: Vec::new(),
            _request_body: request.request_body,
            control: self.control.clone(),
            client: client.clone(),
            request_id,
            url: request.url,
            transfer_lease: request.create_transfer_lease.then_some((client.id, request_id)),
            response_headers: HeaderList::new(),
            http_version: Vec::new(),
            reason_phrase: None,
            status_code: None,
            has_sent_headers: false,
            body_reader,
            body_writer,
            unsent_body: VecDeque::new(),
            body_bytes_sent: 0,
            is_paused: false,
            body_changed: Rc::new(Notify::new()),
            body_state: BodyState::Arriving,
            body_prefix: Vec::new(),
            body_prefix_reads: Vec::new(),
            outcome: None,
            completion: None,
        }));

        let request_headers: HeaderList = request
            .request_headers
            .into_iter()
            .map(|header| Header::new(header.name.0, header.value.0))
            .collect::<Vec<_>>()
            .into();

        if !self.configure_transfer(
            &transfer,
            &url,
            &host,
            port,
            &request.method.0,
            &request_headers,
            addresses,
        ) {
            self.fail_request(&client, request_id, Requests_NetworkError::Unknown);
            return;
        }

        client.requests.borrow_mut().insert(request_id, Some(transfer.clone()));
        self.transfers.borrow_mut().insert(easy, transfer.clone());
        tokio::task::spawn_local(self.clone().write_body(transfer));
        self.multi.add(easy);
    }

    /// Sets the options of the easy handle of a transfer. Returns false if libcurl refuses one of the strings.
    #[allow(clippy::too_many_arguments)]
    fn configure_transfer(
        &self,
        transfer: &Rc<RefCell<Transfer>>,
        url: &Url,
        host: &str,
        port: u16,
        method: &[u8],
        request_headers: &HeaderList,
        addresses: Option<Vec<String>>,
    ) -> bool {
        let mut borrowed_transfer = transfer.borrow_mut();
        let easy = borrowed_transfer.easy;
        let transfer_pointer = Rc::as_ptr(transfer).cast_mut().cast::<c_void>();

        // NB: libcurl copies the strings that these options take.
        let set_string = |option, string: &[u8]| {
            let Ok(string) = CString::new(string) else {
                return false;
            };
            // SAFETY: The easy handle is alive, and the option takes a string.
            unsafe { curl_easy_setopt(easy, option, string.as_ptr()) == CURLE_OK }
        };
        let set_long = |option, value: c_long| {
            // SAFETY: The easy handle is alive, and the option takes a long.
            unsafe { curl_easy_setopt(easy, option, value) };
        };

        set_long(CURLOPT_NOSIGNAL, 1);

        if let Some(certificate_path) = &self.options.certificate_path {
            // SAFETY: The easy handle is alive, and the option takes a string, which libcurl copies.
            unsafe { curl_easy_setopt(easy, CURLOPT_CAINFO, certificate_path.as_ptr()) };
        }

        // An empty string lets curl define the accepted encodings.
        let mut is_configured = set_string(CURLOPT_ACCEPT_ENCODING, b"");

        // FIXME: Remove the credentials of the URL, which the caller sends as an Authorization header.
        is_configured &= set_string(
            CURLOPT_URL,
            url.serialize(liburl_rust::url::ExcludeFragment::No).as_bytes(),
        );
        set_long(CURLOPT_DISALLOW_USERNAME_IN_URL, 1);
        set_long(CURLOPT_PORT, c_long::from(port));
        is_configured &= set_string(CURLOPT_PROTOCOLS_STR, b"http,https");
        is_configured &= set_string(CURLOPT_REDIR_PROTOCOLS_STR, b"http,https");
        set_long(CURLOPT_CONNECTTIMEOUT, CONNECT_TIMEOUT_IN_SECONDS);

        is_configured &= set_string(CURLOPT_CUSTOMREQUEST, method);
        set_long(CURLOPT_FOLLOWLOCATION, 0);

        let mut curl_headers: *mut curl_slist = std::ptr::null_mut();
        let mut append_header = |header: Vec<u8>| {
            let Ok(header) = CString::new(header) else {
                return false;
            };
            // SAFETY: libcurl copies the string, and returns the list with it appended.
            let list = unsafe { curl_slist_append(curl_headers, header.as_ptr()) };
            if !list.is_null() {
                curl_headers = list;
            }
            !list.is_null()
        };

        // Any method can carry a body (WebDAV's PROPFIND and REPORT, e.g.), and the request's headers already announce
        // its length, so hand curl the body whatever the method.
        let request_body = &borrowed_transfer._request_body;
        let has_body_method = [b"POST".as_slice(), b"PUT", b"PATCH", b"DELETE"].contains(&method);
        if has_body_method || (!request_body.is_empty() && method != b"HEAD") {
            // SAFETY: The easy handle is alive. The options take a curl_off_t and a pointer to that many bytes, which
            //         the transfer keeps alive for as long as the handle.
            unsafe {
                curl_easy_setopt(easy, CURLOPT_POSTFIELDSIZE_LARGE, request_body.len() as curl_off_t);
                curl_easy_setopt(easy, CURLOPT_POSTFIELDS, request_body.as_ptr());
            }

            // CURLOPT_POSTFIELDS automatically sets the Content-Type header. Tell curl to remove it by setting a blank
            // value if the headers passed in don't contain a content type.
            if !request_headers.contains(b"Content-Type") {
                is_configured &= append_header(b"Content-Type:".to_vec());
            }
        } else if method == b"HEAD" {
            set_long(CURLOPT_NOBODY, 1);
        }

        // INTEROP: Ask HTTP/1.x servers to keep the connection alive. curl leaves this header out of HTTP/2 and HTTP/3
        //          requests, which have no Connection header.
        if !request_headers.contains(b"Connection") {
            is_configured &= append_header(b"Connection: keep-alive".to_vec());
        }

        // NB: Send each header name once, with the combined value of all headers of that name.
        for name in request_headers.unique_names() {
            let value = request_headers.get(&name).unwrap_or_default();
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
            is_configured &= append_header(header);
        }

        if !curl_headers.is_null() {
            // SAFETY: The easy handle is alive, and the option takes a list, which the transfer keeps alive.
            unsafe { curl_easy_setopt(easy, CURLOPT_HTTPHEADER, curl_headers) };
            borrowed_transfer.string_lists.push(curl_headers);
        }

        // Exclude proxy CONNECT responses from origin headers.
        set_long(CURLOPT_SUPPRESS_CONNECT_HEADERS, 1);

        // SAFETY: The easy handle is alive. The options take a callback and a pointer for it, which is the transfer
        //         that owns the handle.
        unsafe {
            curl_easy_setopt(easy, CURLOPT_HEADERFUNCTION, on_header_received as curl_write_callback);
            curl_easy_setopt(easy, CURLOPT_HEADERDATA, transfer_pointer);
            curl_easy_setopt(easy, CURLOPT_WRITEFUNCTION, on_data_received as curl_write_callback);
            curl_easy_setopt(easy, CURLOPT_WRITEDATA, transfer_pointer);
        }

        // FIXME: Use the proxy that the UI process configures.
        is_configured &= set_string(CURLOPT_PROXY, b"");

        if let Some(addresses) = addresses {
            let addresses: Vec<String> = addresses
                .into_iter()
                .map(|address| {
                    if address.contains(':') {
                        format!("[{address}]")
                    } else {
                        address
                    }
                })
                .collect();
            let entry = format!("{host}:{port}:{}", addresses.join(","));
            let resolve_list = CString::new(entry)
                .ok()
                // SAFETY: libcurl copies the string, and returns a new list that holds it.
                .map(|entry| unsafe { curl_slist_append(std::ptr::null_mut(), entry.as_ptr()) })
                .filter(|list| !list.is_null());
            let Some(resolve_list) = resolve_list else {
                return false;
            };
            // SAFETY: The easy handle is alive, and the option takes a list, which the transfer keeps alive.
            unsafe { curl_easy_setopt(easy, CURLOPT_RESOLVE, resolve_list) };
            borrowed_transfer.string_lists.push(resolve_list);
        }

        is_configured
    }

    /// Takes a transfer that libcurl is done with out of its multi handle, and has its body finished.
    fn transfer_done(&self, easy: *mut CURL, result: c_int) {
        let Some(transfer) = self.transfers.borrow_mut().remove(&easy) else {
            return;
        };
        self.multi.remove(easy);

        let mut borrowed_transfer = transfer.borrow_mut();
        if result == CURLE_OK {
            let timing_info = borrowed_transfer.timing_info();
            borrowed_transfer.send_headers_if_needed();
            borrowed_transfer.outcome = Some(Outcome::Finished(timing_info));
            borrowed_transfer.set_body_state(BodyState::Complete);
        } else {
            // FIXME: Fetch an unsupported content coding again without decoding, as such a coding is to be taken as no
            //        coding at all.
            // NB: A decoding failure is a body error after the response headers arrived. Expose that response even if
            //     libcurl could not produce a single decoded byte.
            if result == CURLE_BAD_CONTENT_ENCODING {
                borrowed_transfer.send_headers_if_needed();
            }
            let network_error = network_error_for_curl_result(result);
            if network_error == Requests_NetworkError::Unknown {
                // SAFETY: libcurl returns a string that lives as long as the process for any result.
                let message = unsafe { std::ffi::CStr::from_ptr(curl_easy_strerror(result)) };
                ak::warnln!("RequestServer: Unable to map error ({result}): {message:?}");
            }
            borrowed_transfer.outcome = Some(Outcome::Failed(network_error));
            borrowed_transfer.set_body_state(BodyState::Failed);
        }
        borrowed_transfer.release_libcurl_resources();
        borrowed_transfer.body_changed.notify_one();
    }

    /// Stops a request of a client. Returns whether the client had the request.
    fn stop_request(&self, client: &Client, request_id: u64) -> bool {
        let Some(transfer) = client.requests.borrow_mut().remove(&request_id) else {
            return false;
        };
        self.remove_transfer_lease_of_request(client, request_id);
        let Some(transfer) = transfer else {
            return true;
        };

        let easy = transfer.borrow().easy;
        if self.transfers.borrow_mut().remove(&easy).is_some() {
            self.multi.remove(easy);
        }

        let mut transfer = transfer.borrow_mut();
        transfer.outcome = Some(Outcome::Stopped);
        if transfer.body_state == BodyState::Arriving {
            transfer.set_body_state(BodyState::Failed);
        }
        transfer.release_transfer_lease();
        transfer.release_libcurl_resources();
        transfer.body_changed.notify_one();
        true
    }

    /// Writes the response body of a transfer to its client as the client makes room for it, and tells the client once
    /// the request has finished.
    async fn write_body(self: Rc<Self>, transfer: Rc<RefCell<Transfer>>) {
        let body_changed = transfer.borrow().body_changed.clone();
        // NB: The task waits on a descriptor of its own for the socket, which it keeps open for as long as it waits.
        let Ok(body_writer) = transfer.borrow().body_writer.try_clone() else {
            return;
        };
        // SAFETY: The task owns the descriptor that it registers.
        let Ok(body_writer) = (unsafe { AsyncFd::register_with_interest(body_writer, Interest::WRITABLE) }) else {
            return;
        };

        loop {
            body_changed.notified().await;

            loop {
                let (is_client_reading, has_unsent_body) = {
                    let mut transfer = transfer.borrow_mut();
                    (transfer.write_body(), !transfer.unsent_body.is_empty())
                };
                if !is_client_reading {
                    let (client, request_id) = {
                        let transfer = transfer.borrow();
                        (transfer.client.clone(), transfer.request_id)
                    };
                    self.stop_request(&client, request_id);
                    return;
                }
                if !has_unsent_body {
                    break;
                }
                let Ok(mut guard) = body_writer.writable().await else {
                    return;
                };
                guard.clear_ready();
            }

            let easy_to_unpause = {
                let mut transfer = transfer.borrow_mut();
                let should_unpause = transfer.is_paused
                    && transfer.outcome.is_none()
                    && transfer.unsent_body.len() <= BODY_BUFFER_LOW_WATER_MARK;
                if should_unpause {
                    transfer.is_paused = false;
                }
                should_unpause.then_some(transfer.easy)
            };
            if let Some(easy) = easy_to_unpause {
                // SAFETY: The easy handle is alive, as its transfer has no outcome yet.
                // NB: This may call back into the transfer, which is why it is not borrowed here.
                unsafe { curl_easy_pause(easy, CURLPAUSE_CONT) };
                self.multi.after_libcurl_ran();
            }

            let mut transfer = transfer.borrow_mut();
            let Some(outcome) = transfer.outcome.take() else {
                continue;
            };
            let (timing_info, network_error) = match outcome {
                Outcome::Stopped => return,
                Outcome::Finished(timing_info) => (timing_info, None),
                Outcome::Failed(network_error) => (Requests_RequestTimingInfo::default(), Some(network_error)),
            };
            let completion = Completion {
                total_size: transfer.body_bytes_sent,
                timing_info,
                network_error,
            };
            transfer.send_completion(&completion);
            transfer.completion = Some(completion);
            // NB: A request with a transfer lease stays around for a client to adopt it.
            if transfer.transfer_lease.is_none() {
                transfer.client.requests.borrow_mut().remove(&transfer.request_id);
            }
            return;
        }
    }
}

/// Serves the UI process at the other end of `control`, and the clients it connects, until the UI process goes away.
pub async fn run(control: Transport, options: Options) {
    // NB: A message with a transport handle in it carries attachments, so this is far from what a transport refuses.
    const _: () = assert!(MAX_MESSAGE_ATTACHMENT_COUNT > 2);

    let (events, mut received_events) = unbounded_channel();
    let control = Arc::new(control);
    read_messages(
        control.clone(),
        events.clone(),
        request_server_control::Message::decode,
        |message| Event::Control(Box::new(message)),
        || Event::ControlClosed,
    );

    let server = Rc::new(Server {
        control,
        events,
        options,
        multi: Multi::new(MAXIMUM_CONNECTIONS_PER_HOST),
        clients: RefCell::default(),
        transfer_leases: RefCell::default(),
        transfers: RefCell::default(),
        system_resolutions: RefCell::default(),
        next_system_resolution_id: Cell::new(0),
    });

    let weak_server = Rc::downgrade(&server);
    server.multi.set_on_done(move |easy, result| {
        if let Some(server) = weak_server.upgrade() {
            server.transfer_done(easy, result);
        }
    });

    // NB: The service outlives the UI process's connection to it for as long as it has clients.
    let mut is_control_open = true;
    while is_control_open || !server.clients.borrow().is_empty() {
        let Some(event) = received_events.recv().await else {
            break;
        };
        match event {
            Event::Control(message) => server.handle_control_message(*message),
            Event::ControlClosed => {
                is_control_open = false;
                // No answer comes for a lookup that is still waiting on the UI process.
                server.system_resolutions.borrow_mut().clear();
            }
            Event::Client(client_id, message) => {
                let client = server.clients.borrow().get(&client_id).cloned();
                if let Some(client) = client {
                    server.handle_client_message(client, *message);
                }
            }
            Event::ClientClosed(client_id) => server.client_disconnected(client_id),
        }
    }
}
