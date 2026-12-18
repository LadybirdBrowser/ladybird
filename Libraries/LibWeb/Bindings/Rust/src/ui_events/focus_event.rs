/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! FocusEvent, https://w3c.github.io/uievents/#interface-focusevent

use core::ffi::c_void;
use core::mem::offset_of;
use core::ptr::NonNull;

use std::sync::LazyLock;

use ak::{Utf16FlyString, Utf16String};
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
use crate::dom::event::EventInterface;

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

/// The raw word of the interned string "focus", which is short.
const FOCUS: usize = ak::utf16_short_string_raw("focus").expect("focus is a short string");
/// The raw word of the interned string "blur", which is short.
const BLUR: usize = ak::utf16_short_string_raw("blur").expect("blur is a short string");
/// The raw word of the interned string "focusin", which is short.
const FOCUSIN: usize = ak::utf16_short_string_raw("focusin").expect("focusin is a short string");
/// The interned string "focusout", which is too long to be short.
static FOCUSOUT: LazyLock<Utf16FlyString> = LazyLock::new(|| Utf16FlyString::from_utf8("focusout"));

/// Creates the trusted FocusEvent of the type `event_type` that is to be fired at `target` or at the relevant global
/// object of its node document, a Window, which it writes to `window`, and which the dispatch in libweb_rust calls
/// through its event hooks. https://html.spec.whatwg.org/multipage/interaction.html#fire-a-focus-event
#[unsafe(no_mangle)]
pub(crate) extern "C" fn web_dom_create_focus_event(
    target: &NodeCell,
    event_type: FocusEventType,
    related_target: Option<&NodeCell>,
    window: &mut *mut c_void,
) -> NonNull<c_void> {
    let target = core::ptr::from_ref(target).cast_mut().cast::<c_void>();
    // NB: The view of a focus event is the relevant global object of target's node document either way, and the
    //     event's view attribute is initialized to its WindowProxy.
    // SAFETY: The target is live, and LibWeb returns the live relevant Window and WindowProxy of its node document.
    let view = unsafe { web_html_relevant_window_proxy(target, window) };
    // SAFETY: The target is live.
    let time_stamp = unsafe { current_high_resolution_time_of_node_document(target) };
    let (r#type, bubbles) = match event_type {
        FocusEventType::Focus => (FOCUS, false),
        FocusEventType::Blur => (BLUR, false),
        FocusEventType::Focusin => (FOCUSIN, true),
        FocusEventType::Focusout => (FOCUSOUT.raw_identity(), true),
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
    object.as_non_null().cast()
}
