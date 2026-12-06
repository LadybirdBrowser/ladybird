/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! RTCSessionDescription, https://w3c.github.io/webrtc-pc/#rtcsessiondescription-class

use core::ffi::c_void;

use ak::Utf16String;
use libjs_rust::api::{Trace, Vm};

use crate::bindings::interface::{Ref, Wrappable, allocate, cell_into_abi};
use crate::bindings::{CallContext, WebIdlResult};

// https://w3c.github.io/webrtc-pc/#dom-rtcsdptype
#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum RTCSdpType {
    Offer,
    Pranswer,
    Answer,
    Rollback,
}

// https://w3c.github.io/webrtc-pc/#dom-rtcsessiondescriptioninit
#[derive(Clone)]
pub(crate) struct RTCSessionDescriptionInit {
    pub(crate) r#type: RTCSdpType,
    pub(crate) sdp: Utf16String,
}

// https://w3c.github.io/webrtc-pc/#dom-rtclocalsessiondescriptioninit
#[cfg_attr(
    web_idl_bindings,
    expect(dead_code, reason = "only RTCPeerConnection, in C++, takes the dictionary")
)]
pub(crate) struct RTCLocalSessionDescriptionInit {
    pub(crate) r#type: Option<RTCSdpType>,
    pub(crate) sdp: Utf16String,
}

// https://w3c.github.io/webrtc-pc/#rtcsessiondescription-class
#[derive(Trace)]
pub(crate) struct RTCSessionDescription {
    #[gc(untraced = "an enum holds no cells")]
    r#type: RTCSdpType,
    sdp: Utf16String,
}

impl Wrappable for RTCSessionDescription {}

impl RTCSessionDescription {
    // https://w3c.github.io/webrtc-pc/#dom-sessiondescription
    pub(crate) fn construct(
        cx: &mut CallContext,
        description_init_dict: RTCSessionDescriptionInit,
    ) -> WebIdlResult<Ref<Self>> {
        Ok(allocate(cx.vm(), |_| Self {
            r#type: description_init_dict.r#type,
            sdp: description_init_dict.sdp,
        }))
    }

    // https://w3c.github.io/webrtc-pc/#dom-rtcsessiondescription-type
    pub(crate) fn r#type(&self, _: &mut CallContext) -> WebIdlResult<RTCSdpType> {
        Ok(self.r#type)
    }

    // https://w3c.github.io/webrtc-pc/#dom-rtcsessiondescription-sdp
    pub(crate) fn sdp(&self, _: &mut CallContext) -> WebIdlResult<Utf16String> {
        Ok(self.sdp.clone())
    }

    // https://w3c.github.io/webrtc-pc/#dom-rtcsessiondescription-tojson
    pub(crate) fn to_json(&self, _: &mut CallContext) -> WebIdlResult<RTCSessionDescriptionInit> {
        Ok(RTCSessionDescriptionInit {
            r#type: self.r#type,
            sdp: self.sdp.clone(),
        })
    }
}

/// A new RTCSessionDescription of the type and the SDP. Takes over the SDP.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_rtc_session_description_create(r#type: RTCSdpType, sdp: Utf16String) -> *mut c_void {
    let vm = Vm::of_this_thread();
    cell_into_abi(allocate(vm, |_| RTCSessionDescription { r#type, sdp }))
}
