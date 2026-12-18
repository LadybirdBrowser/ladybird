/*
 * Copyright (c) 2024, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! PopStateEvent, https://html.spec.whatwg.org/multipage/nav-history-apis.html#popstateevent

use core::ffi::c_void;
use core::mem::offset_of;

use ak::Utf16String;
use libjs_rust::api::{Trace, Vm};

use crate::bindings::WebIdlResult;
use crate::bindings::event_target::current_high_resolution_time;
use crate::bindings::interface::{Inherits, InterfaceCell, Ref, Wrappable, allocate, cell_into_abi};
use crate::bindings::lent_string::LentUtf16FlyString;
use crate::bindings::world::{self, BrandedCallContext, StoredValue};
use crate::dom::event::{Event, EventInit};
use crate::html::history::history_state;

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

impl Inherits<Event> for PopStateEvent {
    const PARENT_IS_AT_START: bool = offset_of!(Self, event) == 0;

    fn parent(&self) -> &Event {
        &self.event
    }
}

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

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_pop_state_event_create(
    time_stamp: f64,
    r#type: LentUtf16FlyString<'_>,
    history: &InterfaceCell,
) -> *mut c_void {
    let state = history_state(history);
    let vm = Vm::of_this_thread();
    let event_init = PopStateEventInit {
        parent: EventInit::default(),
        state,
        has_ua_visual_transition: false,
    };
    let r#type: Utf16String = r#type.to_utf16_fly_string().into();
    let event = PopStateEvent::create(vm, time_stamp, &r#type, event_init);
    cell_into_abi(event)
}
