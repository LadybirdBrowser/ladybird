/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of EventTarget that are implemented in Rust, https://dom.spec.whatwg.org/#interface-eventtarget

use core::ffi::c_void;

use ak::{Utf16FlyString, Utf16String};
use libweb_rust::dom::bindings as dom_bindings;

use crate::bindings::callback::CallbackInterfaceObject;
use crate::bindings::dom_event_target::DomEventTarget;
use crate::bindings::{CallContext, WebIdlResult};

/// https://dom.spec.whatwg.org/#dictdef-eventlisteneroptions
pub(crate) struct EventListenerOptions {
    pub(crate) capture: bool,
}

pub(crate) enum EventListenerOptionsOrBoolean {
    EventListenerOptions(EventListenerOptions),
    Boolean(bool),
}

// https://dom.spec.whatwg.org/#concept-flatten-options
#[inline(always)]
fn flatten(options: &EventListenerOptionsOrBoolean) -> bool {
    match options {
        // 1. If options is a boolean, then return options.
        EventListenerOptionsOrBoolean::Boolean(options) => *options,
        // 2. Return options["capture"].
        EventListenerOptionsOrBoolean::EventListenerOptions(options) => options.capture,
    }
}

/// https://dom.spec.whatwg.org/#dom-eventtarget-removeeventlistener
#[inline(always)]
pub(crate) fn remove_event_listener(
    this: &DomEventTarget,
    _: &mut CallContext,
    type_: Utf16String,
    callback: Option<CallbackInterfaceObject>,
    options: EventListenerOptionsOrBoolean,
) -> WebIdlResult<()> {
    // 1. Let capture be the result of flattening options.
    let capture = flatten(&options);

    // 2. If this’s event listener list contains an event listener whose type is type, callback is callback, and capture
    //    is capture, then remove an event listener with this and that event listener.
    let event_type = Utf16FlyString::from_utf16_string(&type_);
    let callback = callback.map(|callback| callback.object().as_non_null().cast::<c_void>());
    // SAFETY: The target and the callback are live, and the bindings run on the main thread.
    unsafe { dom_bindings::remove_event_listener(this.cell(), &event_type, callback, capture) };
    Ok(())
}
