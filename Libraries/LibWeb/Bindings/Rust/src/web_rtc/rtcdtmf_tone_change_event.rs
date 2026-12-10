/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! RTCDTMFToneChangeEvent, https://w3c.github.io/webrtc-pc/#rtcdtmftonechangeevent

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;
use libjs_rust::api::Trace;

use crate::bindings::WebIdlResult;
use crate::bindings::event_target::CppEvent;
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::dom::event::EventInit;

/// The dictionary RTCDTMFToneChangeEventInit of WebRTC/RTCDTMFToneChangeEvent.idl.
#[cfg_attr(
    web_idl_bindings,
    expect(dead_code, reason = "the event keeps none of the members yet")
)]
pub(crate) struct RTCDTMFToneChangeEventInit {
    pub(crate) parent: EventInit,
    pub(crate) tone: Utf16String,
}

// https://w3c.github.io/webrtc-pc/#rtcdtmftonechangeevent
// NB: Only its constructor makes one, which keeps none of what it is given yet.
#[derive(Trace)]
pub(crate) struct RTCDTMFToneChangeEvent {
    event: CppEvent,
}

impl Wrappable for RTCDTMFToneChangeEvent {
    fn cpp_parent(&self) -> Option<NonNull<c_void>> {
        self.event.as_cpp_parent()
    }
}

impl RTCDTMFToneChangeEvent {
    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        r#type: Utf16String,
        event_init_dict: RTCDTMFToneChangeEventInit,
    ) -> WebIdlResult<Ref<RTCDTMFToneChangeEvent>> {
        let event_init: &EventInit = &event_init_dict.parent;
        let event = CppEvent::create_for_owner(
            cx.realm(),
            &r#type,
            event_init.bubbles,
            event_init.cancelable,
            event_init.composed,
        );
        let object = allocate(cx.vm(), |_| RTCDTMFToneChangeEvent { event });
        object.event.set_owner(object);
        Ok(object)
    }

    pub(crate) fn event(&self) -> &CppEvent {
        &self.event
    }
}
