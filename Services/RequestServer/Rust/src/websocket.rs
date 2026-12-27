/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! A WebSocket of a client. libcurl connects it and performs the opening handshake, after which LibWebSocket speaks
//! the protocol over libcurl's connection.

use core::ffi::{c_char, c_int, c_long, c_void};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::{Rc, Weak};
use std::time::Duration;

use libhttp_rust::cookie::parse_cookie;
use libhttp_rust::header::Header;
use libhttp_rust::proxy::Proxy;
use libipc_rust::wire::ByteString;
use liburl_rust::Url;
use libwebsocket_rust::{
    CLOSING_HANDSHAKE_TIMEOUT, CloseStatusCode, ConnectionInfo, Event, FRAGMENT_OVERHEAD, ReadyState,
};
use tokio::io::Interest;
use tokio::sync::Notify;
use tokio::task::JoinHandle;

use crate::aia::AiaCollector;
use crate::client::Client;
use crate::curl::{self, Easy, Multi, StringList};
use crate::curl_sys::*;
use crate::ipc_types::{
    Core_AnonymousBuffer, HTTP_Cookie_PartitionContext, HTTP_Cookie_SameSiteContext, HTTP_Header,
    RequestServer_WebSocketFragment, Requests_NetworkError, URL_URL, request_client, request_server_control_client,
};
use crate::request::{
    WebRequestDecision, curl_code_to_network_error, port_or_default, to_wire_cookie, url_without_credentials,
};
use crate::server::{FinishingWebSocketReservation, Server, Transfer, WebSocketSite};
use crate::socket::{Socket, WatchedSocket};
use crate::tls;
use crate::websocket_web_request::{
    WebSocketWebRequest, WebSocketWebRequestStep, response_headers_of, to_wire_headers,
};

const CONNECT_TIMEOUT_IN_SECONDS: c_long = 90;

/// How long a WebSocket has to send the rest once its client can't wait for that.
// NB: This is shorter than the time after which the UI process ends a RequestServer that has no clients.
const FINISHING_TIME_LIMIT: Duration = Duration::from_secs(50);

/// More than the pongs and the Close frame that wait to be written take up.
const MAXIMUM_UNWRITTEN_CONTROL_FRAMES_SIZE: usize = 4096;

/// What a header of the opening handshake counts for on top of its text.
const HANDSHAKE_HEADER_OVERHEAD: usize = 128;

/// How much is written at a time. Over TLS, a write that blocks doesn't report any progress until all of it is written.
const MAXIMUM_WRITE_SIZE: usize = 256 * 1024;

/// The values of the Set-Cookie headers among the headers.
fn set_cookies_of(headers: &[Header]) -> Vec<Vec<u8>> {
    headers
        .iter()
        .filter(|header| header.name.eq_ignore_ascii_case(b"Set-Cookie"))
        .map(|header| header.value.clone())
        .collect()
}

/// A message of at least this many bytes goes to the client through shared memory, since a single IPC message can't
/// carry more than `libipc_rust::MAX_MESSAGE_PAYLOAD_SIZE`.
pub const SHARED_MEMORY_THRESHOLD: usize = 16 * 1024 * 1024;

/// What the cookies set by the answer to an opening handshake are stored with.
pub struct CookieContext {
    pub url: URL_URL,
    /// The path of the URL, which a cookie without a Path attribute gets its default path from.
    pub path: String,
    pub partition_context: Option<HTTP_Cookie_PartitionContext>,
    pub same_site_context: HTTP_Cookie_SameSiteContext,
}

/// What a WebSocket is opened with.
pub struct OpenParameters {
    pub url: Url,
    pub origin: Vec<u8>,
    pub protocols: Vec<Vec<u8>>,
    pub extensions: Vec<Vec<u8>>,
    pub headers: Vec<Header>,
    /// The page that the connection's bytes are attributed to in the performance monitor.
    pub originating_page_id: u64,
    pub proxy: Option<Proxy>,
    /// The CURLOPT_RESOLVE entry for the URL's host, unless a proxy resolves it.
    pub resolve_entry: Option<String>,
    /// Present if the opening handshake carries the user's cookies, and the server's answer may then set some.
    pub cookie_context: Option<CookieContext>,
    /// What the webRequest listeners of extensions see of the WebSocket, unless the browser itself opens it.
    pub web_request: Option<WebSocketWebRequest>,
    pub site: Option<WebSocketSite>,
}

pub struct WebSocket {
    id: u64,
    /// The client and page that the connection's bytes are attributed to in the performance monitor.
    performance_origin: (i32, u64),
    client: RefCell<Weak<Client>>,
    server: Rc<Server>,
    multi: Rc<Multi>,
    easy: RefCell<Option<Rc<Easy>>>,
    aia_collector: Rc<AiaCollector>,

    protocol: RefCell<libwebsocket_rust::WebSocket>,
    /// Bytes from the protocol that libcurl has not accepted yet.
    pending_write: RefCell<VecDeque<u8>>,
    /// Wakes the I/O task when `pending_write` has bytes that libcurl did not accept right away.
    has_more_to_write: Rc<Notify>,
    /// The server's response to the opening handshake, up to the end of its headers.
    handshake_response: RefCell<Vec<u8>>,
    /// How much libcurl keeps of the opening handshake: the URL four times, the headers of the request twice, and those
    /// of the response once.
    handshake_size: Cell<u64>,
    cookie_context: RefCell<Option<CookieContext>>,
    /// The request to store the cookies that the server's answer set, and the socket that the connection goes on with
    /// once they are stored.
    cookie_storage: RefCell<Option<(u64, Socket)>>,
    io_task: RefCell<Option<JoinHandle<()>>>,
    closing_handshake_timer: RefCell<Option<JoinHandle<()>>>,
    site: Option<WebSocketSite>,
    /// Present once the client can't wait any longer for its messages to be sent.
    finishing_reservation: RefCell<Option<FinishingWebSocketReservation>>,
    finishing_timer: RefCell<Option<JoinHandle<()>>>,
    gives_up_once_written: Cell<bool>,
    web_request: RefCell<Option<WebSocketWebRequest>>,
    /// The headers of the server's response to the opening handshake, as the webRequest listeners of extensions see
    /// them.
    web_request_response_headers: RefCell<Vec<HTTP_Header>>,
    /// While the webRequest listeners of extensions decide what they make of the server's response: the ID of their
    /// decision, the socket that the connection goes on with, and the response.
    web_request_response: RefCell<Option<(u64, Socket, Vec<u8>)>>,
    this: Weak<WebSocket>,
}

fn join(values: &[Vec<u8>]) -> Vec<u8> {
    values.join(&b","[..])
}

/// Shared memory that is mapped here until this goes away.
// NB: Only Linux reads and writes the file behind shared memory by offset. Elsewhere it has to be mapped.
#[cfg(all(unix, not(target_os = "linux")))]
struct SharedMemoryMapping {
    address: *mut core::ffi::c_void,
    size: usize,
}

#[cfg(all(unix, not(target_os = "linux")))]
impl SharedMemoryMapping {
    /// Maps the first `size` bytes of a file, which must be at least that long.
    fn map(file: &std::fs::File, size: usize, protection: core::ffi::c_int) -> std::io::Result<Self> {
        use std::os::fd::AsRawFd;

        // NB: Touching a page past the end of the file through the mapping would kill the process.
        if file.metadata()?.len() < size as u64 {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
        // SAFETY: This maps a file that is open, and lets the system choose where.
        let address = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                size,
                protection,
                libc::MAP_SHARED,
                file.as_raw_fd(),
                0,
            )
        };
        if address == libc::MAP_FAILED {
            return Err(std::io::Error::last_os_error());
        }
        Ok(Self { address, size })
    }
}

#[cfg(all(unix, not(target_os = "linux")))]
impl Drop for SharedMemoryMapping {
    fn drop(&mut self) {
        // SAFETY: This owns the mapping, which nothing uses afterwards.
        unsafe { libc::munmap(self.address, self.size) };
    }
}

/// Copies the bytes into new shared memory, in the form that a `Core::AnonymousBuffer` is sent over IPC.
#[cfg(unix)]
fn anonymous_buffer_with(bytes: &[u8]) -> std::io::Result<Core_AnonymousBuffer> {
    // NB: The receiver seals the size of the memory where the system supports it, so it is not sealed here.
    let file = std::fs::File::from(libipc_rust::create_anonymous_file()?);
    file.set_len(bytes.len() as u64)?;
    #[cfg(target_os = "linux")]
    std::os::unix::fs::FileExt::write_all_at(&file, bytes, 0)?;
    #[cfg(not(target_os = "linux"))]
    if !bytes.is_empty() {
        let mapping = SharedMemoryMapping::map(&file, bytes.len(), libc::PROT_READ | libc::PROT_WRITE)?;
        // SAFETY: The mapping has room for the bytes, and cannot overlap them, as it is new.
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), mapping.address.cast::<u8>(), bytes.len()) };
    }
    Ok(Core_AnonymousBuffer {
        shared_memory: Some((bytes.len() as u64, file.into())),
    })
}

/// Copies the bytes into new shared memory, in the form that a `Core::AnonymousBuffer` is sent over IPC.
#[cfg(windows)]
fn anonymous_buffer_with(bytes: &[u8]) -> std::io::Result<Core_AnonymousBuffer> {
    Ok(Core_AnonymousBuffer {
        shared_memory: Some((
            bytes.len() as u64,
            std::fs::File::from(libipc_rust::copy_payload_to_section(bytes)?).into(),
        )),
    })
}

impl WebSocket {
    /// Starts connecting a WebSocket for a client, which is told about everything that happens to it from then on.
    pub fn open(server: &Rc<Server>, client: &Rc<Client>, id: u64, parameters: OpenParameters) -> Rc<Self> {
        let OpenParameters {
            url,
            origin,
            protocols,
            extensions,
            headers,
            originating_page_id,
            proxy,
            resolve_entry,
            cookie_context,
            web_request,
            site,
        } = parameters;

        let host = url.serialized_host().unwrap_or_default().to_owned();
        let port = port_or_default(&url);

        let resource_name = match url.query() {
            Some(query) => format!("{}?{query}", url.serialize_path()),
            None => url.serialize_path().to_owned(),
        };
        let mut connection_info = ConnectionInfo::new(host.clone(), resource_name);
        connection_info.origin.clone_from(&origin);
        connection_info.protocols.clone_from(&protocols);
        connection_info.extensions.clone_from(&extensions);
        connection_info.headers.clone_from(&headers);

        let request_headers_size: usize = headers
            .iter()
            .map(|header| header.name.len() + header.value.len())
            .chain([&origin].into_iter().chain(&protocols).chain(&extensions).map(Vec::len))
            .map(|size| size + HANDSHAKE_HEADER_OVERHEAD)
            .sum();

        let websocket = Rc::new_cyclic(|this| Self {
            id,
            performance_origin: (client.id, originating_page_id),
            client: RefCell::new(Rc::downgrade(client)),
            server: server.clone(),
            multi: client.websocket_multi.clone(),
            easy: RefCell::default(),
            aia_collector: AiaCollector::new(client.is_private, host.clone(), port),
            protocol: RefCell::new(libwebsocket_rust::WebSocket::new(connection_info)),
            pending_write: RefCell::default(),
            has_more_to_write: Rc::default(),
            handshake_response: RefCell::default(),
            handshake_size: Cell::new((4 * url.as_str().len() + 2 * request_headers_size) as u64),
            cookie_context: RefCell::new(cookie_context),
            cookie_storage: RefCell::default(),
            io_task: RefCell::default(),
            closing_handshake_timer: RefCell::default(),
            site,
            finishing_reservation: RefCell::default(),
            finishing_timer: RefCell::default(),
            gives_up_once_written: Cell::new(false),
            web_request: RefCell::new(web_request),
            web_request_response_headers: RefCell::default(),
            web_request_response: RefCell::default(),
            this: this.clone(),
        });

        let Some(easy) = Easy::new() else {
            websocket.fail_later();
            return websocket;
        };

        let set_long = |option, value: c_long| {
            easy.set_long(option, value);
        };
        let set_string = |option, value: &[u8]| {
            easy.set_string(option, value);
        };

        set_long(CURLOPT_WS_OPTIONS, CURLWS_RAW_MODE);
        // Only the connection and the opening handshake, after which we speak the protocol ourselves.
        set_long(CURLOPT_CONNECT_ONLY, 2);
        set_long(CURLOPT_NOSIGNAL, 1);

        // NB: libcurl sends the opening handshake but does not validate the server's response, so the response headers
        //     are collected for the protocol to check. A proxy's response to CONNECT is not part of them.
        set_long(CURLOPT_SUPPRESS_CONNECT_HEADERS, 1);
        // SAFETY: The callback takes the WebSocket, which owns the handle, and so outlives it.
        unsafe { easy.set_header_callback(on_handshake_response_header, Rc::as_ptr(&websocket).cast()) };

        // Prevent curl from sending URL credentials in the handshake.
        set_string(CURLOPT_URL, url_without_credentials(&url).as_bytes());
        set_long(CURLOPT_DISALLOW_USERNAME_IN_URL, 1);
        set_long(CURLOPT_PORT, c_long::from(port));
        set_string(CURLOPT_PROTOCOLS_STR, b"ws,wss");
        set_long(CURLOPT_CONNECTTIMEOUT, CONNECT_TIMEOUT_IN_SECONDS);

        set_string(
            CURLOPT_PROXY,
            &proxy.as_ref().map(Proxy::to_curl_url).unwrap_or_default(),
        );

        if let Some(certificate_path) = &server.options.certificate_path {
            tls::trust_root_certificates_in(&easy, certificate_path);
        }
        if tls::configure_certificate_verification(&easy, &websocket.aia_collector) != CURLE_OK {
            websocket.fail_later();
            return websocket;
        }

        let mut curl_headers = StringList::new();
        // NB: Only a webRequest listener of an extension takes the Origin header away.
        if !origin.is_empty() {
            curl_headers.append([b"Origin: ", origin.as_slice()].concat());
        }
        // NB: libcurl sends this key instead of generating one, so that the protocol can check the server's response
        //     against it.
        let key = websocket.protocol.borrow_mut().opening_handshake_key().to_owned();
        curl_headers.append(format!("Sec-WebSocket-Key: {key}"));
        for header in &headers {
            // NB: A header given here replaces the one libcurl would send, and the client must not be able to
            //     override the handshake headers.
            if libwebsocket_rust::is_handshake_header(&header.name) {
                continue;
            }
            // curl will discard headers with empty values unless we pass the header name followed by a semicolon.
            let header_string = if header.value.is_empty() {
                [header.name.as_slice(), b";"].concat()
            } else {
                [header.name.as_slice(), b": ", header.value.as_slice()].concat()
            };
            curl_headers.append(header_string);
        }
        if !protocols.is_empty() {
            curl_headers.append([b"Sec-WebSocket-Protocol: ", join(&protocols).as_slice()].concat());
        }
        if !extensions.is_empty() {
            curl_headers.append([b"Sec-WebSocket-Extensions: ", join(&extensions).as_slice()].concat());
        }
        easy.set_list(CURLOPT_HTTPHEADER, curl_headers);

        let mut resolve_list = StringList::new();
        for entry in [resolve_entry, server.curl_resolve_entry_for_proxy(proxy.as_ref())]
            .into_iter()
            .flatten()
        {
            resolve_list.append(entry);
        }
        easy.set_list(CURLOPT_RESOLVE, resolve_list);

        server.register_transfer(easy.as_ptr(), Transfer::WebSocket(websocket.this.clone()));
        websocket.multi.add(&easy);
        *websocket.easy.borrow_mut() = Some(Rc::new(easy));
        websocket
    }

    fn add_network_usage(&self, download_bytes: usize, upload_bytes: usize) {
        let (client_id, page_id) = self.performance_origin;
        self.server
            .network_usage
            .add(client_id, page_id, download_bytes as u64, upload_bytes as u64);
    }

    fn transport_failed(&self) {
        self.protocol.borrow_mut().transport_failed();
        self.pump();
    }

    pub fn ready_state(&self) -> ReadyState {
        self.protocol.borrow().ready_state()
    }

    pub fn has_room_for_fragment(&self, size: usize) -> bool {
        self.protocol.borrow().has_room_for_fragment(size)
    }

    pub fn send(&self, data: &[u8], is_text: bool, is_final_fragment: bool) {
        self.protocol.borrow_mut().send(data, is_text, is_final_fragment);
        self.pump();
    }

    pub fn close(&self, code: u16, reason: &[u8]) {
        self.stop_web_request();
        self.protocol.borrow_mut().close(code, reason);
        self.pump();
    }

    /// Sends all that the client still has to send, however much is yet to be written, and closes. Without room for
    /// that, this does nothing.
    pub fn send_rest_and_close(&self, fragments: Vec<RequestServer_WebSocketFragment>, code: u16, reason: &[u8]) {
        let size = fragments
            .iter()
            .map(|fragment| fragment.data.len() as u64 + FRAGMENT_OVERHEAD)
            .sum();
        if !self.finish(size) {
            return;
        }
        for fragment in fragments {
            self.protocol
                .borrow_mut()
                .send(&fragment.data, fragment.is_text, fragment.is_final);
        }
        self.close(code, reason);
    }

    fn is_finishing(&self) -> bool {
        self.finishing_reservation.borrow().is_some()
    }

    /// Takes a share of the memory for what is still to be written, and for this much that comes on top of it, and
    /// limits how long the connection goes on from now. Returns false if there is no room.
    pub fn finish(&self, unsent_size: u64) -> bool {
        if self.is_finishing() {
            return true;
        }
        let unwritten_size = self.protocol.borrow().unwritten_message_size();
        let size = unwritten_size
            .saturating_add(unsent_size)
            .saturating_add(self.handshake_size.get());
        let reservation = self.server.reserve_for_finishing_websocket(self.site.clone(), size);
        if reservation.is_none() {
            return false;
        }
        *self.finishing_reservation.borrow_mut() = reservation;

        let this = self.this.clone();
        *self.finishing_timer.borrow_mut() = Some(tokio::task::spawn_local(async move {
            tokio::time::sleep(FINISHING_TIME_LIMIT).await;
            if let Some(this) = this.upgrade() {
                // NB: Giving up aborts the stored timer, which is this very task.
                drop(this.finishing_timer.borrow_mut().take());
                this.give_up();
            }
        }));
        true
    }

    /// Goes on only until everything is written, and then ends.
    pub fn did_lose_client(&self) {
        *self.client.borrow_mut() = Weak::new();
        self.stop_web_request();
        self.protocol.borrow_mut().discard_incoming_messages();
        // NB: A client that ends in an orderly way closes its WebSockets. Otherwise, messages may be missing, and the
        //     server must not take what it got for all of them.
        self.gives_up_once_written.set(self.ready_state() == ReadyState::Open);
        self.pump();

        // NB: The share of the memory that this takes counts only what is still to be written and what libcurl keeps.
        self.web_request.borrow_mut().take();
        self.web_request_response_headers.take();
        self.cookie_context.borrow_mut().take();
        // NB: The bytes have to stay in one piece. Over TLS, a write that blocked must be tried again with as many.
        let mut pending_write = Vec::from(self.pending_write.take());
        pending_write.shrink_to(pending_write.len() + MAXIMUM_UNWRITTEN_CONTROL_FRAMES_SIZE);
        *self.pending_write.borrow_mut() = pending_write.into();
    }

    /// Ends the connection without a closing handshake.
    pub fn give_up(&self) {
        self.stop_web_request();
        self.protocol.borrow_mut().give_up();
        self.pump();
    }

    /// Tells the UI process that the client stopped the request of the opening handshake, unless its end was reported
    /// already. A handshake whose response was accepted may still wait for its cookies to be stored before it opens.
    pub fn stop_web_request(&self) {
        self.report_web_request_finish(None, true);
        // NB: The connection does not go on with what the listeners decide about the response.
        self.web_request_response.borrow_mut().take();
    }

    /// Tells the UI process, once, that the request of the opening handshake finished, if the webRequest listeners of
    /// extensions see it: with the accepting response, a network error, or because the client stopped it.
    fn report_web_request_finish(&self, network_error: Option<Requests_NetworkError>, was_stopped: bool) {
        let mut web_request = self.web_request.borrow_mut();
        let Some(web_request) = web_request.as_mut() else {
            return;
        };
        let awaited_web_request_id = self
            .web_request_response
            .borrow()
            .as_ref()
            .map_or(0, |(web_request_id, _, _)| *web_request_id);
        let response_headers = if network_error.is_none() && !was_stopped {
            self.web_request_response_headers.take()
        } else {
            Vec::new()
        };
        web_request.report_finish(
            &self.server,
            self.performance_origin.0,
            response_headers,
            network_error,
            was_stopped,
            awaited_web_request_id,
        );
    }

    /// Goes on with what the webRequest listeners of extensions decided about the server's response.
    pub fn notify_web_request_decided(&self, decision: WebRequestDecision) {
        let response = self
            .web_request_response
            .borrow_mut()
            .take_if(|(web_request_id, _, _)| *web_request_id == decision.web_request_id);
        let Some((_, socket, handshake_response)) = response else {
            return;
        };
        if let Some(web_request) = self.web_request.borrow_mut().as_mut() {
            web_request.note_extension_request_id(decision.extension_request_id);
            if decision.cancel {
                // NB: The UI process reports a request that a listener canceled itself.
                web_request.did_cancel();
            }
        }
        if decision.cancel {
            drop(socket);
            return self.transport_failed();
        }
        // INTEROP: A listener cannot redirect the opening handshake of a WebSocket, as in other browsers.
        // NB: The cookies that are stored are those of the headers that the listeners left, as for other requests.
        let set_cookies = match decision.headers {
            Some(headers) => {
                let set_cookies = headers
                    .iter()
                    .filter(|header| header.name.0.eq_ignore_ascii_case(b"Set-Cookie"))
                    .map(|header| header.value.0.clone())
                    .collect();
                *self.web_request_response_headers.borrow_mut() = headers;
                set_cookies
            }
            None => set_cookies_of(&response_headers_of(&handshake_response)),
        };
        self.handshake_response_arrived(handshake_response, &set_cookies, socket);
    }

    // NB: The caller has not stored the WebSocket yet, and the client must only hear of the failure after it has.
    fn fail_later(&self) {
        let this = self.this.clone();
        tokio::task::spawn_local(async move {
            if let Some(this) = this.upgrade() {
                this.transport_failed();
            }
        });
    }

    /// Called when libcurl is done connecting, and with the opening handshake if it got that far.
    pub fn connect_finished(&self, result: c_int) {
        let socket = (result == CURLE_OK).then(|| self.upgraded_socket()).flatten();
        let Some(socket) = socket else {
            let network_error = if result == CURLE_OK {
                Requests_NetworkError::Unknown
            } else {
                curl_code_to_network_error(result)
            };
            self.report_web_request_finish(Some(network_error), false);
            return self.transport_failed();
        };

        let handshake_response = self.handshake_response.take();
        if let Some(web_request) = self.web_request.borrow_mut().as_mut() {
            let response_headers = response_headers_of(&handshake_response);
            *self.web_request_response_headers.borrow_mut() = to_wire_headers(&response_headers);
            let client_id = self.performance_origin.0;
            if let Some(web_request_id) = web_request.ask(
                &self.server,
                client_id,
                WebSocketWebRequestStep::HeadersReceived,
                &response_headers,
            ) {
                self.server
                    .wait_for_websocket_web_request_decision(web_request_id, client_id, self.id);
                *self.web_request_response.borrow_mut() = Some((web_request_id, socket, handshake_response));
                return;
            }
        }
        let set_cookies = set_cookies_of(&response_headers_of(&handshake_response));
        self.handshake_response_arrived(handshake_response, &set_cookies, socket);
    }

    /// Goes on with the server's response to the opening handshake, and the values of the Set-Cookie headers to store.
    fn handshake_response_arrived(&self, handshake_response: Vec<u8>, set_cookies: &[Vec<u8>], socket: Socket) {
        self.protocol
            .borrow_mut()
            .transport_connected_and_received_handshake_response(&handshake_response);

        // https://fetch.spec.whatwg.org/#concept-http-network-fetch
        // 17. If includeCredentials is true, then the user agent should parse and store response `Set-Cookie` headers
        //     given request and response.
        // NB: The client learns that the connection is open only once they are stored, so that it finds them there.
        if self.ready_state() == ReadyState::Open
            && let Some(store_request_id) = self.store_cookies_from(set_cookies)
        {
            *self.cookie_storage.borrow_mut() = Some((store_request_id, socket));
            return;
        }
        self.start_io(socket);
    }

    fn start_io(&self, socket: Socket) {
        self.pump();
        if self.easy.borrow().is_none() {
            return;
        }

        // NB: The server may have sent data right after its handshake response, so the task reads before it first
        //     waits.
        let io_task = tokio::task::spawn_local(Self::run(self.this.clone(), socket));
        *self.io_task.borrow_mut() = Some(io_task);
    }

    /// Asks the UI process to store the cookies that the values of the Set-Cookie headers set. Returns the ID of the
    /// storage request, unless there is nothing to store.
    fn store_cookies_from(&self, set_cookies: &[Vec<u8>]) -> Option<u64> {
        let context = self.cookie_context.borrow();
        let context = context.as_ref()?;
        let client = self.client.borrow().upgrade()?;
        let cookies: Vec<_> = set_cookies
            .iter()
            .filter_map(|value| {
                let value = std::str::from_utf8(value).ok()?;
                parse_cookie(&context.path, value.trim_matches([' ', '\t']))
            })
            .map(to_wire_cookie)
            .collect();
        if cookies.is_empty() || !self.server.has_control_connection() {
            return None;
        }

        let store_request_id = self.server.allocate_response_storage_request_id();
        let is_sent = self.server.post_to_control(
            request_server_control_client::messages::StoreResponseCookiesAndHstsPolicy {
                client_id: client.id,
                request_id: self.id,
                store_request_id,
                url: context.url.clone(),
                partition_context: context.partition_context.clone(),
                same_site_context: context.same_site_context,
                cookies,
                hsts_policy: None,
                rejected_authentication_entry_id: None,
                rejected_authentication_realm: None,
            },
        );
        is_sent.then_some(store_request_id)
    }

    pub fn notify_stored_cookies(&self, store_request_id: u64) {
        let storage = self
            .cookie_storage
            .borrow_mut()
            .take_if(|(id, _)| *id == store_request_id);
        if let Some((_, socket)) = storage {
            self.start_io(socket);
        }
    }

    /// Returns a socket for the connection, if the server accepted the opening handshake.
    fn upgraded_socket(&self) -> Option<Socket> {
        let easy = self.easy()?;

        // NB: curl can finish the transfer successfully when the server closes the connection without sending a
        //     response to the opening handshake. Only a 101 response completes the handshake.
        if easy.long_info(CURLINFO_RESPONSE_CODE) != Some(101) {
            return None;
        }
        // NB: The I/O task watches a duplicate of the socket, which stays valid whenever libcurl closes its own.
        easy.duplicate_active_socket()
    }

    /// The easy handle, while the WebSocket has a connection, or is making one.
    fn easy(&self) -> Option<Rc<Easy>> {
        self.easy.borrow().clone()
    }

    /// Reads what arrives on the connection, and writes what libcurl did not accept right away.
    async fn run(this: Weak<WebSocket>, socket: Socket) {
        let fail = || {
            if let Some(this) = this.upgrade() {
                this.transport_failed();
            }
        };

        let Ok(socket) = WatchedSocket::new(socket, Interest::READABLE | Interest::WRITABLE) else {
            return fail();
        };

        loop {
            let Some(websocket) = this.upgrade() else {
                return;
            };
            if !websocket.read_from_connection() {
                return;
            }
            let interest = if websocket.pending_write.borrow().is_empty() {
                Interest::READABLE
            } else {
                Interest::READABLE | Interest::WRITABLE
            };
            // NB: The task must not keep the WebSocket alive while it waits, or it would never be dropped.
            let has_more_to_write = websocket.has_more_to_write.clone();
            drop(websocket);

            tokio::select! {
                readiness = socket.ready(interest) => {
                    let Ok(readiness) = readiness else {
                        return fail();
                    };
                    let is_broken = readiness.ready().is_error();
                    readiness.clear();
                    let Some(websocket) = this.upgrade() else {
                        return;
                    };
                    if is_broken || !websocket.flush_pending_write() {
                        return fail();
                    }
                    websocket.pump();
                }
                () = has_more_to_write.notified() => {}
            }
        }
    }

    /// Passes everything libcurl has received to the protocol. Returns false once the connection is over.
    fn read_from_connection(&self) -> bool {
        // "Wait on the socket only if curl_easy_recv returns CURLE_AGAIN. The reason for this is libcurl or the SSL
        // library may internally cache some data, therefore you should call curl_easy_recv until all data is read
        // which would include any cached data."
        let mut buffer = vec![0u8; 65536];
        loop {
            let Some(easy) = self.easy() else {
                return false;
            };
            let (result, byte_count) = easy.receive(&mut buffer);
            drop(easy);
            if result == CURLE_AGAIN {
                return true;
            }
            if result != CURLE_OK {
                ak::warnln!("Failed to read from WebSocket: {}", curl::error_string(result));
                // NB: Everything that arrived before the error has been handled already, including a Close frame
                //     that the server may have sent right before dropping the connection.
                self.transport_failed();
                return false;
            }
            // "Reading exactly 0 bytes indicates a closed connection." which may be part of the closing handshake.
            if byte_count == 0 {
                self.protocol.borrow_mut().transport_closed();
                self.pump();
                return false;
            }

            self.add_network_usage(byte_count, 0);
            self.protocol.borrow_mut().transport_received(&buffer[..byte_count]);
            self.pump();
        }
    }

    /// Writes as much of `pending_write` as the connection accepts. Returns false if the connection failed.
    fn flush_pending_write(&self) -> bool {
        let Some(easy) = self.easy() else {
            return true;
        };

        let mut written = 0;
        let mut is_working = true;
        {
            let mut pending_write = self.pending_write.borrow_mut();
            while !pending_write.is_empty() {
                let next_bytes = pending_write.as_slices().0;
                let (result, sent) = easy.send(&next_bytes[..next_bytes.len().min(MAXIMUM_WRITE_SIZE)]);
                if result != CURLE_OK && result != CURLE_AGAIN {
                    ak::warnln!("Failed to send to WebSocket: {}", curl::error_string(result));
                    is_working = false;
                    break;
                }
                written += sent;
                pending_write.drain(..sent);
                if sent > 0 {
                    continue;
                }
                if result != CURLE_AGAIN {
                    ak::warnln!("Failed to make progress sending to WebSocket");
                    is_working = false;
                }
                break;
            }
        }

        // Reported once per flush, as each report becomes a message to the client.
        if written > 0 {
            self.add_network_usage(0, written);
            self.protocol.borrow_mut().transport_wrote(written);
            // NB: The server can only answer our Close frame once it has everything that we sent before it.
            if self.closing_handshake_timer.borrow().is_some() {
                self.start_closing_handshake_timer();
            }
        }
        is_working
    }

    /// Acts on what the protocol produced: writes its outgoing bytes, and reports its events to the client.
    fn pump(&self) {
        loop {
            let outgoing_bytes = self.protocol.borrow_mut().take_outgoing_bytes();
            if !outgoing_bytes.is_empty() {
                {
                    // OPTIMIZATION: With nothing queued ahead of them, the bytes are moved instead of copied.
                    let mut pending_write = self.pending_write.borrow_mut();
                    if pending_write.is_empty() {
                        *pending_write = outgoing_bytes.into();
                    } else {
                        pending_write.extend(&outgoing_bytes);
                    }
                }
                if !self.flush_pending_write() {
                    self.pending_write.borrow_mut().clear();
                    self.protocol.borrow_mut().transport_failed();
                    continue;
                }
                if !self.pending_write.borrow().is_empty() {
                    self.has_more_to_write.notify_one();
                }
            }

            let event = self.protocol.borrow_mut().poll_event();
            let Some(event) = event else {
                if self.protocol.borrow().has_outgoing_bytes() {
                    continue;
                }
                if self.gives_up_once_written.get() && self.pending_write.borrow().is_empty() {
                    self.gives_up_once_written.set(false);
                    self.give_up();
                }
                return;
            };
            self.handle_event(event);
        }
    }

    fn stop_closing_handshake_timer(&self) {
        if let Some(timer) = self.closing_handshake_timer.borrow_mut().take() {
            timer.abort();
        }
    }

    fn start_closing_handshake_timer(&self) {
        self.stop_closing_handshake_timer();
        let this = self.this.clone();
        let timer = tokio::task::spawn_local(async move {
            tokio::time::sleep(CLOSING_HANDSHAKE_TIMEOUT).await;
            if let Some(this) = this.upgrade() {
                // NB: The timeout changes the ready state, which aborts the stored timer. That timer is this very task,
                //     so it is taken out first.
                drop(this.closing_handshake_timer.borrow_mut().take());
                this.protocol.borrow_mut().closing_handshake_timed_out();
                this.pump();
            }
        });
        *self.closing_handshake_timer.borrow_mut() = Some(timer);
    }

    fn handle_event(&self, event: Event) {
        use request_client::messages::{
            WebsocketClosed, WebsocketConnected, WebsocketErrored, WebsocketReadyStateChanged, WebsocketReceived,
            WebsocketReceivedShared, WebsocketSubprotocol, WebsocketTransmitted,
        };

        let client = self.client.borrow().upgrade();
        let websocket_id = self.id;
        fn post_with(client: Option<&Rc<Client>>, message: impl libipc_rust::wire::EndpointMessage) {
            if let Some(client) = client {
                client.post(message);
            }
        }

        match event {
            Event::ReadyStateChange(ready_state) => {
                self.stop_closing_handshake_timer();
                if ready_state == ReadyState::Closing {
                    self.start_closing_handshake_timer();
                }
                post_with(
                    client.as_ref(),
                    WebsocketReadyStateChanged {
                        websocket_id,
                        ready_state: ready_state as u32,
                    },
                );
            }
            Event::Subprotocol(subprotocol) => post_with(
                client.as_ref(),
                WebsocketSubprotocol {
                    websocket_id,
                    subprotocol: ByteString(subprotocol),
                },
            ),
            Event::Open => {
                self.report_web_request_finish(None, false);
                post_with(client.as_ref(), WebsocketConnected { websocket_id });
            }
            Event::Message(message) => {
                if client.is_none() {
                    return;
                }
                // NB: Large messages can exceed the limit of an IPC message, and need shared memory.
                if message.data.len() < SHARED_MEMORY_THRESHOLD {
                    post_with(
                        client.as_ref(),
                        WebsocketReceived {
                            websocket_id,
                            is_text: message.is_text,
                            data: message.data,
                        },
                    );
                    return;
                }
                match anonymous_buffer_with(&message.data) {
                    Ok(data) => post_with(
                        client.as_ref(),
                        WebsocketReceivedShared {
                            websocket_id,
                            is_text: message.is_text,
                            data,
                        },
                    ),
                    Err(error) => {
                        // NB: Sending it inline may exceed the IPC limit, and WebSocket messages cannot be skipped.
                        ak::warnln!(
                            "WebSocket: Failed to allocate shared memory for {} bytes: {error}",
                            message.data.len()
                        );
                        post_with(
                            client.as_ref(),
                            WebsocketErrored {
                                websocket_id,
                                message: libwebsocket_rust::Error::ServerClosedSocket as i32,
                            },
                        );
                        self.protocol
                            .borrow_mut()
                            .close(CloseStatusCode::MessageTooBig as u16, b"Message too big");
                    }
                }
            }
            Event::MessageBytesTransmitted {
                byte_count,
                fragment_count,
            } => post_with(
                client.as_ref(),
                WebsocketTransmitted {
                    websocket_id,
                    message_byte_count: byte_count,
                    fragment_count,
                },
            ),
            Event::Error(error) => {
                // NB: An error before the connection opened failed the opening handshake, which the protocol may have
                //     refused.
                self.report_web_request_finish(Some(Requests_NetworkError::Unknown), false);
                post_with(
                    client.as_ref(),
                    WebsocketErrored {
                        websocket_id,
                        message: error as i32,
                    },
                );
            }
            Event::Close {
                code,
                reason,
                was_clean,
            } => {
                // The connection is over, and the transport is to be discarded once the outgoing bytes that remain
                // have been offered to it.
                let outgoing_bytes = self.protocol.borrow_mut().take_outgoing_bytes();
                if !outgoing_bytes.is_empty() {
                    self.pending_write.borrow_mut().extend(&outgoing_bytes);
                    self.flush_pending_write();
                }
                self.discard_connection();

                post_with(
                    client.as_ref(),
                    WebsocketClosed {
                        websocket_id,
                        code,
                        reason: ByteString(reason),
                        clean: was_clean,
                    },
                );
                if let Some(client) = &client {
                    client.remove_websocket_later(websocket_id);
                } else {
                    self.server.remove_websocket_without_client_later(self.this.clone());
                }
            }
        }
    }

    fn discard_connection(&self) {
        if let Some(timer) = self.finishing_timer.borrow_mut().take() {
            timer.abort();
        }
        drop(self.finishing_reservation.borrow_mut().take());
        if let Some(timer) = self.closing_handshake_timer.borrow_mut().take() {
            timer.abort();
        }
        // NB: This may be the running task itself, which then ends at its next await.
        if let Some(io_task) = self.io_task.borrow_mut().take() {
            io_task.abort();
        }

        if let Some(easy) = self.easy.borrow_mut().take() {
            self.server.unregister_transfer(easy.as_ptr());
            self.multi.remove(&easy);
        }
        self.pending_write.borrow_mut().clear();
    }
}

/// Collects one header line of the server's response to the opening handshake.
unsafe extern "C" fn on_handshake_response_header(
    buffer: *mut c_char,
    size: usize,
    count: usize,
    user_data: *mut c_void,
) -> usize {
    let total_size = size * count;
    // SAFETY: libcurl passes the WebSocket that the easy handle was given, which is alive while the handle is, and
    //         `total_size` bytes of a header line.
    let (websocket, line) = unsafe {
        (
            &*user_data.cast::<WebSocket>(),
            ak::slice_from_raw_parts(buffer.cast::<u8>().cast_const(), total_size),
        )
    };
    websocket
        .handshake_size
        .update(|size| size + (line.len() + HANDSHAKE_HEADER_OVERHEAD) as u64);
    let mut handshake_response = websocket.handshake_response.borrow_mut();
    // A status line starts another response, such as the one that follows an interim response.
    if line.starts_with(b"HTTP/") {
        handshake_response.clear();
    }
    handshake_response.extend_from_slice(line);
    total_size
}

impl Drop for WebSocket {
    fn drop(&mut self) {
        self.discard_connection();
    }
}
