/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! RTCDataChannel, https://w3c.github.io/webrtc-pc/#rtcdatachannel
//!
//! An RTCDataChannel holds what it was created with, its ready state, its buffered amount and its binary type. The
//! underlying data transport lives in the WebRTC helper process, which sends what the channel sends, and reports to the
//! channel what the transport does.

use core::cell::Cell;
use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;
use libipc_rust::wire::Utf8String;
use libjs_rust::api::{ArrayBuffer, ArrayBufferShared, Gc, Object, PrimitiveString, Realm, Trace, Value, Vm};
use libwebrtcclient_rust::webrtc_client_server::messages;

use super::agent::{self, utf16_string_from_helper};
use crate::bindings::conversions::{BufferSource, UsvString};
use crate::bindings::event_target::{CppEventTarget, GetTheParent};
use crate::bindings::interface::{Ref, Wrappable, allocate, with_temporary_execution_context, wrap};
use crate::bindings::world::BrandedCallContext;
use crate::bindings::world::with_call_context;
use crate::bindings::{Exception, WebIdlResult};
use crate::dom::event::Event;
use crate::file_api::blob::{AnyBlob, Blob};
use crate::html::message_event::{MessageEvent, MessageEventInit};
use crate::web_sockets::web_socket::BinaryType;

// https://w3c.github.io/webrtc-pc/#dom-rtcdatachannelstate
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum RTCDataChannelState {
    Connecting,
    Open,
    Closing,
    Closed,
}

/// The union (USVString or Blob or BufferSource) that send() takes, whose members the bindings convert.
#[derive(Trace)]
pub(crate) enum USVStringOrBlobOrBufferSource {
    USVString(#[gc(untraced)] UsvString),
    Blob(AnyBlob),
    BufferSource(BufferSource),
}

// https://w3c.github.io/webrtc-pc/#dom-rtcdatachannelinit
pub(crate) struct RTCDataChannelInit {
    pub(crate) ordered: bool,
    pub(crate) max_packet_life_time: Option<u16>,
    pub(crate) max_retransmits: Option<u16>,
    pub(crate) protocol: UsvString,
    pub(crate) negotiated: bool,
    pub(crate) id: Option<u16>,
}

// https://w3c.github.io/webrtc-pc/#rtcdatachannel
#[derive(Trace)]
pub(crate) struct RTCDataChannel {
    event_target: CppEventTarget,
    realm: Gc<Realm>,

    // [[DataChannelLabel]]
    label: Utf16String,
    // [[Ordered]]
    #[gc(untraced)]
    ordered: bool,
    // [[MaxPacketLifeTime]]
    #[gc(untraced)]
    max_packet_life_time: Option<u16>,
    // [[MaxRetransmits]]
    #[gc(untraced)]
    max_retransmits: Option<u16>,
    // [[DataChannelProtocol]]
    protocol: Utf16String,
    // [[Negotiated]]
    #[gc(untraced)]
    negotiated: bool,
    // [[DataChannelId]]
    #[gc(untraced)]
    id: Option<u16>,
    // [[ReadyState]]
    #[gc(untraced)]
    ready_state: Cell<RTCDataChannelState>,
    // [[BufferedAmount]]
    #[gc(untraced)]
    buffered_amount: Cell<u32>,
    #[gc(untraced)]
    buffered_amount_low_threshold: Cell<u32>,
    // [[IsTransferable]]
    #[gc(untraced)]
    is_transferable: Cell<bool>,
    /// The ID under which the WebRTC helper knows the underlying data transport.
    #[gc(untraced)]
    channel_id: u64,
    #[gc(untraced)]
    binary_type: Cell<BinaryType>,
}

impl Wrappable for RTCDataChannel {
    fn relevant_realm(&self) -> Option<Gc<Realm>> {
        Some(self.realm)
    }

    fn cpp_parent(&self) -> Option<NonNull<c_void>> {
        self.event_target.as_cpp_parent()
    }
}

impl GetTheParent for RTCDataChannel {
    fn get_the_parent(&self) -> Option<CppEventTarget> {
        None
    }
}

/// What the underlying data transport of a channel reported.
pub(super) enum RTCDataChannelTransportEvent {
    Open,
    Closing,
    Closed,
    Error,
    BufferedAmountLow,
}

/// What a new RTCDataChannel is created with.
pub(super) struct RTCDataChannelSlots {
    /// The ID under which the WebRTC helper knows the underlying data transport.
    pub(super) channel_id: u64,
    pub(super) label: Utf16String,
    pub(super) ordered: bool,
    pub(super) max_packet_life_time: Option<u16>,
    pub(super) max_retransmits: Option<u16>,
    pub(super) protocol: Utf16String,
    pub(super) negotiated: bool,
    pub(super) id: Option<u16>,
    pub(super) ready_state: RTCDataChannelState,
}

impl RTCDataChannel {
    pub(super) fn create(vm: &Vm, realm: Gc<Realm>, slots: RTCDataChannelSlots) -> Ref<Self> {
        let channel = allocate(vm, |_| Self {
            event_target: CppEventTarget::new(),
            realm,
            label: slots.label,
            ordered: slots.ordered,
            max_packet_life_time: slots.max_packet_life_time,
            max_retransmits: slots.max_retransmits,
            protocol: slots.protocol,
            negotiated: slots.negotiated,
            id: slots.id,
            ready_state: Cell::new(slots.ready_state),
            buffered_amount: Cell::new(0),
            buffered_amount_low_threshold: Cell::new(0),
            is_transferable: Cell::new(true),
            channel_id: slots.channel_id,
            binary_type: Cell::new(BinaryType::Arraybuffer),
        });
        channel.event_target.set_owner(channel);
        channel
    }

    pub(super) fn channel_id(&self) -> u64 {
        self.channel_id
    }

    pub(super) fn set_ready_state(&self, ready_state: RTCDataChannelState) {
        self.ready_state.set(ready_state);
    }

    // https://w3c.github.io/webrtc-pc/#dom-datachannel-label
    pub(crate) fn label(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<UsvString> {
        Ok(UsvString::from_utf16_string(&self.label))
    }

    // https://w3c.github.io/webrtc-pc/#dom-datachannel-ordered
    pub(crate) fn ordered(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        Ok(self.ordered)
    }

    // https://w3c.github.io/webrtc-pc/#dom-datachannel-maxpacketlifetime
    pub(crate) fn max_packet_life_time(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<u16>> {
        Ok(self.max_packet_life_time)
    }

    // https://w3c.github.io/webrtc-pc/#dom-datachannel-maxretransmits
    pub(crate) fn max_retransmits(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<u16>> {
        Ok(self.max_retransmits)
    }

    // https://w3c.github.io/webrtc-pc/#dom-datachannel-protocol
    pub(crate) fn protocol(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<UsvString> {
        Ok(UsvString::from_utf16_string(&self.protocol))
    }

    // https://w3c.github.io/webrtc-pc/#dom-datachannel-negotiated
    pub(crate) fn negotiated(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        Ok(self.negotiated)
    }

    // https://w3c.github.io/webrtc-pc/#dom-datachannel-id
    pub(crate) fn id(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<u16>> {
        Ok(self.id)
    }

    // https://w3c.github.io/webrtc-pc/#dom-datachannel-readystate
    pub(crate) fn ready_state(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<RTCDataChannelState> {
        Ok(self.ready_state.get())
    }

    // https://w3c.github.io/webrtc-pc/#dom-datachannel-bufferedamount
    pub(crate) fn buffered_amount(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
        Ok(self.buffered_amount.get())
    }

    // https://w3c.github.io/webrtc-pc/#dom-datachannel-bufferedamountlowthreshold
    pub(crate) fn buffered_amount_low_threshold(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
        Ok(self.buffered_amount_low_threshold.get())
    }

    pub(crate) fn set_buffered_amount_low_threshold(&self, _: &BrandedCallContext<'_>, value: u32) -> WebIdlResult<()> {
        self.buffered_amount_low_threshold.set(value);
        Ok(())
    }

    // https://w3c.github.io/webrtc-pc/#dom-datachannel-binarytype
    pub(crate) fn binary_type(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<BinaryType> {
        Ok(self.binary_type.get())
    }

    pub(crate) fn set_binary_type(&self, _: &BrandedCallContext<'_>, binary_type: BinaryType) -> WebIdlResult<()> {
        self.binary_type.set(binary_type);
        Ok(())
    }

    // https://w3c.github.io/webrtc-pc/#dom-rtcdatachannel-close
    pub(crate) fn close(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        if matches!(
            self.ready_state.get(),
            RTCDataChannelState::Closing | RTCDataChannelState::Closed
        ) {
            return Ok(());
        }
        self.ready_state.set(RTCDataChannelState::Closing);
        match agent::existing_helper() {
            Some(helper) => helper.post(messages::DataChannelClose {
                channel_id: self.channel_id,
            }),
            None => self.ready_state.set(RTCDataChannelState::Closed),
        }
        Ok(())
    }

    // https://www.w3.org/TR/webrtc/#dom-rtcdatachannel-send
    pub(crate) fn send(&self, _: &BrandedCallContext<'_>, data: USVStringOrBlobOrBufferSource) -> WebIdlResult<()> {
        // 1. Let channel be the RTCDataChannel object on which data is to be sent.
        // 2. Set channel.[[IsTransferable]] to false.
        self.is_transferable.set(false);

        // 3. If channel.[[ReadyState]] is not "open", throw an InvalidStateError.
        if self.ready_state.get() != RTCDataChannelState::Open {
            return Err(Exception::Dom(
                "InvalidStateError",
                Utf16String::from_utf8("RTCDataChannel is not open"),
            ));
        }

        // FIXME: 5. If the byte size of data exceeds the value of maxMessageSize on channel's associated
        //           RTCSctpTransport, throw a TypeError.
        // 6. Queue data for transmission on channel's underlying data transport.
        let channel_id = self.channel_id;
        let helper = agent::helper();
        let send_binary = |data: Vec<u8>| -> usize {
            let byte_size = data.len();
            if let Some(helper) = &helper {
                helper.post(messages::DataChannelSendBinary { channel_id, data });
            }
            byte_size
        };

        // 4. Execute the sub step that corresponds to the type of the methods argument:
        let byte_size = match &data {
            // string object: Let data be a byte buffer that represents the result of encoding the method's argument
            //                as UTF-8.
            USVStringOrBlobOrBufferSource::USVString(string) => {
                let data = Utf8String::from(string.to_utf8());
                let byte_size = data.as_bytes().len();
                if let Some(helper) = &helper {
                    helper.post(messages::DataChannelSendText { channel_id, data });
                }
                byte_size
            }
            // Blob object: Let data be the raw data represented by the Blob object.
            USVStringOrBlobOrBufferSource::Blob(blob) => send_binary(blob.raw_bytes().to_vec()),
            // ArrayBuffer object: Let data be the data stored in the buffer described by the ArrayBuffer object.
            // ArrayBufferView object: Let data be the data stored in the section of the buffer described by the
            //                         ArrayBuffer object that the ArrayBufferView object references.
            // SAFETY: Copying the bytes neither runs script nor allocates a cell.
            USVStringOrBlobOrBufferSource::BufferSource(buffer_source) => {
                send_binary(unsafe { buffer_source.with_bytes(<[u8]>::to_vec) })
            }
        };

        // FIXME: 6. ...If queuing data is not possible because not enough buffer space is available, throw an
        //           OperationError.
        // 7. Increase the value of the [[BufferedAmount]] slot by the byte size of data.
        self.buffered_amount
            .set(self.buffered_amount.get().wrapping_add(byte_size as u32));
        Ok(())
    }

    fn fire_simple_event(&self, event_name: &str) {
        self.event_target
            .dispatch_event(Event::create(self.realm, event_name, false, false, false));
    }

    /// Applies what the underlying data transport of the channel reported, and fires the event that tells script.
    pub(super) fn on_transport_event(&self, event: RTCDataChannelTransportEvent) {
        with_temporary_execution_context(self.realm, || {
            let (ready_state, event_name) = match event {
                RTCDataChannelTransportEvent::Open => (Some(RTCDataChannelState::Open), "open"),
                RTCDataChannelTransportEvent::Closing => (Some(RTCDataChannelState::Closing), "closing"),
                RTCDataChannelTransportEvent::Closed => (Some(RTCDataChannelState::Closed), "close"),
                // FIXME: Fire an RTCErrorEvent with the error detail.
                RTCDataChannelTransportEvent::Error => (None, "error"),
                RTCDataChannelTransportEvent::BufferedAmountLow => (None, "bufferedamountlow"),
            };
            if let Some(ready_state) = ready_state {
                self.ready_state.set(ready_state);
            }
            self.fire_simple_event(event_name);
        });
    }

    /// Fires a message event for the text that the underlying data transport received.
    pub(super) fn on_text_message(&self, vm: &Vm, text: &Utf8String) {
        with_temporary_execution_context(self.realm, || {
            let text = PrimitiveString::create(vm, utf16_string_from_helper(text));
            self.fire_message_event(vm, Value::from_string(text));
        });
    }

    /// Fires a message event for the binary data that the underlying data transport received.
    pub(super) fn on_binary_message(&self, vm: &Vm, data: Vec<u8>) {
        with_temporary_execution_context(self.realm, || {
            let data = if self.binary_type.get() == BinaryType::Blob {
                let blob = allocate(vm, |_| Blob::new(data, Utf16String::default()));
                with_call_context(vm, self.realm, |cx| wrap(cx, blob)).upcast::<Object>()
            } else {
                ArrayBuffer::create_from_bytes(vm, self.realm, &data, ArrayBufferShared::No).upcast::<Object>()
            };
            self.fire_message_event(vm, Value::from_object(data));
        });
    }

    fn fire_message_event(&self, vm: &Vm, data: Value) {
        let mut event_init = MessageEventInit::new(vm);
        event_init.data = data.into();
        let event = MessageEvent::create(vm, self.realm, &Utf16String::from_ascii(b"message"), event_init, None);
        self.event_target.dispatch_event(event);
    }
}
