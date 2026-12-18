/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! MediaStreamTrackEvent, https://w3c.github.io/mediacapture-main/#mediastreamtrackevent

use core::mem::offset_of;

use ak::Utf16String;
use libjs_rust::api::{Gc, Realm, Trace, Vm};

use crate::bindings::WebIdlResult;
use crate::bindings::conversions::CppInterface;
use crate::bindings::cpp_cell::CppCell;
use crate::bindings::interface::{Inherits, Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::css::css_rule::wrap_cpp_cell;
use crate::dom::event::{Event, EventInit};

/// The dictionary MediaStreamTrackEventInit of MediaCapture/MediaStreamTrackEvent.idl.
pub(crate) struct MediaStreamTrackEventInit {
    pub(crate) parent: EventInit,
    pub(crate) track: CppInterface,
}

// https://w3c.github.io/mediacapture-main/#mediastreamtrackevent
#[derive(Trace)]
#[repr(C)]
pub(crate) struct MediaStreamTrackEvent {
    event: Event,
    track: CppCell,
}

impl Inherits<Event> for MediaStreamTrackEvent {
    const PARENT_IS_AT_START: bool = offset_of!(Self, event) == 0;

    fn parent(&self) -> &Event {
        &self.event
    }
}

impl Wrappable for MediaStreamTrackEvent {}

impl MediaStreamTrackEvent {
    pub(crate) fn create(
        vm: &Vm,
        realm: Gc<Realm>,
        event_name: &Utf16String,
        event_init: &EventInit,
        track: CppCell,
    ) -> Ref<MediaStreamTrackEvent> {
        let event = Event::new::<MediaStreamTrackEvent>(realm, event_name, event_init);
        allocate(vm, |_| MediaStreamTrackEvent { event, track })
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

    pub(crate) fn track(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<CppInterface> {
        Ok(wrap_cpp_cell(cx, &self.track))
    }
}
