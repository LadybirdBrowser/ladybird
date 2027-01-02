/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! RTCPeerConnection, https://w3c.github.io/webrtc-pc/#interface-definition
//!
//! The WebRTC helper runs the transports of a connection, and creates and applies its session descriptions. The
//! connection asks it to, and takes on what it reports (peer_connection_events), which settles the promises of script
//! and fires events. C++ carries the media (peer_connection_media).

use core::cell::{Cell, RefCell};
use core::ffi::c_void;
use core::ptr::NonNull;
use std::collections::HashMap;

use ak::Utf16String;
use indexmap::IndexMap;
use libipc_rust::AsyncMessage;
use libipc_rust::wire::Utf8String;
use libjs_rust::api::{
    EmbedderCell, EmbedderClass, EmbedderValue, Gc, GcRefCell, MarkedVec, PropertyKey, Realm, RecordedCell, Trace, Vm,
};
use libwebrtcclient_rust::webrtc_client_server::{self, messages};

use super::agent::{self, utf8_string_for_helper, utf16_string_from_helper};
use super::peer_connection_events::HeldIceEvent;
use super::peer_connection_media::CppPeerConnectionMedia;
use super::remote_tracks::with_offered_mids;
use super::rtc_data_channel::{RTCDataChannel, RTCDataChannelInit, RTCDataChannelSlots, RTCDataChannelState};
use super::rtc_ice_candidate::RTCIceCandidateInit;
use super::rtc_rtp_receiver::RTCRtpReceiver;
use super::rtc_rtp_sender::RTCRtpSender;
use super::rtc_rtp_transceiver::{RTCRtpTransceiver, RTCRtpTransceiverDirection, RTCRtpTransceiverInit};
use super::rtc_sctp_transport::RTCSctpTransport;
use super::rtc_session_description::{
    RTCLocalSessionDescriptionInit, RTCSdpType, RTCSessionDescription, RTCSessionDescriptionInit,
};
use super::rtc_stats_report::resolve_promise_with_stats_report;
use crate::bindings::conversions::{DOMStringOrDOMStringSequence, UsvString};
use crate::bindings::environment_settings_object::{
    CppEnvironmentSettingsObject, current_settings_object, settings_object_of_realm,
};
use crate::bindings::event_target::CppEventTarget;
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::promise::{TaskSource, queue_a_task};
use crate::bindings::world::{
    BrandedCallContext, Promise, PromiseSteps, StoredPromise, StoredValue, ToWorldValue, Value,
};
use crate::bindings::{Exception, WebIdlResult};
use crate::dom::event::{AnyEvent, Event};
use crate::media_capture::media_stream::MediaStream;
use crate::media_capture::media_stream_track::{AnyMediaStreamTrack, MediaStreamTrackKind};
use crate::permissions::permissions::PermissionName;
use crate::permissions_api::permission_status::PermissionState;
use crate::permissions_api::permissions::permission_state;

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
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum RTCIceTransportPolicy {
    Relay,
    All,
}

// https://w3c.github.io/webrtc-pc/#dom-rtcbundlepolicy
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum RTCBundlePolicy {
    Balanced,
    MaxCompat,
    MaxBundle,
}

// https://w3c.github.io/webrtc-pc/#dom-rtcrtcpmuxpolicy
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

impl RTCIceTransportPolicy {
    fn as_str(self) -> &'static str {
        match self {
            Self::Relay => "relay",
            Self::All => "all",
        }
    }
}

impl RTCBundlePolicy {
    fn as_str(self) -> &'static str {
        match self {
            Self::Balanced => "balanced",
            Self::MaxCompat => "max-compat",
            Self::MaxBundle => "max-bundle",
        }
    }
}

/// What a connection keeps of its RTCConfiguration, which has no certificates, as custom ones are not supported.
struct Configuration {
    ice_servers: Vec<RTCIceServer>,
    ice_transport_policy: RTCIceTransportPolicy,
    bundle_policy: RTCBundlePolicy,
    rtcp_mux_policy: RTCRtcpMuxPolicy,
    ice_candidate_pool_size: u8,
}

impl From<RTCConfiguration<'_>> for Configuration {
    fn from(configuration: RTCConfiguration<'_>) -> Self {
        Self {
            ice_servers: configuration.ice_servers,
            ice_transport_policy: configuration.ice_transport_policy,
            bundle_policy: configuration.bundle_policy,
            rtcp_mux_policy: configuration.rtcp_mux_policy,
            ice_candidate_pool_size: configuration.ice_candidate_pool_size,
        }
    }
}

fn urls_of(server: &RTCIceServer) -> &[Utf16String] {
    match &server.urls {
        DOMStringOrDOMStringSequence::DOMString(url) => core::slice::from_ref(url),
        DOMStringOrDOMStringSequence::Sequence(urls) => urls,
    }
}

impl Configuration {
    fn serialize_for_helper(&self, vm: &Vm) -> Utf8String {
        let well_formed = |string: &Utf16String| String::from_utf16_lossy(&string.to_utf16());
        let optional = |string: &Option<Utf16String>| string.as_ref().map(well_formed).unwrap_or_default();
        let ice_servers: Vec<_> = self
            .ice_servers
            .iter()
            .map(|server| {
                serde_json::json!({
                    "urls": urls_of(server).iter().map(well_formed).collect::<Vec<_>>(),
                    "username": optional(&server.username),
                    "credential": optional(&server.credential),
                })
            })
            .collect();
        // Only reveal local addresses to pages that may capture audio, which could tell where the user is anyway.
        // Everyone else gets mDNS names in their place.
        // https://datatracker.ietf.org/doc/html/draft-ietf-mmusic-mdns-ice-candidates#section-3.1
        let may_capture =
            permission_state(PermissionName::Microphone, &current_settings_object(vm)) == PermissionState::Granted;
        let configuration = serde_json::json!({
            "ice_servers": ice_servers,
            "ice_transport_policy": self.ice_transport_policy.as_str(),
            "bundle_policy": self.bundle_policy.as_str(),
            "ice_candidate_pool_size": self.ice_candidate_pool_size,
            "host_candidates": if may_capture { "exposed" } else { "obfuscated" },
        });
        Utf8String::from(configuration.to_string())
    }
}

// https://w3c.github.io/webrtc-pc/#interface-definition
#[derive(Trace)]
pub(crate) struct RTCPeerConnection {
    event_target: CppEventTarget,
    /// The realm that the connection was constructed in, in which it settles promises and fires events when it hears
    /// from the helper.
    realm: Gc<Realm>,
    /// The ID under which the WebRTC helper knows the connection.
    #[gc(untraced)]
    pc_id: u64,
    media: CppPeerConnectionMedia,

    // [[Configuration]]
    #[gc(untraced)]
    configuration: RefCell<Configuration>,
    // [[IsClosed]]
    #[gc(untraced)]
    is_closed: Cell<bool>,
    // [[SignalingState]]
    #[gc(untraced)]
    pub(super) signaling_state: Cell<RTCSignalingState>,
    // [[IceGatheringState]]
    #[gc(untraced)]
    pub(super) ice_gathering_state: Cell<RTCIceGatheringState>,
    // [[IceConnectionState]]
    #[gc(untraced)]
    pub(super) ice_connection_state: Cell<RTCIceConnectionState>,
    // [[ConnectionState]]
    #[gc(untraced)]
    pub(super) connection_state: Cell<RTCPeerConnectionState>,

    // [[LastCreatedOffer]]
    #[gc(untraced)]
    pub(super) last_created_offer: RefCell<Utf16String>,
    // [[LastCreatedAnswer]]
    #[gc(untraced)]
    pub(super) last_created_answer: RefCell<Utf16String>,
    // [[CurrentLocalDescription]]
    pub(super) current_local_description: RecordedCell<Option<Ref<RTCSessionDescription>>>,
    // [[PendingLocalDescription]]
    pub(super) pending_local_description: RecordedCell<Option<Ref<RTCSessionDescription>>>,
    // [[CurrentRemoteDescription]]
    pub(super) current_remote_description: RecordedCell<Option<Ref<RTCSessionDescription>>>,
    // [[PendingRemoteDescription]]
    pub(super) pending_remote_description: RecordedCell<Option<Ref<RTCSessionDescription>>>,

    #[gc(untraced)]
    set_local_description_was_called: Cell<bool>,
    #[gc(untraced)]
    pub(super) restart_ice: Cell<bool>,

    /// The promise of the operation that was chained last, which the next one waits for.
    last_operation: RecordedCell<Option<StoredPromise>>,

    // https://w3c.github.io/webrtc-pc/#transceivers-set
    pub(super) transceivers: GcRefCell<Vec<Ref<RTCRtpTransceiver>>>,
    // [[DataChannels]]
    pub(super) data_channels: GcRefCell<Vec<Ref<RTCDataChannel>>>,
    /// The streams that remote descriptions named, by their IDs.
    remote_streams: GcRefCell<HashMap<Utf16String, Ref<MediaStream>>>,

    /// The promises that the answers to requests to the helper settle, by the ID of the request.
    pending_promises: GcRefCell<IndexMap<u64, StoredPromise>>,
    #[gc(untraced)]
    pub(super) is_setting_local_description: Cell<bool>,
    #[gc(untraced)]
    pub(super) is_setting_remote_description: Cell<bool>,
    /// What the helper reported before the description that it follows from was set.
    #[gc(untraced)]
    pub(super) held_ice_events: RefCell<Vec<HeldIceEvent>>,
    #[gc(untraced)]
    pub(super) held_signaling_state: Cell<Option<RTCSignalingState>>,
    #[gc(untraced)]
    pub(super) default_remote_stream_id: Utf16String,
    #[gc(untraced)]
    pub(super) held_tracks: RefCell<Vec<libwebrtcclient_rust::webrtc_client_client::messages::OnTrack>>,
}

impl Wrappable for RTCPeerConnection {
    fn relevant_realm(&self) -> Option<Gc<Realm>> {
        Some(self.realm)
    }

    fn cpp_parent(&self) -> Option<NonNull<c_void>> {
        self.event_target.as_cpp_parent()
    }
}

/// An operation of the operations chain of a connection, https://w3c.github.io/webrtc-pc/#dfn-operations-chain
enum Operation {
    CreateOffer { ice_restart: bool },
    CreateAnswer,
    SetLocalDescription(RTCLocalSessionDescriptionInit),
    SetRemoteDescription(RTCSessionDescriptionInit),
    AddIceCandidate(RTCIceCandidateInit),
}

#[derive(Trace)]
struct ChainedOperation {
    connection: Ref<RTCPeerConnection>,
    #[gc(untraced)]
    operation: Operation,
}

static CHAINED_OPERATION_CLASS: EmbedderClass<ChainedOperation> =
    EmbedderClass::new("RTCPeerConnectionChainedOperation");

impl EmbedderValue for ChainedOperation {
    const CLASS: &'static EmbedderClass<Self> = &CHAINED_OPERATION_CLASS;
}

/// Once the offer or answer is created that setLocalDescription() was not given,
/// https://w3c.github.io/webrtc-pc/#dom-peerconnection-setlocaldescription
#[derive(Clone, Copy, Trace)]
struct SetGeneratedLocalDescription {
    connection: Ref<RTCPeerConnection>,
    #[gc(untraced = "an enum holds no cells")]
    r#type: RTCSdpType,
}

impl PromiseSteps for SetGeneratedLocalDescription {
    fn fulfilled<'p>(self, cx: &BrandedCallContext<'p>, description: Value<'p>) -> WebIdlResult<Value<'p>> {
        let Self { connection, r#type } = self;
        let vm = cx.vm();
        // NB: Script can replace the sdp of the offer or answer before the steps read it, with a getter or a value that
        //     throws, which then rejects the promise.
        let sdp = description
            .raw()
            .as_object()
            .get(vm, const { &PropertyKey::from_constant_string("sdp") })?
            .to_utf16_string(vm)?;
        if connection.is_closed() {
            return Err(Exception::dom("InvalidStateError", "RTCPeerConnection is closed"));
        }
        Ok(connection.set_a_local_description(vm, r#type, &sdp).to_world_value(cx))
    }
}

impl RTCPeerConnection {
    /// https://w3c.github.io/webrtc-pc/#dom-peerconnection
    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        configuration: RTCConfiguration<'_>,
    ) -> WebIdlResult<Ref<Self>> {
        let vm = cx.vm();
        let Some(helper) = agent::helper() else {
            return Err(Exception::dom("OperationError", "Unable to start the WebRTC helper"));
        };
        if !configuration.certificates.is_empty() {
            return Err(Exception::dom(
                "NotSupportedError",
                "Custom RTC certificates are not supported",
            ));
        }
        let configuration = Configuration::from(configuration);

        let pc_id = agent::next_pc_id();
        let response = helper.request(messages::CreatePeerConnection {
            pc_id,
            configuration: configuration.serialize_for_helper(vm),
        });
        let Some(response) = response else {
            return Err(Exception::dom(
                "OperationError",
                "WebRTC helper disconnected during construction",
            ));
        };
        if !response.error.as_bytes().is_empty() {
            return Err(Exception::Dom(
                "OperationError",
                utf16_string_from_helper(&response.error),
            ));
        }

        let settings_object = current_settings_object(vm);
        let media = CppPeerConnectionMedia::create(&settings_object, pc_id);
        let connection = allocate(vm, |_| Self {
            event_target: CppEventTarget::new(),
            realm: settings_object.realm(),
            pc_id,
            media,
            configuration: RefCell::new(configuration),
            is_closed: Cell::new(false),
            signaling_state: Cell::new(RTCSignalingState::Stable),
            ice_gathering_state: Cell::new(RTCIceGatheringState::New),
            ice_connection_state: Cell::new(RTCIceConnectionState::New),
            connection_state: Cell::new(RTCPeerConnectionState::New),
            last_created_offer: RefCell::default(),
            last_created_answer: RefCell::default(),
            current_local_description: RecordedCell::new(None),
            pending_local_description: RecordedCell::new(None),
            current_remote_description: RecordedCell::new(None),
            pending_remote_description: RecordedCell::new(None),
            set_local_description_was_called: Cell::new(false),
            restart_ice: Cell::new(false),
            last_operation: RecordedCell::new(None),
            transceivers: GcRefCell::default(),
            data_channels: GcRefCell::default(),
            remote_streams: GcRefCell::default(),
            pending_promises: GcRefCell::default(),
            is_setting_local_description: Cell::new(false),
            is_setting_remote_description: Cell::new(false),
            held_ice_events: RefCell::default(),
            held_signaling_state: Cell::new(None),
            held_tracks: RefCell::default(),
            default_remote_stream_id: libweb_rust::crypto::crypto::generate_random_uuid(),
        });
        agent::register_peer_connection(pc_id, connection);
        Ok(connection)
    }

    pub(super) fn realm(&self) -> Gc<Realm> {
        self.realm
    }

    /// https://html.spec.whatwg.org/multipage/webappapis.html#relevant-settings-object
    pub(super) fn settings_object(&self, vm: &Vm) -> CppEnvironmentSettingsObject {
        settings_object_of_realm(vm, self.realm)
    }

    // [[IsClosed]]
    pub(super) fn is_closed(&self) -> bool {
        self.is_closed.get()
    }

    pub(super) fn pc_id(&self) -> u64 {
        self.pc_id
    }

    pub(super) fn media(&self) -> &CppPeerConnectionMedia {
        &self.media
    }

    pub(super) fn dispatch_event(&self, event: impl Into<AnyEvent>) {
        self.event_target.dispatch_event(event);
    }

    pub(super) fn fire_simple_event(&self, event_name: &str) {
        self.dispatch_event(Event::create(event_name, false, false, false));
    }

    fn a_promise_rejected_with(&self, vm: &Vm, exception: Exception) -> StoredPromise {
        StoredPromise::create_rejected_with_exception(vm, self.realm, exception)
    }

    fn a_promise_rejected_as_the_connection_is_closed(&self, vm: &Vm) -> StoredPromise {
        self.a_promise_rejected_with(vm, Exception::dom("InvalidStateError", "RTCPeerConnection is closed"))
    }

    /// A new promise, which `settle` settles with the answer of the helper to the request, or with None if no answer
    /// comes. The promise stays pending if the connection closes first.
    fn promise_of_request_to_helper<Request: AsyncMessage<Endpoint = webrtc_client_server::Endpoint>>(
        &self,
        vm: &Vm,
        request: Request,
        settle: impl FnOnce(&Self, &Vm, StoredPromise, Option<<Request as AsyncMessage>::Response>) + 'static,
    ) -> StoredPromise {
        let promise = StoredPromise::create(vm, self.realm);
        let Some(helper) = agent::helper() else {
            settle(self, vm, promise, None);
            return promise;
        };
        let request_id = agent::next_request_id();
        self.pending_promises.borrow_mut(vm).insert(request_id, promise);
        let pc_id = self.pc_id;
        helper.call(request, move |answer| {
            let Some(connection) = agent::peer_connection(pc_id) else {
                return;
            };
            let vm = Vm::of_this_thread();
            let promise = connection.pending_promises.borrow_mut(vm).shift_remove(&request_id);
            if let Some(promise) = promise {
                settle(&connection, vm, promise, answer);
            }
        });
        promise
    }

    pub(super) fn take_promises_of_all_requests<'vm>(&self, vm: &'vm Vm) -> MarkedVec<'vm, StoredPromise> {
        let promises = MarkedVec::new(vm);
        for (_, promise) in self.pending_promises.borrow_mut(vm).drain(..) {
            promises.push(promise);
        }
        promises
    }

    /// https://w3c.github.io/webrtc-pc/#dom-rtcpeerconnection-close
    pub(crate) fn close(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        // When the close method is invoked, the user agent MUST run the following steps:
        // 1. Let connection be the RTCPeerConnection object on which the method was invoked.
        // 2. close the connection with connection and the value false.
        self.close_the_connection(cx.vm(), false);
        Ok(())
    }

    pub(super) fn close_for_document_destruction(&self, vm: &Vm) {
        self.close_the_connection(vm, true);
    }

    /// https://w3c.github.io/webrtc-pc/#dom-rtcpeerconnection-close
    pub(super) fn close_the_connection(&self, vm: &Vm, disappear: bool) {
        // The close the connection algorithm given a connection and a disappear boolean, is as follows:
        // 1. If connection.[[IsClosed]] is true, abort these steps.
        if self.is_closed.get() {
            return;
        }
        // 2. Set connection.[[IsClosed]] to true.
        self.is_closed.set(true);
        // 3. Set connection.[[SignalingState]] to "closed". This does not fire any event.
        self.signaling_state.set(RTCSignalingState::Closed);
        // 4. Let transceivers be the result of executing the CollectTransceivers algorithm...
        let transceivers = self.collect_transceivers(vm);
        // 4... For every RTCRtpTransceiver transceiver in transceivers, run the following steps:
        for transceiver in transceivers.values().iter() {
            // 4.1. If transceiver.[[Stopped]] is true, abort these sub steps.
            if transceiver.is_stopped() {
                continue;
            }
            // 4.2. Stop the RTCRtpTransceiver with transceiver and disappear.
            transceiver.stop_the_transceiver(disappear);
        }
        if let Some(helper) = agent::existing_helper() {
            helper.post(messages::ClosePeerConnection { pc_id: self.pc_id });
        }
        for channel in self.data_channels.borrow().iter() {
            channel.set_ready_state(RTCDataChannelState::Closed);
            agent::unregister_data_channel(channel.channel_id());
        }
        self.media.close();
        self.last_operation.set(None);
        self.pending_promises.borrow_mut(vm).clear();
        self.held_tracks.borrow_mut().clear();
        self.held_ice_events.borrow_mut().clear();
        self.held_signaling_state.set(None);
        agent::unregister_peer_connection(self.pc_id);
        // TODO: 6. If connection.[[SctpTransport]] is not null, tear down the underlying SCTP association by sending an SCTP ABORT chunk and set the [[SctpTransportState]] to "closed".
        // TODO: 7. Set the [[DtlsTransportState]] slot of each of connection's RTCDtlsTransports to "closed".
        // TODO: 8. Destroy connection's ICE Agent, abruptly ending any active ICE processing and releasing any relevant resources (e.g. TURN permissions).
        // TODO: 9. Set the [[IceTransportState]] slot of each of connection's RTCIceTransports to "closed".
        // 10. Set connection.[[IceConnectionState]] to "closed". This does not fire any event.
        self.ice_connection_state.set(RTCIceConnectionState::Closed);
        // 11. Set connection.[[ConnectionState]] to "closed". This does not fire any event.
        self.connection_state.set(RTCPeerConnectionState::Closed);
    }

    /// https://w3c.github.io/webrtc-pc/#dfn-chain
    fn chain_an_operation(this: &Ref<Self>, vm: &Vm, operation: Operation) -> StoredPromise {
        if this.is_closed() {
            return this.a_promise_rejected_as_the_connection_is_closed(vm);
        }
        let previous_operation = this
            .last_operation
            .get()
            .unwrap_or_else(|| StoredPromise::create_resolved(vm, this.realm, Value::UNDEFINED));
        let chained_operation = CHAINED_OPERATION_CLASS.allocate(vm, |_| ChainedOperation {
            connection: *this,
            operation,
        });
        // NB: The operation runs whether the one before it succeeded or not.
        let promise = previous_operation.react(vm, PerformChainedOperation { chained_operation });
        this.last_operation.set(Some(promise));
        promise
    }

    /// https://w3c.github.io/webrtc-pc/#dom-rtcpeerconnection-createoffer
    pub(crate) fn create_offer<'w>(
        this: &Ref<Self>,
        cx: &mut BrandedCallContext<'w>,
        options: RTCOfferOptions,
    ) -> WebIdlResult<Promise<'w>> {
        // 1. Let connection be the RTCPeerConnection object on which the method was invoked.
        // 2. If connection.[[IsClosed]] is true, return a promise rejected with a newly created InvalidStateError.
        // 3. Return the result of chaining the result of creating an offer with connection to connection's operations chain.
        let operation = Operation::CreateOffer {
            ice_restart: options.ice_restart,
        };
        Ok(Self::chain_an_operation(this, cx.vm(), operation).load_as_operation_result(cx))
    }

    /// https://w3c.github.io/webrtc-pc/#dfn-creating-an-offer
    fn create_an_offer(&self, vm: &Vm) -> StoredPromise {
        // 1. If connection.[[SignalingState]] is neither "stable" nor "have-local-offer", return a promise rejected with a newly created InvalidStateError.
        if !matches!(
            self.signaling_state.get(),
            RTCSignalingState::Stable | RTCSignalingState::HaveLocalOffer
        ) {
            return self.a_promise_rejected_with(
                vm,
                Exception::dom(
                    "InvalidStateError",
                    "RTCPeerConnection is not in a state to create an offer",
                ),
            );
        }
        // 2. Let p be a new promise.
        // 3. In parallel, begin the in-parallel steps to create an offer given connection and p.
        // NB: The helper runs these.
        // 4. Return p.
        let request = messages::CreateOffer {
            pc_id: self.pc_id,
            ice_restart: self.restart_ice.get(),
        };
        self.promise_of_request_to_helper(vm, request, Self::on_offer_created)
    }

    /// https://w3c.github.io/webrtc-pc/#dom-rtcpeerconnection-createanswer
    pub(crate) fn create_answer<'w>(
        this: &Ref<Self>,
        cx: &mut BrandedCallContext<'w>,
        _: RTCAnswerOptions,
    ) -> WebIdlResult<Promise<'w>> {
        // 1. Let connection be the RTCPeerConnection object on which the method was invoked.
        // 2. If connection.[[IsClosed]] is true, return a promise rejected with a newly created InvalidStateError.
        // 3. Return the result of chaining the result of creating an answer with connection to connection's operations chain.
        Ok(Self::chain_an_operation(this, cx.vm(), Operation::CreateAnswer).load_as_operation_result(cx))
    }

    /// https://w3c.github.io/webrtc-pc/#dfn-creating-an-answer
    fn create_an_answer(&self, vm: &Vm) -> StoredPromise {
        // 1. If connection.[[SignalingState]] is neither "have-remote-offer" nor "have-local-pranswer", return a promise rejected with a newly created InvalidStateError.
        if !matches!(
            self.signaling_state.get(),
            RTCSignalingState::HaveRemoteOffer | RTCSignalingState::HaveLocalPranswer
        ) {
            return self.a_promise_rejected_with(
                vm,
                Exception::dom(
                    "InvalidStateError",
                    "RTCPeerConnection is not in a state to create an answer",
                ),
            );
        }
        // 2. Let p be a new promise.
        // 3. In parallel, begin the in-parallel steps to create an answer given connection and p.
        // NB: The helper runs these.
        // 4. Return p.
        let request = messages::CreateAnswer { pc_id: self.pc_id };
        self.promise_of_request_to_helper(vm, request, Self::on_answer_created)
    }

    /// https://w3c.github.io/webrtc-pc/#dom-peerconnection-setlocaldescription
    pub(crate) fn set_local_description<'w>(
        this: &Ref<Self>,
        cx: &mut BrandedCallContext<'w>,
        description: RTCLocalSessionDescriptionInit,
    ) -> WebIdlResult<Promise<'w>> {
        this.set_local_description_was_called.set(true);
        // 1. Let description be the method's first argument.
        // 2. Let connection be the RTCPeerConnection object on which the method was invoked.
        // 4. Return the result of chaining the following steps to connection's operations chain:
        Ok(
            Self::chain_an_operation(this, cx.vm(), Operation::SetLocalDescription(description))
                .load_as_operation_result(cx),
        )
    }

    fn perform_set_local_description(
        this: &Ref<Self>,
        vm: &Vm,
        description: &RTCLocalSessionDescriptionInit,
    ) -> StoredPromise {
        // 3. Let sdp be description.sdp.
        let sdp = &description.sdp;
        // 4.1. Let type be description.type if present, or "offer" if not present and connection.[[SignalingState]] is either "stable", "have-local-offer", or "have-remote-pranswer"; otherwise "answer".
        let r#type = description.r#type.unwrap_or_else(|| match this.signaling_state.get() {
            RTCSignalingState::Stable | RTCSignalingState::HaveLocalOffer | RTCSignalingState::HaveRemotePranswer => {
                RTCSdpType::Offer
            }
            _ => RTCSdpType::Answer,
        });
        // 4.2. If type is "offer", and sdp is not the empty string and not equal to connection.[[LastCreatedOffer]], then return a promise rejected with a newly created InvalidModificationError and abort these steps.
        // 4.3. If type is "answer" or "pranswer", and sdp is not the empty string and not equal to connection.[[LastCreatedAnswer]], then return a promise rejected with a newly created InvalidModificationError and abort these steps.
        // AD-HOC: Accept and expose modified local descriptions. Google Meet relies on this to add simulcast streams
        //         and header extensions.
        // FIXME: The modifications have no effect on what is sent and received, since the backend only applies the
        //        description that it created.
        if sdp.is_empty() && r#type != RTCSdpType::Rollback {
            let generated = if r#type == RTCSdpType::Offer {
                this.create_an_offer(vm)
            } else {
                this.create_an_answer(vm)
            };
            return generated.upon_fulfillment(
                vm,
                SetGeneratedLocalDescription {
                    connection: *this,
                    r#type,
                },
            );
        }
        // 4.6. Return the result of setting the local session description indicated by {type, sdp}.
        this.set_a_local_description(vm, r#type, sdp)
    }

    // FIXME: https://w3c.github.io/webrtc-pc/#set-local-description
    fn set_a_local_description(&self, vm: &Vm, r#type: RTCSdpType, sdp: &Utf16String) -> StoredPromise {
        // The backend requires its last created description, so it only checks that a modified one is well-formed.
        let last_created = if r#type == RTCSdpType::Offer {
            self.last_created_offer.borrow()
        } else {
            self.last_created_answer.borrow()
        };
        let is_modified = r#type != RTCSdpType::Rollback && *sdp != *last_created;
        if is_modified {
            report_modifications_of_local_description(r#type, &last_created, sdp);
        }
        drop(last_created);
        self.is_setting_local_description.set(true);
        let request = messages::SetLocalDescription {
            pc_id: self.pc_id,
            sdp_type: Utf8String::from(r#type.as_str()),
            sdp: if is_modified {
                utf8_string_for_helper(sdp)
            } else {
                Utf8String::from("")
            },
            is_modified,
        };
        let sdp = sdp.clone();
        self.promise_of_request_to_helper(vm, request, move |connection, vm, promise, answer| {
            connection.on_local_description_set(vm, promise, r#type, sdp, answer);
        })
    }

    /// https://w3c.github.io/webrtc-pc/#dom-peerconnection-setremotedescription
    pub(crate) fn set_remote_description<'w>(
        this: &Ref<Self>,
        cx: &mut BrandedCallContext<'w>,
        description: RTCSessionDescriptionInit,
    ) -> WebIdlResult<Promise<'w>> {
        // 1. Let description be the method's first argument.
        // 2. Let connection be the RTCPeerConnection object on which the method was invoked.
        // 3. Return the result of chaining the following steps to connection's operations chain:
        Ok(
            Self::chain_an_operation(this, cx.vm(), Operation::SetRemoteDescription(description))
                .load_as_operation_result(cx),
        )
    }

    fn perform_set_remote_description(&self, vm: &Vm, description: &RTCSessionDescriptionInit) -> StoredPromise {
        // FIXME: 3.1. If description.type is "offer" and is invalid for the current connection.[[SignalingState]] as described in [RFC9429] (section 5.5. and section 5.6.), then run the following sub steps:
        //   FIXME: 3.1.1. Let p be the result of setting the local session description indicated by {type: "rollback"}.
        //   FIXME: 3.1.2. Return the result of reacting to p with a fulfillment step that sets the remote session description description, and abort these steps.
        // 3.2. Return the result of setting the remote session description description.
        // FIXME: https://w3c.github.io/webrtc-pc/#set-remote-description
        self.is_setting_remote_description.set(true);
        let r#type = description.r#type;
        let sdp = description.sdp.clone();
        let sdp_with_mids = match self.pending_local_description.get() {
            Some(offer) if matches!(r#type, RTCSdpType::Answer | RTCSdpType::Pranswer) => {
                with_offered_mids(&sdp, &offer.sdp)
            }
            _ => sdp.clone(),
        };
        let request = messages::SetRemoteDescription {
            pc_id: self.pc_id,
            sdp_type: Utf8String::from(r#type.as_str()),
            sdp: utf8_string_for_helper(&sdp_with_mids),
        };
        self.promise_of_request_to_helper(vm, request, move |connection, vm, promise, answer| {
            connection.on_remote_description_set(vm, promise, r#type, sdp, &sdp_with_mids, answer);
        })
    }

    /// https://w3c.github.io/webrtc-pc/#dom-peerconnection-addicecandidate
    pub(crate) fn add_ice_candidate<'w>(
        this: &Ref<Self>,
        cx: &mut BrandedCallContext<'w>,
        candidate: RTCIceCandidateInit,
    ) -> WebIdlResult<Promise<'w>> {
        // 1. Let candidate be the method's argument.
        // 2. Let connection be the RTCPeerConnection object on which the method was invoked.
        Ok(Self::chain_an_operation(this, cx.vm(), Operation::AddIceCandidate(candidate)).load_as_operation_result(cx))
    }

    fn perform_add_ice_candidate(&self, vm: &Vm, candidate: &RTCIceCandidateInit) -> StoredPromise {
        // FIXME: Check this before the operation is chained.
        // 3. If candidate.candidate is not an empty string and both candidate.sdpMid and candidate.sdpMLineIndex are null, return a promise rejected with a newly created TypeError.
        if !candidate.candidate.is_empty() && candidate.sdp_mid.is_none() && candidate.sdp_m_line_index.is_none() {
            return self.a_promise_rejected_with(
                vm,
                Exception::type_error("addIceCandidate: sdpMid and sdpMLineIndex are both null"),
            );
        }
        // 4. Return the result of chaining the following steps to connection's operations chain:
        // 4.1. If remoteDescription is null return a promise rejected with a newly created InvalidStateError.
        if self.remote_description_value().is_none() {
            return self
                .a_promise_rejected_with(vm, Exception::dom("InvalidStateError", "Remote description is not set"));
        }
        // FIXME: 4.2. If candidate.sdpMid is not null, run the following steps:
        //   FIXME: 4.2.1. If candidate.sdpMid is not equal to the mid of any media description in remoteDescription, return a promise rejected with a newly created OperationError.
        // FIXME: 4.3. Else, if candidate.sdpMLineIndex is not null, run the following steps:
        //   FIXME: 4.3.1. If candidate.sdpMLineIndex is equal to or larger than the number of media descriptions in remoteDescription, return a promise rejected with a newly created OperationError.
        // FIXME: 4.4. If either candidate.sdpMid or candidate.sdpMLineIndex indicate a media description in remoteDescription whose associated transceiver is stopped, return a promise resolved with undefined.
        // FIXME: 4.5. If candidate.usernameFragment is not null, and is not equal to any username fragment present in the corresponding media description of an applied remote description, return a promise rejected with a newly created OperationError.
        // 4.6. Let p be a new promise.
        // 4.7. In parallel, if the candidate is not administratively prohibited, add the ICE candidate candidate as described in [RFC9429] (section 4.1.19.).
        // NB: The helper runs these.
        // 4.8. Return p.
        let request = messages::AddIceCandidate {
            pc_id: self.pc_id,
            candidate: utf8_string_for_helper(&candidate.candidate),
            sdp_mid: candidate.sdp_mid.as_ref().map(utf8_string_for_helper),
            sdp_mline_index: candidate.sdp_m_line_index.map(u32::from),
            ufrag: candidate.username_fragment.as_ref().map(utf8_string_for_helper),
        };
        self.promise_of_request_to_helper(vm, request, Self::on_ice_candidate_added)
    }

    /// https://w3c.github.io/webrtc-pc/#dom-peerconnection-localdescription
    pub(crate) fn local_description(
        &self,
        _: &BrandedCallContext<'_>,
    ) -> WebIdlResult<Option<Ref<RTCSessionDescription>>> {
        // The localDescription attribute MUST return [[PendingLocalDescription]] if not null and otherwise [[CurrentLocalDescription]].
        Ok(self
            .pending_local_description
            .get()
            .or(self.current_local_description.get()))
    }

    /// https://w3c.github.io/webrtc-pc/#dom-peerconnection-currentlocaldesc
    pub(crate) fn current_local_description(
        &self,
        _: &BrandedCallContext<'_>,
    ) -> WebIdlResult<Option<Ref<RTCSessionDescription>>> {
        Ok(self.current_local_description.get())
    }

    /// https://w3c.github.io/webrtc-pc/#dom-peerconnection-pendinglocaldesc
    pub(crate) fn pending_local_description(
        &self,
        _: &BrandedCallContext<'_>,
    ) -> WebIdlResult<Option<Ref<RTCSessionDescription>>> {
        Ok(self.pending_local_description.get())
    }

    fn remote_description_value(&self) -> Option<Ref<RTCSessionDescription>> {
        // The remoteDescription attribute MUST return [[PendingRemoteDescription]] if not null and otherwise [[CurrentRemoteDescription]].
        self.pending_remote_description
            .get()
            .or(self.current_remote_description.get())
    }

    /// https://w3c.github.io/webrtc-pc/#dom-peerconnection-remotedescription
    pub(crate) fn remote_description(
        &self,
        _: &BrandedCallContext<'_>,
    ) -> WebIdlResult<Option<Ref<RTCSessionDescription>>> {
        Ok(self.remote_description_value())
    }

    /// https://w3c.github.io/webrtc-pc/#dom-peerconnection-currentremotedesc
    pub(crate) fn current_remote_description(
        &self,
        _: &BrandedCallContext<'_>,
    ) -> WebIdlResult<Option<Ref<RTCSessionDescription>>> {
        Ok(self.current_remote_description.get())
    }

    /// https://w3c.github.io/webrtc-pc/#dom-peerconnection-pendingremotedesc
    pub(crate) fn pending_remote_description(
        &self,
        _: &BrandedCallContext<'_>,
    ) -> WebIdlResult<Option<Ref<RTCSessionDescription>>> {
        Ok(self.pending_remote_description.get())
    }

    /// https://w3c.github.io/webrtc-pc/#dom-peerconnection-signaling-state
    pub(crate) fn signaling_state(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<RTCSignalingState> {
        Ok(self.signaling_state.get())
    }

    /// https://w3c.github.io/webrtc-pc/#dom-peerconnection-ice-gathering-state
    pub(crate) fn ice_gathering_state(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<RTCIceGatheringState> {
        Ok(self.ice_gathering_state.get())
    }

    /// https://w3c.github.io/webrtc-pc/#dom-peerconnection-ice-connection-state
    pub(crate) fn ice_connection_state(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<RTCIceConnectionState> {
        Ok(self.ice_connection_state.get())
    }

    /// https://w3c.github.io/webrtc-pc/#dom-peerconnection-connection-state
    pub(crate) fn connection_state(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<RTCPeerConnectionState> {
        Ok(self.connection_state.get())
    }

    /// https://w3c.github.io/webrtc-pc/#dom-rtcpeerconnection-sctp
    pub(crate) fn sctp(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<Ref<RTCSctpTransport>>> {
        // FIXME: Return [[SctpTransport]] once a data channel has been negotiated.
        Ok(None)
    }

    /// https://w3c.github.io/webrtc-pc/#dom-rtcpeerconnection-getconfiguration
    pub(crate) fn get_configuration<'vm>(&self, cx: &BrandedCallContext<'vm>) -> WebIdlResult<RTCConfiguration<'vm>> {
        let configuration = self.configuration.borrow();
        Ok(RTCConfiguration {
            ice_servers: configuration.ice_servers.clone(),
            ice_transport_policy: configuration.ice_transport_policy,
            bundle_policy: configuration.bundle_policy,
            rtcp_mux_policy: configuration.rtcp_mux_policy,
            certificates: MarkedVec::new(cx.vm()),
            ice_candidate_pool_size: configuration.ice_candidate_pool_size,
        })
    }

    /// https://w3c.github.io/webrtc-pc/#dom-rtcpeerconnection-setconfiguration
    pub(crate) fn set_configuration(
        &self,
        cx: &BrandedCallContext<'_>,
        configuration: RTCConfiguration<'_>,
    ) -> WebIdlResult<()> {
        let invalid_modification = |message| Err(Exception::dom("InvalidModificationError", message));

        // 2. If connection.[[IsClosed]] is true, throw an InvalidStateError.
        if self.is_closed() {
            return Err(Exception::dom("InvalidStateError", "The peer connection is closed"));
        }

        // 3. Set the configuration specified by configuration.
        // https://w3c.github.io/webrtc-pc/#set-the-configuration
        // 2. If configuration.certificates is set and the set of certificates differs from the ones used when connection
        //    was constructed, throw an InvalidModificationError.
        // NB: Construction rejects custom certificates.
        if !configuration.certificates.is_empty() {
            return invalid_modification("The certificates of a peer connection cannot be changed");
        }
        let configuration = Configuration::from(configuration);
        {
            let current_configuration = self.configuration.borrow();

            // 3. If the value of configuration.bundlePolicy is set and its value differs from the connection's bundle
            //    policy, throw an InvalidModificationError.
            if configuration.bundle_policy != current_configuration.bundle_policy {
                return invalid_modification("The bundle policy of a peer connection cannot be changed");
            }

            // 4. If the value of configuration.rtcpMuxPolicy is set and its value differs from the connection's rtcpMux
            //    policy, throw an InvalidModificationError.
            if configuration.rtcp_mux_policy != current_configuration.rtcp_mux_policy {
                return invalid_modification("The RTCP mux policy of a peer connection cannot be changed");
            }

            // 5. If the value of configuration.iceCandidatePoolSize is set and its value differs from the connection's
            //    previously set iceCandidatePoolSize, and setLocalDescription has already been called, throw an
            //    InvalidModificationError.
            if configuration.ice_candidate_pool_size != current_configuration.ice_candidate_pool_size
                && self.set_local_description_was_called.get()
            {
                return invalid_modification(
                    "The ICE candidate pool size cannot be changed after a local description is set",
                );
            }

            // FIXME: The backend keeps gathering with its initial ICE servers and transport policy. Reject narrowing
            //        the policy to relay, since it would allow candidates the page has forbidden.
            if configuration.ice_transport_policy == RTCIceTransportPolicy::Relay
                && current_configuration.ice_transport_policy != RTCIceTransportPolicy::Relay
            {
                return Err(Exception::dom(
                    "NotSupportedError",
                    "Restricting a peer connection to relayed candidates after it is constructed is not supported",
                ));
            }
        }

        // 6. Let validatedServers be an empty list.
        // 7. If configuration.iceServers is defined, then run the following steps for each element:
        for server in &configuration.ice_servers {
            // 1. Let urls be server.urls.
            // 2. If urls is a string, set urls to a list consisting of just that string.
            let urls = urls_of(server);

            // 3. If urls is empty, throw a "SyntaxError" DOMException.
            if urls.is_empty() {
                return Err(Exception::dom("SyntaxError", "An ICE server needs at least one URL"));
            }

            // 4. For each url in urls, run the validate an ICE server URL algorithm on url.
            // https://w3c.github.io/webrtc-pc/#dfn-validate-an-ice-server-url
            // 6. If scheme name is turn or turns, and either of server.username or server.credential do not exist,
            //    then throw an InvalidAccessError.
            // NB: The backend takes the other steps.
            let is_turn = |url: &Utf16String| {
                let url = String::from_utf16_lossy(&url.to_utf16()).to_ascii_lowercase();
                url.starts_with("turn:") || url.starts_with("turns:")
            };
            if (server.username.is_none() || server.credential.is_none()) && urls.iter().any(is_turn) {
                return Err(Exception::dom(
                    "InvalidAccessError",
                    "A TURN server needs a username and a credential",
                ));
            }
        }

        let Some(helper) = agent::existing_helper() else {
            return Err(Exception::dom("OperationError", "The WebRTC helper is not running"));
        };
        let response = helper.request(messages::SetConfiguration {
            pc_id: self.pc_id,
            configuration: configuration.serialize_for_helper(cx.vm()),
        });
        let Some(response) = response else {
            return Err(Exception::dom(
                "OperationError",
                "WebRTC helper disconnected while setting the configuration",
            ));
        };
        if !response.error.as_bytes().is_empty() {
            return Err(Exception::Dom("SyntaxError", utf16_string_from_helper(&response.error)));
        }

        // 8. Store configuration in the [[Configuration]] internal slot.
        self.configuration.replace(configuration);
        Ok(())
    }

    /// https://w3c.github.io/webrtc-pc/#dom-rtcpeerconnection-restartice
    pub(crate) fn restart_ice(this: &Ref<Self>, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        // FIXME: An offer created after restartIce() and before there is a local description fails with an
        //        OperationError, as the WebRTC process has no ICE agent to restart yet.
        if this.is_closed() {
            return Ok(());
        }
        this.restart_ice.set(true);
        Self::update_negotiation_needed_flag(this);
        Ok(())
    }

    // FIXME: https://w3c.github.io/webrtc-pc/#dfn-update-the-negotiation-needed-flag
    pub(super) fn update_negotiation_needed_flag(this: &Ref<Self>) {
        queue_a_task(Vm::of_this_thread(), TaskSource::Networking, *this, |_, connection| {
            if connection.signaling_state.get() == RTCSignalingState::Stable {
                connection.on_negotiation_needed();
            }
        });
    }

    /// https://w3c.github.io/webrtc-pc/#dfn-collecttransceivers
    fn collect_transceivers<'vm>(&self, vm: &'vm Vm) -> MarkedVec<'vm, Ref<RTCRtpTransceiver>> {
        // 1. Let transceivers be a new sequence consisting of all RTCRtpTransceiver objects in this RTCPeerConnection object's set of transceivers, in insertion order.
        let transceivers = MarkedVec::new(vm);
        transceivers.extend_from_slice(&self.transceivers.borrow());
        // 2. Return transceivers.
        transceivers
    }

    /// https://w3c.github.io/webrtc-pc/#dom-peerconnection-getsenders
    pub(crate) fn get_senders<'vm>(
        &self,
        cx: &BrandedCallContext<'vm>,
    ) -> WebIdlResult<MarkedVec<'vm, Ref<RTCRtpSender>>> {
        // https://w3c.github.io/webrtc-pc/#dfn-collectsenders
        // 1. Let transceivers be the result of executing the CollectTransceivers algorithm.
        // 2. Let senders be a new empty sequence.
        let senders = MarkedVec::new(cx.vm());
        // 3. For each transceiver in transceivers,
        for transceiver in self.transceivers.borrow().iter() {
            // 3.1. If transceiver.[[Stopped]] is false, add transceiver.[[Sender]] to senders.
            if !transceiver.is_stopped() {
                senders.push(transceiver.sender_value());
            }
        }
        // 4. Return senders.
        Ok(senders)
    }

    /// https://w3c.github.io/webrtc-pc/#dom-peerconnection-getreceivers
    pub(crate) fn get_receivers<'vm>(
        &self,
        cx: &BrandedCallContext<'vm>,
    ) -> WebIdlResult<MarkedVec<'vm, Ref<RTCRtpReceiver>>> {
        // 1. Let transceivers be the result of executing the CollectTransceivers algorithm.
        // 2. Let receivers be a new empty sequence.
        let receivers = MarkedVec::new(cx.vm());
        // 3. For each transceiver in transceivers,
        for transceiver in self.transceivers.borrow().iter() {
            // 3.1. If transceiver.[[Stopped]] is false, add transceiver.[[Receiver]] to receivers.
            if !transceiver.is_stopped() {
                receivers.push(transceiver.receiver_value());
            }
        }
        // 4. Return receivers.
        Ok(receivers)
    }

    /// https://w3c.github.io/webrtc-pc/#dom-rtcpeerconnection-gettransceivers
    pub(crate) fn get_transceivers<'vm>(
        &self,
        cx: &BrandedCallContext<'vm>,
    ) -> WebIdlResult<MarkedVec<'vm, Ref<RTCRtpTransceiver>>> {
        Ok(self.collect_transceivers(cx.vm()))
    }

    pub(super) fn transceiver_of_sender(&self, sender: Ref<RTCRtpSender>) -> Option<Ref<RTCRtpTransceiver>> {
        self.find_transceiver(|transceiver| transceiver.sender_value() == sender)
    }

    /// The first transceiver of the connection that matches.
    pub(super) fn find_transceiver(
        &self,
        matches: impl Fn(&RTCRtpTransceiver) -> bool,
    ) -> Option<Ref<RTCRtpTransceiver>> {
        self.transceivers
            .borrow()
            .iter()
            .copied()
            .find(|transceiver| matches(transceiver))
    }

    /// Creates a sender without a track, a receiver and a transceiver of them, for the caller to add to the set of
    /// transceivers. The helper knows the transceiver by the ID, or by that of its sender if there is none.
    pub(super) fn create_transceiver(
        this: &Ref<Self>,
        vm: &Vm,
        kind: MediaStreamTrackKind,
        direction: RTCRtpTransceiverDirection,
        transceiver_id: Option<u64>,
    ) -> Ref<RTCRtpTransceiver> {
        let sender_id = transceiver_id.unwrap_or_else(agent::next_sender_id);
        let sender = RTCRtpSender::create(vm, *this, sender_id, agent::next_ssrc());
        let receiver = RTCRtpReceiver::create(vm, kind);
        RTCRtpTransceiver::create(vm, *this, sender, receiver, direction, kind, sender_id)
    }

    /// https://w3c.github.io/webrtc-pc/#dom-rtcpeerconnection-addtrack
    pub(crate) fn add_track(
        this: &Ref<Self>,
        cx: &BrandedCallContext<'_>,
        track: AnyMediaStreamTrack,
        streams: MarkedVec<'_, Ref<MediaStream>>,
    ) -> WebIdlResult<Ref<RTCRtpSender>> {
        let vm = cx.vm();
        // 1. Let connection be the RTCPeerConnection object on which this method was invoked.
        // 2. Let track be the MediaStreamTrack object indicated by the method's first argument.
        // 3. Let kind be track.kind.
        let kind = track.kind_value();
        // 4. Let streams be a list of MediaStream objects constructed from the method's remaining arguments, or an empty list if the method was called with a single argument.
        // 5. If connection.[[IsClosed]] is true, throw an InvalidStateError.
        if this.is_closed() {
            return Err(Exception::dom("InvalidStateError", "RTCPeerConnection is closed"));
        }
        // 6. Let senders be the result of executing the CollectSenders algorithm. If an RTCRtpSender for track already exists in senders, throw an InvalidAccessError.
        let existing = this.find_transceiver(|transceiver| {
            !transceiver.is_stopped() && transceiver.sender_value().track_value() == Some(track)
        });
        if existing.is_some() {
            return Err(Exception::dom(
                "InvalidAccessError",
                "RTCRtpSender for track already exists",
            ));
        }
        // 7. ...if any RTCRtpSender object in senders matches all the following criteria, let sender be that object, or null otherwise:
        //    - The sender's track is null.
        //    - The transceiver kind of the RTCRtpTransceiver, associated with the sender, matches kind.
        //    - The [[Stopping]] slot of the RTCRtpTransceiver associated with the sender is false.
        //    - The sender has never been used to send. More precisely, the [[CurrentDirection]] slot of the RTCRtpTransceiver associated with the sender has never had a value of "sendrecv" or "sendonly".
        // FIXME: Track [[CurrentDirection]] history; for now we approximate by checking the current value.
        let reusable_transceiver = this.find_transceiver(|transceiver| {
            transceiver.sender_value().track_value().is_none()
                && transceiver.kind() == kind
                && !transceiver.is_stopping()
                && !transceiver
                    .current_direction_value()
                    .is_some_and(RTCRtpTransceiverDirection::sends)
        });
        let sender = if let Some(transceiver) = reusable_transceiver {
            // 8. If sender is not null, run the following steps to use that sender:
            let sender = transceiver.sender_value();
            // 8.1. Set sender.[[SenderTrack]] to track.
            RTCRtpSender::set_track(&sender, Some(track));
            // 8.2. Set sender.[[AssociatedMediaStreamIds]] to an empty set.
            // 8.3. For each stream in streams, add stream.id to [[AssociatedMediaStreamIds]] if it's not already there.
            sender.set_associated_media_streams(&streams.values());
            // 8.4. Let transceiver be the RTCRtpTransceiver associated with sender.
            match transceiver.direction_value() {
                // 8.5. If transceiver.[[Direction]] is "recvonly", set transceiver.[[Direction]] to "sendrecv".
                RTCRtpTransceiverDirection::Recvonly => {
                    transceiver.set_direction_steps(RTCRtpTransceiverDirection::Sendrecv);
                }
                // 8.6. If transceiver.[[Direction]] is "inactive", set transceiver.[[Direction]] to "sendonly".
                RTCRtpTransceiverDirection::Inactive => {
                    transceiver.set_direction_steps(RTCRtpTransceiverDirection::Sendonly);
                }
                _ => {}
            }
            sender
        } else {
            // 9. If sender is null, run the following steps:
            // 9.1. Create an RTCRtpSender with track, kind and streams, and let sender be the result.
            // 9.2. Create an RTCRtpReceiver with kind, and let receiver be the result.
            // 9.3. Create an RTCRtpTransceiver with sender, receiver and an RTCRtpTransceiverDirection value of "sendrecv", and let transceiver be the result.
            let transceiver = Self::create_transceiver(this, vm, kind, RTCRtpTransceiverDirection::Sendrecv, None);
            let sender = transceiver.sender_value();
            RTCRtpSender::set_track(&sender, Some(track));
            sender.set_associated_media_streams(&streams.values());
            // 9.4. Add transceiver to connection's set of transceivers.
            this.transceivers.borrow_mut(vm).push(transceiver);
            sender
        };
        // FIXME: 10. A track could have contents that are inaccessible to the application. ... Silence (audio), black frames (video) or equivalently absent content is sent in place of track content.
        // 11. Update the negotiation-needed flag for connection.
        Self::update_negotiation_needed_flag(this);
        // 12. Return sender.
        Ok(sender)
    }

    /// https://w3c.github.io/webrtc-pc/#dom-rtcpeerconnection-removetrack
    pub(crate) fn remove_track(
        this: &Ref<Self>,
        _: &BrandedCallContext<'_>,
        sender: Ref<RTCRtpSender>,
    ) -> WebIdlResult<()> {
        if this.is_closed() {
            return Err(Exception::dom("InvalidStateError", "RTCPeerConnection is closed"));
        }
        if sender.connection() != *this {
            return Err(Exception::dom(
                "InvalidAccessError",
                "Sender belongs to another connection",
            ));
        }
        if sender.track_value().is_none() {
            return Ok(());
        }
        this.media.stop_sender(sender);
        RTCRtpSender::set_track(&sender, None);
        if let Some(transceiver) = this.transceiver_of_sender(sender) {
            match transceiver.direction_value() {
                RTCRtpTransceiverDirection::Sendrecv => {
                    transceiver.set_direction_steps(RTCRtpTransceiverDirection::Recvonly);
                }
                RTCRtpTransceiverDirection::Sendonly => {
                    transceiver.set_direction_steps(RTCRtpTransceiverDirection::Inactive);
                }
                _ => {}
            }
        }
        Self::update_negotiation_needed_flag(this);
        Ok(())
    }

    /// https://w3c.github.io/webrtc-pc/#dom-rtcpeerconnection-addtransceiver
    pub(crate) fn add_transceiver(
        this: &Ref<Self>,
        cx: &BrandedCallContext<'_>,
        track_or_kind: MediaStreamTrackOrDOMString,
        init: RTCRtpTransceiverInit<'_>,
    ) -> WebIdlResult<Ref<RTCRtpTransceiver>> {
        let vm = cx.vm();
        // 1. Let connection be the RTCPeerConnection object on which the method was invoked.
        // 2. If connection.[[IsClosed]] is true, throw an InvalidStateError.
        if this.is_closed() {
            return Err(Exception::dom("InvalidStateError", "RTCPeerConnection is closed"));
        }
        // 3. Let init be the method's second argument.
        // 4. Let trackOrKind be the method's first argument.
        // 5. If trackOrKind is a kind, then let kind be trackOrKind, and let track be null. Otherwise, let kind be trackOrKind.kind and let track be trackOrKind.
        let (track, kind) = match track_or_kind {
            MediaStreamTrackOrDOMString::MediaStreamTrack(track) => (Some(track), track.kind_value()),
            MediaStreamTrackOrDOMString::DOMString(kind) if kind == *"audio" => (None, MediaStreamTrackKind::Audio),
            MediaStreamTrackOrDOMString::DOMString(kind) if kind == *"video" => (None, MediaStreamTrackKind::Video),
            // 6. If kind is not equal to "audio" or "video", throw a TypeError.
            MediaStreamTrackOrDOMString::DOMString(_) => {
                return Err(Exception::type_error(
                    "addTransceiver: kind must be \"audio\" or \"video\"",
                ));
            }
        };
        // FIXME: 7. Verify that each value in init.sendEncodings conforms to the set of "RTCRtpEncodingParameters dictionary" requirements provided in the send encodings parameters section. If one of the values does not meet these requirements, throw a RangeError.
        // FIXME: 8. ...remaining sendEncodings normalization steps from the spec.
        // FIXME: 9. Let sendEncodings be the value of init.sendEncodings.
        // 10. Let direction be the value of init.direction.
        let direction = init.direction;
        // 11. Create an RTCRtpSender, sender, from track, kind, init.streams, and sendEncodings.
        // 12. Create an RTCRtpReceiver, receiver, from kind.
        // 13. Create an RTCRtpTransceiver, transceiver, from sender, receiver, and direction.
        let transceiver = Self::create_transceiver(this, vm, kind, direction, None);
        let sender = transceiver.sender_value();
        sender.set_associated_media_streams(&init.streams.values());
        // 14. Add transceiver to connection's set of transceivers.
        this.transceivers.borrow_mut(vm).push(transceiver);
        if let Some(helper) = agent::helper() {
            helper.post(messages::AddTransceiver {
                pc_id: this.pc_id,
                transceiver_id: transceiver.transceiver_id(),
                kind: Utf8String::from(match kind {
                    MediaStreamTrackKind::Audio => "audio",
                    MediaStreamTrackKind::Video => "video",
                }),
                direction: Utf8String::from(direction.as_str()),
            });
        }
        // NB: The helper has to know the transceiver before the sender asks to send its track through it.
        RTCRtpSender::set_track(&sender, track);
        // 15. Update the negotiation-needed flag for connection.
        Self::update_negotiation_needed_flag(this);
        // 16. Return transceiver.
        Ok(transceiver)
    }

    /// https://w3c.github.io/webrtc-pc/#dom-peerconnection-createdatachannel
    pub(crate) fn create_data_channel(
        this: &Ref<Self>,
        cx: &BrandedCallContext<'_>,
        label: UsvString,
        options: RTCDataChannelInit,
    ) -> WebIdlResult<Ref<RTCDataChannel>> {
        const MAXIMUM_LENGTH_OF_LABEL_AND_PROTOCOL_IN_BYTES: usize = 65535;

        let vm = cx.vm();
        // 1. Let connection be the RTCPeerConnection object on which the method is invoked.
        // 2. If connection.[[IsClosed]] is true, throw an InvalidStateError.
        if this.is_closed() {
            return Err(Exception::dom("InvalidStateError", "RTCPeerConnection is closed"));
        }
        // 3. Create an RTCDataChannel, channel.
        // NB: The channel is created with the slots that the steps below initialize, once they have checked them.
        // 4. Initialize channel.[[DataChannelLabel]] to the value of the first argument.
        // 5. If the UTF-8 representation of [[DataChannelLabel]] is longer than 65535 bytes, throw a TypeError.
        let label_utf8 = label.to_utf8();
        if label_utf8.len() > MAXIMUM_LENGTH_OF_LABEL_AND_PROTOCOL_IN_BYTES {
            return Err(Exception::type_error("RTCDataChannel label exceeds 65535 bytes"));
        }
        // 6. Let options be the second argument.
        // 7. Initialize channel.[[MaxPacketLifeTime]] to option.maxPacketLifeTime, if present, otherwise null.
        // 8. Initialize channel.[[MaxRetransmits]] to option.maxRetransmits, if present, otherwise null.
        // 9. Initialize channel.[[Ordered]] to option.ordered.
        // 10. Initialize channel.[[DataChannelProtocol]] to option.protocol.
        // 11. If the UTF-8 representation of [[DataChannelProtocol]] is longer than 65535 bytes, throw a TypeError.
        let protocol_utf8 = options.protocol.to_utf8();
        if protocol_utf8.len() > MAXIMUM_LENGTH_OF_LABEL_AND_PROTOCOL_IN_BYTES {
            return Err(Exception::type_error("RTCDataChannel protocol exceeds 65535 bytes"));
        }
        // 12. Initialize channel.[[Negotiated]] to option.negotiated.
        // 13. Initialize channel.[[DataChannelId]] to the value of option.id, if it is present and [[Negotiated]] is true, otherwise null.
        let id = options.id.filter(|_| options.negotiated);
        // 14. If [[Negotiated]] is true and [[DataChannelId]] is null, throw a TypeError.
        if options.negotiated && id.is_none() {
            return Err(Exception::type_error("RTCDataChannel: negotiated=true requires id"));
        }
        // 15. If both [[MaxPacketLifeTime]] and [[MaxRetransmits]] attributes are set (not null), throw a TypeError.
        if options.max_packet_life_time.is_some() && options.max_retransmits.is_some() {
            return Err(Exception::type_error(
                "RTCDataChannel: maxPacketLifeTime and maxRetransmits are mutually exclusive",
            ));
        }
        // FIXME: 16. If a setting, either [[MaxPacketLifeTime]] or [[MaxRetransmits]], has been set to indicate unreliable mode, and that value exceeds the maximum value supported by the user agent, the value MUST be set to the user agents maximum value.
        // 17. If [[DataChannelId]] is equal to 65535, which is greater than the maximum allowed ID of 65534 but still qualifies as an unsigned short, throw a TypeError.
        if options.id == Some(65535) {
            return Err(Exception::type_error("RTCDataChannel id 65535 is reserved"));
        }
        // FIXME: 18. If the [[DataChannelId]] slot is null (due to no ID being passed into createDataChannel, or [[Negotiated]] being false), and the DTLS role of the SCTP transport has already been negotiated, then initialize [[DataChannelId]] to a value generated by the user agent, according to [RFC8832], and skip to the next step. If no available ID could be generated, or if the value of the [[DataChannelId]] slot is being used by an existing RTCDataChannel, throw an OperationError exception.
        // FIXME: 19. Let transport be connection.[[SctpTransport]]. If the [[DataChannelId]] slot is not null, transport is in the "connected" state and [[DataChannelId]] is greater or equal to transport.[[MaxChannels]], throw an OperationError.
        let channel_id = agent::next_channel_id();
        let channel = RTCDataChannel::create(
            vm,
            this.realm,
            RTCDataChannelSlots {
                channel_id,
                label: Utf16String::from(label),
                ordered: options.ordered,
                max_packet_life_time: options.max_packet_life_time,
                max_retransmits: options.max_retransmits,
                protocol: Utf16String::from(options.protocol),
                negotiated: options.negotiated,
                id,
                ready_state: RTCDataChannelState::Connecting,
            },
        );
        // 20. If channel is the first RTCDataChannel created on connection, update the negotiation-needed flag for connection.
        if this.data_channels.borrow().is_empty() {
            Self::update_negotiation_needed_flag(this);
        }
        // 21. Append channel to connection.[[DataChannels]].
        this.data_channels.borrow_mut(vm).push(channel);
        // 22. Return channel and continue the following steps in parallel.
        // 23. Create channel's associated underlying data transport and configure it according to the relevant properties of channel.
        agent::register_data_channel(channel_id, channel);
        if let Some(helper) = agent::helper() {
            helper.post(messages::AddDataChannel {
                pc_id: this.pc_id,
                channel_id,
                label: Utf8String::from(label_utf8),
                ordered: options.ordered,
                max_packet_life_time: options.max_packet_life_time,
                max_retransmits: options.max_retransmits,
                protocol: Utf8String::from(protocol_utf8),
                negotiated: options.negotiated,
                id: options.id,
            });
        }
        Ok(channel)
    }

    /// https://w3c.github.io/webrtc-pc/#widl-RTCPeerConnection-getStats-Promise-RTCStatsReport--MediaStreamTrack-selector
    pub(crate) fn get_stats<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        selector: Option<AnyMediaStreamTrack>,
    ) -> WebIdlResult<Promise<'w>> {
        let vm = cx.vm();
        if selector.is_some() {
            // The backend currently returns connection-wide reports. Do not silently return unrelated statistics when a
            // caller requests a particular track.
            let exception = Exception::dom("NotSupportedError", "Track-scoped RTC statistics are not supported");
            return Ok(self.a_promise_rejected_with(vm, exception).load_as_operation_result(cx));
        }
        if self.is_closed() || agent::existing_helper().is_none() {
            let promise = StoredPromise::create(vm, self.realm);
            let resolved = resolve_promise_with_stats_report(vm, promise, b"{}");
            assert!(resolved, "an empty report is valid");
            return Ok(promise.load_as_operation_result(cx));
        }
        let request = messages::GetStats { pc_id: self.pc_id };
        Ok(self
            .promise_of_request_to_helper(vm, request, Self::on_stats)
            .load_as_operation_result(cx))
    }

    pub(super) fn find_or_create_remote_stream(&self, vm: &Vm, msid: &Utf16String) -> Ref<MediaStream> {
        let existing = self.remote_streams.borrow().get(msid).copied();
        existing.unwrap_or_else(|| {
            let stream = MediaStream::create_with_id(vm, msid.clone());
            self.remote_streams.borrow_mut(vm).insert(msid.clone(), stream);
            stream
        })
    }
}

/// Log modifications ignored by the backend to help diagnose media mismatches.
fn report_modifications_of_local_description(r#type: RTCSdpType, created: &Utf16String, modified: &Utf16String) {
    const MAX_LINES_REPORTED: usize = 16;

    fn lines_of(sdp: &str) -> Vec<&str> {
        sdp.split('\n').map(str::trim).filter(|line| !line.is_empty()).collect()
    }

    // Ignore line reordering.
    fn lines_missing_from<'a>(lines: &[&'a str], other_lines: &[&str]) -> Vec<&'a str> {
        let mut remaining: HashMap<&str, usize> = HashMap::new();
        for line in other_lines {
            *remaining.entry(line).or_default() += 1;
        }
        let mut missing = Vec::new();
        for &line in lines {
            match remaining.get_mut(line) {
                Some(count) if *count > 0 => *count -= 1,
                _ => missing.push(line),
            }
        }
        missing
    }

    let created = String::from_utf16_lossy(&created.to_utf16());
    let modified = String::from_utf16_lossy(&modified.to_utf16());
    let created_lines = lines_of(&created);
    let modified_lines = lines_of(&modified);
    let added = lines_missing_from(&modified_lines, &created_lines);
    let removed = lines_missing_from(&created_lines, &modified_lines);

    ak::dbgln!(
        "RTCPeerConnection: The page set a local {} that it has modified, which has no effect on what is sent and \
         received ({} lines added, {} removed)",
        r#type.as_str(),
        added.len(),
        removed.len()
    );
    for (sign, lines) in [('+', &added), ('-', &removed)] {
        for line in lines.iter().take(MAX_LINES_REPORTED) {
            ak::dbgln!("  {sign} {line}");
        }
        if lines.len() > MAX_LINES_REPORTED {
            ak::dbgln!("  {sign} ... and {} more", lines.len() - MAX_LINES_REPORTED);
        }
    }
}

/// Once the previous operation has ended, https://w3c.github.io/webrtc-pc/#dfn-chain
#[derive(Clone, Copy, Trace)]
struct PerformChainedOperation {
    chained_operation: Gc<EmbedderCell<ChainedOperation>>,
}

impl PromiseSteps for PerformChainedOperation {
    fn fulfilled<'p>(self, cx: &BrandedCallContext<'p>, _: Value<'p>) -> WebIdlResult<Value<'p>> {
        let Self { chained_operation } = self;
        let vm = cx.vm();
        let connection = &chained_operation.connection;
        // NB: The connection may have been closed since the operation was chained.
        let promise = if connection.is_closed() {
            connection.a_promise_rejected_as_the_connection_is_closed(vm)
        } else {
            match &chained_operation.operation {
                Operation::CreateOffer { ice_restart } => {
                    connection.restart_ice.set(connection.restart_ice.get() || *ice_restart);
                    connection.create_an_offer(vm)
                }
                Operation::CreateAnswer => connection.create_an_answer(vm),
                Operation::SetLocalDescription(description) => {
                    RTCPeerConnection::perform_set_local_description(connection, vm, description)
                }
                Operation::SetRemoteDescription(description) => {
                    connection.perform_set_remote_description(vm, description)
                }
                Operation::AddIceCandidate(candidate) => connection.perform_add_ice_candidate(vm, candidate),
            }
        };
        Ok(promise.to_world_value(cx))
    }

    fn rejected<'p>(self, cx: &BrandedCallContext<'p>, reason: Value<'p>) -> WebIdlResult<Value<'p>> {
        self.fulfilled(cx, reason)
    }
}
