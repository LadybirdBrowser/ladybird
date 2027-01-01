/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What a peer connection does with what the WebRTC helper reports about it.
//!
//! None of this is called from script, so whatever settles a promise, fires an event or creates an object does so in a
//! temporary execution context of the connection's realm.

use core::cell::RefCell;

use ak::Utf16String;
use libipc_rust::wire::Utf8String;
use libjs_rust::api::Vm;
use libwebrtcclient_rust::TransceiverState;
use libwebrtcclient_rust::webrtc_client_client::messages;
use libwebrtcclient_rust::webrtc_client_server::messages::{
    AddIceCandidateResponse, CreateAnswerResponse, CreateOfferResponse, GetStatsResponse, SetLocalDescriptionResponse,
    SetRemoteDescriptionResponse,
};

use super::agent::{self, utf16_string_from_helper};
use super::remote_tracks::RemoteTrackChanges;
use super::rtc_data_channel::{RTCDataChannel, RTCDataChannelSlots, RTCDataChannelState};
use super::rtc_data_channel_event::{RTCDataChannelEvent, RTCDataChannelEventInit};
use super::rtc_ice_candidate::{RTCIceCandidate, RTCIceCandidateInit};
use super::rtc_peer_connection::{
    RTCIceConnectionState, RTCIceGatheringState, RTCPeerConnection, RTCPeerConnectionState, RTCSignalingState,
};
use super::rtc_peer_connection_ice_event::{RTCPeerConnectionIceEvent, RTCPeerConnectionIceEventInit};
use super::rtc_rtp_transceiver::RTCRtpTransceiverDirection;
use super::rtc_session_description::{
    RTCSdpType, RTCSessionDescription, resolve_promise_with_session_description_init,
};
use super::rtc_stats_report::resolve_promise_with_stats_report;
use crate::bindings::Exception;
use crate::bindings::interface::{Ref, with_temporary_execution_context};
use crate::bindings::world::{StoredPromise, Value};
use crate::dom::event::EventInit;
use crate::media_capture::media_stream_track::MediaStreamTrackKind;

/// An event about ICE that has to wait until the local description it follows from is set.
pub(super) enum HeldIceEvent {
    GatheringState(RTCIceGatheringState),
    Candidate(messages::OnIceCandidate),
}

fn parse_signaling_state(state: &[u8]) -> Option<RTCSignalingState> {
    match state {
        b"stable" => Some(RTCSignalingState::Stable),
        b"have-local-offer" | b"havelocaloffer" => Some(RTCSignalingState::HaveLocalOffer),
        b"have-remote-offer" | b"haveremoteoffer" => Some(RTCSignalingState::HaveRemoteOffer),
        b"have-local-pranswer" | b"havelocalpranswer" => Some(RTCSignalingState::HaveLocalPranswer),
        b"have-remote-pranswer" | b"haveremotepranswer" => Some(RTCSignalingState::HaveRemotePranswer),
        b"closed" => Some(RTCSignalingState::Closed),
        _ => None,
    }
}

fn parse_connection_state(state: &[u8]) -> Option<RTCPeerConnectionState> {
    match state {
        b"new" => Some(RTCPeerConnectionState::New),
        b"connecting" => Some(RTCPeerConnectionState::Connecting),
        b"connected" => Some(RTCPeerConnectionState::Connected),
        b"disconnected" => Some(RTCPeerConnectionState::Disconnected),
        b"failed" => Some(RTCPeerConnectionState::Failed),
        b"closed" => Some(RTCPeerConnectionState::Closed),
        _ => None,
    }
}

fn parse_ice_gathering_state(state: &[u8]) -> Option<RTCIceGatheringState> {
    match state {
        b"new" => Some(RTCIceGatheringState::New),
        b"gathering" => Some(RTCIceGatheringState::Gathering),
        b"complete" => Some(RTCIceGatheringState::Complete),
        _ => None,
    }
}

fn parse_ice_connection_state(state: &[u8]) -> Option<RTCIceConnectionState> {
    match state {
        b"new" => Some(RTCIceConnectionState::New),
        b"checking" => Some(RTCIceConnectionState::Checking),
        b"connected" => Some(RTCIceConnectionState::Connected),
        b"completed" => Some(RTCIceConnectionState::Completed),
        b"disconnected" => Some(RTCIceConnectionState::Disconnected),
        b"failed" => Some(RTCIceConnectionState::Failed),
        b"closed" => Some(RTCIceConnectionState::Closed),
        _ => None,
    }
}

fn parse_sdp_type(r#type: &[u8]) -> RTCSdpType {
    match r#type {
        b"answer" => RTCSdpType::Answer,
        b"pranswer" => RTCSdpType::Pranswer,
        b"rollback" => RTCSdpType::Rollback,
        _ => RTCSdpType::Offer,
    }
}

fn operation_error(message: &Utf8String) -> Exception {
    Exception::Dom("OperationError", utf16_string_from_helper(message))
}

fn helper_disconnected_error() -> Exception {
    Exception::dom("OperationError", "WebRTC helper disconnected")
}

/// The answer of the helper to a request, unless it gave none or answered with an error.
fn successful_answer<Answer>(
    answer: Option<Answer>,
    error: impl FnOnce(&Answer) -> Option<&Utf8String>,
) -> Result<Answer, Exception> {
    let answer = answer.ok_or_else(helper_disconnected_error)?;
    match error(&answer) {
        Some(error) => Err(operation_error(error)),
        None => Ok(answer),
    }
}

impl RTCPeerConnection {
    pub(super) fn on_helper_died(&self, vm: &Vm) {
        with_temporary_execution_context(self.realm(), || {
            for promise in self.take_promises_of_all_requests(vm).values().iter() {
                promise.reject_with_exception(vm, helper_disconnected_error());
            }
            self.close_the_connection(vm, false);
            self.fire_simple_event("connectionstatechange");
        });
    }

    pub(super) fn on_stats(&self, vm: &Vm, promise: StoredPromise, answer: Option<GetStatsResponse>) {
        let answer = successful_answer(answer, |answer| {
            Some(&answer.error).filter(|error| !error.as_bytes().is_empty())
        });
        with_temporary_execution_context(self.realm(), || match answer {
            Err(exception) => promise.reject_with_exception(vm, exception),
            Ok(answer) => {
                if !resolve_promise_with_stats_report(vm, promise, answer.reports.as_bytes()) {
                    promise
                        .reject_with_exception(vm, Exception::dom("OperationError", "Invalid RTC statistics report"));
                }
            }
        });
    }

    pub(super) fn on_signaling_state(&self, state: &[u8]) {
        if self.is_closed() {
            return;
        }
        let Some(state) = parse_signaling_state(state) else {
            return;
        };
        // https://w3c.github.io/webrtc-pc/#set-description
        // The helper reports the state change early. Defer it so signalingstatechange handlers see the new description.
        if self.is_setting_local_description.get() || self.is_setting_remote_description.get() {
            self.held_signaling_state.set(Some(state));
            return;
        }
        self.signaling_state.set(state);
        with_temporary_execution_context(self.realm(), || self.fire_simple_event("signalingstatechange"));
    }

    fn apply_held_signaling_state(&self) {
        let Some(state) = self.held_signaling_state.take() else {
            return;
        };
        if self.is_closed() || state == self.signaling_state.get() {
            return;
        }
        self.signaling_state.set(state);
        self.fire_simple_event("signalingstatechange");
    }

    pub(super) fn on_connection_state(&self, state: &[u8]) {
        if self.is_closed() {
            return;
        }
        let Some(state) = parse_connection_state(state) else {
            return;
        };
        self.connection_state.set(state);
        // Nothing that was sent before now went anywhere, and video can only be decoded from a key frame on.
        if state == RTCPeerConnectionState::Connected {
            self.media().request_key_frames_for_all_outgoing_video();
        }
        with_temporary_execution_context(self.realm(), || self.fire_simple_event("connectionstatechange"));
    }

    pub(super) fn on_ice_gathering_state(&self, state: &[u8]) {
        if let Some(state) = parse_ice_gathering_state(state) {
            self.take_on_ice_gathering_state(state);
        }
    }

    fn take_on_ice_gathering_state(&self, state: RTCIceGatheringState) {
        if self.is_closed() {
            return;
        }
        // Gathering starts as the local description is set; see on_ice_candidate().
        if self.is_setting_local_description.get() {
            self.held_ice_events
                .borrow_mut()
                .push(HeldIceEvent::GatheringState(state));
            return;
        }
        self.ice_gathering_state.set(state);
        with_temporary_execution_context(self.realm(), || self.fire_simple_event("icegatheringstatechange"));
    }

    pub(super) fn on_ice_connection_state(&self, state: &[u8]) {
        if self.is_closed() {
            return;
        }
        let Some(state) = parse_ice_connection_state(state) else {
            return;
        };
        self.ice_connection_state.set(state);
        with_temporary_execution_context(self.realm(), || self.fire_simple_event("iceconnectionstatechange"));
    }

    pub(super) fn on_ice_candidate(&self, vm: &Vm, message: messages::OnIceCandidate) {
        if self.is_closed() {
            return;
        }
        // webrtc-rs gathers while it sets the local description, so its candidates can reach us before the result. The
        // page must only see them once setLocalDescription() has resolved, or it may have nowhere to send them yet: a
        // peer without a remote description rejects them.
        // https://w3c.github.io/webrtc-pc/#dom-peerconnection-setlocaldescription
        if self.is_setting_local_description.get() {
            self.held_ice_events.borrow_mut().push(HeldIceEvent::Candidate(message));
            return;
        }
        with_temporary_execution_context(self.realm(), || {
            let candidate = message.candidate.as_ref().map(|candidate| {
                RTCIceCandidate::create(
                    vm,
                    RTCIceCandidateInit {
                        candidate: utf16_string_from_helper(candidate),
                        sdp_mid: message.sdp_mid.as_ref().map(utf16_string_from_helper),
                        #[expect(
                            clippy::cast_possible_truncation,
                            reason = "a description has fewer media descriptions"
                        )]
                        sdp_m_line_index: message.sdp_mline_index.map(|index| index as u16),
                        username_fragment: None,
                    },
                )
            });
            self.dispatch_event(RTCPeerConnectionIceEvent::create(
                vm,
                &Utf16String::from_ascii(b"icecandidate"),
                RTCPeerConnectionIceEventInit {
                    parent: EventInit::default(),
                    candidate,
                    url: None,
                },
            ));
        });
    }

    pub(super) fn on_ice_candidate_error(&self) {
        // FIXME: dispatch an RTCPeerConnectionIceErrorEvent with the right fields.
        with_temporary_execution_context(self.realm(), || self.fire_simple_event("icecandidateerror"));
    }

    pub(super) fn on_negotiation_needed(&self) {
        if self.is_closed() {
            return;
        }
        with_temporary_execution_context(self.realm(), || self.fire_simple_event("negotiationneeded"));
    }

    pub(super) fn on_remote_track_added(this: &Ref<Self>, vm: &Vm, message: &messages::OnTrack) {
        with_temporary_execution_context(this.realm(), || {
            let kind = if message.kind.as_bytes() == b"video" {
                MediaStreamTrackKind::Video
            } else {
                MediaStreamTrackKind::Audio
            };
            let transceiver_id = message.transceiver_id;

            // The backend tells us which transceiver the track arrived on: one of ours, or one that a remote
            // description made, which we know by the id the backend gave it from then on. Without an id, match a
            // transceiver of matching kind whose [[FiredDirection]] hasn't already been set to a receive direction, and
            // synthesize one if the remote surprised us with a track we never asked for.
            // (Spec: this matching is normally done by "apply a remote description"; we get a pre-matched track via
            //  IPC, so we approximate the same selection here.)
            let transceiver = this.find_transceiver(|transceiver| {
                if transceiver.kind() != kind || transceiver.is_stopped() {
                    return false;
                }
                if transceiver_id != 0 {
                    return transceiver.transceiver_id() == transceiver_id;
                }
                !transceiver
                    .fired_direction()
                    .is_some_and(RTCRtpTransceiverDirection::receives)
            });
            let transceiver = transceiver.unwrap_or_else(|| {
                let direction = RTCRtpTransceiverDirection::Recvonly;
                let transceiver = Self::create_transceiver(this, vm, kind, direction, Some(transceiver_id));
                let state = this.states_of_unknown_transceivers.borrow_mut().remove(&transceiver_id);
                if let Some(state) = state {
                    transceiver.apply_state(&state);
                }
                this.transceivers.borrow_mut(vm).push(transceiver);
                transceiver
            });

            let receiver = transceiver.receiver_value();
            this.media().start_receiving(message.receiver_id, receiver);

            // Drive the spec's "process remote tracks" algorithm. The IPC only signals new tracks here, so direction is
            // recvonly.
            let msids: Vec<_> = message.stream_ids.iter().map(utf16_string_from_helper).collect();
            let changes = RemoteTrackChanges::new(vm);
            changes.process_remote_tracks(*this, transceiver, RTCRtpTransceiverDirection::Recvonly, &msids);
            changes.apply(*this);

            // The backend only tells us of a track once media has arrived for it, which is when a receiver's track
            // stops being muted.
            receiver.track_value().set_muted(false);
        });
    }

    /// The remote end has stopped sending what a receiver was receiving, as a remote description said it would: the
    /// receiver's media description is inactive now, or names another source.
    pub(super) fn on_remote_track_ended(this: &Ref<Self>, vm: &Vm, receiver_id: u64) {
        if this.is_closed() {
            return;
        }
        with_temporary_execution_context(this.realm(), || {
            let Some(receiver) = this.media().stop_receiving(receiver_id) else {
                return;
            };
            let transceiver = this.find_transceiver(|transceiver| transceiver.receiver_value() == receiver);
            let Some(transceiver) = transceiver.filter(|transceiver| !transceiver.is_stopped()) else {
                return;
            };

            // The track isn't over: its transceiver may be given something else to receive, which the track then
            // carries. This is what applying the remote description does for a media description that stops sending, in
            // https://w3c.github.io/webrtc-pc/#set-the-session-description.
            // FIXME: Do this when the description is applied, going by what it says, rather than when the backend
            //        notices. A media description that goes inactive without dropping its source isn't noticed at all.
            let changes = RemoteTrackChanges::new(vm);
            changes.process_remote_tracks(*this, transceiver, RTCRtpTransceiverDirection::Inactive, &[]);
            changes.apply(*this);
        });
    }

    pub(super) fn on_offer_created(&self, vm: &Vm, promise: StoredPromise, answer: Option<CreateOfferResponse>) {
        let offer = successful_answer(answer, |offer| offer.error.as_ref());
        let offer = offer.map(|offer| (offer.sdp_type, offer.sdp, offer.transceivers));
        self.settle_with_created_description(vm, promise, offer, &self.last_created_offer);
    }

    pub(super) fn on_answer_created(&self, vm: &Vm, promise: StoredPromise, answer: Option<CreateAnswerResponse>) {
        let answer = successful_answer(answer, |answer| answer.error.as_ref());
        let answer = answer.map(|answer| (answer.sdp_type, answer.sdp, answer.transceivers));
        self.settle_with_created_description(vm, promise, answer, &self.last_created_answer);
    }

    // https://www.rfc-editor.org/rfc/rfc9429#section-5.2.1
    fn with_sender_streams(&self, sdp: &Utf8String, states: &[TransceiverState]) -> Utf16String {
        let text = String::from_utf8_lossy(sdp.as_bytes());
        let lines: Vec<_> = text.lines().collect();
        let mut result = String::with_capacity(text.len());
        for section in lines.chunk_by(|_, next| !next.starts_with("m=")) {
            let sender = section
                .iter()
                .find_map(|line| line.strip_prefix("a=mid:"))
                .and_then(|mid| {
                    states
                        .iter()
                        .find(|state| state.mid.as_ref().is_some_and(|id| id.as_bytes() == mid.as_bytes()))
                })
                .and_then(|state| self.find_transceiver(|t| t.transceiver_id() == state.transceiver_id))
                .map(|t| t.sender_value());
            let Some(sender) = sender else {
                for line in section {
                    result.push_str(line);
                    result.push_str("\r\n");
                }
                continue;
            };
            let mut ids = sender.stream_ids();
            if ids.is_empty() {
                ids.push("-".into());
            }
            // AD-HOC: JSEP omits appdata, but the RTP backend uses it to identify the track.
            let track_id = section
                .iter()
                .find_map(|line| line.strip_prefix("a=msid:")?.split_ascii_whitespace().nth(1));
            for &line in section {
                if line.starts_with("a=msid:") {
                    continue;
                }
                if let Some((ssrc, attribute)) = line.strip_prefix("a=ssrc:").and_then(|value| value.split_once(' ')) {
                    if let Some(track_id) = track_id
                        && attribute.starts_with("msid:")
                    {
                        result.push_str(&format!("a=ssrc:{ssrc} msid:{} {track_id}\r\n", ids[0]));
                        continue;
                    }
                    if attribute.starts_with("mslabel:") {
                        result.push_str(&format!("a=ssrc:{ssrc} mslabel:{}\r\n", ids[0]));
                        continue;
                    }
                }
                result.push_str(line);
                result.push_str("\r\n");
            }
            if let Some(track_id) = track_id
                && !section.contains(&"a=recvonly")
                && !section.contains(&"a=inactive")
            {
                for id in ids {
                    result.push_str(&format!("a=msid:{id} {track_id}\r\n"));
                }
            }
        }
        Utf16String::from_utf8(&result)
    }

    fn settle_with_created_description(
        &self,
        vm: &Vm,
        promise: StoredPromise,
        type_and_sdp: Result<(Utf8String, Utf8String, Vec<TransceiverState>), Exception>,
        last_created: &RefCell<Utf16String>,
    ) {
        with_temporary_execution_context(self.realm(), || match type_and_sdp {
            Err(exception) => promise.reject_with_exception(vm, exception),
            Ok((r#type, sdp, states)) => {
                let sdp = self.with_sender_streams(&sdp, &states);
                last_created.replace(sdp.clone());
                resolve_promise_with_session_description_init(vm, promise, parse_sdp_type(r#type.as_bytes()), &sdp);
            }
        });
    }

    fn update_transceivers(&self, states: Vec<TransceiverState>) {
        for state in states {
            match self.find_transceiver(|transceiver| transceiver.transceiver_id() == state.transceiver_id) {
                None => {
                    self.states_of_unknown_transceivers
                        .borrow_mut()
                        .insert(state.transceiver_id, state);
                }
                Some(transceiver) if transceiver.is_stopped() => {}
                Some(transceiver) => transceiver.apply_state(&state),
            }
        }
    }

    pub(super) fn on_local_description_set(
        &self,
        vm: &Vm,
        promise: StoredPromise,
        r#type: RTCSdpType,
        sdp: Utf16String,
        answer: Option<SetLocalDescriptionResponse>,
    ) {
        self.is_setting_local_description.set(false);
        let transceivers = successful_answer(answer, |answer| answer.error.as_ref()).map(|answer| answer.transceivers);
        self.settle_description(vm, promise, r#type, sdp, true, transceivers);

        // The page has seen the description by now, along with whatever its promise's reactions did with it, so the
        // candidates gathered for it can follow.
        if !self.is_setting_local_description.get() {
            for event in self.held_ice_events.take() {
                match event {
                    HeldIceEvent::GatheringState(state) => self.take_on_ice_gathering_state(state),
                    HeldIceEvent::Candidate(message) => self.on_ice_candidate(vm, message),
                }
            }
        }
    }

    pub(super) fn on_remote_description_set(
        &self,
        vm: &Vm,
        promise: StoredPromise,
        r#type: RTCSdpType,
        sdp: Utf16String,
        answer: Option<SetRemoteDescriptionResponse>,
    ) {
        self.is_setting_remote_description.set(false);
        let transceivers = successful_answer(answer, |answer| answer.error.as_ref()).map(|answer| answer.transceivers);
        self.settle_description(vm, promise, r#type, sdp, false, transceivers);
    }

    fn settle_description(
        &self,
        vm: &Vm,
        promise: StoredPromise,
        r#type: RTCSdpType,
        sdp: Utf16String,
        is_local: bool,
        transceivers: Result<Vec<TransceiverState>, Exception>,
    ) {
        with_temporary_execution_context(self.realm(), || match transceivers {
            Err(exception) => {
                self.apply_held_signaling_state();
                promise.reject_with_exception(vm, exception);
            }
            Ok(transceivers) => {
                self.update_transceivers(transceivers);
                let description = RTCSessionDescription::create(vm, r#type, sdp);
                self.take_on_description(description, r#type, is_local);
                self.apply_held_signaling_state();
                promise.resolve(vm, Value::UNDEFINED);
            }
        });
    }

    fn take_on_description(&self, description: Ref<RTCSessionDescription>, r#type: RTCSdpType, is_local: bool) {
        match r#type {
            RTCSdpType::Offer | RTCSdpType::Pranswer => {
                let pending_description = if is_local {
                    &self.pending_local_description
                } else {
                    &self.pending_remote_description
                };
                pending_description.set(Some(description));
            }
            RTCSdpType::Answer => {
                if is_local {
                    self.current_local_description.set(Some(description));
                    self.current_remote_description
                        .set(self.pending_remote_description.get());
                } else {
                    self.current_remote_description.set(Some(description));
                    self.current_local_description.set(self.pending_local_description.get());
                }
                self.pending_local_description.set(None);
                self.pending_remote_description.set(None);
                self.restart_ice.set(false);
            }
            RTCSdpType::Rollback => {
                self.pending_local_description.set(None);
                self.pending_remote_description.set(None);
            }
        }
    }

    pub(super) fn on_ice_candidate_added(
        &self,
        vm: &Vm,
        promise: StoredPromise,
        answer: Option<AddIceCandidateResponse>,
    ) {
        let answer = successful_answer(answer, |answer| answer.error.as_ref());
        with_temporary_execution_context(self.realm(), || match answer {
            Err(exception) => promise.reject_with_exception(vm, exception),
            Ok(_) => promise.resolve(vm, Value::UNDEFINED),
        });
    }

    pub(super) fn on_remote_data_channel(&self, vm: &Vm, message: messages::OnDataChannel) {
        if self.is_closed() {
            return;
        }
        with_temporary_execution_context(self.realm(), || {
            let channel = RTCDataChannel::create(
                vm,
                self.realm(),
                RTCDataChannelSlots {
                    channel_id: message.channel_id,
                    label: utf16_string_from_helper(&message.label),
                    ordered: message.ordered,
                    max_packet_life_time: message.max_packet_life_time,
                    max_retransmits: message.max_retransmits,
                    protocol: utf16_string_from_helper(&message.protocol),
                    negotiated: message.negotiated,
                    id: message.id,
                    ready_state: RTCDataChannelState::Open,
                },
            );
            self.data_channels.borrow_mut(vm).push(channel);
            agent::register_data_channel(message.channel_id, channel);
            self.dispatch_event(RTCDataChannelEvent::create(
                vm,
                &Utf16String::from_ascii(b"datachannel"),
                RTCDataChannelEventInit {
                    parent: EventInit::default(),
                    channel,
                },
            ));
        });
    }
}
