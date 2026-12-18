/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! RTCError, https://w3c.github.io/webrtc-pc/#rtcerror-interface

use ak::Utf16String;
use libjs_rust::api::Trace;

use crate::bindings::WebIdlResult;
use crate::bindings::interface::{Inherits, Wrappable};
use crate::bindings::world::BrandedCallContext;
use crate::webidl::dom_exception::DOMException;

// https://w3c.github.io/webrtc-pc/#rtcerrordetailtype-enum
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(web_idl_bindings, expect(dead_code, reason = "RTCError keeps none of its init yet"))]
pub(crate) enum RTCErrorDetailType {
    DataChannelFailure,
    DtlsFailure,
    FingerprintFailure,
    SctpFailure,
    SdpSyntaxError,
    HardwareEncoderNotAvailable,
    HardwareEncoderError,
}

// https://w3c.github.io/webrtc-pc/#dom-rtcerrorinit
#[cfg_attr(web_idl_bindings, expect(dead_code, reason = "RTCError keeps none of its init yet"))]
pub(crate) struct RTCErrorInit {
    pub(crate) error_detail: RTCErrorDetailType,
    pub(crate) sdp_line_number: Option<i32>,
    pub(crate) sctp_cause_code: Option<i32>,
    pub(crate) received_alert: Option<u32>,
    pub(crate) sent_alert: Option<u32>,
}

// https://w3c.github.io/webrtc-pc/#rtcerror-interface
#[derive(Trace)]
pub(crate) struct RTCError {
    dom_exception: DOMException,
}

impl Wrappable for RTCError {}

impl Inherits<DOMException> for RTCError {
    fn parent(&self) -> &DOMException {
        &self.dom_exception
    }
}

impl RTCError {
    /// https://w3c.github.io/webrtc-pc/#dom-rtcerror-constructor
    pub(crate) fn construct(_: &BrandedCallContext<'_>, _: RTCErrorInit, _: Utf16String) -> WebIdlResult<Self> {
        // FIXME: RTCError is a stub. Populate errorDetail, sdpLineNumber and the others from init, and use the message.
        Ok(Self {
            dom_exception: DOMException::new(Utf16String::from_utf8("OperationError"), Utf16String::default()),
        })
    }
}
