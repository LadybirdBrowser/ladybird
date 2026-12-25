/*
 * Copyright (c) 2021-2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! PageTransitionEvent, https://html.spec.whatwg.org/multipage/nav-history-apis.html#pagetransitionevent

use ak::{Utf16FlyString, Utf16String};
use libjs_rust::api::{Trace, Vm};
use libweb_rust::dom::event::EventRef;
use libweb_rust::dom::event_target::EventTargetCell;

use crate::bindings::WebIdlResult;
use crate::bindings::event_target::current_high_resolution_time;
use crate::bindings::global_object::CppWindow;
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::world::{BrandedCallContext, on_main_thread};
use crate::dom::event::inherits_event;
use crate::dom::event::{AnyEvent, Event, EventInit};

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

inherits_event!(PageTransitionEvent, Event, event);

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

pub(crate) fn create_page_transition_event(
    window: &EventTargetCell,
    event_name: Utf16FlyString,
    persisted: bool,
) -> EventRef {
    let vm = Vm::of_this_thread();
    let window =
        CppWindow::of_event_target(on_main_thread(vm), window).expect("page transition events are fired at a Window");
    let event = PageTransitionEvent::create(
        vm,
        current_high_resolution_time(window.realm()),
        &event_name.into(),
        PageTransitionEventInit {
            parent: EventInit {
                bubbles: true,
                cancelable: true,
                composed: false,
            },
            persisted,
        },
    );
    AnyEvent::from(event).event_ref()
}
