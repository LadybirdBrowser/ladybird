/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! TextEvent, https://w3c.github.io/uievents/#textevent

use core::cell::RefCell;
use core::ffi::c_void;
use core::mem::offset_of;
use core::ptr::NonNull;

use ak::Utf16String;
use libjs_rust::api::{Trace, Vm};

use crate::bindings::WebIdlResult;
use crate::bindings::conversions::CppInterface;
use libweb_rust::dom::bindings::{InputType, UserInputEventType};
use libweb_rust::dom::event::EventKind;
use libweb_rust::dom::node::NodeCell;

use super::ui_event::UIEvent;
use crate::bindings::interface::{Inherits, Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::dom::event::EventInterface;

// https://w3c.github.io/uievents/#textevent
#[derive(Trace)]
#[repr(C)]
pub(crate) struct TextEvent {
    ui_event: UIEvent,
    #[gc(untraced)]
    data: RefCell<Utf16String>,
}

impl Inherits<UIEvent> for TextEvent {
    const PARENT_IS_AT_START: bool = offset_of!(Self, ui_event) == 0;

    fn parent(&self) -> &UIEvent {
        &self.ui_event
    }
}

impl Wrappable for TextEvent {}

impl TextEvent {
    pub(crate) fn create_for_create_event(vm: &Vm, time_stamp: f64) -> Ref<Self> {
        allocate(vm, |_| Self {
            ui_event: UIEvent::new_for_create_event::<Self>(EventKind::Other, time_stamp),
            data: RefCell::new(Utf16String::default()),
        })
    }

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
        if self.event().core().dispatch() {
            return Ok(());
        }

        // 2. Initialize this with type, bubbles, and cancelable.
        self.event().initialize(&r#type, bubbles, cancelable);

        // Implementation Defined: Initialise other values.
        self.ui_event.set_view(view);
        *self.data.borrow_mut() = data;
        Ok(())
    }
}

/// Creates the trusted textInput event of user input whose data is the string whose raw word is `data`, which is to be
/// fired at `target`, and which the dispatch in libweb_rust calls through its event hooks.
#[unsafe(no_mangle)]
pub(crate) extern "C" fn web_dom_create_text_input_event(target: &NodeCell, data: usize) -> NonNull<c_void> {
    let (ui_event, _) =
        UIEvent::new_for_user_input::<TextEvent>(target, UserInputEventType::TextInput, InputType::InsertText, false);
    // SAFETY: libweb_rust keeps the data alive for the call.
    let data = unsafe { Utf16String::from_raw_borrowed(data) };
    let object = allocate(Vm::of_this_thread(), |_| TextEvent {
        ui_event,
        data: RefCell::new(data),
    });
    object.as_non_null().cast()
}
