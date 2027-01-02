/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What an event target has listeners and event handlers for. The bindings have the rest of them: the callbacks.

use ak::Utf16FlyString;

use crate::dom::bindings::event_target;
use crate::dom::event_handlers::{self, SavedEventHandlerValue, value_of_event_handler_with_listener};
use crate::dom::event_listeners::{EventListenerRef, event_listeners};
use crate::dom::event_target::EventTargetCell;
use crate::stage::{MainThread, OnMainThread};

/// https://dom.spec.whatwg.org/#concept-event-listener
pub struct ListenerInList {
    pub listener: EventListenerRef,
    pub r#type: Utf16FlyString,
    pub capture: bool,
    pub passive: Option<bool>,
    pub once: bool,
    /// The value of the event handler that the listener calls, if it is there for one.
    pub event_handler: Option<SavedEventHandlerValue>,
}

/// The event listener list of the target.
pub fn event_listener_list(cx: impl OnMainThread, target: &EventTargetCell) -> Vec<ListenerInList> {
    let target = event_target(cx, target);
    let in_list = |listener: EventListenerRef| {
        let fields = listener.fields();
        ListenerInList {
            listener,
            // SAFETY: The listener keeps its type.
            r#type: unsafe { Utf16FlyString::from_raw_borrowed(fields.type_raw()) },
            capture: fields.capture(),
            passive: fields.passive(),
            once: fields.once(),
            event_handler: value_of_event_handler_with_listener(&target, listener),
        }
    };
    event_listeners(&target).into_iter().map(in_list).collect()
}

/// See event_handlers::restore_event_handler(). Runs no script.
#[must_use]
pub fn restore_event_handler(
    cx: impl OnMainThread,
    target: &EventTargetCell,
    name: &Utf16FlyString,
    value: SavedEventHandlerValue,
) -> bool {
    event_handlers::restore_event_handler(&mut MainThread::of(cx), event_target(cx, target), name, value)
}
