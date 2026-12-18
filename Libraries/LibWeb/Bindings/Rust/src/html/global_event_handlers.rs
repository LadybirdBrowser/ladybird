/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! GlobalEventHandlers, https://html.spec.whatwg.org/multipage/webappapis.html#globaleventhandlers

use ak::{Utf16FlyString, Utf16String};
use libweb_rust::dom::event_handlers;

/// https://html.spec.whatwg.org/multipage/webappapis.html#event-handler-content-attributes
pub(crate) fn is_event_handler_content_attribute(name: &Utf16String) -> bool {
    event_handlers::is_event_handler_content_attribute(&Utf16FlyString::from_utf16_string(name))
}
