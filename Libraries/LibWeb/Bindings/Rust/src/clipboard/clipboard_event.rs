/*
 * Copyright (c) 2024, Tim Flynn <trflynn89@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! ClipboardEvent, https://w3c.github.io/clipboard-apis/#clipboardevent

use core::mem::offset_of;

use ak::Utf16String;
use libjs_rust::api::{Trace, Vm};

use crate::bindings::WebIdlResult;
use crate::bindings::event_target::current_high_resolution_time;
use crate::bindings::interface::{Inherits, Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::dom::event::{Event, EventInit};
use crate::html::data_transfer::DataTransfer;

/// The dictionary ClipboardEventInit of Clipboard/ClipboardEvent.idl.
pub(crate) struct ClipboardEventInit {
    pub(crate) parent: EventInit,
    pub(crate) clipboard_data: Option<Ref<DataTransfer>>,
}

// https://w3c.github.io/clipboard-apis/#clipboardevent
#[derive(Trace)]
#[repr(C)]
pub(crate) struct ClipboardEvent {
    event: Event,
    clipboard_data: Option<Ref<DataTransfer>>,
}

impl Inherits<Event> for ClipboardEvent {
    const PARENT_IS_AT_START: bool = offset_of!(Self, event) == 0;

    fn parent(&self) -> &Event {
        &self.event
    }
}

impl Wrappable for ClipboardEvent {}

impl ClipboardEvent {
    pub(crate) fn create(
        vm: &Vm,
        time_stamp: f64,
        event_name: &Utf16String,
        event_init: &EventInit,
        clipboard_data: Option<Ref<DataTransfer>>,
    ) -> Ref<ClipboardEvent> {
        let event = Event::new_at::<ClipboardEvent>(time_stamp, event_name, event_init);
        allocate(vm, |_| ClipboardEvent { event, clipboard_data })
    }

    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        r#type: Utf16String,
        event_init_dict: ClipboardEventInit,
    ) -> WebIdlResult<Ref<ClipboardEvent>> {
        Ok(Self::create(
            cx.vm(),
            current_high_resolution_time(cx.realm()),
            &r#type,
            &event_init_dict.parent,
            event_init_dict.clipboard_data,
        ))
    }

    pub(crate) fn clipboard_data(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<Ref<DataTransfer>>> {
        Ok(self.clipboard_data)
    }
}
