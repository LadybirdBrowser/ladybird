/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! RTCPeerConnectionIceErrorEvent, https://w3c.github.io/webrtc-pc/#rtcpeerconnectioniceerrorevent

use core::ffi::c_void;
use core::ptr::NonNull;

use crate::bindings::WebIdlResult;
use crate::bindings::conversions::UsvString;
use crate::bindings::event_target::CppEvent;
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::dom::event::EventInit;
use ak::Utf16String;
use libjs_rust::api::Trace;

/// The dictionary RTCPeerConnectionIceErrorEventInit of WebRTC/RTCPeerConnectionIceErrorEvent.idl.
#[cfg_attr(
    web_idl_bindings,
    expect(dead_code, reason = "the event keeps none of the members yet")
)]
pub(crate) struct RTCPeerConnectionIceErrorEventInit {
    pub(crate) parent: EventInit,
    pub(crate) address: Option<Option<Utf16String>>,
    pub(crate) port: Option<Option<u16>>,
    pub(crate) url: Option<Utf16String>,
    pub(crate) error_code: u16,
    pub(crate) error_text: Option<UsvString>,
}

// https://w3c.github.io/webrtc-pc/#rtcpeerconnectioniceerrorevent
// NB: Only its constructor makes one, which keeps none of what it is given yet.
#[derive(Trace)]
pub(crate) struct RTCPeerConnectionIceErrorEvent {
    event: CppEvent,
}

impl Wrappable for RTCPeerConnectionIceErrorEvent {
    fn cpp_parent(&self) -> Option<NonNull<c_void>> {
        self.event.as_cpp_parent()
    }
}

impl RTCPeerConnectionIceErrorEvent {
    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        r#type: Utf16String,
        event_init_dict: RTCPeerConnectionIceErrorEventInit,
    ) -> WebIdlResult<Ref<RTCPeerConnectionIceErrorEvent>> {
        let event_init: &EventInit = &event_init_dict.parent;
        let event = CppEvent::create_for_owner(
            cx.realm(),
            &r#type,
            event_init.bubbles,
            event_init.cancelable,
            event_init.composed,
        );
        let object = allocate(cx.vm(), |_| RTCPeerConnectionIceErrorEvent { event });
        object.event.set_owner(object);
        Ok(object)
    }

    pub(crate) fn event(&self) -> &CppEvent {
        &self.event
    }
}
