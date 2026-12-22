/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// The media server of the unit tests, which have no C++ side: the other end of each connection that the client of the
// test's thread makes, which the test speaks through.

use super::CancellableWaitStart;
use crate::client::Client;
use crate::ipc_types::{media_client, media_server};
use core::ffi::c_void;
use libipc_rust::Attachment;
use libipc_rust::transport::Transport;
use libipc_rust::wire::{
    Decode, Decoder, EndpointMessage, MessageHeader, SyncMessage, decode_message_header, set_request_id,
};
use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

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
    static CANCELLER: RefCell<Option<Arc<ScriptedCanceller>>> = const { RefCell::new(None) };
}

struct RegisteredWait {
    context: *mut c_void,
    cancel: unsafe extern "C" fn(context: *mut c_void),
}

// SAFETY: The context is only handed to cancel(), which any thread may call while the wait is registered.
unsafe impl Send for RegisteredWait {}

// Cancels the synchronous requests of the thread it is installed on, by the protocol of IPC::SyncRequestCanceller.
#[derive(Default)]
pub(crate) struct ScriptedCanceller {
    is_cancelled: AtomicBool,
    wait: Mutex<Option<RegisteredWait>>,
}

impl ScriptedCanceller {
    pub(crate) fn install_on_this_thread() -> Arc<Self> {
        let canceller = Arc::new(Self::default());
        CANCELLER.with_borrow_mut(|current| *current = Some(Arc::clone(&canceller)));
        canceller
    }

    pub(crate) fn has_registered_wait(&self) -> bool {
        self.wait.lock().unwrap().is_some()
    }

    pub(crate) fn cancel(&self) {
        self.is_cancelled.store(true, Ordering::Release);
        if let Some(wait) = &*self.wait.lock().unwrap() {
            // SAFETY: The wait is registered until its thread takes this lock to end it.
            unsafe { (wait.cancel)(wait.context) };
        }
    }
}

pub(super) fn begin_cancellable_wait(
    context: *mut c_void,
    cancel: unsafe extern "C" fn(context: *mut c_void),
) -> CancellableWaitStart {
    let Some(canceller) = CANCELLER.with_borrow(Clone::clone) else {
        return CancellableWaitStart::NoCancellerInstalled;
    };
    let replaced_wait = canceller
        .wait
        .lock()
        .unwrap()
        .replace(RegisteredWait { context, cancel });
    assert!(replaced_wait.is_none());
    if canceller.is_cancelled.load(Ordering::Acquire) {
        end_cancellable_wait();
        return CancellableWaitStart::AlreadyCancelled;
    }
    CancellableWaitStart::MayWait
}

pub(super) fn end_cancellable_wait() {
    let canceller = CANCELLER.with_borrow(Clone::clone).unwrap();
    let ended_wait = canceller.wait.lock().unwrap().take();
    assert!(ended_wait.is_some());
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

pub(crate) fn fail_to_connect_with(error: &str) {
    PEER.with_borrow_mut(|peer| peer.factory_error = Some(error.to_string()));
}

pub(crate) fn connections_made() -> usize {
    PEER.with_borrow(|peer| peer.connections_made)
}

fn server() -> Arc<Transport> {
    PEER.with_borrow(|peer| peer.server.clone()).unwrap()
}

pub(crate) fn send_from_server<M: EndpointMessage<Endpoint = media_client::Endpoint>>(message: M) {
    let (bytes, attachments) = message.encode_message().unwrap();
    server().post_message(bytes, attachments).unwrap();
}

// What the server answers a synchronous request with, whenever it gets to it.
pub(crate) fn send_response_from_server<M: EndpointMessage>(request_id: u64, response: M) {
    let (mut bytes, attachments) = response.encode_message().unwrap();
    set_request_id(&mut bytes, request_id);
    server().post_message(bytes, attachments).unwrap();
}

pub(crate) fn send_bytes_from_server(bytes: Vec<u8>) {
    server().post_message(bytes, Vec::new()).unwrap();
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
pub(crate) fn take_request_ids<M: EndpointMessage<Endpoint = media_server::Endpoint>>() -> Vec<u64> {
    take_all_posted()
        .into_iter()
        .filter(|(id, _, _)| *id == M::MESSAGE_ID)
        .map(|(_, bytes, _)| MessageHeader::read(&bytes).unwrap().request_id)
        .collect()
}

pub(crate) fn take_posted<M: EndpointMessage<Endpoint = media_server::Endpoint> + Decode>() -> Vec<M> {
    take_all_posted()
        .into_iter()
        .filter(|(id, _, _)| *id == M::MESSAGE_ID)
        .map(|(_, bytes, attachments)| decode_with_attachments(&bytes, attachments))
        .collect()
}

pub(crate) fn take_posted_message_ids() -> Vec<i32> {
    take_all_posted().into_iter().map(|(id, _, _)| id).collect()
}

struct CloseWhenPanicking(Arc<Transport>);

impl Drop for CloseWhenPanicking {
    fn drop(&mut self) {
        if std::thread::panicking() {
            self.0.close();
        }
    }
}

// Answers the next request of the type that the client sends, from a separate thread, while the client waits for the
// answer on this one.
pub(crate) fn answer_next_request<M: SyncMessage<Endpoint = media_server::Endpoint> + Decode + Send + 'static>(
    response: M::Response,
) -> JoinHandle<M> {
    let server = server();
    let (mut bytes, attachments) = response.encode_message().unwrap();
    std::thread::spawn(move || {
        // The client waits for an answer for as long as it takes, so a failure here hangs up on it.
        let _hang_up_on_failure = CloseWhenPanicking(Arc::clone(&server));
        let (bytes_of_request, attachments_of_request) = server.receive().unwrap().into_parts();
        let header = MessageHeader::read(bytes_of_request.as_ref()).unwrap();
        set_request_id(&mut bytes, header.request_id);
        let request = decode_with_attachments::<M>(bytes_of_request.as_ref(), attachments_of_request);
        server.post_message(bytes, attachments).unwrap();
        request
    })
}

pub(crate) fn close_connection_unnoticed() {
    Client::current_client_of_this_thread()
        .unwrap()
        .close_connection_unnoticed_for_testing();
}

// The server goes away once the next message from the client arrives, as the client waits for an answer to it.
pub(crate) fn disconnect_server_after_next_message() -> JoinHandle<()> {
    let server = PEER.with_borrow_mut(|peer| peer.server.take()).unwrap();
    std::thread::spawn(move || {
        server.receive().unwrap();
        server.close();
    })
}
