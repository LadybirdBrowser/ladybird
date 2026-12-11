/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! FocusEvent, https://w3c.github.io/uievents/#interface-focusevent
//!
//! A FocusEvent owns the UIEvent of the C++ code that it is, a Bindings::RustUIEvent, whose related target is the
//! relatedTarget of the FocusEvent.

use core::ffi::c_void;
use core::ptr::NonNull;

use std::sync::LazyLock;

use ak::{Utf16FlyString, Utf16String};
use libjs_rust::api::{Trace, Vm};
use libweb_rust::dom::dispatch::FocusEventType;
use libweb_rust::dom::node::NodeCell;

use super::ui_event::UIEventInit;
use crate::bindings::WebIdlResult;
use crate::bindings::conversions::CppInterface;
use crate::bindings::cpp_cell::vm_of_cell;
use crate::bindings::dom_node::wrap_wrappable;
use crate::bindings::event_target::{CppEvent, UIEventKind, current_high_resolution_time_of_node_document};
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;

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
    // SAFETY: The string is interned, and the static or the constant keeps it alive.
    let r#type = unsafe { Utf16String::from_raw_borrowed(r#type) };
    // SAFETY: The view is the live WindowProxy that LibWeb returned.
    let event = unsafe {
        CppEvent::create_ui_event_for_owner_at(time_stamp, &r#type, bubbles, false, true, view, 0, UIEventKind::UIEvent)
    };
    let related_target = related_target.map_or(core::ptr::null_mut(), |node| core::ptr::from_ref(node).cast_mut());
    // SAFETY: The related target is null or a live node.
    unsafe { event.set_related_target_raw(related_target.cast()) };
    let cell = NonNull::new(event.as_ptr()).expect("LibWeb returns an event");
    // SAFETY: The event is live, as the CppEvent keeps it.
    let vm = unsafe { vm_of_cell(cell.as_ptr()) };
    initialize_focus_event(vm, event);
    cell
}
