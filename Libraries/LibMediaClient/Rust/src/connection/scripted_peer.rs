/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// The connection of the unit tests, which have no C++ side: a media server scripted by the test, on the test's thread.

use ak::time::Duration;
use core::ffi::c_void;
use libipc_rust::Attachment;
use libipc_rust::wire::{Decode, Decoder, EndpointMessage, SyncMessage, decode_message_header};
use std::cell::RefCell;
use std::collections::VecDeque;

#[derive(Default)]
pub(crate) struct ScriptedPeer {
    // The error that the transport factory fails with, if it does.
    pub(crate) factory_error: Option<String>,
    pub(crate) is_open: bool,
    pub(crate) connections_made: usize,
    // What the client sent, in order, with each message's ID.
    pub(crate) posted: Vec<(i32, Vec<u8>, Vec<Attachment>)>,
    // What the server sent that the client has not handled yet, in order.
    pub(crate) unprocessed_messages: VecDeque<Vec<u8>>,
    pub(crate) sync_responses: VecDeque<Vec<u8>>,
}

thread_local! {
    static PEER: RefCell<ScriptedPeer> = RefCell::new(ScriptedPeer::default());
}

pub(crate) fn with_peer<R>(function: impl FnOnce(&mut ScriptedPeer) -> R) -> R {
    PEER.with(|peer| function(&mut peer.borrow_mut()))
}

pub(crate) fn encode<M: EndpointMessage>(message: M) -> Vec<u8> {
    message.encode_message().unwrap().0
}

pub(crate) fn decode<M: EndpointMessage + Decode>(bytes: &[u8]) -> M {
    decode_with_attachments(bytes, Vec::new())
}

fn decode_with_attachments<M: EndpointMessage + Decode>(bytes: &[u8], attachments: Vec<Attachment>) -> M {
    let mut decoder = Decoder::new(bytes, attachments);
    let (magic, id) = decode_message_header(&mut decoder).unwrap();
    assert_eq!(magic, M::ENDPOINT_MAGIC);
    assert_eq!(id, M::MESSAGE_ID);
    decoder.decode().unwrap()
}

// Takes what the client sent so far, keeping the messages of the given type.
pub(crate) fn take_posted<M: EndpointMessage + Decode>() -> Vec<M> {
    let posted = with_peer(|peer| std::mem::take(&mut peer.posted));
    posted
        .into_iter()
        .filter(|(id, _, _)| *id == M::MESSAGE_ID)
        .map(|(_, bytes, attachments)| decode_with_attachments(&bytes, attachments))
        .collect()
}

pub(crate) fn take_posted_message_ids() -> Vec<i32> {
    with_peer(|peer| std::mem::take(&mut peer.posted))
        .into_iter()
        .map(|(id, _, _)| id)
        .collect()
}

pub(crate) struct ClientConnection;

impl ClientConnection {
    pub(crate) fn create() -> Result<Self, String> {
        with_peer(|peer| {
            if let Some(error) = &peer.factory_error {
                return Err(error.clone());
            }
            peer.is_open = true;
            peer.connections_made += 1;
            Ok(Self)
        })
    }

    pub(crate) fn attach(&self, _client: *const c_void) {}

    pub(crate) fn is_open(&self) -> bool {
        with_peer(|peer| peer.is_open)
    }

    pub(crate) fn shutdown(&self) {
        with_peer(|peer| peer.is_open = false);
    }

    pub(crate) fn post<M: EndpointMessage>(&self, message: M) {
        let (bytes, attachments) = message.encode_message().unwrap();
        with_peer(|peer| peer.posted.push((M::MESSAGE_ID, bytes, attachments)));
    }

    pub(crate) fn send_sync_but_allow_failure<M: SyncMessage>(&self, request: M) -> Option<M::Response> {
        self.post(request);
        let response = with_peer(|peer| peer.sync_responses.pop_front())?;
        Some(decode(&response))
    }

    pub(crate) fn wait_for_specific_endpoint_message<M: EndpointMessage + Decode>(
        &self,
        _timeout: Option<Duration>,
    ) -> Option<M> {
        let message = with_peer(|peer| {
            let index = peer.unprocessed_messages.iter().position(|bytes| {
                let mut decoder = Decoder::new(bytes, []);
                decode_message_header(&mut decoder).is_ok_and(|(_, id)| id == M::MESSAGE_ID)
            })?;
            peer.unprocessed_messages.remove(index)
        })?;
        Some(decode(&message))
    }
}
