/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! CompositionEvent, https://w3c.github.io/uievents/#interface-compositionevent

use core::cell::RefCell;
use core::ffi::c_void;
use core::mem::offset_of;

use ak::Utf16String;
use libjs_rust::api::{Trace, Vm};
use libweb_rust::dom::event::EventKind;

use super::ui_event::{UIEvent, UIEventData, UIEventInit};
use crate::bindings::WebIdlResult;
use crate::bindings::conversions::CppInterface;
use crate::bindings::interface::{Inherits, Ref, Wrappable, allocate, cell_into_abi};
use crate::bindings::lent_string::LentUtf16String;
use crate::bindings::world::BrandedCallContext;
use crate::dom::event::EventInterface;

/// The dictionary CompositionEventInit of UIEvents/CompositionEvent.idl.
pub(crate) struct CompositionEventInit {
    pub(crate) parent: UIEventInit,
    pub(crate) data: Utf16String,
}

// https://w3c.github.io/uievents/#interface-compositionevent
#[derive(Trace)]
#[repr(C)]
pub(crate) struct CompositionEvent {
    ui_event: UIEvent,
    #[gc(untraced)]
    data: RefCell<Utf16String>,
}

impl Inherits<UIEvent> for CompositionEvent {
    const PARENT_IS_AT_START: bool = offset_of!(Self, ui_event) == 0;

    fn parent(&self) -> &UIEvent {
        &self.ui_event
    }
}

impl Wrappable for CompositionEvent {}

impl CompositionEvent {
    fn create(vm: &Vm, ui_event: UIEvent, data: Utf16String) -> Ref<Self> {
        allocate(vm, |_| Self {
            ui_event,
            data: RefCell::new(data),
        })
    }

    pub(crate) fn create_for_create_event(vm: &Vm, time_stamp: f64) -> Ref<Self> {
        let ui_event = UIEvent::new_for_create_event::<Self>(EventKind::Other, time_stamp);
        Self::create(vm, ui_event, Utf16String::default())
    }

    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        r#type: Utf16String,
        event_init_dict: CompositionEventInit,
    ) -> WebIdlResult<Ref<Self>> {
        let ui_event = UIEvent::new::<Self>(cx.realm(), &r#type, &event_init_dict.parent);
        Ok(Self::create(cx.vm(), ui_event, event_init_dict.data))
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
        if self.event().core().dispatch() {
            return Ok(());
        }

        // 2. Initialize this with type, bubbles, and cancelable.
        self.event().initialize(&type_arg, bubbles_arg, cancelable_arg);

        // Implementation Defined: Initialise other values.
        self.ui_event.set_view(view_arg);
        *self.data.borrow_mut() = data_arg;
        Ok(())
    }
}

/// # Safety
///
/// The type and the view of `event` must be live.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn web_ui_events_create_composition_event(
    event: &UIEventData,
    data: LentUtf16String<'_>,
) -> *mut c_void {
    // SAFETY: Guaranteed by the caller.
    let ui_event = unsafe { UIEvent::from_data::<CompositionEvent>(EventKind::Other, event) };
    cell_into_abi(CompositionEvent::create(
        Vm::of_this_thread(),
        ui_event,
        data.to_utf16_string(),
    ))
}
