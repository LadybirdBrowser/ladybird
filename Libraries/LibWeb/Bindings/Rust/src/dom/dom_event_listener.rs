/*
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2024, Glenn Skrzypczak <glenn.skrzypczak@gmail.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::cell::Cell;
use core::mem::offset_of;
use core::ptr::NonNull;

use ak::Utf16FlyString;
use libjs_rust::api::{EmbedderCell, EmbedderClass, EmbedderValue, Gc, NullableMember, Object, Trace, Vm};
use libweb_rust::dom::bindings::EventListenerRef;
use libweb_rust::dom::event_listeners::{
    EVENT_LISTENER_CALLBACK_OFFSET, EVENT_LISTENER_FLAGS_OFFSET, EVENT_LISTENER_TYPE_OFFSET, event_listener_flags,
};

use crate::bindings::callback::CallbackTypeData;
use crate::bindings::environment_settings_object::CppEnvironmentSettingsObject;

/// https://dom.spec.whatwg.org/#concept-event-listener
// NOTE: The spec calls this "event listener", and it's *importantly* not the same as "EventListener"
// NB: Only adding the listener uses its signal, so the listener does not keep it.
#[repr(C)]
#[derive(Trace)]
pub(crate) struct DomEventListener {
    flags: Cell<u8>,
    /// The cell the callback was given in, which C++ code that added the listener may hold weakly.
    callback_cell: NullableMember<EmbedderCell<CallbackTypeData>>,
    r#type: Utf16FlyString,
    callback: CallbackTypeData,
}

const VALUE_OFFSET: usize = EmbedderCell::<DomEventListener>::VALUE_OFFSET;
const _: () = assert!(VALUE_OFFSET + offset_of!(DomEventListener, flags) == EVENT_LISTENER_FLAGS_OFFSET);
const _: () = assert!(VALUE_OFFSET + offset_of!(DomEventListener, r#type) == EVENT_LISTENER_TYPE_OFFSET);
const _: () = assert!(VALUE_OFFSET + offset_of!(DomEventListener, callback) == EVENT_LISTENER_CALLBACK_OFFSET);

static DOM_EVENT_LISTENER_CLASS: EmbedderClass<DomEventListener> = EmbedderClass::new("DOMEventListener");

impl EmbedderValue for DomEventListener {
    const CLASS: &'static EmbedderClass<Self> = &DOM_EVENT_LISTENER_CLASS;
}

pub(crate) struct DomEventListenerInit {
    pub(crate) r#type: Utf16FlyString,
    pub(crate) callback_cell: Option<Gc<EmbedderCell<CallbackTypeData>>>,
    pub(crate) capture: bool,
    pub(crate) passive: Option<bool>,
    pub(crate) once: bool,
}

impl DomEventListener {
    pub(crate) fn create(
        vm: &Vm,
        callback: Gc<Object>,
        callback_context: &CppEnvironmentSettingsObject,
        init: DomEventListenerInit,
    ) -> Gc<EmbedderCell<Self>> {
        DOM_EVENT_LISTENER_CLASS.allocate(vm, |_| Self {
            flags: Cell::new(event_listener_flags(init.capture, init.passive, init.once)),
            callback_cell: NullableMember::new(init.callback_cell),
            r#type: init.r#type,
            callback: CallbackTypeData::new(callback, callback_context),
        })
    }
}

pub(crate) fn event_listener_of_ref(listener: EventListenerRef) -> Gc<EmbedderCell<DomEventListener>> {
    // SAFETY: The listener is live, and the bindings have made it.
    let listener = unsafe { DOM_EVENT_LISTENER_CLASS.downcast(listener.cell()) };
    listener.expect("it is an event listener")
}

pub(crate) fn event_listener_ref(listener: Gc<EmbedderCell<DomEventListener>>) -> EventListenerRef {
    let cell = NonNull::new(listener.as_ptr().cast()).expect("a cell has an address");
    // SAFETY: The listener is live, and its layout is asserted above.
    unsafe { EventListenerRef::from_raw(cell) }
}
