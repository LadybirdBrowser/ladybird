/*
 * Copyright (c) 2023, Tim Flynn <trflynn89@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! https://html.spec.whatwg.org/multipage/media.html#mediaerror

use ak::Utf16String;
use libjs_rust::api::{Trace, Vm};
use libweb_rust::dom::bindings::InterfaceObjectRef;

use crate::bindings::WebIdlResult;
use crate::bindings::interface::{Wrappable, allocate, interface_cell, interface_object_ref};
use crate::bindings::world::BrandedCallContext;

#[derive(Trace)]
pub(crate) struct MediaError {
    pub(crate) code: u16,
    pub(crate) message: Utf16String,
    /// What the statistics of the element show, also where script may not read it.
    details: Utf16String,
}

impl Wrappable for MediaError {}

impl MediaError {
    // https://html.spec.whatwg.org/multipage/media.html#dom-mediaerror-code
    pub(crate) fn code(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<u16> {
        Ok(self.code)
    }

    // https://html.spec.whatwg.org/multipage/media.html#dom-mediaerror-message
    pub(crate) fn message(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(self.message.clone())
    }
}

pub(super) fn create_media_error(code: u8, message: &Utf16String, script_may_read_message: bool) -> InterfaceObjectRef {
    let code = code.into();
    let details = message.clone();
    let message = if script_may_read_message {
        message.clone()
    } else {
        Utf16String::default()
    };
    interface_object_ref(allocate(Vm::of_this_thread(), |_| MediaError {
        code,
        message,
        details,
    }))
}

pub(super) fn media_error_message(media_error: InterfaceObjectRef) -> Utf16String {
    interface_cell(&media_error)
        .implementation::<MediaError>()
        .details
        .clone()
}
