/*
 * Copyright (c) 2024, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! HashChangeEvent, https://html.spec.whatwg.org/multipage/nav-history-apis.html#hashchangeevent

use ak::Utf16String;
use libjs_rust::api::{Trace, Vm};

use crate::bindings::WebIdlResult;
use crate::bindings::conversions::UsvString;
use crate::bindings::event_target::current_high_resolution_time;
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::dom::event::inherits_event;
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

inherits_event!(HashChangeEvent, Event, event);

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

pub(crate) fn create_hash_change_event_for_create_event(vm: &Vm, time_stamp: f64) -> Ref<HashChangeEvent> {
    let event_init = HashChangeEventInit {
        parent: EventInit::default(),
        old_url: UsvString::from_ascii(b""),
        new_url: UsvString::from_ascii(b""),
    };
    HashChangeEvent::create(vm, time_stamp, &Utf16String::from_utf8(""), event_init)
}
