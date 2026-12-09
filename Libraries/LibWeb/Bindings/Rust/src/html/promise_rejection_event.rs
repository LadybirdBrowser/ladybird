/*
 * Copyright (c) 2021, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! PromiseRejectionEvent, https://html.spec.whatwg.org/multipage/webappapis.html#promiserejectionevent

use core::cell::Cell;
use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;
use libjs_rust::api::{Gc, Object, Promise, Realm, Trace, Value, Vm};

use crate::bindings::event_target::CppEvent;
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::world_value::{promise_object_for_world_of_call, value_for_world_of_call};
use crate::bindings::{CallContext, WebIdlResult};
use crate::dom::event::EventInit;

/// The dictionary PromiseRejectionEventInit of HTML/PromiseRejectionEvent.idl.
pub(crate) struct PromiseRejectionEventInit {
    pub(crate) parent: EventInit,
    pub(crate) promise: Gc<Object>,
    pub(crate) reason: Option<Value>,
}

// https://html.spec.whatwg.org/multipage/webappapis.html#promiserejectionevent
#[derive(Trace)]
pub(crate) struct PromiseRejectionEvent {
    event: CppEvent,
    promise: Gc<Object>,
    reason: Value,
    /// The realm of the wrapper world whose listeners alone the event is dispatched to, if it is for one world.
    world_realm: Cell<Option<Gc<Realm>>>,
}

impl Wrappable for PromiseRejectionEvent {
    fn cpp_parent(&self) -> Option<NonNull<c_void>> {
        self.event.as_cpp_parent()
    }
}

impl PromiseRejectionEvent {
    pub(crate) fn create(
        vm: &Vm,
        realm: Gc<Realm>,
        event_name: &Utf16String,
        event_init: PromiseRejectionEventInit,
    ) -> Ref<PromiseRejectionEvent> {
        let event = CppEvent::create_for_owner(
            realm,
            event_name,
            event_init.parent.bubbles,
            event_init.parent.cancelable,
            event_init.parent.composed,
        );
        let object = allocate(vm, |_| PromiseRejectionEvent {
            event,
            promise: event_init.promise,
            reason: event_init.reason.unwrap_or(Value::UNDEFINED),
            world_realm: Cell::new(None),
        });
        object.event.set_owner(object);
        object
    }

    pub(crate) fn construct(
        cx: &mut CallContext,
        r#type: Utf16String,
        event_init_dict: PromiseRejectionEventInit,
    ) -> WebIdlResult<Ref<PromiseRejectionEvent>> {
        Ok(Self::create(cx.vm(), cx.realm(), &r#type, event_init_dict))
    }

    pub(crate) fn event(&self) -> &CppEvent {
        &self.event
    }

    /// Makes the event, which reports a rejection of a promise of the wrapper world of the realm, one that is
    /// dispatched only to the listeners of that world.
    pub(crate) fn set_for_world_of(&self, realm: Gc<Realm>) {
        self.world_realm.set(Some(realm));
        self.event.set_for_one_world();
    }

    /// The realm of the wrapper world whose listeners alone the event is dispatched to, if it is for one world.
    pub(crate) fn world_realm(&self) -> Option<Gc<Realm>> {
        self.world_realm.get()
    }

    // https://html.spec.whatwg.org/multipage/webappapis.html#dom-promiserejectionevent-promise
    pub(crate) fn promise(&self, cx: &mut CallContext) -> WebIdlResult<Value> {
        // NB: Script of another world gets the promise of its realm that mirrors the promise, which is rejected with
        //     the reason that the reason getter returns to it. Any other object it gets as any other stored value,
        //     which is null if the object cannot be cloned.
        Ok(match self.promise.downcast::<Promise>() {
            Some(promise) => Value::from_object(promise_object_for_world_of_call(cx, promise)),
            None => value_for_world_of_call(cx, Value::from_object(self.promise)),
        })
    }

    // https://html.spec.whatwg.org/multipage/webappapis.html#dom-promiserejectionevent-reason
    pub(crate) fn reason(&self, cx: &mut CallContext) -> WebIdlResult<Value> {
        Ok(value_for_world_of_call(cx, self.reason))
    }
}
