/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! A local TLS server for the tests, which serves one connection after another on a thread of its own.

#![allow(non_camel_case_types, non_snake_case, clippy::upper_case_acronyms)]

use core::ffi::{c_int, c_long, c_uchar, c_uint, c_void};
use std::ffi::CStr;
use std::io::{ErrorKind, Read, Write};
use std::net::{Ipv4Addr, Shutdown, TcpListener, TcpStream, UdpSocket};
use std::os::fd::{AsRawFd, BorrowedFd};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use crate::aia::AiaCollector;
use crate::openssl::{Certificate, certificates_from_pem};
use crate::openssl_sys::{
    BIO, BIO_free, BIO_new_mem_buf, OPENSSL_STACK, SSL, SSL_CB_HANDSHAKE_DONE, SSL_CIPHER, SSL_CIPHER_get_name,
    SSL_CTX, SSL_CTX_free, SSL_CTX_new, SSL_METHOD, SSL_OP_NO_RENEGOTIATION, SSL_ctrl, pem_password_cb,
};
use crate::tls::configure_ssl_context;

/// How long the server waits for a client to send or to take something.
const SOCKET_TIMEOUT: Duration = Duration::from_secs(10);

const SSL_CLIENT_HELLO_SUCCESS: c_int = 1;
const SSL_TLSEXT_ERR_OK: c_int = 0;
const SSL_TLSEXT_ERR_NOACK: c_int = 3;
const SSL_CTRL_SET_MIN_PROTO_VERSION: c_int = 123;
const SSL_CTRL_SET_MAX_PROTO_VERSION: c_int = 124;
const TLS1_2_VERSION: c_long = 0x0303;

#[repr(C)]
struct EVP_PKEY {
    _opaque: [u8; 0],
}

type SSL_client_hello_cb = unsafe extern "C" fn(*mut SSL, *mut c_int, *mut c_void) -> c_int;
type SSL_CTX_alpn_select_cb =
    unsafe extern "C" fn(*mut SSL, *mut *const c_uchar, *mut c_uchar, *const c_uchar, c_uint, *mut c_void) -> c_int;

// NB: These follow the headers of OpenSSL 3.x, as the declarations that the service itself uses do.
unsafe extern "C" {
    fn PEM_read_bio_PrivateKey(
        bio: *mut BIO,
        key: *mut *mut EVP_PKEY,
        callback: Option<pem_password_cb>,
        user_data: *mut c_void,
    ) -> *mut EVP_PKEY;
    fn EVP_PKEY_free(key: *mut EVP_PKEY);

    fn TLS_server_method() -> *const SSL_METHOD;
    fn SSL_CTX_use_PrivateKey(context: *mut SSL_CTX, key: *mut EVP_PKEY) -> c_int;
    fn SSL_CTX_set_client_hello_cb(context: *mut SSL_CTX, callback: Option<SSL_client_hello_cb>, argument: *mut c_void);
    fn SSL_CTX_set_alpn_select_cb(
        context: *mut SSL_CTX,
        callback: Option<SSL_CTX_alpn_select_cb>,
        argument: *mut c_void,
    );
    fn SSL_CTX_clear_options(context: *mut SSL_CTX, options: u64) -> u64;
    fn SSL_CTX_get_info_callback(
        context: *mut SSL_CTX,
    ) -> Option<unsafe extern "C" fn(ssl: *const SSL, location: c_int, value: c_int)>;
    fn SSL_client_hello_get0_ciphers(ssl: *mut SSL, identifiers: *mut *const c_uchar) -> usize;
    fn SSL_CIPHER_find(ssl: *mut SSL, identifier: *const c_uchar) -> *const SSL_CIPHER;

    fn SSL_new(context: *mut SSL_CTX) -> *mut SSL;
    fn SSL_free(ssl: *mut SSL);
    fn SSL_get1_supported_ciphers(ssl: *mut SSL) -> *mut OPENSSL_STACK;
    fn SSL_set_fd(ssl: *mut SSL, fd: c_int) -> c_int;
    fn SSL_get_fd(ssl: *const SSL) -> c_int;
    fn SSL_pending(ssl: *const SSL) -> c_int;
    fn SSL_accept(ssl: *mut SSL) -> c_int;
    fn SSL_connect(ssl: *mut SSL) -> c_int;
    fn SSL_get_options(ssl: *const SSL) -> u64;
    fn SSL_read(ssl: *mut SSL, buffer: *mut c_void, length: c_int) -> c_int;
    fn SSL_write(ssl: *mut SSL, buffer: *const c_void, length: c_int) -> c_int;
    fn SSL_shutdown(ssl: *mut SSL) -> c_int;
}

/// Reads the certificate that a PEM document holds.
pub fn read_certificate(pem: &str) -> Certificate {
    let mut certificates = certificates_from_pem(pem.as_bytes());
    assert_eq!(certificates.len(), 1, "the document holds a certificate");
    certificates.remove(0)
}

/// The names of the cipher suites that the OpenSSL of this machine lets a client offer for TLS 1.2 and later.
pub fn enabled_cipher_suites() -> Vec<String> {
    let mut names = Vec::new();
    // SAFETY: The context and the connection are made and freed here. The stack of cipher suites is the caller's to
    //         free, and each entry is a cipher suite that OpenSSL keeps for as long as the process lives, as it does
    //         the name of each.
    unsafe {
        let context = SSL_CTX_new(crate::openssl_sys::TLS_client_method());
        let ssl = SSL_new(context);
        // curl sets this minimum itself, whatever the configuration says.
        SSL_ctrl(
            ssl,
            SSL_CTRL_SET_MIN_PROTO_VERSION,
            TLS1_2_VERSION,
            std::ptr::null_mut(),
        );
        let enabled = SSL_get1_supported_ciphers(ssl);
        for i in 0..crate::openssl_sys::OPENSSL_sk_num(enabled) {
            let name = SSL_CIPHER_get_name(crate::openssl_sys::OPENSSL_sk_value(enabled, i).cast());
            names.push(CStr::from_ptr(name).to_string_lossy().into_owned());
        }
        crate::openssl_sys::OPENSSL_sk_free(enabled);
        SSL_free(ssl);
        SSL_CTX_free(context);
    }
    names
}

pub fn client_options_after_handshake(server: Option<&TlsServer>) -> u64 {
    // SAFETY: The context and the connection are made and freed here, and the socket stays open meanwhile.
    unsafe {
        let context = SSL_CTX_new(crate::openssl_sys::TLS_client_method());
        // The OpenSSL configuration of this machine may disable renegotiation.
        SSL_CTX_clear_options(context, SSL_OP_NO_RENEGOTIATION);
        let collector = AiaCollector::new(false, String::new(), 0);
        configure_ssl_context(
            std::ptr::null_mut(),
            context.cast(),
            Rc::as_ptr(&collector).cast_mut().cast(),
        );
        let ssl = SSL_new(context);
        SSL_ctrl(
            ssl,
            SSL_CTRL_SET_MAX_PROTO_VERSION,
            TLS1_2_VERSION,
            std::ptr::null_mut(),
        );
        let connection = server.map(|server| {
            let connection = TcpStream::connect((Ipv4Addr::LOCALHOST, server.port())).expect("the server listens");
            SSL_set_fd(ssl, connection.as_raw_fd());
            assert_eq!(SSL_connect(ssl), 1);
            connection
        });
        if connection.is_none() {
            let callback = SSL_CTX_get_info_callback(context).expect("the context has an info callback");
            callback(ssl, SSL_CB_HANDSHAKE_DONE, 1);
        }
        let options = SSL_get_options(ssl);
        SSL_free(ssl);
        SSL_CTX_free(context);
        drop(connection);
        options
    }
}

/// What the server agrees to speak over a connection.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ApplicationProtocol {
    /// Whatever a client speaks that asks for nothing in particular.
    Unnegotiated,
    Http2,
}

/// A connection that has completed its TLS handshake.
pub struct TlsStream {
    ssl: *mut SSL,
}

impl TlsStream {
    /// Reads some bytes. Returns nothing once the client has closed the connection, or has sent nothing for too long.
    pub fn read(&mut self, buffer: &mut [u8]) -> Option<usize> {
        // SAFETY: The connection is alive, and this reads at most as many bytes as the buffer holds.
        let count = unsafe { SSL_read(self.ssl, buffer.as_mut_ptr().cast(), buffer.len() as c_int) };
        usize::try_from(count).ok().filter(|&count| count > 0)
    }

    /// Reads until the end of the head of an HTTP request, and returns the head.
    pub fn read_request_head(&mut self) -> Option<String> {
        const MAXIMUM_REQUEST_HEAD_SIZE: usize = 16 * 1024;

        let mut request = Vec::new();
        let mut buffer = [0; 4096];
        loop {
            if let Some(head_end) = request.windows(4).position(|window| window == b"\r\n\r\n") {
                return Some(String::from_utf8_lossy(&request[..head_end]).into_owned());
            }
            if request.len() >= MAXIMUM_REQUEST_HEAD_SIZE {
                return None;
            }
            let count = self.read(&mut buffer)?;
            request.extend_from_slice(&buffer[..count]);
        }
    }

    pub fn write_all(&mut self, bytes: &[u8]) -> bool {
        // SAFETY: The connection is alive, and this writes the bytes of the slice.
        let count = unsafe { SSL_write(self.ssl, bytes.as_ptr().cast(), bytes.len() as c_int) };
        usize::try_from(count).is_ok_and(|count| count == bytes.len())
    }

    /// Passes bytes on between the client and a local port, until either closes its connection.
    pub fn tunnel_to(&mut self, port: u16) {
        const WAIT: Duration = Duration::from_millis(5);
        let has_nothing_yet =
            |error: &std::io::Error| matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut);

        // SAFETY: The connection keeps its socket open, and this duplicates the descriptor.
        let client = unsafe { BorrowedFd::borrow_raw(SSL_get_fd(self.ssl)) }.try_clone_to_owned();
        let (Ok(client), Ok(mut server)) = (client, TcpStream::connect((Ipv4Addr::LOCALHOST, port))) else {
            return;
        };
        let client = TcpStream::from(client);
        let _ = client.set_read_timeout(Some(WAIT));
        let _ = server.set_read_timeout(Some(WAIT));

        let mut buffer = [0; 16 * 1024];
        loop {
            match server.read(&mut buffer) {
                Ok(0) => return,
                Ok(count) if self.write_all(&buffer[..count]) => {}
                Err(error) if has_nothing_yet(&error) => {}
                _ => return,
            }
            // SAFETY: The connection is alive.
            if unsafe { SSL_pending(self.ssl) } == 0 {
                match client.peek(&mut [0]) {
                    Ok(0) => return,
                    Ok(_) => {}
                    Err(error) if has_nothing_yet(&error) => continue,
                    Err(_) => return,
                }
            }
            if let Some(count) = self.read(&mut buffer)
                && server.write_all(&buffer[..count]).is_err()
            {
                return;
            }
        }
    }
}

/// An SSL context that the thread of a server uses once the thread that made it has handed it over.
struct Context(*mut SSL_CTX);

// SAFETY: OpenSSL lets any one thread at a time use a context.
unsafe impl Send for Context {}

impl Drop for Context {
    fn drop(&mut self) {
        // SAFETY: The context is alive, and nothing uses it after this.
        unsafe { SSL_CTX_free(self.0) };
    }
}

unsafe extern "C" fn did_receive_client_hello(
    ssl: *mut SSL,
    _: *mut c_int,
    offered_cipher_suites: *mut c_void,
) -> c_int {
    let mut names = Vec::new();
    // SAFETY: OpenSSL passes a live connection, and the cipher suites that its client offers as two bytes each. A
    //         cipher suite that OpenSSL knows, and its name, live as long as the process.
    unsafe {
        let mut identifiers: *const c_uchar = std::ptr::null();
        let length = SSL_client_hello_get0_ciphers(ssl, &raw mut identifiers);
        for identifier in ak::slice_from_raw_parts(identifiers, length).as_chunks::<2>().0 {
            // TLS_EMPTY_RENEGOTIATION_INFO_SCSV and TLS_FALLBACK_SCSV signal to the server and are not cipher suites.
            if matches!(u16::from_be_bytes(*identifier), 0x00ff | 0x5600) {
                continue;
            }
            let cipher = SSL_CIPHER_find(ssl, identifier.as_ptr());
            names.push(if cipher.is_null() {
                "unknown".to_owned()
            } else {
                CStr::from_ptr(SSL_CIPHER_get_name(cipher))
                    .to_string_lossy()
                    .into_owned()
            });
        }
    }

    // SAFETY: The argument is what the server gave with the callback, which the server keeps alive.
    let offered_cipher_suites = unsafe { &*offered_cipher_suites.cast::<Mutex<Vec<String>>>() };
    *offered_cipher_suites.lock().unwrap_or_else(PoisonError::into_inner) = names;
    SSL_CLIENT_HELLO_SUCCESS
}

unsafe extern "C" fn select_http2(
    _: *mut SSL,
    selected: *mut *const c_uchar,
    selected_length: *mut c_uchar,
    offered: *const c_uchar,
    offered_length: c_uint,
    _: *mut c_void,
) -> c_int {
    // SAFETY: OpenSSL passes the protocols that the client offers, each after a byte that says how long it is, and
    //         where to write the one that the server picks, which is to be one of those.
    unsafe {
        let mut offered_protocols = ak::slice_from_raw_parts(offered, offered_length as usize);
        while let Some((&length, rest)) = offered_protocols.split_first() {
            let Some((protocol, rest)) = rest.split_at_checked(usize::from(length)) else {
                break;
            };
            if protocol == b"h2" {
                *selected = protocol.as_ptr();
                *selected_length = length;
                return SSL_TLSEXT_ERR_OK;
            }
            offered_protocols = rest;
        }
    }
    SSL_TLSEXT_ERR_NOACK
}

/// Listens on a local port that no server of this process has listened on before, and that is free for UDP too.
// NB: The service remembers what it learns about the certificate of a host and port for as long as the process lives,
//     and every test runs in the one process.
pub fn listen_on_unused_port() -> TcpListener {
    static USED_PORTS: Mutex<Vec<u16>> = Mutex::new(Vec::new());

    let mut used_ports = USED_PORTS.lock().unwrap_or_else(PoisonError::into_inner);
    // NB: The listeners on used ports stay open until an unused one is found, so that the system picks another.
    let mut listeners_on_used_ports = Vec::new();
    loop {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("a local port to listen on");
        let port = listener.local_addr().expect("the address of the listener").port();
        // NB: The tests also serve DNS over UDP on ports picked here.
        if !used_ports.contains(&port) && UdpSocket::bind((Ipv4Addr::LOCALHOST, port)).is_ok() {
            used_ports.push(port);
            return listener;
        }
        listeners_on_used_ports.push(listener);
    }
}

/// Serves each client that completes a TLS handshake with the same certificate on a loopback port.
pub struct TlsServer {
    port: u16,
    is_stopping: Arc<AtomicBool>,
    /// The connection that the server is serving, if it is serving one.
    current_connection: Arc<Mutex<Option<TcpStream>>>,
    offered_cipher_suites: Arc<Mutex<Vec<String>>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl TlsServer {
    /// Starts a server that has `serve` speak to each client, one after another. Any certificates that follow the
    /// server's own in `certificate_chain` are sent along with it.
    pub fn start(
        certificate_chain: &str,
        key: &str,
        application_protocol: ApplicationProtocol,
        serve: impl Fn(&mut TlsStream) + Send + 'static,
    ) -> Self {
        let offered_cipher_suites = Arc::new(Mutex::new(Vec::new()));

        // SAFETY: The context is made here and freed by the thread of the server. It keeps references of its own to
        //         the certificate and the key, which are freed here. The callbacks take what they are given with.
        let context = unsafe {
            let context = SSL_CTX_new(TLS_server_method());
            assert!(!context.is_null());

            let key_bio = BIO_new_mem_buf(key.as_ptr().cast(), key.len() as c_int);
            let private_key = PEM_read_bio_PrivateKey(key_bio, std::ptr::null_mut(), None, std::ptr::null_mut());
            BIO_free(key_bio);
            assert!(!private_key.is_null(), "the document holds a private key");
            let certificates = certificates_from_pem(certificate_chain.as_bytes());
            let (certificate, issuers) = certificates.split_first().expect("the document holds a certificate");
            certificate.as_ref().use_as_certificate_of(context);
            for issuer in issuers {
                issuer.as_ref().add_to_chain_of(context);
            }
            assert_eq!(SSL_CTX_use_PrivateKey(context, private_key), 1);
            EVP_PKEY_free(private_key);

            SSL_CTX_set_client_hello_cb(
                context,
                Some(did_receive_client_hello),
                Arc::as_ptr(&offered_cipher_suites).cast_mut().cast(),
            );
            if application_protocol == ApplicationProtocol::Http2 {
                SSL_CTX_set_alpn_select_cb(context, Some(select_http2), std::ptr::null_mut());
            }
            Context(context)
        };

        let listener = listen_on_unused_port();
        let port = listener.local_addr().expect("the address of the listener").port();
        let is_stopping = Arc::new(AtomicBool::new(false));
        let current_connection = Arc::new(Mutex::new(None));

        let thread = {
            let is_stopping = is_stopping.clone();
            let current_connection = current_connection.clone();
            // NB: The callback of the context reads the cipher suites through a pointer for as long as the thread runs.
            let offered_cipher_suites = offered_cipher_suites.clone();
            std::thread::spawn(move || {
                let context = context;
                let _offered_cipher_suites = offered_cipher_suites;
                loop {
                    let Ok((connection, _)) = listener.accept() else {
                        continue;
                    };
                    if is_stopping.load(Ordering::Relaxed) {
                        return;
                    }
                    let _ = connection.set_read_timeout(Some(SOCKET_TIMEOUT));
                    let _ = connection.set_write_timeout(Some(SOCKET_TIMEOUT));
                    *current_connection.lock().unwrap_or_else(PoisonError::into_inner) = connection.try_clone().ok();

                    // SAFETY: The connection is made and freed here, and its socket stays open meanwhile.
                    unsafe {
                        let ssl = SSL_new(context.0);
                        SSL_set_fd(ssl, connection.as_raw_fd());
                        // NB: A client that rejects the certificate closes the connection mid-handshake.
                        if SSL_accept(ssl) == 1 {
                            serve(&mut TlsStream { ssl });
                            SSL_shutdown(ssl);
                        }
                        SSL_free(ssl);
                    }
                    current_connection.lock().unwrap_or_else(PoisonError::into_inner).take();
                }
            })
        };

        Self {
            port,
            is_stopping,
            current_connection,
            offered_cipher_suites,
            thread: Some(thread),
        }
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    /// The names of the cipher suites that the last client offered, in its order of preference.
    pub fn offered_cipher_suites(&self) -> Vec<String> {
        self.offered_cipher_suites
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl Drop for TlsServer {
    fn drop(&mut self) {
        self.is_stopping.store(true, Ordering::Relaxed);
        // A client that is still connected has nobody left to speak for it.
        if let Some(connection) = &*self.current_connection.lock().unwrap_or_else(PoisonError::into_inner) {
            let _ = connection.shutdown(Shutdown::Both);
        }
        // Wake up accept() with a connection of our own.
        let wake = TcpStream::connect((Ipv4Addr::LOCALHOST, self.port));
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        drop(wake);
    }
}
