/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Name resolution: the runtime of the thread drives a resolver, which says what to connect to, what to send, and
//! which names to hand to the system resolver.

use core::ffi::{c_long, c_void};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::CString;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use libdns_rust::message::{Class, ResourceType};
use libdns_rust::resolver::{
    Action, AddressFamily, ConnectKind, ConnectionId, LookupId, LookupOptions, LookupResult, ServerConfig,
    ServerTransport, SystemRequestId,
};
use tokio::io::Interest;
use tokio::net::UdpSocket;
use tokio::sync::{Notify, oneshot};
use tokio::task::JoinHandle;

use crate::curl::{self, Multi};
use crate::curl_sys::*;
use crate::server::Server;
use crate::socket::{self, Socket, WatchedSocket};
use crate::tls;

/// The connect and handshake take as long as this at most; the resolver gives up on its own a little later.
const CONNECT_TIMEOUT_IN_SECONDS: c_long = 10;

/// The DNS server that the user configured, if any, and how to use it.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct DnsSettings {
    /// Without a server, the system resolver looks every name up.
    pub server_hostname: Option<String>,
    pub port: u16,
    pub use_dns_over_tls: bool,
    pub validate_dnssec_locally: bool,
    /// Names within these domains resolve to loopback, as names within "localhost" do.
    pub loopback_domains: Vec<String>,
}

impl DnsSettings {
    fn server(&self) -> Option<ServerConfig> {
        Some(ServerConfig {
            host: self.server_hostname.clone()?,
            port: self.port,
            transport: if self.use_dns_over_tls {
                ServerTransport::Tls
            } else {
                ServerTransport::Udp
            },
        })
    }
}

type LookupOutcome = Result<Arc<LookupResult>, String>;

/// A TCP connection to the DNS server, with TLS or without, that libcurl makes and that DNS is then spoken over.
struct Stream {
    easy: *mut CURL,
    resolve_list: *mut curl_slist,
    pending_write: RefCell<Vec<u8>>,
    is_connected: Cell<bool>,
    is_closed: Cell<bool>,
    /// Tells the task that reads and writes the stream that there is more to write than libcurl took.
    has_more_to_write: Notify,
    io_task: RefCell<Option<JoinHandle<()>>>,
}

impl Stream {
    /// Sends what is waiting to be sent, as far as the connection takes it. Returns false if the connection failed.
    fn flush(&self) -> bool {
        let mut pending_write = self.pending_write.borrow_mut();
        let mut offset = 0;
        while offset < pending_write.len() {
            let mut sent = 0;
            // SAFETY: The easy handle is alive, and the bytes that are passed are those of the buffer.
            let result = unsafe {
                curl_easy_send(
                    self.easy,
                    pending_write[offset..].as_ptr().cast(),
                    pending_write.len() - offset,
                    &raw mut sent,
                )
            };
            if result != CURLE_OK && result != CURLE_AGAIN {
                ak::warnln!("DNS: Sending to the DNS server failed: {}", curl::error_string(result));
                return false;
            }
            offset += sent;
            if sent > 0 {
                continue;
            }
            if result == CURLE_AGAIN {
                break;
            }
            return false;
        }
        pending_write.drain(..offset);
        true
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        if let Some(io_task) = self.io_task.borrow_mut().take() {
            io_task.abort();
        }
        // SAFETY: The handle is alive and in no multi handle, and nothing uses it or its list after this.
        unsafe {
            curl_easy_cleanup(self.easy);
            curl_slist_free_all(self.resolve_list);
        }
    }
}

enum Connection {
    Udp {
        socket: Rc<UdpSocket>,
        reader: JoinHandle<()>,
    },
    Stream(Rc<Stream>),
}

/// A name that the system resolver is looking up for the resolver.
struct SystemRequest {
    task: JoinHandle<()>,
    /// What the UI process knows the lookup by, if it is the one that makes it.
    remote_resolution_id: Option<u64>,
    /// Tells a lookup that still waits for a thread that it is no longer wanted.
    is_abandoned: Arc<AtomicBool>,
}

pub struct Resolver {
    this: Weak<Resolver>,
    server: Weak<Server>,
    resolver: RefCell<libdns_rust::resolver::Resolver>,
    is_running_actions: Cell<bool>,
    lookups: RefCell<HashMap<LookupId, oneshot::Sender<LookupOutcome>>>,
    connections: RefCell<HashMap<ConnectionId, Connection>>,
    system_requests: RefCell<HashMap<SystemRequestId, SystemRequest>>,
    /// Shared with the task that waits for the deadline, which must not hold on to the resolver while it waits.
    deadline_changed: Rc<Notify>,
    timer: RefCell<Option<JoinHandle<()>>>,
    /// The multi handle that the streams to the DNS server connect in. They belong to no client.
    stream_multi: RefCell<Option<Rc<Multi>>>,
}

fn is_ipv6_globally_reachable() -> bool {
    // 2001:4860:4860::8888, a public DNS server.
    const PROBE_ADDRESS: Ipv6Addr = Ipv6Addr::new(0x2001, 0x4860, 0x4860, 0, 0, 0, 0, 0x8888);

    // NB: Connecting a datagram socket sends nothing. It only has the system pick the route, and with it the address
    //     that packets to the destination would come from.
    let local_address = std::net::UdpSocket::bind((Ipv6Addr::UNSPECIFIED, 0)).and_then(|socket| {
        socket.connect((PROBE_ADDRESS, 443))?;
        socket.local_addr()
    });
    let Ok(SocketAddr::V6(local_address)) = local_address else {
        return false;
    };
    let segments = local_address.ip().segments();

    // A link-local address (fe80::/10) reaches no further than the link, and a Teredo address (2001::/32) tunnels
    // IPv6 over IPv4 too unreliably to prefer it.
    if segments[0] & 0xffc0 == 0xfe80 {
        return false;
    }
    !(segments[0] == 0x2001 && segments[1] == 0)
}

/// What the system resolver is called with and answers with, which each system has its own names for.
#[cfg(unix)]
mod system_resolver {
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

    pub use libc::{addrinfo, freeaddrinfo, getaddrinfo};

    pub const AF_INET: i32 = libc::AF_INET;
    pub const AF_INET6: i32 = libc::AF_INET6;
    pub const SOCK_STREAM: i32 = libc::SOCK_STREAM;

    pub fn error_string(status: i32) -> String {
        // SAFETY: The system returns a string that lives as long as the process for any status.
        let message = unsafe { std::ffi::CStr::from_ptr(libc::gai_strerror(status)) };
        message.to_string_lossy().into_owned()
    }

    /// # Safety
    /// `entry` must point to a live entry of a list that the system resolver answered with.
    pub unsafe fn address_of(entry: *const addrinfo) -> Option<IpAddr> {
        // SAFETY: The caller gave a live entry, whose address is of the family that the entry says it is.
        unsafe {
            match (*entry).ai_family {
                AF_INET => {
                    let address = &*(*entry).ai_addr.cast::<libc::sockaddr_in>();
                    Some(IpAddr::V4(Ipv4Addr::from(address.sin_addr.s_addr.to_ne_bytes())))
                }
                AF_INET6 => {
                    let address = &*(*entry).ai_addr.cast::<libc::sockaddr_in6>();
                    Some(IpAddr::V6(Ipv6Addr::from(address.sin6_addr.s6_addr)))
                }
                _ => None,
            }
        }
    }
}

/// What the system resolver is called with and answers with, which each system has its own names for.
#[cfg(windows)]
mod system_resolver {
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

    use windows_sys::Win32::Networking::WinSock;
    pub use windows_sys::Win32::Networking::WinSock::{ADDRINFOA as addrinfo, freeaddrinfo, getaddrinfo};

    pub const AF_INET: i32 = WinSock::AF_INET as i32;
    pub const AF_INET6: i32 = WinSock::AF_INET6 as i32;
    pub const SOCK_STREAM: i32 = WinSock::SOCK_STREAM;

    pub fn error_string(status: i32) -> String {
        std::io::Error::from_raw_os_error(status).to_string()
    }

    /// # Safety
    /// `entry` must point to a live entry of a list that the system resolver answered with.
    pub unsafe fn address_of(entry: *const addrinfo) -> Option<IpAddr> {
        // SAFETY: The caller gave a live entry, whose address is of the family that the entry says it is.
        unsafe {
            match (*entry).ai_family {
                AF_INET => {
                    let address = &*(*entry).ai_addr.cast::<WinSock::SOCKADDR_IN>();
                    Some(IpAddr::V4(Ipv4Addr::from(address.sin_addr.S_un.S_addr.to_ne_bytes())))
                }
                AF_INET6 => {
                    let address = &*(*entry).ai_addr.cast::<WinSock::SOCKADDR_IN6>();
                    Some(IpAddr::V6(Ipv6Addr::from(address.sin6_addr.u.Byte)))
                }
                _ => None,
            }
        }
    }
}

/// Looks a name up with the system resolver, which blocks.
fn resolve_with_system_resolver(name: &str, family: AddressFamily) -> Result<Vec<IpAddr>, String> {
    use system_resolver::{AF_INET, AF_INET6, SOCK_STREAM, address_of, addrinfo, freeaddrinfo, getaddrinfo};

    let name = CString::new(name).map_err(|_| "The name has a NUL byte".to_owned())?;

    // SAFETY: A zeroed addrinfo is one that hints at nothing.
    let mut hints: addrinfo = unsafe { std::mem::zeroed() };
    hints.ai_family = match family {
        AddressFamily::V4 => AF_INET,
        AddressFamily::V6 => AF_INET6,
    };
    hints.ai_socktype = SOCK_STREAM;

    let mut results: *mut addrinfo = std::ptr::null_mut();
    // SAFETY: The name and the hints are valid for the call, which writes a list to `results` if it succeeds.
    let status = unsafe {
        getaddrinfo(
            name.as_ptr().cast(),
            std::ptr::null(),
            &raw const hints,
            &raw mut results,
        )
    };
    if status != 0 {
        return Err(system_resolver::error_string(status));
    }

    let mut addresses = Vec::new();
    let mut result = results;
    while !result.is_null() {
        // SAFETY: The list is alive until it is freed below.
        unsafe {
            addresses.extend(address_of(result));
            result = (*result).ai_next;
        }
    }
    // SAFETY: The system allocated the list, and nothing uses it after this.
    unsafe { freeaddrinfo(results) };

    Ok(addresses)
}

impl Resolver {
    /// Makes a resolver, which must be made and used inside a `tokio::task::LocalSet`.
    pub fn new(server: &Rc<Server>, settings: &DnsSettings) -> Rc<Self> {
        let mut resolver = libdns_rust::resolver::Resolver::new(
            Box::new(is_ipv6_globally_reachable),
            Box::new(|| {
                let mut id = [0; 2];
                getrandom::fill(&mut id).ok().map(|()| u16::from_ne_bytes(id))
            }),
        );
        resolver.set_server(settings.server(), Instant::now());
        resolver.set_loopback_domains(settings.loopback_domains.clone());

        let resolver = Rc::new_cyclic(|this| Self {
            this: this.clone(),
            server: Rc::downgrade(server),
            resolver: RefCell::new(resolver),
            is_running_actions: Cell::new(false),
            lookups: RefCell::default(),
            connections: RefCell::default(),
            system_requests: RefCell::default(),
            deadline_changed: Rc::default(),
            timer: RefCell::default(),
            stream_multi: RefCell::default(),
        });

        let weak_resolver = Rc::downgrade(&resolver);
        let deadline_changed = resolver.deadline_changed.clone();
        *resolver.timer.borrow_mut() = Some(tokio::task::spawn_local(async move {
            loop {
                // NB: The task must not keep the resolver alive while it waits, or nothing could let go of the
                //     resolver, and what it looked up for a private session would outlive that session.
                let Some(deadline) = weak_resolver
                    .upgrade()
                    .map(|resolver| resolver.resolver.borrow().next_deadline())
                else {
                    return;
                };
                match deadline {
                    None => deadline_changed.notified().await,
                    Some(deadline) => {
                        if tokio::time::timeout_at(deadline.into(), deadline_changed.notified())
                            .await
                            .is_err()
                        {
                            let Some(resolver) = weak_resolver.upgrade() else {
                                return;
                            };
                            resolver.resolver.borrow_mut().on_tick(Instant::now());
                            resolver.run_actions();
                        }
                    }
                }
            }
        }));

        resolver.run_actions();
        resolver
    }

    /// Uses the server that the settings name from now on, and forgets everything that was looked up before.
    pub fn reset(&self, settings: &DnsSettings) {
        let now = Instant::now();
        {
            let mut resolver = self.resolver.borrow_mut();
            resolver.set_server(settings.server(), now);
            resolver.reset_connection(now);
        }
        self.run_actions();
    }

    /// Looks up the addresses of a name.
    pub async fn lookup(&self, name: &str, options: LookupOptions) -> LookupOutcome {
        let (sender, receiver) = oneshot::channel();
        {
            let lookup = self.resolver.borrow_mut().lookup(
                name,
                Class::IN,
                &[ResourceType::A, ResourceType::AAAA],
                options,
                Instant::now(),
            );
            self.lookups.borrow_mut().insert(lookup, sender);
        }
        self.run_actions();
        receiver
            .await
            .unwrap_or_else(|_| Err("The resolver is gone".to_owned()))
    }

    /// Does what the resolver asks for, until it asks for nothing more.
    fn run_actions(&self) {
        // The outer call takes the actions that the calls below queue.
        if self.is_running_actions.replace(true) {
            return;
        }
        loop {
            let action = self.resolver.borrow_mut().take_action();
            let Some(action) = action else {
                break;
            };
            match action {
                Action::Connect {
                    connection,
                    kind,
                    address,
                    server_name,
                } => self.connect(connection, kind, address, &server_name),
                Action::Write { connection, bytes } => self.write(connection, &bytes),
                Action::Close { connection } => {
                    self.close(connection);
                }
                Action::SystemResolve { request, name, family } => {
                    self.resolve_with_system_resolver(request, name, family);
                }
                Action::CancelSystemResolve { request } => self.cancel_system_resolution(request),
                Action::LookupDone { lookup, result } => {
                    let result = result.map_err(|error| {
                        if let Some(detail) = &error.detail {
                            ak::warnln!("DNS: {}: {detail}", error.message);
                        }
                        error.message.to_owned()
                    });
                    if let Some(sender) = self.lookups.borrow_mut().remove(&lookup) {
                        // NB: Whoever made the lookup may have stopped waiting for it.
                        let _ = sender.send(result);
                    }
                }
            }
        }
        self.is_running_actions.set(false);
        self.deadline_changed.notify_one();
    }

    /// Tells the resolver something from the top of the event loop, and does what it then asks for.
    fn notify_later(&self, notify: impl FnOnce(&mut libdns_rust::resolver::Resolver, Instant) + 'static) {
        let this = self.this.clone();
        tokio::task::spawn_local(async move {
            if let Some(this) = this.upgrade() {
                this.notify(notify);
            }
        });
    }

    fn notify(&self, notify: impl FnOnce(&mut libdns_rust::resolver::Resolver, Instant)) {
        notify(&mut self.resolver.borrow_mut(), Instant::now());
        self.run_actions();
    }

    fn fail_connection_later(&self, connection: ConnectionId, error: String) {
        self.notify_later(move |resolver, now| resolver.on_connect_failed(connection, error, now));
    }

    fn close(&self, connection: ConnectionId) {
        match self.connections.borrow_mut().remove(&connection) {
            Some(Connection::Udp { reader, .. }) => reader.abort(),
            Some(Connection::Stream(stream)) => {
                stream.is_closed.set(true);
                if let Some(multi) = &*self.stream_multi.borrow() {
                    multi.remove(stream.easy);
                }
                if let Some(io_task) = stream.io_task.borrow_mut().take() {
                    io_task.abort();
                }
            }
            None => {}
        }
    }

    fn connect(&self, connection: ConnectionId, kind: ConnectKind, address: SocketAddr, server_name: &str) {
        let result = match kind {
            ConnectKind::Udp => self.connect_datagram_socket(connection, address),
            ConnectKind::Tcp | ConnectKind::Tls => self.connect_stream(connection, kind, address, server_name),
        };
        if let Err(error) = result {
            self.fail_connection_later(connection, error);
        }
    }

    fn connect_datagram_socket(&self, connection: ConnectionId, address: SocketAddr) -> Result<(), String> {
        let unspecified_address: SocketAddr = match address {
            SocketAddr::V4(_) => (Ipv4Addr::UNSPECIFIED, 0).into(),
            SocketAddr::V6(_) => (Ipv6Addr::UNSPECIFIED, 0).into(),
        };
        let socket = std::net::UdpSocket::bind(unspecified_address)
            .and_then(|socket| {
                socket.connect(address)?;
                socket.set_nonblocking(true)?;
                UdpSocket::from_std(socket)
            })
            .map_err(|error| error.to_string())?;
        let socket = Rc::new(socket);

        let (this, socket_to_read) = (self.this.clone(), socket.clone());
        let reader = tokio::task::spawn_local(async move {
            let mut buffer = vec![0; usize::from(u16::MAX)];
            loop {
                let result = socket_to_read.recv(&mut buffer).await;
                let Some(this) = this.upgrade() else {
                    return;
                };
                match result {
                    Ok(byte_count) => {
                        let datagram = &buffer[..byte_count];
                        this.notify(|resolver, now| resolver.on_received(connection, datagram, now));
                    }
                    Err(error) => {
                        this.notify(|resolver, now| resolver.on_connect_failed(connection, error.to_string(), now));
                        return;
                    }
                }
            }
        });
        self.connections
            .borrow_mut()
            .insert(connection, Connection::Udp { socket, reader });

        // A UDP socket has nothing to wait for.
        self.notify_later(move |resolver, now| resolver.on_connected(connection, now));
        Ok(())
    }

    fn stream_multi(&self) -> Option<Rc<Multi>> {
        if let Some(multi) = &*self.stream_multi.borrow() {
            return Some(multi.clone());
        }
        let multi = Multi::new(0, None)?;
        let this = self.this.clone();
        multi.set_on_done(move |done| {
            if let Some(this) = this.upgrade() {
                for &(easy, result) in done {
                    this.stream_finished_connecting(easy, result);
                }
            }
        });
        *self.stream_multi.borrow_mut() = Some(multi.clone());
        Some(multi)
    }

    fn connect_stream(
        &self,
        connection: ConnectionId,
        kind: ConnectKind,
        address: SocketAddr,
        server_name: &str,
    ) -> Result<(), String> {
        const SETUP_FAILED: &str = "Failed to set up connecting to the DNS server";

        let multi = self.stream_multi().ok_or_else(|| SETUP_FAILED.to_owned())?;

        // SAFETY: libcurl was initialized before the service started.
        let easy = unsafe { curl_easy_init() };
        if easy.is_null() {
            return Err(SETUP_FAILED.to_owned());
        }
        let stream = Rc::new(Stream {
            easy,
            resolve_list: std::ptr::null_mut(),
            pending_write: RefCell::default(),
            is_connected: Cell::new(false),
            is_closed: Cell::new(false),
            has_more_to_write: Notify::new(),
            io_task: RefCell::default(),
        });

        // NB: Every option matters, such as the one that keeps a proxy out of the way, so failing to set one is fatal.
        let set_string = |option, string: &str| {
            let string = CString::new(string).map_err(|_| SETUP_FAILED.to_owned())?;
            // SAFETY: The easy handle is alive, and the option takes a string, which libcurl copies.
            if unsafe { curl_easy_setopt(easy, option, string.as_ptr()) } == CURLE_OK {
                Ok(())
            } else {
                Err(SETUP_FAILED.to_owned())
            }
        };
        let set_long = |option, value: c_long| {
            // SAFETY: The easy handle is alive, and the option takes a long.
            if unsafe { curl_easy_setopt(easy, option, value) } == CURLE_OK {
                Ok(())
            } else {
                Err(SETUP_FAILED.to_owned())
            }
        };

        // An IPv6 address goes in brackets, in a URL and in a CURLOPT_RESOLVE entry alike.
        let ip_address = match address.ip() {
            IpAddr::V4(address) => address.to_string(),
            IpAddr::V6(address) => format!("[{address}]"),
        };

        if kind == ConnectKind::Tls {
            // RFC 7858, 3.1. Session Initiation.
            // By default, a DNS server that supports DNS over TLS MUST listen for and accept TCP connections on port
            // 853.
            // The server name is what the certificate is checked against; the address, which we looked up already, is
            // where curl connects to.
            // CURLOPT_RESOLVE entries look like "[+]HOST:PORT:ADDRESS", and "-HOST:PORT" removes an entry.
            if server_name.is_empty() || server_name.starts_with('+') || server_name.starts_with('-') {
                return Err("The DNS server's name cannot be pinned to its address".to_owned());
            }
            let bare_host = server_name
                .strip_prefix('[')
                .and_then(|host| host.strip_suffix(']'))
                .unwrap_or(server_name);
            let host = if bare_host.contains(':') {
                format!("[{bare_host}]")
            } else {
                bare_host.to_owned()
            };

            set_string(CURLOPT_URL, &format!("https://{host}:{}/", address.port()))?;

            let resolve_entry =
                CString::new(format!("{host}:{}:{ip_address}", address.port())).map_err(|_| SETUP_FAILED.to_owned())?;
            // SAFETY: libcurl copies the string, and returns a new list that holds it.
            let resolve_list = unsafe { curl_slist_append(std::ptr::null_mut(), resolve_entry.as_ptr()) };
            if resolve_list.is_null() {
                return Err(SETUP_FAILED.to_owned());
            }
            // SAFETY: The stream frees the list along with the easy handle, which is the only user of the list. Nothing
            //         else refers to the stream yet.
            unsafe { (*Rc::as_ptr(&stream).cast_mut()).resolve_list = resolve_list };
            // SAFETY: The easy handle is alive, and the option takes a list, which the stream keeps alive.
            if unsafe { curl_easy_setopt(easy, CURLOPT_RESOLVE, resolve_list) } != CURLE_OK {
                return Err(SETUP_FAILED.to_owned());
            }

            set_string(CURLOPT_PROTOCOLS_STR, "https")?;
            // The server speaks DNS, not HTTP, so offer no HTTP protocols through ALPN.
            set_long(CURLOPT_SSL_ENABLE_ALPN, 0)?;
            // DNS over TLS trusts exactly what HTTPS does.
            if let Some(server) = self.server.upgrade()
                && let Some(certificate_path) = &server.options.certificate_path
            {
                // SAFETY: The easy handle is alive, and the option takes a string, which libcurl copies.
                if unsafe { curl_easy_setopt(easy, CURLOPT_CAINFO, certificate_path.as_ptr()) } != CURLE_OK {
                    return Err(SETUP_FAILED.to_owned());
                }
            }
            set_long(CURLOPT_SSL_OPTIONS, CURLSSLOPT_NATIVE_CA)?;
            let configure_ssl_context: curl_ssl_ctx_callback = tls::configure_ssl_context;
            // SAFETY: The easy handle is alive. The option takes a function with this signature, which is handed no
            //         collector, as none is set for it.
            if unsafe { curl_easy_setopt(easy, CURLOPT_SSL_CTX_FUNCTION, configure_ssl_context) } != CURLE_OK {
                return Err(SETUP_FAILED.to_owned());
            }
            // SAFETY: The easy handle is alive.
            if unsafe { tls::configure_tls_handshake(easy) } != CURLE_OK {
                return Err(SETUP_FAILED.to_owned());
            }
        } else {
            set_string(CURLOPT_URL, &format!("http://{ip_address}:{}/", address.port()))?;
            set_string(CURLOPT_PROTOCOLS_STR, "http")?;
        }

        // Only the connection, which we then speak DNS over ourselves.
        set_long(CURLOPT_CONNECT_ONLY, 1)?;
        set_long(CURLOPT_CONNECTTIMEOUT, CONNECT_TIMEOUT_IN_SECONDS)?;
        set_long(CURLOPT_NOSIGNAL, 1)?;
        // The DNS server is what the user chose to talk to, never something a proxy should see.
        set_string(CURLOPT_PROXY, "")?;

        self.connections
            .borrow_mut()
            .insert(connection, Connection::Stream(stream));
        multi.add(easy);
        Ok(())
    }

    fn stream_finished_connecting(&self, easy: *mut CURL, result: core::ffi::c_int) {
        let found = self
            .connections
            .borrow()
            .iter()
            .find_map(|(&connection, candidate)| match candidate {
                Connection::Stream(stream) if stream.easy == easy => Some((connection, stream.clone())),
                _ => None,
            });
        let Some((connection, stream)) = found else {
            return;
        };

        let fail = |message: &str| {
            let message = message.to_owned();
            self.notify(|resolver, now| resolver.on_connect_failed(connection, message, now));
        };

        if result != CURLE_OK {
            ak::warnln!(
                "DNS: Connecting to the DNS server failed: {}",
                curl::error_string(result)
            );
            return fail("Connecting to the DNS server failed");
        }

        let mut socket: curl_socket_t = CURL_SOCKET_BAD;
        // SAFETY: The easy handle is alive, and the info is written as a socket.
        let info_result = unsafe { curl_easy_getinfo(easy, CURLINFO_ACTIVESOCKET, &raw mut socket) };
        if info_result != CURLE_OK || socket == CURL_SOCKET_BAD {
            return fail("Connecting to the DNS server failed");
        }
        // NB: The task that reads and writes the stream waits on a socket of its own for the connection.
        // SAFETY: libcurl has the socket open for as long as the easy handle is connected.
        let Ok(socket) = (unsafe { socket::duplicate_raw(socket) }) else {
            return fail("Connecting to the DNS server failed");
        };

        stream.is_connected.set(true);
        self.notify(|resolver, now| resolver.on_connected(connection, now));
        if stream.is_closed.get() {
            return;
        }

        let io_task = tokio::task::spawn_local(Self::run_stream(self.this.clone(), connection, stream.clone(), socket));
        *stream.io_task.borrow_mut() = Some(io_task);
    }

    /// Sends what the resolver writes to a stream, and hands the resolver what the stream receives.
    async fn run_stream(this: Weak<Resolver>, connection: ConnectionId, stream: Rc<Stream>, socket: Socket) {
        let fail = |message: &'static str| {
            if let Some(this) = this.upgrade() {
                this.notify(|resolver, now| resolver.on_connect_failed(connection, message.to_owned(), now));
            }
        };

        let Ok(socket) = WatchedSocket::new(socket, Interest::READABLE | Interest::WRITABLE) else {
            return fail("Failed to read from the DNS server");
        };

        loop {
            if !stream.flush() {
                return fail("Failed to send to the DNS server");
            }

            // "Wait on the socket only if curl_easy_recv returns CURLE_AGAIN. The reason for this is libcurl or the SSL
            // library may internally cache some data, therefore you should call curl_easy_recv until all data is read
            // which would include any cached data."
            loop {
                let mut buffer = [0u8; 16384];
                let mut byte_count = 0;
                // SAFETY: The easy handle is alive, as the task holds the stream, and the buffer is as long as is said.
                let result = unsafe {
                    curl_easy_recv(
                        stream.easy,
                        buffer.as_mut_ptr().cast::<c_void>(),
                        buffer.len(),
                        &raw mut byte_count,
                    )
                };
                if result == CURLE_AGAIN {
                    break;
                }
                if result != CURLE_OK {
                    ak::warnln!(
                        "DNS: Reading from the DNS server failed: {}",
                        curl::error_string(result)
                    );
                    return fail("Failed to read from the DNS server");
                }

                let Some(this) = this.upgrade() else {
                    return;
                };
                // "Reading exactly 0 bytes indicates a closed connection."
                if byte_count == 0 {
                    this.notify(|resolver, now| resolver.on_eof(connection, now));
                    return;
                }
                this.notify(|resolver, now| resolver.on_received(connection, &buffer[..byte_count], now));
                // The resolver may have let go of this stream.
                if stream.is_closed.get() {
                    return;
                }
            }

            let interest = if stream.pending_write.borrow().is_empty() {
                Interest::READABLE
            } else {
                Interest::READABLE | Interest::WRITABLE
            };
            tokio::select! {
                readiness = socket.ready(interest) => {
                    let Ok(readiness) = readiness else {
                        return fail("Failed to read from the DNS server");
                    };
                    readiness.clear();
                }
                () = stream.has_more_to_write.notified() => {}
            }
        }
    }

    fn write(&self, connection: ConnectionId, bytes: &[u8]) {
        match self.connections.borrow().get(&connection) {
            Some(Connection::Udp { socket, .. }) => {
                match socket.try_send(bytes) {
                    Ok(_) => {}
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        // NB: The runtime says this of a socket that it has not yet seen to be writable, which is
                        //     every socket that was just made, so the datagram goes out once the runtime has.
                        let (socket, bytes) = (socket.clone(), bytes.to_vec());
                        tokio::task::spawn_local(async move {
                            let _ = socket.send(&bytes).await;
                        });
                    }
                    Err(error) => self.fail_connection_later(connection, error.to_string()),
                }
            }
            Some(Connection::Stream(stream)) => {
                stream.pending_write.borrow_mut().extend_from_slice(bytes);
                if !stream.is_connected.get() {
                    return;
                }
                if !stream.flush() {
                    self.fail_connection_later(connection, "Failed to send to the DNS server".to_owned());
                } else if !stream.pending_write.borrow().is_empty() {
                    stream.has_more_to_write.notify_one();
                }
            }
            None => {}
        }
    }

    fn cancel_system_resolution(&self, request: SystemRequestId) {
        let Some(system_request) = self.system_requests.borrow_mut().remove(&request) else {
            return;
        };
        system_request.is_abandoned.store(true, Ordering::Relaxed);
        system_request.task.abort();
        if let Some(resolution_id) = system_request.remote_resolution_id
            && let Some(server) = self.server.upgrade()
        {
            server.cancel_system_resolution(resolution_id);
        }
    }

    fn resolve_with_system_resolver(&self, request: SystemRequestId, name: String, family: AddressFamily) {
        let is_abandoned = Arc::new(AtomicBool::new(false));
        let this = self.this.clone();
        let answer = move |result: Result<Vec<IpAddr>, String>| {
            let Some(this) = this.upgrade() else {
                return;
            };
            // An answer to a lookup the resolver gave up on is dropped.
            if this.system_requests.borrow_mut().remove(&request).is_none() {
                return;
            }
            this.notify(|resolver, now| resolver.on_system_resolved(request, result, now));
        };

        // The Linux sandbox denies the service the files that the system resolver reads, like /etc/resolv.conf, so the
        // UI process looks the name up there.
        let mut remote_resolution_id = None;
        let task = if cfg!(target_os = "linux") {
            let resolution = self
                .server
                .upgrade()
                .and_then(|server| server.resolve_with_system_resolver(&name, family == AddressFamily::V6));
            let receiver = resolution.map(|(resolution_id, receiver)| {
                remote_resolution_id = Some(resolution_id);
                receiver
            });
            tokio::task::spawn_local(async move {
                let result = match receiver {
                    Some(receiver) => match receiver.await {
                        Ok(Some(addresses)) => Ok(addresses),
                        Ok(None) => Err("The system resolver could not resolve the name".to_owned()),
                        Err(_) => Err("The system resolver's process is gone".to_owned()),
                    },
                    None => Err("No process to resolve the name with the system resolver".to_owned()),
                };
                answer(result);
            })
        } else {
            let is_abandoned = is_abandoned.clone();
            let lookup = tokio::task::spawn_blocking(move || {
                // A lookup given up on while it waited for a thread is not made.
                if is_abandoned.load(Ordering::Relaxed) {
                    return Err("The lookup was given up on".to_owned());
                }
                resolve_with_system_resolver(&name, family)
            });
            tokio::task::spawn_local(async move {
                answer(lookup.await.unwrap_or_else(|error| Err(error.to_string())));
            })
        };

        self.system_requests.borrow_mut().insert(
            request,
            SystemRequest {
                task,
                remote_resolution_id,
                is_abandoned,
            },
        );
    }
}

impl Drop for Resolver {
    fn drop(&mut self) {
        if let Some(timer) = self.timer.borrow_mut().take() {
            timer.abort();
        }
        let connections: Vec<ConnectionId> = self.connections.borrow().keys().copied().collect();
        for connection in connections {
            self.close(connection);
        }
        let requests: Vec<SystemRequestId> = self.system_requests.borrow().keys().copied().collect();
        for request in requests {
            self.cancel_system_resolution(request);
        }
    }
}
