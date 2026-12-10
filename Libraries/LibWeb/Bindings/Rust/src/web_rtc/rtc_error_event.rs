/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! RTCErrorEvent, https://w3c.github.io/webrtc-pc/#rtcerrorevent-interface

use core::ffi::c_void;
use core::ptr::NonNull;

use crate::bindings::WebIdlResult;
use crate::bindings::event_target::CppEvent;
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::bindings::world::StoredValue;
use crate::dom::event::EventInit;
use ak::Utf16String;
use libjs_rust::api::Trace;

/// The dictionary RTCErrorEventInit of WebRTC/RTCErrorEvent.idl.
#[cfg_attr(
    web_idl_bindings,
    expect(dead_code, reason = "the event keeps none of the members yet")
)]
pub(crate) struct RTCErrorEventInit {
    pub(crate) parent: EventInit,
    pub(crate) error: StoredValue,
}

// https://w3c.github.io/webrtc-pc/#rtcerrorevent-interface
// NB: Only its constructor makes one, which keeps none of what it is given yet.
#[derive(Trace)]
pub(crate) struct RTCErrorEvent {
    event: CppEvent,
}

impl Wrappable for RTCErrorEvent {
    fn cpp_parent(&self) -> Option<NonNull<c_void>> {
        self.event.as_cpp_parent()
    }
}

impl RTCErrorEvent {
    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        r#type: Utf16String,
        event_init_dict: RTCErrorEventInit,
    ) -> WebIdlResult<Ref<RTCErrorEvent>> {
        let event_init: &EventInit = &event_init_dict.parent;
        let event = CppEvent::create_for_owner(
            cx.realm(),
            &r#type,
            event_init.bubbles,
            event_init.cancelable,
            event_init.composed,
        );
        let object = allocate(cx.vm(), |_| RTCErrorEvent { event });
        object.event.set_owner(object);
        Ok(object)
    }

    pub(crate) fn event(&self) -> &CppEvent {
        &self.event
    }
}
