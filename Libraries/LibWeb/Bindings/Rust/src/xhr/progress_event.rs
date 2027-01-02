/*
 * Copyright (c) 2021, the SerenityOS developers.
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! ProgressEvent, https://xhr.spec.whatwg.org/#interface-progressevent

use ak::Utf16String;
use libjs_rust::api::{Trace, Vm};
use libsnapshot_rust::Snapshot;

use crate::bindings::WebIdlResult;
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::dom::event::inherits_event;
use crate::dom::event::{Event, EventInit};

// https://xhr.spec.whatwg.org/#dictdef-progresseventinit
pub(crate) struct ProgressEventInit {
    pub(crate) parent: EventInit,
    pub(crate) length_computable: bool,
    pub(crate) loaded: f64,
    pub(crate) total: f64,
}

// https://xhr.spec.whatwg.org/#interface-progressevent
#[derive(Snapshot, Trace)]
#[repr(C)]
pub(crate) struct ProgressEvent {
    #[snapshot("Event")]
    event: Event,
    #[snapshot("lengthComputable")]
    length_computable: bool,
    #[snapshot("loaded")]
    loaded: f64,
    #[snapshot("total")]
    total: f64,
}

inherits_event!(ProgressEvent, Event, event);

impl Wrappable for ProgressEvent {}

// https://xhr.spec.whatwg.org/#interface-progressevent
impl ProgressEvent {
    pub(crate) fn create(vm: &Vm, event_name: &Utf16String, event_init: ProgressEventInit) -> Ref<ProgressEvent> {
        let event = Event::new::<ProgressEvent>(event_name, &event_init.parent);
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
        Ok(Self::create(cx.vm(), &r#type, event_init_dict))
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
