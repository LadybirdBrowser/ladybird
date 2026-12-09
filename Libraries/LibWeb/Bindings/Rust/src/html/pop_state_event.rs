/*
 * Copyright (c) 2024, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! PopStateEvent, https://html.spec.whatwg.org/multipage/nav-history-apis.html#popstateevent

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;
use libjs_rust::api::{Trace, Vm};

use crate::bindings::event_target::{CppEvent, current_high_resolution_time};
use crate::bindings::interface::{InterfaceCell, Ref, Wrappable, allocate};
use crate::bindings::lent_string::LentUtf16FlyString;
use crate::bindings::world::{self, BrandedCallContext, StoredValue};
use crate::bindings::{CallContext, WebIdlResult};
use crate::dom::event::EventInit;
use crate::html::history::history_state;

/// The dictionary PopStateEventInit of HTML/PopStateEvent.idl.
pub(crate) struct PopStateEventInit {
    pub(crate) parent: EventInit,
    pub(crate) state: StoredValue,
    pub(crate) has_ua_visual_transition: bool,
}

// https://html.spec.whatwg.org/multipage/nav-history-apis.html#popstateevent
#[derive(Trace)]
pub(crate) struct PopStateEvent {
    event: CppEvent,
    state: StoredValue,
    has_ua_visual_transition: bool,
}

impl Wrappable for PopStateEvent {
    fn cpp_parent(&self) -> Option<NonNull<c_void>> {
        self.event.as_cpp_parent()
    }
}

impl PopStateEvent {
    pub(crate) fn create(
        vm: &Vm,
        time_stamp: f64,
        event_name: &Utf16String,
        event_init: PopStateEventInit,
    ) -> Ref<PopStateEvent> {
        let event = CppEvent::create_for_owner_at(
            time_stamp,
            event_name,
            event_init.parent.bubbles,
            event_init.parent.cancelable,
            event_init.parent.composed,
        );
        let object = allocate(vm, |_| PopStateEvent {
            event,
            state: event_init.state,
            has_ua_visual_transition: event_init.has_ua_visual_transition,
        });
        object.event.set_owner(object);
        object
    }

    pub(crate) fn construct(
        cx: &mut CallContext,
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

    pub(crate) fn event(&self) -> &CppEvent {
        &self.event
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-popstateevent-state
    pub(crate) fn state<'w>(&self, cx: &mut BrandedCallContext<'w>) -> WebIdlResult<world::Value<'w>> {
        Ok(self.state.load(cx))
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-popstateevent-hasuavisualtransition
    pub(crate) fn has_ua_visual_transition(&self, _: &mut CallContext) -> WebIdlResult<bool> {
        Ok(self.has_ua_visual_transition)
    }
}

/// The Event of a new trusted PopStateEvent in the realm, with the state attribute initialized to the history object's
/// state, for the implementation to fire.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_pop_state_event_create(
    time_stamp: f64,
    r#type: LentUtf16FlyString<'_>,
    history: &InterfaceCell,
) -> *mut c_void {
    let state = history_state(history);
    let vm = Vm::of_this_thread();
    let event_init = PopStateEventInit {
        parent: EventInit {
            bubbles: false,
            cancelable: false,
            composed: false,
        },
        state,
        has_ua_visual_transition: false,
    };
    let r#type: Utf16String = r#type.to_utf16_fly_string().into();
    let event = PopStateEvent::create(vm, time_stamp, &r#type, event_init);
    event.event().as_ptr()
}
