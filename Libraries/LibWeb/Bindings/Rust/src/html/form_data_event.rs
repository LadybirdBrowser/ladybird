/*
 * Copyright (c) 2023, Kenneth Myhra <kennethmyhra@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! FormDataEvent, https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#the-formdataevent-interface

use core::ffi::c_void;
use core::mem::offset_of;

use ak::Utf16String;
use libjs_rust::api::{Trace, Vm};

use crate::bindings::WebIdlResult;
use crate::bindings::event_target::current_high_resolution_time;
use crate::bindings::interface::{Inherits, InterfaceCell, Ref, Wrappable, allocate, cell_into_abi};
use crate::bindings::lent_string::LentUtf16FlyString;
use crate::bindings::world::BrandedCallContext;
use crate::dom::event::{Event, EventInit};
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

impl Inherits<Event> for FormDataEvent {
    const PARENT_IS_AT_START: bool = offset_of!(Self, event) == 0;

    fn parent(&self) -> &Event {
        &self.event
    }
}

impl Wrappable for FormDataEvent {}

impl FormDataEvent {
    pub(crate) fn create(
        vm: &Vm,
        time_stamp: f64,
        event_name: &Utf16String,
        event_init: FormDataEventInit,
    ) -> Ref<FormDataEvent> {
        let event = Event::new_at::<FormDataEvent>(time_stamp, event_name, &event_init.parent);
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
        Ok(Self::create(
            cx.vm(),
            current_high_resolution_time(cx.realm()),
            &r#type,
            event_init_dict,
        ))
    }

    // https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-formdataevent-formdata
    pub(crate) fn form_data(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<FormData>> {
        Ok(self.form_data)
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_form_data_event_create(
    time_stamp: f64,
    r#type: LentUtf16FlyString<'_>,
    bubbles: bool,
    cancelable: bool,
    composed: bool,
    form_data: &InterfaceCell,
) -> *mut c_void {
    let vm = Vm::of_this_thread();
    let event_init = FormDataEventInit {
        parent: EventInit {
            bubbles,
            cancelable,
            composed,
        },
        form_data: form_data.object::<FormData>(),
    };
    let r#type: Utf16String = r#type.to_utf16_fly_string().into();
    let event = FormDataEvent::create(vm, time_stamp, &r#type, event_init);
    cell_into_abi(event)
}
