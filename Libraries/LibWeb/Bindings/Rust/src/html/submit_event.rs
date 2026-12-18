/*
 * Copyright (c) 2020, the SerenityOS developers.
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! SubmitEvent, https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#submitevent

use core::ffi::c_void;
use core::mem::offset_of;

use ak::Utf16String;
use libjs_rust::api::{Trace, Vm};

use crate::bindings::WebIdlResult;
use crate::bindings::conversions::CppInterface;
use crate::bindings::cpp_cell::{CppCell, LentCppCell, cpp_class};
use crate::bindings::event_target::current_high_resolution_time;
use crate::bindings::interface::{Inherits, Ref, Wrappable, allocate, cell_into_abi};
use crate::bindings::lent_string::LentUtf16FlyString;
use crate::bindings::world::BrandedCallContext;
use crate::css::css_rule::wrap_cpp_cell;
use crate::dom::event::{Event, EventInit};

/// The dictionary SubmitEventInit of HTML/SubmitEvent.idl.
pub(crate) struct SubmitEventInit {
    pub(crate) parent: EventInit,
    pub(crate) submitter: Option<CppInterface>,
}

// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#submitevent
#[derive(Trace)]
#[repr(C)]
pub(crate) struct SubmitEvent {
    event: Event,
    submitter: Option<CppCell>,
}

impl Inherits<Event> for SubmitEvent {
    const PARENT_IS_AT_START: bool = offset_of!(Self, event) == 0;

    fn parent(&self) -> &Event {
        &self.event
    }
}

impl Wrappable for SubmitEvent {}

impl SubmitEvent {
    fn create(
        vm: &Vm,
        time_stamp: f64,
        event_name: &Utf16String,
        event_init: &EventInit,
        submitter: Option<CppCell>,
    ) -> Ref<SubmitEvent> {
        let event = Event::new_at::<SubmitEvent>(time_stamp, event_name, event_init);
        allocate(vm, |_| SubmitEvent { event, submitter })
    }

    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        r#type: Utf16String,
        event_init_dict: SubmitEventInit,
    ) -> WebIdlResult<Ref<SubmitEvent>> {
        let submitter = event_init_dict.submitter.map(CppInterface::cell);
        Ok(Self::create(
            cx.vm(),
            current_high_resolution_time(cx.realm()),
            &r#type,
            &event_init_dict.parent,
            submitter,
        ))
    }

    // https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-submitevent-submitter
    pub(crate) fn submitter(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<CppInterface>> {
        Ok(self.submitter.as_ref().map(|submitter| wrap_cpp_cell(cx, submitter)))
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_submit_event_create(
    time_stamp: f64,
    r#type: LentUtf16FlyString<'_>,
    bubbles: bool,
    cancelable: bool,
    composed: bool,
    submitter: Option<&LentCppCell<cpp_class::Element>>,
) -> *mut c_void {
    let vm = Vm::of_this_thread();
    let event_init = EventInit {
        bubbles,
        cancelable,
        composed,
    };
    let r#type: Utf16String = r#type.to_utf16_fly_string().into();
    let submitter = submitter.map(CppCell::from_lent);
    let event = SubmitEvent::create(vm, time_stamp, &r#type, &event_init, submitter);
    cell_into_abi(event)
}
