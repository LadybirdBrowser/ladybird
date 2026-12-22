/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// The ScreenCaptureServer of the unit tests, which have no C++ side: the other end of each connection that the client
// of the test's thread makes, which the test speaks through.

use crate::client::Client;
use crate::ipc_types::{screen_capture_client, screen_capture_server};
use libipc_rust::Attachment;
use libipc_rust::transport::Transport;
use libipc_rust::wire::{Decode, Decoder, EndpointMessage, decode_message_header};
use std::cell::RefCell;
use std::sync::Arc;

#[derive(Default)]
struct ScriptedPeer {
    // The error that the transport factory fails with, if it does.
    factory_error: Option<String>,
    connections_made: usize,
    // The server's end of the latest connection.
    server: Option<Arc<Transport>>,
}

thread_local! {
    static PEER: RefCell<ScriptedPeer> = RefCell::new(ScriptedPeer::default());
}

pub(crate) fn request_transport() -> Result<Transport, String> {
    PEER.with_borrow_mut(|peer| {
        if let Some(error) = &peer.factory_error {
            return Err(error.clone());
        }
        let (server, handle) = Transport::create_paired().unwrap();
        peer.server = Some(Arc::new(server));
        peer.connections_made += 1;
        Ok(Transport::from_handle(handle).unwrap())
    })
}

// Hub has no server to connect, or hands out none for the one there is.
pub(crate) fn fail_to_connect_with(error: &str) {
    PEER.with_borrow_mut(|peer| peer.factory_error = Some(error.to_string()));
}

pub(crate) fn connect_again() {
    PEER.with_borrow_mut(|peer| peer.factory_error = None);
}

pub(crate) fn connections_made() -> usize {
    PEER.with_borrow(|peer| peer.connections_made)
}

fn server() -> Arc<Transport> {
    PEER.with_borrow(|peer| peer.server.clone()).unwrap()
}

pub(crate) fn send_from_server<M: EndpointMessage<Endpoint = screen_capture_client::Endpoint>>(message: M) {
    let (bytes, attachments) = message.encode_message().unwrap();
    server().post_message(bytes, attachments).unwrap();
}

pub(crate) fn answer_open(request_id: u64, result: crate::ipc_types::ScreenCapture_OpenResult) {
    let (mut bytes, attachments) = screen_capture_server::messages::OpenStreamResponse { result }
        .encode_message()
        .unwrap();
    libipc_rust::wire::set_request_id(&mut bytes, request_id);
    server().post_message(bytes, attachments).unwrap();
}

// The server goes away, which the client hears of from its event loop.
pub(crate) fn disconnect_server() {
    let server = PEER.with_borrow_mut(|peer| peer.server.take()).unwrap();
    server.close();
}

fn decode_with_attachments<M: EndpointMessage + Decode>(bytes: &[u8], attachments: Vec<Attachment>) -> M {
    let mut decoder = Decoder::new(bytes, attachments);
    let (magic, id) = decode_message_header(&mut decoder).unwrap();
    assert_eq!(magic, M::ENDPOINT_MAGIC);
    assert_eq!(id, M::MESSAGE_ID);
    decoder.decode().unwrap()
}

// What the client of this thread sent so far that the test has not taken yet, in order, with each message's ID.
fn take_all_posted() -> Vec<(i32, Vec<u8>, Vec<Attachment>)> {
    if let Some(client) = Client::current_client_of_this_thread() {
        client.flush_for_testing();
    }
    let server = server();
    server.wait_until_incoming_is_current();
    server
        .take_incoming()
        .0
        .into_iter()
        .map(|message| {
            let (bytes, attachments) = message.into_parts();
            let payload: &[u8] = bytes.as_ref();
            let id = decode_message_header(&mut Decoder::new(payload, [])).unwrap().1;
            (id, payload.to_vec(), attachments)
        })
        .collect()
}

// Takes what the client sent so far, keeping the messages of the given type.
pub(crate) fn take_posted<M: EndpointMessage<Endpoint = screen_capture_server::Endpoint> + Decode>() -> Vec<M> {
    take_all_posted()
        .into_iter()
        .filter(|(id, _, _)| *id == M::MESSAGE_ID)
        .map(|(_, bytes, attachments)| decode_with_attachments(&bytes, attachments))
        .collect()
}

pub(crate) fn take_posted_message_ids() -> Vec<i32> {
    take_all_posted().into_iter().map(|(id, _, _)| id).collect()
}
