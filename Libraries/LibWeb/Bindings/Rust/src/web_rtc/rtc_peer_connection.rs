/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of RTCPeerConnection that are implemented in Rust, https://w3c.github.io/webrtc-pc/#interface-definition
//!
//! C++ keeps the state of a connection, which the WebRTC process updates, so the members read and update it through
//! web_rtc_peer_connection_steps().

use core::ffi::c_void;

use libjs_rust::api::wrappable_of;

use crate::bindings::conversions::CppInterface;
use crate::bindings::interface::{Interface, Ref, cell_from_abi};
use crate::bindings::{CallContext, WebIdlResult};
use crate::web_rtc::rtc_sctp_transport::RTCSctpTransport;
use crate::web_rtc::rtc_session_description::RTCSessionDescription;

// https://w3c.github.io/webrtc-pc/#dom-rtcsignalingstate
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum RTCSignalingState {
    Stable,
    HaveLocalOffer,
    HaveRemoteOffer,
    HaveLocalPranswer,
    HaveRemotePranswer,
    Closed,
}

// https://w3c.github.io/webrtc-pc/#dom-rtcicegatheringstate
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum RTCIceGatheringState {
    New,
    Gathering,
    Complete,
}

// https://w3c.github.io/webrtc-pc/#dom-rtcpeerconnectionstate
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum RTCPeerConnectionState {
    Closed,
    Failed,
    Disconnected,
    New,
    Connecting,
    Connected,
}

// https://w3c.github.io/webrtc-pc/#dom-rtciceconnectionstate
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum RTCIceConnectionState {
    Closed,
    Failed,
    Disconnected,
    New,
    Checking,
    Completed,
    Connected,
}

/// The steps that web_rtc_peer_connection_steps() runs.
#[derive(Clone, Copy)]
#[repr(u8)]
enum ConnectionSteps {
    LocalDescription = 0,
    CurrentLocalDescription = 1,
    PendingLocalDescription = 2,
    RemoteDescription = 3,
    CurrentRemoteDescription = 4,
    PendingRemoteDescription = 5,
    SignalingState = 6,
    IceGatheringState = 7,
    IceConnectionState = 8,
    ConnectionState = 9,
    Sctp = 10,
    RestartIce = 11,
    Close = 12,
}

unsafe extern "C" {
    fn web_rtc_peer_connection_steps(connection: *mut c_void, steps: ConnectionSteps) -> usize;
}

/// Runs the steps on the connection that the wrapper `this` wraps.
#[inline(always)]
fn steps(this: &CppInterface, steps: ConnectionSteps) -> usize {
    let connection = wrappable_of(&this.wrapper()).expect("a wrapper of an RTCPeerConnection wraps one");
    // SAFETY: The wrapper keeps the connection alive.
    unsafe { web_rtc_peer_connection_steps(connection.as_ptr(), steps) }
}

/// The object whose cell the steps return, or null.
fn object<T: Interface>(this: &CppInterface, which: ConnectionSteps) -> Option<Ref<T>> {
    let cell = steps(this, which);
    // SAFETY: C++ returns the live cell of an object of the interface, which the connection keeps alive, or null.
    (cell != 0).then(|| unsafe { cell_from_abi::<T>(cell as *mut c_void) })
}

/// https://w3c.github.io/webrtc-pc/#dom-peerconnection-localdescription
pub(crate) fn local_description(
    this: &CppInterface,
    _: &mut CallContext,
) -> WebIdlResult<Option<Ref<RTCSessionDescription>>> {
    Ok(object(this, ConnectionSteps::LocalDescription))
}

/// https://w3c.github.io/webrtc-pc/#dom-peerconnection-currentlocaldesc
pub(crate) fn current_local_description(
    this: &CppInterface,
    _: &mut CallContext,
) -> WebIdlResult<Option<Ref<RTCSessionDescription>>> {
    Ok(object(this, ConnectionSteps::CurrentLocalDescription))
}

/// https://w3c.github.io/webrtc-pc/#dom-peerconnection-pendinglocaldesc
pub(crate) fn pending_local_description(
    this: &CppInterface,
    _: &mut CallContext,
) -> WebIdlResult<Option<Ref<RTCSessionDescription>>> {
    Ok(object(this, ConnectionSteps::PendingLocalDescription))
}

/// https://w3c.github.io/webrtc-pc/#dom-peerconnection-remotedescription
pub(crate) fn remote_description(
    this: &CppInterface,
    _: &mut CallContext,
) -> WebIdlResult<Option<Ref<RTCSessionDescription>>> {
    Ok(object(this, ConnectionSteps::RemoteDescription))
}

/// https://w3c.github.io/webrtc-pc/#dom-peerconnection-currentremotedesc
pub(crate) fn current_remote_description(
    this: &CppInterface,
    _: &mut CallContext,
) -> WebIdlResult<Option<Ref<RTCSessionDescription>>> {
    Ok(object(this, ConnectionSteps::CurrentRemoteDescription))
}

/// https://w3c.github.io/webrtc-pc/#dom-peerconnection-pendingremotedesc
pub(crate) fn pending_remote_description(
    this: &CppInterface,
    _: &mut CallContext,
) -> WebIdlResult<Option<Ref<RTCSessionDescription>>> {
    Ok(object(this, ConnectionSteps::PendingRemoteDescription))
}

/// https://w3c.github.io/webrtc-pc/#dom-peerconnection-signaling-state
pub(crate) fn signaling_state(this: &CppInterface, _: &mut CallContext) -> WebIdlResult<RTCSignalingState> {
    Ok(match steps(this, ConnectionSteps::SignalingState) {
        0 => RTCSignalingState::Stable,
        1 => RTCSignalingState::HaveLocalOffer,
        2 => RTCSignalingState::HaveRemoteOffer,
        3 => RTCSignalingState::HaveLocalPranswer,
        4 => RTCSignalingState::HaveRemotePranswer,
        5 => RTCSignalingState::Closed,
        state => unreachable!("{state} is not a signaling state"),
    })
}

/// https://w3c.github.io/webrtc-pc/#dom-peerconnection-icegatheringstate
pub(crate) fn ice_gathering_state(this: &CppInterface, _: &mut CallContext) -> WebIdlResult<RTCIceGatheringState> {
    Ok(match steps(this, ConnectionSteps::IceGatheringState) {
        0 => RTCIceGatheringState::New,
        1 => RTCIceGatheringState::Gathering,
        2 => RTCIceGatheringState::Complete,
        state => unreachable!("{state} is not an ICE gathering state"),
    })
}

/// https://w3c.github.io/webrtc-pc/#dom-peerconnection-ice-connection-state
pub(crate) fn ice_connection_state(this: &CppInterface, _: &mut CallContext) -> WebIdlResult<RTCIceConnectionState> {
    Ok(match steps(this, ConnectionSteps::IceConnectionState) {
        0 => RTCIceConnectionState::Closed,
        1 => RTCIceConnectionState::Failed,
        2 => RTCIceConnectionState::Disconnected,
        3 => RTCIceConnectionState::New,
        4 => RTCIceConnectionState::Checking,
        5 => RTCIceConnectionState::Completed,
        6 => RTCIceConnectionState::Connected,
        state => unreachable!("{state} is not an ICE connection state"),
    })
}

/// https://w3c.github.io/webrtc-pc/#dom-peerconnection-connection-state
pub(crate) fn connection_state(this: &CppInterface, _: &mut CallContext) -> WebIdlResult<RTCPeerConnectionState> {
    Ok(match steps(this, ConnectionSteps::ConnectionState) {
        0 => RTCPeerConnectionState::Closed,
        1 => RTCPeerConnectionState::Failed,
        2 => RTCPeerConnectionState::Disconnected,
        3 => RTCPeerConnectionState::New,
        4 => RTCPeerConnectionState::Connecting,
        5 => RTCPeerConnectionState::Connected,
        state => unreachable!("{state} is not a connection state"),
    })
}

/// https://w3c.github.io/webrtc-pc/#dom-rtcpeerconnection-sctp
pub(crate) fn sctp(this: &CppInterface, _: &mut CallContext) -> WebIdlResult<Option<Ref<RTCSctpTransport>>> {
    Ok(object(this, ConnectionSteps::Sctp))
}

/// https://w3c.github.io/webrtc-pc/#dom-peerconnection-restartice
pub(crate) fn restart_ice(this: &CppInterface, _: &mut CallContext) -> WebIdlResult<()> {
    steps(this, ConnectionSteps::RestartIce);
    Ok(())
}

/// https://w3c.github.io/webrtc-pc/#dom-peerconnection-close
pub(crate) fn close(this: &CppInterface, _: &mut CallContext) -> WebIdlResult<()> {
    steps(this, ConnectionSteps::Close);
    Ok(())
}
