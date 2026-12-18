/*
 * Copyright (c) 2021, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! PageTransitionEvent, https://html.spec.whatwg.org/multipage/nav-history-apis.html#pagetransitionevent

use core::ffi::c_void;
use core::mem::offset_of;

use ak::Utf16String;
use libjs_rust::api::{Trace, Vm};

use crate::bindings::WebIdlResult;
use crate::bindings::event_target::current_high_resolution_time;
use crate::bindings::interface::{Inherits, Ref, Wrappable, allocate, cell_into_abi};
use crate::bindings::lent_string::LentUtf16FlyString;
use crate::bindings::world::BrandedCallContext;
use crate::dom::event::{Event, EventInit};

/// The dictionary PageTransitionEventInit of HTML/PageTransitionEvent.idl.
pub(crate) struct PageTransitionEventInit {
    pub(crate) parent: EventInit,
    pub(crate) persisted: bool,
}

// https://html.spec.whatwg.org/multipage/nav-history-apis.html#pagetransitionevent
#[derive(Trace)]
#[repr(C)]
pub(crate) struct PageTransitionEvent {
    event: Event,
    persisted: bool,
}

impl Inherits<Event> for PageTransitionEvent {
    const PARENT_IS_AT_START: bool = offset_of!(Self, event) == 0;

    fn parent(&self) -> &Event {
        &self.event
    }
}

impl Wrappable for PageTransitionEvent {}

impl PageTransitionEvent {
    pub(crate) fn create(
        vm: &Vm,
        time_stamp: f64,
        event_name: &Utf16String,
        event_init: PageTransitionEventInit,
    ) -> Ref<PageTransitionEvent> {
        let event = Event::new_at::<PageTransitionEvent>(time_stamp, event_name, &event_init.parent);
        allocate(vm, |_| PageTransitionEvent {
            event,
            persisted: event_init.persisted,
        })
    }

    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        r#type: Utf16String,
        event_init_dict: PageTransitionEventInit,
    ) -> WebIdlResult<Ref<PageTransitionEvent>> {
        Ok(Self::create(
            cx.vm(),
            current_high_resolution_time(cx.realm()),
            &r#type,
            event_init_dict,
        ))
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-pagetransitionevent-persisted
    pub(crate) fn persisted(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        Ok(self.persisted)
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_page_transition_event_create(
    time_stamp: f64,
    r#type: LentUtf16FlyString<'_>,
    bubbles: bool,
    cancelable: bool,
    composed: bool,
    persisted: bool,
) -> *mut c_void {
    let vm = Vm::of_this_thread();
    let event_init = PageTransitionEventInit {
        parent: EventInit {
            bubbles,
            cancelable,
            composed,
        },
        persisted,
    };
    let r#type: Utf16String = r#type.to_utf16_fly_string().into();
    let event = PageTransitionEvent::create(vm, time_stamp, &r#type, event_init);
    cell_into_abi(event)
}
