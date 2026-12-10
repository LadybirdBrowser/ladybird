/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! TextEvent, https://w3c.github.io/uievents/#textevent
//!
//! A TextEvent owns the UIEvent of the C++ code that it is, a Bindings::RustUIEvent. C++ creates the textInput events
//! that it fires with the free functions of UIEvents/TextEvent.h, which call into this module.

use core::cell::RefCell;
use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;
use libjs_rust::api::Trace;

use crate::bindings::WebIdlResult;
use crate::bindings::conversions::CppInterface;
use crate::bindings::cpp_cell::{LentCppCell, cpp_class};
use crate::bindings::event_target::CppEvent;
use crate::bindings::interface::{Wrappable, allocate};
use crate::bindings::lent_string::LentUtf16String;
use crate::bindings::world::BrandedCallContext;

// https://w3c.github.io/uievents/#textevent
#[derive(Trace)]
pub(crate) struct TextEvent {
    event: CppEvent,
    #[gc(untraced)]
    data: RefCell<Utf16String>,
}

impl Wrappable for TextEvent {
    fn cpp_parent(&self) -> Option<NonNull<c_void>> {
        self.event.as_cpp_parent()
    }
}

impl TextEvent {
    // https://w3c.github.io/uievents/#dom-textevent-data
    pub(crate) fn data(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(self.data.borrow().clone())
    }

    // https://w3c.github.io/uievents/#dom-textevent-inittextevent
    pub(crate) fn init_text_event(
        &self,
        _: &BrandedCallContext<'_>,
        r#type: Utf16String,
        bubbles: bool,
        cancelable: bool,
        view: Option<CppInterface>,
        data: Utf16String,
    ) -> WebIdlResult<()> {
        // Initializes attributes of a TextEvent object. This method has the same behavior as UIEvent.initUIEvent().
        // The value of detail remains undefined.

        // 1. If this’s dispatch flag is set, then return.
        if self.event.dispatched() {
            return Ok(());
        }

        // 2. Initialize this with type, bubbles, and cancelable.
        self.event.initialize_event(&r#type, bubbles, cancelable);

        // Implementation Defined: Initialise other values.
        // SAFETY: The event of a TextEvent is a RustUIEvent.
        unsafe { self.event.set_ui_event_view(view) };
        *self.data.borrow_mut() = data;
        Ok(())
    }
}

/// Makes the RustUIEvent a TextEvent with the data.
#[unsafe(no_mangle)]
pub(crate) extern "C" fn web_ui_events_initialize_text_event(
    event: &LentCppCell<cpp_class::Event>,
    data: LentUtf16String<'_>,
) {
    let vm = event.vm();
    let object = allocate(vm, |_| TextEvent {
        event: CppEvent::from_lent(event),
        data: RefCell::new(data.to_utf16_string()),
    });
    // SAFETY: The event is the RustUIEvent of the object, whose which attribute is the one of UIEvent.
    unsafe { object.event.set_ui_event_owner(object, None) };
}
