/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! RTCIceCandidate, https://w3c.github.io/webrtc-pc/#rtcicecandidate-interface

use ak::Utf16String;
use libjs_rust::api::{Trace, Vm};

use crate::bindings::WebIdlResult;
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;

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
    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        candidate_init_dict: RTCIceCandidateInit,
    ) -> WebIdlResult<Ref<Self>> {
        Ok(Self::create(cx.vm(), candidate_init_dict))
    }

    // https://w3c.github.io/webrtc-pc/#dom-rtcicecandidate-candidate
    pub(crate) fn candidate(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(self.init.candidate.clone())
    }

    // https://w3c.github.io/webrtc-pc/#dom-rtcicecandidate-sdpmid
    pub(crate) fn sdp_mid(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<Utf16String>> {
        Ok(self.init.sdp_mid.clone())
    }

    // https://w3c.github.io/webrtc-pc/#dom-rtcicecandidate-sdpmlineindex
    pub(crate) fn sdp_m_line_index(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<u16>> {
        Ok(self.init.sdp_m_line_index)
    }

    // https://w3c.github.io/webrtc-pc/#dom-rtcicecandidate-foundation
    pub(crate) fn foundation(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<Utf16String>> {
        Ok(None)
    }

    // https://w3c.github.io/webrtc-pc/#dom-rtcicecandidate-usernamefragment
    pub(crate) fn username_fragment(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<Utf16String>> {
        Ok(self.init.username_fragment.clone())
    }

    // https://w3c.github.io/webrtc-pc/#dom-rtcicecandidate-relayprotocol
    pub(crate) fn relay_protocol(
        &self,
        _: &BrandedCallContext<'_>,
    ) -> WebIdlResult<Option<RTCIceServerTransportProtocol>> {
        Ok(None)
    }

    // https://w3c.github.io/webrtc-pc/#dom-rtcicecandidate-tojson
    pub(crate) fn to_json(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<RTCIceCandidateInit> {
        Ok(self.init.clone())
    }
}
