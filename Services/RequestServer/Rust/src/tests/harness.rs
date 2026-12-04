/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Once};
use std::time::Duration;

use ak::Base64Alphabet;
use libcrypto_rust::{ShaHashKind, sha_digest};
use libhttp_rust::cache::CacheMode;
use libipc_rust::transport::Transport;
use libipc_rust::wire::{ByteString, Decoder, EndpointMessage, decode_message_header};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

use crate::curl_sys::{CURL_GLOBAL_DEFAULT, CURLE_OK, curl_global_init};
use crate::ipc_types::{
    HTTP_CacheMode, HTTP_Cookie_IncludeCredentials, HTTP_Cookie_SameSiteContext, HTTP_Cookie_SameSiteStatus,
    HTTP_Header, HTTP_NetworkIsolationKey, RequestServer_IsPrivate, RequestServer_SiteBinding,
    Requests_CertificateError, URL_URL, request_client, request_server, request_server_control,
    request_server_control_client,
};
use crate::server::{self, Options};
use crate::tls;

/// How long a test waits for anything before it fails.
const TIMEOUT: Duration = Duration::from_secs(10);

/// What the service is started with unless a test asks for something else.
pub fn default_options() -> Options {
    Options {
        stats_log: None,
        disk_cache: None,
        certificate_path: None,
        is_test_mode: false,
        resource_substitutions: None,
        curl_wakes_all_pending_transfers: false,
        guess_mime_type: Box::new(|_| "application/octet-stream".to_owned()),
    }
}

/// Runs the service with `options` and then `test`, which speaks to the service as the UI process does.
pub fn run_test<Test: Future<Output = ()>>(options: Options, test: impl FnOnce(TestService) -> Test) {
    static INITIALIZE: Once = Once::new();
    INITIALIZE.call_once(|| {
        // SAFETY: Nothing uses libcurl before this, and no other test gets here meanwhile.
        assert_eq!(unsafe { curl_global_init(CURL_GLOBAL_DEFAULT) }, CURLE_OK);
        tls::initialize();
    });

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("the runtime starts");
    tokio::task::LocalSet::new().block_on(&runtime, async {
        let (control, handle) = Transport::create_paired().expect("a pair of sockets");
        let service = tokio::task::spawn_local(server::run(control, options));

        let control = Transport::from_handle(handle).expect("a transport for the other socket");
        tokio::time::timeout(4 * TIMEOUT, test(TestService::new(control)))
            .await
            .expect("the test finishes in time");

        // NB: The test dropped its connections, which is what the service runs for.
        tokio::time::timeout(TIMEOUT, service)
            .await
            .expect("the service stops once nothing is connected to it")
            .expect("the service does not panic");
    });
}

/// A directory of a test's own, which goes away with it.
pub struct TemporaryDirectory {
    path: PathBuf,
}

impl TemporaryDirectory {
    pub fn new(name: &str) -> Self {
        static NEXT_DIRECTORY_INDEX: AtomicU64 = AtomicU64::new(0);

        let index = NEXT_DIRECTORY_INDEX.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("requestserver-{name}-{}-{index}", std::process::id()));
        std::fs::create_dir_all(&path).expect("a temporary directory is made");
        Self { path }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TemporaryDirectory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// A message of either direction of a connection: what the service sends on its own, or its answer to a message that
/// waits for one.
pub enum Received<Message, Response> {
    Message(Message),
    Response(Response),
}

/// The end of a connection that a test holds, with a thread that reads what the service sends.
struct Connection<Message, Response> {
    transport: Arc<Transport>,
    received: UnboundedReceiver<Received<Message, Response>>,
}

impl<Message: Send + 'static, Response: Send + 'static> Connection<Message, Response> {
    fn new(
        transport: Transport,
        message_magic: u32,
        decode_message: fn(&[u8], Vec<libipc_rust::Attachment>) -> Result<Message, libipc_rust::DecodeError>,
        decode_response: fn(&[u8], Vec<libipc_rust::Attachment>) -> Result<Response, libipc_rust::DecodeError>,
    ) -> Self {
        let transport = Arc::new(transport);
        let (sender, received) = unbounded_channel();

        let reading_transport = transport.clone();
        std::thread::spawn(move || {
            while let Some(message) = reading_transport.receive() {
                let (bytes, attachments) = message.into_parts();
                let bytes: &[u8] = bytes.as_ref();

                let magic = decode_message_header(&mut Decoder::new(bytes, std::iter::empty()))
                    .expect("the service sends well-formed messages")
                    .0;
                let received = if magic == message_magic {
                    Received::Message(decode_message(bytes, attachments).expect("a well-formed message"))
                } else {
                    Received::Response(decode_response(bytes, attachments).expect("a well-formed response"))
                };
                if sender.send(received).is_err() {
                    return;
                }
            }
        });

        Self { transport, received }
    }

    fn post(&self, message: impl EndpointMessage) {
        let (bytes, attachments) = message.encode_message().expect("the message encodes");
        self.transport
            .post_message(bytes, attachments)
            .expect("the service is there to take the message");
    }

    /// Waits for something that `select` picks, and drops whatever arrives before it.
    async fn wait_for<Selected>(
        &mut self,
        mut select: impl FnMut(Received<Message, Response>) -> Option<Selected>,
    ) -> Selected {
        let wait = async {
            loop {
                let received = self
                    .received
                    .recv()
                    .await
                    .expect("the service keeps the connection open");
                if let Some(selected) = select(received) {
                    return selected;
                }
            }
        };
        tokio::time::timeout(TIMEOUT, wait)
            .await
            .expect("the service sends what the test waits for")
    }

    /// Waits for the service to close the connection.
    async fn wait_until_closed(&mut self) {
        let wait = async { while self.received.recv().await.is_some() {} };
        tokio::time::timeout(TIMEOUT, wait)
            .await
            .expect("the service closes the connection");
    }
}

impl<Message, Response> Drop for Connection<Message, Response> {
    fn drop(&mut self) {
        self.transport.close();
    }
}

/// The UI process, as the service sees it.
pub struct TestService {
    connection: Connection<request_server_control_client::Message, request_server_control::Message>,
}

impl TestService {
    fn new(control: Transport) -> Self {
        Self {
            connection: Connection::new(
                control,
                request_server_control_client::ENDPOINT_MAGIC,
                request_server_control_client::Message::decode,
                request_server_control::Message::decode,
            ),
        }
    }

    pub fn post(&self, message: impl EndpointMessage) {
        self.connection.post(message);
    }

    /// Waits for a message that `select` picks, and drops whatever the service sends before it.
    pub async fn wait_for<Selected>(
        &mut self,
        mut select: impl FnMut(request_server_control_client::Message) -> Option<Selected>,
    ) -> Selected {
        self.connection
            .wait_for(|received| match received {
                Received::Message(message) => select(message),
                Received::Response(_) => None,
            })
            .await
    }

    /// Hands each message that the service sends to `handle`, until `done` is.
    pub async fn handle_messages_until<Output>(
        &mut self,
        done: impl Future<Output = Output>,
        mut handle: impl FnMut(&Self, request_server_control_client::Message),
    ) -> Output {
        tokio::pin!(done);
        loop {
            tokio::select! {
                output = &mut done => return output,
                message = self.wait_for(Some) => handle(self, message),
            }
        }
    }

    pub async fn wait_until_closed(&mut self) {
        self.connection.wait_until_closed().await;
    }

    /// Lets a bound client make requests for documents of a frame site under a top-level site.
    pub async fn bind_client_to_site(
        &mut self,
        client_id: i32,
        top_level_site: &str,
        frame_site: Option<&str>,
        may_be_without_cross_site_ancestor: bool,
        may_be_same_site: bool,
    ) {
        self.post(request_server_control::messages::BindClientToSite {
            client_id,
            top_level_site: top_level_site.into(),
            frame_site: frame_site.map(Into::into),
            may_be_without_cross_site_ancestor,
            may_be_same_site,
        });
        self.connection
            .wait_for(|received| match received {
                Received::Response(request_server_control::Message::BindClientToSiteResponse(_)) => Some(()),
                _ => None,
            })
            .await;
    }

    /// Has the service trust a certificate of a host and port in spite of some errors, as the user of the UI process
    /// does once they have reviewed those.
    pub async fn trust_certificate(
        &mut self,
        host: &str,
        port: u16,
        fingerprint: &str,
        errors: Requests_CertificateError,
        error_details: &str,
    ) {
        self.post(request_server_control::messages::TrustCertificate {
            host: ByteString(host.as_bytes().to_vec()),
            port,
            fingerprint: ByteString(fingerprint.as_bytes().to_vec()),
            errors,
            error_details: ByteString(error_details.as_bytes().to_vec()),
        });
        self.connection
            .wait_for(|received| match received {
                Received::Response(request_server_control::Message::TrustCertificateResponse(_)) => Some(()),
                _ => None,
            })
            .await;
    }

    /// Connects a client, as the UI process does for each of its helper processes.
    pub async fn connect_client(&mut self, site_binding: RequestServer_SiteBinding) -> TestClient {
        self.connect_client_with_privacy(site_binding, RequestServer_IsPrivate::No)
            .await
    }

    pub async fn connect_client_with_privacy(
        &mut self,
        site_binding: RequestServer_SiteBinding,
        is_private: RequestServer_IsPrivate,
    ) -> TestClient {
        self.post(request_server_control::messages::ConnectNewClient {
            is_private,
            site_binding,
        });
        let response = self
            .connection
            .wait_for(|received| match received {
                Received::Response(request_server_control::Message::ConnectNewClientResponse(response)) => {
                    Some(response)
                }
                _ => None,
            })
            .await;

        let transport = Transport::from_handle(response.handle.0).expect("a transport for the client");
        TestClient {
            id: response.client_id,
            connection: Connection::new(
                transport,
                request_client::ENDPOINT_MAGIC,
                request_client::Message::decode,
                request_server::Message::decode,
            ),
        }
    }
}

/// A helper process, as the service sees it.
pub struct TestClient {
    pub id: i32,
    connection: Connection<request_client::Message, request_server::Message>,
}

/// A request as a test starts it, with what most tests have no opinion on filled in.
pub fn start_request(request_id: u64, url: &str) -> request_server::messages::StartRequest {
    request_server::messages::StartRequest {
        request_id,
        method: ByteString(b"GET".to_vec()),
        url: wire_url(url),
        request_headers: Vec::new(),
        request_body: Vec::new(),
        cache_mode: HTTP_CacheMode(CacheMode::Default),
        network_isolation_key: None,
        include_credentials: HTTP_Cookie_IncludeCredentials::Yes,
        create_transfer_lease: false,
        address_selection_hint: None,
        notify_on_cache_miss: false,
        originating_page_id: 0,
        same_site_context: HTTP_Cookie_SameSiteContext {
            status: HTTP_Cookie_SameSiteStatus::CrossSite,
            is_top_level_navigation: false,
            is_safe_method: false,
        },
    }
}

/// The network isolation key of a document of a frame site under a top-level site, which claims no cross-site
/// ancestor.
pub fn network_isolation_key(top_level_site: &str, frame_site: Option<&str>) -> HTTP_NetworkIsolationKey {
    HTTP_NetworkIsolationKey {
        top_level_site: top_level_site.into(),
        frame_site: frame_site.map(Into::into),
        is_subframe_document: false,
        is_cross_site_main_frame_navigation: false,
        has_cross_site_ancestor: false,
    }
}

/// The value of the `Sec-WebSocket-Accept` header that a server answers a `Sec-WebSocket-Key` header with.
pub fn websocket_accept_for_key(key: &str) -> String {
    let digest = sha_digest(
        ShaHashKind::Sha1,
        format!("{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11").as_bytes(),
    )
    .expect("SHA-1 digests any input");
    String::from_utf16_lossy(&ak::encode_base64(&digest, Base64Alphabet::Base64, false).to_utf16())
}

pub fn wire_url(url: &str) -> URL_URL {
    URL_URL {
        serialized: ByteString(url.as_bytes().to_vec()),
        blob_url_entry: None,
    }
}

pub fn header(name: &str, value: &str) -> HTTP_Header {
    HTTP_Header {
        name: ByteString(name.as_bytes().to_vec()),
        value: ByteString(value.as_bytes().to_vec()),
    }
}

impl TestClient {
    pub fn post(&self, message: impl EndpointMessage) {
        self.connection.post(message);
    }

    /// Waits for a message that `select` picks, and drops whatever the service sends before it.
    pub async fn wait_for<Selected>(
        &mut self,
        mut select: impl FnMut(request_client::Message) -> Option<Selected>,
    ) -> Selected {
        self.connection
            .wait_for(|received| match received {
                Received::Message(message) => select(message),
                Received::Response(_) => None,
            })
            .await
    }

    /// Waits for the answer to a message that waits for one, and drops whatever the service sends before it.
    pub async fn wait_for_response<Selected>(
        &mut self,
        mut select: impl FnMut(request_server::Message) -> Option<Selected>,
    ) -> Selected {
        self.connection
            .wait_for(|received| match received {
                Received::Message(_) => None,
                Received::Response(response) => select(response),
            })
            .await
    }

    /// Waits for the service to say that a request has finished.
    pub async fn wait_for_request_finished(&mut self, request_id: u64) -> request_client::messages::RequestFinished {
        self.wait_for(|message| match message {
            request_client::Message::RequestFinished(finished) if finished.request_id == request_id => Some(finished),
            _ => None,
        })
        .await
    }

    /// Waits for the service to disconnect the client.
    pub async fn wait_until_closed(&mut self) {
        self.connection.wait_until_closed().await;
    }
}

/// A local HTTP server that records the head of each request and answers each with the same bytes, then closes the
/// connection.
pub struct TestHttpServer {
    port: u16,
    request_heads: Rc<RefCell<Vec<String>>>,
    accept_task: tokio::task::JoinHandle<()>,
}

impl TestHttpServer {
    pub async fn start(response: impl Into<Vec<u8>>) -> Self {
        let response: Rc<[u8]> = response.into().into();
        let listener = TcpListener::bind(("127.0.0.1", 0))
            .await
            .expect("a local port to listen on");
        let port = listener.local_addr().expect("the address of the listener").port();
        let request_heads = Rc::new(RefCell::new(Vec::new()));

        let heads = request_heads.clone();
        let accept_task = tokio::task::spawn_local(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let heads = heads.clone();
                let response = response.clone();
                tokio::task::spawn_local(async move {
                    let mut request = Vec::new();
                    let mut buffer = [0; 4096];
                    let head_end = loop {
                        match socket.read(&mut buffer).await {
                            Ok(0) | Err(_) => return,
                            Ok(byte_count) => request.extend_from_slice(&buffer[..byte_count]),
                        }
                        if let Some(head_end) = request.windows(4).position(|window| window == b"\r\n\r\n") {
                            break head_end;
                        }
                    };
                    heads
                        .borrow_mut()
                        .push(String::from_utf8_lossy(&request[..head_end]).into_owned());

                    let _ = socket.write_all(&response).await;
                    let _ = socket.shutdown().await;
                });
            }
        });

        Self {
            port,
            request_heads,
            accept_task,
        }
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn url(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}{path}", self.port)
    }

    pub fn request_heads(&self) -> Vec<String> {
        self.request_heads.borrow().clone()
    }

    /// Waits until the server has seen as many requests as `count`.
    pub async fn wait_for_requests(&self, count: usize) {
        let wait = async {
            while self.request_heads.borrow().len() < count {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        tokio::time::timeout(TIMEOUT, wait)
            .await
            .expect("the service makes the requests that the test waits for");
    }
}

impl Drop for TestHttpServer {
    fn drop(&mut self) {
        self.accept_task.abort();
    }
}
