/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Name resolution. This drives LibDNS's resolver, which tells us what to connect to, what to send, and which names
//! to hand to the system resolver.

use core::ffi::{c_char, c_int, c_long, c_void};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::CString;
use std::net::{IpAddr, Ipv6Addr, SocketAddr};
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use libdns_rust::ddr;
use libdns_rust::message::{Class, ResourceType};
use libdns_rust::resolver::{
    Action, AddressFamily, ConnectKind, ConnectionId, LookupId, LookupOptions, LookupResult, SERVER_RETURNED_AN_ERROR,
    ServerConfig, ServerTransport, SystemRequestId,
};
use tokio::io::Interest;
use tokio::net::UdpSocket;
use tokio::sync::{Notify, oneshot};
use tokio::task::JoinHandle;

use crate::curl::{self, Easy, Multi, StringList};
use crate::curl_sys::*;
use crate::server::{Server, SystemResolution};
use crate::socket::{self, Socket, WatchedSocket};
use crate::tls;

/// Upper bound on connecting and handshaking. The resolver gives up on its own a little later.
const CONNECT_TIMEOUT_IN_SECONDS: c_long = 10;

/// Upper bound on connecting and handshaking for a request that carries a query over HTTPS. The resolver gives a query
/// five seconds, and only learns that an address stays silent when this is up, so it has to leave the query time to be
/// asked at the server's next address.
const HTTPS_CONNECT_TIMEOUT_IN_SECONDS: c_long = 3;

/// How long a request that carries a query over HTTPS may take, connecting included. An address that connects and then
/// stays silent is only given up on when this is up, so like the connect timeout, it has to leave the query time to be
/// asked at the server's next address.
const HTTPS_REQUEST_TIMEOUT_IN_SECONDS: c_long = 3;

/// RFC 8484, 6. Definition of the "application/dns-message" Media Type.
const DNS_MESSAGE_MEDIA_TYPE: &str = "application/dns-message";

/// How long one transport gets to answer before it counts as unreachable. Enough for an address that never connects to
/// time out, and for the next retry to ask the server's next address.
const DNS_SERVER_PROBE_TIMEOUT: Duration = Duration::from_secs(5);

/// The conventional path for DNS over HTTPS.
const DEFAULT_HTTPS_PATH: &str = "/dns-query";

/// The DNS server that the user configured, if any, and how to use it.
#[derive(Clone, PartialEq, Eq)]
pub struct DnsSettings {
    /// Without a server, the system resolver looks every name up.
    pub server_hostname: Option<String>,
    pub port: u16,
    pub transport: ServerTransport,
    /// Where a server that is asked over HTTPS takes queries, such as "/dns-query".
    pub https_path: String,
    pub validate_dnssec_locally: bool,
    /// Names within these domains resolve to loopback, as names within "localhost" do.
    pub loopback_domains: Vec<String>,
    /// Names within these domains go to the system resolver instead of the server.
    pub system_resolver_domains: Vec<String>,
}

impl Default for DnsSettings {
    fn default() -> Self {
        Self {
            server_hostname: None,
            port: 0,
            transport: ServerTransport::Udp,
            https_path: String::new(),
            validate_dnssec_locally: false,
            loopback_domains: Vec::new(),
            system_resolver_domains: Vec::new(),
        }
    }
}

impl DnsSettings {
    fn server(&self) -> Option<ServerConfig> {
        Some(ServerConfig {
            host: self.server_hostname.clone()?,
            port: self.port,
            transport: self.transport,
        })
    }

    /// Whether the server is asked over TLS, which takes the certificates of the system to verify it with.
    pub fn uses_tls(&self) -> bool {
        self.server_hostname.is_some() && self.transport != ServerTransport::Udp
    }

    /// The server as "udp://HOST:PORT", "tls://HOST:PORT" or "https://HOST:PORT/PATH", if there is a server.
    pub fn server_uri(&self) -> Option<String> {
        let host = self.server_hostname.as_deref()?;
        let host = if host.contains(':') && !host.starts_with('[') {
            format!("[{host}]")
        } else {
            host.to_owned()
        };
        let scheme = match self.transport {
            ServerTransport::Udp => "udp",
            ServerTransport::Tls => "tls",
            ServerTransport::Https => "https",
        };
        let path = if self.transport == ServerTransport::Https {
            self.https_path.as_str()
        } else {
            ""
        };
        Some(format!("{scheme}://{host}:{}{path}", self.port))
    }
}

type LookupOutcome = Result<Arc<LookupResult>, String>;

/// A TCP connection to the DNS server, with TLS or without, that libcurl makes and that DNS is then spoken over.
struct Stream {
    easy: Easy,
    pending_write: RefCell<Vec<u8>>,
    is_connected: Cell<bool>,
    is_closed: Cell<bool>,
    /// Wakes the stream's I/O task when there is more to write than libcurl took.
    has_more_to_write: Notify,
    io_task: RefCell<Option<JoinHandle<()>>>,
}

impl Stream {
    /// Sends what is waiting to be sent, as far as the connection takes it. Returns false if the connection failed.
    fn flush(&self) -> bool {
        let mut pending_write = self.pending_write.borrow_mut();
        let mut offset = 0;
        while offset < pending_write.len() {
            let (result, sent) = self.easy.send(&pending_write[offset..]);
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
    }
}

/// An HTTPS DNS query and its accumulated response.
struct HttpsTransfer {
    // NB: The handle goes away first, as libcurl writes to the response for as long as the handle lives.
    easy: Easy,
    response: RefCell<Vec<u8>>,
}

/// An HTTPS DNS endpoint whose connections are managed and reused by libcurl.
struct HttpsEndpoint {
    url: String,
    /// The CURLOPT_CONNECT_TO entry that has libcurl connect to the address that the resolver chose.
    /// NB: Unlike with a CURLOPT_RESOLVE entry, libcurl then leaves the connections that it has to the server's other
    ///     addresses alone, such as to one that the resolver just gave up on.
    connect_to_entry: String,
    transfers: RefCell<Vec<Rc<HttpsTransfer>>>,
}

unsafe extern "C" fn on_https_response_received(
    buffer: *mut c_char,
    size: usize,
    count: usize,
    user_data: *mut c_void,
) -> usize {
    let total_size = size * count;
    // SAFETY: libcurl passes the response of the transfer that the easy handle belongs to, which is alive while the
    //         handle is, and `total_size` bytes of the response body.
    let (response, bytes) = unsafe {
        (
            &*user_data.cast::<RefCell<Vec<u8>>>(),
            ak::slice_from_raw_parts(buffer.cast::<u8>().cast_const(), total_size),
        )
    };
    let mut response = response.borrow_mut();
    // No DNS message is larger than what TCP can frame. Taking fewer bytes than there are fails the transfer.
    if response.len() + bytes.len() > usize::from(u16::MAX) {
        return 0;
    }
    response.extend_from_slice(bytes);
    total_size
}

enum Connection {
    Udp {
        socket: Rc<UdpSocket>,
        reader: JoinHandle<()>,
    },
    Stream(Rc<Stream>),
    Https(Rc<HttpsEndpoint>),
}

/// A name that the system resolver is looking up for the resolver.
struct SystemRequest {
    task: JoinHandle<()>,
    /// Tells a lookup that is still waiting for a thread that it is no longer wanted.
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
    /// The multi handle that the streams to the DNS server connect in, and that the HTTPS requests to it run in. They
    /// belong to no client.
    stream_multi: RefCell<Option<Rc<Multi>>>,
    /// Where a server that is asked over HTTPS takes queries.
    https_path: RefCell<String>,
    /// Whether the DNS server is asked over TLS.
    uses_tls: Cell<bool>,
}

fn is_ipv6_globally_reachable() -> bool {
    // 2001:4860:4860::8888, a public DNS server.
    const PROBE_ADDRESS: Ipv6Addr = Ipv6Addr::new(0x2001, 0x4860, 0x4860, 0, 0, 0, 0, 0x8888);

    // NB: Connecting a datagram socket sends nothing. It only has the system pick the route, and with it the address
    //     that packets to the destination would come from.
    let local_address =
        socket::connected_datagram_socket((PROBE_ADDRESS, 443).into()).and_then(|socket| socket.local_addr());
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

/// The system resolver's functions, types and constants under platform-neutral names.
#[cfg(unix)]
mod system_resolver {
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

    pub use libc::{addrinfo, freeaddrinfo, getaddrinfo};

    pub const AF_INET: i32 = libc::AF_INET;
    pub const AF_INET6: i32 = libc::AF_INET6;
    pub const SOCK_STREAM: i32 = libc::SOCK_STREAM;
    pub const AI_CANONNAME: i32 = libc::AI_CANONNAME;

    pub fn error_string(status: i32) -> String {
        // SAFETY: The system returns a string that lives as long as the process for any status.
        let message = unsafe { std::ffi::CStr::from_ptr(libc::gai_strerror(status)) };
        message.to_string_lossy().into_owned()
    }

    /// Some systems return EAI_NONAME for both missing names and missing address families.
    /// Others use EAI_NODATA for the latter.
    pub fn means_no_addresses(status: i32) -> bool {
        #[cfg(any(
            target_os = "linux",
            target_os = "android",
            target_vendor = "apple",
            target_os = "openbsd"
        ))]
        if status == libc::EAI_NODATA {
            return true;
        }
        status == libc::EAI_NONAME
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

/// The system resolver's functions, types and constants under platform-neutral names.
#[cfg(windows)]
mod system_resolver {
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

    use windows_sys::Win32::Networking::WinSock;
    pub use windows_sys::Win32::Networking::WinSock::{ADDRINFOA as addrinfo, freeaddrinfo, getaddrinfo};

    pub const AF_INET: i32 = WinSock::AF_INET as i32;
    pub const AF_INET6: i32 = WinSock::AF_INET6 as i32;
    pub const SOCK_STREAM: i32 = WinSock::SOCK_STREAM;
    pub const AI_CANONNAME: i32 = WinSock::AI_CANONNAME as i32;

    pub fn error_string(status: i32) -> String {
        std::io::Error::from_raw_os_error(status).to_string()
    }

    /// The name is missing or has no addresses in the requested family.
    pub fn means_no_addresses(status: i32) -> bool {
        status == WinSock::WSANO_DATA || status == WinSock::WSAHOST_NOT_FOUND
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

/// Has another thread look a name up that Windows answers by itself. The first lookup of a process loads the system
/// resolver and connects to its service, which takes some 10 ms, while later ones of a cached name take less than 1 ms.
#[cfg(windows)]
pub fn prepare_system_resolver() {
    // NB: Without the thread, the first lookup of a host prepares it.
    let _ = std::thread::Builder::new()
        .name("System resolver".to_owned())
        .spawn(|| {
            let _ = resolve_with_system_resolver("localhost", AddressFamily::V4);
        });
}

/// Looks a name up with the system resolver, which blocks.
fn resolve_with_system_resolver(name: &str, family: AddressFamily) -> Result<SystemResolution, String> {
    use system_resolver::{
        AF_INET, AF_INET6, AI_CANONNAME, SOCK_STREAM, address_of, addrinfo, freeaddrinfo, getaddrinfo,
    };

    let name = CString::new(name).map_err(|_| "The name has a NUL byte".to_owned())?;

    // SAFETY: A zeroed addrinfo is one that hints at nothing.
    let mut hints: addrinfo = unsafe { std::mem::zeroed() };
    hints.ai_family = match family {
        AddressFamily::V4 => AF_INET,
        AddressFamily::V6 => AF_INET6,
    };
    hints.ai_socktype = SOCK_STREAM;
    hints.ai_flags = AI_CANONNAME;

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
        // Cache empty answers but let callers retry failed lookups.
        if system_resolver::means_no_addresses(status) {
            return Ok((Vec::new(), None));
        }
        return Err(system_resolver::error_string(status));
    }

    // NB: The first entry of the list has the canonical name.
    // SAFETY: The list is alive until it is freed below, and its canonical name, if any, is a NUL-terminated string.
    let canonical_name = unsafe {
        let canonical_name = (*results).ai_canonname;
        (!canonical_name.is_null())
            .then(|| {
                std::ffi::CStr::from_ptr(canonical_name.cast())
                    .to_str()
                    .ok()
                    .map(str::to_owned)
            })
            .flatten()
    };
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

    Ok((addresses, canonical_name))
}

/// An IPv6 address goes in brackets, in a URL and in a CURLOPT_RESOLVE entry alike.
fn bracketed_ip_address(address: SocketAddr) -> String {
    match address.ip() {
        IpAddr::V4(address) => address.to_string(),
        IpAddr::V6(address) => format!("[{address}]"),
    }
}

/// The certificate is checked against the server name, while curl connects to the address we already looked up.
/// CURLOPT_RESOLVE pins one to the other. Returns the name as the host of a URL, and the entry that pins it.
fn pin_server_name_to_address(server_name: &str, address: SocketAddr) -> Result<(String, String), String> {
    // The entries look like "[+]HOST:PORT:ADDRESS", and "-HOST:PORT" removes an entry, so a name that starts with
    // either sign cannot be pinned.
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
    let resolve_entry = format!("{host}:{}:{}", address.port(), bracketed_ip_address(address));
    Ok((host, resolve_entry))
}

/// Returns what the server designates (RFC 9462), if it answers in time. Any answer means the server is reachable.
async fn ask_for_designations(server: &Rc<Server>, settings: &DnsSettings) -> Option<Vec<ddr::Designation>> {
    // NB: A resolver of its own keeps this apart from page lookups and their cache.
    let resolver = Resolver::new(server, settings);
    let lookup = resolver.lookup_records(ddr::DISCOVERY_NAME, &[ResourceType::SVCB], LookupOptions::default());
    match tokio::time::timeout(DNS_SERVER_PROBE_TIMEOUT, lookup).await {
        Ok(Ok(answer)) => Some(ddr::designations(&answer)),
        // A server that turns the question down, such as with REFUSED, is there to be asked, and designates nothing.
        Ok(Err(error)) if error == SERVER_RETURNED_AN_ERROR => Some(Vec::new()),
        _ => None,
    }
}

/// Returns the preferred way to ask the DNS server at the host that works from here, as a URI like "tls://HOST:PORT" or
/// "https://HOST:PORT/PATH". A port of 0 means each transport's default port.
///
/// Tries in order, and takes the first that answers:
/// 1. TLS.
/// 2. HTTPS, at the path the server designates when asked in the clear (RFC 9462), then at "/dns-query".
/// 3. UDP.
///
/// Every connection is to the given host and must present a certificate for it, so a spoofed cleartext answer can
/// at most hide HTTPS.
pub async fn detect_server(server: &Rc<Server>, host: &str, port: u16, loopback_domains: &[String]) -> Option<String> {
    let settings_at_port = |transport: ServerTransport, port: u16, https_path: &str| DnsSettings {
        server_hostname: Some(host.to_owned()),
        port,
        transport,
        https_path: https_path.to_owned(),
        validate_dnssec_locally: false,
        loopback_domains: loopback_domains.to_vec(),
        system_resolver_domains: Vec::new(),
    };
    let settings = |transport: ServerTransport, default_port: u16, https_path: &str| {
        settings_at_port(transport, if port == 0 { default_port } else { port }, https_path)
    };

    // This isn't part of the time that the DNS server gets to answer.
    server.wait_for_newest_system_certificates().await;

    let over_tls = settings(ServerTransport::Tls, 853, "");
    if ask_for_designations(server, &over_tls).await.is_some() {
        return over_tls.server_uri();
    }

    let over_udp = settings(ServerTransport::Udp, 53, "");
    let designations = ask_for_designations(server, &over_udp).await;

    let mut over_https = Vec::new();
    let designated = designations
        .iter()
        .flatten()
        .find(|designation| designation.transport == ddr::Transport::Https);
    if let Some(designated) = designated {
        // The server says where it takes queries over HTTPS, which need not be where it was asked.
        over_https.push(settings_at_port(
            ServerTransport::Https,
            designated.port,
            &designated.path,
        ));
    }
    // RFC 8484 fixes no path, but nearly every server uses the one from its examples.
    let conventional = settings(ServerTransport::Https, 443, DEFAULT_HTTPS_PATH);
    if !over_https.contains(&conventional) {
        over_https.push(conventional);
    }
    for over_https in over_https {
        if ask_for_designations(server, &over_https).await.is_some() {
            return over_https.server_uri();
        }
    }

    if designations.is_some() {
        return over_udp.server_uri();
    }
    None
}

impl Resolver {
    pub async fn probe_host(
        server: &Rc<Server>,
        settings: &DnsSettings,
        host: &str,
        options: LookupOptions,
    ) -> Option<Vec<IpAddr>> {
        let mut bytes = [0u8; 16];
        ak::fill_with_random(&mut bytes);
        let name: String = bytes.iter().map(|byte| char::from(b'a' + byte % 26)).collect();
        let resolver = Self::new(server, settings);
        let link_local = libdns_rust::resolver::is_link_local_name(host);
        {
            let mut dns = resolver.resolver.borrow_mut();
            if link_local || dns.matches_system_resolver_domain(host) {
                let mut domains = settings.system_resolver_domains.clone();
                domains.push(name.clone());
                dns.set_system_resolver_domains(domains, Instant::now());
            } else if dns.matches_system_resolver_domain(&name) {
                return None;
            }
        }
        let probe_options = LookupOptions {
            query_aaaa_without_global_ipv6: link_local || options.query_aaaa_without_global_ipv6,
            ..options
        };
        let (host, probe) = tokio::join!(resolver.lookup(host, options), resolver.lookup(&name, probe_options));
        if !probe.ok()?.addresses().is_empty() {
            return None;
        }
        Some(host.ok()?.addresses())
    }

    /// Makes a resolver, which must be made and used inside a `tokio::task::LocalSet`.
    pub fn new(server: &Rc<Server>, settings: &DnsSettings) -> Rc<Self> {
        let mut resolver = libdns_rust::resolver::Resolver::new(
            Box::new(is_ipv6_globally_reachable),
            Box::new(|| {
                let mut id = [0; 2];
                ak::fill_with_random(&mut id);
                Some(u16::from_ne_bytes(id))
            }),
        );
        resolver.set_server(settings.server(), Instant::now());
        resolver.set_loopback_domains(settings.loopback_domains.clone());
        resolver.set_system_resolver_domains(settings.system_resolver_domains.clone(), Instant::now());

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
            https_path: RefCell::new(settings.https_path.clone()),
            uses_tls: Cell::new(settings.uses_tls()),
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
            // The resolver does not track the HTTPS path. Reset connections even if only the path changed.
            self.https_path.replace(settings.https_path.clone());
            self.uses_tls.set(settings.uses_tls());
            resolver.set_server(settings.server(), now);
            resolver.set_system_resolver_domains(settings.system_resolver_domains.clone(), now);
            resolver.reset_connection(now);
        }
        self.run_actions();
    }

    /// Looks up the addresses of a name.
    pub async fn lookup(&self, name: &str, options: LookupOptions) -> LookupOutcome {
        self.lookup_records(name, &[ResourceType::A, ResourceType::AAAA], options)
            .await
    }

    pub async fn lookup_records(&self, name: &str, types: &[ResourceType], options: LookupOptions) -> LookupOutcome {
        if !options.cache_only
            && self.uses_tls.get()
            && let Some(server) = self.server.upgrade()
        {
            server.wait_for_newest_system_certificates().await;
        }
        let (sender, receiver) = oneshot::channel();
        {
            let lookup = self
                .resolver
                .borrow_mut()
                .lookup(name, Class::IN, types, options, Instant::now());
            self.lookups.borrow_mut().insert(lookup, sender);
        }
        self.run_actions();
        receiver
            .await
            .unwrap_or_else(|_| Err("The resolver is gone".to_owned()))
    }

    /// Does what the resolver asks for, until it asks for nothing more.
    fn run_actions(&self) {
        // Handling an action can queue more. The outermost call takes those as well.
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
                Action::Close { connection } => self.close(connection),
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

    /// Notifies the resolver from a fresh task, rather than from inside the current call, and runs what it then asks
    /// for.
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
                    multi.remove(&stream.easy);
                }
                if let Some(io_task) = stream.io_task.borrow_mut().take() {
                    io_task.abort();
                }
            }
            Some(Connection::Https(endpoint)) => {
                if let Some(multi) = &*self.stream_multi.borrow() {
                    for transfer in endpoint.transfers.borrow().iter() {
                        multi.remove(&transfer.easy);
                    }
                }
                endpoint.transfers.borrow_mut().clear();
            }
            None => {}
        }
    }

    fn connect(&self, connection: ConnectionId, kind: ConnectKind, address: SocketAddr, server_name: &str) {
        let result = match kind {
            ConnectKind::Udp => self.connect_datagram_socket(connection, address),
            ConnectKind::Tcp | ConnectKind::Tls => self.connect_stream(connection, kind, address, server_name),
            ConnectKind::Https => self.connect_https_endpoint(connection, address, server_name),
        };
        if let Err(error) = result {
            self.fail_connection_later(connection, error);
        }
    }

    fn connect_datagram_socket(&self, connection: ConnectionId, address: SocketAddr) -> Result<(), String> {
        let socket = socket::connected_datagram_socket(address)
            .and_then(|socket| {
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
                    if !this.stream_finished_connecting(easy, result) {
                        this.https_transfer_finished(easy, result);
                    }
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

        let easy = Easy::new().ok_or_else(|| SETUP_FAILED.to_owned())?;

        // NB: Every option matters, such as the one that keeps a proxy out of the way, so failing to set one is fatal.
        let check = |result: c_int| {
            if result == CURLE_OK {
                Ok(())
            } else {
                Err(SETUP_FAILED.to_owned())
            }
        };
        let set_string = |option, string: &str| check(easy.set_string(option, string.as_bytes()));
        let set_long = |option, value: c_long| check(easy.set_long(option, value));

        if kind == ConnectKind::Tls {
            let (host, resolve_entry) = pin_server_name_to_address(server_name, address)?;
            set_string(CURLOPT_URL, &format!("https://{host}:{}/", address.port()))?;

            let mut resolve_list = StringList::new();
            resolve_list.append(resolve_entry);
            if resolve_list.is_empty() {
                return Err(SETUP_FAILED.to_owned());
            }
            check(easy.set_list(CURLOPT_RESOLVE, resolve_list))?;

            set_string(CURLOPT_PROTOCOLS_STR, "https")?;
            // The server speaks DNS, not HTTP, so offer no HTTP protocols through ALPN.
            set_long(CURLOPT_SSL_ENABLE_ALPN, 0)?;
            check(self.configure_tls(&easy))?;
        } else {
            set_string(
                CURLOPT_URL,
                &format!("http://{}:{}/", bracketed_ip_address(address), address.port()),
            )?;
            set_string(CURLOPT_PROTOCOLS_STR, "http")?;
        }

        // Have curl only connect. We speak DNS over the connection ourselves.
        set_long(CURLOPT_CONNECT_ONLY, 1)?;
        set_long(CURLOPT_CONNECTTIMEOUT, CONNECT_TIMEOUT_IN_SECONDS)?;
        set_long(CURLOPT_NOSIGNAL, 1)?;
        // The DNS server is what the user chose to talk to, never something a proxy should see.
        set_string(CURLOPT_PROXY, "")?;

        let stream = Rc::new(Stream {
            easy,
            pending_write: RefCell::default(),
            is_connected: Cell::new(false),
            is_closed: Cell::new(false),
            has_more_to_write: Notify::new(),
            io_task: RefCell::default(),
        });
        multi.add(&stream.easy);
        self.connections
            .borrow_mut()
            .insert(connection, Connection::Stream(stream));
        Ok(())
    }

    /// Applies the same TLS trust settings as HTTPS. Returns a `CURLcode`.
    fn configure_tls(&self, easy: &Easy) -> c_int {
        if let Some(server) = self.server.upgrade()
            && let Some(certificate_path) = &server.options.certificate_path
        {
            let result = easy.set_string(CURLOPT_CAINFO, certificate_path.to_bytes());
            if result != CURLE_OK {
                return result;
            }
        }
        // NB: On Windows, our SSL context callback has the connection trust what the system trusts, and asking libcurl
        //     for the same would only have it parse all those certificates again for every connection.
        if !cfg!(windows) {
            let result = easy.set_long(CURLOPT_SSL_OPTIONS, CURLSSLOPT_NATIVE_CA);
            if result != CURLE_OK {
                return result;
            }
        }
        tls::configure_tls_without_certificate_verification(easy)
    }

    fn connect_https_endpoint(
        &self,
        connection: ConnectionId,
        address: SocketAddr,
        server_name: &str,
    ) -> Result<(), String> {
        let (host, resolve_entry) = pin_server_name_to_address(server_name, address)?;
        // "HOST:PORT:CONNECT-TO-HOST:CONNECT-TO-PORT", which starts as the entry that resolves the host does.
        let connect_to_entry = format!("{resolve_entry}:{}", address.port());
        let path = self.https_path.borrow().clone();
        // NB: This goes into a URL that libcurl parses, so it must be nothing but a path and a query.
        let is_path = path.starts_with('/') && path.bytes().all(|byte| byte.is_ascii_graphic() && byte != b'#');
        if !is_path {
            return Err("The DNS server has no path that takes queries over HTTPS".to_owned());
        }

        let endpoint = Rc::new(HttpsEndpoint {
            url: format!("https://{host}:{}{path}", address.port()),
            connect_to_entry,
            transfers: RefCell::default(),
        });
        self.connections
            .borrow_mut()
            .insert(connection, Connection::Https(endpoint));

        // libcurl connects for the first request, and whenever a later one finds no connection to use.
        self.notify_later(move |resolver, now| resolver.on_connected(connection, now));
        Ok(())
    }

    /// Sends one query to the DNS server in an HTTPS request of its own.
    fn start_https_transfer(&self, endpoint: &HttpsEndpoint, message: &[u8]) -> Result<(), String> {
        const SETUP_FAILED: &str = "Failed to set up a request to the DNS server";

        let multi = self.stream_multi().ok_or_else(|| SETUP_FAILED.to_owned())?;
        let easy = Easy::new().ok_or_else(|| SETUP_FAILED.to_owned())?;

        let check = |result: c_int| {
            if result == CURLE_OK {
                Ok(())
            } else {
                Err(SETUP_FAILED.to_owned())
            }
        };
        let set_string = |option, string: &str| check(easy.set_string(option, string.as_bytes()));
        let set_long = |option, value: c_long| check(easy.set_long(option, value));

        set_string(CURLOPT_URL, &endpoint.url)?;
        let mut connect_to_list = StringList::new();
        connect_to_list.append(endpoint.connect_to_entry.clone());
        if connect_to_list.is_empty() {
            return Err(SETUP_FAILED.to_owned());
        }
        check(easy.set_list(CURLOPT_CONNECT_TO, connect_to_list))?;
        set_string(CURLOPT_PROTOCOLS_STR, "https")?;
        check(self.configure_tls(&easy))?;

        // Match page requests so DNS over HTTPS connections resemble ordinary HTTPS traffic.
        // NB: A curl without HTTP/2 refuses this, and speaks HTTP/1.1 instead.
        let _ = easy.set_long(CURLOPT_HTTP_VERSION, CURL_HTTP_VERSION_2TLS);
        if self
            .server
            .upgrade()
            .is_some_and(|server| server.options.curl_wakes_all_pending_transfers)
        {
            // Share the pending connection instead of opening one per query.
            set_long(CURLOPT_PIPEWAIT, 1)?;
        }
        set_string(CURLOPT_ACCEPT_ENCODING, curl::accept_encoding())?;

        // RFC 8484, 4.1. The HTTP Request.
        // When using the POST method, the DNS query is included as the message body of the HTTP request, and the
        // Content-Type request header field indicates the media type of the message.
        easy.set_request_body(Rc::new(message.to_vec()));
        let mut headers = StringList::new();
        headers.append(format!("Content-Type: {DNS_MESSAGE_MEDIA_TYPE}"));
        // "The DoH client SHOULD include an HTTP Accept request header field to indicate what type of content can be
        // understood in response."
        headers.append(format!("Accept: {DNS_MESSAGE_MEDIA_TYPE}"));
        if headers.is_empty() {
            return Err(SETUP_FAILED.to_owned());
        }
        check(easy.set_list(CURLOPT_HTTPHEADER, headers))?;

        set_long(CURLOPT_FOLLOWLOCATION, 0)?;
        set_long(CURLOPT_CONNECTTIMEOUT, HTTPS_CONNECT_TIMEOUT_IN_SECONDS)?;
        set_long(CURLOPT_TIMEOUT, HTTPS_REQUEST_TIMEOUT_IN_SECONDS)?;
        set_long(CURLOPT_NOSIGNAL, 1)?;
        // The DNS server is what the user chose to talk to, never something a proxy should see.
        set_string(CURLOPT_PROXY, "")?;

        let transfer = Rc::new(HttpsTransfer {
            easy,
            response: RefCell::default(),
        });
        // SAFETY: The callback takes the response of the transfer, which is in the same allocation as the handle and
        //         goes away after it.
        unsafe {
            transfer.easy.set_body_callback(
                on_https_response_received,
                (&raw const transfer.response).cast::<c_void>(),
            );
        }
        multi.add(&transfer.easy);
        endpoint.transfers.borrow_mut().push(transfer);
        Ok(())
    }

    fn https_transfer_finished(&self, easy: *mut CURL, result: c_int) {
        let found = self
            .connections
            .borrow()
            .iter()
            .find_map(|(&connection, candidate)| match candidate {
                Connection::Https(endpoint) => {
                    let mut transfers = endpoint.transfers.borrow_mut();
                    let index = transfers.iter().position(|transfer| transfer.easy.as_ptr() == easy)?;
                    Some((connection, transfers.swap_remove(index)))
                }
                _ => None,
            });
        let Some((connection, transfer)) = found else {
            return;
        };
        if let Some(multi) = &*self.stream_multi.borrow() {
            multi.remove(&transfer.easy);
        }

        // RFC 8484, 4.2.1. Handling DNS and HTTP Errors.
        // A successful HTTP response with a 2xx status code (see Section 6.3 of [RFC7231]) is used for any valid DNS
        // response, regardless of the DNS response code.
        let failure = if result != CURLE_OK {
            Some(curl::error_string(result))
        } else {
            match transfer.easy.long_info(CURLINFO_RESPONSE_CODE) {
                Some(200..=299) => None,
                // The server refused this one query. Its other queries are unaffected, and this one is asked again
                // when its time is up.
                status if self.resolver.borrow().has_answered(connection) => {
                    ak::warnln!(
                        "DNS: The DNS server answered a query with HTTP status {}",
                        status.unwrap_or(0)
                    );
                    return;
                }
                // Nothing has worked here yet, so this is likely not where the server takes queries.
                status => Some(format!("HTTP status {}", status.unwrap_or(0))),
            }
        };
        if let Some(failure) = failure {
            ak::warnln!("DNS: A request to the DNS server failed: {failure}");
            // Release the endpoint and retry outstanding queries at the next one.
            let message = "A request to the DNS server failed".to_owned();
            return self.notify(|resolver, now| resolver.on_connect_failed(connection, message, now));
        }

        // NB: Until the resolver takes a response for an answer to one of its questions, it counts one that is not
        //     against the whole endpoint too, and has it closed.
        let response = transfer.response.take();
        self.notify(|resolver, now| resolver.on_received(connection, &response, now));
        if !self.connections.borrow().contains_key(&connection) {
            ak::warnln!("DNS: The DNS server answered a query with something other than an answer to it");
        }
    }

    /// Returns whether the handle is that of a stream.
    fn stream_finished_connecting(&self, easy: *mut CURL, result: c_int) -> bool {
        const CONNECT_FAILED: &str = "Connecting to the DNS server failed";

        let found = self
            .connections
            .borrow()
            .iter()
            .find_map(|(&connection, candidate)| match candidate {
                Connection::Stream(stream) if stream.easy.as_ptr() == easy => Some((connection, stream.clone())),
                _ => None,
            });
        let Some((connection, stream)) = found else {
            return false;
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
            fail(CONNECT_FAILED);
            return true;
        }

        // NB: The stream's I/O task waits on its own duplicate of the connection's socket.
        let Some(socket) = stream.easy.duplicate_active_socket() else {
            fail(CONNECT_FAILED);
            return true;
        };

        stream.is_connected.set(true);
        self.notify(|resolver, now| resolver.on_connected(connection, now));
        if stream.is_closed.get() {
            return true;
        }

        let io_task = tokio::task::spawn_local(Self::run_stream(self.this.clone(), connection, stream.clone(), socket));
        *stream.io_task.borrow_mut() = Some(io_task);
        true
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
                let (result, byte_count) = stream.easy.receive(&mut buffer);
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
                        // NB: tokio reports this for a socket it has not yet seen become writable, which includes
                        //     every new socket. The datagram goes out once it has.
                        let (this, socket, bytes) = (self.this.clone(), socket.clone(), bytes.to_vec());
                        tokio::task::spawn_local(async move {
                            if let Err(error) = socket.send(&bytes).await
                                && let Some(this) = this.upgrade()
                                && this.connections.borrow().contains_key(&connection)
                            {
                                this.notify(|resolver, now| {
                                    resolver.on_connect_failed(connection, error.to_string(), now);
                                });
                            }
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
            Some(Connection::Https(endpoint)) => {
                if let Err(error) = self.start_https_transfer(endpoint, bytes) {
                    self.fail_connection_later(connection, error);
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
    }

    fn resolve_with_system_resolver(&self, request: SystemRequestId, name: String, family: AddressFamily) {
        let is_abandoned = Arc::new(AtomicBool::new(false));
        let this = self.this.clone();
        let answer = move |result: Result<SystemResolution, String>| {
            let Some(this) = this.upgrade() else {
                return;
            };
            // An answer to a lookup the resolver gave up on is dropped.
            if this.system_requests.borrow_mut().remove(&request).is_none() {
                return;
            }
            this.notify(|resolver, now| match result {
                Ok((addresses, canonical_name)) => resolver.on_system_resolved_with_canonical_name(
                    request,
                    Ok(addresses),
                    canonical_name.as_deref(),
                    now,
                ),
                Err(error) => resolver.on_system_resolved(request, Err(error), now),
            });
        };

        // The Linux sandbox denies the service the files that the system resolver reads, like /etc/resolv.conf, so the
        // UI process looks the name up there.
        let task = if cfg!(target_os = "linux") {
            let receiver = self
                .server
                .upgrade()
                .and_then(|server| server.resolve_with_system_resolver(&name, family == AddressFamily::V6));
            tokio::task::spawn_local(async move {
                let result = match receiver {
                    Some(receiver) => match receiver.await {
                        Ok(Some(resolution)) => Ok(resolution),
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

        self.system_requests
            .borrow_mut()
            .insert(request, SystemRequest { task, is_abandoned });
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
