/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! ContentVisibilityAutoStateChangeEvent, https://drafts.csswg.org/css-contain-2/#content-visibility-auto-state-change

use ak::{Utf16FlyString, Utf16String};
use libjs_rust::api::{Trace, Vm};
use libweb_rust::dom::bindings::EventRef;
use libweb_rust::dom::node::NodeCell;

use crate::bindings::WebIdlResult;
use crate::bindings::event_target::{current_high_resolution_time, current_high_resolution_time_of_node_document};
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::dom::event::{AnyEvent, Event, EventInit, inherits_event};

const CONTENTVISIBILITYAUTOSTATECHANGE: usize = ak::fly_string_raw!("contentvisibilityautostatechange");

/// The dictionary ContentVisibilityAutoStateChangeEventInit of CSS/ContentVisibilityAutoStateChangeEvent.idl.
pub(crate) struct ContentVisibilityAutoStateChangeEventInit {
    pub(crate) parent: EventInit,
    pub(crate) skipped: bool,
}

// https://drafts.csswg.org/css-contain-2/#content-visibility-auto-state-change
#[derive(Trace)]
#[repr(C)]
pub(crate) struct ContentVisibilityAutoStateChangeEvent {
    event: Event,
    skipped: bool,
}

inherits_event!(ContentVisibilityAutoStateChangeEvent, Event, event);

impl Wrappable for ContentVisibilityAutoStateChangeEvent {}

impl ContentVisibilityAutoStateChangeEvent {
    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        r#type: Utf16String,
        event_init_dict: ContentVisibilityAutoStateChangeEventInit,
    ) -> WebIdlResult<Ref<ContentVisibilityAutoStateChangeEvent>> {
        let event = Event::new_at::<ContentVisibilityAutoStateChangeEvent>(
            current_high_resolution_time(cx.realm()),
            &r#type,
            &event_init_dict.parent,
        );
        Ok(allocate(cx.vm(), |_| ContentVisibilityAutoStateChangeEvent {
            event,
            skipped: event_init_dict.skipped,
        }))
    }

    // https://drafts.csswg.org/css-contain-2/#dom-contentvisibilityautostatechangeevent-skipped
    pub(crate) fn skipped(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        Ok(self.skipped)
    }
}

/// Creates the trusted contentvisibilityautostatechange event that is to be fired at `target`, whose skipped attribute
/// is `skipped`.
pub(crate) fn create_content_visibility_auto_state_change_event(target: &NodeCell, skipped: bool) -> EventRef {
    let time_stamp = current_high_resolution_time_of_node_document(target);
    // SAFETY: The constant keeps the interned string alive.
    let r#type = unsafe { Utf16FlyString::from_raw_borrowed(CONTENTVISIBILITYAUTOSTATECHANGE) };
    let event = allocate(Vm::of_this_thread(), |_| ContentVisibilityAutoStateChangeEvent {
        event: Event::new_of_kind::<ContentVisibilityAutoStateChangeEvent>(
            libweb_rust::dom::event::EventKind::Other,
            r#type,
            &EventInit::default(),
            time_stamp,
        ),
        skipped,
    });
    AnyEvent::from(event).event_ref()
}
