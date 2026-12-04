/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of Event, https://dom.spec.whatwg.org/#interface-event

/// https://dom.spec.whatwg.org/#dictdef-eventinit
pub(crate) struct EventInit {
    pub(crate) bubbles: bool,
    pub(crate) cancelable: bool,
    pub(crate) composed: bool,
}

// NB: The members run on the JS runtime, which the tests of the crate do not link.
#[cfg(not(test))]
pub(crate) use members::*;

#[cfg(not(test))]
mod members {
    use core::ffi::c_void;
    use core::ptr::NonNull;

    use ak::{Utf16FlyString, Utf16String};
    use libjs_rust::api::Value;
    use libweb_rust::dom::bindings::{self as dom_bindings, EventBoolean};

    use super::EventInit;
    use crate::bindings::dom_event::DomEvent;
    use crate::bindings::interface::ConstructedCppCell;
    use crate::bindings::{CallContext, WebIdlResult};

    /// The steps of an event that web_dom_event_steps() runs.
    #[derive(Clone, Copy)]
    #[repr(u8)]
    enum EventSteps {
        StopPropagation = 0,
        StopImmediatePropagation = 1,
        PreventDefault = 2,
        SetCancelBubble = 3,
        SetReturnValue = 4,
    }

    /// The values of an event that web_dom_event_value() converts to JS values.
    #[derive(Clone, Copy)]
    #[repr(u8)]
    enum EventValue {
        Target = 0,
        CurrentTarget = 1,
        ComposedPath = 2,
    }

    unsafe extern "C" {
        fn web_dom_event_create_for_constructor(
            realm: *mut c_void,
            r#type: usize,
            bubbles: bool,
            cancelable: bool,
            composed: bool,
        ) -> *mut c_void;
        fn web_dom_event_type(event: *mut c_void) -> usize;
        fn web_dom_event_time_stamp(event: *mut c_void) -> f64;
        fn web_dom_event_steps(event: *mut c_void, which: EventSteps, value: bool);
        fn web_dom_event_value(event: *mut c_void, realm: *mut c_void, which: EventValue) -> Value;
        fn web_dom_event_init_event(event: *mut c_void, r#type: usize, bubbles: bool, cancelable: bool);
    }

    fn boolean(this: &DomEvent, which: EventBoolean) -> bool {
        // SAFETY: The event is live, and the bindings run on the main thread.
        unsafe { dom_bindings::event_boolean(this.cell(), which) }
    }

    fn steps(this: &DomEvent, which: EventSteps, value: bool) {
        // SAFETY: The event is live.
        unsafe { web_dom_event_steps(this.as_ptr(), which, value) }
    }

    fn value(this: &DomEvent, cx: &CallContext, which: EventValue) -> Value {
        // SAFETY: The event and the realm are live.
        unsafe { web_dom_event_value(this.as_ptr(), cx.realm().as_ptr().cast(), which) }
    }

    /// https://dom.spec.whatwg.org/#dom-event-type
    pub(crate) fn r#type(this: &DomEvent, _: &mut CallContext) -> WebIdlResult<Utf16FlyString> {
        // SAFETY: The event is live, and LibWeb returns an owned fly string.
        Ok(unsafe { Utf16FlyString::from_raw_owned(web_dom_event_type(this.as_ptr())) })
    }

    /// https://dom.spec.whatwg.org/#dom-event-target
    pub(crate) fn target(this: &DomEvent, cx: &mut CallContext) -> WebIdlResult<Value> {
        Ok(value(this, cx, EventValue::Target))
    }

    /// https://dom.spec.whatwg.org/#dom-event-srcelement
    pub(crate) fn src_element(this: &DomEvent, cx: &mut CallContext) -> WebIdlResult<Value> {
        Ok(value(this, cx, EventValue::Target))
    }

    /// https://dom.spec.whatwg.org/#dom-event-currenttarget
    pub(crate) fn current_target(this: &DomEvent, cx: &mut CallContext) -> WebIdlResult<Value> {
        Ok(value(this, cx, EventValue::CurrentTarget))
    }

    /// The event's currentTarget attribute value in the realm, for an event that C++ lends.
    pub(crate) fn current_target_value(event: NonNull<c_void>, cx: &CallContext) -> Value {
        // SAFETY: The event and the realm are live.
        unsafe { web_dom_event_value(event.as_ptr(), cx.realm().as_ptr().cast(), EventValue::CurrentTarget) }
    }

    /// https://dom.spec.whatwg.org/#dom-event-composedpath
    pub(crate) fn composed_path(this: &DomEvent, cx: &mut CallContext) -> WebIdlResult<Value> {
        Ok(value(this, cx, EventValue::ComposedPath))
    }

    /// https://dom.spec.whatwg.org/#dom-event-eventphase
    pub(crate) fn event_phase(this: &DomEvent, _: &mut CallContext) -> WebIdlResult<u16> {
        // SAFETY: The event is live, and the bindings run on the main thread.
        Ok(unsafe { dom_bindings::event_phase(this.cell()) })
    }

    /// https://dom.spec.whatwg.org/#dom-event-stoppropagation
    pub(crate) fn stop_propagation(this: &DomEvent, _: &mut CallContext) -> WebIdlResult<()> {
        steps(this, EventSteps::StopPropagation, false);
        Ok(())
    }

    /// https://dom.spec.whatwg.org/#dom-event-cancelbubble
    pub(crate) fn cancel_bubble(this: &DomEvent, _: &mut CallContext) -> WebIdlResult<bool> {
        Ok(boolean(this, EventBoolean::CancelBubble))
    }

    /// https://dom.spec.whatwg.org/#dom-event-cancelbubble
    pub(crate) fn set_cancel_bubble(this: &DomEvent, _: &mut CallContext, value: bool) -> WebIdlResult<()> {
        steps(this, EventSteps::SetCancelBubble, value);
        Ok(())
    }

    /// https://dom.spec.whatwg.org/#dom-event-stopimmediatepropagation
    pub(crate) fn stop_immediate_propagation(this: &DomEvent, _: &mut CallContext) -> WebIdlResult<()> {
        steps(this, EventSteps::StopImmediatePropagation, false);
        Ok(())
    }

    /// https://dom.spec.whatwg.org/#dom-event-bubbles
    pub(crate) fn bubbles(this: &DomEvent, _: &mut CallContext) -> WebIdlResult<bool> {
        Ok(boolean(this, EventBoolean::Bubbles))
    }

    /// https://dom.spec.whatwg.org/#dom-event-cancelable
    pub(crate) fn cancelable(this: &DomEvent, _: &mut CallContext) -> WebIdlResult<bool> {
        Ok(boolean(this, EventBoolean::Cancelable))
    }

    /// https://dom.spec.whatwg.org/#dom-event-returnvalue
    pub(crate) fn return_value(this: &DomEvent, _: &mut CallContext) -> WebIdlResult<bool> {
        Ok(boolean(this, EventBoolean::ReturnValue))
    }

    /// https://dom.spec.whatwg.org/#dom-event-returnvalue
    pub(crate) fn set_return_value(this: &DomEvent, _: &mut CallContext, value: bool) -> WebIdlResult<()> {
        steps(this, EventSteps::SetReturnValue, value);
        Ok(())
    }

    /// https://dom.spec.whatwg.org/#dom-event-preventdefault
    pub(crate) fn prevent_default(this: &DomEvent, _: &mut CallContext) -> WebIdlResult<()> {
        steps(this, EventSteps::PreventDefault, false);
        Ok(())
    }

    /// https://dom.spec.whatwg.org/#dom-event-defaultprevented
    pub(crate) fn default_prevented(this: &DomEvent, _: &mut CallContext) -> WebIdlResult<bool> {
        Ok(boolean(this, EventBoolean::DefaultPrevented))
    }

    /// https://dom.spec.whatwg.org/#dom-event-composed
    pub(crate) fn composed(this: &DomEvent, _: &mut CallContext) -> WebIdlResult<bool> {
        Ok(boolean(this, EventBoolean::Composed))
    }

    /// https://dom.spec.whatwg.org/#dom-event-istrusted
    pub(crate) fn is_trusted(this: &DomEvent, _: &mut CallContext) -> WebIdlResult<bool> {
        Ok(boolean(this, EventBoolean::IsTrusted))
    }

    /// https://dom.spec.whatwg.org/#dom-event-timestamp
    pub(crate) fn time_stamp(this: &DomEvent, _: &mut CallContext) -> WebIdlResult<f64> {
        // SAFETY: The event is live.
        Ok(unsafe { web_dom_event_time_stamp(this.as_ptr()) })
    }

    /// https://dom.spec.whatwg.org/#dom-event-initevent
    pub(crate) fn init_event(
        this: &DomEvent,
        _: &mut CallContext,
        r#type: Utf16String,
        bubbles: bool,
        cancelable: bool,
    ) -> WebIdlResult<()> {
        // SAFETY: The event is live, and the string is lent for the call.
        unsafe { web_dom_event_init_event(this.as_ptr(), r#type.raw_identity(), bubbles, cancelable) };
        Ok(())
    }

    /// https://dom.spec.whatwg.org/#concept-event-constructor
    pub(crate) fn construct(
        cx: &mut CallContext,
        r#type: Utf16String,
        event_init_dict: EventInit,
    ) -> WebIdlResult<ConstructedCppCell> {
        // 1. Let event be the result of running the inner event creation steps with this interface, null, now, and
        //    eventInitDict.
        // 2. Initialize event’s type attribute to type.
        // 3. Return event.
        // NB: C++ runs the steps, in the current realm.
        // SAFETY: The realm is live, and the call borrows the type.
        let event = unsafe {
            web_dom_event_create_for_constructor(
                cx.realm().as_ptr().cast(),
                r#type.raw_identity(),
                event_init_dict.bubbles,
                event_init_dict.cancelable,
                event_init_dict.composed,
            )
        };
        Ok(ConstructedCppCell(
            NonNull::new(event).expect("LibWeb creates the event"),
        ))
    }
}
