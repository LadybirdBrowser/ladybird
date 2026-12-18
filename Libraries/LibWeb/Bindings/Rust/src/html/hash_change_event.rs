/*
 * Copyright (c) 2024, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! HashChangeEvent, https://html.spec.whatwg.org/multipage/nav-history-apis.html#hashchangeevent

use core::ffi::c_void;
use core::mem::offset_of;

use ak::Utf16String;
use libjs_rust::api::{Trace, Vm};

use crate::bindings::WebIdlResult;
use crate::bindings::conversions::UsvString;
use crate::bindings::event_target::current_high_resolution_time;
use crate::bindings::interface::{Inherits, Ref, Wrappable, allocate, cell_into_abi};
use crate::bindings::lent_string::{LentUtf16FlyString, LentUtf16String};
use crate::bindings::world::BrandedCallContext;
use crate::dom::event::{Event, EventInit};

/// The dictionary HashChangeEventInit of HTML/HashChangeEvent.idl.
pub(crate) struct HashChangeEventInit {
    pub(crate) parent: EventInit,
    pub(crate) old_url: UsvString,
    pub(crate) new_url: UsvString,
}

// https://html.spec.whatwg.org/multipage/nav-history-apis.html#hashchangeevent
#[derive(Trace)]
#[repr(C)]
pub(crate) struct HashChangeEvent {
    event: Event,
    old_url: UsvString,
    new_url: UsvString,
}

impl Inherits<Event> for HashChangeEvent {
    const PARENT_IS_AT_START: bool = offset_of!(Self, event) == 0;

    fn parent(&self) -> &Event {
        &self.event
    }
}

impl Wrappable for HashChangeEvent {}

impl HashChangeEvent {
    pub(crate) fn create(
        vm: &Vm,
        time_stamp: f64,
        event_name: &Utf16String,
        event_init: HashChangeEventInit,
    ) -> Ref<HashChangeEvent> {
        let event = Event::new_at::<HashChangeEvent>(time_stamp, event_name, &event_init.parent);
        allocate(vm, |_| HashChangeEvent {
            event,
            old_url: event_init.old_url,
            new_url: event_init.new_url,
        })
    }

    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        r#type: Utf16String,
        event_init_dict: HashChangeEventInit,
    ) -> WebIdlResult<Ref<HashChangeEvent>> {
        Ok(Self::create(
            cx.vm(),
            current_high_resolution_time(cx.realm()),
            &r#type,
            event_init_dict,
        ))
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-hashchangeevent-oldurl
    pub(crate) fn old_url(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<UsvString> {
        Ok(self.old_url.clone())
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-hashchangeevent-newurl
    pub(crate) fn new_url(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<UsvString> {
        Ok(self.new_url.clone())
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_hash_change_event_create(
    time_stamp: f64,
    r#type: LentUtf16FlyString<'_>,
    old_url: LentUtf16String<'_>,
    new_url: LentUtf16String<'_>,
) -> *mut c_void {
    let vm = Vm::of_this_thread();
    let event_init = HashChangeEventInit {
        parent: EventInit::default(),
        old_url: UsvString::from_utf16_string(&old_url.to_utf16_string()),
        new_url: UsvString::from_utf16_string(&new_url.to_utf16_string()),
    };
    let r#type: Utf16String = r#type.to_utf16_fly_string().into();
    let event = HashChangeEvent::create(vm, time_stamp, &r#type, event_init);
    cell_into_abi(event)
}

pub(crate) fn create_hash_change_event_for_create_event(vm: &Vm, time_stamp: f64) -> Ref<HashChangeEvent> {
    let event_init = HashChangeEventInit {
        parent: EventInit::default(),
        old_url: UsvString::from_ascii(b""),
        new_url: UsvString::from_ascii(b""),
    };
    HashChangeEvent::create(vm, time_stamp, &Utf16String::from_utf8(""), event_init)
}
