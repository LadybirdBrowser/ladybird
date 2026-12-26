/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::collections::{BTreeMap, VecDeque};
use std::marker::PhantomData;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};

use ak::time::MonotonicTime;
use libcore_rust::event_loop_handle::ThreadBound;

use crate::Attachment;
use crate::reply::{CancellationCallback, ReplyPoster, ReplyTo};
use crate::response_router::{ResponseCallback, ResponseKey, ResponseRouter, ResponseSlot, WaitError};
use crate::transport::{OutgoingPayload, ReceivedMessage, Transport, lock};
use crate::wire::{
    ABANDONED_REQUEST_MESSAGE_ID, AsyncMessage, CANCELLED_REQUEST_MESSAGE_ID, Decode, DecodeError, Decoder,
    DispatchError, EncodeError, Encoder, Endpoint, EndpointMessage, MessageHeader, Misbehavior, SyncMessage,
    decode_message_header, set_request_id,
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
    /// The peer let go of the request without answering it.
    Abandoned,
    TimedOut,
    /// The wait was cancelled before it took the response.
    Cancelled,
    /// The response did not decode, so the connection was closed.
    Decode(DecodeError),
}

/// Why an asynchronous request got no response.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CallError {
    /// The connection was over before the response arrived.
    Disconnected,
    /// The peer let go of the request without answering it.
    Abandoned,
}

/// Names an asynchronous request that was sent, for `Connection::cancel_call()`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct CallId(pub u64);

/// An asynchronous request that was not sent. Dropping this drops the callback without a call.
pub struct UnsentCall {
    error: PostError,
    on_response: Option<ResponseCallback>,
}

impl UnsentCall {
    fn new(error: PostError, on_response: Option<ResponseCallback>) -> Self {
        Self { error, on_response }
    }

    /// Calls the callback here, as if the connection was over before the response arrived.
    pub fn fail(self) {
        if let Some(on_response) = self.on_response {
            let _ = on_response(Err(CallError::Disconnected));
        }
    }
}

impl std::fmt::Debug for UnsentCall {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.error.fmt(formatter)
    }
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
    // What runs if the peer cancels one of its requests, by the number of the request.
    cancellation_callbacks: Mutex<BTreeMap<u64, CancellationCallback>>,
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
            cancellation_callbacks: Mutex::default(),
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

    /// Has `prepare` get each message on the IPC IO thread as it arrives, in order, before the dispatcher can. The thread
    /// that dispatches calls this before it has dispatched anything. `prepare` runs while the IO thread holds a lock, so it
    /// should only pass on what it gets, for which it may take the payload out of the message.
    pub fn prepare_messages(&self, prepare: impl Fn(&mut ReceivedMessage) + Send + 'static) {
        self.transport.set_message_preparer(Box::new(prepare));
    }

    /// How many messages are waiting to be sent, so a producer can slow down.
    pub fn pending_message_count(&self) -> usize {
        self.transport.pending_message_count()
    }

    /// How many requests the peer has yet to answer, so that a producer can wait for it. A response counts as given once
    /// the dispatcher takes it, and a cancelled request counts until the peer lets go of it.
    pub fn unanswered_request_count(&self) -> usize {
        self.response_router.unanswered_request_count()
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

    /// The peer may wait for the response for as long as the connection is open, so one that cannot be sent abandons the
    /// request.
    fn post_response(&self, bytes: Vec<u8>, attachments: Vec<Attachment>) {
        let header = MessageHeader::read(&bytes);
        if self.transport.post_message(bytes, attachments).is_ok() || !self.transport.is_open() {
            return;
        }
        let Some(header) = header else {
            return;
        };
        let mut encoder = Encoder::new();
        let abandonment = MessageHeader {
            message_id: ABANDONED_REQUEST_MESSAGE_ID,
            ..header
        };
        if encoder.encode(&abandonment).is_ok() {
            let (bytes, attachments) = encoder.finish();
            let _ = self.transport.post_message(bytes, attachments);
        }
    }

    /// Blocks the calling thread until the response arrives. Messages that arrive meanwhile wait for the dispatcher.
    pub fn request<Request: SyncMessage<Endpoint = Peer>>(
        &self,
        request: Request,
    ) -> Result<Request::Response, RequestError> {
        let outcome = self.send_request(request)?.wait();
        self.response_of(outcome)
    }

    /// Stops waiting at the deadline. The router discards a late response.
    pub fn request_until<Request: SyncMessage<Endpoint = Peer>>(
        &self,
        request: Request,
        deadline: MonotonicTime,
    ) -> Result<Request::Response, RequestError> {
        self.response_of(self.send_request(request)?.wait_until(Some(deadline)))
    }

    /// Sends a request that the peer answers when it can. The dispatcher calls `on_response` once, in order with the
    /// messages it hands out, or after `peer_disconnected()` if the connection is over first. It is dropped if the
    /// dispatcher is dropped before that. If the request cannot be sent, the caller gets the callback back.
    pub fn call<Request: AsyncMessage<Endpoint = Peer>>(
        &self,
        request: Request,
        on_response: impl FnOnce(Result<Request::Response, CallError>) + Send + 'static,
    ) -> Result<CallId, UnsentCall> {
        self.send_call::<Request>(request.encode_message().map_err(PostError::Encode), on_response)
    }

    /// As `call()`, for a request already encoded by a C++ proxy.
    pub fn call_encoded<Request: AsyncMessage<Endpoint = Peer>>(
        &self,
        bytes: Vec<u8>,
        attachments: Vec<Attachment>,
        on_response: impl FnOnce(Result<Request::Response, CallError>) + Send + 'static,
    ) -> Result<CallId, UnsentCall> {
        self.send_call::<Request>(Ok((bytes, attachments)), on_response)
    }

    fn send_call<Request: AsyncMessage<Endpoint = Peer>>(
        &self,
        encoded_request: Result<(Vec<u8>, Vec<Attachment>), PostError>,
        on_response: impl FnOnce(Result<Request::Response, CallError>) + Send + 'static,
    ) -> Result<CallId, UnsentCall> {
        let on_response: ResponseCallback = Box::new(move |response: Result<ReceivedMessage, CallError>| {
            let decoded = response.map(|response| {
                let (bytes, attachments) = response.into_parts();
                let mut decoder = Decoder::new(bytes.as_ref(), attachments);
                decode_message_header(&mut decoder).and_then(|_| decoder.decode())
            });
            match decoded {
                Ok(Ok(response)) => on_response(Ok(response)),
                Ok(Err(error)) => {
                    on_response(Err(CallError::Disconnected));
                    return Err(error);
                }
                Err(error) => on_response(Err(error)),
            }
            Ok(())
        });
        let (mut bytes, attachments) = match encoded_request {
            Ok(encoded) => encoded,
            Err(error) => return Err(UnsentCall::new(error, Some(on_response))),
        };
        let key = ResponseKey::of::<Request::Response>();
        let request_id = self
            .response_router
            .expect_call(key, on_response)
            .map_err(|on_response| {
                UnsentCall::new(
                    PostError::Transport(std::io::ErrorKind::NotConnected.into()),
                    Some(on_response),
                )
            })?;
        set_request_id(&mut bytes, request_id);
        match self.transport.post_message(bytes, attachments) {
            Ok(()) => Ok(CallId(request_id)),
            Err(error) => Err(UnsentCall::new(
                PostError::Transport(error),
                self.response_router.take_back_call(request_id),
            )),
        }
    }

    /// Drops the callback of an asynchronous request without calling it, and tells the peer that nothing waits for the
    /// response any longer. Does nothing if the callback was called already. Any thread may use it.
    pub fn cancel_call(&self, CallId(request_id): CallId) {
        let Some(on_response) = self.response_router.cancel_call(request_id) else {
            return;
        };
        let mut encoder = Encoder::new();
        let header = MessageHeader {
            endpoint_magic: Peer::MAGIC,
            message_id: CANCELLED_REQUEST_MESSAGE_ID,
            request_id,
        };
        if encoder.encode(&header).is_ok() {
            let (bytes, attachments) = encoder.finish();
            let _ = self.transport.post_message(bytes, attachments);
        }
        drop(on_response);
    }

    /// As `call()`, when the dispatcher runs on the calling thread.
    pub fn call_local<Request: AsyncMessage<Endpoint = Peer>>(
        &self,
        request: Request,
        on_response: impl FnOnce(Result<Request::Response, CallError>) + 'static,
    ) -> Result<CallId, UnsentCall> {
        let callback = ThreadBound::new(on_response);
        self.call(request, move |response| callback.into_inner()(response))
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

    /// Tells what waits for a response that none comes, and what handles a request that nothing waits for it.
    pub(crate) fn end_unanswered_requests(&self) {
        for on_response in self.response_router.take_all_calls() {
            let _ = on_response(Err(CallError::Disconnected));
        }
        loop {
            // NB: A callback can answer other requests, which drops the callbacks of those.
            let Some((_, on_cancelled)) = lock(&self.cancellation_callbacks).pop_first() else {
                break;
            };
            on_cancelled();
        }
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
        let (mut bytes, attachments) = request.encode_message().map_err(RequestError::Encode)?;
        let slot = self
            .response_router
            .expect_response(ResponseKey::of::<Request::Response>())
            .ok_or(RequestError::Disconnected)?;
        set_request_id(&mut bytes, slot.request_id());
        if let Err(error) = self.transport.post_message(bytes, attachments) {
            self.response_router.forget(slot.request_id());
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
            Err(WaitError::Abandoned) => Err(RequestError::Abandoned),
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
            let request_id = MessageHeader::read(message.bytes()).map_or(0, |header| header.request_id);
            let Some(message) = self.take_reply_or_cancellation(message) else {
                if self.connection.was_closed.load(Ordering::Acquire) {
                    self.finish(handler);
                }
                continue;
            };
            let outcome = Local::decode(message)
                .map_err(DispatchError::from)
                .and_then(|message| Local::handle(handler, message, self.reply_to(request_id)));
            match outcome {
                Ok(None) => {}
                Ok(Some((mut bytes, attachments))) => {
                    set_request_id(&mut bytes, request_id);
                    self.connection.post_response(bytes, attachments);
                }
                Err(DispatchError::EncodeResponse(error)) => {
                    ak::warnln!("IPC: A response does not encode: {error:?}");
                    self.reply_to(request_id).abandon(Local::MAGIC);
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
                        DispatchError::EncodeResponse(_) => unreachable!("handled above"),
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
        self.next_message_with_reply()
            .map(|message| message.map(|(message, _)| message))
    }

    /// As `next_message()`, with the return address for a handler that answers the message.
    pub fn next_message_with_reply(&mut self) -> Result<Option<(Local::Message, ReplyTo)>, ConnectionClosed> {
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
            if let Some(message) = self.take_reply_or_cancellation(message) {
                let request_id = MessageHeader::read(message.bytes()).map_or(0, |header| header.request_id);
                return Ok(Some((self.decode_or_close(message)?, self.reply_to(request_id))));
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

    /// The header of the first message that `dispatch()` hands out without taking more of what arrives.
    pub(crate) fn header_of_next_taken_message(&self) -> Option<MessageHeader> {
        MessageHeader::read(lock(&self.connection.messages_taken_for_dispatch).front()?.bytes())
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

    // Takes a response, or word that the peer cancelled a request, to its callback, and gives any other message back.
    // Closes the connection over a response to no request, or one that does not decode.
    fn take_reply_or_cancellation(&self, message: ReceivedMessage) -> Option<ReceivedMessage> {
        let Some(header) = MessageHeader::read(message.bytes()) else {
            return Some(message);
        };
        if header.endpoint_magic == Local::MAGIC && header.message_id == CANCELLED_REQUEST_MESSAGE_ID {
            let on_cancelled = lock(&self.connection.cancellation_callbacks).remove(&header.request_id);
            if let Some(on_cancelled) = on_cancelled {
                on_cancelled();
            }
            return None;
        }
        if header.endpoint_magic != Peer::MAGIC || Peer::MAGIC == Local::MAGIC {
            return Some(message);
        }
        if header.request_id == 0 {
            return None;
        }
        let Some(call) = self.connection.response_router.take_call(header) else {
            ak::warnln!("IPC: Closing a connection that sent a response to no request");
            self.connection
                .close_over_peer_misbehavior("Response to no request".to_string());
            return None;
        };
        let response = if header.message_id == ABANDONED_REQUEST_MESSAGE_ID {
            Err(CallError::Abandoned)
        } else {
            Ok(message)
        };
        if let Some(on_response) = call.on_response
            && let Err(error) = on_response(response)
        {
            ak::warnln!("IPC: Closing a connection that sent a malformed response: {error:?}");
            self.connection
                .close_over_peer_misbehavior(format!("Message does not decode: {error:?}"));
        }
        None
    }

    fn reply_to(&self, request_id: u64) -> ReplyTo {
        if request_id == 0 {
            return ReplyTo::nobody();
        }
        let poster: Weak<dyn ReplyPoster> = Arc::downgrade(&self.connection) as _;
        ReplyTo::new(poster, request_id)
    }

    fn decode_or_close(&mut self, message: ReceivedMessage) -> Result<Local::Message, ConnectionClosed> {
        Local::decode(message).map_err(|error| {
            ak::warnln!("IPC: Closing a connection that sent a malformed message: {error:?}");
            self.connection
                .close_over_peer_misbehavior(format!("Message does not decode: {error:?}"));
            self.is_closed = true;
            ConnectionClosed
        })
    }

    fn finish(&mut self, handler: &mut Local::Handler) {
        if self.is_closed {
            return;
        }
        self.is_closed = true;
        lock(&self.connection.messages_taken_for_dispatch).clear();
        Local::peer_disconnected(handler);
        self.connection.end_unanswered_requests();
    }
}

impl<Local: Endpoint, Peer: Endpoint> Drop for Dispatcher<Local, Peer> {
    fn drop(&mut self) {
        // A callback can hold what holds the connection, which would keep both.
        drop(self.connection.response_router.take_all_calls());
        let cancellation_callbacks = std::mem::take(&mut *lock(&self.connection.cancellation_callbacks));
        drop(cancellation_callbacks);
    }
}

impl<Local: Endpoint, Peer: Endpoint> ReplyPoster for Connection<Local, Peer> {
    fn post_reply(&self, bytes: Vec<u8>, attachments: Vec<Attachment>) {
        self.post_response(bytes, attachments);
    }

    fn set_cancellation_callback(&self, request_id: u64, callback: Option<CancellationCallback>) {
        let mut callbacks = lock(&self.cancellation_callbacks);
        let replaced = match callback {
            Some(callback) => callbacks.insert(request_id, callback),
            None => callbacks.remove(&request_id),
        };
        drop(callbacks);
        drop(replaced);
    }
}
