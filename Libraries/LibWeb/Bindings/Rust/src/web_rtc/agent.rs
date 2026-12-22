/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the peer connections of an agent share: the WebRTC helper that runs them, the IDs that it knows them, their
//! senders and their data channels by, and the way of its messages to them.

use core::cell::{Cell, RefCell};
use core::mem::ManuallyDrop;
use std::collections::BTreeMap;
use std::sync::Arc;

use libipc_rust::wire::{Misbehavior, Utf8String};
use libjs_rust::api::{CellRoot, EmbedderCell, Trace, Vm};
use libwebrtcclient_rust::webrtc_client_client::{Handler, messages};

use super::helper_connection::{ConnectionToHelper, HelperConnection, HostLookupReply, resolve_host_for_helper};
use super::rtc_data_channel::{RTCDataChannel, RTCDataChannelTransportEvent};
use super::rtc_peer_connection::RTCPeerConnection;
use crate::bindings::cpp_cell::{LentCppCell, cpp_class};
use crate::bindings::environment_settings_object::CppEnvironmentSettingsObject;
use crate::bindings::interface::{Ref, Wrapped};

type RootsById<T> = RefCell<BTreeMap<u64, CellRoot<EmbedderCell<Wrapped<T>>>>>;

struct Agent {
    helper: RefCell<Option<Arc<HelperConnection>>>,

    /// The connections that are not closed, and the data channels whose transports are not.
    peer_connections: RootsById<RTCPeerConnection>,
    data_channels: RootsById<RTCDataChannel>,

    last_pc_id: Cell<u64>,
    last_request_id: Cell<u64>,
    last_sender_id: Cell<u64>,
    last_channel_id: Cell<u64>,
    last_ssrc: Cell<u32>,
}

thread_local! {
    // NB: The roots are not dropped when the thread exits, after its heap.
    static AGENT: ManuallyDrop<Agent> = const {
        ManuallyDrop::new(Agent {
            helper: RefCell::new(None),
            peer_connections: RefCell::new(BTreeMap::new()),
            data_channels: RefCell::new(BTreeMap::new()),
            last_pc_id: Cell::new(0),
            last_request_id: Cell::new(0),
            last_sender_id: Cell::new(0),
            last_channel_id: Cell::new(0),
            // Start above the small SSRC values webrtc-rs tends to allocate to avoid collisions.
            last_ssrc: Cell::new(0xa000_0000),
        })
    };
}

fn next_id(last_id: impl FnOnce(&Agent) -> &Cell<u64>) -> u64 {
    AGENT.with(|agent| {
        let last_id = last_id(agent);
        last_id.set(last_id.get() + 1);
        last_id.get()
    })
}

pub(super) fn next_pc_id() -> u64 {
    next_id(|agent| &agent.last_pc_id)
}

pub(super) fn next_request_id() -> u64 {
    next_id(|agent| &agent.last_request_id)
}

pub(super) fn next_sender_id() -> u64 {
    next_id(|agent| &agent.last_sender_id)
}

pub(super) fn next_channel_id() -> u64 {
    next_id(|agent| &agent.last_channel_id)
}

pub(super) fn next_ssrc() -> u32 {
    AGENT.with(|agent| {
        agent.last_ssrc.set(agent.last_ssrc.get().wrapping_add(1));
        agent.last_ssrc.get()
    })
}

/// The helper, if one is running.
pub(super) fn existing_helper() -> Option<Arc<HelperConnection>> {
    AGENT.with(|agent| agent.helper.borrow().clone())
}

/// The helper, which this launches if none is running. Returns None if that fails.
pub(super) fn helper() -> Option<Arc<HelperConnection>> {
    if let Some(helper) = existing_helper() {
        return Some(helper);
    }
    let helper = HelperConnection::launch(|| Box::new(MessagesFromHelper));
    AGENT.with(|agent| agent.helper.replace(helper.clone()));
    helper
}

fn root_in<T: Trace + 'static>(roots: &RootsById<T>, id: u64, object: Ref<T>) {
    let replaced = roots.borrow_mut().insert(id, CellRoot::new(object));
    drop(replaced);
}

fn unroot_in<T: Trace + 'static>(roots: &RootsById<T>, id: u64) {
    let removed = roots.borrow_mut().remove(&id);
    drop(removed);
}

fn rooted_in<T: Trace + 'static>(roots: &RootsById<T>, id: u64) -> Option<Ref<T>> {
    roots.borrow().get(&id).map(CellRoot::cell)
}

/// Keeps the connection alive, and has it hear from the helper, until it is unregistered.
pub(super) fn register_peer_connection(pc_id: u64, connection: Ref<RTCPeerConnection>) {
    AGENT.with(|agent| root_in(&agent.peer_connections, pc_id, connection));
}

pub(super) fn unregister_peer_connection(pc_id: u64) {
    AGENT.with(|agent| unroot_in(&agent.peer_connections, pc_id));
}

/// Keeps the channel alive, and has it hear from the helper, until it is unregistered.
pub(super) fn register_data_channel(channel_id: u64, channel: Ref<RTCDataChannel>) {
    AGENT.with(|agent| root_in(&agent.data_channels, channel_id, channel));
}

pub(super) fn unregister_data_channel(channel_id: u64) {
    AGENT.with(|agent| unroot_in(&agent.data_channels, channel_id));
}

/// The connection with the ID, unless it is closed.
pub(super) fn peer_connection(pc_id: u64) -> Option<Ref<RTCPeerConnection>> {
    AGENT.with(|agent| rooted_in(&agent.peer_connections, pc_id))
}

fn data_channel(channel_id: u64) -> Option<Ref<RTCDataChannel>> {
    AGENT.with(|agent| rooted_in(&agent.data_channels, channel_id))
}

/// Runs the steps on every connection that is registered now. They may register and unregister connections.
fn for_each_peer_connection(steps: impl Fn(Ref<RTCPeerConnection>)) {
    let pc_ids: Vec<u64> = AGENT.with(|agent| agent.peer_connections.borrow().keys().copied().collect());
    for pc_id in pc_ids {
        if let Some(connection) = peer_connection(pc_id) {
            steps(connection);
        }
    }
}

/// Closes the connections whose relevant settings object this is, whose document is unloading.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_rtc_close_peer_connections(
    settings_object: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
) {
    let vm = settings_object.vm();
    let settings_object = CppEnvironmentSettingsObject::from_lent(settings_object);
    for_each_peer_connection(|connection| {
        if connection.settings_object(vm).as_ptr() == settings_object.as_ptr() {
            connection.close_for_document_destruction(vm);
        }
    });
}

/// A reference to the connection to the helper, if one is running, which web_rust_rtc_helper_release() lets go of.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_rtc_acquire_existing_helper() -> *const ConnectionToHelper {
    existing_helper().map_or(core::ptr::null(), |helper| {
        helper.connection_with_one_reference_for_cpp()
    })
}

/// Hands the messages of the helper to the connections and data channels that they are about.
struct MessagesFromHelper;

type Handled = Result<(), Misbehavior>;

fn on_peer_connection(pc_id: u64, steps: impl FnOnce(&Vm, Ref<RTCPeerConnection>)) -> Handled {
    if let Some(connection) = peer_connection(pc_id) {
        steps(Vm::of_this_thread(), connection);
    }
    Ok(())
}

fn on_data_channel_transport_event(channel_id: u64, event: RTCDataChannelTransportEvent) -> Handled {
    if let Some(channel) = data_channel(channel_id) {
        channel.on_transport_event(event);
    }
    Ok(())
}

impl Handler for MessagesFromHelper {
    fn on_signaling_state(&mut self, message: messages::OnSignalingState) -> Handled {
        on_peer_connection(message.pc_id, |_, connection| {
            connection.on_signaling_state(message.state.as_bytes());
        })
    }

    fn on_connection_state(&mut self, message: messages::OnConnectionState) -> Handled {
        on_peer_connection(message.pc_id, |_, connection| {
            connection.on_connection_state(message.state.as_bytes());
        })
    }

    fn on_ice_gathering_state(&mut self, message: messages::OnIceGatheringState) -> Handled {
        on_peer_connection(message.pc_id, |_, connection| {
            connection.on_ice_gathering_state(message.state.as_bytes());
        })
    }

    fn on_ice_connection_state(&mut self, message: messages::OnIceConnectionState) -> Handled {
        on_peer_connection(message.pc_id, |_, connection| {
            connection.on_ice_connection_state(message.state.as_bytes());
        })
    }

    fn on_ice_candidate(&mut self, message: messages::OnIceCandidate) -> Handled {
        on_peer_connection(message.pc_id, |vm, connection| connection.on_ice_candidate(vm, message))
    }

    fn on_ice_candidate_error(&mut self, message: messages::OnIceCandidateError) -> Handled {
        on_peer_connection(message.pc_id, |_, connection| connection.on_ice_candidate_error())
    }

    fn on_negotiation_needed(&mut self, message: messages::OnNegotiationNeeded) -> Handled {
        on_peer_connection(message.pc_id, |_, connection| connection.on_negotiation_needed())
    }

    fn on_track(&mut self, message: messages::OnTrack) -> Handled {
        on_peer_connection(message.pc_id, |vm, connection| {
            RTCPeerConnection::on_remote_track_added(&connection, vm, &message);
        })
    }

    fn on_track_ended(&mut self, message: messages::OnTrackEnded) -> Handled {
        on_peer_connection(message.pc_id, |vm, connection| {
            RTCPeerConnection::on_remote_track_ended(&connection, vm, message.receiver_id);
        })
    }

    fn on_encoded_video_frame(&mut self, message: messages::OnEncodedVideoFrame) -> Handled {
        on_peer_connection(message.pc_id, |_, connection| {
            connection.media().on_encoded_video_frame_received(&message);
        })
    }

    fn on_audio_track_added(&mut self, message: messages::OnAudioTrackAdded) -> Handled {
        on_peer_connection(message.pc_id, |_, connection| {
            connection
                .media()
                .on_sender_track_ready(message.sender_id, message.ssrc);
        })
    }

    fn on_video_track_added(&mut self, message: messages::OnVideoTrackAdded) -> Handled {
        on_peer_connection(message.pc_id, |_, connection| {
            connection
                .media()
                .on_sender_track_ready(message.sender_id, message.ssrc);
        })
    }

    fn on_video_sender_codec(&mut self, message: messages::OnVideoSenderCodec) -> Handled {
        on_peer_connection(message.pc_id, |_, connection| {
            connection.media().on_video_sender_codec(&message);
        })
    }

    fn on_key_frame_requested(&mut self, message: messages::OnKeyFrameRequested) -> Handled {
        on_peer_connection(message.pc_id, |_, connection| {
            connection.media().on_key_frame_requested(message.sender_id);
        })
    }

    fn on_data_channel(&mut self, message: messages::OnDataChannel) -> Handled {
        on_peer_connection(message.pc_id, |vm, connection| {
            connection.on_remote_data_channel(vm, message);
        })
    }

    fn on_data_channel_open(&mut self, message: messages::OnDataChannelOpen) -> Handled {
        on_data_channel_transport_event(message.channel_id, RTCDataChannelTransportEvent::Open)
    }

    fn on_data_channel_message_text(&mut self, message: messages::OnDataChannelMessageText) -> Handled {
        if let Some(channel) = data_channel(message.channel_id) {
            channel.on_text_message(Vm::of_this_thread(), &message.data);
        }
        Ok(())
    }

    fn on_data_channel_message_binary(&mut self, message: messages::OnDataChannelMessageBinary) -> Handled {
        if let Some(channel) = data_channel(message.channel_id) {
            channel.on_binary_message(Vm::of_this_thread(), message.data);
        }
        Ok(())
    }

    fn on_data_channel_closing(&mut self, message: messages::OnDataChannelClosing) -> Handled {
        on_data_channel_transport_event(message.channel_id, RTCDataChannelTransportEvent::Closing)
    }

    fn on_data_channel_closed(&mut self, message: messages::OnDataChannelClosed) -> Handled {
        let handled = on_data_channel_transport_event(message.channel_id, RTCDataChannelTransportEvent::Closed);
        unregister_data_channel(message.channel_id);
        handled
    }

    fn on_data_channel_error(&mut self, message: messages::OnDataChannelError) -> Handled {
        on_data_channel_transport_event(message.channel_id, RTCDataChannelTransportEvent::Error)
    }

    fn on_data_channel_buffered_amount_low(&mut self, message: messages::OnDataChannelBufferedAmountLow) -> Handled {
        on_data_channel_transport_event(message.channel_id, RTCDataChannelTransportEvent::BufferedAmountLow)
    }

    fn resolve_host(&mut self, message: messages::ResolveHost, reply: HostLookupReply) -> Handled {
        resolve_host_for_helper(&message.host, reply);
        Ok(())
    }

    fn peer_disconnected(&mut self) {
        // NB: None is launched before this, so the helper that is gone is the agent's.
        AGENT.with(|agent| agent.helper.replace(None));
        let vm = Vm::of_this_thread();
        for_each_peer_connection(|connection| connection.on_helper_died(vm));
    }
}

/// The string that the helper sent, which can hold lone surrogates as C++ strings can.
pub(super) fn utf16_string_from_helper(string: &Utf8String) -> ak::Utf16String {
    crate::infra::json::utf16_string_of_utf8(ak::Span::new(string.as_bytes()))
}

/// The string as the helper takes it, with replacement characters in place of lone surrogates.
pub(super) fn utf8_string_for_helper(string: &ak::Utf16String) -> Utf8String {
    Utf8String::from(String::from_utf16_lossy(&string.to_utf16()))
}
