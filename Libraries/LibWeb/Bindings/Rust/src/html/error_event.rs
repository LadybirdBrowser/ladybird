/*
 * Copyright (c) 2021, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! ErrorEvent, https://html.spec.whatwg.org/multipage/webappapis.html#errorevent

use core::ffi::c_void;
use core::mem::offset_of;

use ak::Utf16String;
use core::cell::Cell;

use libjs_rust::api::{Gc, Realm, Trace, Vm};

use crate::bindings::WebIdlResult;
use crate::bindings::conversions::UsvString;
use crate::bindings::event_target::current_high_resolution_time;
use crate::bindings::interface::{Inherits, Ref, Wrappable, allocate, cell_into_abi};
use crate::bindings::lent_string::{LentUtf16FlyString, LentUtf16String};
use crate::bindings::world::{self, BrandedCallContext, StoredValue};
use crate::dom::event::{Event, EventInit};

/// The dictionary ErrorEventInit of HTML/ErrorEvent.idl.
pub(crate) struct ErrorEventInit {
    pub(crate) parent: EventInit,
    pub(crate) message: Utf16String,
    pub(crate) filename: UsvString,
    pub(crate) lineno: u32,
    pub(crate) colno: u32,
    pub(crate) error: Option<StoredValue>,
}

// https://html.spec.whatwg.org/multipage/webappapis.html#errorevent
#[derive(Trace)]
#[repr(C)]
pub(crate) struct ErrorEvent {
    event: Event,
    message: Utf16String,
    filename: UsvString,
    lineno: u32,
    colno: u32,
    error: StoredValue,
    /// The realm of the wrapper world whose listeners alone the event is dispatched to, if it is for one world.
    world_realm: Cell<Option<Gc<Realm>>>,
}

impl Inherits<Event> for ErrorEvent {
    const PARENT_IS_AT_START: bool = offset_of!(Self, event) == 0;

    fn parent(&self) -> &Event {
        &self.event
    }
}

impl Wrappable for ErrorEvent {}

impl ErrorEvent {
    pub(crate) fn create(
        vm: &Vm,
        time_stamp: f64,
        event_name: &Utf16String,
        event_init: ErrorEventInit,
    ) -> Ref<ErrorEvent> {
        let event = Event::new_at::<ErrorEvent>(time_stamp, event_name, &event_init.parent);
        allocate(vm, |_| ErrorEvent {
            event,
            message: event_init.message,
            filename: event_init.filename,
            lineno: event_init.lineno,
            colno: event_init.colno,
            error: event_init.error.unwrap_or(StoredValue::UNDEFINED),
            world_realm: Cell::new(None),
        })
    }

    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        r#type: Utf16String,
        event_init_dict: ErrorEventInit,
    ) -> WebIdlResult<Ref<ErrorEvent>> {
        Ok(Self::create(
            cx.vm(),
            current_high_resolution_time(cx.realm()),
            &r#type,
            event_init_dict,
        ))
    }

    /// Makes the event, which reports an exception of script of the wrapper world of the realm, one that is dispatched
    /// only to the listeners of that world.
    pub(crate) fn set_for_world_of(&self, realm: Gc<Realm>) {
        self.world_realm.set(Some(realm));
        self.event.core().set_for_one_world();
    }

    /// The realm of the wrapper world whose listeners alone the event is dispatched to, if it is for one world.
    pub(crate) fn world_realm(&self) -> Option<Gc<Realm>> {
        self.world_realm.get()
    }

    // https://html.spec.whatwg.org/multipage/webappapis.html#dom-errorevent-message
    pub(crate) fn message(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(self.message.clone())
    }

    /// The values of the message, filename, lineno, colno and error attributes, with the error as it was stored.
    pub(crate) fn error_information(&self) -> (Utf16String, Utf16String, u32, u32, StoredValue) {
        (
            self.message.clone(),
            self.filename.clone().into_utf16_string(),
            self.lineno,
            self.colno,
            self.error,
        )
    }

    // https://html.spec.whatwg.org/multipage/webappapis.html#dom-errorevent-filename
    pub(crate) fn filename(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<UsvString> {
        Ok(self.filename.clone())
    }

    // https://html.spec.whatwg.org/multipage/webappapis.html#dom-errorevent-lineno
    pub(crate) fn lineno(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
        Ok(self.lineno)
    }

    // https://html.spec.whatwg.org/multipage/webappapis.html#dom-errorevent-colno
    pub(crate) fn colno(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
        Ok(self.colno)
    }

    // https://html.spec.whatwg.org/multipage/webappapis.html#dom-errorevent-error
    pub(crate) fn error<'w>(&self, cx: &mut BrandedCallContext<'w>) -> WebIdlResult<world::Value<'w>> {
        Ok(self.error.load(cx))
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_error_event_create(
    time_stamp: f64,
    r#type: LentUtf16FlyString<'_>,
    message: LentUtf16String<'_>,
) -> *mut c_void {
    let vm = Vm::of_this_thread();
    let event_init = ErrorEventInit {
        parent: EventInit::default(),
        message: message.to_utf16_string(),
        filename: UsvString::from_utf16_string(&Utf16String::default()),
        lineno: 0,
        colno: 0,
        error: None,
    };
    let r#type: Utf16String = r#type.to_utf16_fly_string().into();
    let event = ErrorEvent::create(vm, time_stamp, &r#type, event_init);
    cell_into_abi(event)
}
