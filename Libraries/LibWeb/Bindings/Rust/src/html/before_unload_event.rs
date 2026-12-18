/*
 * Copyright (c) 2024, Tim Ledbetter <tim.ledbetter@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! BeforeUnloadEvent, https://html.spec.whatwg.org/multipage/nav-history-apis.html#the-beforeunloadevent-interface

use core::cell::RefCell;
use core::ffi::c_void;
use core::mem::offset_of;

use ak::Utf16String;
use libjs_rust::api::{Trace, Vm};
use libweb_rust::dom::event::EventCell;

use crate::bindings::WebIdlResult;
use crate::bindings::interface::{Inherits, Ref, Wrappable, allocate, cell_into_abi};
use crate::bindings::lent_string::LentUtf16FlyString;
use crate::bindings::world::BrandedCallContext;
use crate::dom::event::{AnyEvent, Event, EventInit};

// https://html.spec.whatwg.org/multipage/nav-history-apis.html#beforeunloadevent
#[derive(Trace)]
#[repr(C)]
pub(crate) struct BeforeUnloadEvent {
    event: Event,
    #[gc(untraced)]
    return_value: RefCell<Utf16String>,
}

impl Inherits<Event> for BeforeUnloadEvent {
    const PARENT_IS_AT_START: bool = offset_of!(Self, event) == 0;

    fn parent(&self) -> &Event {
        &self.event
    }
}

impl Wrappable for BeforeUnloadEvent {}

impl BeforeUnloadEvent {
    fn create(vm: &Vm, time_stamp: f64, event_name: &Utf16String, event_init: &EventInit) -> Ref<BeforeUnloadEvent> {
        let event = Event::new_at::<BeforeUnloadEvent>(time_stamp, event_name, event_init);
        allocate(vm, |_| BeforeUnloadEvent {
            event,
            return_value: RefCell::new(Utf16String::from_utf8("")),
        })
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-beforeunloadevent-returnvalue
    pub(crate) fn return_value(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(self.return_value.borrow().clone())
    }

    /// Whether the value of the returnValue attribute is the empty string.
    pub(crate) fn return_value_is_empty(&self) -> bool {
        self.return_value.borrow().is_empty()
    }

    /// Sets the value of the returnValue attribute.
    pub(crate) fn set_return_value_to(&self, return_value: Utf16String) {
        *self.return_value.borrow_mut() = return_value;
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-beforeunloadevent-returnvalue
    pub(crate) fn set_return_value(&self, _: &BrandedCallContext<'_>, return_value: Utf16String) -> WebIdlResult<()> {
        *self.return_value.borrow_mut() = return_value;
        Ok(())
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_before_unload_event_create(
    time_stamp: f64,
    r#type: LentUtf16FlyString<'_>,
    bubbles: bool,
    cancelable: bool,
    composed: bool,
) -> *mut c_void {
    let vm = Vm::of_this_thread();
    let event_init = EventInit {
        bubbles,
        cancelable,
        composed,
    };
    let r#type: Utf16String = r#type.to_utf16_fly_string().into();
    let event = BeforeUnloadEvent::create(vm, time_stamp, &r#type, &event_init);
    cell_into_abi(event)
}

pub(crate) fn create_before_unload_event_for_create_event(vm: &Vm, time_stamp: f64) -> Ref<BeforeUnloadEvent> {
    let event_init = EventInit::default();
    BeforeUnloadEvent::create(vm, time_stamp, &Utf16String::from_utf8(""), &event_init)
}

/// Returns false if the event is not a BeforeUnloadEvent. The caller adopts `return_value`.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_before_unload_event_return_value(event: &EventCell, return_value: &mut usize) -> bool {
    let Some(event) = AnyEvent::of_cell(event).downcast::<BeforeUnloadEvent>() else {
        return false;
    };
    *return_value = event.return_value.borrow().clone().into_raw();
    true
}
