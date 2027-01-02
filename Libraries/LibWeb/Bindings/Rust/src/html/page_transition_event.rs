/*
 * Copyright (c) 2021-2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! PageTransitionEvent, https://html.spec.whatwg.org/multipage/nav-history-apis.html#pagetransitionevent

use ak::{Utf16FlyString, Utf16String};
use libjs_rust::api::{Trace, Vm};
use libsnapshot_rust::Snapshot;
use libweb_rust::dom::event::EventRef;

use crate::bindings::WebIdlResult;
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::dom::event::inherits_event;
use crate::dom::event::{AnyEvent, Event, EventInit};

/// The dictionary PageTransitionEventInit of HTML/PageTransitionEvent.idl.
pub(crate) struct PageTransitionEventInit {
    pub(crate) parent: EventInit,
    pub(crate) persisted: bool,
}

// https://html.spec.whatwg.org/multipage/nav-history-apis.html#pagetransitionevent
#[derive(Snapshot, Trace)]
#[repr(C)]
pub(crate) struct PageTransitionEvent {
    #[snapshot("Event")]
    event: Event,
    #[snapshot("persisted")]
    persisted: bool,
}

inherits_event!(PageTransitionEvent, Event, event);

impl Wrappable for PageTransitionEvent {}

impl PageTransitionEvent {
    pub(crate) fn create(
        vm: &Vm,
        event_name: &Utf16String,
        event_init: PageTransitionEventInit,
    ) -> Ref<PageTransitionEvent> {
        let event = Event::new::<PageTransitionEvent>(event_name, &event_init.parent);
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
        Ok(Self::create(cx.vm(), &r#type, event_init_dict))
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-pagetransitionevent-persisted
    pub(crate) fn persisted(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        Ok(self.persisted)
    }
}

pub(crate) fn create_page_transition_event(event_name: Utf16FlyString, persisted: bool) -> EventRef {
    let vm = Vm::of_this_thread();
    let event = PageTransitionEvent::create(
        vm,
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
