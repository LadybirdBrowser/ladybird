/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::Notify;
use tokio::task::JoinSet;

use super::harness::{POLL_INTERVAL, TIMEOUT};
use super::tls_server::listen_on_unused_port;

/// What the server does with a connection once it has written the last piece of a response.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum AfterLastPiece {
    Close,
    /// The connection stays open and silent, which is what a transfer whose network path died looks like to the
    /// service.
    StayOpen,
}

/// How the server answers one connection: Pieces go out one at a time, one per interval.
pub struct ServerResponse {
    /// If set, wait for the test to release this response after reading the request.
    pub send_after: Option<Rc<Notify>>,
    pub pieces: Vec<Vec<u8>>,
    pub interval: Duration,
    pub after_last_piece: AfterLastPiece,
}

impl ServerResponse {
    pub fn at_once(response: impl Into<Vec<u8>>) -> Self {
        Self {
            send_after: None,
            pieces: vec![response.into()],
            interval: Duration::ZERO,
            after_last_piece: AfterLastPiece::Close,
        }
    }

    /// A response whose body goes out a piece at a time.
    pub fn in_pieces(head: String, body: &[u8], piece_size: usize, interval: Duration) -> Self {
        let mut pieces = vec![head.into_bytes()];
        pieces.extend(body.chunks(piece_size).map(<[u8]>::to_vec));
        Self {
            send_after: None,
            pieces,
            interval,
            after_last_piece: AfterLastPiece::Close,
        }
    }
}

/// What the server knows of one of its connections.
#[derive(Clone, Copy, Default)]
struct ConnectionRecord {
    has_received_request: bool,
    /// How many connections the server had seen by the time it wrote the last piece of the response.
    connection_count_when_finished: Option<usize>,
    has_peer_closed: bool,
}

/// A local HTTP server that answers some connections, either all at once or a piece at a time, and leaves others
/// hanging forever, with the request unanswered.
pub struct ScriptedHttpServer {
    port: u16,
    connections: Rc<RefCell<Vec<ConnectionRecord>>>,
    accept_task: tokio::task::JoinHandle<()>,
}

impl ScriptedHttpServer {
    /// Starts a server that asks `response_for_connection` how to answer each connection, by the index of the
    /// connection. A connection that it has no response for is never answered.
    pub fn start(response_for_connection: impl Fn(usize) -> Option<ServerResponse> + 'static) -> Self {
        // NB: The service remembers certificate exceptions by host and port for as long as the process lives, and some
        //     tests add one for the server they start. No other server gets the port of such a server this way.
        let listener = listen_on_unused_port();
        listener.set_nonblocking(true).expect("a listener that does not block");
        let listener = TcpListener::from_std(listener).expect("a listener for the runtime");
        let port = listener.local_addr().expect("the address of the listener").port();
        let connections = Rc::new(RefCell::new(Vec::new()));

        let records = connections.clone();
        let accept_task = tokio::task::spawn_local(async move {
            // NB: The connections go away with the server, which is what stops the ones that stay open.
            let mut connection_tasks = JoinSet::new();
            while let Ok((socket, _)) = listener.accept().await {
                let connection_index = records.borrow().len();
                records.borrow_mut().push(ConnectionRecord::default());

                let records = records.clone();
                let response = response_for_connection(connection_index);
                connection_tasks.spawn_local(async move {
                    let (mut reader, mut writer) = socket.into_split();

                    let mut request = Vec::new();
                    let mut buffer = [0; 4096];
                    while !request.windows(4).any(|window| window == b"\r\n\r\n") {
                        match reader.read(&mut buffer).await {
                            Ok(0) | Err(_) => {
                                records.borrow_mut()[connection_index].has_peer_closed = true;
                                return;
                            }
                            Ok(byte_count) => request.extend_from_slice(&buffer[..byte_count]),
                        }
                    }

                    records.borrow_mut()[connection_index].has_received_request = true;

                    // The request head is complete.
                    let respond = async {
                        let Some(response) = response else {
                            return std::future::pending().await;
                        };
                        if let Some(send_after) = response.send_after {
                            send_after.notified().await;
                        }
                        for (piece_index, piece) in response.pieces.iter().enumerate() {
                            if piece_index > 0 {
                                tokio::time::sleep(response.interval).await;
                            }
                            if writer.write_all(piece).await.is_err() {
                                return false;
                            }
                        }
                        let connection_count = records.borrow().len();
                        records.borrow_mut()[connection_index].connection_count_when_finished = Some(connection_count);
                        match response.after_last_piece {
                            AfterLastPiece::Close => true,
                            AfterLastPiece::StayOpen => std::future::pending().await,
                        }
                    };
                    let peer_closes =
                        async { while matches!(reader.read(&mut buffer).await, Ok(byte_count) if byte_count > 0) {} };
                    let has_peer_closed = tokio::select! {
                        has_written_response = respond => !has_written_response,
                        () = peer_closes => true,
                    };
                    records.borrow_mut()[connection_index].has_peer_closed = has_peer_closed;
                });
            }
        });

        Self {
            port,
            connections,
            accept_task,
        }
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn url(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}{path}", self.port)
    }

    pub fn connection_count(&self) -> usize {
        self.connections.borrow().len()
    }

    /// How many connections the server had seen by the time it wrote the last piece of the response of a connection,
    /// so that a test can tell whether a request that was waiting on that transfer held off until it finished.
    pub fn connection_count_when_finished(&self, connection_index: usize) -> Option<usize> {
        self.connections.borrow()[connection_index].connection_count_when_finished
    }

    /// Waits until the server has seen as many connections as `count`.
    pub async fn wait_for_connections(&self, count: usize) {
        self.wait_until(|| self.connection_count() >= count).await;
    }

    /// How many connections the head of a request has arrived on.
    pub fn received_request_count(&self) -> usize {
        let connections = self.connections.borrow();
        connections
            .iter()
            .filter(|connection| connection.has_received_request)
            .count()
    }

    /// How many connections their client has closed.
    pub fn closed_connection_count(&self) -> usize {
        let connections = self.connections.borrow();
        connections
            .iter()
            .filter(|connection| connection.has_peer_closed)
            .count()
    }

    /// Waits until the head of a request has arrived on as many connections as `count`.
    pub async fn wait_for_requests(&self, count: usize) {
        self.wait_until(|| self.received_request_count() >= count).await;
    }

    /// Waits until the client of a connection has closed it.
    pub async fn wait_until_peer_closed(&self, connection_index: usize) {
        self.wait_until(|| {
            let connections = self.connections.borrow();
            connections
                .get(connection_index)
                .is_some_and(|connection| connection.has_peer_closed)
        })
        .await;
    }

    async fn wait_until(&self, is_done: impl Fn() -> bool) {
        let wait = async {
            while !is_done() {
                tokio::time::sleep(POLL_INTERVAL).await;
            }
        };
        tokio::time::timeout(TIMEOUT, wait)
            .await
            .expect("the service does what the test waits for");
    }
}

impl Drop for ScriptedHttpServer {
    fn drop(&mut self) {
        self.accept_task.abort();
    }
}
