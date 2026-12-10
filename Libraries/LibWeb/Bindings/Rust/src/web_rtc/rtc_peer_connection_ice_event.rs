/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! RTCPeerConnectionIceEvent, https://w3c.github.io/webrtc-pc/#rtcpeerconnectioniceevent

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;
use libjs_rust::api::{Gc, Realm, Trace, Vm};

use crate::bindings::WebIdlResult;
use crate::bindings::cpp_cell::{LentCppCell, cpp_class};
use crate::bindings::environment_settings_object::CppEnvironmentSettingsObject;
use crate::bindings::event_target::CppEvent;
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::dom::event::EventInit;
use crate::web_rtc::rtc_ice_candidate::{RTCIceCandidate, RTCIceCandidateInit};

/// The dictionary RTCPeerConnectionIceEventInit of WebRTC/RTCPeerConnectionIceEvent.idl.
pub(crate) struct RTCPeerConnectionIceEventInit {
    pub(crate) parent: EventInit,
    pub(crate) candidate: Option<Ref<RTCIceCandidate>>,
    pub(crate) url: Option<Option<Utf16String>>,
}

// https://w3c.github.io/webrtc-pc/#rtcpeerconnectioniceevent
#[derive(Trace)]
pub(crate) struct RTCPeerConnectionIceEvent {
    event: CppEvent,
    candidate: Option<Ref<RTCIceCandidate>>,
    url: Option<Utf16String>,
}

impl Wrappable for RTCPeerConnectionIceEvent {
    fn cpp_parent(&self) -> Option<NonNull<c_void>> {
        self.event.as_cpp_parent()
    }
}

impl RTCPeerConnectionIceEvent {
    fn create(
        vm: &Vm,
        realm: Gc<Realm>,
        event_name: &Utf16String,
        event_init: RTCPeerConnectionIceEventInit,
    ) -> Ref<RTCPeerConnectionIceEvent> {
        let event = CppEvent::create_for_owner(
            realm,
            event_name,
            event_init.parent.bubbles,
            event_init.parent.cancelable,
            event_init.parent.composed,
        );
        let object = allocate(vm, |_| RTCPeerConnectionIceEvent {
            event,
            candidate: event_init.candidate,
            url: event_init.url.flatten(),
        });
        object.event.set_owner(object);
        object
    }

    // https://w3c.github.io/webrtc-pc/#dom-rtcpeerconnectioniceevent-constructor
    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        r#type: Utf16String,
        event_init_dict: RTCPeerConnectionIceEventInit,
    ) -> WebIdlResult<Ref<RTCPeerConnectionIceEvent>> {
        Ok(Self::create(cx.vm(), cx.realm(), &r#type, event_init_dict))
    }

    pub(crate) fn event(&self) -> &CppEvent {
        &self.event
    }

    // https://w3c.github.io/webrtc-pc/#dom-rtcpeerconnectioniceevent-candidate
    pub(crate) fn candidate(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<Ref<RTCIceCandidate>>> {
        Ok(self.candidate)
    }

    // https://w3c.github.io/webrtc-pc/#dom-rtcpeerconnectioniceevent-url
    pub(crate) fn url(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<Utf16String>> {
        Ok(self.url.clone())
    }
}

/// The Event of a new icecandidate event in the realm of the settings object, for the RTCPeerConnection to fire, of an
/// RTCIceCandidate with the candidate, the media stream identification tag (zero where it has none) and the index of
/// the media description (negative where it has none), or of none where the candidate is zero, which ends the
/// candidates. Takes over the strings.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_rtc_peer_connection_ice_event_create(
    settings: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
    candidate: usize,
    sdp_mid: usize,
    sdp_m_line_index: i32,
) -> *mut c_void {
    let vm = Vm::of_this_thread();
    let realm = CppEnvironmentSettingsObject::from_lent(settings).realm();
    // SAFETY: LibWeb hands over the strings, or passes zero for none.
    let candidate = (candidate != 0).then(|| unsafe { Utf16String::from_raw_owned(candidate) });
    // SAFETY: As above.
    let sdp_mid = (sdp_mid != 0).then(|| unsafe { Utf16String::from_raw_owned(sdp_mid) });
    let candidate = candidate.map(|candidate| {
        RTCIceCandidate::create(
            vm,
            RTCIceCandidateInit {
                candidate,
                sdp_mid,
                sdp_m_line_index: u16::try_from(sdp_m_line_index).ok(),
                username_fragment: None,
            },
        )
    });
    let event = RTCPeerConnectionIceEvent::create(
        vm,
        realm,
        &Utf16String::from_ascii(b"icecandidate"),
        RTCPeerConnectionIceEventInit {
            parent: EventInit {
                bubbles: false,
                cancelable: false,
                composed: false,
            },
            candidate,
            url: None,
        },
    );
    event.event().as_ptr()
}
