/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::collections::VecDeque;
use std::marker::PhantomData;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use ak::time::MonotonicTime;

use crate::Attachment;
use crate::response_router::{ResponseKey, ResponseRouter, ResponseSlot, WaitError};
use crate::transport::{OutgoingPayload, ReceivedMessage, Transport, lock};
use crate::wire::{
    Decode, DecodeError, Decoder, DispatchError, EncodeError, Endpoint, EndpointMessage, Misbehavior, SyncMessage,
    decode_message_header,
};

/// Messages that arrived for a `Dispatcher` to take.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Arrival {
    pub message_count: usize,
    /// Nothing arrives after these messages.
    pub is_over: bool,
}

#[derive(Debug)]
pub enum PostError {
    Encode(EncodeError),
    Transport(std::io::Error),
}

#[derive(Debug)]
pub enum RequestError {
    Encode(EncodeError),
    Transport(std::io::Error),
    /// The connection was over before the response arrived.
    Disconnected,
    TimedOut,
    /// The wait was cancelled before it took the response.
    Cancelled,
    /// The response did not decode, so the connection was closed.
    Decode(DecodeError),
}

/// Cancels the wait for the response to one request. Any thread may use it.
#[derive(Clone)]
pub struct RequestCancellation {
    slot: Arc<ResponseSlot>,
}

impl RequestCancellation {
    /// Makes the request fail as cancelled, unless it has taken its response already. The response is dropped if it
    /// arrives later, or has arrived and was not taken yet.
    pub fn cancel(&self) {
        self.slot.cancel();
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct ConnectionClosed;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DispatchStatus {
    Open,
    Closed,
}

/// A connection that receives the messages of the endpoint `Local` and sends those of the endpoint `Peer`.
pub struct Connection<Local: Endpoint, Peer: Endpoint> {
    transport: Transport,
    response_router: Arc<ResponseRouter>,
    messages_taken_for_dispatch: Mutex<VecDeque<ReceivedMessage>>,
    // Held from making a request's response slot until the request is posted, so that slots queue in wire order.
    request_order: Mutex<()>,
    was_closed: AtomicBool,
    peer_misbehavior: Mutex<Option<String>>,
    endpoints: PhantomData<fn() -> (Local, Peer)>,
}

impl<Local: Endpoint, Peer: Endpoint> Connection<Local, Peer> {
    /// `on_arrival` hears of every batch of messages in the order they arrived, across all connections of the process.
    /// It runs on the IPC IO thread while that thread holds a lock, so it should only pass on what it hears.
    pub fn new(
        transport: Transport,
        on_arrival: impl Fn(Arrival) + Send + 'static,
    ) -> (Arc<Self>, Dispatcher<Local, Peer>) {
        let response_router = Arc::new(ResponseRouter::default());
        transport.set_response_router(Arc::clone(&response_router));
        let arrivals_are_over = Arc::new(AtomicBool::new(false));
        transport.set_arrival_listener(Box::new({
            let arrivals_are_over = Arc::clone(&arrivals_are_over);
            move |message_count, is_over| {
                if is_over {
                    arrivals_are_over.store(true, Ordering::Release);
                }
                on_arrival(Arrival { message_count, is_over });
            }
        }));
        let connection = Arc::new(Self {
            transport,
            response_router,
            messages_taken_for_dispatch: Mutex::new(VecDeque::new()),
            request_order: Mutex::new(()),
            was_closed: AtomicBool::new(false),
            peer_misbehavior: Mutex::new(None),
            endpoints: PhantomData,
        });
        let dispatcher = Dispatcher {
            connection: Arc::clone(&connection),
            arrivals_are_over,
            is_closed: false,
        };
        (connection, dispatcher)
    }

    pub fn post<Message: EndpointMessage<Endpoint = Peer>>(&self, message: Message) -> Result<(), PostError> {
        let (bytes, attachments) = message.encode_message().map_err(PostError::Encode)?;
        self.post_encoded(OutgoingPayload::Owned(bytes), attachments)
    }

    /// Posts a message of the peer endpoint already encoded by another part of the service, e.g. a C++ proxy.
    pub fn post_encoded(&self, payload: OutgoingPayload<'_>, attachments: Vec<Attachment>) -> Result<(), PostError> {
        self.transport
            .post_payload(payload, attachments)
            .map_err(PostError::Transport)
    }

    /// Blocks the calling thread until the response arrives. Messages that arrive meanwhile wait for the dispatcher.
    pub fn request<Request: SyncMessage<Endpoint = Peer>>(
        &self,
        request: Request,
    ) -> Result<Request::Response, RequestError> {
        let outcome = self.send_request(request)?.wait();
        self.response_of(outcome)
    }

    /// As `request()`, for a wait that another thread may cancel. `register` gets what cancels the wait once the
    /// request is sent, and returns what keeps that registered, which is dropped as soon as the wait is over. If it
    /// returns `None`, the request counts as cancelled without waiting.
    pub fn request_cancellable<Request: SyncMessage<Endpoint = Peer>, Registration>(
        &self,
        request: Request,
        register: impl FnOnce(RequestCancellation) -> Option<Registration>,
    ) -> Result<Request::Response, RequestError> {
        let slot = self.send_request(request)?;
        let registration = register(RequestCancellation {
            slot: Arc::clone(&slot),
        });
        if registration.is_none() {
            slot.cancel();
        }
        let outcome = slot.wait();
        drop(registration);
        self.response_of(outcome)
    }

    /// Blocks the calling thread until a message of the type has arrived, and takes it out of turn. The messages that
    /// arrived before it stay queued, in order, for the dispatcher, whose arrivals still count the message taken. The
    /// messages that the dispatcher took and has not handed out yet are searched first, so a handler can take one
    /// that came in the same batch as the message it handles. Fails once the connection is over with no such message
    /// left, or once the deadline passes.
    pub fn wait_for_message<Message: EndpointMessage<Endpoint = Local> + Decode>(
        &self,
        deadline: Option<MonotonicTime>,
    ) -> Result<Message, RequestError> {
        let key = ResponseKey::of::<Message>();
        let matches = move |bytes: &[u8]| ResponseKey::of_message(bytes) == Some(key);
        let taken_message = {
            let mut taken_messages = lock(&self.messages_taken_for_dispatch);
            let index = taken_messages.iter().position(|message| matches(message.bytes()));
            index.and_then(|index| taken_messages.remove(index))
        };
        if let Some(message) = taken_message {
            return self.response_of(Ok(message));
        }
        let message = self.transport.take_first_incoming_matching(matches, deadline);
        self.response_of(message)
    }

    pub fn is_open(&self) -> bool {
        self.transport.is_open()
    }

    /// What the peer did that closed the connection: send a message that did not decode, or one that the handler
    /// refused. None if the connection is open, or was closed for another reason.
    pub fn peer_misbehavior(&self) -> Option<String> {
        lock(&self.peer_misbehavior).clone()
    }

    /// Whether a thread is blocked in `wait_for_message()`. Tests use this to act once a wait is under way.
    #[doc(hidden)]
    pub fn has_blocked_wait_for_message(&self) -> bool {
        self.transport.has_incoming_waiters()
    }

    /// Waits until every message posted so far has been handed to the system.
    pub fn flush(&self) {
        self.transport.flush();
    }

    /// Fails every request that waits for a response, and drops what arrived and was not dispatched, of which the
    /// dispatcher hands out no more. Must not be called on the IPC IO thread.
    pub fn close(&self) {
        self.was_closed.store(true, Ordering::Release);
        self.transport.close();
        drop(self.transport.take_incoming());
        drop(std::mem::take(&mut *lock(&self.messages_taken_for_dispatch)));
    }

    fn close_over_peer_misbehavior(&self, what_the_peer_did: String) {
        *lock(&self.peer_misbehavior) = Some(what_the_peer_did);
        self.close();
    }

    /// As `close()`, once every message posted so far is sent.
    pub fn close_after_sending_all_pending_messages(&self) {
        self.transport.close_after_sending_all_pending_messages();
    }

    fn send_request<Request: SyncMessage<Endpoint = Peer>>(
        &self,
        request: Request,
    ) -> Result<Arc<ResponseSlot>, RequestError> {
        let (bytes, attachments) = request.encode_message().map_err(RequestError::Encode)?;
        let key = ResponseKey::of::<Request::Response>();
        let _request_order = lock(&self.request_order);
        let slot = self
            .response_router
            .expect_response(key)
            .ok_or(RequestError::Disconnected)?;
        if let Err(error) = self.transport.post_message(bytes, attachments) {
            self.response_router.forget(key, &slot);
            return Err(RequestError::Transport(error));
        }
        Ok(slot)
    }

    fn response_of<Response: EndpointMessage + Decode>(
        &self,
        outcome: Result<ReceivedMessage, WaitError>,
    ) -> Result<Response, RequestError> {
        match outcome {
            Ok(response) => self.decode_response(response),
            Err(WaitError::Disconnected) => Err(RequestError::Disconnected),
            Err(WaitError::TimedOut) => Err(RequestError::TimedOut),
            Err(WaitError::Cancelled) => Err(RequestError::Cancelled),
        }
    }

    fn decode_response<Response: EndpointMessage + Decode>(
        &self,
        response: ReceivedMessage,
    ) -> Result<Response, RequestError> {
        let (bytes, attachments) = response.into_parts();
        let mut decoder = Decoder::new(bytes.as_ref(), attachments);
        let decoded = decode_message_header(&mut decoder).and_then(|_| decoder.decode());
        decoded.map_err(|error| {
            ak::warnln!("IPC: Closing a connection that sent a malformed response: {error:?}");
            self.close_over_peer_misbehavior(format!("Message does not decode: {error:?}"));
            RequestError::Decode(error)
        })
    }
}

/// Takes the messages that arrive on a connection, in order.
pub struct Dispatcher<Local: Endpoint, Peer: Endpoint> {
    connection: Arc<Connection<Local, Peer>>,
    arrivals_are_over: Arc<AtomicBool>,
    is_closed: bool,
}

impl<Local: Endpoint, Peer: Endpoint> Dispatcher<Local, Peer> {
    pub fn connection(&self) -> &Arc<Connection<Local, Peer>> {
        &self.connection
    }

    /// Hands the messages of an arrival to the handler, and posts the response of each synchronous one. Closes the
    /// connection over a message that does not decode or that the handler refuses.
    pub fn dispatch(&mut self, arrival: Arrival, handler: &mut Local::Handler) -> DispatchStatus {
        for _ in 0..arrival.message_count {
            if self.is_closed {
                break;
            }
            let Some(message) = self.take_message() else {
                break;
            };
            let Some(message) = self.decode(message) else {
                continue;
            };
            let outcome = message
                .map_err(DispatchError::from)
                .and_then(|message| Local::handle(handler, message));
            match outcome {
                Ok(None) => {}
                Ok(Some((bytes, attachments))) => {
                    let _ = self.connection.transport.post_message(bytes, attachments);
                }
                Err(error) => {
                    ak::warnln!("IPC: Closing a connection over a message: {error:?}");
                    match error {
                        DispatchError::Decode(error) => self
                            .connection
                            .close_over_peer_misbehavior(format!("Message does not decode: {error:?}")),
                        DispatchError::Misbehavior(Misbehavior(what_the_peer_did)) => self
                            .connection
                            .close_over_peer_misbehavior(what_the_peer_did.to_string()),
                        DispatchError::EncodeResponse(_) => self.connection.close(),
                    }
                    self.finish(handler);
                }
            }
        }
        if arrival.is_over {
            self.finish(handler);
        }
        if self.is_closed {
            return DispatchStatus::Closed;
        }
        DispatchStatus::Open
    }

    /// The next message that has arrived, if any. Closes the connection over a message that does not decode.
    pub fn next_message(&mut self) -> Result<Option<Local::Message>, ConnectionClosed> {
        loop {
            if self.is_closed {
                return Err(ConnectionClosed);
            }
            // Read before taking, so that the last messages are taken before the connection is found closed.
            let arrivals_are_over = self.arrivals_are_over.load(Ordering::Acquire);
            let Some(message) = self.take_message() else {
                if arrivals_are_over {
                    self.is_closed = true;
                    return Err(ConnectionClosed);
                }
                return Ok(None);
            };
            if let Some(message) = self.decode_or_close(message) {
                return message.map(Some);
            }
        }
    }

    /// Takes what has arrived, and tells of all that is there to hand out as one arrival.
    pub(crate) fn take_arrived(&mut self) -> Arrival {
        // Read before taking, so that the last messages are taken before the connection is found over.
        let is_over = self.arrivals_are_over.load(Ordering::Acquire);
        let mut taken_messages = lock(&self.connection.messages_taken_for_dispatch);
        taken_messages.extend(self.connection.transport.take_incoming().0);
        Arrival {
            message_count: taken_messages.len(),
            is_over,
        }
    }

    pub(crate) fn is_closed(&self) -> bool {
        self.is_closed
    }

    /// Whether `dispatch()` has a message to hand out without taking more of what arrives.
    pub(crate) fn has_taken_messages(&mut self) -> bool {
        let mut taken_messages = lock(&self.connection.messages_taken_for_dispatch);
        if self.connection.was_closed.load(Ordering::Acquire) {
            taken_messages.clear();
        }
        !taken_messages.is_empty()
    }

    /// Whether anything is left that no arrival is certain to get dispatched.
    pub(crate) fn has_more_to_dispatch(&mut self) -> bool {
        self.has_taken_messages()
            || self.arrivals_are_over.load(Ordering::Acquire)
            || self.connection.transport.has_incoming_messages()
    }

    fn take_message(&mut self) -> Option<ReceivedMessage> {
        let mut taken_messages = lock(&self.connection.messages_taken_for_dispatch);
        if self.connection.was_closed.load(Ordering::Acquire) {
            taken_messages.clear();
            return None;
        }
        if taken_messages.is_empty() {
            taken_messages.extend(self.connection.transport.take_incoming().0);
        }
        taken_messages.pop_front()
    }

    // None for a message of the peer's endpoint, which is dropped.
    fn decode(&self, message: ReceivedMessage) -> Option<Result<Local::Message, DecodeError>> {
        let (bytes, attachments) = message.into_parts();
        let bytes: &[u8] = bytes.as_ref();
        if bytes.starts_with(&Peer::MAGIC.to_ne_bytes()) && Peer::MAGIC != Local::MAGIC {
            return None;
        }
        Some(Local::decode(bytes, attachments))
    }

    fn decode_or_close(&mut self, message: ReceivedMessage) -> Option<Result<Local::Message, ConnectionClosed>> {
        Some(self.decode(message)?.map_err(|error| {
            ak::warnln!("IPC: Closing a connection that sent a malformed message: {error:?}");
            self.connection
                .close_over_peer_misbehavior(format!("Message does not decode: {error:?}"));
            self.is_closed = true;
            ConnectionClosed
        }))
    }

    fn finish(&mut self, handler: &mut Local::Handler) {
        if self.is_closed {
            return;
        }
        self.is_closed = true;
        lock(&self.connection.messages_taken_for_dispatch).clear();
        Local::peer_disconnected(handler);
    }
}
