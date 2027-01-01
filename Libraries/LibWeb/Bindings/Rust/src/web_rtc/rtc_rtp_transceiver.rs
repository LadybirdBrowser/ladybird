/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! RTCRtpTransceiver, https://w3c.github.io/webrtc-pc/#rtcrtptransceiver-interface
//!
//! NB: The connection that a transceiver belongs to updates it as it negotiates.

use core::cell::{Cell, RefCell};

use ak::Utf16String;
use libipc_rust::wire::Utf8String;
use libjs_rust::api::{MarkedVec, Trace, Vm};
use libwebrtcclient_rust::CodecPreference;
use libwebrtcclient_rust::webrtc_client_server::messages;

use super::agent::{self, utf8_string_for_helper};
use super::rtc_peer_connection::RTCPeerConnection;
use super::rtc_rtp_capabilities::{capabilities_for_receiving, capabilities_for_sending, codec_dictionary_match};
use super::rtc_rtp_receiver::RTCRtpReceiver;
use super::rtc_rtp_sender::{RTCRtpCodec, RTCRtpEncodingParameters, RTCRtpSender};
use crate::bindings::Exception;
use crate::bindings::WebIdlResult;
use crate::bindings::interface::{Ref, Wrappable, allocate, with_temporary_execution_context};
use crate::bindings::promise::{TaskSource, queue_a_task};
use crate::bindings::world::BrandedCallContext;
use crate::media_capture::media_stream::MediaStream;
use crate::media_capture::media_stream_track::MediaStreamTrackKind;

// https://w3c.github.io/webrtc-pc/#dom-rtcrtptransceiverinit
pub(crate) struct RTCRtpTransceiverInit<'vm> {
    pub(crate) direction: RTCRtpTransceiverDirection,
    pub(crate) streams: MarkedVec<'vm, Ref<MediaStream>>,
    #[cfg_attr(
        web_idl_bindings,
        expect(dead_code, reason = "addTransceiver() ignores the encodings")
    )]
    pub(crate) send_encodings: Vec<RTCRtpEncodingParameters>,
}

// https://w3c.github.io/webrtc-pc/#dom-rtcrtptransceiverdirection
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum RTCRtpTransceiverDirection {
    Sendrecv,
    Sendonly,
    Recvonly,
    Inactive,
    Stopped,
}

impl RTCRtpTransceiverDirection {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Sendrecv => "sendrecv",
            Self::Sendonly => "sendonly",
            Self::Recvonly => "recvonly",
            Self::Inactive => "inactive",
            Self::Stopped => "stopped",
        }
    }

    pub(super) fn sends(self) -> bool {
        matches!(self, Self::Sendrecv | Self::Sendonly)
    }

    pub(super) fn receives(self) -> bool {
        matches!(self, Self::Sendrecv | Self::Recvonly)
    }
}

// https://w3c.github.io/webrtc-pc/#rtcrtptransceiver-interface
#[derive(Trace)]
pub(crate) struct RTCRtpTransceiver {
    // [[Connection]]
    connection: Ref<RTCPeerConnection>,

    // [[Mid]]
    #[gc(untraced)]
    mid: RefCell<Option<Utf16String>>,

    // [[Sender]]
    sender: Ref<RTCRtpSender>,

    // [[Receiver]]
    receiver: Ref<RTCRtpReceiver>,

    // [[Direction]]
    #[gc(untraced)]
    direction: Cell<RTCRtpTransceiverDirection>,

    // [[CurrentDirection]]
    #[gc(untraced)]
    current_direction: Cell<Option<RTCRtpTransceiverDirection>>,

    // [[Stopping]]
    #[gc(untraced)]
    stopping: Cell<bool>,

    // [[Stopped]]
    #[gc(untraced)]
    stopped: Cell<bool>,

    // [[Receptive]]
    #[gc(untraced)]
    receptive: Cell<bool>,

    // [[PreferredCodecs]]
    #[gc(untraced)]
    preferred_codecs: RefCell<Vec<RTCRtpCodec>>,

    // https://w3c.github.io/webrtc-pc/#dfn-transceiver-kind
    #[gc(untraced)]
    kind: MediaStreamTrackKind,

    /// The ID under which the WebRTC process knows the transceiver.
    #[gc(untraced)]
    transceiver_id: u64,

    // [[FiredDirection]]
    #[gc(untraced)]
    fired_direction: Cell<Option<RTCRtpTransceiverDirection>>,
}

impl Wrappable for RTCRtpTransceiver {}

impl RTCRtpTransceiver {
    pub(super) fn create(
        vm: &Vm,
        connection: Ref<RTCPeerConnection>,
        sender: Ref<RTCRtpSender>,
        receiver: Ref<RTCRtpReceiver>,
        direction: RTCRtpTransceiverDirection,
        kind: MediaStreamTrackKind,
        transceiver_id: u64,
    ) -> Ref<Self> {
        allocate(vm, |_| Self {
            connection,
            mid: RefCell::new(None),
            sender,
            receiver,
            direction: Cell::new(direction),
            current_direction: Cell::new(None),
            stopping: Cell::new(false),
            stopped: Cell::new(false),
            receptive: Cell::new(false),
            preferred_codecs: RefCell::default(),
            kind,
            transceiver_id,
            fired_direction: Cell::new(None),
        })
    }

    pub(super) fn is_stopping(&self) -> bool {
        self.stopping.get()
    }

    pub(super) fn is_stopped(&self) -> bool {
        self.stopped.get()
    }

    pub(super) fn sender_value(&self) -> Ref<RTCRtpSender> {
        self.sender
    }

    pub(super) fn receiver_value(&self) -> Ref<RTCRtpReceiver> {
        self.receiver
    }

    pub(super) fn kind(&self) -> MediaStreamTrackKind {
        self.kind
    }

    pub(super) fn transceiver_id(&self) -> u64 {
        self.transceiver_id
    }

    pub(super) fn direction_value(&self) -> RTCRtpTransceiverDirection {
        self.direction.get()
    }

    pub(super) fn current_direction_value(&self) -> Option<RTCRtpTransceiverDirection> {
        self.current_direction.get()
    }

    pub(super) fn fired_direction(&self) -> Option<RTCRtpTransceiverDirection> {
        self.fired_direction.get()
    }

    pub(super) fn set_fired_direction(&self, direction: RTCRtpTransceiverDirection) {
        self.fired_direction.set(Some(direction));
    }

    pub(super) fn set_receptive(&self, receptive: bool) {
        if !self.receptive.replace(receptive) && receptive && self.kind == MediaStreamTrackKind::Video {
            RTCRtpReceiver::request_key_frame(self.receiver);
        }
    }

    pub(super) fn is_receptive(&self) -> bool {
        self.receptive.get() && !self.is_stopping()
    }

    pub(super) fn set_mid(&self, mid: Utf16String) {
        self.mid.replace(Some(mid));
    }

    pub(super) fn set_current_direction(&self, direction: RTCRtpTransceiverDirection) {
        self.current_direction.set(Some(direction));
    }

    /// https://w3c.github.io/webrtc-pc/#dom-rtcrtptransceiver-mid
    pub(crate) fn mid(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<Utf16String>> {
        Ok(self.mid.borrow().clone())
    }

    /// https://w3c.github.io/webrtc-pc/#dom-rtcrtptransceiver-sender
    pub(crate) fn sender(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<RTCRtpSender>> {
        Ok(self.sender)
    }

    /// https://w3c.github.io/webrtc-pc/#dom-rtcrtptransceiver-receiver
    pub(crate) fn receiver(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<RTCRtpReceiver>> {
        Ok(self.receiver)
    }

    /// https://w3c.github.io/webrtc-pc/#dom-rtcrtptransceiver-direction
    pub(crate) fn direction(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<RTCRtpTransceiverDirection> {
        Ok(self.direction.get())
    }

    pub(super) fn set_direction_steps(&self, direction: RTCRtpTransceiverDirection) {
        if self.stopping.get() || self.connection.is_closed() || direction == self.direction.get() {
            return;
        }
        self.direction.set(direction);
        if let Some(helper) = agent::existing_helper() {
            helper.post(messages::SetTransceiverDirection {
                pc_id: self.connection.pc_id(),
                transceiver_id: self.sender.sender_id(),
                direction: Utf8String::from(direction.as_str()),
            });
        }
        RTCPeerConnection::update_negotiation_needed_flag(&self.connection);
    }

    /// https://w3c.github.io/webrtc-pc/#dom-rtcrtptransceiver-direction
    pub(crate) fn set_direction(
        &self,
        _: &BrandedCallContext<'_>,
        value: RTCRtpTransceiverDirection,
    ) -> WebIdlResult<()> {
        // FIXME: Throw an InvalidStateError if the connection is closed or the transceiver is stopping, and a TypeError
        //        if the direction is "stopped", rather than ignore the value or take it.
        self.set_direction_steps(value);
        Ok(())
    }

    /// https://w3c.github.io/webrtc-pc/#dom-rtcrtptransceiver-currentdirection
    pub(crate) fn current_direction(
        &self,
        _: &BrandedCallContext<'_>,
    ) -> WebIdlResult<Option<RTCRtpTransceiverDirection>> {
        Ok(self.current_direction.get())
    }

    /// https://w3c.github.io/webrtc-pc/#dom-rtcrtptransceiver-stop
    pub(crate) fn stop(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        // 1. Let transceiver be the RTCRtpTransceiver object on which the method is invoked.
        // 2. Let connection be the RTCPeerConnection object associated with transceiver.
        let connection = self.connection;

        // 3. If connection.[[IsClosed]] is true, throw an InvalidStateError.
        if connection.is_closed() {
            return Err(Exception::dom("InvalidStateError", "RTCPeerConnection is closed"));
        }

        // 4. If transceiver.[[Stopping]] is true, abort these steps.
        if self.stopping.get() {
            return Ok(());
        }

        // 5. Stop sending and receiving with transceiver.
        self.stop_sending_and_receiving(false);

        // 6. Update the negotiation-needed flag for connection.
        RTCPeerConnection::update_negotiation_needed_flag(&connection);
        Ok(())
    }

    /// https://w3c.github.io/webrtc-pc/#dom-rtcrtptransceiver-setcodecpreferences
    pub(crate) fn set_codec_preferences(
        &self,
        _: &BrandedCallContext<'_>,
        codecs: Vec<RTCRtpCodec>,
    ) -> WebIdlResult<()> {
        // 1. Let transceiver be the RTCRtpTransceiver object this method was invoked on.
        // 2. Let codecs be the first argument.

        // 3. If codecs is an empty list, set transceiver.[[PreferredCodecs]] to codecs and abort these steps.
        if codecs.is_empty() {
            self.preferred_codecs.replace(codecs);
            self.send_codec_preferences();
            return Ok(());
        }

        // 4. Remove any duplicate values in codecs, ensuring that the first occurrence of each value remains in place.
        let mut unique_codecs: Vec<RTCRtpCodec> = Vec::new();
        for codec in codecs {
            if !unique_codecs.iter().any(|other| codec_dictionary_match(&codec, other)) {
                unique_codecs.push(codec);
            }
        }

        // 5. Let kind be the transceiver's transceiver kind.
        let kind = match self.kind {
            MediaStreamTrackKind::Audio => Utf16String::from_ascii(b"audio"),
            MediaStreamTrackKind::Video => Utf16String::from_ascii(b"video"),
        };

        // 6. Let codecCapabilities be the union of RTCRtpSender.getCapabilities(kind).codecs and
        //    RTCRtpReceiver.getCapabilities(kind).codecs.
        let codec_capabilities: Vec<RTCRtpCodec> = [capabilities_for_sending(&kind), capabilities_for_receiving(&kind)]
            .into_iter()
            .flatten()
            .flat_map(|capabilities| capabilities.codecs)
            .collect();

        // 7. For each codec in codecs,
        for codec in &mut unique_codecs {
            // 1. If codec does not match any codec in codecCapabilities, throw InvalidModificationError.
            let Some(capability) = codec_capabilities
                .iter()
                .find(|capability| codec_dictionary_match(codec, capability))
            else {
                return Err(Exception::dom(
                    "InvalidModificationError",
                    "Codec is not one that can be sent or received",
                ));
            };
            *codec = capability.clone();
        }

        // 8. If codecs only contains entries for RTX, RED, FEC or Comfort Noise or is an empty set, throw
        //    InvalidModificationError. This ensures that we always have something to offer, regardless of
        //    transceiver.direction.
        let carries_media = |codec: &RTCRtpCodec| {
            let mime_type = String::from_utf16_lossy(&codec.mime_type.to_utf16()).to_ascii_lowercase();
            !["/rtx", "/red", "/ulpfec", "/flexfec-03", "/cn"]
                .into_iter()
                .any(|subtype| mime_type.ends_with(subtype))
        };
        if !unique_codecs.iter().any(carries_media) {
            return Err(Exception::dom(
                "InvalidModificationError",
                "Codec preferences leave nothing to send or receive media with",
            ));
        }

        // 9. Set transceiver.[[PreferredCodecs]] to codecs.
        self.preferred_codecs.replace(unique_codecs);
        self.send_codec_preferences();
        Ok(())
    }

    /// Tells the WebRTC process about [[PreferredCodecs]].
    fn send_codec_preferences(&self) {
        let Some(helper) = agent::existing_helper() else {
            return;
        };
        let codecs = self
            .preferred_codecs
            .borrow()
            .iter()
            .map(|codec| CodecPreference {
                mime_type: utf8_string_for_helper(&codec.mime_type),
                clock_rate: codec.clock_rate,
                channels: codec.channels,
                sdp_fmtp_line: codec.sdp_fmtp_line.as_ref().map(utf8_string_for_helper),
            })
            .collect();
        helper.post(messages::SetCodecPreferences {
            pc_id: self.connection.pc_id(),
            transceiver_id: self.transceiver_id,
            codecs,
        });
    }

    /// https://w3c.github.io/webrtc-pc/#stop-sending-and-receiving
    fn stop_sending_and_receiving(&self, disappear: bool) {
        // 1. Let sender be transceiver.[[Sender]].
        let sender = self.sender;

        // 2. Let receiver be transceiver.[[Receiver]].
        let receiver = self.receiver;

        self.connection.media().stop_sender(sender);
        if let Some(helper) = agent::existing_helper() {
            helper.post(messages::StopTransceiver {
                pc_id: self.connection.pc_id(),
                transceiver_id: sender.sender_id(),
            });
        }

        // FIXME: 4. In parallel, stop receiving media with receiver.

        // 5. If disappear is false, execute the steps for receiver.[[ReceiverTrack]] to be ended. This fires an event.
        if !disappear {
            queue_a_task(
                Vm::of_this_thread(),
                TaskSource::Networking,
                (self.connection, receiver),
                |_, (connection, receiver)| {
                    with_temporary_execution_context(connection.realm(), || receiver.track_value().end());
                },
            );
        }

        // 6. Set transceiver.[[Direction]] to "inactive".
        self.direction.set(RTCRtpTransceiverDirection::Inactive);

        // 7. Set transceiver.[[Stopping]] to true.
        self.stopping.set(true);
    }

    /// https://w3c.github.io/webrtc-pc/#stop-the-rtcrtptransceiver
    pub(super) fn stop_the_transceiver(&self, disappear: bool) {
        // 1. If transceiver.[[Stopping]] is false, stop sending and receiving with transceiver and disappear.
        if !self.stopping.get() {
            self.stop_sending_and_receiving(disappear);
        }

        // 2. Set transceiver.[[Stopped]] to true.
        self.stopped.set(true);

        // 3. Set transceiver.[[Receptive]] to false.
        self.receptive.set(false);

        // 4. Set transceiver.[[CurrentDirection]] to null.
        self.current_direction.set(None);
    }
}
