/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! SFrameTransformErrorEvent, https://w3c.github.io/webrtc-encoded-transform/#sframetransformerrorevent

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

// https://w3c.github.io/webrtc-encoded-transform/#enumdef-sframetransformerroreventtype
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum SFrameTransformErrorEventType {
    Authentication,
    KeyID,
    Syntax,
}

/// The dictionary SFrameTransformErrorEventInit of WebRTC/SFrameTransformErrorEvent.idl.
#[cfg_attr(
    web_idl_bindings,
    expect(dead_code, reason = "the event keeps none of the members yet")
)]
pub(crate) struct SFrameTransformErrorEventInit {
    pub(crate) parent: EventInit,
    pub(crate) error_type: SFrameTransformErrorEventType,
    pub(crate) frame: StoredValue,
    pub(crate) key_id: Option<Option<u64>>,
}

// https://w3c.github.io/webrtc-encoded-transform/#sframetransformerrorevent
// NB: Only its constructor makes one, which keeps none of what it is given yet.
#[derive(Trace)]
pub(crate) struct SFrameTransformErrorEvent {
    event: CppEvent,
}

impl Wrappable for SFrameTransformErrorEvent {
    fn cpp_parent(&self) -> Option<NonNull<c_void>> {
        self.event.as_cpp_parent()
    }
}

impl SFrameTransformErrorEvent {
    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        r#type: Utf16String,
        event_init_dict: SFrameTransformErrorEventInit,
    ) -> WebIdlResult<Ref<SFrameTransformErrorEvent>> {
        let event_init: &EventInit = &event_init_dict.parent;
        let event = CppEvent::create_for_owner(
            cx.realm(),
            &r#type,
            event_init.bubbles,
            event_init.cancelable,
            event_init.composed,
        );
        let object = allocate(cx.vm(), |_| SFrameTransformErrorEvent { event });
        object.event.set_owner(object);
        Ok(object)
    }

    pub(crate) fn event(&self) -> &CppEvent {
        &self.event
    }
}
