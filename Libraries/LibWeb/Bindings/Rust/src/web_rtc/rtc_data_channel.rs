/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! RTCDataChannel, https://w3c.github.io/webrtc-pc/#rtcdatachannel
//!
//! An RTCDataChannel holds what it was created with, its ready state, its buffered amount and its binary type. The
//! underlying data transport lives in the WebRTC helper process, which WebRTC/WebRTCAgent.cpp talks to: it sends what
//! the channel sends, and reports to the channel what the transport does.

use core::cell::Cell;
use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;
use libjs_rust::api::{ArrayBuffer, ArrayBufferShared, Gc, Object, PrimitiveString, Realm, Trace, Value, Vm};

use crate::bindings::conversions::{BufferSource, UsvString};
use crate::bindings::cpp_cell::{LentCppCell, cpp_class};
use crate::bindings::environment_settings_object::CppEnvironmentSettingsObject;
use crate::bindings::event_target::{CppEvent, CppEventTarget, GetTheParent};
use crate::bindings::interface::{
    InterfaceCell, Wrappable, allocate, cell_from_abi, cell_into_abi, with_temporary_execution_context, wrap,
};
use crate::bindings::world::BrandedCallContext;
use crate::bindings::world::with_call_context;
use crate::bindings::{Exception, WebIdlResult};
use crate::file_api::blob::{AnyBlob, Blob};
use crate::html::message_event::{MessageEvent, MessageEventInit};
use crate::web_sockets::web_socket::BinaryType;

unsafe extern "C" {
    /// Closes the underlying data transport of the channel, and answers whether there is a WebRTC helper to ask.
    fn web_rtc_data_channel_close(channel_id: u64) -> bool;
    /// Queues the bytes, UTF-8 text or binary data, for transmission on the underlying data transport of the channel.
    fn web_rtc_data_channel_send(channel_id: u64, bytes: ak::Span<'_, u8>, is_text: bool);
}

// https://w3c.github.io/webrtc-pc/#dom-rtcdatachannelstate
#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(web_idl_bindings, expect(dead_code, reason = "C++ passes the variants"))]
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
#[cfg_attr(
    web_idl_bindings,
    expect(dead_code, reason = "only RTCPeerConnection, in C++, takes the dictionary")
)]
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

impl RTCDataChannel {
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
        // SAFETY: The call runs no script.
        if !unsafe { web_rtc_data_channel_close(self.channel_id) } {
            self.ready_state.set(RTCDataChannelState::Closed);
        }
        Ok(())
    }

    // https://www.w3.org/TR/webrtc/#dom-rtcdatachannel-send
    pub(crate) fn send(&self, cx: &BrandedCallContext<'_>, data: USVStringOrBlobOrBufferSource) -> WebIdlResult<()> {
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

        let channel_id = self.channel_id;
        let send = |bytes: &[u8], is_text: bool| -> usize {
            // FIXME: 5. If the byte size of data exceeds the value of maxMessageSize on channel's associated
            //           RTCSctpTransport, throw a TypeError.
            // 6. Queue data for transmission on channel's underlying data transport.
            // SAFETY: The bytes are lent for the call, which runs no script.
            unsafe { web_rtc_data_channel_send(channel_id, ak::Span::new(bytes), is_text) };
            bytes.len()
        };

        // 4. Execute the sub step that corresponds to the type of the methods argument:
        let byte_size = match &data {
            // string object: Let data be a byte buffer that represents the result of encoding the method's argument
            //                as UTF-8.
            USVStringOrBlobOrBufferSource::USVString(string) => {
                let encoded_string = string.to_utf8();
                send(encoded_string.as_bytes(), true)
            }
            // Blob object: Let data be the raw data represented by the Blob object.
            // AD-HOC: The spec does not say what happens when a Blob cannot be read, which one that refers to a file can
            //         fail to be. Sending it throws, before anything of it is queued.
            USVStringOrBlobOrBufferSource::Blob(blob) => send(&blob.read_bytes(cx.realm())?, false),
            // ArrayBuffer object: Let data be the data stored in the buffer described by the ArrayBuffer object.
            // ArrayBufferView object: Let data be the data stored in the section of the buffer described by the
            //                         ArrayBuffer object that the ArrayBufferView object references.
            // SAFETY: Sending the bytes neither runs script nor allocates a cell.
            USVStringOrBlobOrBufferSource::BufferSource(buffer_source) => unsafe {
                buffer_source.with_bytes(|bytes| send(bytes, false))
            },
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
            .dispatch_event(&CppEvent::create(self.realm, event_name, false, false, false));
    }
}

/// What the underlying data transport of a channel reported, as web_rust_rtc_data_channel_on_transport_event() takes
/// it.
#[repr(u8)]
#[cfg_attr(web_idl_bindings, expect(dead_code, reason = "C++ passes the variants"))]
pub enum RTCDataChannelTransportEvent {
    Open,
    Closing,
    Closed,
    Error,
    BufferedAmountLow,
}

/// A new RTCDataChannel in the realm of the settings object, whose underlying data transport the WebRTC helper knows by
/// the channel ID. Takes over the label and the protocol. A negative maximum packet lifetime, maximum number of
/// retransmits or ID stands for null.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments, reason = "the slots of an RTCDataChannel")]
pub extern "C" fn web_rust_rtc_data_channel_create(
    settings: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
    channel_id: u64,
    label: Utf16String,
    ordered: bool,
    max_packet_life_time: i32,
    max_retransmits: i32,
    protocol: Utf16String,
    negotiated: bool,
    id: i32,
    ready_state: RTCDataChannelState,
) -> *mut c_void {
    let vm = Vm::of_this_thread();
    let realm = CppEnvironmentSettingsObject::from_lent(settings).realm();
    let channel = allocate(vm, |_| RTCDataChannel {
        event_target: CppEventTarget::new(),
        realm,
        label,
        ordered,
        max_packet_life_time: u16::try_from(max_packet_life_time).ok(),
        max_retransmits: u16::try_from(max_retransmits).ok(),
        protocol,
        negotiated,
        id: u16::try_from(id).ok(),
        ready_state: Cell::new(ready_state),
        buffered_amount: Cell::new(0),
        buffered_amount_low_threshold: Cell::new(0),
        is_transferable: Cell::new(true),
        channel_id,
        binary_type: Cell::new(BinaryType::Arraybuffer),
    });
    channel.event_target.set_owner(channel);
    cell_into_abi(channel)
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_rtc_data_channel_set_ready_state(channel: &InterfaceCell, ready_state: RTCDataChannelState) {
    channel.implementation::<RTCDataChannel>().ready_state.set(ready_state);
}

/// Whether the channel gives binary messages to script as Blobs, which C++ then creates.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_rtc_data_channel_binary_type_is_blob(channel: &InterfaceCell) -> bool {
    channel.implementation::<RTCDataChannel>().binary_type.get() == BinaryType::Blob
}

/// Applies what the underlying data transport of the channel reported, and fires the event that tells script.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_rtc_data_channel_on_transport_event(
    channel: &InterfaceCell,
    event: RTCDataChannelTransportEvent,
) {
    let channel = channel.object::<RTCDataChannel>();
    with_temporary_execution_context(channel.realm, || {
        let (ready_state, event_name) = match event {
            RTCDataChannelTransportEvent::Open => (Some(RTCDataChannelState::Open), "open"),
            RTCDataChannelTransportEvent::Closing => (Some(RTCDataChannelState::Closing), "closing"),
            RTCDataChannelTransportEvent::Closed => (Some(RTCDataChannelState::Closed), "close"),
            // FIXME: Fire an RTCErrorEvent with the error detail.
            RTCDataChannelTransportEvent::Error => (None, "error"),
            RTCDataChannelTransportEvent::BufferedAmountLow => (None, "bufferedamountlow"),
        };
        if let Some(ready_state) = ready_state {
            channel.ready_state.set(ready_state);
        }
        channel.fire_simple_event(event_name);
    });
}

/// Fires a message event at the channel for a message that its underlying data transport received: UTF-8 text, or
/// binary data, which is the Blob, if the channel's binary type made C++ create one of the bytes.
///
/// # Safety
///
/// `blob` must be null or the live cell of a Blob.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_rtc_data_channel_on_message(
    channel: &InterfaceCell,
    bytes: ak::Span<'_, u8>,
    is_text: bool,
    blob: *mut c_void,
) {
    let vm = Vm::of_this_thread();
    let channel = channel.object::<RTCDataChannel>();
    let realm = channel.realm;
    with_temporary_execution_context(realm, || {
        let data = if is_text {
            let text = String::from_utf8_lossy(bytes.as_slice());
            Value::from_string(PrimitiveString::create(vm, Utf16String::from_utf8(&text)))
        } else if !blob.is_null() {
            // SAFETY: The caller passes the live cell of a Blob.
            let blob = unsafe { cell_from_abi::<Blob>(blob) };
            Value::from_object(with_call_context(vm, realm, |cx| wrap(cx, blob)))
        } else {
            Value::from_object(
                ArrayBuffer::create_from_bytes(vm, realm, bytes.as_slice(), ArrayBufferShared::No).upcast::<Object>(),
            )
        };
        let mut event_init = MessageEventInit::new(vm);
        event_init.data = data.into();
        let event = MessageEvent::create(vm, realm, &Utf16String::from_ascii(b"message"), event_init, None);
        channel.event_target.dispatch_event(event.event());
    });
}
