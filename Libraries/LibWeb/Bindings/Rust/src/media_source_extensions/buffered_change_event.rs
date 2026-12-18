/*
 * Copyright (c) 2024, Jelle Raaijmakers <jelle@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! BufferedChangeEvent, https://w3c.github.io/media-source/#bufferedchangeevent-interface

use core::mem::offset_of;

use ak::Utf16String;
use libjs_rust::api::Trace;

use crate::bindings::WebIdlResult;
use crate::bindings::interface::{Inherits, Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::dom::event::{Event, EventInit};
use crate::html::time_ranges::TimeRanges;

/// The dictionary BufferedChangeEventInit of MediaSourceExtensions/BufferedChangeEvent.idl.
pub(crate) struct BufferedChangeEventInit {
    pub(crate) parent: EventInit,
    #[allow(dead_code, reason = "the attributes that return the ranges are not implemented")]
    pub(crate) added_ranges: Option<Ref<TimeRanges>>,
    #[allow(dead_code, reason = "the attributes that return the ranges are not implemented")]
    pub(crate) removed_ranges: Option<Ref<TimeRanges>>,
}

// https://w3c.github.io/media-source/#bufferedchangeevent-interface
#[derive(Trace)]
#[repr(C)]
pub(crate) struct BufferedChangeEvent {
    event: Event,
}

impl Inherits<Event> for BufferedChangeEvent {
    const PARENT_IS_AT_START: bool = offset_of!(Self, event) == 0;

    fn parent(&self) -> &Event {
        &self.event
    }
}

impl Wrappable for BufferedChangeEvent {}

impl BufferedChangeEvent {
    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        r#type: Utf16String,
        event_init_dict: BufferedChangeEventInit,
    ) -> WebIdlResult<Ref<BufferedChangeEvent>> {
        let event_init = event_init_dict.parent;
        let event = Event::new::<BufferedChangeEvent>(cx.realm(), &r#type, &event_init);
        let object = allocate(cx.vm(), |_| BufferedChangeEvent { event });
        Ok(object)
    }
}
