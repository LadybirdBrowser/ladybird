/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! TimeEvent, https://svgwg.org/specs/animations/#InterfaceTimeEvent

use core::cell::Cell;
use core::mem::offset_of;

use ak::Utf16String;
use libjs_rust::api::{Trace, Vm};

use crate::bindings::WebIdlResult;
use crate::bindings::conversions::CppInterface;
use crate::bindings::interface::{Inherits, Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::dom::event::{Event, EventInit};

// https://svgwg.org/specs/animations/#InterfaceTimeEvent
#[derive(Trace)]
#[repr(C)]
pub(crate) struct TimeEvent {
    event: Event,
    view: Cell<Option<CppInterface>>,
    detail: Cell<i32>,
}

impl Inherits<Event> for TimeEvent {
    const PARENT_IS_AT_START: bool = offset_of!(Self, event) == 0;

    fn parent(&self) -> &Event {
        &self.event
    }
}

impl Wrappable for TimeEvent {}

impl TimeEvent {
    /// A new trusted TimeEvent whose time stamp is the given one, for the implementation to fire.
    pub(crate) fn create(
        vm: &Vm,
        time_stamp: f64,
        r#type: &Utf16String,
        view: Option<CppInterface>,
        detail: i32,
    ) -> Ref<Self> {
        let event = Event::new_at::<TimeEvent>(time_stamp, r#type, &EventInit::default());
        allocate(vm, |_| Self {
            event,
            view: Cell::new(view),
            detail: Cell::new(detail),
        })
    }

    pub(crate) fn view(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<CppInterface>> {
        Ok(self.view.get())
    }

    pub(crate) fn detail(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<i32> {
        Ok(self.detail.get())
    }

    // https://svgwg.org/specs/animations/#__svg__TimeEvent__initTimeEvent
    pub(crate) fn init_time_event(
        &self,
        _: &BrandedCallContext<'_>,
        type_arg: Utf16String,
        view_arg: Option<CppInterface>,
        detail_arg: i32,
    ) -> WebIdlResult<()> {
        // The initTimeEvent method is used to initialize the value of a TimeEvent created with
        // document.createEvent(). This method may only be called before the TimeEvent has been dispatched via the
        // dispatchEvent method, though it may be called multiple times during that phase if necessary. If called
        // multiple times, the final invocation takes precedence.
        if self.event.core().dispatch() {
            return Ok(());
        }

        // NB: Time events neither bubble nor are cancelable.
        self.event.initialize(&type_arg, false, false);
        self.view.set(view_arg);
        self.detail.set(detail_arg);
        Ok(())
    }
}
