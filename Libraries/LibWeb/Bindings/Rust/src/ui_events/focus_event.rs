/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! FocusEvent, https://w3c.github.io/uievents/#interface-focusevent

use core::ffi::c_void;
use core::mem::offset_of;

use ak::Utf16String;
use libjs_rust::api::{Trace, Vm};
use libweb_rust::dom::bindings::event_target_of_node;
use libweb_rust::dom::dispatch::FocusEventType;
use libweb_rust::dom::event::EventKind;
use libweb_rust::dom::node::NodeCell;

use super::ui_event::{UIEvent, UIEventData, UIEventInit};
use crate::bindings::WebIdlResult;
use crate::bindings::conversions::CppInterface;
use crate::bindings::dom_node::wrap_wrappable;
use crate::bindings::event_target::current_high_resolution_time_of_node_document;
use crate::bindings::interface::{Inherits, Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::dom::event::AnyEvent;
use crate::dom::event::EventInterface;
use libweb_rust::dom::bindings::EventRef;

unsafe extern "C" {
    /// The WindowProxy of the relevant Window of the node, which it writes to `window` if that is not null.
    fn web_html_relevant_window_proxy(node: *mut c_void, window: *mut *mut c_void) -> *mut c_void;
}

/// The dictionary FocusEventInit of UIEvents/FocusEvent.idl.
pub(crate) struct FocusEventInit {
    pub(crate) parent: UIEventInit,
    pub(crate) related_target: Option<CppInterface>,
}

// https://w3c.github.io/uievents/#interface-focusevent
#[derive(Trace)]
#[repr(C)]
pub(crate) struct FocusEvent {
    ui_event: UIEvent,
}

impl Inherits<UIEvent> for FocusEvent {
    const PARENT_IS_AT_START: bool = offset_of!(Self, ui_event) == 0;

    fn parent(&self) -> &UIEvent {
        &self.ui_event
    }
}

impl Wrappable for FocusEvent {}

impl FocusEvent {
    pub(crate) fn create_for_create_event(vm: &Vm, time_stamp: f64) -> Ref<Self> {
        allocate(vm, |_| Self {
            ui_event: UIEvent::new_for_create_event::<Self>(EventKind::Other, time_stamp),
        })
    }

    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        r#type: Utf16String,
        event_init_dict: FocusEventInit,
    ) -> WebIdlResult<Ref<Self>> {
        let ui_event = UIEvent::new::<Self>(cx.realm(), &r#type, &event_init_dict.parent);
        let object = allocate(cx.vm(), |_| Self { ui_event });
        object
            .event()
            .set_related_target_to_wrapped(event_init_dict.related_target);
        Ok(object)
    }

    // https://w3c.github.io/uievents/#dom-focusevent-relatedtarget
    pub(crate) fn related_target(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<CppInterface>> {
        Ok(self.event().related_target().map(|target| {
            // SAFETY: The event keeps its related target alive, an EventTarget, which is a
            //         Bindings::GCAllocatedWrappable.
            unsafe { CppInterface::from_wrapper(wrap_wrappable(cx, target.cast())) }
        }))
    }
}

/// The raw word of the interned string "focus".
const FOCUS: usize = ak::fly_string_raw!("focus");
/// The raw word of the interned string "blur".
const BLUR: usize = ak::fly_string_raw!("blur");
/// The raw word of the interned string "focusin".
const FOCUSIN: usize = ak::fly_string_raw!("focusin");
/// The raw word of the interned string "focusout".
const FOCUSOUT: usize = ak::fly_string_raw!("focusout");

/// Creates the trusted FocusEvent of the type `event_type` that is to be fired at `target` or at the relevant global
/// object of its node document, a Window, for the dispatch in libweb_rust.
/// https://html.spec.whatwg.org/multipage/interaction.html#fire-a-focus-event
pub(crate) fn create_focus_event(
    target: &NodeCell,
    event_type: FocusEventType,
    related_target: Option<&NodeCell>,
) -> EventRef {
    // NB: The view of a focus event is the relevant global object of target's node document either way, and the
    //     event's view attribute is initialized to its WindowProxy.
    // SAFETY: The target is live, and LibWeb returns the live relevant WindowProxy of its node document.
    let view =
        unsafe { web_html_relevant_window_proxy(core::ptr::from_ref(target).cast_mut().cast(), core::ptr::null_mut()) };
    let time_stamp = current_high_resolution_time_of_node_document(target);
    let (r#type, bubbles) = match event_type {
        FocusEventType::Focus => (FOCUS, false),
        FocusEventType::Blur => (BLUR, false),
        FocusEventType::Focusin => (FOCUSIN, true),
        FocusEventType::Focusout => (FOCUSOUT, true),
    };
    let event = UIEventData {
        r#type,
        time_stamp,
        view,
        detail: 0,
        bubbles,
        cancelable: false,
        composed: true,
    };
    // SAFETY: The static or the constant keeps the interned string alive, and the view is the live WindowProxy that
    //         LibWeb returned.
    let ui_event = unsafe { UIEvent::from_data::<FocusEvent>(EventKind::Other, &event) };
    let object = allocate(Vm::of_this_thread(), |_| FocusEvent { ui_event });
    object
        .event()
        .set_related_target(related_target.map(event_target_of_node));
    AnyEvent::from(object).event_ref()
}
