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
    use libjs_rust::api::{Array, Gc, MarkedVec, Object, Value};
    use libweb_rust::dom::bindings::{self as dom_bindings, EventBoolean, EventCell, EventTargetCell};

    use super::EventInit;
    use crate::bindings::WebIdlResult;
    use crate::bindings::conversions::window_proxy_in_realm;
    use crate::bindings::dom_event::DomEvent;
    use crate::bindings::dom_node::wrap_wrappable;
    use crate::bindings::event_target::current_high_resolution_time;
    use crate::bindings::interface::ConstructedCppCell;
    use crate::bindings::world::BrandedCallContext;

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

    /// The values of an event that web_dom_event_window_proxy() finds the WindowProxy of a Window for.
    #[derive(Clone, Copy)]
    #[repr(u8)]
    enum EventWindowValue {
        TargetOrComposedPath = 0,
        CurrentTarget = 1,
    }

    unsafe extern "C" {
        fn web_dom_event_create_for_constructor(
            r#type: usize,
            bubbles: bool,
            cancelable: bool,
            composed: bool,
            time_stamp: f64,
        ) -> *mut c_void;
        fn web_dom_event_type(event: *mut c_void) -> usize;
        fn web_dom_event_time_stamp(event: *mut c_void) -> f64;
        fn web_dom_event_steps(event: *mut c_void, which: EventSteps, value: bool);
        fn web_dom_event_window_proxy(window: *mut c_void, which: EventWindowValue) -> *mut c_void;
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

    /// An event target as the bindings of Event convert it to a JS value in the realm of the call context: a Window
    /// as the WindowProxy of its browsing context, which C++ finds, and every other event target, a Window without a
    /// WindowProxy among them, as its wrapper.
    ///
    /// # Safety
    ///
    /// The event target must be live.
    unsafe fn event_target_to_js(
        cx: &BrandedCallContext<'_>,
        target: NonNull<EventTargetCell>,
        which: EventWindowValue,
    ) -> Gc<Object> {
        // SAFETY: Guaranteed by the caller, and the bindings run on the main thread.
        if unsafe { dom_bindings::event_target_is_window(target.as_ref()) } {
            // SAFETY: The Window is live, and LibWeb returns a live WindowProxy or null, which the object that scripts of
            //         the realm of the call see for it stands for.
            if let Some(window_proxy) =
                unsafe { window_proxy_in_realm(cx, web_dom_event_window_proxy(target.as_ptr().cast(), which)) }
            {
                return window_proxy.wrapper();
            }
        }
        // SAFETY: An event target is a live Bindings::GCAllocatedWrappable.
        unsafe { wrap_wrappable(cx, target.cast()) }
    }

    /// The event's currentTarget attribute value in the realm of the call context, which is None for null.
    pub(crate) fn current_target_wrapper(cx: &BrandedCallContext<'_>, event: &EventCell) -> Option<Gc<Object>> {
        // SAFETY: The event is live, and the bindings run on the main thread.
        let current_target = unsafe { dom_bindings::event_current_target(event) }?;
        // SAFETY: The event keeps its current target alive.
        Some(unsafe { event_target_to_js(cx, current_target, EventWindowValue::CurrentTarget) })
    }

    /// https://dom.spec.whatwg.org/#dom-event-type
    pub(crate) fn r#type(this: &DomEvent, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16FlyString> {
        // SAFETY: The event is live, and LibWeb returns an owned fly string.
        Ok(unsafe { Utf16FlyString::from_raw_owned(web_dom_event_type(this.as_ptr())) })
    }

    /// https://dom.spec.whatwg.org/#dom-event-target
    pub(crate) fn target(this: &DomEvent, cx: &BrandedCallContext<'_>) -> WebIdlResult<Value> {
        // SAFETY: The event is live, and the bindings run on the main thread.
        let Some(target) = (unsafe { dom_bindings::event_target_attribute(this.cell()) }) else {
            return Ok(Value::NULL);
        };
        // SAFETY: The event keeps its target alive.
        Ok(Value::from_object(unsafe {
            event_target_to_js(cx, target, EventWindowValue::TargetOrComposedPath)
        }))
    }

    /// https://dom.spec.whatwg.org/#dom-event-srcelement
    pub(crate) fn src_element(this: &DomEvent, cx: &BrandedCallContext<'_>) -> WebIdlResult<Value> {
        target(this, cx)
    }

    /// https://dom.spec.whatwg.org/#dom-event-currenttarget
    pub(crate) fn current_target(this: &DomEvent, cx: &BrandedCallContext<'_>) -> WebIdlResult<Value> {
        Ok(current_target_wrapper(cx, this.cell()).map_or(Value::NULL, Value::from_object))
    }

    /// https://dom.spec.whatwg.org/#dom-event-composedpath
    pub(crate) fn composed_path(this: &DomEvent, cx: &BrandedCallContext<'_>) -> WebIdlResult<Value> {
        // SAFETY: The event is live, and the bindings run on the main thread.
        let composed_path = unsafe { dom_bindings::event_composed_path(this.cell()) };
        let values = MarkedVec::new(cx.vm());
        for target in composed_path {
            // SAFETY: The event keeps the targets of its composed path alive, and converting them runs no script.
            let value = unsafe { event_target_to_js(cx, target, EventWindowValue::TargetOrComposedPath) };
            values.push(Value::from_object(value));
        }
        Ok(Value::from_object(
            Array::create_from_list(cx.vm(), cx.realm(), &values).upcast::<Object>(),
        ))
    }

    /// https://dom.spec.whatwg.org/#dom-event-eventphase
    pub(crate) fn event_phase(this: &DomEvent, _: &BrandedCallContext<'_>) -> WebIdlResult<u16> {
        // SAFETY: The event is live, and the bindings run on the main thread.
        Ok(unsafe { dom_bindings::event_phase(this.cell()) })
    }

    /// https://dom.spec.whatwg.org/#dom-event-stoppropagation
    pub(crate) fn stop_propagation(this: &DomEvent, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        steps(this, EventSteps::StopPropagation, false);
        Ok(())
    }

    /// https://dom.spec.whatwg.org/#dom-event-cancelbubble
    pub(crate) fn cancel_bubble(this: &DomEvent, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        Ok(boolean(this, EventBoolean::CancelBubble))
    }

    /// https://dom.spec.whatwg.org/#dom-event-cancelbubble
    pub(crate) fn set_cancel_bubble(this: &DomEvent, _: &BrandedCallContext<'_>, value: bool) -> WebIdlResult<()> {
        steps(this, EventSteps::SetCancelBubble, value);
        Ok(())
    }

    /// https://dom.spec.whatwg.org/#dom-event-stopimmediatepropagation
    pub(crate) fn stop_immediate_propagation(this: &DomEvent, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        steps(this, EventSteps::StopImmediatePropagation, false);
        Ok(())
    }

    /// https://dom.spec.whatwg.org/#dom-event-bubbles
    pub(crate) fn bubbles(this: &DomEvent, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        Ok(boolean(this, EventBoolean::Bubbles))
    }

    /// https://dom.spec.whatwg.org/#dom-event-cancelable
    pub(crate) fn cancelable(this: &DomEvent, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        Ok(boolean(this, EventBoolean::Cancelable))
    }

    /// https://dom.spec.whatwg.org/#dom-event-returnvalue
    pub(crate) fn return_value(this: &DomEvent, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        Ok(boolean(this, EventBoolean::ReturnValue))
    }

    /// https://dom.spec.whatwg.org/#dom-event-returnvalue
    pub(crate) fn set_return_value(this: &DomEvent, _: &BrandedCallContext<'_>, value: bool) -> WebIdlResult<()> {
        steps(this, EventSteps::SetReturnValue, value);
        Ok(())
    }

    /// https://dom.spec.whatwg.org/#dom-event-preventdefault
    pub(crate) fn prevent_default(this: &DomEvent, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        steps(this, EventSteps::PreventDefault, false);
        Ok(())
    }

    /// https://dom.spec.whatwg.org/#dom-event-defaultprevented
    pub(crate) fn default_prevented(this: &DomEvent, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        Ok(boolean(this, EventBoolean::DefaultPrevented))
    }

    /// https://dom.spec.whatwg.org/#dom-event-composed
    pub(crate) fn composed(this: &DomEvent, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        Ok(boolean(this, EventBoolean::Composed))
    }

    /// https://dom.spec.whatwg.org/#dom-event-istrusted
    pub(crate) fn is_trusted(this: &DomEvent, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        Ok(boolean(this, EventBoolean::IsTrusted))
    }

    /// https://dom.spec.whatwg.org/#dom-event-timestamp
    pub(crate) fn time_stamp(this: &DomEvent, _: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
        // SAFETY: The event is live.
        Ok(unsafe { web_dom_event_time_stamp(this.as_ptr()) })
    }

    /// https://dom.spec.whatwg.org/#dom-event-initevent
    pub(crate) fn init_event(
        this: &DomEvent,
        _: &BrandedCallContext<'_>,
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
        cx: &BrandedCallContext<'_>,
        r#type: Utf16String,
        event_init_dict: EventInit,
    ) -> WebIdlResult<ConstructedCppCell> {
        // 1. Let event be the result of running the inner event creation steps with this interface, null, now, and
        //    eventInitDict.
        // 2. Initialize event’s type attribute to type.
        // 3. Return event.
        // NB: C++ runs the steps, given the current high resolution time of the current realm.
        let time_stamp = current_high_resolution_time(cx.realm());
        // SAFETY: The call borrows the type.
        let event = unsafe {
            web_dom_event_create_for_constructor(
                r#type.raw_identity(),
                event_init_dict.bubbles,
                event_init_dict.cancelable,
                event_init_dict.composed,
                time_stamp,
            )
        };
        Ok(ConstructedCppCell(
            NonNull::new(event).expect("LibWeb creates the event"),
        ))
    }
}
