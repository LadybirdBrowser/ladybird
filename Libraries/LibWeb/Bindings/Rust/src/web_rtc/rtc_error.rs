/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The constructor of RTCError, https://w3c.github.io/webrtc-pc/#rtcerror-interface

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;

use crate::bindings::WebIdlResult;
use crate::bindings::interface::ConstructedCppCell;
use crate::bindings::world::BrandedCallContext;

unsafe extern "C" {
    fn web_rtc_error_create_for_constructor() -> *mut c_void;
}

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

/// https://w3c.github.io/webrtc-pc/#dom-rtcerror-constructor
pub(crate) fn construct(
    _: &BrandedCallContext<'_>,
    _: RTCErrorInit,
    _: Utf16String,
) -> WebIdlResult<ConstructedCppCell> {
    // FIXME: RTCError is a stub. Populate errorDetail, sdpLineNumber and the others from init, and use the message.
    // SAFETY: LibWeb creates a new RTCError.
    let error = unsafe { web_rtc_error_create_for_constructor() };
    Ok(ConstructedCppCell(
        NonNull::new(error).expect("LibWeb creates the error"),
    ))
}
