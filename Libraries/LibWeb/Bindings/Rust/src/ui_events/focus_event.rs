/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! FocusEvent, https://w3c.github.io/uievents/#interface-focusevent
//!
//! A FocusEvent owns the UIEvent of the C++ code that it is, a Bindings::RustUIEvent, whose related target is the
//! relatedTarget of the FocusEvent. C++ creates the focus events that it fires with the free functions of
//! UIEvents/FocusEvent.h, which call into this module.

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;
use libjs_rust::api::{Trace, Vm};

use super::ui_event::UIEventInit;
use crate::bindings::WebIdlResult;
use crate::bindings::conversions::CppInterface;
use crate::bindings::cpp_cell::{LentCppCell, cpp_class};
use crate::bindings::dom_node::wrap_wrappable;
use crate::bindings::event_target::{CppEvent, UIEventKind};
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;

/// The dictionary FocusEventInit of UIEvents/FocusEvent.idl.
pub(crate) struct FocusEventInit {
    pub(crate) parent: UIEventInit,
    pub(crate) related_target: Option<CppInterface>,
}

// https://w3c.github.io/uievents/#interface-focusevent
#[derive(Trace)]
pub(crate) struct FocusEvent {
    event: CppEvent,
}

impl Wrappable for FocusEvent {
    fn cpp_parent(&self) -> Option<NonNull<c_void>> {
        self.event.as_cpp_parent()
    }
}

impl FocusEvent {
    /// Makes the object of `event`, a RustUIEvent, a FocusEvent.
    fn create(vm: &Vm, event: CppEvent) -> Ref<Self> {
        let object = allocate(vm, |_| Self { event });
        // SAFETY: The event is the RustUIEvent of the object, whose which attribute is the one of UIEvent.
        unsafe { object.event.set_ui_event_owner(object, None) };
        object
    }

    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        r#type: Utf16String,
        event_init_dict: FocusEventInit,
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
        event.set_related_target(event_init_dict.related_target);
        Ok(Self::create(cx.vm(), event))
    }

    pub(crate) fn event(&self) -> &CppEvent {
        &self.event
    }

    // https://w3c.github.io/uievents/#dom-focusevent-relatedtarget
    pub(crate) fn related_target(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<CppInterface>> {
        Ok(self.event.related_target().map(|target| {
            // SAFETY: The event keeps its related target alive, an EventTarget, which is a
            //         Bindings::GCAllocatedWrappable.
            unsafe { CppInterface::from_wrapper(wrap_wrappable(cx, target)) }
        }))
    }
}

/// Makes the RustUIEvent a FocusEvent.
pub(crate) fn initialize_focus_event(vm: &Vm, event: CppEvent) {
    FocusEvent::create(vm, event);
}

/// Makes the RustUIEvent a FocusEvent.
#[unsafe(no_mangle)]
pub(crate) extern "C" fn web_ui_events_initialize_focus_event(event: &LentCppCell<cpp_class::Event>) {
    initialize_focus_event(event.vm(), CppEvent::from_lent(event));
}
