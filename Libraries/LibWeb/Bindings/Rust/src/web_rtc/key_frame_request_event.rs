/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! KeyFrameRequestEvent, https://w3c.github.io/webrtc-encoded-transform/#keyframerequestevent

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;
use libjs_rust::api::Trace;

use crate::bindings::WebIdlResult;
use crate::bindings::event_target::CppEvent;
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::dom::event::EventInit;

// https://w3c.github.io/webrtc-encoded-transform/#keyframerequestevent
// NB: Only its constructor makes one, which keeps none of what it is given yet.
#[derive(Trace)]
pub(crate) struct KeyFrameRequestEvent {
    event: CppEvent,
}

impl Wrappable for KeyFrameRequestEvent {
    fn cpp_parent(&self) -> Option<NonNull<c_void>> {
        self.event.as_cpp_parent()
    }
}

impl KeyFrameRequestEvent {
    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        r#type: Utf16String,
        _rid: Option<Utf16String>,
    ) -> WebIdlResult<Ref<KeyFrameRequestEvent>> {
        let event_init: &EventInit = &EventInit {
            bubbles: false,
            cancelable: false,
            composed: false,
        };
        let event = CppEvent::create_for_owner(
            cx.realm(),
            &r#type,
            event_init.bubbles,
            event_init.cancelable,
            event_init.composed,
        );
        let object = allocate(cx.vm(), |_| KeyFrameRequestEvent { event });
        object.event.set_owner(object);
        Ok(object)
    }

    pub(crate) fn event(&self) -> &CppEvent {
        &self.event
    }
}
