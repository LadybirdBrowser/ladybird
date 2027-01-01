/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! ExtendableEvent, https://w3c.github.io/ServiceWorker/#extendableevent-interface

use core::cell::Cell;

use ak::Utf16String;
use libjs_rust::api::{GcRefCell, MarkedVec, Trace, Vm};

use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::promise::{WebIdlPromise, queue_a_microtask};
use crate::bindings::world::{self, BrandedCallContext, PromiseSteps, StoredPromise};
use crate::bindings::{Exception, WebIdlResult};
use crate::dom::event::inherits_event;
use crate::dom::event::{Event, EventInit};

/// The dictionary ExtendableEventInit of ServiceWorker/ExtendableEvent.idl.
pub(crate) struct ExtendableEventInit {
    pub(crate) parent: EventInit,
}

pub(crate) type InactiveSteps = fn(&Vm, Ref<ExtendableEvent>);

// https://w3c.github.io/ServiceWorker/#extendableevent-interface
#[derive(Trace)]
#[repr(C)]
pub(crate) struct ExtendableEvent {
    event: Event,

    // https://w3c.github.io/ServiceWorker/#extendableevent-extend-lifetime-promises
    extend_lifetime_promises: GcRefCell<Vec<StoredPromise>>,

    // https://w3c.github.io/ServiceWorker/#extendableevent-pending-promises-count
    pending_promises_count: Cell<u32>,

    // https://w3c.github.io/ServiceWorker/#extendableevent-timed-out-flag
    timed_out_flag: Cell<bool>,

    // NB: The steps that run once the event is no longer active.
    #[gc(untraced)]
    on_inactive: Cell<Option<InactiveSteps>>,
}

inherits_event!(ExtendableEvent, Event, event);

impl Wrappable for ExtendableEvent {}

impl ExtendableEvent {
    #[cfg_attr(
        ladybird_gc_lints,
        expect(gc_container_on_stack, reason = "a new event has no extend lifetime promises")
    )]
    pub(crate) fn new(event: Event) -> Self {
        Self {
            event,
            extend_lifetime_promises: GcRefCell::new(Vec::new()),
            pending_promises_count: Cell::new(0),
            timed_out_flag: Cell::new(false),
            on_inactive: Cell::new(None),
        }
    }

    pub(crate) fn create(vm: &Vm, event_type: &Utf16String, event_init: &ExtendableEventInit) -> Ref<Self> {
        let event = Event::new::<Self>(event_type, &event_init.parent);
        allocate(vm, |_| Self::new(event))
    }

    // https://w3c.github.io/ServiceWorker/#dom-extendableevent-extendableevent
    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        r#type: Utf16String,
        event_init_dict: ExtendableEventInit,
    ) -> WebIdlResult<Ref<Self>> {
        Ok(Self::create(cx.vm(), &r#type, &event_init_dict))
    }

    // https://w3c.github.io/ServiceWorker/#extendableevent-active
    pub(crate) fn is_active(&self) -> bool {
        // An ExtendableEvent object is said to be active when its timed out flag is unset and either its pending
        // promises count is greater than zero or its dispatch flag is set.
        !self.timed_out_flag.get() && (self.pending_promises_count.get() > 0 || self.event.core().dispatch())
    }

    pub(crate) fn dispatch_flag(&self) -> bool {
        self.event.core().dispatch()
    }

    pub(crate) fn timed_out_flag(&self) -> bool {
        self.timed_out_flag.get()
    }

    pub(crate) fn extend_lifetime_promises<'vm>(&self, vm: &'vm Vm) -> MarkedVec<'vm, WebIdlPromise> {
        let promises = MarkedVec::new(vm);
        for promise in &*self.extend_lifetime_promises.borrow() {
            promises.push(promise.raw());
        }
        promises
    }

    pub(crate) fn wait_until_not_active(this: Ref<Self>, vm: &Vm, steps: InactiveSteps) {
        if !this.is_active() {
            steps(vm, this);
            return;
        }
        this.on_inactive.set(Some(steps));
    }

    pub(crate) fn time_out(this: Ref<Self>, vm: &Vm) {
        this.timed_out_flag.set(true);
        Self::run_steps_if_inactive(this, vm);
    }

    fn run_steps_if_inactive(this: Ref<Self>, vm: &Vm) {
        if this.is_active() {
            return;
        }
        if let Some(steps) = this.on_inactive.take() {
            steps(vm, this);
        }
    }

    // https://w3c.github.io/ServiceWorker/#dom-extendableevent-waituntil
    pub(crate) fn wait_until(this: &Ref<Self>, cx: &mut BrandedCallContext<'_>, f: StoredPromise) -> WebIdlResult<()> {
        // The waitUntil(f) method steps are to add lifetime promise f to this.
        add_lifetime_promise(cx.vm(), *this, f)
    }
}

// https://w3c.github.io/ServiceWorker/#extendableevent-add-lifetime-promise
pub(crate) fn add_lifetime_promise(vm: &Vm, event: Ref<ExtendableEvent>, promise: StoredPromise) -> WebIdlResult<()> {
    // 1. If event's isTrusted attribute is false, throw an "InvalidStateError" DOMException.
    if !event.event.core().is_trusted() {
        return Err(Exception::dom(
            "InvalidStateError",
            "waitUntil() was called on an event that the user agent did not dispatch",
        ));
    }

    // 2. If event is not active, throw an "InvalidStateError" DOMException.
    // NOTE: If no lifetime extension promise has been added in the task that called the event handlers, calling
    //       waitUntil() in subsequent asynchronous tasks will throw.
    if !event.is_active() {
        return Err(Exception::dom(
            "InvalidStateError",
            "waitUntil() was called on an event that is no longer active",
        ));
    }

    // 3. Add promise to event's extend lifetime promises.
    event.extend_lifetime_promises.borrow_mut(vm).push(promise);

    // 4. Increment event's pending promises count by one.
    // NOTE: The pending promises count is incremented even if the given promise has already been settled. The
    //       corresponding count decrement is done in the microtask queued by the reaction to the promise.
    event.pending_promises_count.set(event.pending_promises_count.get() + 1);

    // 5. Upon fulfillment or rejection of promise, queue a microtask to run these substeps: [...]
    promise.react(vm, LifetimePromiseSettled { event });
    Ok(())
}

/// When a lifetime promise of an event settles,
/// https://w3c.github.io/ServiceWorker/#extendableevent-add-lifetime-promise
#[derive(Clone, Copy, Trace)]
struct LifetimePromiseSettled {
    event: Ref<ExtendableEvent>,
}

impl PromiseSteps for LifetimePromiseSettled {
    // 5. Upon fulfillment or rejection of promise, queue a microtask to run these substeps:
    fn fulfilled<'p>(self, cx: &BrandedCallContext<'p>, _: world::Value<'p>) -> WebIdlResult<world::Value<'p>> {
        let Self { event } = self;
        queue_a_microtask(cx.vm(), cx.realm(), event, |vm, event| {
            // 1. Decrement event's pending promises count by one.
            event.pending_promises_count.set(event.pending_promises_count.get() - 1);

            // 2. If event's pending promises count is 0, then:
            if event.pending_promises_count.get() == 0 {
                // 1. Let registration be the current global object's associated service worker's containing service
                //    worker registration.
                // 2. If registration is unregistered, invoke Try Clear Registration with registration.
                // 3. If registration is not null, invoke Try Activate with registration.
                // NB: The worker's process tells the Hub once the worker has no pending events, which runs these
                //     steps then.
                ExtendableEvent::run_steps_if_inactive(event, vm);
            }
        });
        Ok(world::Value::UNDEFINED)
    }

    fn rejected<'p>(self, cx: &BrandedCallContext<'p>, reason: world::Value<'p>) -> WebIdlResult<world::Value<'p>> {
        self.fulfilled(cx, reason)
    }
}
