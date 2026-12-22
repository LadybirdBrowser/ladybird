/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The connection to the WebRTC helper, the process that runs the transports of the peer connections of this one.
//!
//! The media of a peer connection, which is in C++, posts to the helper through it too, see WebRTC/HelperConnection.cpp.

use core::ffi::c_void;
use std::sync::{Arc, Weak};

use libcore_rust::core_event_loop::CoreEventLoop;
use libipc_rust::transport::Transport;
use libipc_rust::transport_handle_ffi::{FfiTransportHandle, transport_handle_from_ffi, with_transport_handle_for_cpp};
use libipc_rust::wire::{EndpointMessage, Utf8String};
use libipc_rust::{AsyncMessage, ChannelEnd, Connection, DispatcherSlot, Reply, SyncMessage, TransportHandle};
use libwebrtcclient_rust::webrtc_client_client::messages::ResolveHostResponse;
use libwebrtcclient_rust::webrtc_client_client::{self, Handler};
use libwebrtcclient_rust::webrtc_client_server::{self, messages};

pub(super) type ConnectionToHelper = Connection<webrtc_client_client::Endpoint, webrtc_client_server::Endpoint>;
type HelperDispatcherSlot = DispatcherSlot<webrtc_client_client::Endpoint, webrtc_client_server::Endpoint>;
type HelperEnd = ChannelEnd<{ webrtc_client_server::ENDPOINT_MAGIC }>;

unsafe extern "C" {
    /// Has the Browser launch a helper that serves the client, or drop the client. Returns false if this process has no
    /// way to reach the Browser.
    fn web_rtc_launch_helper(client: FfiTransportHandle) -> bool;
    /// Starts the thread that receives audio from a helper, and hands the end of the connection to it that the helper
    /// sends through to receive() before returning. Nothing is handed over if the thread did not start.
    fn web_rtc_start_incoming_audio_thread(
        receiver: *mut c_void,
        receive: unsafe extern "C" fn(receiver: *mut c_void, handle: FfiTransportHandle),
    );
    /// Looks the host up with the resolver of the browser. Takes over the reply, a HostLookupReply, and hands it back to
    /// web_rust_rtc_answer_host_lookup() or web_rust_rtc_abandon_host_lookup().
    fn web_rtc_resolve_host_for_helper(reply: *mut c_void, host: ak::Span<'_, u8>);
}

/// What handles the messages of the helper on the thread that connected to it.
pub(super) type CreateHandler = fn() -> Box<dyn Handler>;

pub(super) type HostLookupReply = Reply<ResolveHostResponse>;

pub(super) struct HelperConnection {
    connection: Arc<ConnectionToHelper>,
    dispatcher: HelperDispatcherSlot,
    create_handler: CreateHandler,
}

impl HelperConnection {
    /// Has the Browser launch a helper, and connects this process to it without waiting for that. A launch that fails
    /// looks like a helper that died. The connection belongs to the event loop of the calling thread.
    pub(super) fn launch(create_handler: CreateHandler) -> Option<Arc<Self>> {
        let received_audio_writer = start_incoming_audio_thread()?;
        let (transport, helper_end) = match HelperEnd::with_transport_of_peer() {
            Ok(channel) => channel,
            Err(error) => {
                ak::dbgln!("WebRTC: Unable to connect to a WebRTC helper: {error}");
                return None;
            }
        };
        if !have_browser_launch_helper(helper_end) {
            return None;
        }

        let helper = Self::connect(transport, create_handler);
        helper.post(messages::SetReceivedAudioWriter {
            writer: received_audio_writer.into(),
        });
        Some(helper)
    }

    fn connect(transport: Transport, create_handler: CreateHandler) -> Arc<Self> {
        let event_loop = CoreEventLoop::current();
        Arc::new_cyclic(|weak_self: &Weak<Self>| {
            let (connection, dispatcher) = HelperDispatcherSlot::connect(transport, {
                let arrival_target = weak_self.clone();
                move || {
                    let arrival_target = arrival_target.clone();
                    event_loop.deferred_invoke(move || {
                        if let Some(helper) = arrival_target.upgrade() {
                            helper.dispatch();
                        }
                    });
                }
            });
            Self {
                connection,
                dispatcher,
                create_handler,
            }
        })
    }

    fn dispatch(&self) {
        let mut handler = (self.create_handler)();
        self.dispatcher.dispatch_arrived(&mut *handler);
    }

    /// Sends the message, or drops it if the helper is gone.
    pub(super) fn post<Message: EndpointMessage<Endpoint = webrtc_client_server::Endpoint>>(&self, message: Message) {
        let _ = self.connection.post(message);
    }

    /// Blocks until the helper has answered, or is gone, for which this returns None.
    pub(super) fn request<Request: SyncMessage<Endpoint = webrtc_client_server::Endpoint>>(
        &self,
        request: Request,
    ) -> Option<Request::Response> {
        self.connection.request(request).ok()
    }

    /// Calls `on_answer` on this thread once the helper has answered, or with None if no answer comes. That is before this
    /// returns if the helper is gone already.
    pub(super) fn call<Request: AsyncMessage<Endpoint = webrtc_client_server::Endpoint>>(
        &self,
        request: Request,
        on_answer: impl FnOnce(Option<<Request as AsyncMessage>::Response>) + 'static,
    ) {
        if let Err(unsent) = self.connection.call_local(request, |answer| on_answer(answer.ok())) {
            unsent.fail();
        }
    }

    pub(super) fn connection_with_one_reference_for_cpp(&self) -> *const ConnectionToHelper {
        Arc::into_raw(self.connection.clone())
    }
}

/// The helper has no resolver of its own, so that its lookups follow the browser's DNS settings like any other.
pub(super) fn resolve_host_for_helper(host: &Utf8String, reply: HostLookupReply) {
    let reply = Box::into_raw(Box::new(reply));
    // SAFETY: The callee takes over the reply, and the host is lent for the call.
    unsafe { web_rtc_resolve_host_for_helper(reply.cast(), ak::Span::new(host.as_bytes())) };
}

fn have_browser_launch_helper(client: HelperEnd) -> bool {
    let mut is_launching = false;
    with_transport_handle_for_cpp(client.into(), |client| {
        // SAFETY: The handle owns what it names, and C++ takes it over.
        is_launching = unsafe { web_rtc_launch_helper(client) };
    });
    is_launching
}

fn start_incoming_audio_thread() -> Option<TransportHandle> {
    unsafe extern "C" fn receive(receiver: *mut c_void, handle: FfiTransportHandle) {
        // SAFETY: The receiver is the one lent below, and C++ hands over the handle, whose bytes and attachments it
        //         lends for the call.
        unsafe { *receiver.cast::<Option<TransportHandle>>() = Some(transport_handle_from_ffi(handle)) };
    }
    let mut received_audio_writer = None;
    // SAFETY: The receiver outlives the call, which is the only time receive() writes it.
    unsafe { web_rtc_start_incoming_audio_thread((&raw mut received_audio_writer).cast(), receive) };
    received_audio_writer
}

/// # Safety
///
/// `connection` must be a reference that C++ was handed, and that it hands back.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_rtc_helper_release(connection: *const ConnectionToHelper) {
    // SAFETY: The caller hands back the reference.
    drop(unsafe { Arc::from_raw(connection) });
}

// NB: C++ may post from any thread.

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_rtc_helper_add_audio_track(connection: &ConnectionToHelper, pc_id: u64, sender_id: u64) {
    let _ = connection.post(messages::AddAudioTrack { pc_id, sender_id });
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_rtc_helper_add_video_track(
    connection: &ConnectionToHelper,
    pc_id: u64,
    sender_id: u64,
    sendable_codecs: ak::Span<'_, ak::Span<'_, u8>>,
) {
    let codecs = sendable_codecs.as_slice().iter().map(utf8_string_from_cpp).collect();
    let _ = connection.post(messages::AddVideoTrack {
        pc_id,
        sender_id,
        codecs,
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_rtc_helper_remove_track(connection: &ConnectionToHelper, pc_id: u64, sender_id: u64) {
    let _ = connection.post(messages::RemoveTrack { pc_id, sender_id });
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_rtc_helper_send_encoded_audio_frame(
    connection: &ConnectionToHelper,
    sender_id: u64,
    duration_micros: u32,
    payload: ak::Span<'_, u8>,
) {
    let _ = connection.post(messages::AudioTrackEncodedFrame {
        sender_id,
        duration_micros,
        payload: payload.as_slice().to_vec(),
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_rtc_helper_send_encoded_video_frame(
    connection: &ConnectionToHelper,
    sender_id: u64,
    duration_micros: u32,
    payload: ak::Span<'_, u8>,
) {
    let _ = connection.post(messages::VideoTrackEncodedFrame {
        sender_id,
        duration_micros,
        payload: payload.as_slice().to_vec(),
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_rtc_helper_request_key_frame(connection: &ConnectionToHelper, pc_id: u64, receiver_id: u64) {
    let _ = connection.post(messages::RequestKeyFrame { pc_id, receiver_id });
}

/// # Safety
///
/// `reply` must be one that web_rtc_resolve_host_for_helper() was handed, and that C++ gives up.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_rtc_answer_host_lookup(
    reply: *mut HostLookupReply,
    addresses: ak::Span<'_, ak::Span<'_, u8>>,
) {
    // SAFETY: The caller gives up the reply.
    let reply = unsafe { Box::from_raw(reply) };
    let addresses = addresses.as_slice().iter().map(utf8_string_from_cpp).collect();
    reply.send(ResolveHostResponse { addresses });
}

/// # Safety
///
/// As for web_rust_rtc_answer_host_lookup().
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_rtc_abandon_host_lookup(reply: *mut HostLookupReply) {
    // SAFETY: The caller gives up the reply.
    drop(unsafe { Box::from_raw(reply) });
}

fn utf8_string_from_cpp(bytes: &ak::Span<'_, u8>) -> Utf8String {
    Utf8String::from_bytes(bytes.as_slice().to_vec()).expect("C++ passes UTF-8")
}
