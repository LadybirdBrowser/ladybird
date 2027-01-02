/*
 * Copyright (c) 2024, Tim Ledbetter <tim.ledbetter@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! BeforeUnloadEvent, https://html.spec.whatwg.org/multipage/nav-history-apis.html#the-beforeunloadevent-interface

use core::cell::RefCell;

use ak::Utf16String;
use libjs_rust::api::{Trace, Vm};
use libsnapshot_rust::Snapshot;
use libweb_rust::dom::bindings::EventRef;
use libweb_rust::dom::event::EventCell;

use crate::bindings::WebIdlResult;
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::dom::event::inherits_event;
use crate::dom::event::{AnyEvent, Event, EventInit};

// https://html.spec.whatwg.org/multipage/nav-history-apis.html#beforeunloadevent
#[derive(Snapshot, Trace)]
#[repr(C)]
pub(crate) struct BeforeUnloadEvent {
    #[snapshot("Event")]
    event: Event,
    #[gc(untraced)]
    #[snapshot("returnValue")]
    return_value: RefCell<Utf16String>,
}

inherits_event!(BeforeUnloadEvent, Event, event);

impl Wrappable for BeforeUnloadEvent {}

impl BeforeUnloadEvent {
    fn create(vm: &Vm, event_name: &Utf16String, event_init: &EventInit) -> Ref<BeforeUnloadEvent> {
        let event = Event::new::<BeforeUnloadEvent>(event_name, event_init);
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

/// Creates the trusted beforeunload event that the document lifecycle in libweb_rust fires.
pub(crate) fn create_beforeunload_event() -> EventRef {
    let event_init = EventInit {
        cancelable: true,
        ..EventInit::default()
    };
    let event = BeforeUnloadEvent::create(
        Vm::of_this_thread(),
        &Utf16String::from_utf8("beforeunload"),
        &event_init,
    );
    AnyEvent::from(event).event_ref()
}

/// Whether the returnValue attribute of `event`, a BeforeUnloadEvent, is the empty string.
pub(crate) fn beforeunload_return_value_is_empty(event: &EventCell) -> bool {
    AnyEvent::of_cell(event)
        .downcast::<BeforeUnloadEvent>()
        .is_some_and(|event| event.return_value_is_empty())
}

pub(crate) fn create_before_unload_event_for_create_event(vm: &Vm) -> Ref<BeforeUnloadEvent> {
    let event_init = EventInit::default();
    BeforeUnloadEvent::create(vm, &Utf16String::from_utf8(""), &event_init)
}
