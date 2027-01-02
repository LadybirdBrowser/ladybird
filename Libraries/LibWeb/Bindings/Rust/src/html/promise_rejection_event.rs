/*
 * Copyright (c) 2021, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! PromiseRejectionEvent, https://html.spec.whatwg.org/multipage/webappapis.html#promiserejectionevent

use ak::Utf16String;
use libjs_rust::api::{Gc, Realm, RecordedCell, Trace, Vm};
use libsnapshot_rust::Snapshot;

use crate::bindings::WebIdlResult;
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::world::{self, BrandedCallContext, StoredValue};
use crate::dom::event::inherits_event;
use crate::dom::event::{Event, EventInit};

/// The dictionary PromiseRejectionEventInit of HTML/PromiseRejectionEvent.idl.
pub(crate) struct PromiseRejectionEventInit {
    pub(crate) parent: EventInit,
    pub(crate) promise: StoredValue,
    pub(crate) reason: Option<StoredValue>,
}

// https://html.spec.whatwg.org/multipage/webappapis.html#promiserejectionevent
#[derive(Snapshot, Trace)]
#[repr(C)]
pub(crate) struct PromiseRejectionEvent {
    #[snapshot("Event")]
    event: Event,
    #[snapshot("promise")]
    promise: StoredValue,
    #[snapshot("reason")]
    reason: StoredValue,
    /// The realm of the wrapper world whose listeners alone the event is dispatched to, if it is for one world.
    #[snapshot(refused = "an event for one wrapper world")]
    world_realm: RecordedCell<Option<Gc<Realm>>>,
}

inherits_event!(PromiseRejectionEvent, Event, event);

impl Wrappable for PromiseRejectionEvent {}

impl PromiseRejectionEvent {
    pub(crate) fn create(
        vm: &Vm,
        event_name: &Utf16String,
        event_init: PromiseRejectionEventInit,
    ) -> Ref<PromiseRejectionEvent> {
        let event = Event::new::<PromiseRejectionEvent>(event_name, &event_init.parent);
        allocate(vm, |_| PromiseRejectionEvent {
            event,
            promise: event_init.promise,
            reason: event_init.reason.unwrap_or(StoredValue::UNDEFINED),
            world_realm: RecordedCell::new(None),
        })
    }

    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        r#type: Utf16String,
        event_init_dict: PromiseRejectionEventInit,
    ) -> WebIdlResult<Ref<PromiseRejectionEvent>> {
        Ok(Self::create(cx.vm(), &r#type, event_init_dict))
    }

    /// Makes the event, which reports a rejection of a promise of the wrapper world of the realm, one that is
    /// dispatched only to the listeners of that world.
    pub(crate) fn set_for_world_of(&self, realm: Gc<Realm>) {
        self.world_realm.set(Some(realm));
        self.event.core().set_for_one_world();
    }

    /// The realm of the wrapper world whose listeners alone the event is dispatched to, if it is for one world.
    pub(crate) fn world_realm(&self) -> Option<Gc<Realm>> {
        self.world_realm.get()
    }

    // https://html.spec.whatwg.org/multipage/webappapis.html#dom-promiserejectionevent-promise
    pub(crate) fn promise<'w>(&self, cx: &mut BrandedCallContext<'w>) -> WebIdlResult<world::Value<'w>> {
        // NB: Script of another world gets the promise of its realm that mirrors the promise, which is rejected with
        //     the reason that the reason getter returns to it. Any other object it gets as any other stored value,
        //     which is null if the object cannot be cloned.
        Ok(self.promise.load_mirroring_a_promise(cx))
    }

    // https://html.spec.whatwg.org/multipage/webappapis.html#dom-promiserejectionevent-reason
    pub(crate) fn reason<'w>(&self, cx: &mut BrandedCallContext<'w>) -> WebIdlResult<world::Value<'w>> {
        Ok(self.reason.load(cx))
    }
}
