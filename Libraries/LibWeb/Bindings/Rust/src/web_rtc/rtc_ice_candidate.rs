/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! RTCIceCandidate, https://w3c.github.io/webrtc-pc/#rtcicecandidate-interface

use core::ffi::c_void;

use ak::Utf16String;
use libjs_rust::api::{Trace, Vm};

use crate::bindings::interface::{Ref, Wrappable, allocate, cell_into_abi};
use crate::bindings::{CallContext, WebIdlResult};

// https://w3c.github.io/webrtc-pc/#dom-rtcicecandidateinit
#[derive(Clone, Default)]
pub(crate) struct RTCIceCandidateInit {
    pub(crate) candidate: Utf16String,
    pub(crate) sdp_mid: Option<Utf16String>,
    pub(crate) sdp_m_line_index: Option<u16>,
    pub(crate) username_fragment: Option<Utf16String>,
}

// https://w3c.github.io/webrtc-pc/#dom-rtciceprotocol
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(
    web_idl_bindings,
    expect(dead_code, reason = "only FIXME members use the enumeration")
)]
pub(crate) enum RTCIceProtocol {
    Udp,
    Tcp,
}

// https://w3c.github.io/webrtc-pc/#dom-rtcicetcpcandidatetype
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(
    web_idl_bindings,
    expect(dead_code, reason = "only FIXME members use the enumeration")
)]
pub(crate) enum RTCIceTcpCandidateType {
    Active,
    Passive,
    So,
}

// https://w3c.github.io/webrtc-pc/#dom-rtcicecandidatetype
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(
    web_idl_bindings,
    expect(dead_code, reason = "only FIXME members use the enumeration")
)]
pub(crate) enum RTCIceCandidateType {
    Host,
    Srflx,
    Prflx,
    Relay,
}

// https://w3c.github.io/webrtc-pc/#dom-rtciceservertransportprotocol
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(
    web_idl_bindings,
    expect(dead_code, reason = "no candidate has a relay protocol yet")
)]
pub(crate) enum RTCIceServerTransportProtocol {
    Udp,
    Tcp,
    Tls,
}

// https://w3c.github.io/webrtc-pc/#rtcicecandidate-interface
#[derive(Trace)]
pub(crate) struct RTCIceCandidate {
    #[gc(untraced = "the dictionary holds no cells")]
    init: RTCIceCandidateInit,
}

impl Wrappable for RTCIceCandidate {}

impl RTCIceCandidate {
    pub(crate) fn create(vm: &Vm, init: RTCIceCandidateInit) -> Ref<Self> {
        allocate(vm, |_| Self { init })
    }

    // https://w3c.github.io/webrtc-pc/#dom-rtcicecandidate-constructor
    pub(crate) fn construct(cx: &mut CallContext, candidate_init_dict: RTCIceCandidateInit) -> WebIdlResult<Ref<Self>> {
        Ok(Self::create(cx.vm(), candidate_init_dict))
    }

    // https://w3c.github.io/webrtc-pc/#dom-rtcicecandidate-candidate
    pub(crate) fn candidate(&self, _: &mut CallContext) -> WebIdlResult<Utf16String> {
        Ok(self.init.candidate.clone())
    }

    // https://w3c.github.io/webrtc-pc/#dom-rtcicecandidate-sdpmid
    pub(crate) fn sdp_mid(&self, _: &mut CallContext) -> WebIdlResult<Option<Utf16String>> {
        Ok(self.init.sdp_mid.clone())
    }

    // https://w3c.github.io/webrtc-pc/#dom-rtcicecandidate-sdpmlineindex
    pub(crate) fn sdp_m_line_index(&self, _: &mut CallContext) -> WebIdlResult<Option<u16>> {
        Ok(self.init.sdp_m_line_index)
    }

    // https://w3c.github.io/webrtc-pc/#dom-rtcicecandidate-foundation
    pub(crate) fn foundation(&self, _: &mut CallContext) -> WebIdlResult<Option<Utf16String>> {
        Ok(None)
    }

    // https://w3c.github.io/webrtc-pc/#dom-rtcicecandidate-usernamefragment
    pub(crate) fn username_fragment(&self, _: &mut CallContext) -> WebIdlResult<Option<Utf16String>> {
        Ok(self.init.username_fragment.clone())
    }

    // https://w3c.github.io/webrtc-pc/#dom-rtcicecandidate-relayprotocol
    pub(crate) fn relay_protocol(&self, _: &mut CallContext) -> WebIdlResult<Option<RTCIceServerTransportProtocol>> {
        Ok(None)
    }

    // https://w3c.github.io/webrtc-pc/#dom-rtcicecandidate-tojson
    pub(crate) fn to_json(&self, _: &mut CallContext) -> WebIdlResult<RTCIceCandidateInit> {
        Ok(self.init.clone())
    }
}

/// A new RTCIceCandidate with the candidate, the media stream identification tag (null where it has none) and the
/// index of the media description (negative where it has none). Takes over the strings.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_rtc_ice_candidate_create(
    vm: &Vm,
    candidate: Utf16String,
    sdp_mid: usize,
    sdp_m_line_index: i32,
) -> *mut c_void {
    // SAFETY: LibWeb hands over the string, or passes zero for none.
    let sdp_mid = (sdp_mid != 0).then(|| unsafe { Utf16String::from_raw_owned(sdp_mid) });
    let init = RTCIceCandidateInit {
        candidate,
        sdp_mid,
        sdp_m_line_index: u16::try_from(sdp_m_line_index).ok(),
        username_fragment: None,
    };
    cell_into_abi(RTCIceCandidate::create(vm, init))
}
