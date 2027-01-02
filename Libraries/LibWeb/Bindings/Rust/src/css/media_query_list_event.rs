/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! MediaQueryListEvent, https://drafts.csswg.org/cssom-view/#mediaquerylistevent

use ak::Utf16String;
use libjs_rust::api::{Trace, Vm};
use libsnapshot_rust::Snapshot;

use crate::bindings::WebIdlResult;
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::dom::event::inherits_event;
use crate::dom::event::{Event, EventInit};

/// The dictionary MediaQueryListEventInit of CSS/MediaQueryListEvent.idl.
pub(crate) struct MediaQueryListEventInit {
    pub(crate) parent: EventInit,
    pub(crate) matches: bool,
    pub(crate) media: Utf16String,
}

// https://drafts.csswg.org/cssom-view/#mediaquerylistevent
#[derive(Snapshot, Trace)]
#[repr(C)]
pub(crate) struct MediaQueryListEvent {
    #[snapshot("Event")]
    event: Event,
    #[gc(untraced)]
    #[snapshot("media")]
    media: Utf16String,
    #[snapshot("matches")]
    matches: bool,
}

inherits_event!(MediaQueryListEvent, Event, event);

impl Wrappable for MediaQueryListEvent {}

impl MediaQueryListEvent {
    pub(crate) fn create(
        vm: &Vm,
        event_name: &Utf16String,
        event_init: MediaQueryListEventInit,
    ) -> Ref<MediaQueryListEvent> {
        let event = Event::new::<MediaQueryListEvent>(event_name, &event_init.parent);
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
        Ok(Self::create(cx.vm(), &r#type, event_init_dict))
    }

    pub(crate) fn media(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(self.media.clone())
    }

    pub(crate) fn matches(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        Ok(self.matches)
    }
}
