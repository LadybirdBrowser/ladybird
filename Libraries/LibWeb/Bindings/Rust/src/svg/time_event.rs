/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! TimeEvent, https://svgwg.org/specs/animations/#InterfaceTimeEvent

use core::cell::Cell;
use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;
use libjs_rust::api::{Trace, Vm};

use crate::bindings::WebIdlResult;
use crate::bindings::conversions::CppInterface;
use crate::bindings::event_target::CppEvent;
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;

// https://svgwg.org/specs/animations/#InterfaceTimeEvent
#[derive(Trace)]
pub(crate) struct TimeEvent {
    event: CppEvent,
    view: Cell<Option<CppInterface>>,
    detail: Cell<i32>,
}

impl Wrappable for TimeEvent {
    fn cpp_parent(&self) -> Option<NonNull<c_void>> {
        self.event.as_cpp_parent()
    }
}

impl TimeEvent {
    /// A new trusted TimeEvent whose time stamp is the given one, for the implementation to fire.
    pub(crate) fn create(
        vm: &Vm,
        time_stamp: f64,
        r#type: &Utf16String,
        view: Option<CppInterface>,
        detail: i32,
    ) -> Ref<Self> {
        let event = CppEvent::create_for_owner_at(time_stamp, r#type, false, false, false);
        let object = allocate(vm, |_| Self {
            event,
            view: Cell::new(view),
            detail: Cell::new(detail),
        });
        object.event.set_owner(object);
        object
    }

    pub(crate) fn event(&self) -> &CppEvent {
        &self.event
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
        if self.event.dispatched() {
            return Ok(());
        }

        // NB: Time events neither bubble nor are cancelable.
        self.event.initialize_event(&type_arg, false, false);
        self.view.set(view_arg);
        self.detail.set(detail_arg);
        Ok(())
    }
}
