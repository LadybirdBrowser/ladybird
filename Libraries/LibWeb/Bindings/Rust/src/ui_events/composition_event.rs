/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! CompositionEvent, https://w3c.github.io/uievents/#interface-compositionevent

use core::cell::RefCell;

use ak::Utf16String;
use libjs_rust::api::{Trace, Vm};
use libweb_rust::dom::bindings::{EventRef, InputType, UserInputEventType};
use libweb_rust::dom::event::EventKind;
use libweb_rust::dom::node::NodeCell;

use super::ui_event::{UIEvent, UIEventInit};
use crate::bindings::WebIdlResult;
use crate::bindings::conversions::CppInterface;
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::dom::event::{AnyEvent, EventInterface, inherits_event};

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

inherits_event!(CompositionEvent, UIEvent, ui_event);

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

/// Creates the trusted composition event of the type `event_type` that is to be fired at `target`, for the dispatch in
/// libweb_rust.
pub(crate) fn create_composition_event(
    target: &NodeCell,
    event_type: UserInputEventType,
    data: &Utf16String,
) -> EventRef {
    let (ui_event, _) =
        UIEvent::new_for_user_input::<CompositionEvent>(target, event_type, InputType::InsertCompositionText, false);
    let event = CompositionEvent::create(Vm::of_this_thread(), ui_event, data.clone());
    AnyEvent::from(event).event_ref()
}
