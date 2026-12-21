/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of RTCPeerConnection that are implemented in Rust, https://w3c.github.io/webrtc-pc/#interface-definition
//!
//! C++ keeps the state of a connection, which the WebRTC process updates, so the members read and update it through
//! the exports of LibWeb/WebRTC/RTCPeerConnection.cpp.

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::{Span, Utf16String};
use libjs_rust::api::{
    EmbedderCell, EmbedderClass, EmbedderValue, Gc, MarkedVec, Object, PropertyKey, Trace, Value, Vm, wrappable_of,
};
use libweb_rust::dom::hooks::HookException;

use crate::bindings::WebIdlResult;
use crate::bindings::conversions::{CppInterface, DOMStringOrDOMStringSequence, UsvString};
use crate::bindings::cpp_cell::{CppCell, LentCppCell, cpp_class};
use crate::bindings::dom_node::hook_exception_in_realm;
use crate::bindings::environment_settings_object::{CppEnvironmentSettingsObject, current_settings_object};
use crate::bindings::interface::{ConstructedCppCell, Interface, Ref, cell_from_abi, cell_into_abi};
use crate::bindings::promise::{promise_from_abi, promise_object};
use crate::bindings::world::{self, BrandedCallContext, StoredPromise, StoredValue, ToWorldValue};
use crate::media_capture::media_stream::MediaStream;
use crate::media_capture::media_stream_track::AnyMediaStreamTrack;
use crate::web_rtc::rtc_data_channel::{RTCDataChannel, RTCDataChannelInit};
use crate::web_rtc::rtc_ice_candidate::RTCIceCandidateInit;
use crate::web_rtc::rtc_rtp_receiver::RTCRtpReceiver;
use crate::web_rtc::rtc_rtp_sender::RTCRtpSender;
use crate::web_rtc::rtc_rtp_transceiver::{RTCRtpTransceiver, RTCRtpTransceiverDirection, RTCRtpTransceiverInit};
use crate::web_rtc::rtc_sctp_transport::RTCSctpTransport;
use crate::web_rtc::rtc_session_description::{
    RTCLocalSessionDescriptionInit, RTCSdpType, RTCSessionDescription, RTCSessionDescriptionInit,
};

// https://w3c.github.io/webrtc-pc/#dom-rtcconfiguration
pub(crate) struct RTCConfiguration<'vm> {
    pub(crate) ice_servers: Vec<RTCIceServer>,
    pub(crate) ice_transport_policy: RTCIceTransportPolicy,
    pub(crate) bundle_policy: RTCBundlePolicy,
    pub(crate) rtcp_mux_policy: RTCRtcpMuxPolicy,
    pub(crate) certificates: MarkedVec<'vm, StoredValue>,
    pub(crate) ice_candidate_pool_size: u8,
}

// https://w3c.github.io/webrtc-pc/#dom-rtciceserver
#[derive(Clone)]
pub(crate) struct RTCIceServer {
    pub(crate) urls: DOMStringOrDOMStringSequence,
    pub(crate) username: Option<Utf16String>,
    pub(crate) credential: Option<Utf16String>,
}

// https://w3c.github.io/webrtc-pc/#dom-rtcicetransportpolicy
#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum RTCIceTransportPolicy {
    Relay,
    All,
}

// https://w3c.github.io/webrtc-pc/#dom-rtcbundlepolicy
#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum RTCBundlePolicy {
    Balanced,
    MaxCompat,
    MaxBundle,
}

// https://w3c.github.io/webrtc-pc/#dom-rtcrtcpmuxpolicy
#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum RTCRtcpMuxPolicy {
    Require,
}

// https://w3c.github.io/webrtc-pc/#dom-rtcofferansweroptions
pub(crate) struct RTCOfferAnswerOptions {}

// https://w3c.github.io/webrtc-pc/#dom-rtcofferoptions
#[cfg_attr(web_idl_bindings, expect(dead_code, reason = "createOffer() reads only iceRestart"))]
pub(crate) struct RTCOfferOptions {
    pub(crate) parent: RTCOfferAnswerOptions,
    pub(crate) ice_restart: bool,
    pub(crate) offer_to_receive_audio: Option<bool>,
    pub(crate) offer_to_receive_video: Option<bool>,
}

// https://w3c.github.io/webrtc-pc/#dom-rtcansweroptions
#[cfg_attr(
    web_idl_bindings,
    expect(dead_code, reason = "the dictionary has no members of its own")
)]
pub(crate) struct RTCAnswerOptions {
    pub(crate) parent: RTCOfferAnswerOptions,
}

pub(crate) enum MediaStreamTrackOrDOMString {
    MediaStreamTrack(AnyMediaStreamTrack),
    DOMString(Utf16String),
}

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

#[derive(Clone, Copy)]
#[repr(u8)]
enum ConnectionList {
    Senders = 0,
    Receivers = 1,
    Transceivers = 2,
}

// LibWeb/WebRTC/RTCPeerConnection.cpp shares these layouts.
#[repr(C)]
struct IceServerAbi<'a> {
    urls: Span<'a, usize>,
    urls_is_sequence: bool,
    username: Option<&'a usize>,
    credential: Option<&'a usize>,
}

#[repr(C)]
struct ConfigurationAbi<'a> {
    ice_servers: Span<'a, IceServerAbi<'a>>,
    certificates: Span<'a, usize>,
    ice_transport_policy: RTCIceTransportPolicy,
    bundle_policy: RTCBundlePolicy,
    rtcp_mux_policy: RTCRtcpMuxPolicy,
    ice_candidate_pool_size: u8,
}

#[repr(C)]
struct DataChannelInitAbi<'a> {
    ordered: bool,
    max_packet_life_time: Option<&'a u16>,
    max_retransmits: Option<&'a u16>,
    protocol: usize,
    negotiated: bool,
    id: Option<&'a u16>,
}

unsafe extern "C" {
    fn web_rtc_peer_connection_steps(connection: *mut c_void, steps: ConnectionSteps) -> usize;

    /// A new connection, or null if creating it threw.
    fn web_rtc_peer_connection_create(
        settings_object: *mut c_void,
        configuration: &ConfigurationAbi<'_>,
        exception: &mut HookException,
    ) -> *mut c_void;
    fn web_rtc_peer_connection_create_offer(connection: *mut c_void, ice_restart: bool) -> *mut c_void;
    fn web_rtc_peer_connection_create_answer(connection: *mut c_void) -> *mut c_void;
    fn web_rtc_peer_connection_set_local_description(
        connection: *mut c_void,
        r#type: Option<&RTCSdpType>,
        sdp: usize,
    ) -> *mut c_void;
    fn web_rtc_peer_connection_set_remote_description(
        connection: *mut c_void,
        r#type: RTCSdpType,
        sdp: usize,
    ) -> *mut c_void;
    fn web_rtc_peer_connection_add_ice_candidate(
        connection: *mut c_void,
        candidate: usize,
        sdp_mid: Option<&usize>,
        sdp_m_line_index: Option<&u16>,
        username_fragment: Option<&usize>,
    ) -> *mut c_void;
    /// Lends the steps the configuration of the connection, whose strings they take over.
    fn web_rtc_peer_connection_get_configuration(
        connection: *mut c_void,
        steps_context: *mut c_void,
        steps: unsafe extern "C" fn(*mut c_void, &ConfigurationAbi<'_>),
    );
    /// Returns false if setting the configuration threw.
    fn web_rtc_peer_connection_set_configuration(
        connection: *mut c_void,
        configuration: &ConfigurationAbi<'_>,
        exception: &mut HookException,
    ) -> bool;
    fn web_rtc_peer_connection_list(
        connection: *mut c_void,
        list: ConnectionList,
        objects: *mut c_void,
        append: unsafe extern "C" fn(*mut c_void, *mut c_void),
    );
    /// The sender, or null if adding the track threw.
    fn web_rtc_peer_connection_add_track(
        connection: *mut c_void,
        track: *mut c_void,
        streams: Span<'_, *mut c_void>,
        exception: &mut HookException,
    ) -> *mut c_void;
    /// Returns false if removing the track threw.
    fn web_rtc_peer_connection_remove_track(
        connection: *mut c_void,
        sender: *mut c_void,
        exception: &mut HookException,
    ) -> bool;
    /// The transceiver, or null if adding it threw. Takes the kind if the track is null.
    fn web_rtc_peer_connection_add_transceiver(
        connection: *mut c_void,
        track: *mut c_void,
        kind: usize,
        direction: RTCRtpTransceiverDirection,
        streams: Span<'_, *mut c_void>,
        exception: &mut HookException,
    ) -> *mut c_void;
    /// The channel, or null if creating it threw.
    fn web_rtc_peer_connection_create_data_channel(
        connection: *mut c_void,
        label: usize,
        options: &DataChannelInitAbi<'_>,
        exception: &mut HookException,
    ) -> *mut c_void;
    fn web_rtc_peer_connection_get_stats(connection: *mut c_void, selector: *mut c_void) -> *mut c_void;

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

fn connection(this: &CppInterface) -> *mut c_void {
    wrappable_of(&this.wrapper())
        .expect("a wrapper of an RTCPeerConnection wraps one")
        .as_ptr()
}

/// Runs the steps on the connection that the wrapper `this` wraps.
#[inline(always)]
fn steps(this: &CppInterface, steps: ConnectionSteps) -> usize {
    // SAFETY: The wrapper keeps the connection alive.
    unsafe { web_rtc_peer_connection_steps(connection(this), steps) }
}

fn operation_promise<'w>(cx: &BrandedCallContext<'w>, promise: *mut c_void) -> world::Promise<'w> {
    // SAFETY: C++ returns a live promise.
    cx.operation_promise(promise_object(unsafe { promise_from_abi(promise) }))
}

fn object_or_exception<T: Interface>(
    cx: &BrandedCallContext<'_>,
    cell: *mut c_void,
    exception: &mut HookException,
) -> WebIdlResult<Ref<T>> {
    if cell.is_null() {
        return Err(hook_exception_in_realm(cx.realm(), exception));
    }
    // SAFETY: C++ returns the live cell of an object of the interface.
    Ok(unsafe { cell_from_abi::<T>(cell) })
}

fn with_configuration_abi<R>(
    configuration: &RTCConfiguration<'_>,
    steps: impl FnOnce(&ConfigurationAbi<'_>) -> R,
) -> R {
    let urls: Vec<Vec<usize>> = configuration
        .ice_servers
        .iter()
        .map(|server| match &server.urls {
            DOMStringOrDOMStringSequence::DOMString(url) => vec![url.raw_identity()],
            DOMStringOrDOMStringSequence::Sequence(urls) => urls.iter().map(Utf16String::raw_identity).collect(),
        })
        .collect();
    let usernames: Vec<Option<usize>> = configuration
        .ice_servers
        .iter()
        .map(|server| server.username.as_ref().map(Utf16String::raw_identity))
        .collect();
    let credentials: Vec<Option<usize>> = configuration
        .ice_servers
        .iter()
        .map(|server| server.credential.as_ref().map(Utf16String::raw_identity))
        .collect();
    let ice_servers: Vec<IceServerAbi<'_>> = configuration
        .ice_servers
        .iter()
        .enumerate()
        .map(|(index, server)| IceServerAbi {
            urls: Span::new(&urls[index]),
            urls_is_sequence: matches!(server.urls, DOMStringOrDOMStringSequence::Sequence(_)),
            username: usernames[index].as_ref(),
            credential: credentials[index].as_ref(),
        })
        .collect();
    let certificates: Vec<usize> = configuration
        .certificates
        .values()
        .iter()
        .map(|certificate| certificate.raw().as_object().as_ptr() as usize)
        .collect();
    steps(&ConfigurationAbi {
        ice_servers: Span::new(&ice_servers),
        certificates: Span::new(&certificates),
        ice_transport_policy: configuration.ice_transport_policy,
        bundle_policy: configuration.bundle_policy,
        rtcp_mux_policy: configuration.rtcp_mux_policy,
        ice_candidate_pool_size: configuration.ice_candidate_pool_size,
    })
}

/// https://w3c.github.io/webrtc-pc/#dom-peerconnection
pub(crate) fn construct(
    cx: &BrandedCallContext<'_>,
    configuration: RTCConfiguration<'_>,
) -> WebIdlResult<ConstructedCppCell> {
    let settings_object = current_settings_object(cx.vm());
    let mut exception = HookException::new();
    let connection = with_configuration_abi(&configuration, |configuration| {
        // SAFETY: The settings object is live, and the configuration and the slot outlive the call.
        unsafe { web_rtc_peer_connection_create(settings_object.as_ptr(), configuration, &mut exception) }
    });
    let Some(connection) = NonNull::new(connection) else {
        return Err(hook_exception_in_realm(cx.realm(), &mut exception));
    };
    Ok(ConstructedCppCell(connection))
}

/// https://w3c.github.io/webrtc-pc/#dom-rtcpeerconnection-createoffer
pub(crate) fn create_offer<'w>(
    this: &CppInterface,
    cx: &mut BrandedCallContext<'w>,
    options: RTCOfferOptions,
) -> WebIdlResult<world::Promise<'w>> {
    // SAFETY: The connection is live.
    let promise = unsafe { web_rtc_peer_connection_create_offer(connection(this), options.ice_restart) };
    Ok(operation_promise(cx, promise))
}

/// https://w3c.github.io/webrtc-pc/#dom-rtcpeerconnection-createanswer
pub(crate) fn create_answer<'w>(
    this: &CppInterface,
    cx: &mut BrandedCallContext<'w>,
    _: RTCAnswerOptions,
) -> WebIdlResult<world::Promise<'w>> {
    // SAFETY: The connection is live.
    let promise = unsafe { web_rtc_peer_connection_create_answer(connection(this)) };
    Ok(operation_promise(cx, promise))
}

/// https://w3c.github.io/webrtc-pc/#dom-peerconnection-setlocaldescription
pub(crate) fn set_local_description<'w>(
    this: &CppInterface,
    cx: &mut BrandedCallContext<'w>,
    description: RTCLocalSessionDescriptionInit,
) -> WebIdlResult<world::Promise<'w>> {
    // SAFETY: The connection is live, and the call lends the SDP.
    let promise = unsafe {
        web_rtc_peer_connection_set_local_description(
            connection(this),
            description.r#type.as_ref(),
            description.sdp.raw_identity(),
        )
    };
    Ok(operation_promise(cx, promise))
}

/// https://w3c.github.io/webrtc-pc/#dom-peerconnection-setremotedescription
pub(crate) fn set_remote_description<'w>(
    this: &CppInterface,
    cx: &mut BrandedCallContext<'w>,
    description: RTCSessionDescriptionInit,
) -> WebIdlResult<world::Promise<'w>> {
    // SAFETY: The connection is live, and the call lends the SDP.
    let promise = unsafe {
        web_rtc_peer_connection_set_remote_description(
            connection(this),
            description.r#type,
            description.sdp.raw_identity(),
        )
    };
    Ok(operation_promise(cx, promise))
}

/// https://w3c.github.io/webrtc-pc/#dom-peerconnection-addicecandidate
pub(crate) fn add_ice_candidate<'w>(
    this: &CppInterface,
    cx: &mut BrandedCallContext<'w>,
    candidate: RTCIceCandidateInit,
) -> WebIdlResult<world::Promise<'w>> {
    let sdp_mid = candidate.sdp_mid.as_ref().map(Utf16String::raw_identity);
    let username_fragment = candidate.username_fragment.as_ref().map(Utf16String::raw_identity);
    // SAFETY: The connection is live, and the call lends the strings.
    let promise = unsafe {
        web_rtc_peer_connection_add_ice_candidate(
            connection(this),
            candidate.candidate.raw_identity(),
            sdp_mid.as_ref(),
            candidate.sdp_m_line_index.as_ref(),
            username_fragment.as_ref(),
        )
    };
    Ok(operation_promise(cx, promise))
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

/// https://w3c.github.io/webrtc-pc/#dom-rtcpeerconnection-getconfiguration
pub(crate) fn get_configuration<'vm>(
    this: &CppInterface,
    cx: &BrandedCallContext<'vm>,
) -> WebIdlResult<RTCConfiguration<'vm>> {
    unsafe extern "C" fn copy(configuration: *mut c_void, abi: &ConfigurationAbi<'_>) {
        // SAFETY: The configuration is the one that get_configuration() lends.
        let configuration = unsafe { &mut *configuration.cast::<RTCConfiguration<'_>>() };
        // SAFETY: C++ hands over the strings.
        let string = |raw: usize| unsafe { Utf16String::from_raw_owned(raw) };
        configuration.ice_servers = abi
            .ice_servers
            .as_slice()
            .iter()
            .map(|server| {
                let mut urls = server.urls.as_slice().iter().map(|raw| string(*raw));
                RTCIceServer {
                    urls: if server.urls_is_sequence {
                        DOMStringOrDOMStringSequence::Sequence(urls.collect())
                    } else {
                        DOMStringOrDOMStringSequence::DOMString(urls.next().expect("a single URL is one"))
                    },
                    username: server.username.map(|raw| string(*raw)),
                    credential: server.credential.map(|raw| string(*raw)),
                }
            })
            .collect();
        for certificate in abi.certificates.as_slice() {
            // SAFETY: C++ passes live objects, which the connection keeps alive.
            let certificate =
                unsafe { Gc::from_non_null(NonNull::new(*certificate as *mut Object).expect("an object")) };
            configuration
                .certificates
                .push(StoredValue::from(Value::from_object(certificate)));
        }
        configuration.ice_transport_policy = abi.ice_transport_policy;
        configuration.bundle_policy = abi.bundle_policy;
        configuration.rtcp_mux_policy = abi.rtcp_mux_policy;
        configuration.ice_candidate_pool_size = abi.ice_candidate_pool_size;
    }

    let mut configuration = RTCConfiguration {
        ice_servers: Vec::new(),
        ice_transport_policy: RTCIceTransportPolicy::All,
        bundle_policy: RTCBundlePolicy::Balanced,
        rtcp_mux_policy: RTCRtcpMuxPolicy::Require,
        certificates: MarkedVec::new(cx.vm()),
        ice_candidate_pool_size: 0,
    };
    // SAFETY: The connection is live, and the configuration outlives the call.
    unsafe { web_rtc_peer_connection_get_configuration(connection(this), (&raw mut configuration).cast(), copy) };
    Ok(configuration)
}

/// https://w3c.github.io/webrtc-pc/#dom-rtcpeerconnection-setconfiguration
pub(crate) fn set_configuration(
    this: &CppInterface,
    cx: &BrandedCallContext<'_>,
    configuration: RTCConfiguration<'_>,
) -> WebIdlResult<()> {
    let mut exception = HookException::new();
    let completed = with_configuration_abi(&configuration, |configuration| {
        // SAFETY: The connection is live, and the configuration and the slot outlive the call.
        unsafe { web_rtc_peer_connection_set_configuration(connection(this), configuration, &mut exception) }
    });
    if !completed {
        return Err(hook_exception_in_realm(cx.realm(), &mut exception));
    }
    Ok(())
}

fn list<'vm, T: Interface>(
    this: &CppInterface,
    cx: &BrandedCallContext<'vm>,
    list: ConnectionList,
) -> MarkedVec<'vm, Ref<T>> {
    unsafe extern "C" fn append(cells: *mut c_void, cell: *mut c_void) {
        // SAFETY: The cells are the ones that list() lends.
        unsafe { &mut *cells.cast::<Vec<*mut c_void>>() }.push(cell);
    }

    let mut cells: Vec<*mut c_void> = Vec::new();
    // SAFETY: The connection is live, and the cells outlive the call.
    unsafe { web_rtc_peer_connection_list(connection(this), list, (&raw mut cells).cast(), append) };
    let objects = MarkedVec::new(cx.vm());
    for cell in cells {
        // SAFETY: C++ passes live cells of objects of the interface, which the connection keeps alive.
        objects.push(unsafe { cell_from_abi::<T>(cell) });
    }
    objects
}

/// https://w3c.github.io/webrtc-pc/#dom-rtcpeerconnection-getsenders
pub(crate) fn get_senders<'vm>(
    this: &CppInterface,
    cx: &BrandedCallContext<'vm>,
) -> WebIdlResult<MarkedVec<'vm, Ref<RTCRtpSender>>> {
    Ok(list(this, cx, ConnectionList::Senders))
}

/// https://w3c.github.io/webrtc-pc/#dom-rtcpeerconnection-getreceivers
pub(crate) fn get_receivers<'vm>(
    this: &CppInterface,
    cx: &BrandedCallContext<'vm>,
) -> WebIdlResult<MarkedVec<'vm, Ref<RTCRtpReceiver>>> {
    Ok(list(this, cx, ConnectionList::Receivers))
}

/// https://w3c.github.io/webrtc-pc/#dom-rtcpeerconnection-gettransceivers
pub(crate) fn get_transceivers<'vm>(
    this: &CppInterface,
    cx: &BrandedCallContext<'vm>,
) -> WebIdlResult<MarkedVec<'vm, Ref<RTCRtpTransceiver>>> {
    Ok(list(this, cx, ConnectionList::Transceivers))
}

/// https://w3c.github.io/webrtc-pc/#dom-rtcpeerconnection-addtrack
pub(crate) fn add_track(
    this: &CppInterface,
    cx: &BrandedCallContext<'_>,
    track: AnyMediaStreamTrack,
    streams: MarkedVec<'_, Ref<MediaStream>>,
) -> WebIdlResult<Ref<RTCRtpSender>> {
    let streams: Vec<*mut c_void> = streams.values().iter().copied().map(cell_into_abi).collect();
    let mut exception = HookException::new();
    // SAFETY: The connection, the track and the streams are live, and the streams and the slot outlive the call.
    let sender = unsafe {
        web_rtc_peer_connection_add_track(connection(this), track.as_abi(), Span::new(&streams), &mut exception)
    };
    object_or_exception(cx, sender, &mut exception)
}

/// https://w3c.github.io/webrtc-pc/#dom-rtcpeerconnection-removetrack
pub(crate) fn remove_track(
    this: &CppInterface,
    cx: &BrandedCallContext<'_>,
    sender: Ref<RTCRtpSender>,
) -> WebIdlResult<()> {
    let mut exception = HookException::new();
    // SAFETY: The connection and the sender are live, and the slot outlives the call.
    let completed =
        unsafe { web_rtc_peer_connection_remove_track(connection(this), cell_into_abi(sender), &mut exception) };
    if !completed {
        return Err(hook_exception_in_realm(cx.realm(), &mut exception));
    }
    Ok(())
}

/// https://w3c.github.io/webrtc-pc/#dom-rtcpeerconnection-addtransceiver
pub(crate) fn add_transceiver(
    this: &CppInterface,
    cx: &BrandedCallContext<'_>,
    track_or_kind: MediaStreamTrackOrDOMString,
    init: RTCRtpTransceiverInit<'_>,
) -> WebIdlResult<Ref<RTCRtpTransceiver>> {
    let (track, kind) = match &track_or_kind {
        MediaStreamTrackOrDOMString::MediaStreamTrack(track) => (track.as_abi(), 0),
        MediaStreamTrackOrDOMString::DOMString(kind) => (core::ptr::null_mut(), kind.raw_identity()),
    };
    let streams: Vec<*mut c_void> = init.streams.values().iter().copied().map(cell_into_abi).collect();
    let mut exception = HookException::new();
    // SAFETY: The connection, the track and the streams are live, and the call lends the kind. The streams and the
    //         slot outlive the call.
    let transceiver = unsafe {
        web_rtc_peer_connection_add_transceiver(
            connection(this),
            track,
            kind,
            init.direction,
            Span::new(&streams),
            &mut exception,
        )
    };
    object_or_exception(cx, transceiver, &mut exception)
}

/// https://w3c.github.io/webrtc-pc/#dom-peerconnection-createdatachannel
pub(crate) fn create_data_channel(
    this: &CppInterface,
    cx: &BrandedCallContext<'_>,
    label: UsvString,
    data_channel_dict: RTCDataChannelInit,
) -> WebIdlResult<Ref<RTCDataChannel>> {
    let label = Utf16String::from(label);
    let protocol = Utf16String::from(data_channel_dict.protocol);
    let options = DataChannelInitAbi {
        ordered: data_channel_dict.ordered,
        max_packet_life_time: data_channel_dict.max_packet_life_time.as_ref(),
        max_retransmits: data_channel_dict.max_retransmits.as_ref(),
        protocol: protocol.raw_identity(),
        negotiated: data_channel_dict.negotiated,
        id: data_channel_dict.id.as_ref(),
    };
    let mut exception = HookException::new();
    // SAFETY: The connection is live, and the call lends the strings. The options and the slot outlive the call.
    let channel = unsafe {
        web_rtc_peer_connection_create_data_channel(connection(this), label.raw_identity(), &options, &mut exception)
    };
    object_or_exception(cx, channel, &mut exception)
}

/// https://w3c.github.io/webrtc-pc/#dom-rtcpeerconnection-getstats
pub(crate) fn get_stats<'w>(
    this: &CppInterface,
    cx: &mut BrandedCallContext<'w>,
    selector: Option<AnyMediaStreamTrack>,
) -> WebIdlResult<world::Promise<'w>> {
    let selector = selector.map_or(core::ptr::null_mut(), AnyMediaStreamTrack::as_abi);
    // SAFETY: The connection and the selector are live.
    let promise = unsafe { web_rtc_peer_connection_get_stats(connection(this), selector) };
    Ok(operation_promise(cx, promise))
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
