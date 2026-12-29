/*
 * Copyright (c) 2023, Kenneth Myhra <kennethmyhra@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! FormDataEvent, https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#the-formdataevent-interface

use ak::Utf16String;
use libjs_rust::api::{Trace, Vm};
use libweb_rust::dom::bindings::InterfaceObjectRef;
use libweb_rust::dom::event::EventRef;

use crate::bindings::WebIdlResult;
use crate::bindings::interface::{Ref, Wrappable, allocate, interface_cell};
use crate::bindings::world::BrandedCallContext;
use crate::dom::event::inherits_event;
use crate::dom::event::{AnyEvent, Event, EventInit};
use crate::xhr::form_data::FormData;

/// The dictionary FormDataEventInit of HTML/FormDataEvent.idl.
pub(crate) struct FormDataEventInit {
    pub(crate) parent: EventInit,
    pub(crate) form_data: Ref<FormData>,
}

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#formdataevent
#[derive(Trace)]
#[repr(C)]
pub(crate) struct FormDataEvent {
    event: Event,
    form_data: Ref<FormData>,
}

inherits_event!(FormDataEvent, Event, event);

impl Wrappable for FormDataEvent {}

impl FormDataEvent {
    pub(crate) fn create(vm: &Vm, event_name: &Utf16String, event_init: FormDataEventInit) -> Ref<FormDataEvent> {
        let event = Event::new::<FormDataEvent>(event_name, &event_init.parent);
        allocate(vm, |_| FormDataEvent {
            event,
            form_data: event_init.form_data,
        })
    }

    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        r#type: Utf16String,
        event_init_dict: FormDataEventInit,
    ) -> WebIdlResult<Ref<FormDataEvent>> {
        Ok(Self::create(cx.vm(), &r#type, event_init_dict))
    }

    // https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-formdataevent-formdata
    pub(crate) fn form_data(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<FormData>> {
        Ok(self.form_data)
    }
}

/// See [`libweb_rust::dom::dispatch::EventHooks`].
pub(crate) fn create_formdata_event(form_data: InterfaceObjectRef) -> EventRef {
    let event_init = FormDataEventInit {
        parent: EventInit {
            bubbles: true,
            ..EventInit::default()
        },
        form_data: interface_cell(&form_data).object::<FormData>(),
    };
    let event = FormDataEvent::create(Vm::of_this_thread(), &ak::fly_string!("formdata").into(), event_init);
    AnyEvent::from(event).event_ref()
}
