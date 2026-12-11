/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! CompositionEvent, https://w3c.github.io/uievents/#interface-compositionevent
//!
//! A CompositionEvent owns the UIEvent of the C++ code that it is, a Bindings::RustUIEvent. C++ creates the
//! composition events of an input method with the free functions of UIEvents/CompositionEvent.h, which call into this
//! module.

use core::cell::RefCell;
use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;
use libjs_rust::api::{Trace, Vm};

use super::ui_event::UIEventInit;
use crate::bindings::WebIdlResult;
use crate::bindings::conversions::CppInterface;
use crate::bindings::cpp_cell::{LentCppCell, cpp_class};
use crate::bindings::event_target::{CppEvent, UIEventKind};
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::lent_string::LentUtf16String;
use crate::bindings::world::BrandedCallContext;

/// The dictionary CompositionEventInit of UIEvents/CompositionEvent.idl.
pub(crate) struct CompositionEventInit {
    pub(crate) parent: UIEventInit,
    pub(crate) data: Utf16String,
}

// https://w3c.github.io/uievents/#interface-compositionevent
#[derive(Trace)]
pub(crate) struct CompositionEvent {
    event: CppEvent,
    #[gc(untraced)]
    data: RefCell<Utf16String>,
}

impl Wrappable for CompositionEvent {
    fn cpp_parent(&self) -> Option<NonNull<c_void>> {
        self.event.as_cpp_parent()
    }
}

impl CompositionEvent {
    /// Makes the object of `event`, a RustUIEvent, a CompositionEvent with the data.
    fn create(vm: &Vm, event: CppEvent, data: Utf16String) -> Ref<Self> {
        let object = allocate(vm, |_| Self {
            event,
            data: RefCell::new(data),
        });
        // SAFETY: The event is the RustUIEvent of the object, whose which attribute is the one of UIEvent.
        unsafe { object.event.set_ui_event_owner(object, None) };
        object
    }

    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        r#type: Utf16String,
        event_init_dict: CompositionEventInit,
    ) -> WebIdlResult<Ref<Self>> {
        let ui = &event_init_dict.parent;
        let event = CppEvent::create_ui_event_for_owner(
            cx.realm(),
            &r#type,
            ui.parent.bubbles,
            ui.parent.cancelable,
            ui.parent.composed,
            ui.view,
            ui.detail,
            UIEventKind::UIEvent,
        );
        Ok(Self::create(cx.vm(), event, event_init_dict.data))
    }

    pub(crate) fn event(&self) -> &CppEvent {
        &self.event
    }

    // https://w3c.github.io/uievents/#dom-compositionevent-data
    pub(crate) fn data(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(self.data.borrow().clone())
    }

    // https://w3c.github.io/uievents/#dom-compositionevent-initcompositionevent
    pub(crate) fn init_composition_event(
        &self,
        _: &BrandedCallContext<'_>,
        type_arg: Utf16String,
        bubbles_arg: bool,
        cancelable_arg: bool,
        view_arg: Option<CppInterface>,
        data_arg: Utf16String,
    ) -> WebIdlResult<()> {
        // Initializes attributes of a CompositionEvent object. This method has the same behavior as UIEvent.initUIEvent().
        // The value of detail remains undefined.

        // 1. If this’s dispatch flag is set, then return.
        if self.event.dispatched() {
            return Ok(());
        }

        // 2. Initialize this with type, bubbles, and cancelable.
        self.event.initialize_event(&type_arg, bubbles_arg, cancelable_arg);

        // Implementation Defined: Initialise other values.
        // SAFETY: The event of a CompositionEvent is a RustUIEvent.
        unsafe { self.event.set_ui_event_view(view_arg) };
        *self.data.borrow_mut() = data_arg;
        Ok(())
    }
}

/// Makes the RustUIEvent a CompositionEvent whose data is the empty string, for createEvent().
pub(crate) fn initialize_composition_event_for_create_event(vm: &Vm, event: CppEvent) {
    CompositionEvent::create(vm, event, Utf16String::default());
}

/// Makes the RustUIEvent a CompositionEvent with the data.
#[unsafe(no_mangle)]
pub(crate) extern "C" fn web_ui_events_initialize_composition_event(
    event: &LentCppCell<cpp_class::Event>,
    data: LentUtf16String<'_>,
) {
    let vm = event.vm();
    CompositionEvent::create(vm, CppEvent::from_lent(event), data.to_utf16_string());
}
