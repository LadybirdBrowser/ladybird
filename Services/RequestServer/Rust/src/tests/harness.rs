/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Once};
use std::time::Duration;

use ak::base64::{self, Alphabet};
use libcrypto_rust::{ShaHashKind, sha_digest};
use libhttp_rust::cache::{CacheMode, TEST_CACHE_STATUS_HEADER};
use libhttp_rust::disk_cache::{DiskCache, Mode};
use libipc_rust::transport::Transport;
use libipc_rust::wire::ByteString;
use libipc_rust::{
    AsyncMessage, CallId, ChannelEnd, Connection, Dispatcher, Endpoint, EndpointMessage, ReplyTo, SyncMessage,
};
use libwebsocket_rust::ReadyState;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Notify, oneshot};

use crate::curl_sys::{CURL_GLOBAL_DEFAULT, CURLE_OK, curl_global_init};
use crate::ipc_types::{
    HTTP_CacheMode, HTTP_Cookie_IncludeCredentials, HTTP_Cookie_SameSiteContext, HTTP_Cookie_SameSiteStatus,
    HTTP_Header, HTTP_NetworkIsolationKey, RequestServer_IsPrivate, RequestServer_SiteBinding, RequestServer_SiteGrant,
    RequestServer_WebSocketFragment, Requests_CertificateError, Requests_ExportedRequest, Requests_NetworkError,
    URL_URL, request_client, request_server, request_server_control, request_server_control_client,
};
use crate::request::{MAXIMUM_WAIT_FOR_CACHE, REVALIDATION_STALL_TIMEOUT, WAIT_FOR_CACHE_TIMEOUT};
use crate::server::{self, Options};
use crate::tls;

/// How long a test waits for anything before it fails.
pub const TIMEOUT: Duration = Duration::from_secs(10);

/// How often a test looks at something that it waits for and that nothing tells it about.
pub const POLL_INTERVAL: Duration = Duration::from_millis(5);

/// What the service is started with unless a test asks for something else.
pub fn default_options() -> Options {
    Options {
        stats_log: None,
        disk_cache: None,
        disk_cache_initialization_failed: false,
        certificate_path: None,
        waits_for_system_certificates: false,
        is_test_mode: false,
        resource_substitutions: None,
        curl_wakes_all_pending_transfers: false,
        wait_for_cache_timeout: WAIT_FOR_CACHE_TIMEOUT,
        maximum_wait_for_cache: MAXIMUM_WAIT_FOR_CACHE,
        revalidation_stall_timeout: REVALIDATION_STALL_TIMEOUT,
        guess_mime_type: Box::new(|_| "application/octet-stream".to_owned()),
        response_body_filter_budget: Default::default(),
    }
}

/// Runs the service with `options` and then `test`, which speaks to the service as the UI process does.
pub fn run_test<Test: Future<Output = ()>>(options: Options, test: impl FnOnce(TestService) -> Test) {
    run_services([options], async |services| {
        let [service] = services;
        test(service).await;
    });
}

/// Runs two services, as the UI process does for two sites, and then `test`.
pub fn run_test_with_two_services<Test: Future<Output = ()>>(
    first_options: Options,
    second_options: Options,
    test: impl FnOnce(TestService, TestService) -> Test,
) {
    run_services([first_options, second_options], async |services| {
        let [first, second] = services;
        test(first, second).await;
    });
}

fn test_runtime() -> tokio::runtime::Runtime {
    static INITIALIZE: Once = Once::new();
    INITIALIZE.call_once(|| {
        // SAFETY: Nothing uses libcurl before this, and no other test gets here meanwhile.
        assert_eq!(unsafe { curl_global_init(CURL_GLOBAL_DEFAULT) }, CURLE_OK);
        // NB: Tests name the certificates that they trust for each service.
        tls::initialize(true);
    });

    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("the runtime starts")
}

fn service_pair() -> (Transport, TestService) {
    let (control, handle) = Transport::create_paired().expect("a pair of sockets");
    let service = TestService::new(Transport::from_handle(handle).expect("a transport for the other socket"));
    (control, service)
}

pub fn run_test_with_deferred_tasks(test: impl AsyncFnOnce(TestService, &tokio::task::LocalSet)) {
    let runtime = test_runtime();
    let tasks = tokio::task::LocalSet::new();
    let _guard = tasks.enter();
    runtime.block_on(async {
        let (control, service) = service_pair();
        tokio::time::timeout(4 * TIMEOUT, async {
            tokio::join!(server::run(control, default_options()), test(service, &tasks));
        })
        .await
        .expect("the test finishes in time");
    });
}

fn run_services<const COUNT: usize>(options: [Options; COUNT], test: impl AsyncFnOnce([TestService; COUNT])) {
    let runtime = test_runtime();
    tokio::task::LocalSet::new().block_on(&runtime, async {
        let mut services = Vec::new();
        let test_services = options.map(|options| {
            let (control, service) = service_pair();
            services.push(tokio::task::spawn_local(server::run(control, options)));
            service
        });

        tokio::time::timeout(4 * TIMEOUT, test(test_services))
            .await
            .expect("the test finishes in time");

        // NB: The test dropped its connections, which is what a service runs for.
        for service in services {
            tokio::time::timeout(TIMEOUT, service)
                .await
                .expect("the service stops once nothing is connected to it")
                .expect("the service does not panic");
        }
    });

    for server in server::STARTED_SERVERS.take() {
        assert!(server.upgrade().is_none(), "nothing still holds the server");
    }
}

/// A disk cache in test mode, which keeps what it stores in a directory.
pub fn create_test_disk_cache(directory: &TemporaryDirectory) -> DiskCache {
    // NB: The cache has nothing to put off until the service runs, which is inside the runtime.
    let deferred_invoke = |function: Box<dyn FnOnce()>| {
        tokio::task::spawn_local(async move { function() });
    };
    DiskCache::create(Mode::Testing, directory.path(), deferred_invoke)
        .expect("the disk cache is made")
        .expect("a disk cache in test mode")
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

/// The end of a connection that a test holds.
struct TestConnection<Local: Endpoint, Peer: Endpoint> {
    dispatcher: Dispatcher<Local, Peer>,
    arrived: Arc<Notify>,
}

impl<Local: Endpoint, Peer: Endpoint> TestConnection<Local, Peer> {
    fn new(transport: Transport) -> Self {
        let arrived = Arc::new(Notify::new());
        let (_, dispatcher) = Connection::new(transport, {
            let arrived = arrived.clone();
            move |_| arrived.notify_one()
        });
        Self { dispatcher, arrived }
    }

    fn post(&self, message: impl EndpointMessage<Endpoint = Peer>) {
        self.dispatcher
            .connection()
            .post(message)
            .expect("the service is there to take the message");
    }

    async fn request<Request>(&self, request: Request) -> Request::Response
    where
        Request: SyncMessage<Endpoint = Peer> + Send + 'static,
        Request::Response: Send + 'static,
    {
        // The service runs on the test thread, so wait for the synchronous response on another thread.
        let connection = self.dispatcher.connection().clone();
        let response = tokio::task::spawn_blocking(move || connection.request(request));
        tokio::time::timeout(TIMEOUT, response)
            .await
            .expect("the service answers in time")
            .expect("the request does not panic")
            .expect("the service answers the request")
    }

    /// Makes a request that the service answers when it can, and observes the messages that arrive before the answer.
    async fn call<Request>(
        &mut self,
        timeout: Duration,
        request: Request,
        mut observe: impl FnMut((Local::Message, ReplyTo)),
    ) -> Request::Response
    where
        Request: AsyncMessage<Endpoint = Peer>,
        Request::Response: Send + 'static,
    {
        let (sender, mut response) = oneshot::channel();
        self.dispatcher
            .connection()
            .call(request, move |response| {
                let _ = sender.send(response);
            })
            .expect("the service is there to take the request");
        let wait = async {
            loop {
                let message = self.dispatcher.next_message_with_reply();
                if let Ok(response) = response.try_recv() {
                    // NB: The dispatcher only goes on to a message that came after the response.
                    if let Ok(Some(message)) = message {
                        observe(message);
                    }
                    return response.expect("the service answers the request");
                }
                match message {
                    Ok(Some(message)) => observe(message),
                    Ok(None) => self.arrived.notified().await,
                    Err(_) => panic!("the service closed the connection"),
                }
            }
        };
        tokio::time::timeout(timeout, wait)
            .await
            .expect("the service answers in time")
    }

    async fn receive(&mut self) -> Option<(Local::Message, ReplyTo)> {
        loop {
            match self.dispatcher.next_message_with_reply() {
                Ok(Some(message)) => return Some(message),
                Ok(None) => self.arrived.notified().await,
                Err(_) => return None,
            }
        }
    }

    async fn wait_for_within<Selected>(
        &mut self,
        timeout: Duration,
        mut select: impl FnMut(Local::Message, ReplyTo) -> Option<Selected>,
    ) -> Selected {
        let wait = async {
            loop {
                let (message, reply_to) = self.receive().await.expect("the service keeps the connection open");
                if let Some(selected) = select(message, reply_to) {
                    return selected;
                }
            }
        };
        tokio::time::timeout(timeout, wait)
            .await
            .expect("the service sends what the test waits for")
    }

    async fn wait_until_closed(&mut self) {
        let wait = async { while self.receive().await.is_some() {} };
        tokio::time::timeout(TIMEOUT, wait)
            .await
            .expect("the service closes the connection");
    }
}

impl<Local: Endpoint, Peer: Endpoint> Drop for TestConnection<Local, Peer> {
    fn drop(&mut self) {
        // Unblock a synchronous request even if the test timed out waiting for it.
        self.dispatcher.connection().close();
    }
}

/// The UI process, as the service sees it.
pub struct TestService {
    connection: TestConnection<request_server_control_client::Endpoint, request_server_control::Endpoint>,
    next_client_id: i32,
}

impl TestService {
    fn new(control: Transport) -> Self {
        Self {
            connection: TestConnection::new(control),
            next_client_id: 0,
        }
    }

    pub fn post(&self, message: impl EndpointMessage<Endpoint = request_server_control::Endpoint>) {
        self.connection.post(message);
    }

    pub fn post_unsolicited_reply(&self, message: impl EndpointMessage) {
        let (mut bytes, attachments) = message.encode_message().unwrap();
        libipc_rust::wire::set_request_id(&mut bytes, 1);
        self.connection
            .dispatcher
            .connection()
            .post_encoded(libipc_rust::transport::OutgoingPayload::Owned(bytes), attachments)
            .unwrap();
    }

    pub async fn wait_for_request<Selected>(
        &mut self,
        select: impl FnMut(request_server_control_client::Message, ReplyTo) -> Option<Selected>,
    ) -> Selected {
        self.connection.wait_for_within(TIMEOUT, select).await
    }

    /// Waits for a message that `select` picks, and drops whatever the service sends before it.
    pub async fn wait_for<Selected>(
        &mut self,
        select: impl FnMut(request_server_control_client::Message) -> Option<Selected>,
    ) -> Selected {
        self.wait_for_within(TIMEOUT, select).await
    }

    /// Like `wait_for`, for what takes longer than usual.
    pub async fn wait_for_within<Selected>(
        &mut self,
        timeout: Duration,
        mut select: impl FnMut(request_server_control_client::Message) -> Option<Selected>,
    ) -> Selected {
        self.connection
            .wait_for_within(timeout, |message, _| select(message))
            .await
    }

    /// Hands each message that the service sends to `handle`, until `done` is.
    pub async fn handle_messages_until<Output>(
        &mut self,
        done: impl Future<Output = Output>,
        mut handle: impl FnMut(&Self, request_server_control_client::Message, ReplyTo),
    ) -> Output {
        tokio::pin!(done);
        loop {
            tokio::select! {
                output = &mut done => return output,
                (message, reply) = self.wait_for_request(|message, reply| Some((message, reply))) => handle(self, message, reply),
            }
        }
    }

    pub async fn wait_until_closed(&mut self) {
        self.connection.wait_until_closed().await;
    }

    pub async fn set_web_request_interception(
        &mut self,
        events: request_server_control::messages::SetWebRequestInterception,
    ) {
        self.connection.request(events).await;
    }

    /// Waits until the service has handled every message that the UI process posted so far, which shows that the
    /// service still listens to the UI process. Whatever the service sends before then is dropped.
    pub async fn wait_until_messages_are_handled(&mut self) {
        self.observe_until_messages_are_handled(|_| {}).await;
    }

    /// As `wait_until_messages_are_handled()`, but observes what the service sends before then.
    pub async fn observe_until_messages_are_handled(
        &mut self,
        observe: impl FnMut((request_server_control_client::Message, ReplyTo)),
    ) {
        // NB: The service answers this message whatever state it is in, and answers it after the messages before it.
        let request = request_server_control::messages::EstimateCacheSizeAccessedSince {
            since: ak::time::UnixDateTime::epoch(),
        };
        self.connection.call(TIMEOUT, request, observe).await;
    }

    /// Makes a request that the service answers when it can, and drops what it sends before the answer.
    pub async fn call<Request>(&mut self, timeout: Duration, request: Request) -> Request::Response
    where
        Request: AsyncMessage<Endpoint = request_server_control::Endpoint>,
        Request::Response: Send + 'static,
    {
        self.connection.call(timeout, request, |_| {}).await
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
        self.connection
            .request(request_server_control::messages::BindClientToSite {
                client_id,
                site: RequestServer_SiteGrant {
                    top_level_site: top_level_site.into(),
                    frame_site: frame_site.map(Into::into),
                    may_be_without_cross_site_ancestor,
                    may_be_same_site,
                },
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
        self.connection
            .request(request_server_control::messages::TrustCertificate {
                host: ByteString(host.as_bytes().to_vec()),
                port,
                fingerprint: ByteString(fingerprint.as_bytes().to_vec()),
                errors,
                error_details: ByteString(error_details.as_bytes().to_vec()),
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
        let (transport, client) = ChannelEnd::with_transport_of_peer().expect("a channel for the client");
        self.next_client_id += 1;
        let id = self.next_client_id;
        self.connection
            .request(request_server_control::messages::ConnectNewClient {
                client_id: id,
                client,
                is_private,
                site_binding,
                sites: Vec::new(),
            })
            .await;

        TestClient {
            id,
            requests: RequestBookkeeping::default(),
            connection: TestConnection::new(transport),
        }
    }
}

/// How a request ended.
#[derive(Clone, Debug)]
pub struct FinishedRequest {
    pub network_error: Option<Requests_NetworkError>,
    pub total_size: u64,
    /// How the disk cache says that it treated the response, which it only does in test mode.
    pub cache_status: Option<String>,
}

/// The body of a response, as far as the client has read it.
#[derive(Default)]
struct ResponseBody {
    bytes: Vec<u8>,
    has_ended: bool,
}

/// What a client knows of its requests from the messages that it has read so far.
#[derive(Default)]
struct RequestBookkeeping {
    reads_no_bodies: bool,
    requests_with_unread_bodies: HashSet<u64>,
    /// The pipes of the bodies that the client does not read, which stay open as those of a client that is busy do.
    unread_body_pipes: Vec<(u64, std::os::fd::OwnedFd)>,
    bodies: HashMap<u64, Rc<RefCell<ResponseBody>>>,
    body_readers: Vec<tokio::task::JoinHandle<()>>,
    cache_statuses: HashMap<u64, String>,
    finished_requests: HashMap<u64, FinishedRequest>,
    transferred_requests: HashSet<u64>,
}

impl RequestBookkeeping {
    fn read_body(&mut self, request_id: u64, pipe: std::os::fd::OwnedFd) {
        let body = self.bodies.entry(request_id).or_default().clone();
        *body.borrow_mut() = ResponseBody::default();
        self.body_readers.push(tokio::task::spawn_local(async move {
            let pipe = std::os::unix::net::UnixStream::from(pipe);
            let mut pipe = tokio::net::UnixStream::from_std(pipe).expect("the pipe is a socket");
            let mut buffer = vec![0; 64 * 1024];
            loop {
                match pipe.read(&mut buffer).await {
                    Ok(0) | Err(_) => break,
                    Ok(byte_count) => body.borrow_mut().bytes.extend_from_slice(&buffer[..byte_count]),
                }
            }
            body.borrow_mut().has_ended = true;
        }));
    }

    fn observe(&mut self, message: &request_client::Message) {
        match message {
            request_client::Message::RequestStarted(started) => {
                // NB: A client that lets the pipe close breaks the transfer, so the pipe outlives the message.
                let pipe = started.fd.0.try_clone().expect("another descriptor for the pipe");
                if self.reads_no_bodies || self.requests_with_unread_bodies.contains(&started.request_id) {
                    self.unread_body_pipes.push((started.request_id, pipe));
                    return;
                }
                self.read_body(started.request_id, pipe);
            }
            request_client::Message::HeadersBecameAvailable(headers) => {
                let cache_status = headers
                    .response_headers
                    .iter()
                    .find(|header| header.name.0.eq_ignore_ascii_case(TEST_CACHE_STATUS_HEADER.as_bytes()));
                match cache_status {
                    Some(cache_status) => {
                        let cache_status = String::from_utf8_lossy(&cache_status.value.0).into_owned();
                        self.cache_statuses.insert(headers.request_id, cache_status);
                    }
                    None => {
                        self.cache_statuses.remove(&headers.request_id);
                    }
                }
            }
            request_client::Message::RequestFinished(finished) => {
                self.finished_requests.insert(
                    finished.request_id,
                    FinishedRequest {
                        network_error: finished.network_error,
                        total_size: finished.total_size,
                        cache_status: self.cache_statuses.get(&finished.request_id).cloned(),
                    },
                );
            }
            request_client::Message::RequestTransferred(transferred) => {
                self.transferred_requests.insert(transferred.request_id);
            }
            _ => {}
        }
    }
}

impl Drop for RequestBookkeeping {
    fn drop(&mut self) {
        for body_reader in &self.body_readers {
            body_reader.abort();
        }
    }
}

/// A helper process, as the service sees it. It reads the bodies of its responses as they arrive, unless a test asks
/// it not to.
pub struct TestClient {
    pub id: i32,
    requests: RequestBookkeeping,
    connection: TestConnection<request_client::Endpoint, request_server::Endpoint>,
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
        web_request_type: ByteString(Vec::new()),
        web_request_document_url: None,
        web_request_document_namespace_id: None,
        web_request_document_local_id: None,
        web_request_chain_id: 0,
        allows_http_authentication: false,
        authentication_entry_id: None,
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

/// A WebSocket's last fragments, each of them zeros, and a Close with code 1001.
pub fn websocket_finish(websocket_id: u64, fragment_sizes: &[usize]) -> request_server::messages::WebsocketFinish {
    request_server::messages::WebsocketFinish {
        websocket_id,
        fragments: fragment_sizes
            .iter()
            .enumerate()
            .map(|(index, size)| RequestServer_WebSocketFragment {
                data: vec![0; *size],
                is_text: false,
                is_final: index + 1 == fragment_sizes.len(),
            })
            .collect(),
        code: 1001,
        reason: ByteString(Vec::new()),
    }
}

/// The value of the `Sec-WebSocket-Accept` header that a server answers a `Sec-WebSocket-Key` header with.
pub fn websocket_accept_for_key(key: &str) -> String {
    let digest = sha_digest(
        ShaHashKind::Sha1,
        format!("{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11").as_bytes(),
    )
    .expect("SHA-1 digests any input");
    base64::encode_to_string(&digest, Alphabet::Standard, false)
}

pub async fn accept_websocket(socket: &mut TcpStream, frames: &[u8]) -> std::io::Result<()> {
    let mut request = Vec::new();
    let mut buffer = [0; 4096];
    while !request.windows(4).any(|window| window == b"\r\n\r\n") {
        match socket.read(&mut buffer).await? {
            0 => return Err(std::io::ErrorKind::UnexpectedEof.into()),
            byte_count => request.extend_from_slice(&buffer[..byte_count]),
        }
    }

    let request = String::from_utf8_lossy(&request).into_owned();
    socket.write_all(&websocket_handshake_response(&request, frames)).await
}

pub fn websocket_handshake_response(request: &str, frames: &[u8]) -> Vec<u8> {
    let key = request
        .lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("Sec-WebSocket-Key").then(|| value.trim())
        })
        .expect("the opening handshake of a WebSocket has a key");
    let accept = websocket_accept_for_key(key);

    let mut response = format!(
        "HTTP/1.1 101 Switching Protocols\r\n\
         Upgrade: websocket\r\n\
         Connection: Upgrade\r\n\
         Sec-WebSocket-Accept: {accept}\r\n\
         \r\n"
    )
    .into_bytes();
    response.extend_from_slice(frames);
    response
}

pub const ANSWER_TO_FIRST_MESSAGE: [u8; 1] = [7];

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ReadsMessages {
    No,
    Yes,
    /// It sends `ANSWER_TO_FIRST_MESSAGE` once it has received something, and then closes the connection.
    UntilTheFirst,
}

/// A local WebSocket server that greets every client with a text message. Returns the URL that it serves.
pub async fn start_websocket_server(
    greeting: &'static str,
    reads_messages: ReadsMessages,
) -> (String, tokio::task::JoinHandle<()>) {
    // An unmasked text frame that is the whole message.
    let frame = [&[0x81, greeting.len() as u8], greeting.as_bytes()].concat();
    start_websocket_server_with_frames(frame, reads_messages).await
}

/// A local WebSocket server that sends these frames to every client. Returns the URL that it serves.
pub async fn start_websocket_server_with_frames(
    frames: Vec<u8>,
    reads_messages: ReadsMessages,
) -> (String, tokio::task::JoinHandle<()>) {
    let frames: Rc<[u8]> = frames.into();
    let listener = TcpListener::bind(("127.0.0.1", 0))
        .await
        .expect("a local port to listen on");
    let port = listener.local_addr().expect("the address of the listener").port();

    let accept_task = tokio::task::spawn_local(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let frames = frames.clone();
            tokio::task::spawn_local(async move {
                if accept_websocket(&mut socket, &frames).await.is_err() {
                    return;
                }

                let mut buffer = [0; 4096];
                match reads_messages {
                    ReadsMessages::Yes => {}
                    ReadsMessages::No => return std::future::pending().await,
                    ReadsMessages::UntilTheFirst => {
                        let _ = socket.read(&mut buffer).await;
                        let _ = socket
                            .write_all(&[&[0x82, 1], &ANSWER_TO_FIRST_MESSAGE[..]].concat())
                            .await;
                        return;
                    }
                }
                // Hold the connection open until the client is done with it.
                while matches!(socket.read(&mut buffer).await, Ok(byte_count) if byte_count > 0) {}
            });
        }
    });

    (format!("ws://127.0.0.1:{port}/"), accept_task)
}

pub fn websocket_connect(websocket_id: u64, url: &str) -> request_server::messages::WebsocketConnect {
    request_server::messages::WebsocketConnect {
        websocket_id,
        url: wire_url(url),
        network_isolation_key: None,
        origin: ByteString(b"http://127.0.0.1".to_vec()),
        protocols: Vec::new(),
        extensions: Vec::new(),
        additional_request_headers: Vec::new(),
        originating_page_id: 42,
        same_site_context: HTTP_Cookie_SameSiteContext {
            status: HTTP_Cookie_SameSiteStatus::CrossSite,
            is_top_level_navigation: false,
            is_safe_method: false,
        },
        include_credentials: HTTP_Cookie_IncludeCredentials::Yes,
        web_request_type: ByteString(Vec::new()),
        web_request_document_url: None,
        web_request_document_namespace_id: None,
        web_request_document_local_id: None,
    }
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
    pub fn post(&self, message: impl EndpointMessage<Endpoint = request_server::Endpoint>) {
        self.connection.post(message);
    }

    pub fn call<Request>(
        &self,
        request: Request,
    ) -> oneshot::Receiver<Result<Request::Response, libipc_rust::CallError>>
    where
        Request: AsyncMessage<Endpoint = request_server::Endpoint>,
        Request::Response: Send + 'static,
    {
        self.call_that_may_be_cancelled(request).1
    }

    pub fn call_that_may_be_cancelled<Request>(
        &self,
        request: Request,
    ) -> (
        CallId,
        oneshot::Receiver<Result<Request::Response, libipc_rust::CallError>>,
    )
    where
        Request: AsyncMessage<Endpoint = request_server::Endpoint>,
        Request::Response: Send + 'static,
    {
        let (sender, receiver) = oneshot::channel();
        let call = self
            .connection
            .dispatcher
            .connection()
            .call(request, move |response| {
                let _ = sender.send(response);
            })
            .unwrap();
        (call, receiver)
    }

    pub fn cancel(&self, call: CallId) {
        self.connection.dispatcher.connection().cancel_call(call);
    }

    pub async fn answer<T>(&mut self, response: oneshot::Receiver<Result<T, libipc_rust::CallError>>) -> T {
        tokio::select! {
            result = response => result.unwrap().expect("the service answers the request"),
            _ = self.wait_for::<()>(|_| None) => unreachable!(),
        }
    }

    /// Has the client leave the bodies of its responses unread, as a client with delivery paused does.
    pub fn read_no_bodies(&mut self) {
        self.requests.reads_no_bodies = true;
    }

    /// Has the client leave the body of the response to one request unread.
    pub fn never_read_response_of(&mut self, request_id: u64) {
        self.requests.requests_with_unread_bodies.insert(request_id);
    }

    /// Has the client read the body of a response that it left unread so far.
    pub fn start_reading_response_of(&mut self, request_id: u64) {
        self.requests.requests_with_unread_bodies.remove(&request_id);
        let index = self
            .requests
            .unread_body_pipes
            .iter()
            .position(|(unread_request_id, _)| *unread_request_id == request_id)
            .expect("a response that the client left unread");
        let (_, pipe) = self.requests.unread_body_pipes.swap_remove(index);
        self.requests.read_body(request_id, pipe);
    }

    /// Waits for a message that `select` picks, and drops whatever the service sends before it.
    pub async fn wait_for<Selected>(
        &mut self,
        mut select: impl FnMut(request_client::Message) -> Option<Selected>,
    ) -> Selected {
        self.connection
            .wait_for_within(TIMEOUT, |message, _| {
                self.requests.observe(&message);
                select(message)
            })
            .await
    }

    /// Returns once the service has stopped the request.
    pub async fn stop_request(&mut self, request_id: u64) {
        self.connection.post(request_server::messages::StopRequest {
            request_id,
            follows_redirect: false,
        });
        self.connection.request(request_server::messages::GetClientId).await;
    }

    pub async fn export_request(&mut self, request_id: u64) -> Option<Requests_ExportedRequest> {
        self.connection
            .request(request_server::messages::ExportRequest { request_id })
            .await
            .exported_request
    }

    /// Has a WebSocket finish with fragments of these sizes, and a Close. Returns whether the service had room for
    /// that, and drops what it sends until then.
    pub async fn finish_websocket(&mut self, websocket_id: u64, fragment_sizes: &[usize]) -> bool {
        self.post(websocket_finish(websocket_id, fragment_sizes));
        let starts_closing = |message: &request_client::Message| {
            matches!(message, request_client::Message::WebsocketReadyStateChanged(change)
                if change.websocket_id == websocket_id && change.ready_state == ReadyState::Closing as u32)
        };
        self.connection.request(request_server::messages::GetClientId).await;
        let mut has_room = false;
        while let Some(message) = self
            .connection
            .dispatcher
            .next_message()
            .expect("the client stays connected")
        {
            has_room |= starts_closing(&message);
        }
        has_room
    }

    /// Waits for the service to say that a request has finished.
    pub async fn wait_for_request_finished(&mut self, request_id: u64) -> request_client::messages::RequestFinished {
        self.wait_for(|message| match message {
            request_client::Message::RequestFinished(finished) if finished.request_id == request_id => Some(finished),
            _ => None,
        })
        .await
    }

    /// Waits for the headers of the response to a request.
    pub async fn wait_for_headers(&mut self, request_id: u64) -> request_client::messages::HeadersBecameAvailable {
        self.wait_for(|message| match message {
            request_client::Message::HeadersBecameAvailable(headers) if headers.request_id == request_id => {
                Some(headers)
            }
            _ => None,
        })
        .await
    }

    /// Waits for a request to finish, whether or not the client has read that it did already.
    pub async fn wait_for_request_to_finish(&mut self, request_id: u64) -> FinishedRequest {
        if !self.requests.finished_requests.contains_key(&request_id) {
            self.wait_for_request_finished(request_id).await;
        }
        self.requests.finished_requests[&request_id].clone()
    }

    /// Waits for the service to say that a request has left the client for another client or another RequestServer,
    /// whether or not the client has read that it did already.
    pub async fn wait_for_request_to_be_transferred(&mut self, request_id: u64) {
        if self.requests.transferred_requests.contains(&request_id) {
            return;
        }
        self.wait_for(|message| match message {
            request_client::Message::RequestTransferred(transferred) if transferred.request_id == request_id => {
                Some(())
            }
            _ => None,
        })
        .await;
    }

    /// How many bytes of the body of a response the client has read so far.
    pub fn body_size_so_far(&self, request_id: u64) -> usize {
        self.requests
            .bodies
            .get(&request_id)
            .map_or(0, |body| body.borrow().bytes.len())
    }

    /// Reads what the service sends until `is_done` says that the client has what the test waits for.
    pub async fn read_messages_until(&mut self, mut is_done: impl FnMut(&Self) -> bool) {
        let wait = async {
            while !is_done(self) {
                // NB: Nothing tells the client that a body has grown or ended, so it looks again after a while.
                tokio::select! {
                    () = self.wait_for(|_| None) => {}
                    () = tokio::time::sleep(POLL_INTERVAL) => {}
                }
            }
        };
        tokio::time::timeout(TIMEOUT, wait)
            .await
            .expect("the service sends what the test waits for");
    }

    /// Waits for the whole body of a response, which the client reads as it arrives.
    pub async fn read_whole_body(&mut self, request_id: u64) -> Vec<u8> {
        let has_ended = |client: &Self| {
            let body = client.requests.bodies.get(&request_id);
            body.is_some_and(|body| body.borrow().has_ended)
        };
        self.read_messages_until(has_ended).await;
        std::mem::take(&mut self.requests.bodies[&request_id].borrow_mut().bytes)
    }

    /// Waits until the service has handled every message that the client posted so far.
    pub async fn wait_until_messages_are_handled(&mut self) {
        let response = self.connection.request(request_server::messages::GetClientId).await;
        assert_eq!(response.client_id, self.id);

        // The synchronous reply bypasses the dispatcher. Account for the request notifications queued before it.
        let dispatcher = &mut self.connection.dispatcher;
        while let Some(message) = dispatcher.next_message().expect("the client stays connected") {
            self.requests.observe(&message);
        }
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
                tokio::time::sleep(POLL_INTERVAL).await;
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
