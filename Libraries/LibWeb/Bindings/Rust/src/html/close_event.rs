/*
 * Copyright (c) 2021, Dex♪ <dexes.ttp@gmail.com>
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! CloseEvent, https://websockets.spec.whatwg.org/#the-closeevent-interface

use ak::Utf16String;
use libjs_rust::api::{Trace, Vm};
use libsnapshot_rust::Snapshot;

use crate::bindings::WebIdlResult;
use crate::bindings::conversions::UsvString;
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::dom::event::inherits_event;
use crate::dom::event::{Event, EventInit};

// https://websockets.spec.whatwg.org/#dictdef-closeeventinit
pub(crate) struct CloseEventInit {
    pub(crate) parent: EventInit,
    pub(crate) code: u16,
    pub(crate) reason: UsvString,
    pub(crate) was_clean: bool,
}

// https://websockets.spec.whatwg.org/#the-closeevent-interface
#[derive(Snapshot, Trace)]
#[repr(C)]
pub(crate) struct CloseEvent {
    #[snapshot("Event")]
    event: Event,
    #[gc(untraced)]
    #[snapshot("wasClean")]
    was_clean: bool,
    #[gc(untraced)]
    #[snapshot("code")]
    code: u16,
    #[snapshot("reason")]
    reason: UsvString,
}

inherits_event!(CloseEvent, Event, event);

impl Wrappable for CloseEvent {}

impl CloseEvent {
    /// A new CloseEvent, which is trusted unless the bindings construct it for script.
    pub(crate) fn create(vm: &Vm, event_name: &Utf16String, event_init: CloseEventInit) -> Ref<CloseEvent> {
        let event = Event::new::<CloseEvent>(event_name, &event_init.parent);
        allocate(vm, |_| CloseEvent {
            event,
            was_clean: event_init.was_clean,
            code: event_init.code,
            reason: event_init.reason,
        })
    }

    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        r#type: Utf16String,
        event_init_dict: CloseEventInit,
    ) -> WebIdlResult<Ref<CloseEvent>> {
        Ok(Self::create(cx.vm(), &r#type, event_init_dict))
    }

    // https://websockets.spec.whatwg.org/#dom-closeevent-wasclean
    pub(crate) fn was_clean(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        Ok(self.was_clean)
    }

    // https://websockets.spec.whatwg.org/#dom-closeevent-code
    pub(crate) fn code(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<u16> {
        Ok(self.code)
    }

    // https://websockets.spec.whatwg.org/#dom-closeevent-reason
    pub(crate) fn reason(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<UsvString> {
        Ok(self.reason.clone())
    }
}
