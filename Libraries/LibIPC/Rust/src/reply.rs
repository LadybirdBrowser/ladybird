/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::marker::PhantomData;
use std::sync::Weak;

use libcore_rust::event_loop_handle::ThreadBound;

use crate::Attachment;
use crate::cpp_connection::ThreadSafeMessagePoster;
use crate::wire::{ABANDONED_REQUEST_MESSAGE_ID, Encoder, EndpointMessage, MessageHeader, set_request_id};

pub type CancellationCallback = Box<dyn FnOnce() + Send>;

/// What the reply to a request goes through.
pub trait ReplyPoster: Send + Sync {
    fn post_reply(&self, bytes: Vec<u8>, attachments: Vec<Attachment>);

    /// Keeps what runs if the peer cancels the request, or drops that once the request is answered.
    fn set_cancellation_callback(&self, request_id: u64, callback: Option<CancellationCallback>);
}

enum Poster {
    Rust(Weak<dyn ReplyPoster>),
    Cpp(ThreadSafeMessagePoster),
}

/// Where the reply to a request goes: the connection it came from and the ID it came with.
pub struct ReplyTo {
    poster: Option<Poster>,
    request_id: u64,
}

impl ReplyTo {
    pub fn new(poster: Weak<dyn ReplyPoster>, request_id: u64) -> Self {
        Self {
            poster: Some(Poster::Rust(poster)),
            request_id,
        }
    }

    pub(crate) fn cpp(poster: ThreadSafeMessagePoster, request_id: u64) -> Self {
        Self {
            poster: Some(Poster::Cpp(poster)),
            request_id,
        }
    }

    /// For a message that gets no reply, or whose sender is not told of it.
    pub fn nobody() -> Self {
        Self {
            poster: None,
            request_id: 0,
        }
    }

    /// Declines a request before handing it to a typed handler.
    pub fn abandon(self, endpoint_magic: u32) {
        if self.poster.is_none() {
            return;
        }
        let mut encoder = Encoder::new();
        let header = MessageHeader {
            message_id: ABANDONED_REQUEST_MESSAGE_ID,
            endpoint_magic,
            request_id: self.request_id,
        };
        if encoder.encode(&header).is_ok() {
            let (bytes, attachments) = encoder.finish();
            self.post(bytes, attachments);
        }
    }

    fn post(self, mut bytes: Vec<u8>, attachments: Vec<Attachment>) {
        set_request_id(&mut bytes, self.request_id);
        match self.poster {
            Some(Poster::Rust(poster)) => {
                if let Some(poster) = poster.upgrade() {
                    poster.post_reply(bytes, attachments);
                    poster.set_cancellation_callback(self.request_id, None);
                }
            }
            Some(Poster::Cpp(poster)) => {
                if let Err(error) = crate::validate_message_size(bytes.len(), attachments.len()) {
                    ak::warnln!("IPC: Letting go of a request, as the response cannot be sent: {error}");
                    let endpoint_magic = MessageHeader::read(&bytes).map_or(0, |header| header.endpoint_magic);
                    return Self {
                        poster: Some(Poster::Cpp(poster)),
                        request_id: self.request_id,
                    }
                    .abandon(endpoint_magic);
                }
                poster.try_post_encoded(&bytes, attachments);
                poster.forget_cancellation_callback(self.request_id);
            }
            None => {}
        }
    }
}

/// The answer that a handler owes the sender of a request. A handler may keep it and answer later, from any thread. If
/// it is dropped, the sender learns that no answer comes. It does not keep the connection open.
pub struct Reply<Response: EndpointMessage> {
    to: Option<ReplyTo>,
    response: PhantomData<fn(Response)>,
}

impl<Response: EndpointMessage> Reply<Response> {
    pub fn new(to: ReplyTo) -> Self {
        Self {
            to: Some(to),
            response: PhantomData,
        }
    }

    /// Runs the callback if the sender stops waiting before the request is answered, or the connection ends. A handler
    /// sets it before it returns to the dispatcher, as a request that is cancelled without one goes on. The dispatcher
    /// calls it once, between messages, or after `peer_disconnected()`. It is dropped once the request is answered.
    pub fn on_cancelled(&self, callback: impl FnOnce() + Send + 'static) {
        let Some(to) = &self.to else {
            return;
        };
        match &to.poster {
            Some(Poster::Rust(poster)) => {
                if let Some(poster) = poster.upgrade() {
                    poster.set_cancellation_callback(to.request_id, Some(Box::new(callback)));
                }
            }
            Some(Poster::Cpp(poster)) => poster.set_cancellation_callback(to.request_id, Box::new(callback)),
            None => {}
        }
    }

    /// As `on_cancelled()`, when the request is answered on the thread of the dispatcher, which is the calling one.
    pub fn on_cancelled_local(&self, callback: impl FnOnce() + 'static) {
        let callback = ThreadBound::new(callback);
        self.on_cancelled(move || callback.into_inner()());
    }

    pub fn send(mut self, response: Response) {
        match response.encode_message() {
            Ok((bytes, attachments)) => {
                if let Some(to) = self.to.take() {
                    to.post(bytes, attachments);
                }
            }
            Err(error) => ak::warnln!("IPC: A response does not encode: {error:?}"),
        }
    }
}

impl<Response: EndpointMessage> Drop for Reply<Response> {
    fn drop(&mut self) {
        let Some(to) = self.to.take() else {
            return;
        };
        to.abandon(Response::ENDPOINT_MAGIC);
    }
}
