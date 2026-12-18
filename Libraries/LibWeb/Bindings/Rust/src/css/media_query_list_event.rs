/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! MediaQueryListEvent, https://drafts.csswg.org/cssom-view/#mediaquerylistevent

use core::mem::offset_of;

use ak::Utf16String;
use libjs_rust::api::{Gc, Realm, Trace, Vm};

use crate::bindings::WebIdlResult;
use crate::bindings::interface::{Inherits, Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::dom::event::{Event, EventInit};

/// The dictionary MediaQueryListEventInit of CSS/MediaQueryListEvent.idl.
pub(crate) struct MediaQueryListEventInit {
    pub(crate) parent: EventInit,
    pub(crate) matches: bool,
    pub(crate) media: Utf16String,
}

// https://drafts.csswg.org/cssom-view/#mediaquerylistevent
#[derive(Trace)]
#[repr(C)]
pub(crate) struct MediaQueryListEvent {
    event: Event,
    #[gc(untraced)]
    media: Utf16String,
    matches: bool,
}

impl Inherits<Event> for MediaQueryListEvent {
    const PARENT_IS_AT_START: bool = offset_of!(Self, event) == 0;

    fn parent(&self) -> &Event {
        &self.event
    }
}

impl Wrappable for MediaQueryListEvent {}

impl MediaQueryListEvent {
    pub(crate) fn create(
        vm: &Vm,
        realm: Gc<Realm>,
        event_name: &Utf16String,
        event_init: MediaQueryListEventInit,
    ) -> Ref<MediaQueryListEvent> {
        let event = Event::new::<MediaQueryListEvent>(realm, event_name, &event_init.parent);
        allocate(vm, |_| MediaQueryListEvent {
            event,
            media: event_init.media,
            matches: event_init.matches,
        })
    }

    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        r#type: Utf16String,
        event_init_dict: MediaQueryListEventInit,
    ) -> WebIdlResult<Ref<MediaQueryListEvent>> {
        Ok(Self::create(cx.vm(), cx.realm(), &r#type, event_init_dict))
    }

    pub(crate) fn media(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(self.media.clone())
    }

    pub(crate) fn matches(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        Ok(self.matches)
    }
}
