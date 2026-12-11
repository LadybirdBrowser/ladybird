/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of UIEvent that are implemented in Rust, https://w3c.github.io/uievents/#uievent

use crate::bindings::conversions::CppInterface;
use crate::dom::event::EventInit;

/// The dictionary UIEventInit of UIEvents/UIEvent.idl.
pub(crate) struct UIEventInit {
    pub(crate) parent: EventInit,
    pub(crate) view: Option<CppInterface>,
    pub(crate) detail: i32,
}

// NB: The members run on the JS runtime, which the tests of the crate do not link.
#[cfg(not(test))]
pub(crate) use members::*;

#[cfg(not(test))]
mod members {
    use core::ffi::c_void;
    use core::ptr::NonNull;

    use ak::Utf16String;
    use libweb_rust::dom::bindings::{self as dom_bindings, EventBoolean};

    use super::UIEventInit;
    use crate::bindings::WebIdlResult;
    use crate::bindings::conversions::{CppInterface, window_proxy_cell, window_proxy_object};
    use crate::bindings::dom_event::DomEvent;
    use crate::bindings::event_target::current_high_resolution_time;
    use crate::bindings::interface::ConstructedCppCell;
    use crate::bindings::world::BrandedCallContext;

    unsafe extern "C" {
        #[allow(clippy::too_many_arguments, reason = "the members of the dictionary pass one by one")]
        fn web_ui_events_ui_event_create_for_constructor(
            r#type: usize,
            bubbles: bool,
            cancelable: bool,
            composed: bool,
            view: *mut c_void,
            detail: i32,
            time_stamp: f64,
        ) -> *mut c_void;
        fn web_ui_events_ui_event_view(event: *mut c_void) -> *mut c_void;
        fn web_ui_events_ui_event_which(event: *mut c_void) -> u32;
        fn web_ui_events_ui_event_init(
            event: *mut c_void,
            r#type: usize,
            bubbles: bool,
            cancelable: bool,
            view: *mut c_void,
            detail: i32,
        );
    }

    /// A new UIEvent whose type is the empty string and whose time stamp is `time_stamp`, for createEvent().
    pub(crate) fn create_ui_event_for_create_event(time_stamp: f64) -> *mut c_void {
        let r#type = Utf16String::default();
        // SAFETY: The call borrows the type, and the view is null.
        unsafe {
            web_ui_events_ui_event_create_for_constructor(
                r#type.raw_identity(),
                false,
                false,
                false,
                core::ptr::null_mut(),
                0,
                time_stamp,
            )
        }
    }

    /// The UIEvent that the wrapper `this` wraps.
    #[inline(always)]
    fn event(this: &CppInterface) -> DomEvent {
        DomEvent::of_wrapper(this).expect("a wrapper of a UIEvent wraps one")
    }

    /// https://w3c.github.io/uievents/#dom-uievent-view
    pub(crate) fn view(this: &CppInterface, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<CppInterface>> {
        // The view attribute identifies the Window from which the event was generated.
        // NB: C++ keeps the view, and the bindings convert it to the WindowProxy of the realm of the call.
        // SAFETY: The event is a live UIEvent.
        let view = unsafe { web_ui_events_ui_event_view(event(this).as_ptr()) };
        // SAFETY: C++ returns the live WindowProxy of the event, or null.
        Ok(unsafe { window_proxy_object(view) })
    }

    /// https://w3c.github.io/uievents/#dom-uievent-detail
    pub(crate) fn detail(this: &CppInterface, _: &BrandedCallContext<'_>) -> WebIdlResult<i32> {
        // SAFETY: The event is a live UIEvent.
        Ok(unsafe { dom_bindings::ui_event_detail(event(this).cell()) })
    }

    /// https://w3c.github.io/uievents/#dom-uievent-which
    pub(crate) fn which(this: &CppInterface, _: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
        // NB: The interfaces that inherit from UIEvent answer this in C++, see the overrides of UIEvent::which().
        // SAFETY: The event is a live UIEvent.
        Ok(unsafe { web_ui_events_ui_event_which(event(this).as_ptr()) })
    }

    /// https://w3c.github.io/uievents/#dom-uievent-inituievent
    pub(crate) fn init_ui_event(
        this: &CppInterface,
        _: &BrandedCallContext<'_>,
        type_arg: Utf16String,
        bubbles_arg: bool,
        cancelable_arg: bool,
        view_arg: Option<CppInterface>,
        detail_arg: i32,
    ) -> WebIdlResult<()> {
        // Initializes attributes of an UIEvent object. This method has the same behavior as initEvent().
        let this = event(this);

        // 1. If this’s dispatch flag is set, then return.
        // SAFETY: The event is live, and the bindings run on the main thread.
        if unsafe { dom_bindings::event_boolean(this.cell(), EventBoolean::Dispatch) } {
            return Ok(());
        }

        // 2. Initialize this with type, bubbles, and cancelable.
        // NB: C++ initializes the event, and keeps the view and the detail.
        // SAFETY: The event is a live UIEvent, the type is lent for the call, and the view is live.
        unsafe {
            web_ui_events_ui_event_init(
                this.as_ptr(),
                type_arg.raw_identity(),
                bubbles_arg,
                cancelable_arg,
                view_arg.map_or(core::ptr::null_mut(), window_proxy_cell),
                detail_arg,
            );
        }
        Ok(())
    }

    /// https://dom.spec.whatwg.org/#concept-event-constructor
    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        r#type: Utf16String,
        event_init_dict: UIEventInit,
    ) -> WebIdlResult<ConstructedCppCell> {
        // 1. Let event be the result of running the inner event creation steps with this interface, null, now, and
        //    eventInitDict.
        // 2. Initialize event’s type attribute to type.
        // 3. Return event.
        // NB: C++ runs the steps, given the current high resolution time of the current realm.
        let time_stamp = current_high_resolution_time(cx.realm());
        // SAFETY: The view is live, and the call borrows the type.
        let event = unsafe {
            web_ui_events_ui_event_create_for_constructor(
                r#type.raw_identity(),
                event_init_dict.parent.bubbles,
                event_init_dict.parent.cancelable,
                event_init_dict.parent.composed,
                event_init_dict.view.map_or(core::ptr::null_mut(), window_proxy_cell),
                event_init_dict.detail,
                time_stamp,
            )
        };
        Ok(ConstructedCppCell(
            NonNull::new(event).expect("LibWeb creates the event"),
        ))
    }
}
