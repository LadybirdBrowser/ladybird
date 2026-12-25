/*
 * Copyright (c) 2024, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! PopStateEvent, https://html.spec.whatwg.org/multipage/nav-history-apis.html#popstateevent

use ak::Utf16String;
use libjs_rust::api::{Trace, Vm};

use crate::bindings::WebIdlResult;
use crate::bindings::event_target::current_high_resolution_time;
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::world::{self, BrandedCallContext, StoredValue};
use crate::dom::event::inherits_event;
use crate::dom::event::{Event, EventInit};

/// The dictionary PopStateEventInit of HTML/PopStateEvent.idl.
pub(crate) struct PopStateEventInit {
    pub(crate) parent: EventInit,
    pub(crate) state: StoredValue,
    pub(crate) has_ua_visual_transition: bool,
}

// https://html.spec.whatwg.org/multipage/nav-history-apis.html#popstateevent
#[derive(Trace)]
#[repr(C)]
pub(crate) struct PopStateEvent {
    event: Event,
    state: StoredValue,
    has_ua_visual_transition: bool,
}

inherits_event!(PopStateEvent, Event, event);

impl Wrappable for PopStateEvent {}

impl PopStateEvent {
    pub(crate) fn create(
        vm: &Vm,
        time_stamp: f64,
        event_name: &Utf16String,
        event_init: PopStateEventInit,
    ) -> Ref<PopStateEvent> {
        let event = Event::new_at::<PopStateEvent>(time_stamp, event_name, &event_init.parent);
        allocate(vm, |_| PopStateEvent {
            event,
            state: event_init.state,
            has_ua_visual_transition: event_init.has_ua_visual_transition,
        })
    }

    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        r#type: Utf16String,
        event_init_dict: PopStateEventInit,
    ) -> WebIdlResult<Ref<PopStateEvent>> {
        Ok(Self::create(
            cx.vm(),
            current_high_resolution_time(cx.realm()),
            &r#type,
            event_init_dict,
        ))
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-popstateevent-state
    pub(crate) fn state<'w>(&self, cx: &mut BrandedCallContext<'w>) -> WebIdlResult<world::Value<'w>> {
        Ok(self.state.load(cx))
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-popstateevent-hasuavisualtransition
    pub(crate) fn has_ua_visual_transition(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        Ok(self.has_ua_visual_transition)
    }
}
