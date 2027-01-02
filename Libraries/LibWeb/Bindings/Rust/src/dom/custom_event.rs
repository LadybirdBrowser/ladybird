/*
 * Copyright (c) 2021, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! CustomEvent, https://dom.spec.whatwg.org/#interface-customevent

use ak::Utf16String;
use libjs_rust::api::{RecordedCell, Trace, Value, Vm};
use libsnapshot_rust::Snapshot;

use crate::bindings::WebIdlResult;
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::world::{self, BrandedCallContext, StoredValue};
use crate::dom::event::inherits_event;
use crate::dom::event::{Event, EventInit};

/// The dictionary CustomEventInit of DOM/CustomEvent.idl.
pub(crate) struct CustomEventInit {
    pub(crate) parent: EventInit,
    pub(crate) detail: StoredValue,
}

// https://dom.spec.whatwg.org/#customevent
#[derive(Snapshot, Trace)]
#[repr(C)]
pub(crate) struct CustomEvent {
    #[snapshot("Event")]
    event: Event,
    // https://dom.spec.whatwg.org/#dom-customevent-initcustomevent-type-bubbles-cancelable-detail-detail
    #[snapshot("detail")]
    detail: RecordedCell<StoredValue>,
}

inherits_event!(CustomEvent, Event, event);

impl Wrappable for CustomEvent {}

impl CustomEvent {
    pub(crate) fn create(vm: &Vm, event_name: &Utf16String, event_init: CustomEventInit) -> Ref<CustomEvent> {
        let event = Event::new::<CustomEvent>(event_name, &event_init.parent);
        allocate(vm, |_| CustomEvent {
            event,
            detail: RecordedCell::new(event_init.detail),
        })
    }

    pub(crate) fn create_trusted(vm: &Vm, event_name: &Utf16String, detail: Value) -> Ref<CustomEvent> {
        let event_init = CustomEventInit {
            parent: EventInit::default(),
            detail: detail.into(),
        };
        Self::create(vm, event_name, event_init)
    }

    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        r#type: Utf16String,
        event_init_dict: CustomEventInit,
    ) -> WebIdlResult<Ref<CustomEvent>> {
        Ok(Self::create(cx.vm(), &r#type, event_init_dict))
    }

    // https://dom.spec.whatwg.org/#dom-customevent-detail
    pub(crate) fn detail<'w>(&self, cx: &mut BrandedCallContext<'w>) -> WebIdlResult<world::Value<'w>> {
        Ok(self.detail.get().load(cx))
    }

    // https://dom.spec.whatwg.org/#dom-customevent-initcustomevent
    pub(crate) fn init_custom_event<'w>(
        &self,
        _: &mut BrandedCallContext<'w>,
        r#type: Utf16String,
        bubbles: bool,
        cancelable: bool,
        detail: world::Value<'w>,
    ) -> WebIdlResult<()> {
        // 1. If this’s dispatch flag is set, then return.
        if self.event.core().dispatch() {
            return Ok(());
        }

        // 2. Initialize this with type, bubbles, and cancelable.
        self.event.initialize(&r#type, bubbles, cancelable);

        // 3. Set this’s detail attribute to detail.
        self.detail.set(StoredValue::store(detail));
        Ok(())
    }
}

pub(crate) fn create_custom_event_for_create_event(vm: &Vm) -> Ref<CustomEvent> {
    CustomEvent::create_trusted(vm, &Utf16String::from_utf8(""), Value::NULL)
}
