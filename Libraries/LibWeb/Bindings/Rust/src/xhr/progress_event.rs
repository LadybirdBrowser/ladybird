/*
 * Copyright (c) 2021, the SerenityOS developers.
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! ProgressEvent, https://xhr.spec.whatwg.org/#interface-progressevent

use core::mem::offset_of;

use ak::Utf16String;
use libjs_rust::api::{Gc, Realm, Trace, Vm};

use crate::bindings::WebIdlResult;
use crate::bindings::interface::{Inherits, Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::dom::event::{Event, EventInit};

// https://xhr.spec.whatwg.org/#dictdef-progresseventinit
pub(crate) struct ProgressEventInit {
    pub(crate) parent: EventInit,
    pub(crate) length_computable: bool,
    pub(crate) loaded: f64,
    pub(crate) total: f64,
}

// https://xhr.spec.whatwg.org/#interface-progressevent
#[derive(Trace)]
#[repr(C)]
pub(crate) struct ProgressEvent {
    event: Event,
    length_computable: bool,
    loaded: f64,
    total: f64,
}

impl Inherits<Event> for ProgressEvent {
    const PARENT_IS_AT_START: bool = offset_of!(Self, event) == 0;

    fn parent(&self) -> &Event {
        &self.event
    }
}

impl Wrappable for ProgressEvent {}

// https://xhr.spec.whatwg.org/#interface-progressevent
impl ProgressEvent {
    pub(crate) fn create(
        vm: &Vm,
        realm: Gc<Realm>,
        event_name: &Utf16String,
        event_init: ProgressEventInit,
    ) -> Ref<ProgressEvent> {
        let event = Event::new::<ProgressEvent>(realm, event_name, &event_init.parent);
        allocate(vm, |_| ProgressEvent {
            event,
            length_computable: event_init.length_computable,
            loaded: event_init.loaded,
            total: event_init.total,
        })
    }

    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        r#type: Utf16String,
        event_init_dict: ProgressEventInit,
    ) -> WebIdlResult<Ref<ProgressEvent>> {
        Ok(Self::create(cx.vm(), cx.realm(), &r#type, event_init_dict))
    }

    pub(crate) fn length_computable(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        Ok(self.length_computable)
    }

    pub(crate) fn loaded(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
        Ok(self.loaded)
    }

    pub(crate) fn total(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
        Ok(self.total)
    }
}
