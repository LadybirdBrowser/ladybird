/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! MediaStreamTrackEvent, https://w3c.github.io/mediacapture-main/#mediastreamtrackevent

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;
use libjs_rust::api::{Gc, Realm, Trace, Vm};

use crate::bindings::WebIdlResult;
use crate::bindings::conversions::CppInterface;
use crate::bindings::cpp_cell::CppCell;
use crate::bindings::event_target::CppEvent;
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::css::css_rule::wrap_cpp_cell;
use crate::dom::event::EventInit;

/// The dictionary MediaStreamTrackEventInit of MediaCapture/MediaStreamTrackEvent.idl.
pub(crate) struct MediaStreamTrackEventInit {
    pub(crate) parent: EventInit,
    pub(crate) track: CppInterface,
}

// https://w3c.github.io/mediacapture-main/#mediastreamtrackevent
#[derive(Trace)]
pub(crate) struct MediaStreamTrackEvent {
    event: CppEvent,
    track: CppCell,
}

impl Wrappable for MediaStreamTrackEvent {
    fn cpp_parent(&self) -> Option<NonNull<c_void>> {
        self.event.as_cpp_parent()
    }
}

impl MediaStreamTrackEvent {
    pub(crate) fn create(
        vm: &Vm,
        realm: Gc<Realm>,
        event_name: &Utf16String,
        event_init: &EventInit,
        track: CppCell,
    ) -> Ref<MediaStreamTrackEvent> {
        let event = CppEvent::create_for_owner(
            realm,
            event_name,
            event_init.bubbles,
            event_init.cancelable,
            event_init.composed,
        );
        let object = allocate(vm, |_| MediaStreamTrackEvent { event, track });
        object.event.set_owner(object);
        object
    }

    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        r#type: Utf16String,
        event_init_dict: MediaStreamTrackEventInit,
    ) -> WebIdlResult<Ref<MediaStreamTrackEvent>> {
        let track = event_init_dict.track.cell();
        Ok(Self::create(
            cx.vm(),
            cx.realm(),
            &r#type,
            &event_init_dict.parent,
            track,
        ))
    }

    pub(crate) fn event(&self) -> &CppEvent {
        &self.event
    }

    pub(crate) fn track(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<CppInterface> {
        Ok(wrap_cpp_cell(cx, &self.track))
    }
}
