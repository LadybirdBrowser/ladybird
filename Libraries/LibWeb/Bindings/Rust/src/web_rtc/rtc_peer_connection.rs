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

use libjs_rust::api::{EmbedderCell, EmbedderClass, EmbedderValue, Gc, PropertyKey, Trace, Vm, wrappable_of};
use libweb_rust::dom::hooks::HookException;

use crate::bindings::WebIdlResult;
use crate::bindings::conversions::CppInterface;
use crate::bindings::cpp_cell::{CppCell, LentCppCell, cpp_class};
use crate::bindings::dom_node::hook_exception_in_realm;
use crate::bindings::environment_settings_object::CppEnvironmentSettingsObject;
use crate::bindings::interface::{Interface, Ref, cell_from_abi, cell_into_abi};
use crate::bindings::promise::promise_from_abi;
use crate::bindings::world::{self, BrandedCallContext, StoredPromise, ToWorldValue};
use crate::web_rtc::rtc_rtp_sender::RTCRtpSender;
use crate::web_rtc::rtc_rtp_transceiver::RTCRtpTransceiver;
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

/// A WebRTC::RTCPeerConnection, which this keeps alive.
#[derive(Trace)]
pub(crate) struct CppPeerConnection(CppCell);

impl CppPeerConnection {
    pub(super) fn from_lent(connection: &LentCppCell<cpp_class::RTCPeerConnection>) -> Self {
        Self(CppCell::from_lent(connection))
    }

    pub(super) fn as_ptr(&self) -> *mut c_void {
        self.0.as_ptr()
    }

    /// https://html.spec.whatwg.org/multipage/webappapis.html#relevant-settings-object
    pub(super) fn settings_object(&self) -> CppEnvironmentSettingsObject {
        // SAFETY: The connection is live, and C++ returns its live settings object.
        unsafe {
            CppEnvironmentSettingsObject::from_raw(web_rtc_peer_connection_relevant_settings_object(self.as_ptr()))
        }
    }

    // [[IsClosed]]
    pub(super) fn is_closed(&self) -> bool {
        // SAFETY: The connection is live.
        unsafe { web_rtc_peer_connection_is_closed(self.as_ptr()) }
    }

    /// The ID under which the WebRTC process knows the connection.
    pub(super) fn pc_id(&self) -> u64 {
        // SAFETY: The connection is live.
        unsafe { web_rtc_peer_connection_id(self.as_ptr()) }
    }

    pub(super) fn transceiver_of_sender(&self, sender: Ref<RTCRtpSender>) -> Option<Ref<RTCRtpTransceiver>> {
        // SAFETY: The connection and the sender are live.
        let transceiver =
            unsafe { web_rtc_peer_connection_transceiver_of_sender(self.as_ptr(), cell_into_abi(sender)) };
        // SAFETY: C++ returns a live transceiver, or null.
        (!transceiver.is_null()).then(|| unsafe { cell_from_abi::<RTCRtpTransceiver>(transceiver) })
    }

    pub(super) fn stop_sender(&self, sender: Ref<RTCRtpSender>) {
        // SAFETY: The connection and the sender are live.
        unsafe { web_rtc_peer_connection_stop_sender(self.as_ptr(), cell_into_abi(sender)) };
    }

    pub(super) fn update_negotiation_needed_flag(&self) {
        // SAFETY: The connection is live.
        unsafe { web_rtc_peer_connection_update_negotiation_needed_flag(self.as_ptr()) };
    }

    pub(super) fn on_sender_track_changed(&self, sender: Ref<RTCRtpSender>) {
        // SAFETY: The connection and the sender are live.
        unsafe { web_rtc_peer_connection_on_sender_track_changed(self.as_ptr(), cell_into_abi(sender)) };
    }

    pub(super) fn on_sender_transform_changed(&self, sender: Ref<RTCRtpSender>) {
        // SAFETY: The connection and the sender are live.
        unsafe { web_rtc_peer_connection_on_sender_transform_changed(self.as_ptr(), cell_into_abi(sender)) };
    }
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

    fn web_rtc_peer_connection_relevant_settings_object(connection: *mut c_void) -> *mut c_void;
    fn web_rtc_peer_connection_is_closed(connection: *mut c_void) -> bool;
    fn web_rtc_peer_connection_id(connection: *mut c_void) -> u64;
    /// The transceiver of the sender, or null.
    fn web_rtc_peer_connection_transceiver_of_sender(connection: *mut c_void, sender: *mut c_void) -> *mut c_void;
    fn web_rtc_peer_connection_stop_sender(connection: *mut c_void, sender: *mut c_void);
    fn web_rtc_peer_connection_update_negotiation_needed_flag(connection: *mut c_void);
    fn web_rtc_peer_connection_on_sender_track_changed(connection: *mut c_void, sender: *mut c_void);
    fn web_rtc_peer_connection_on_sender_transform_changed(connection: *mut c_void, sender: *mut c_void);

    /// Performs the steps that setLocalDescription() takes with the SDP of the description that it generated, which
    /// the call lends. Writes the promise that they return, or puts what they threw into the slot of the exception if
    /// this returns false.
    fn web_rtc_peer_connection_run_generated_sdp_steps(
        steps: *mut c_void,
        sdp: usize,
        result: *mut *mut c_void,
        exception: &mut HookException,
    ) -> bool;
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
    _: &BrandedCallContext<'_>,
) -> WebIdlResult<Option<Ref<RTCSessionDescription>>> {
    Ok(object(this, ConnectionSteps::LocalDescription))
}

/// https://w3c.github.io/webrtc-pc/#dom-peerconnection-currentlocaldesc
pub(crate) fn current_local_description(
    this: &CppInterface,
    _: &BrandedCallContext<'_>,
) -> WebIdlResult<Option<Ref<RTCSessionDescription>>> {
    Ok(object(this, ConnectionSteps::CurrentLocalDescription))
}

/// https://w3c.github.io/webrtc-pc/#dom-peerconnection-pendinglocaldesc
pub(crate) fn pending_local_description(
    this: &CppInterface,
    _: &BrandedCallContext<'_>,
) -> WebIdlResult<Option<Ref<RTCSessionDescription>>> {
    Ok(object(this, ConnectionSteps::PendingLocalDescription))
}

/// https://w3c.github.io/webrtc-pc/#dom-peerconnection-remotedescription
pub(crate) fn remote_description(
    this: &CppInterface,
    _: &BrandedCallContext<'_>,
) -> WebIdlResult<Option<Ref<RTCSessionDescription>>> {
    Ok(object(this, ConnectionSteps::RemoteDescription))
}

/// https://w3c.github.io/webrtc-pc/#dom-peerconnection-currentremotedesc
pub(crate) fn current_remote_description(
    this: &CppInterface,
    _: &BrandedCallContext<'_>,
) -> WebIdlResult<Option<Ref<RTCSessionDescription>>> {
    Ok(object(this, ConnectionSteps::CurrentRemoteDescription))
}

/// https://w3c.github.io/webrtc-pc/#dom-peerconnection-pendingremotedesc
pub(crate) fn pending_remote_description(
    this: &CppInterface,
    _: &BrandedCallContext<'_>,
) -> WebIdlResult<Option<Ref<RTCSessionDescription>>> {
    Ok(object(this, ConnectionSteps::PendingRemoteDescription))
}

/// https://w3c.github.io/webrtc-pc/#dom-peerconnection-signaling-state
pub(crate) fn signaling_state(this: &CppInterface, _: &BrandedCallContext<'_>) -> WebIdlResult<RTCSignalingState> {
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
pub(crate) fn ice_gathering_state(
    this: &CppInterface,
    _: &BrandedCallContext<'_>,
) -> WebIdlResult<RTCIceGatheringState> {
    Ok(match steps(this, ConnectionSteps::IceGatheringState) {
        0 => RTCIceGatheringState::New,
        1 => RTCIceGatheringState::Gathering,
        2 => RTCIceGatheringState::Complete,
        state => unreachable!("{state} is not an ICE gathering state"),
    })
}

/// https://w3c.github.io/webrtc-pc/#dom-peerconnection-ice-connection-state
pub(crate) fn ice_connection_state(
    this: &CppInterface,
    _: &BrandedCallContext<'_>,
) -> WebIdlResult<RTCIceConnectionState> {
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
pub(crate) fn connection_state(
    this: &CppInterface,
    _: &BrandedCallContext<'_>,
) -> WebIdlResult<RTCPeerConnectionState> {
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
pub(crate) fn sctp(this: &CppInterface, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<Ref<RTCSctpTransport>>> {
    Ok(object(this, ConnectionSteps::Sctp))
}

/// https://w3c.github.io/webrtc-pc/#dom-peerconnection-restartice
pub(crate) fn restart_ice(this: &CppInterface, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    steps(this, ConnectionSteps::RestartIce);
    Ok(())
}

/// https://w3c.github.io/webrtc-pc/#dom-peerconnection-close
pub(crate) fn close(this: &CppInterface, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    steps(this, ConnectionSteps::Close);
    Ok(())
}

/// The steps of C++ that setLocalDescription() takes with the SDP of the description that it generated.
#[derive(Trace)]
struct GeneratedSdpSteps(CppCell);

static GENERATED_SDP_STEPS_CLASS: EmbedderClass<GeneratedSdpSteps> =
    EmbedderClass::new("RTCPeerConnectionGeneratedSdpSteps");

impl EmbedderValue for GeneratedSdpSteps {
    const CLASS: &'static EmbedderClass<Self> = &GENERATED_SDP_STEPS_CLASS;
}

fn run_generated_sdp_steps<'p>(
    cx: &BrandedCallContext<'p>,
    steps: Gc<EmbedderCell<GeneratedSdpSteps>>,
    description: world::Value<'p>,
) -> WebIdlResult<world::Value<'p>> {
    // NB: Script can replace the sdp of the offer or answer before the steps read it, with a getter or a value that
    //     throws, which then rejects the promise.
    let sdp = description
        .raw()
        .as_object()
        .get(cx.vm(), const { &PropertyKey::from_constant_string("sdp") })?
        .to_utf16_string(cx.vm())?;
    let mut result = core::ptr::null_mut();
    let mut exception = HookException::new();
    // SAFETY: The steps are live, the call lends the SDP, and the out parameters outlive the call.
    let completed = unsafe {
        web_rtc_peer_connection_run_generated_sdp_steps(
            steps.0.as_ptr(),
            sdp.raw_identity(),
            &raw mut result,
            &mut exception,
        )
    };
    if !completed {
        return Err(hook_exception_in_realm(cx.realm(), &mut exception));
    }
    // SAFETY: C++ writes a live promise.
    Ok(StoredPromise::from(unsafe { promise_from_abi(result) }).to_world_value(cx))
}

/// Reacts to the fulfillment of the promise of the offer or answer that setLocalDescription() generated with the steps,
/// a GC::Function of C++ that takes the SDP of the description and returns a promise, whose [[Promise]] the promise
/// that this returns is resolved with.
///
/// # Safety
///
/// The pointers must be a live promise and live steps.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_rtc_peer_connection_react_to_generated_description(
    promise: *mut c_void,
    steps: *mut c_void,
) -> *mut c_void {
    let vm = Vm::of_this_thread();
    // SAFETY: The caller passes a live promise.
    let promise = StoredPromise::from(unsafe { promise_from_abi(promise) });
    // SAFETY: The caller passes live steps.
    let steps = GENERATED_SDP_STEPS_CLASS.allocate(vm, |_| GeneratedSdpSteps(unsafe { CppCell::from_raw(steps) }));
    promise.react(vm, steps, Some(run_generated_sdp_steps), None).as_ptr()
}
