/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! RTCRtpTransceiver, https://w3c.github.io/webrtc-pc/#rtcrtptransceiver-interface
//!
//! NB: The connection that a transceiver belongs to updates it as it negotiates, see WebRTC/RTCPeerConnection.cpp.

use core::cell::{Cell, RefCell};
use core::ffi::c_void;

use ak::Utf16String;
use libjs_rust::api::{MarkedVec, Trace, Vm};

use super::rtc_peer_connection::CppPeerConnection;
use super::rtc_rtp_capabilities::{capabilities_for_receiving, capabilities_for_sending, codec_dictionary_match};
use super::rtc_rtp_receiver::RTCRtpReceiver;
use super::rtc_rtp_sender::{RTCRtpCodec, RTCRtpEncodingParameters, RTCRtpSender};
use crate::bindings::WebIdlResult;
use crate::bindings::cpp_cell::{LentCppCell, cpp_class};
use crate::bindings::dom_node::dom_exception;
use crate::bindings::interface::{InterfaceCell, Ref, Wrappable, allocate, cell_into_abi};
use crate::bindings::world::BrandedCallContext;
use crate::media_capture::media_stream::MediaStream;
use crate::media_capture::media_stream_track::MediaStreamTrackKind;

/// A codec that the WebRTC process is told to prefer, as C++ reads it.
#[repr(C)]
struct CodecPreference<'a> {
    /// A lent Utf16String.
    mime_type: usize,
    clock_rate: u32,
    /// Negative if the codec has no channels.
    channels: i32,
    /// A lent Utf16String, or 0 if the codec has no such line.
    sdp_fmtp_line: usize,
    _lent: core::marker::PhantomData<&'a RTCRtpCodec>,
}

unsafe extern "C" {
    // NB: These tell the WebRTC process, if it is running, which knows a transceiver by the ID of its sender.
    safe fn web_rtc_rtp_transceiver_send_direction(pc_id: u64, sender_id: u64, direction: RTCRtpTransceiverDirection);
    safe fn web_rtc_rtp_transceiver_send_stop(pc_id: u64, sender_id: u64);
    safe fn web_rtc_rtp_transceiver_send_codec_preferences(
        pc_id: u64,
        transceiver_id: u64,
        preferences: ak::Span<'_, CodecPreference<'_>>,
    );
}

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
#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum RTCRtpTransceiverDirection {
    Sendrecv = 0,
    Sendonly = 1,
    Recvonly = 2,
    Inactive = 3,
    Stopped = 4,
}

impl RTCRtpTransceiverDirection {
    /// The direction that C++ passes by its index, or None for a negative one.
    fn from_abi(index: i32) -> Option<Self> {
        match index {
            0 => Some(Self::Sendrecv),
            1 => Some(Self::Sendonly),
            2 => Some(Self::Recvonly),
            3 => Some(Self::Inactive),
            4 => Some(Self::Stopped),
            _ => None,
        }
    }

    fn into_abi(direction: Option<Self>) -> i32 {
        direction.map_or(-1, |direction| i32::from(direction as u8))
    }
}

// https://w3c.github.io/webrtc-pc/#rtcrtptransceiver-interface
#[derive(Trace)]
pub(crate) struct RTCRtpTransceiver {
    // [[Connection]]
    connection: CppPeerConnection,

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
    transceiver_id: Cell<u64>,

    // [[FiredDirection]]
    #[gc(untraced)]
    fired_direction: Cell<Option<RTCRtpTransceiverDirection>>,
}

impl Wrappable for RTCRtpTransceiver {}

impl RTCRtpTransceiver {
    fn create(
        vm: &Vm,
        connection: CppPeerConnection,
        sender: Ref<RTCRtpSender>,
        receiver: Ref<RTCRtpReceiver>,
        direction: RTCRtpTransceiverDirection,
        kind: MediaStreamTrackKind,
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
            transceiver_id: Cell::new(0),
            fired_direction: Cell::new(None),
        })
    }

    pub(super) fn is_stopping(&self) -> bool {
        self.stopping.get()
    }

    pub(super) fn is_stopped(&self) -> bool {
        self.stopped.get()
    }

    pub(super) fn receiver_value(&self) -> Ref<RTCRtpReceiver> {
        self.receiver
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

    fn set_direction_steps(&self, direction: RTCRtpTransceiverDirection) {
        if self.stopping.get() || self.connection.is_closed() || direction == self.direction.get() {
            return;
        }
        self.direction.set(direction);
        web_rtc_rtp_transceiver_send_direction(self.connection.pc_id(), self.sender.sender_id(), direction);
        self.connection.update_negotiation_needed_flag();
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
    pub(crate) fn stop(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        // 1. Let transceiver be the RTCRtpTransceiver object on which the method is invoked.
        // 2. Let connection be the RTCPeerConnection object associated with transceiver.
        let connection = &self.connection;

        // 3. If connection.[[IsClosed]] is true, throw an InvalidStateError.
        if connection.is_closed() {
            return Err(dom_exception("InvalidStateError", "RTCPeerConnection is closed"));
        }

        // 4. If transceiver.[[Stopping]] is true, abort these steps.
        if self.stopping.get() {
            return Ok(());
        }

        // 5. Stop sending and receiving with transceiver.
        self.stop_sending_and_receiving(cx.vm(), false);

        // 6. Update the negotiation-needed flag for connection.
        connection.update_negotiation_needed_flag();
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
                return Err(dom_exception(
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
            return Err(dom_exception(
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
        let preferred_codecs = self.preferred_codecs.borrow();
        let preferences: Vec<_> = preferred_codecs
            .iter()
            .map(|codec| CodecPreference {
                mime_type: codec.mime_type.raw_identity(),
                clock_rate: codec.clock_rate,
                channels: codec.channels.map_or(-1, i32::from),
                sdp_fmtp_line: codec.sdp_fmtp_line.as_ref().map_or(0, Utf16String::raw_identity),
                _lent: core::marker::PhantomData,
            })
            .collect();
        web_rtc_rtp_transceiver_send_codec_preferences(
            self.connection.pc_id(),
            self.transceiver_id.get(),
            ak::Span::new(&preferences),
        );
    }

    /// https://w3c.github.io/webrtc-pc/#stop-sending-and-receiving
    fn stop_sending_and_receiving(&self, vm: &Vm, disappear: bool) {
        // 1. Let sender be transceiver.[[Sender]].
        let sender = self.sender;

        // 2. Let receiver be transceiver.[[Receiver]].
        let receiver = self.receiver;

        self.connection.stop_sender(sender);
        web_rtc_rtp_transceiver_send_stop(self.connection.pc_id(), sender.sender_id());

        // FIXME: 4. In parallel, stop receiving media with receiver.

        // 5. If disappear is false, execute the steps for receiver.[[ReceiverTrack]] to be ended. This fires an event.
        if !disappear {
            receiver.track_value().end(vm);
        }

        // 6. Set transceiver.[[Direction]] to "inactive".
        self.direction.set(RTCRtpTransceiverDirection::Inactive);

        // 7. Set transceiver.[[Stopping]] to true.
        self.stopping.set(true);
    }

    /// https://w3c.github.io/webrtc-pc/#stop-the-rtcrtptransceiver
    fn stop_the_transceiver(&self, vm: &Vm, disappear: bool) {
        // 1. If transceiver.[[Stopping]] is false, stop sending and receiving with transceiver and disappear.
        if !self.stopping.get() {
            self.stop_sending_and_receiving(vm, disappear);
        }

        // 2. Set transceiver.[[Stopped]] to true.
        self.stopped.set(true);

        // 3. Set transceiver.[[Receptive]] to false.
        self.receptive.set(false);

        // 4. Set transceiver.[[CurrentDirection]] to null.
        self.current_direction.set(None);
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_rtc_rtp_transceiver_create(
    connection: &LentCppCell<cpp_class::RTCPeerConnection>,
    sender: &InterfaceCell,
    receiver: &InterfaceCell,
    direction: RTCRtpTransceiverDirection,
    kind: MediaStreamTrackKind,
) -> *mut c_void {
    cell_into_abi(RTCRtpTransceiver::create(
        Vm::of_this_thread(),
        CppPeerConnection::from_lent(connection),
        sender.object(),
        receiver.object(),
        direction,
        kind,
    ))
}

/// Takes over the string of the mid, which is 0 for none.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_rtc_rtp_transceiver_set_mid(transceiver: &InterfaceCell, mid: usize) {
    // SAFETY: The caller hands over the mid.
    let mid = (mid != 0).then(|| unsafe { Utf16String::from_raw_owned(mid) });
    transceiver.implementation::<RTCRtpTransceiver>().mid.replace(mid);
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_rtc_rtp_transceiver_sender(transceiver: &InterfaceCell) -> *mut c_void {
    cell_into_abi(transceiver.implementation::<RTCRtpTransceiver>().sender)
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_rtc_rtp_transceiver_receiver(transceiver: &InterfaceCell) -> *mut c_void {
    cell_into_abi(transceiver.implementation::<RTCRtpTransceiver>().receiver)
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_rtc_rtp_transceiver_direction(transceiver: &InterfaceCell) -> RTCRtpTransceiverDirection {
    transceiver.implementation::<RTCRtpTransceiver>().direction.get()
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_rtc_rtp_transceiver_set_direction(
    transceiver: &InterfaceCell,
    direction: RTCRtpTransceiverDirection,
) {
    transceiver
        .implementation::<RTCRtpTransceiver>()
        .set_direction_steps(direction);
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_rtc_rtp_transceiver_kind(transceiver: &InterfaceCell) -> MediaStreamTrackKind {
    transceiver.implementation::<RTCRtpTransceiver>().kind
}

/// The index of [[CurrentDirection]], or a negative number if it is null.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_rtc_rtp_transceiver_current_direction(transceiver: &InterfaceCell) -> i32 {
    RTCRtpTransceiverDirection::into_abi(
        transceiver
            .implementation::<RTCRtpTransceiver>()
            .current_direction
            .get(),
    )
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_rtc_rtp_transceiver_set_current_direction(transceiver: &InterfaceCell, direction: i32) {
    transceiver
        .implementation::<RTCRtpTransceiver>()
        .current_direction
        .set(RTCRtpTransceiverDirection::from_abi(direction));
}

/// The index of [[FiredDirection]], or a negative number if it is null.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_rtc_rtp_transceiver_fired_direction(transceiver: &InterfaceCell) -> i32 {
    RTCRtpTransceiverDirection::into_abi(transceiver.implementation::<RTCRtpTransceiver>().fired_direction.get())
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_rtc_rtp_transceiver_set_fired_direction(
    transceiver: &InterfaceCell,
    direction: RTCRtpTransceiverDirection,
) {
    transceiver
        .implementation::<RTCRtpTransceiver>()
        .fired_direction
        .set(Some(direction));
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_rtc_rtp_transceiver_is_stopping(transceiver: &InterfaceCell) -> bool {
    transceiver.implementation::<RTCRtpTransceiver>().is_stopping()
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_rtc_rtp_transceiver_is_stopped(transceiver: &InterfaceCell) -> bool {
    transceiver.implementation::<RTCRtpTransceiver>().is_stopped()
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_rtc_rtp_transceiver_set_receptive(transceiver: &InterfaceCell, receptive: bool) {
    transceiver
        .implementation::<RTCRtpTransceiver>()
        .receptive
        .set(receptive);
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_rtc_rtp_transceiver_id(transceiver: &InterfaceCell) -> u64 {
    transceiver.implementation::<RTCRtpTransceiver>().transceiver_id.get()
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_rtc_rtp_transceiver_set_id(transceiver: &InterfaceCell, transceiver_id: u64) {
    transceiver
        .implementation::<RTCRtpTransceiver>()
        .transceiver_id
        .set(transceiver_id);
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_rtc_rtp_transceiver_stop(transceiver: &InterfaceCell, disappear: bool) {
    transceiver
        .implementation::<RTCRtpTransceiver>()
        .stop_the_transceiver(Vm::of_this_thread(), disappear);
}
